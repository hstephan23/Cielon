import { env, runInDurableObject, SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import { decodeDeviceFrame, encodeDeviceFrame, type DeviceFrameHeader } from "../../src/device-room";
import { orgRoomName } from "../../src/org-policies";
import {
  CLAUDE_OWNER_DRIVEN_TOS_MESSAGE,
  CODEX_OWNER_DRIVEN_TOS_MESSAGE,
  OWNER_DRIVEN_TOS_MESSAGE,
  UNVERIFIED_PROVIDER_AUTH_OWNER_DRIVEN_MESSAGE,
  ownerDrivenTosMessage,
  type ControlGrant,
  type OwnerDrivenReason,
  type ShareRecord
} from "../../src/share-types";
import { signWorkOsPayload } from "../../src/user-directory";
import { readySession, runnerToken, seedDriverHost } from "./cloud-helpers";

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

describe("Multiplayer owner-driven shares & control-grant reservation release", () => {
  it("defaults ownerDrivenReason to null, validates PUT payloads, preserves/clears on host changes, and leaves normal flows unaffected", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const localChat = newId("chat_local_odr");
    const orgCloudChat = newId("chat_orgcloud_odr");
    const orgCloudDevice = `org-cloud-${newId("runner")}`;
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);

    expect(
      (await api("PATCH", `/org/${orgId}/policies`, ownerTok, { allowLocalHostDrivers: true })).status
    ).toBe(200);

    // 1. Default share without ownerDrivenReason has ownerDrivenReason: null and normal flows work unchanged.
    const initWs = await connectChatWs(localChat, ownerTok, "host-mac");
    initWs.close();
    const putDefault = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
      hostDeviceId: "host-mac",
      hostKind: "local",
      title: "Default share",
      orgRole: "none",
      ownerOnlyApprovals: true,
      supportsControlGrants: true,
      members: [{ userId: viewerId, role: "viewer" }]
    });
    expect(putDefault.status).toBe(200);
    const defaultShare = (await putDefault.json<{ share: ShareRecord }>()).share;
    expect(defaultShare.ownerDrivenReason).toBeNull();

    const fetched = await (await api("GET", `/org/${orgId}/shares/${localChat}`, viewerTok)).json<{
      share: ShareRecord;
    }>();
    expect(fetched.share.ownerDrivenReason).toBeNull();

    // 2. Reject unknown strings and non-strings with 400 invalid_owner_driven_reason.
    const badString = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
      ownerDrivenReason: "unknown_provider"
    });
    expect(badString.status).toBe(400);
    expect((await badString.json<{ error: string }>()).error).toBe("invalid_owner_driven_reason");

    const badType = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
      ownerDrivenReason: 42
    });
    expect(badType.status).toBe(400);
    expect((await badType.json<{ error: string }>()).error).toBe("invalid_owner_driven_reason");

    // 3. Reject ownerDrivenReason on org_cloud shares.
    await seedDriverHost(orgId, ownerId, orgCloudChat, orgCloudDevice);
    const badOrgCloud = await api("PUT", `/org/${orgId}/shares/${orgCloudChat}`, ownerTok, {
      hostDeviceId: orgCloudDevice,
      hostKind: "org_cloud",
      spaceId: "test",
      title: "Org cloud share",
      ownerDrivenReason: "antigravity_consumer_oauth"
    });
    expect(badOrgCloud.status).toBe(400);
    expect((await badOrgCloud.json<{ error: string }>()).error).toBe("invalid_owner_driven_reason");

    // 4. Set antigravity_consumer_oauth, preserve on metadata-only omit, clear on host change, clear via "" and null.
    const setReason = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
      ownerDrivenReason: "antigravity_consumer_oauth"
    });
    expect(setReason.status).toBe(200);
    expect((await setReason.json<{ share: ShareRecord }>()).share.ownerDrivenReason).toBe(
      "antigravity_consumer_oauth"
    );

    // Verify /acl-sync propagated ownerDrivenReason into ChatRoom's cached ACL state.
    const chatStub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${localChat}`));
    const cachedAclAfterSet = await runInDurableObject(chatStub, (_instance, state) => {
      const row = state.storage.sql
        .exec("SELECT value FROM meta WHERE key = 'aclState'")
        .toArray()[0] as { value: string } | undefined;
      return row ? (JSON.parse(row.value) as { ownerDrivenReason?: string | null }) : null;
    });
    expect(cachedAclAfterSet?.ownerDrivenReason).toBe("antigravity_consumer_oauth");

    // Same-host metadata update omitting ownerDrivenReason preserves it.
    const metaOnly = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
      title: "Renamed while Antigravity"
    });
    expect(metaOnly.status).toBe(200);
    expect((await metaOnly.json<{ share: ShareRecord }>()).share.ownerDrivenReason).toBe(
      "antigravity_consumer_oauth"
    );

    // Changing hostDeviceId without explicitly providing ownerDrivenReason clears it to null.
    const hostSwap = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
      hostDeviceId: "host-mac-2",
      hostKind: "local",
      supportsControlGrants: true
    });
    expect(hostSwap.status).toBe(200);
    expect((await hostSwap.json<{ share: ShareRecord }>()).share.ownerDrivenReason).toBeNull();

    // Setting again and clearing with empty string "".
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
          ownerDrivenReason: "antigravity_consumer_oauth"
        })
      ).status
    ).toBe(200);
    const clearEmpty = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
      ownerDrivenReason: ""
    });
    expect(clearEmpty.status).toBe(200);
    expect((await clearEmpty.json<{ share: ShareRecord }>()).share.ownerDrivenReason).toBeNull();

    // Setting again and clearing with explicit null.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
          ownerDrivenReason: "antigravity_consumer_oauth"
        })
      ).status
    ).toBe(200);
    const clearNull = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
      ownerDrivenReason: null
    });
    expect(clearNull.status).toBe(200);
    expect((await clearNull.json<{ share: ShareRecord }>()).share.ownerDrivenReason).toBeNull();

    const cachedAclAfterClear = await runInDurableObject(chatStub, (_instance, state) => {
      const row = state.storage.sql
        .exec("SELECT value FROM meta WHERE key = 'aclState'")
        .toArray()[0] as { value: string } | undefined;
      return row ? (JSON.parse(row.value) as { ownerDrivenReason?: string | null }) : null;
    });
    expect(cachedAclAfterClear?.ownerDrivenReason).toBeNull();
  });

  it("blocks direct & org-wide driver promotions and control grant requests/approvals with 403 provider_tos_owner_only, allows decline/revoke, and re-enables when cleared", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const newcomerId = newUserId("newcomer");
    const chatId = newId("chat_tos_gate");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" },
      { userId: newcomerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);

    expect(
      (await api("PATCH", `/org/${orgId}/policies`, ownerTok, { allowLocalHostDrivers: true })).status
    ).toBe(200);
    const initWs = await connectChatWs(chatId, ownerTok, "host-mac");
    initWs.close();

    // Creating share with ownerDrivenReason + orgRole: driver fails with 403 provider_tos_owner_only.
    const createDriverOrg = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
      hostDeviceId: "host-mac",
      hostKind: "local",
      orgRole: "driver",
      ownerOnlyApprovals: true,
      supportsControlGrants: true,
      ownerDrivenReason: "antigravity_consumer_oauth",
      confirmLocalDriver: true
    });
    expect(createDriverOrg.status).toBe(403);
    expect(await createDriverOrg.json()).toEqual({
      error: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth",
      message: OWNER_DRIVEN_TOS_MESSAGE
    });

    // Share cleanly as Viewer-only with antigravity_consumer_oauth.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "host-mac",
          hostKind: "local",
          orgRole: "viewer",
          ownerOnlyApprovals: true,
          supportsControlGrants: true,
          ownerDrivenReason: "antigravity_consumer_oauth",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    // Promoting orgRole -> driver via PUT fails with 403 provider_tos_owner_only.
    const orgPromote = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
      orgRole: "driver",
      confirmLocalDriver: true
    });
    expect(orgPromote.status).toBe(403);
    expect(await orgPromote.json()).toEqual({
      error: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth",
      message: OWNER_DRIVEN_TOS_MESSAGE
    });

    // Promoting direct viewer -> driver via PUT fails with 403 provider_tos_owner_only.
    const putDirectPromote = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
      members: [{ userId: viewerId, role: "driver" }],
      confirmLocalDriver: true
    });
    expect(putDirectPromote.status).toBe(403);
    expect(await putDirectPromote.json()).toEqual({
      error: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth",
      message: OWNER_DRIVEN_TOS_MESSAGE
    });

    // Promoting viewer -> driver via POST /members fails with 403 provider_tos_owner_only.
    const postPromote = await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
      userId: viewerId,
      role: "driver",
      confirmLocalDriver: true
    });
    expect(postPromote.status).toBe(403);
    expect(await postPromote.json()).toEqual({
      error: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth",
      message: OWNER_DRIVEN_TOS_MESSAGE
    });

    // Adding brand-new member directly as driver via POST /members fails with 403 provider_tos_owner_only.
    const postNewDriver = await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
      userId: newcomerId,
      role: "driver",
      confirmLocalDriver: true
    });
    expect(postNewDriver.status).toBe(403);
    expect(await postNewDriver.json()).toEqual({
      error: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth",
      message: OWNER_DRIVEN_TOS_MESSAGE
    });

    // Adding brand-new member as viewer still succeeds cleanly.
    const postNewViewer = await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
      userId: newcomerId,
      role: "viewer"
    });
    expect(postNewViewer.status).toBe(200);

    // Viewer requesting a control grant fails with 403 provider_tos_owner_only.
    const grantReqBlocked = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
      scope: "one_turn",
      reason: "Run tests"
    });
    expect(grantReqBlocked.status).toBe(403);
    expect(await grantReqBlocked.json()).toEqual({
      error: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth",
      message: OWNER_DRIVEN_TOS_MESSAGE
    });

    // Verify pending grant approval is blocked with 403 provider_tos_owner_only while decline & revoke remain allowed.
    expect(
      (await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { ownerDrivenReason: null })).status
    ).toBe(200);
    const pendingForDecline = (
      await (
        await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "one_turn" })
      ).json<{ grant: ControlGrant }>()
    ).grant;
    const pendingForRevoke = (
      await (
        await api("POST", `/chat2/${chatId}/control-grants`, bearerOf(newcomerId, orgId), {
          scope: "session"
        })
      ).json<{ grant: ControlGrant }>()
    ).grant;

    // Simulate owner_driven_reason becoming set while those requests are still pending.
    const orgStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    await runInDurableObject(orgStub, (_instance, state) => {
      state.storage.sql.exec(
        "UPDATE shares SET owner_driven_reason = ? WHERE chat_id = ?",
        "antigravity_consumer_oauth",
        chatId
      );
    });

    const approveBlocked = await api(
      "PATCH",
      `/chat2/${chatId}/control-grants/${pendingForDecline.id}`,
      ownerTok,
      { action: "approve", confirmLocalDriver: true }
    );
    expect(approveBlocked.status).toBe(403);
    expect(await approveBlocked.json()).toEqual({
      error: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth",
      message: OWNER_DRIVEN_TOS_MESSAGE
    });

    const declineOk = await api(
      "PATCH",
      `/chat2/${chatId}/control-grants/${pendingForDecline.id}`,
      ownerTok,
      { action: "decline", decisionNote: "Using consumer Antigravity OAuth" }
    );
    expect(declineOk.status).toBe(200);
    expect((await declineOk.json<{ grant: ControlGrant }>()).grant.status).toBe("declined");

    const revokeOk = await api(
      "PATCH",
      `/chat2/${chatId}/control-grants/${pendingForRevoke.id}`,
      ownerTok,
      { action: "revoke" }
    );
    expect(revokeOk.status).toBe(200);
    expect((await revokeOk.json<{ grant: ControlGrant }>()).grant.status).toBe("revoked");

    // Clear ownerDrivenReason -> Driver promotion (direct & org-wide) and Control Grants work again!
    expect(
      (await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { ownerDrivenReason: null })).status
    ).toBe(200);

    const reqAfterClear = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
      scope: "one_turn"
    });
    expect(reqAfterClear.status).toBe(201);
    const createdGrant = (await reqAfterClear.json<{ grant: ControlGrant }>()).grant;
    const approveAfterClear = await api(
      "PATCH",
      `/chat2/${chatId}/control-grants/${createdGrant.id}`,
      ownerTok,
      { action: "approve", confirmLocalDriver: true }
    );
    expect(approveAfterClear.status).toBe(200);
    expect((await approveAfterClear.json<{ grant: ControlGrant }>()).grant.status).toBe("approved");

    const promoteDirectAfterClear = await api(
      "POST",
      `/org/${orgId}/shares/${chatId}/members`,
      ownerTok,
      { userId: newcomerId, role: "driver", confirmLocalDriver: true }
    );
    expect(promoteDirectAfterClear.status).toBe(200);

    const promoteOrgAfterClear = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
      orgRole: "driver",
      confirmLocalDriver: true
    });
    expect(promoteOrgAfterClear.status).toBe(200);
    expect((await promoteOrgAfterClear.json<{ share: ShareRecord }>()).share.orgRole).toBe("driver");
  });

  it("preserves existing permanent drivers on harness toggle while expiring temporary grants (policy_denied), pushing sync, and evicting temporary peer DeviceRoom sockets (4403)", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const permDriverId = newUserId("driver");
    const tempViewerId = newUserId("temp_viewer");
    const pendingViewerId = newUserId("pending_viewer");
    const chatId = newId("chat_toggle");
    const device = `cloud-${newId("mac")}`;
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: permDriverId, role: "member" },
      { userId: tempViewerId, role: "member" },
      { userId: pendingViewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(permDriverId, orgId);
    const tempViewerTok = bearerOf(tempViewerId, orgId);
    const pendingViewerTok = bearerOf(pendingViewerId, orgId);

    await seedDriverHost(orgId, ownerId, chatId, device);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: device,
          spaceId: "test",
          title: "Codex thread",
          supportsControlGrants: true,
          localWriteOptIn: false,
          localTerminalOptIn: false,
          ownerOnlyApprovals: true,
          members: [
            { userId: permDriverId, role: "viewer" },
            { userId: tempViewerId, role: "viewer" },
            { userId: pendingViewerId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    // Promote permDriverId to permanent Driver before harness switch.
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
          userId: permDriverId,
          role: "driver"
        })
      ).status
    ).toBe(200);

    // Grant tempViewerId a 15-minute temporary control grant and create a pending request for pendingViewerId.
    const approvedGrant = (
      await (
        await api("POST", `/chat2/${chatId}/control-grants`, tempViewerTok, {
          scope: "fifteen_minutes",
          reason: "Inspect logs"
        })
      ).json<{ grant: ControlGrant }>()
    ).grant;
    expect(
      (
        await api("PATCH", `/chat2/${chatId}/control-grants/${approvedGrant.id}`, ownerTok, {
          action: "approve"
        })
      ).status
    ).toBe(200);

    const pendingGrant = (
      await (
        await api("POST", `/chat2/${chatId}/control-grants`, pendingViewerTok, {
          scope: "one_turn",
          reason: "Run quick check"
        })
      ).json<{ grant: ControlGrant }>()
    ).grant;

    const tempChatWs = await connectChatWs(chatId, tempViewerTok, "temp-laptop");
    const wsBase = `/org/${orgId}/device/${device}/ws?role=`;
    const host = await dialDevice(`${wsBase}host`, ownerTok);
    const tempPeer = await dialDevice(`${wsBase}client&chatId=${chatId}`, tempViewerTok);
    const permPeer = await dialDevice(`${wsBase}client&chatId=${chatId}`, driverTok);
    expect(host.status).toBe(101);
    expect(tempPeer.status).toBe(101);
    expect(permPeer.status).toBe(101);

    try {
      // Owner switches harness to consumer Antigravity OAuth on the existing share.
      const toggleOn = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
        ownerDrivenReason: "antigravity_consumer_oauth"
      });
      expect(toggleOn.status).toBe(200);
      const toggledShare = (await toggleOn.json<{ share: ShareRecord }>()).share;
      expect(toggledShare.ownerDrivenReason).toBe("antigravity_consumer_oauth");
      // Existing permanent driver MUST be preserved!
      expect(toggledShare.members.find((m) => m.userId === permDriverId)?.role).toBe("driver");

      // Both temporary and permanent driver DeviceRoom sockets MUST be closed with 4403 policy_denied
      // while ownerDrivenReason is active (permanent driver membership is preserved for when cleared)!
      await expect.poll(() => tempPeer.getClosed(), { timeout: 2000 }).toEqual({
        code: 4403,
        reason: "policy_denied"
      });
      await expect.poll(() => permPeer.getClosed(), { timeout: 2000 }).toEqual({
        code: 4403,
        reason: "policy_denied"
      });
      expect(host.getClosed()).toBeUndefined();

      // ChatRoom WS receives control-grant expiry sync for the expired temporary grants.
      const expiredFrame = await tempChatWs.waitFor(
        (f) => f.type === FRAME.controlGrantEvent && f.header.id === approvedGrant.id && f.header.status === "expired"
      );
      const parsedExpired = JSON.parse(dec.decode(expiredFrame.payload)) as ControlGrant;
      expect(parsedExpired.expireReason).toBe("policy_denied");

      // Both approved and pending control grants are expired with expireReason: policy_denied.
      const listRes = await (await api("GET", `/chat2/${chatId}/control-grants`, ownerTok)).json<{
        grants: ControlGrant[];
        activeGrant: ControlGrant | null;
        ownerDrivenReason: string | null;
      }>();
      expect(listRes.ownerDrivenReason).toBe("antigravity_consumer_oauth");
      expect(listRes.grants.find((g) => g.id === approvedGrant.id)).toMatchObject({
        status: "expired",
        expireReason: "policy_denied"
      });
      expect(listRes.grants.find((g) => g.id === pendingGrant.id)).toMatchObject({
        status: "expired",
        expireReason: "policy_denied"
      });

      // Pending decision notification for pendingGrant was cleared.
      const ownerNotes = await (await api("GET", `/org/${orgId}/notifications`, ownerTok)).json<{
        notifications: Array<{ kind: string; payload: Record<string, unknown> }>;
      }>();
      expect(
        ownerNotes.notifications.some(
          (n) => n.kind === "pending_decision" && n.payload.decisionId === pendingGrant.id
        )
      ).toBe(false);

      // Viewer cannot authorize/reserve commands over HTTP or WS while ownerDrivenReason is active.
      const blockedReserve = await api("POST", `/chat2/${chatId}/command-authors`, tempViewerTok, {
        commandId: "cmd_blocked_tos"
      });
      expect(blockedReserve.status).toBe(403);
      expect((await blockedReserve.json<{ error: string }>()).error).toBe("provider_tos_owner_only");

      const blockedDispatch = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
        commandId: "cmd_blocked_tos_dispatch",
        userId: tempViewerId,
        phase: "dispatch"
      });
      expect(blockedDispatch.status).toBe(403);
      expect((await blockedDispatch.json<{ allowed: boolean; reason: string }>())).toMatchObject({
        allowed: false,
        reason: "provider_tos_owner_only"
      });

      // Live ChatRoom WS had activeControlGrant cleared immediately by /acl-sync + /control-grant-sync -> read-only!
      tempChatWs.sendFrame(FRAME.driverCmd, { commandId: "cmd_blocked_tos_ws" });
      const wsErr = await tempChatWs.waitFor((f) => f.type === FRAME.error);
      expect(wsErr.header.code).toBe("forbidden");

      // Owner can still update non-driver metadata and keep permDriverId intact.
      const updateMeta = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
        title: "Antigravity temporary detour"
      });
      expect(updateMeta.status).toBe(200);
      const metaShare = (await updateMeta.json<{ share: ShareRecord }>()).share;
      expect(metaShare.ownerDrivenReason).toBe("antigravity_consumer_oauth");
      expect(metaShare.members.find((m) => m.userId === permDriverId)?.role).toBe("driver");

      // Owner can clear ownerDrivenReason back to null (switching back to Codex) with permanent driver preserved
      // and permanent driver can reconnect DeviceRoom cleanly.
      const toggleOff = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
        ownerDrivenReason: null
      });
      expect(toggleOff.status).toBe(200);
      const restoredShare = (await toggleOff.json<{ share: ShareRecord }>()).share;
      expect(restoredShare.ownerDrivenReason).toBeNull();
      expect(restoredShare.members.find((m) => m.userId === permDriverId)?.role).toBe("driver");

      const permPeerRestored = await dialDevice(`${wsBase}client&chatId=${chatId}`, driverTok);
      expect(permPeerRestored.status).toBe(101);
      try {
        permPeerRestored.ws!.send(encodeDeviceFrame({ s: "perm-restored-after-clear", k: "echo" }, enc.encode("ok")));
        await expect
          .poll(() => host.frames.some((f) => f.header.s === "perm-restored-after-clear"), { timeout: 1500 })
          .toBe(true);

        // Toggle back on drops the reconnected permanent driver again, and owner can cleanly demote permanent driver -> viewer.
        expect(
          (
            await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
              ownerDrivenReason: "antigravity_consumer_oauth"
            })
          ).status
        ).toBe(200);
        await expect.poll(() => permPeerRestored.getClosed(), { timeout: 2000 }).toEqual({
          code: 4403,
          reason: "policy_denied"
        });
        const demote = await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
          userId: permDriverId,
          role: "viewer"
        });
        expect(demote.status).toBe(200);
        expect(
          (await demote.json<{ share: ShareRecord }>()).share.members.find((m) => m.userId === permDriverId)?.role
        ).toBe("viewer");
      } finally {
        permPeerRestored.ws?.close();
      }
    } finally {
      tempChatWs.close();
      tempPeer.ws?.close();
      permPeer.ws?.close();
      host.ws?.close();
    }
  });

  it("releases un-dispatched one_turn reservations via phase=release for owner and host runner, rejects non-owners, and never un-consumes dispatched turns", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const permDriverId = newUserId("driver");
    const chatId = newId("chat_release_local");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" },
      { userId: permDriverId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const driverTok = bearerOf(permDriverId, orgId);

    expect(
      (await api("PATCH", `/org/${orgId}/policies`, ownerTok, { allowLocalHostDrivers: true })).status
    ).toBe(200);
    const initWs = await connectChatWs(chatId, ownerTok, "host-mac");
    initWs.close();
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "host-mac",
          hostKind: "local",
          title: "Release test",
          ownerOnlyApprovals: true,
          supportsControlGrants: true,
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
          role: "driver",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);

    // Grant viewer a one_turn control grant.
    const grant = (
      await (
        await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "one_turn" })
      ).json<{ grant: ControlGrant }>()
    ).grant;
    expect(
      (
        await api("PATCH", `/chat2/${chatId}/control-grants/${grant.id}`, ownerTok, {
          action: "approve",
          confirmLocalDriver: true
        })
      ).status
    ).toBe(200);

    // Viewer reserves cmd_rejected_1.
    expect(
      (await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_rejected_1" })).status
    ).toBe(200);

    // While reserved, a second command is blocked with 409 turn_already_used.
    const blockedBeforeRelease = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, {
      commandId: "cmd_retry_2"
    });
    expect(blockedBeforeRelease.status).toBe(409);
    expect((await blockedBeforeRelease.json<{ error: string }>()).error).toBe("turn_already_used");

    // Non-owner callers (viewer AND permanent driver) CANNOT call phase: "release" (403).
    const viewerRelease = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, viewerTok, {
      commandId: "cmd_rejected_1",
      userId: viewerId,
      phase: "release"
    });
    expect(viewerRelease.status).toBe(403);

    const driverRelease = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, driverTok, {
      commandId: "cmd_rejected_1",
      userId: viewerId,
      phase: "release"
    });
    expect(driverRelease.status).toBe(403);

    // Owner releases the un-dispatched reservation -> 200 { allowed: false, released: true }.
    const ownerRelease = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_rejected_1",
      userId: viewerId,
      phase: "release"
    });
    expect(ownerRelease.status).toBe(200);
    expect(await ownerRelease.json()).toEqual({ allowed: false, released: true });

    // Releasing again (and releasing a never-reserved commandId) is idempotent 200 { allowed: false, released: true }.
    const idempotentRelease = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_rejected_1",
      userId: viewerId,
      phase: "release"
    });
    expect(idempotentRelease.status).toBe(200);
    expect(await idempotentRelease.json()).toEqual({ allowed: false, released: true });

    const missingRelease = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_never_reserved",
      userId: viewerId,
      phase: "release"
    });
    expect(missingRelease.status).toBe(200);
    expect(await missingRelease.json()).toEqual({ allowed: false, released: true });

    // Viewer can now reuse their 1 turn with cmd_retry_2 and owner dispatches it cleanly!
    expect(
      (await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd_retry_2" })).status
    ).toBe(200);
    const dispatchRes = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_retry_2",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(dispatchRes.status).toBe(200);
    const dispatchBody = await dispatchRes.json<{ allowed: boolean; consumed: boolean; grant: ControlGrant }>();
    expect(dispatchBody.allowed).toBe(true);
    expect(dispatchBody.consumed).toBe(true);
    expect(dispatchBody.grant.status).toBe("expired");
    expect(dispatchBody.grant.expireReason).toBe("turn_consumed");
    expect(dispatchBody.grant.usedTurns).toBe(1);

    // Calling phase: "release" on an ALREADY-dispatched command is idempotent 200 and NEVER un-consumes the turn!
    const releaseAfterDispatch = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_retry_2",
      userId: viewerId,
      phase: "release"
    });
    expect(releaseAfterDispatch.status).toBe(200);
    expect(await releaseAfterDispatch.json()).toEqual({ allowed: false, released: true });

    const replayDispatched = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, ownerTok, {
      commandId: "cmd_retry_2",
      userId: viewerId,
      phase: "dispatch"
    });
    expect(replayDispatched.status).toBe(409);
    expect((await replayDispatched.json<{ reason: string }>()).reason).toBe("command_already_dispatched");

    const attemptAfterConsumed = await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, {
      commandId: "cmd_after_consumed"
    });
    expect(attemptAfterConsumed.status).toBe(409);
    expect((await attemptAfterConsumed.json<{ error: string }>()).error).toBe("turn_already_used");

    // Also verify an authenticated host runner can call phase: "release" on a personal cloud share.
    const cloudSession = await readySession({ userId: ownerId, orgId });
    const runnerTok = await runnerToken({ userId: ownerId, orgId }, cloudSession.deviceId, cloudSession.key);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${cloudSession.chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: cloudSession.deviceId,
          spaceId: cloudSession.spaceId,
          supportsControlGrants: true,
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    const cloudGrant = (
      await (
        await api("POST", `/chat2/${cloudSession.chatId}/control-grants`, viewerTok, { scope: "one_turn" })
      ).json<{ grant: ControlGrant }>()
    ).grant;
    expect(
      (
        await api("PATCH", `/chat2/${cloudSession.chatId}/control-grants/${cloudGrant.id}`, ownerTok, {
          action: "approve"
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/chat2/${cloudSession.chatId}/command-authors`, viewerTok, {
          commandId: "cmd_runner_rel_1"
        })
      ).status
    ).toBe(200);

    const runnerRelease = await api(
      "POST",
      `/chat2/${cloudSession.chatId}/control-grants/authorize-command`,
      runnerTok,
      {
        commandId: "cmd_runner_rel_1",
        userId: viewerId,
        phase: "release"
      }
    );
    expect(runnerRelease.status).toBe(200);
    expect(await runnerRelease.json()).toEqual({ allowed: false, released: true });

    // Viewer can reuse their 1 turn after runner release!
    expect(
      (
        await api("POST", `/chat2/${cloudSession.chatId}/command-authors`, viewerTok, {
          commandId: "cmd_runner_rel_2"
        })
      ).status
    ).toBe(200);
    const runnerDispatch = await api(
      "POST",
      `/chat2/${cloudSession.chatId}/control-grants/authorize-command`,
      runnerTok,
      {
        commandId: "cmd_runner_rel_2",
        userId: viewerId,
        phase: "dispatch"
      }
    );
    expect(runnerDispatch.status).toBe(200);
    expect((await runnerDispatch.json<{ consumed: boolean }>()).consumed).toBe(true);
  });

  it.each([
    {
      reason: "codex_consumer_oauth" as OwnerDrivenReason,
      expectedMessage: CODEX_OWNER_DRIVEN_TOS_MESSAGE,
      label: "OpenAI Codex"
    },
    {
      reason: "claude_consumer_oauth" as OwnerDrivenReason,
      expectedMessage: CLAUDE_OWNER_DRIVEN_TOS_MESSAGE,
      label: "Anthropic Claude Code"
    },
    {
      reason: "unverified_provider_auth" as OwnerDrivenReason,
      expectedMessage: UNVERIFIED_PROVIDER_AUTH_OWNER_DRIVEN_MESSAGE,
      label: "Unverified provider auth"
    }
  ])(
    "enforces $reason ($label) identically on local & personal_cloud shares while preserving Viewer access, Team Notes, Proposals, human_only posts, and Owner commands",
    async ({ reason, expectedMessage }) => {
      expect(ownerDrivenTosMessage(reason)).toBe(expectedMessage);

      const orgId = newId("org");
      const ownerId = newUserId("owner");
      const viewerId = newUserId("viewer");
      const permDriverId = newUserId("driver");
      const newcomerId = newUserId("newcomer");
      const localChat = newId("chat_local_prov");
      const cloudChat = newId("chat_cloud_prov");
      const orgCloudChat = newId("chat_orgcloud_prov");
      const cloudDevice = `cloud-${newId("mac")}`;
      const orgCloudDevice = `org-cloud-${newId("runner")}`;
      await seedOrg(orgId, [
        { userId: ownerId, role: "admin" },
        { userId: viewerId, role: "member" },
        { userId: permDriverId, role: "member" },
        { userId: newcomerId, role: "member" }
      ]);
      const ownerTok = bearerOf(ownerId, orgId);
      const viewerTok = bearerOf(viewerId, orgId);
      const driverTok = bearerOf(permDriverId, orgId);

      expect(
        (await api("PATCH", `/org/${orgId}/policies`, ownerTok, { allowLocalHostDrivers: true })).status
      ).toBe(200);

      // 1. Org Cloud shares must reject ownerDrivenReason with 400 invalid_owner_driven_reason.
      await seedDriverHost(orgId, ownerId, orgCloudChat, orgCloudDevice);
      const badOrgCloud = await api("PUT", `/org/${orgId}/shares/${orgCloudChat}`, ownerTok, {
        hostDeviceId: orgCloudDevice,
        hostKind: "org_cloud",
        spaceId: "test",
        title: "Org cloud share",
        ownerDrivenReason: reason
      });
      expect(badOrgCloud.status).toBe(400);
      expect((await badOrgCloud.json<{ error: string }>()).error).toBe("invalid_owner_driven_reason");

      // 2. Local share: creating with orgRole: driver + ownerDrivenReason fails with provider-specific 403.
      const initWs = await connectChatWs(localChat, ownerTok, "host-mac");
      initWs.close();
      const createDriverOrg = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
        hostDeviceId: "host-mac",
        hostKind: "local",
        orgRole: "driver",
        ownerOnlyApprovals: true,
        supportsControlGrants: true,
        ownerDrivenReason: reason,
        confirmLocalDriver: true
      });
      expect(createDriverOrg.status).toBe(403);
      expect(await createDriverOrg.json()).toEqual({
        error: "provider_tos_owner_only",
        reason,
        message: expectedMessage
      });

      // Create local share as Viewer-only with ownerDrivenReason.
      const created = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
        hostDeviceId: "host-mac",
        hostKind: "local",
        orgRole: "viewer",
        ownerOnlyApprovals: true,
        supportsControlGrants: true,
        ownerDrivenReason: reason,
        members: [{ userId: viewerId, role: "viewer" }]
      });
      expect(created.status).toBe(200);
      expect((await created.json<{ share: ShareRecord }>()).share.ownerDrivenReason).toBe(reason);

      // Same-host metadata update omitting ownerDrivenReason preserves it.
      const metaPreserved = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
        title: `Updated ${reason} title`
      });
      expect(metaPreserved.status).toBe(200);
      expect((await metaPreserved.json<{ share: ShareRecord }>()).share.ownerDrivenReason).toBe(reason);

      // Verify /acl-sync propagated reason into ChatRoom's cached ACL state.
      const localChatStub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${localChat}`));
      const cachedAcl = await runInDurableObject(localChatStub, (_instance, state) => {
        const row = state.storage.sql
          .exec("SELECT value FROM meta WHERE key = 'aclState'")
          .toArray()[0] as { value: string } | undefined;
        return row ? (JSON.parse(row.value) as { ownerDrivenReason?: string | null }) : null;
      });
      expect(cachedAcl?.ownerDrivenReason).toBe(reason);

      // Driver promotions (orgRole, PUT members, POST /members) and control grant requests all fail with provider-specific 403.
      const orgPromote = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
        orgRole: "driver",
        confirmLocalDriver: true
      });
      expect(orgPromote.status).toBe(403);
      expect(await orgPromote.json()).toEqual({
        error: "provider_tos_owner_only",
        reason,
        message: expectedMessage
      });

      const putPromote = await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, {
        members: [{ userId: viewerId, role: "driver" }],
        confirmLocalDriver: true
      });
      expect(putPromote.status).toBe(403);
      expect(await putPromote.json()).toEqual({
        error: "provider_tos_owner_only",
        reason,
        message: expectedMessage
      });

      const postPromote = await api("POST", `/org/${orgId}/shares/${localChat}/members`, ownerTok, {
        userId: viewerId,
        role: "driver",
        confirmLocalDriver: true
      });
      expect(postPromote.status).toBe(403);
      expect(await postPromote.json()).toEqual({
        error: "provider_tos_owner_only",
        reason,
        message: expectedMessage
      });

      const grantReq = await api("POST", `/chat2/${localChat}/control-grants`, viewerTok, {
        scope: "one_turn",
        reason: "Run tests"
      });
      expect(grantReq.status).toBe(403);
      expect(await grantReq.json()).toEqual({
        error: "provider_tos_owner_only",
        reason,
        message: expectedMessage
      });

      // Adding new Viewer, reading thread, posting Team Notes, and posting Fork & Propose proposals all remain available!
      expect(
        (
          await api("POST", `/org/${orgId}/shares/${localChat}/members`, ownerTok, {
            userId: newcomerId,
            role: "viewer"
          })
        ).status
      ).toBe(200);
      expect((await api("GET", `/org/${orgId}/shares/${localChat}`, viewerTok)).status).toBe(200);
      expect((await api("GET", `/chat2/${localChat}/rows?after=0`, viewerTok)).status).toBe(200);

      const teamNote = await api("POST", `/chat2/${localChat}/comments`, viewerTok, {
        body: "Looks good from viewer review!"
      });
      expect(teamNote.status).toBe(200);

      const proposal = await api("POST", `/chat2/${localChat}/proposals`, viewerTok, {
        title: "Refactor auth helper",
        rationale: "Keep non-consumer detection modular.",
        changes: [
          {
            id: "chg_1",
            kind: "note",
            title: "Suggested patch",
            content: "Move helper into dedicated function."
          }
        ]
      });
      expect(proposal.status).toBe(201);

      // Pending grant approval fails with provider-specific 403 while decline stays allowed.
      expect(
        (await api("PUT", `/org/${orgId}/shares/${localChat}`, ownerTok, { ownerDrivenReason: null })).status
      ).toBe(200);
      const pendingGrant = (
        await (
          await api("POST", `/chat2/${localChat}/control-grants`, viewerTok, { scope: "one_turn" })
        ).json<{ grant: ControlGrant }>()
      ).grant;
      const orgStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
      await runInDurableObject(orgStub, (_instance, state) => {
        state.storage.sql.exec(
          "UPDATE shares SET owner_driven_reason = ? WHERE chat_id = ?",
          reason,
          localChat
        );
      });
      const approveBlocked = await api(
        "PATCH",
        `/chat2/${localChat}/control-grants/${pendingGrant.id}`,
        ownerTok,
        { action: "approve", confirmLocalDriver: true }
      );
      expect(approveBlocked.status).toBe(403);
      expect(await approveBlocked.json()).toEqual({
        error: "provider_tos_owner_only",
        reason,
        message: expectedMessage
      });
      const declineOk = await api(
        "PATCH",
        `/chat2/${localChat}/control-grants/${pendingGrant.id}`,
        ownerTok,
        { action: "decline" }
      );
      expect(declineOk.status).toBe(200);

      // 3. Personal Cloud share: toggling ownerDrivenReason expires temporary grants, blocks viewer & permanent driver run/steer commands,
      //    preserves permanent driver membership, human_only posts, and Owner commands, and re-enables when cleared.
      await seedDriverHost(orgId, ownerId, cloudChat, cloudDevice);
      expect(
        (
          await api("PUT", `/org/${orgId}/shares/${cloudChat}`, ownerTok, {
            hostKind: "personal_cloud",
            hostDeviceId: cloudDevice,
            spaceId: "test",
            title: "Shared thread",
            supportsControlGrants: true,
            localWriteOptIn: false,
            localTerminalOptIn: false,
            ownerOnlyApprovals: true,
            members: [
              { userId: permDriverId, role: "viewer" },
              { userId: viewerId, role: "viewer" }
            ]
          })
        ).status
      ).toBe(200);
      expect(
        (
          await api("POST", `/org/${orgId}/shares/${cloudChat}/members`, ownerTok, {
            userId: permDriverId,
            role: "driver"
          })
        ).status
      ).toBe(200);

      const approvedGrant = (
        await (
          await api("POST", `/chat2/${cloudChat}/control-grants`, viewerTok, { scope: "fifteen_minutes" })
        ).json<{ grant: ControlGrant }>()
      ).grant;
      expect(
        (
          await api("PATCH", `/chat2/${cloudChat}/control-grants/${approvedGrant.id}`, ownerTok, {
            action: "approve"
          })
        ).status
      ).toBe(200);

      const driverChatWs = await connectChatWs(cloudChat, driverTok, "driver-laptop");
      const wsBase = `/org/${orgId}/device/${cloudDevice}/ws?role=`;
      const host = await dialDevice(`${wsBase}host`, ownerTok);
      const tempPeer = await dialDevice(`${wsBase}client&chatId=${cloudChat}`, viewerTok);
      const permPeer = await dialDevice(`${wsBase}client&chatId=${cloudChat}`, driverTok);
      expect(host.status).toBe(101);
      expect(tempPeer.status).toBe(101);
      expect(permPeer.status).toBe(101);

      try {
        const toggleOn = await api("PUT", `/org/${orgId}/shares/${cloudChat}`, ownerTok, {
          ownerDrivenReason: reason
        });
        expect(toggleOn.status).toBe(200);
        const toggledShare = (await toggleOn.json<{ share: ShareRecord }>()).share;
        expect(toggledShare.ownerDrivenReason).toBe(reason);
        expect(toggledShare.members.find((m) => m.userId === permDriverId)?.role).toBe("driver");

        await expect.poll(() => tempPeer.getClosed(), { timeout: 2000 }).toEqual({
          code: 4403,
          reason: "policy_denied"
        });
        await expect.poll(() => permPeer.getClosed(), { timeout: 2000 }).toEqual({
          code: 4403,
          reason: "policy_denied"
        });
        expect(host.getClosed()).toBeUndefined();

        // Viewer command-authors & authorize-command both return provider-specific message.
        const viewerReserve = await api("POST", `/chat2/${cloudChat}/command-authors`, viewerTok, {
          commandId: `cmd_viewer_res_${reason}`
        });
        expect(viewerReserve.status).toBe(403);
        expect(await viewerReserve.json()).toEqual({
          error: "provider_tos_owner_only",
          reason,
          message: expectedMessage
        });

        const viewerDispatch = await api(
          "POST",
          `/chat2/${cloudChat}/control-grants/authorize-command`,
          ownerTok,
          {
            commandId: `cmd_viewer_disp_${reason}`,
            userId: viewerId,
            phase: "dispatch"
          }
        );
        expect(viewerDispatch.status).toBe(403);
        expect(await viewerDispatch.json()).toMatchObject({
          allowed: false,
          reason: "provider_tos_owner_only",
          message: expectedMessage
        });

        // Preserved permanent Driver run/steer commands are blocked over HTTP, WS, and authorize-command with provider-specific message.
        const driverRunAuthor = await api("POST", `/chat2/${cloudChat}/command-authors`, driverTok, {
          commandId: `cmd_driver_run_${reason}`,
          commandKind: "run"
        });
        expect(driverRunAuthor.status).toBe(403);
        expect(await driverRunAuthor.json()).toEqual({
          error: "provider_tos_owner_only",
          reason,
          message: expectedMessage
        });

        const driverSteerAuthor = await api("POST", `/chat2/${cloudChat}/command-authors`, driverTok, {
          commandId: `cmd_driver_steer_${reason}`,
          commandKind: "steer"
        });
        expect(driverSteerAuthor.status).toBe(403);
        expect(await driverSteerAuthor.json()).toEqual({
          error: "provider_tos_owner_only",
          reason,
          message: expectedMessage
        });

        const driverDispatch = await api(
          "POST",
          `/chat2/${cloudChat}/control-grants/authorize-command`,
          ownerTok,
          {
            commandId: `cmd_driver_disp_${reason}`,
            userId: permDriverId,
            phase: "dispatch",
            commandKind: "run"
          }
        );
        expect(driverDispatch.status).toBe(403);
        expect(await driverDispatch.json()).toMatchObject({
          allowed: false,
          reason: "provider_tos_owner_only",
          message: expectedMessage
        });

        driverChatWs.sendFrame(FRAME.driverCmd, {
          commandId: `cmd_driver_ws_${reason}`,
          commandKind: "run"
        });
        const driverWsErr = await driverChatWs.waitFor(
          (f) => f.type === FRAME.error && f.header.commandId === `cmd_driver_ws_${reason}`
        );
        expect(driverWsErr.header).toMatchObject({
          code: "provider_tos_owner_only",
          reason,
          message: expectedMessage
        });

        // Permanent Driver human_only PostMessage and Owner Run commands remain allowed!
        const driverHumanOnly = await api("POST", `/chat2/${cloudChat}/command-authors`, driverTok, {
          commandId: `cmd_driver_human_${reason}`,
          commandKind: "human_only"
        });
        expect(driverHumanOnly.status).toBe(200);

        const ownerRunAuthor = await api("POST", `/chat2/${cloudChat}/command-authors`, ownerTok, {
          commandId: `cmd_owner_run_${reason}`,
          commandKind: "run"
        });
        expect(ownerRunAuthor.status).toBe(200);

        const ownerDispatch = await api(
          "POST",
          `/chat2/${cloudChat}/control-grants/authorize-command`,
          ownerTok,
          {
            commandId: `cmd_owner_run_${reason}`,
            userId: ownerId,
            phase: "dispatch",
            commandKind: "run"
          }
        );
        expect(ownerDispatch.status).toBe(200);
        expect((await ownerDispatch.json<{ allowed: boolean }>()).allowed).toBe(true);

        // Clearing ownerDrivenReason back to null re-enables Driver commands & control grant requests!
        expect(
          (await api("PUT", `/org/${orgId}/shares/${cloudChat}`, ownerTok, { ownerDrivenReason: null })).status
        ).toBe(200);
        const driverRunAfterClear = await api("POST", `/chat2/${cloudChat}/command-authors`, driverTok, {
          commandId: `cmd_driver_after_clear_${reason}`,
          commandKind: "run"
        });
        expect(driverRunAfterClear.status).toBe(200);
        const viewerReqAfterClear = await api("POST", `/chat2/${cloudChat}/control-grants`, viewerTok, {
          scope: "one_turn"
        });
        expect(viewerReqAfterClear.status).toBe(201);
      } finally {
        driverChatWs.close();
        tempPeer.ws?.close();
        permPeer.ws?.close();
        host.ws?.close();
      }
    }
  );
});
