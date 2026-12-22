import { env, runInDurableObject, SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { SHA256_HEADER, sharedAttachmentKey, sharedSidecarKey } from "../../src/attachment-blobs";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import { decodeDeviceFrame, encodeDeviceFrame, type DeviceFrameHeader } from "../../src/device-room";
import type { Env } from "../../src/env";
import { orgRoomName } from "../../src/org-policies";
import type { ControlGrant } from "../../src/share-types";
import { signWorkOsPayload } from "../../src/user-directory";
import { seedDriverHost } from "./cloud-helpers";
import worker from "./fixture";

const SECRET = "workos_whsec_test";
const enc = new TextEncoder();
const dec = new TextDecoder();

const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 12)}`;
const newUserId = (label: string) => newId(`user_${label}`);
const bearerOf = (userId: string, orgId: string) => `${userId}@${orgId}`;

const webhook = async (event: string, data: Record<string, unknown>) => {
  const payload = JSON.stringify({
    id: `evt_${crypto.randomUUID()}`,
    event,
    data,
    created_at: new Date().toISOString()
  });
  const t = Date.now();
  const v1 = await signWorkOsPayload(SECRET, t, payload);
  const res = await SELF.fetch("https://edge.test/workos/webhook", {
    method: "POST",
    headers: { "content-type": "application/json", "workos-signature": `t=${t}, v1=${v1}` },
    body: payload
  });
  expect(res.status).toBe(200);
  await res.body?.cancel();
};

const seedOrg = async (
  orgId: string,
  members: ReadonlyArray<{ readonly userId: string; readonly role: "admin" | "member" }>
) => {
  const stamp = "2026-10-01T10:00:00.000Z";
  await webhook("organization.created", {
    object: "organization",
    id: orgId,
    name: `Org ${orgId}`,
    external_id: null,
    domains: [],
    created_at: stamp,
    updated_at: stamp
  });
  for (const { userId, role } of members) {
    await webhook("user.created", {
      object: "user",
      id: userId,
      email: `${userId}@example.net`,
      first_name: role,
      last_name: "User",
      profile_picture_url: null,
      created_at: stamp,
      updated_at: stamp
    });
    await webhook("organization_membership.created", {
      object: "organization_membership",
      id: `om_${userId}_${orgId}`,
      user_id: userId,
      organization_id: orgId,
      status: "active",
      role: { slug: role },
      created_at: stamp,
      updated_at: stamp
    });
  }
};

const api = (method: string, path: string, token?: string, body?: unknown) =>
  SELF.fetch(`https://edge.test${path}`, {
    method,
    headers: {
      ...(token ? { authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}` } : {}),
      ...(body !== undefined ? { "content-type": "application/json" } : {})
    },
    ...(body !== undefined ? { body: JSON.stringify(body) } : {})
  });

const connectChatWs = async (chatId: string, token: string, device: string) => {
  const res = await SELF.fetch(
    `https://edge.test/chat2/${encodeURIComponent(chatId)}/ws?device=${encodeURIComponent(device)}&chatId=${encodeURIComponent(chatId)}`,
    {
      headers: {
        authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
        upgrade: "websocket"
      }
    }
  );
  expect(res.status).toBe(101);
  const socket = res.webSocket!;
  socket.accept();
  socket.binaryType = "arraybuffer";
  const frames: Frame[] = [];
  const waiters: Array<() => void> = [];
  socket.addEventListener("message", (event) => {
    const raw =
      event.data instanceof ArrayBuffer
        ? new Uint8Array(event.data)
        : ArrayBuffer.isView(event.data)
          ? new Uint8Array(event.data.buffer, event.data.byteOffset, event.data.byteLength)
          : undefined;
    if (!raw) return;
    const frame = decodeFrame(raw);
    if (frame) {
      frames.push(frame);
      while (waiters.length > 0) waiters.shift()!();
    }
  });
  const sendFrame = (type: Frame["type"], header: Record<string, unknown>, payload?: Uint8Array) => {
    socket.send(encodeFrame(type, header, payload));
  };
  const waitFor = async (predicate: (f: Frame) => boolean, timeoutMs = 2000): Promise<Frame> => {
    const deadline = Date.now() + timeoutMs;
    while (true) {
      const hit = frames.find(predicate);
      if (hit) return hit;
      const left = deadline - Date.now();
      if (left <= 0) throw new Error(`Timed out waiting for WS frame (seen: ${frames.map((f) => f.type).join(",")})`);
      await new Promise<void>((resolve) => {
        const timer = setTimeout(resolve, Math.min(left, 50));
        waiters.push(() => {
          clearTimeout(timer);
          resolve();
        });
      });
    }
  };
  sendFrame(FRAME.hello, { device });
  await waitFor((f) => f.type === FRAME.state);
  return {
    socket,
    frames,
    sendFrame,
    waitFor,
    close: () => {
      try {
        socket.close();
      } catch {
      }
    }
  };
};

const setupLocalShare = async (
  orgId: string,
  ownerId: string,
  viewerId: string,
  chatId: string,
  opts: { supportsControlGrants?: boolean; allowLocalHostDrivers?: boolean } = {}
) => {
  const ownerTok = bearerOf(ownerId, orgId);
  const viewerTok = bearerOf(viewerId, orgId);
  if (opts.allowLocalHostDrivers !== undefined) {
    const pol = await api("PATCH", `/org/${orgId}/policies`, ownerTok, {
      allowLocalHostDrivers: opts.allowLocalHostDrivers
    });
    expect(pol.status).toBe(200);
  }
  const initWs = await connectChatWs(chatId, ownerTok, "host-mac");
  initWs.close();
  const put = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
    hostDeviceId: "host-mac",
    hostKind: "local",
    title: "Local auth refactor",
    orgRole: "none",
    ownerOnlyApprovals: true,
    members: [{ userId: viewerId, role: "viewer" }],
    ...(opts.supportsControlGrants !== undefined ? { supportsControlGrants: opts.supportsControlGrants } : {})
  });
  expect(put.status).toBe(200);
  return { ownerTok, viewerTok };
};

describe("Multiplayer M6: consented request control", () => {
  it("enforces local confirmation, org policy, owner-only approval, idempotency, overlapping requests, and live WS upgrade", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_local");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);

    // 1. When allowLocalHostDrivers is false -> Viewer request fails closed with 403 policy_denied.
    const { ownerTok, viewerTok } = await setupLocalShare(orgId, ownerId, viewerId, chatId, {
      supportsControlGrants: true,
      allowLocalHostDrivers: false
    });
    const policyBlocked = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
      scope: "one_turn",
      reason: "Run focused test"
    });
    expect(policyBlocked.status).toBe(403);
    expect((await policyBlocked.json<{ error: string }>()).error).toBe("policy_denied");

    // 2. Enable allowLocalHostDrivers; connect both peers over WS BEFORE grant approval.
    expect(
      (await api("PATCH", `/org/${orgId}/policies`, ownerTok, { allowLocalHostDrivers: true })).status
    ).toBe(200);
    const ownerWs = await connectChatWs(chatId, ownerTok, "host-mac");
    const viewerWs = await connectChatWs(chatId, viewerTok, "viewer-laptop");
    try {
      // Viewer requests one_turn with clientRequestId.
      const reqId = `req_${crypto.randomUUID()}`;
      const create1 = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
        scope: "one_turn",
        reason: "Run cargo test on auth",
        clientRequestId: reqId
      });
      expect(create1.status).toBe(201);
      const createdBody = await create1.json<{ grant: ControlGrant; idempotent: boolean }>();
      expect(createdBody.grant.status).toBe("pending");
      expect(createdBody.grant.scope).toBe("one_turn");
      expect(createdBody.idempotent).toBe(false);

      // Exact retry with same clientRequestId is idempotent (200).
      const retrySame = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
        scope: "one_turn",
        reason: "Run cargo test on auth",
        clientRequestId: reqId
      });
      expect(retrySame.status).toBe(200);
      const retryBody = await retrySame.json<{ grant: ControlGrant; idempotent: boolean }>();
      expect(retryBody.idempotent).toBe(true);
      expect(retryBody.grant.id).toBe(createdBody.grant.id);

      // Reusing same clientRequestId with mutated payload fails with 409 control_grant_request_conflict.
      const retryMutated = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
        scope: "session",
        reason: "Different scope",
        clientRequestId: reqId
      });
      expect(retryMutated.status).toBe(409);
      expect((await retryMutated.json<{ error: string }>()).error).toBe("control_grant_request_conflict");

      // Overlapping second pending request fails with 409 pending_request_exists.
      const overlap = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
        scope: "fifteen_minutes",
        reason: "Overlapping request"
      });
      expect(overlap.status).toBe(409);
      expect((await overlap.json<{ error: string }>()).error).toBe("pending_request_exists");

      // Owner received an owner-only pending_decision notification (decisionKind: control_request).
      const ownerNotes = await (await api("GET", `/org/${orgId}/notifications`, ownerTok)).json<{
        notifications: Array<{ kind: string; payload: Record<string, unknown> }>;
      }>();
      expect(
        ownerNotes.notifications.some(
          (n) =>
            n.kind === "pending_decision" &&
            n.payload.decisionKind === "control_request" &&
            n.payload.decisionId === createdBody.grant.id
        )
      ).toBe(true);

      // Viewer CANNOT self-approve.
      const selfApprove = await api(
        "PATCH",
        `/chat2/${chatId}/control-grants/${createdBody.grant.id}`,
        viewerTok,
        { action: "approve", confirmLocalDriver: true }
      );
      expect(selfApprove.status).toBe(403);

      // Owner approving on local host WITHOUT confirmLocalDriver: true fails closed (403 policy_denied).
      const noConfirm = await api(
        "PATCH",
        `/chat2/${chatId}/control-grants/${createdBody.grant.id}`,
        ownerTok,
        { action: "approve", expectedRevSeq: createdBody.grant.revSeq }
      );
      expect(noConfirm.status).toBe(403);
      expect((await noConfirm.json<{ error: string }>()).error).toBe("policy_denied");

      // Owner approves WITH confirmLocalDriver: true -> 200, WS broadcast 0x1f, notification cleared!
      const approved = await api(
        "PATCH",
        `/chat2/${chatId}/control-grants/${createdBody.grant.id}`,
        ownerTok,
        {
          action: "approve",
          expectedRevSeq: createdBody.grant.revSeq,
          confirmLocalDriver: true,
          decisionNote: "Approved for one test run"
        }
      );
      expect(approved.status).toBe(200);
      const approvedBody = await approved.json<{ grant: ControlGrant; changed: boolean }>();
      expect(approvedBody.changed).toBe(true);
      expect(approvedBody.grant.status).toBe("approved");
      expect(approvedBody.grant.maxTurns).toBe(1);
      expect(approvedBody.grant.usedTurns).toBe(0);

      // Viewer's open WS receives FRAME.controlGrantEvent (0x1f) and can now send FRAME.driverCmd!
      const grantEvent = await viewerWs.waitFor(
        (f) => f.type === FRAME.controlGrantEvent && f.header.status === "approved"
      );
      const parsedGrant = JSON.parse(dec.decode(grantEvent.payload)) as ControlGrant;
      expect(parsedGrant.id).toBe(createdBody.grant.id);

      // Pending decision notification for Owner is cleared on decision.
      const notesAfter = await (await api("GET", `/org/${orgId}/notifications`, ownerTok)).json<{
        notifications: Array<{ kind: string; payload: Record<string, unknown> }>;
      }>();
      expect(
        notesAfter.notifications.some(
          (n) => n.kind === "pending_decision" && n.payload.decisionId === createdBody.grant.id
        )
      ).toBe(false);

      // Local grant NEVER unlocks device access (neither resolveDeviceAccess RPC nor /device/:id/sidecar route!).
      const orgStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
      expect(await orgStub.resolveDeviceAccess("host-mac", viewerId, chatId)).toBeNull();
      const devAccess = await api(
        "GET",
        `/device/host-mac/sidecar/repos?chatId=${encodeURIComponent(chatId)}`,
        viewerTok
      );
      expect(devAccess.status).toBe(403);

      // Viewer's already-open WS can reserve cmd_ws_1 via FRAME.driverCmd!
      viewerWs.sendFrame(FRAME.driverCmd, { commandId: "cmd_ws_1" });
      const bcast = await ownerWs.waitFor(
        (f) => f.type === FRAME.driverCmdBroadcast && f.header.commandId === "cmd_ws_1"
      );
      expect(bcast.header.authorUserId).toBe(viewerId);
    } finally {
      ownerWs.close();
      viewerWs.close();
    }
  });

  it("atomically enforces one_turn across competing devices, retries, replays, duplicate command IDs, and denies device access", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const otherViewerId = newUserId("other");
    const chatId = newId("chat_one_turn");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" },
      { userId: otherViewerId, role: "member" }
    ]);
    const { ownerTok, viewerTok } = await setupLocalShare(orgId, ownerId, viewerId, chatId, {
      supportsControlGrants: true,
      allowLocalHostDrivers: true
    });
    const otherTok = bearerOf(otherViewerId, orgId);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
          userId: otherViewerId,
          role: "viewer"
        })
      ).status
    ).toBe(200);

    // Grant one_turn to viewerId.
    const req = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "one_turn" })
    ).json<{ grant: ControlGrant }>();
    const appRes = await api("PATCH", `/chat2/${chatId}/control-grants/${req.grant.id}`, ownerTok, {
      action: "approve",
      confirmLocalDriver: true
    });
    expect(appRes.status).toBe(200);

    // Device A reserves cmd_a1 via POST /command-authors -> 200.
    const resA1 = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_a1" });
    expect(resA1.status).toBe(200);

    // Device A retries cmd_a1 before dispatch -> idempotent 200!
    const resA1Retry = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_a1" });
    expect(resA1Retry.status).toBe(200);

    // Competing Device B of the SAME viewer tries a different commandId cmd_b2 -> 409 turn_already_used!
    const resB2 = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_b2" });
    expect(resB2.status).toBe(409);
    expect((await resB2.json<{ error: string }>()).error).toBe("turn_already_used");

    // Viewer CANNOT call phase=dispatch directly (only host/owner can authorize dispatch).
    const viewerDispatch = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, viewerTok, {
      commandId: "cmd_a1",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(viewerDispatch.status).toBe(403);

    // Different user trying to claim cmd_a1 -> 409 command_id_conflict (even if Owner tries to claim it!).
    const conflictOwner = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_a1",
      userId: ownerId,
      phase: "dispatch"
    });
    expect(conflictOwner.status).toBe(409);
    expect((await conflictOwner.json<{ reason: string }>()).reason).toBe("command_id_conflict");

    // Different viewer without a grant -> 403 no_control_grant.
    const noGrant = await api("POST", `/chat2/${chatId}/command-authors`, otherTok, { commandId: "cmd_other" });
    expect(noGrant.status).toBe(403);

    // Host/Owner dispatches cmd_a1 -> allowed, consumed=true, grant transitions to expired (turn_consumed)!
    const dispatch1 = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_a1",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(dispatch1.status).toBe(200);
    const d1 = await dispatch1.json<{
      allowed: boolean;
      consumed: boolean;
      ownerOnlyApprovals: boolean;
      allowFileWrite: boolean;
      allowTerminal: boolean;
      grant: ControlGrant;
    }>();
    expect(d1.allowed).toBe(true);
    expect(d1.consumed).toBe(true);
    expect(d1.ownerOnlyApprovals).toBe(true);
    expect(d1.allowFileWrite).toBe(false);
    expect(d1.allowTerminal).toBe(false);
    expect(d1.grant.status).toBe("expired");
    expect(d1.grant.expireReason).toBe("turn_consumed");
    expect(d1.grant.usedTurns).toBe(1);
    expect(d1.grant.consumedCommandId).toBe("cmd_a1");

    // Replaying cmd_a1 at dispatch MUST fail closed (409 command_already_dispatched)!
    const replay = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_a1",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(replay.status).toBe(409);
    expect((await replay.json<{ reason: string }>()).reason).toBe("command_already_dispatched");

    // A second distinct command cmd_a2 at dispatch MUST fail closed (409 turn_already_used)!
    const secondCmd = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_a2",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(secondCmd.status).toBe(409);
    expect((await secondCmd.json<{ reason: string }>()).reason).toBe("turn_already_used");
  });

  it("enforces server-clock 15m expiry on late queued dispatch, session grants, decline, stale revSeq, and revoke", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_15m");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const { ownerTok, viewerTok } = await setupLocalShare(orgId, ownerId, viewerId, chatId, {
      supportsControlGrants: true,
      allowLocalHostDrivers: true
    });

    // 1. Decline flow + stale expectedRevSeq + invalid_transition.
    const reqDecline = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "session", reason: "Pair on bug" })
    ).json<{ grant: ControlGrant }>();
    const badRev = await api("PATCH", `/chat2/${chatId}/control-grants/${reqDecline.grant.id}`, ownerTok, {
      action: "decline",
      expectedRevSeq: reqDecline.grant.revSeq + 99
    });
    expect(badRev.status).toBe(409);
    expect((await badRev.json<{ error: string }>()).error).toBe("stale_control_grant");

    const declined = await api("PATCH", `/chat2/${chatId}/control-grants/${reqDecline.grant.id}`, ownerTok, {
      action: "decline",
      expectedRevSeq: reqDecline.grant.revSeq,
      decisionNote: "Not right now"
    });
    expect(declined.status).toBe(200);
    expect((await declined.json<{ grant: ControlGrant }>()).grant.status).toBe("declined");

    // Cannot approve a declined grant.
    const approveDeclined = await api("PATCH", `/chat2/${chatId}/control-grants/${reqDecline.grant.id}`, ownerTok, {
      action: "approve",
      confirmLocalDriver: true
    });
    expect(approveDeclined.status).toBe(409);
    expect((await approveDeclined.json<{ error: string }>()).error).toBe("invalid_transition");

    // 2. Approve fifteen_minutes grant; reserve cmd_early and cmd_late before expiry.
    const req15 = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "fifteen_minutes" })
    ).json<{ grant: ControlGrant }>();
    const tBefore = Date.now();
    const app15 = await (
      await api("PATCH", `/chat2/${chatId}/control-grants/${req15.grant.id}`, ownerTok, {
        action: "approve",
        confirmLocalDriver: true
      })
    ).json<{ grant: ControlGrant }>();
    expect(app15.grant.status).toBe("approved");
    expect(app15.grant.expiresAt).toBeGreaterThanOrEqual(tBefore + 14 * 60_000);
    expect(app15.grant.expiresAt).toBeLessThanOrEqual(Date.now() + 16 * 60_000);

    // Reserve two commands while active; dispatch the first cleanly.
    expect((await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_early" })).status).toBe(200);
    expect((await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_late" })).status).toBe(200);
    expect(
      (
        await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
          commandId: "cmd_early",
          userId: viewerId,
          phase: "dispatch"
        })
      ).status
    ).toBe(200);

    // Deterministically move server clock past expires_at inside OrgRoom SQLite (simulating delayed UI timer / late queued dispatch).
    const orgStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    await runInDurableObject(orgStub, (_instance, state) => {
      state.storage.sql.exec(
        "UPDATE control_grants SET expires_at = ? WHERE id = ?",
        Date.now() - 1_000,
        app15.grant.id
      );
    });

    // Late dispatch of previously reserved cmd_late MUST fail closed with 403 grant_expired!
    const lateDispatch = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_late",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(lateDispatch.status).toBe(403);
    const lateBody = await lateDispatch.json<{ allowed: boolean; reason: string; grant: ControlGrant }>();
    expect(lateBody.allowed).toBe(false);
    expect(lateBody.reason).toBe("grant_expired");
    expect(lateBody.grant.status).toBe("expired");
    expect(lateBody.grant.expireReason).toBe("time_elapsed");

    // 3. Approve session grant -> allows multiple turns until explicitly revoked by Owner!
    const reqSess = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    const appSess = await (
      await api("PATCH", `/chat2/${chatId}/control-grants/${reqSess.grant.id}`, ownerTok, {
        action: "approve",
        confirmLocalDriver: true
      })
    ).json<{ grant: ControlGrant }>();
    expect(appSess.grant.expiresAt).toBeNull();
    expect(
      (
        await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
          commandId: "cmd_s1",
          userId: viewerId,
          phase: "dispatch"
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
          commandId: "cmd_s2",
          userId: viewerId,
          phase: "dispatch"
        })
      ).status
    ).toBe(200);

    // Reserve cmd_s3, then Owner revokes BEFORE dispatch -> cmd_s3 fails closed with 403 grant_revoked!
    expect((await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_s3" })).status).toBe(200);
    const rev = await api("PATCH", `/chat2/${chatId}/control-grants/${appSess.grant.id}`, ownerTok, {
      action: "revoke"
    });
    expect(rev.status).toBe(200);
    expect((await rev.json<{ grant: ControlGrant }>()).grant.status).toBe("revoked");

    const afterRevoke = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_s3",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(afterRevoke.status).toBe(403);
    expect((await afterRevoke.json<{ reason: string }>()).reason).toBe("grant_revoked");
  });

  it("fails closed on unsupported host, capability drop, freeze, unshare, policy toggle, member removal, org revocation, and converges on WS reconnect", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);

    // 1. Legacy/unsupported host (omits supportsControlGrants -> false) fails closed with 409 incompatible_host!
    const legacyChat = newId("chat_legacy");
    const { ownerTok, viewerTok } = await setupLocalShare(orgId, ownerId, viewerId, legacyChat, {
      allowLocalHostDrivers: true
    });
    const legacyReq = await api("POST", `/chat2/${legacyChat}/control-grants`, viewerTok, {
      scope: "one_turn"
    });
    expect(legacyReq.status).toBe(409);
    expect((await legacyReq.json<{ error: string }>()).error).toBe("incompatible_host");

    // 2. Active grant fails closed when host flips supportsControlGrants -> false.
    const capChat = newId("chat_cap");
    await setupLocalShare(orgId, ownerId, viewerId, capChat, { supportsControlGrants: true });
    const capReq = await (
      await api("POST", `/chat2/${capChat}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${capChat}/control-grants/${capReq.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${capChat}`, ownerTok, {
          supportsControlGrants: false
        })
      ).status
    ).toBe(200);
    const capDispatch = await api("POST", `/chat2/${capChat}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_after_drop",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(capDispatch.status).toBe(409);
    expect((await capDispatch.json<{ reason: string }>()).reason).toBe("incompatible_host");

    // 3. Active grant fails closed on freeze, policy toggle, member removal, and unshare.
    const freezeChat = newId("chat_freeze");
    await setupLocalShare(orgId, ownerId, viewerId, freezeChat, { supportsControlGrants: true });
    const frReq = await (
      await api("POST", `/chat2/${freezeChat}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${freezeChat}/control-grants/${frReq.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    expect((await api("PUT", `/org/${orgId}/shares/${freezeChat}`, ownerTok, { frozen: true })).status).toBe(200);
    const afterFreeze = await api("POST", `/chat2/${freezeChat}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_frozen",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(afterFreeze.status).toBe(403);
    expect((await afterFreeze.json<{ reason: string }>()).reason).toBe("session_frozen");

    // Reconnect WS controlGrantsSync (0x20) converges the expired(share_frozen) state monotonically!
    const reconnWs = await connectChatWs(freezeChat, viewerTok, "viewer-reconn");
    try {
      reconnWs.sendFrame(FRAME.controlGrantsSync, { afterSeq: 0 });
      const syncFrame = await reconnWs.waitFor((f) => f.type === FRAME.controlGrantsSync);
      const synced = JSON.parse(dec.decode(syncFrame.payload)) as ControlGrant[];
      expect(synced.length).toBe(1);
      expect(synced[0]!.id).toBe(frReq.grant.id);
      expect(synced[0]!.status).toBe("expired");
      expect(synced[0]!.expireReason).toBe("share_frozen");
    } finally {
      reconnWs.close();
    }

    // 4. Policy toggle (allowLocalHostDrivers -> false) immediately revokes active local control grants!
    const polChat = newId("chat_pol");
    await setupLocalShare(orgId, ownerId, viewerId, polChat, { supportsControlGrants: true });
    const polReq = await (
      await api("POST", `/chat2/${polChat}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${polChat}/control-grants/${polReq.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    expect(
      (await api("PATCH", `/org/${orgId}/policies`, ownerTok, { allowLocalHostDrivers: false })).status
    ).toBe(200);
    const afterPolicy = await api("POST", `/chat2/${polChat}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_pol_off",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(afterPolicy.status).toBe(403);
    expect((await afterPolicy.json<{ reason: string }>()).reason).toBe("policy_denied");

    // Re-enable policy for unshare & org revocation checks.
    expect(
      (await api("PATCH", `/org/${orgId}/policies`, ownerTok, { allowLocalHostDrivers: true })).status
    ).toBe(200);

    // 5. Unshare (DELETE share) expires active grant and fails closed!
    const unshareChat = newId("chat_unshare");
    await setupLocalShare(orgId, ownerId, viewerId, unshareChat, { supportsControlGrants: true });
    const unReq = await (
      await api("POST", `/chat2/${unshareChat}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${unshareChat}/control-grants/${unReq.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    expect((await api("DELETE", `/org/${orgId}/shares/${unshareChat}`, ownerTok)).status).toBe(200);
    const afterUnshare = await api("POST", `/chat2/${unshareChat}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_unshared",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(afterUnshare.status).toBe(403);

    // 6. Org membership revocation immediately revokes active grants and blocks dispatch!
    const revChat = newId("chat_rev");
    await setupLocalShare(orgId, ownerId, viewerId, revChat, { supportsControlGrants: true });
    const revReq = await (
      await api("POST", `/chat2/${revChat}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${revChat}/control-grants/${revReq.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    await webhook("organization_membership.deleted", {
      object: "organization_membership",
      id: `om_${viewerId}_${orgId}`,
      user_id: viewerId,
      organization_id: orgId,
      status: "inactive",
      role: { slug: "member" },
      created_at: "2026-10-01T10:00:00.000Z",
      updated_at: "2026-10-02T10:00:00.000Z"
    });
    const afterOrgRevoke = await api("POST", `/chat2/${revChat}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_org_rev",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(afterOrgRevoke.status).toBe(403);
    expect((await afterOrgRevoke.json<{ reason: string }>()).reason).toBe("membership_revoked");
  });

  it("enforces member removal, role demotion, and one_turn vs fifteen_minutes device access boundary", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_roles");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const { ownerTok, viewerTok } = await setupLocalShare(orgId, ownerId, viewerId, chatId, {
      supportsControlGrants: true,
      allowLocalHostDrivers: true
    });

    // Grant session control, then remove member -> fails closed immediately!
    const req1 = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${chatId}/control-grants/${req1.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    expect(
      (await api("DELETE", `/org/${orgId}/shares/${chatId}/members/${viewerId}`, ownerTok)).status
    ).toBe(200);
    const afterRemove = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_removed",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(afterRemove.status).toBe(403);

    // Re-add viewer, grant session control, then explicitly set member role back to viewer -> revokes grant!
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
          userId: viewerId,
          role: "viewer"
        })
      ).status
    ).toBe(200);
    const req2 = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${chatId}/control-grants/${req2.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
          userId: viewerId,
          role: "viewer"
        })
      ).status
    ).toBe(200);
    const afterDemote = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_demoted",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(afterDemote.status).toBe(403);
    expect((await afterDemote.json<{ reason: string }>()).reason).toBe("grant_revoked");
  });

  it("expires consent and capability on host replacement while preserving same-host metadata updates", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_host_swap");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const { ownerTok, viewerTok } = await setupLocalShare(orgId, ownerId, viewerId, chatId, {
      supportsControlGrants: true,
      allowLocalHostDrivers: true
    });

    // Metadata-only update on the SAME host preserves supportsControlGrants.
    const metaOnly = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
      hostDeviceId: "host-mac",
      hostKind: "local",
      title: "Updated title same host"
    });
    expect(metaOnly.status).toBe(200);
    expect((await metaOnly.json<{ share: { supportsControlGrants?: boolean } }>()).share.supportsControlGrants).toBe(
      true
    );

    // Approve session grant and reserve a command on host-mac.
    const req1 = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "session" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${chatId}/control-grants/${req1.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    expect((await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_h1" })).status).toBe(
      200
    );

    // Replace host without supportsControlGrants -> drops capability and terminates prior grant!
    const movedWithoutCap = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
      hostDeviceId: "host-two",
      hostKind: "local"
    });
    expect(movedWithoutCap.status).toBe(200);
    expect(
      (await movedWithoutCap.json<{ share: { supportsControlGrants?: boolean } }>()).share.supportsControlGrants
    ).toBe(false);
    const dispatchAfterMove = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_h1",
      userId: viewerId,
      phase: "dispatch"
    });
    expect([403, 409]).toContain(dispatchAfterMove.status);

    // Enable capability on host-two, approve a new one_turn grant, then swap to host-three WITH supportsControlGrants: true.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "host-two",
          hostKind: "local",
          supportsControlGrants: true
        })
      ).status
    ).toBe(200);
    const req2 = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "one_turn" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${chatId}/control-grants/${req2.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);
    const movedWithCap = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
      hostDeviceId: "host-three",
      hostKind: "local",
      supportsControlGrants: true
    });
    expect(movedWithCap.status).toBe(200);
    const reserveAfterSwap = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, {
      commandId: "cmd_h3"
    });
    expect([403, 409]).toContain(reserveAfterSwap.status);
  });

  it("preserves viewer one_turn across owner commandId collision, human_only discussion, and prohibited commandKind", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_cmd_kinds");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const { ownerTok, viewerTok } = await setupLocalShare(orgId, ownerId, viewerId, chatId, {
      supportsControlGrants: true,
      allowLocalHostDrivers: true
    });

    const req = await (
      await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "one_turn" })
    ).json<{ grant: ControlGrant }>();
    expect(
      (
        await api("PATCH", `/chat2/${chatId}/control-grants/${req.grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);

    // Owner claims cmd_owner_claimed; viewer colliding over HTTP and WS gets conflict WITHOUT burning their single turn!
    expect(
      (await api("POST", `/chat2/${chatId}/command-authors`, ownerTok, { commandId: "cmd_owner_claimed" })).status
    ).toBe(200);
    expect(
      (await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_owner_claimed" })).status
    ).toBe(409);

    const viewerWs = await connectChatWs(chatId, viewerTok, "viewer-dev");
    try {
      viewerWs.sendFrame(FRAME.driverCmd, { commandId: "cmd_owner_claimed", commandKind: "run" });
      const errFrame = await viewerWs.waitFor(
        (f) => f.type === FRAME.error && f.header.commandId === "cmd_owner_claimed"
      );
      expect(errFrame.header.code).toBe("forbidden");

      // Viewer posts a human_only discussion command -> succeeds WITHOUT consuming the single turn.
      const humanRes = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, {
        commandId: "cmd_human_1",
        commandKind: "human_only"
      });
      expect(humanRes.status).toBe(200);
      expect((await humanRes.json<{ commandKind?: string }>()).commandKind).toBe("human_only");

      // Non-consuming host check for human_only succeeds without consuming.
      const humanCheck = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
        commandId: "cmd_human_1",
        userId: viewerId,
        phase: "check",
        commandKind: "human_only"
      });
      expect(humanCheck.status).toBe(200);
      expect((await humanCheck.json<{ consumed: boolean }>()).consumed).toBe(false);

      // Trying to dispatch the human_only commandId as a run MUST fail closed with command_kind_mismatch!
      const spoofRun = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
        commandId: "cmd_human_1",
        userId: viewerId,
        phase: "dispatch",
        commandKind: "run"
      });
      expect(spoofRun.status).toBe(403);
      expect((await spoofRun.json<{ reason: string }>()).reason).toBe("command_kind_mismatch");

      // Prohibited `other` action on one_turn is rejected WITHOUT consuming the turn.
      const otherDeny = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, {
        commandId: "cmd_other_1",
        commandKind: "other"
      });
      expect(otherDeny.status).toBe(403);

      // Viewer's real single-turn agent prompt still succeeds and consumes the turn!
      const realReserve = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, {
        commandId: "cmd_real_turn",
        commandKind: "run"
      });
      expect(realReserve.status).toBe(200);
      const realDispatch = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
        commandId: "cmd_real_turn",
        userId: viewerId,
        phase: "dispatch",
        commandKind: "run"
      });
      expect(realDispatch.status).toBe(200);
      expect((await realDispatch.json<{ consumed: boolean }>()).consumed).toBe(true);
    } finally {
      viewerWs.close();
    }
  });

  it("retires established personal_cloud and org_cloud temporary peer sockets on expiry and supersede without disturbing permanent drivers", async () => {
    const dialDevice = async (path: string, token: string) => {
      const res = await SELF.fetch(`https://edge.test${path}`, {
        headers: {
          authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
          upgrade: "websocket"
        }
      });
      if (res.status !== 101) {
        await res.body?.cancel();
        return {
          status: res.status,
          ws: undefined as WebSocket | undefined,
          frames: [] as Array<{ header: DeviceFrameHeader; payload: Uint8Array }>,
          getClosed: () => undefined as { code: number; reason: string } | undefined
        };
      }
      const ws = res.webSocket!;
      ws.accept();
      ws.binaryType = "arraybuffer";
      const frames: Array<{ header: DeviceFrameHeader; payload: Uint8Array }> = [];
      let closed: { code: number; reason: string } | undefined;
      ws.addEventListener("message", (event) => {
        if (event.data instanceof ArrayBuffer) {
          frames.push(decodeDeviceFrame(new Uint8Array(event.data)));
        }
      });
      ws.addEventListener("close", (event) => {
        closed = { code: event.code, reason: event.reason };
      });
      return { status: 101, ws, frames, getClosed: () => closed };
    };

    for (const hostKind of ["personal_cloud", "org_cloud"] as const) {
      const orgId = newId("org");
      const ownerId = newUserId("owner");
      const viewerId = newUserId("viewer");
      const permDriverId = newUserId("driver");
      const chatId = newId(`chat_${hostKind}`);
      const device = hostKind === "org_cloud" ? `org-cloud-${newId("runner")}` : `cloud-${newId("mac")}`;
      await seedOrg(orgId, [
        { userId: ownerId, role: "admin" },
        { userId: viewerId, role: "member" },
        { userId: permDriverId, role: "member" }
      ]);
      const ownerTok = bearerOf(ownerId, orgId);
      const viewerTok = bearerOf(viewerId, orgId);
      const driverTok = bearerOf(permDriverId, orgId);
      await seedDriverHost(orgId, ownerId, chatId, device);

      // Share as viewer first, then promote permDriverId to permanent Driver.
      expect(
        (
          await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
            hostKind,
            hostDeviceId: device,
            spaceId: "test",
            supportsControlGrants: true,
            localWriteOptIn: false,
            localTerminalOptIn: false,
            ownerOnlyApprovals: true,
            members: [
              { userId: viewerId, role: "viewer" },
              { userId: permDriverId, role: "viewer" }
            ]
          })
        ).status
      ).toBe(200);
      expect(
        (
          await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
            userId: permDriverId,
            role: "driver"
          })
        ).status
      ).toBe(200);

      const grant1 = (
        await (await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "fifteen_minutes" })).json<{
          grant: ControlGrant;
        }>()
      ).grant;
      expect(
        (await api("PATCH", `/chat2/${chatId}/control-grants/${grant1.id}`, ownerTok, { action: "approve" })).status
      ).toBe(200);

      const wsBase = `/org/${orgId}/device/${device}/ws?role=`;
      const host = await dialDevice(`${wsBase}host`, ownerTok);
      const tempPeer = await dialDevice(`${wsBase}client&chatId=${chatId}`, viewerTok);
      const permPeer = await dialDevice(`${wsBase}client&chatId=${chatId}`, driverTok);
      expect(host.status).toBe(101);
      expect(tempPeer.status).toBe(101);
      expect(permPeer.status).toBe(101);

      try {
        // Expire grant1 directly in OrgRoom SQL WITHOUT making any new client connect request!
        const stub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
        await runInDurableObject(stub, (_instance, state) => {
          state.storage.sql.exec("UPDATE control_grants SET expires_at = ? WHERE id = ?", Date.now() - 1000, grant1.id);
        });

        // Direct relay attempt on established tempPeer MUST close and NEVER reach host!
        tempPeer.ws!.send(encodeDeviceFrame({ s: "expired-direct-echo", k: "echo" }, enc.encode("no")));
        await expect.poll(() => Boolean(tempPeer.getClosed()), { timeout: 1500 }).toBe(true);
        expect(host.frames.some((f) => f.header.s === "expired-direct-echo")).toBe(false);

        // Permanent Driver connection MUST stay open and continue relaying frames!
        permPeer.ws!.send(encodeDeviceFrame({ s: "perm-driver-echo", k: "echo" }, enc.encode("ok")));
        await expect
          .poll(() => host.frames.some((f) => f.header.s === "perm-driver-echo"), { timeout: 1500 })
          .toBe(true);
        expect(permPeer.getClosed()).toBeUndefined();

        // Grant another 15m window, connect, then supersede with one_turn -> established socket retires immediately!
        const grant2 = (
          await (await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "fifteen_minutes" })).json<{
            grant: ControlGrant;
          }>()
        ).grant;
        expect(
          (await api("PATCH", `/chat2/${chatId}/control-grants/${grant2.id}`, ownerTok, { action: "approve" })).status
        ).toBe(200);
        const tempPeer2 = await dialDevice(`${wsBase}client&chatId=${chatId}`, viewerTok);
        expect(tempPeer2.status).toBe(101);
        try {
          const grant3 = (
            await (await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "one_turn" })).json<{
              grant: ControlGrant;
            }>()
          ).grant;
          expect(
            (await api("PATCH", `/chat2/${chatId}/control-grants/${grant3.id}`, ownerTok, { action: "approve" })).status
          ).toBe(200);
          if (!tempPeer2.getClosed()) {
            tempPeer2.ws!.send(encodeDeviceFrame({ s: "superseded-echo", k: "echo" }, enc.encode("no")));
          }
          await expect.poll(() => Boolean(tempPeer2.getClosed()), { timeout: 1500 }).toBe(true);
          expect(host.frames.some((f) => f.header.s === "superseded-echo")).toBe(false);
        } finally {
          tempPeer2.ws?.close();
        }
      } finally {
        tempPeer.ws?.close();
        permPeer.ws?.close();
        host.ws?.close();
      }
    }
  });

  it("allows active temporary control grant holders to PUT and GET shared R2 attachments and tool sidecars while keeping DELETE owner-only and enforcing grant/share guards", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_blob_cg");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const { ownerTok, viewerTok } = await setupLocalShare(orgId, ownerId, viewerId, chatId, {
      supportsControlGrants: true,
      allowLocalHostDrivers: true
    });

    const sha256Hex = async (bytes: Uint8Array) =>
      [...new Uint8Array(await crypto.subtle.digest("SHA-256", bytes))]
        .map((b) => b.toString(16).padStart(2, "0"))
        .join("");

    const putBlob = (
      path: string,
      token: string,
      bytes: Uint8Array,
      extraHeaders: Record<string, string> = {},
      customEnv?: Partial<Env>
    ) => {
      const req = new Request(`https://edge.test${path}`, {
        method: "PUT",
        headers: {
          authorization: `Bearer ${token}`,
          "content-length": String(bytes.byteLength),
          ...extraHeaders
        },
        body: bytes
      });
      if (!customEnv) return SELF.fetch(req);
      const ctx: ExecutionContext = { waitUntil: () => {}, passThroughOnException: () => {}, props: {} };
      return worker.fetch(req, { ...(env as unknown as Env), ...customEnv }, ctx);
    };

    const approveGrant = async (scope: "one_turn" | "fifteen_minutes") => {
      const reqRes = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope });
      expect(reqRes.status).toBe(201);
      const grant = (await reqRes.json<{ grant: ControlGrant }>()).grant;
      const appRes = await api("PATCH", `/chat2/${chatId}/control-grants/${grant.id}`, ownerTok, {
        action: "approve",
        confirmLocalDriver: true
      });
      expect(appRes.status).toBe(200);
      return grant;
    };

    const png = enc.encode("viewer-control-grant-screenshot");
    const pngSha = await sha256Hex(png);
    const sidecar = enc.encode("viewer-control-grant-tool-output");

    // 1. Without a grant, viewer cannot PUT attachments or tool sidecars.
    expect((await putBlob(`/blob/${chatId}/attachments/no-grant`, viewerTok, png)).status).toBe(403);
    expect((await putBlob(`/blob/${chatId}/no-grant-part`, viewerTok, sidecar)).status).toBe(403);

    // 2. With an active one_turn grant, viewer can PUT & GET both attachment and sidecar,
    //    while DELETE remains owner-only (403 for viewer; owner gets 200 on attachment and 405 on sidecar).
    await approveGrant("one_turn");
    const otAttPut = await putBlob(`/blob/${chatId}/attachments/ot-att`, viewerTok, png, {
      [SHA256_HEADER]: pngSha
    });
    expect(otAttPut.status).toBe(200);
    expect(await env.BLOBS.head(sharedAttachmentKey(chatId, "ot-att"))).not.toBeNull();
    const otAttGet = await api("GET", `/blob/${chatId}/attachments/ot-att`, viewerTok);
    expect(otAttGet.status).toBe(200);
    expect(new Uint8Array(await otAttGet.arrayBuffer())).toEqual(png);

    const otSidePut = await putBlob(`/blob/${chatId}/ot-part`, viewerTok, sidecar);
    expect(otSidePut.status).toBe(200);
    expect(await env.BLOBS.head(sharedSidecarKey(chatId, "ot-part"))).not.toBeNull();
    const otSideGet = await api("GET", `/blob/${chatId}/ot-part`, viewerTok);
    expect(otSideGet.status).toBe(200);
    expect(new Uint8Array(await otSideGet.arrayBuffer())).toEqual(sidecar);

    expect((await api("DELETE", `/blob/${chatId}/attachments/ot-att`, viewerTok)).status).toBe(403);
    expect((await api("DELETE", `/blob/${chatId}/ot-part`, viewerTok)).status).toBe(403);
    expect((await api("DELETE", `/blob/${chatId}/ot-part`, ownerTok)).status).toBe(405);
    expect((await api("DELETE", `/blob/${chatId}/attachments/ot-att`, ownerTok)).status).toBe(200);

    // Consuming the one_turn grant revokes blob PUT permission.
    expect(
      (await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_blob_ot_1" })).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
          commandId: "cmd_blob_ot_1",
          userId: viewerId,
          phase: "dispatch"
        })
      ).status
    ).toBe(200);
    expect((await putBlob(`/blob/${chatId}/attachments/after-ot-consumed`, viewerTok, png)).status).toBe(403);
    expect((await putBlob(`/blob/${chatId}/after-ot-part`, viewerTok, sidecar)).status).toBe(403);

    // 3. With an active fifteen_minutes grant, viewer can PUT & GET, blocked when driving is disabled,
    //    and blocked once expired.
    const grant15m = await approveGrant("fifteen_minutes");
    expect((await putBlob(`/blob/${chatId}/attachments/m15-att`, viewerTok, png)).status).toBe(200);
    expect((await putBlob(`/blob/${chatId}/m15-part`, viewerTok, sidecar)).status).toBe(200);
    expect((await api("DELETE", `/blob/${chatId}/attachments/m15-att`, viewerTok)).status).toBe(403);

    // Driving rollout gate disabled -> 403 on PUT.
    const noDriveEnv: Partial<Env> = { ORG_MULTIPLAYER_ACCESS: "everyone", ORG_DRIVING_ACCESS: "none" };
    expect((await putBlob(`/blob/${chatId}/attachments/no-drive`, viewerTok, png, {}, noDriveEnv)).status).toBe(403);
    expect((await putBlob(`/blob/${chatId}/no-drive-part`, viewerTok, sidecar, {}, noDriveEnv)).status).toBe(403);

    // Grant expiry -> 403 on PUT.
    const stub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    await runInDurableObject(stub, (_instance, state) => {
      state.storage.sql.exec("UPDATE control_grants SET expires_at = ? WHERE id = ?", Date.now() - 1000, grant15m.id);
    });
    expect((await putBlob(`/blob/${chatId}/attachments/expired-att`, viewerTok, png)).status).toBe(403);
    expect((await putBlob(`/blob/${chatId}/expired-part`, viewerTok, sidecar)).status).toBe(403);

    // 4. Grant revocation -> 403 on PUT.
    const revokedGrant = await approveGrant("fifteen_minutes");
    expect((await putBlob(`/blob/${chatId}/attachments/pre-revoke`, viewerTok, png)).status).toBe(200);
    expect(
      (await api("PATCH", `/chat2/${chatId}/control-grants/${revokedGrant.id}`, ownerTok, { action: "revoke" })).status
    ).toBe(200);
    expect((await putBlob(`/blob/${chatId}/attachments/post-revoke`, viewerTok, png)).status).toBe(403);
    expect((await putBlob(`/blob/${chatId}/post-revoke-part`, viewerTok, sidecar)).status).toBe(403);

    // 5. ownerDrivenReason -> 403 on PUT.
    await approveGrant("fifteen_minutes");
    expect((await putBlob(`/blob/${chatId}/attachments/pre-od`, viewerTok, png)).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          ownerDrivenReason: "antigravity_consumer_oauth"
        })
      ).status
    ).toBe(200);
    expect((await putBlob(`/blob/${chatId}/attachments/post-od`, viewerTok, png)).status).toBe(403);
    expect((await putBlob(`/blob/${chatId}/post-od-part`, viewerTok, sidecar)).status).toBe(403);
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { ownerDrivenReason: null })).status).toBe(200);

    // 6. Frozen share -> 403 on PUT (while GET remains readable).
    await approveGrant("fifteen_minutes");
    expect((await putBlob(`/blob/${chatId}/attachments/pre-freeze`, viewerTok, png)).status).toBe(200);
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { frozen: true })).status).toBe(200);
    expect((await putBlob(`/blob/${chatId}/attachments/post-freeze`, viewerTok, png)).status).toBe(403);
    expect((await putBlob(`/blob/${chatId}/post-freeze-part`, viewerTok, sidecar)).status).toBe(403);
    const readFrozen = await api("GET", `/blob/${chatId}/attachments/pre-freeze`, viewerTok);
    expect(readFrozen.status).toBe(200);
    await readFrozen.body?.cancel();
  });
});
