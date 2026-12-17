import { SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import { signWorkOsPayload } from "../../src/user-directory";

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
  let closed: { code: number; reason: string } | undefined;
  socket.addEventListener("message", (event) => {
    if (!(event.data instanceof ArrayBuffer)) return;
    const frame = decodeFrame(new Uint8Array(event.data));
    if (frame) frames.push(frame);
    waiters.splice(0).forEach((wake) => wake());
  });
  socket.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
    waiters.splice(0).forEach((wake) => wake());
  });
  const sendFrame = (type: Frame["type"], header: Record<string, unknown>, payload?: Uint8Array) => {
    const encoded = encodeFrame(type, header, payload);
    socket.send(encoded.buffer.slice(encoded.byteOffset, encoded.byteOffset + encoded.byteLength) as ArrayBuffer);
  };
  const nextOf = async (type: Frame["type"]): Promise<Frame> => {
    for (;;) {
      const idx = frames.findIndex((f) => f.type === type);
      if (idx >= 0) return frames.splice(idx, 1)[0]!;
      if (closed) throw new Error(`socket closed (${closed.code}: ${closed.reason}) before frame 0x${type.toString(16)}`);
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
  };
  sendFrame(FRAME.hello, { cursor: 0, device });
  const state = await nextOf(FRAME.state);
  return { socket, state, frames, sendFrame, nextOf };
};

describe("Multiplayer Fork & Propose (Milestone 5)", () => {
  it("supports two-participant proposals, private fork isolation, idempotency, multi-device review concurrency, and explicit apply linkage", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const driverId = newUserId("driver");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" },
      { userId: driverId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const driverTok = bearerOf(driverId, orgId);

    const sourceChatId = newId("chat_src");
    const privateForkId = newId("chat_priv_fork");

    // 1. Owner shares source thread with Viewer and Driver (local share requires explicit confirmLocalDriver).
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${sourceChatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          title: "Auth middleware rollout",
          orgRole: "none",
          members: [
            { userId: viewerId, role: "viewer" },
            { userId: driverId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);
    const shareRes = await api("PUT", `/org/${orgId}/shares/${sourceChatId}`, ownerTok, {
      hostDeviceId: "dev-owner",
      hostKind: "local",
      confirmLocalDriver: true,
      title: "Auth middleware rollout",
      orgRole: "none",
      members: [
        { userId: viewerId, role: "viewer" },
        { userId: driverId, role: "driver" }
      ]
    });
    expect(shareRes.status).toBe(200);

    // 2. Viewer works in a private fork room (never shared) -> Owner cannot read private fork!
    const forkWs = await connectChatWs(privateForkId, viewerTok, "dev-viewer");
    forkWs.sendFrame(FRAME.push, { batchId: "priv-1" }, enc.encode("SECRET_PRIVATE_SCRATCHPAD_NOTE"));
    await forkWs.nextOf(FRAME.ack);
    forkWs.socket.close();
    const ownerPeekFork = await api("GET", `/chat2/${privateForkId}/rows`, ownerTok);
    expect(ownerPeekFork.status).toBe(403);

    const ownerWs = await connectChatWs(sourceChatId, ownerTok, "dev-owner-1");

    // 3. Viewer posts Proposal #1 back to source chat (with extra private fields that MUST be stripped!).
    const createPayload1 = {
      clientRequestId: "req_prop_1",
      title: "Enforce 30s clock skew check",
      rationale: "Prevents expired tokens from passing verification during minor clock drift.",
      testEvidence: "cargo test -p auth verify_clock_skew — 4 passed, 0 failed",
      baseMessageId: "m_base_2",
      baseHeadSeq: 0,
      baseBranch: "feat/auth",
      forkChatId: privateForkId,
      privateNotes: "NEVER_LEAK_ME",
      changes: [
        {
          id: "c1",
          kind: "diff",
          filePath: "src/auth/verify.rs",
          hunkHeader: "@@ -10,2 +10,3 @@ fn verify()",
          diffText: "@@ -10,2 +10,3 @@ fn verify()\n let claims = decode(hdr)?;\n+validate_skew(&claims, 30)?;",
          added: 1,
          removed: 0
        }
      ]
    };
    const post1 = await api("POST", `/chat2/${sourceChatId}/proposals`, viewerTok, createPayload1);
    expect(post1.status).toBe(201);
    const body1 = (await post1.json()) as { proposal: Record<string, unknown>; duplicate: boolean };
    expect(body1.duplicate).toBe(false);
    expect(body1.proposal.authorUserId).toBe(viewerId);
    expect(body1.proposal.status).toBe("open");
    expect(body1.proposal.forkChatId).toBeUndefined();
    expect(body1.proposal.privateNotes).toBeUndefined();
    expect(JSON.stringify(body1.proposal)).not.toContain(privateForkId);
    expect(JSON.stringify(body1.proposal)).not.toContain("NEVER_LEAK_ME");

    // Owner's live WS receives FRAME.proposalEvent AND Inbox receives review_request with proposalId.
    const wsCreated = await ownerWs.nextOf(FRAME.proposalEvent);
    const wsCreatedBody = JSON.parse(dec.decode(wsCreated.payload)) as { op: string; proposal: { id: string } };
    expect(wsCreatedBody.op).toBe("created");
    expect(wsCreatedBody.proposal.id).toBe(body1.proposal.id);

    const inboxRes = await api("GET", `/org/${orgId}/notifications`, ownerTok);
    expect(inboxRes.status).toBe(200);
    const inboxData = (await inboxRes.json()) as { notifications: Array<{ kind: string; payload: Record<string, unknown> }> };
    const propNotif = inboxData.notifications.find(
      (n) => n.kind === "review_request" && n.payload.proposalId === body1.proposal.id
    );
    expect(propNotif).toBeDefined();
    expect(propNotif?.payload.proposalTitle).toBe("Enforce 30s clock skew check");

    // 4. Duplicate POST with same clientRequestId is strictly idempotent.
    const post1Dup = await api("POST", `/chat2/${sourceChatId}/proposals`, viewerTok, createPayload1);
    expect(post1Dup.status).toBe(200);
    const body1Dup = (await post1Dup.json()) as { proposal: { id: string }; duplicate: boolean };
    expect(body1Dup.duplicate).toBe(true);
    expect(body1Dup.proposal.id).toBe(body1.proposal.id);

    // 5. Viewer posts an independent second proposal on a different file and withdraws it themselves.
    const post2 = await api("POST", `/chat2/${sourceChatId}/proposals`, viewerTok, {
      clientRequestId: "req_prop_2",
      title: "Add retry jitter to webhook worker",
      rationale: "Avoid thundering herd retries.",
      changes: [{ kind: "note", title: "Retry policy", content: "Use full jitter capped at 30s." }]
    });
    expect(post2.status).toBe(201);
    const prop2Id = ((await post2.json()) as { proposal: { id: string } }).proposal.id;
    await ownerWs.nextOf(FRAME.proposalEvent);

    // Viewer CANNOT accept or link_apply even their own proposal!
    const viewerAccept = await api("PATCH", `/chat2/${sourceChatId}/proposals/${body1.proposal.id}`, viewerTok, {
      action: "accept"
    });
    expect(viewerAccept.status).toBe(403);
    const viewerApply = await api("PATCH", `/chat2/${sourceChatId}/proposals/${body1.proposal.id}`, viewerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_forged"
    });
    expect(viewerApply.status).toBe(403);

    // Viewer CAN withdraw (decline) their own open proposal #2, while Owner still can't access the private fork.
    const withdraw2 = await api("PATCH", `/chat2/${sourceChatId}/proposals/${prop2Id}`, viewerTok, {
      action: "decline",
      decisionNote: "Superseded by jitter RFC"
    });
    expect(withdraw2.status).toBe(200);
    expect(((await withdraw2.json()) as { proposal: { status: string; decidedByUserId: string } }).proposal).toMatchObject({
      status: "declined",
      decidedByUserId: viewerId
    });
    await ownerWs.nextOf(FRAME.proposalEvent);

    // 6. Multi-device review concurrency: Owner accepts on device 1; Driver repeats accept with stale revSeq (idempotent!),
    //    then Driver tries competing decline with stale revSeq -> 409 stale_proposal!
    const origRev = body1.proposal.revSeq as number;
    const ownerAccept = await api("PATCH", `/chat2/${sourceChatId}/proposals/${body1.proposal.id}`, ownerTok, {
      action: "accept",
      expectedRevSeq: origRev,
      decisionNote: "Looks solid"
    });
    expect(ownerAccept.status).toBe(200);
    const acceptedBody = (await ownerAccept.json()) as { proposal: { status: string; revSeq: number; decidedByUserId: string }; changed: boolean };
    expect(acceptedBody.changed).toBe(true);
    expect(acceptedBody.proposal).toMatchObject({ status: "accepted", decidedByUserId: ownerId });
    await ownerWs.nextOf(FRAME.proposalEvent);

    const dupAcceptOtherDevice = await api("PATCH", `/chat2/${sourceChatId}/proposals/${body1.proposal.id}`, driverTok, {
      action: "accept",
      expectedRevSeq: origRev
    });
    expect(dupAcceptOtherDevice.status).toBe(200);
    expect(await dupAcceptOtherDevice.json()).toMatchObject({ changed: false, idempotent: true });

    const competingDeclineStale = await api("PATCH", `/chat2/${sourceChatId}/proposals/${body1.proposal.id}`, driverTok, {
      action: "decline",
      expectedRevSeq: origRev
    });
    expect(competingDeclineStale.status).toBe(409);
    expect(((await competingDeclineStale.json()) as { error: string }).error).toBe("stale_proposal");

    // 7. Explicit authorized apply linkage + idempotent result completion + clobber protection!
    const linkApply1 = await api("PATCH", `/chat2/${sourceChatId}/proposals/${body1.proposal.id}`, ownerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_apply_req_1",
      expectedRevSeq: acceptedBody.proposal.revSeq
    });
    expect(linkApply1.status).toBe(200);
    expect(((await linkApply1.json()) as { proposal: Record<string, unknown> }).proposal).toMatchObject({
      status: "applied",
      appliedRequestMessageId: "m_apply_req_1",
      appliedResultMessageId: null,
      appliedByUserId: ownerId
    });
    await ownerWs.nextOf(FRAME.proposalEvent);

    const linkApplyResult = await api("PATCH", `/chat2/${sourceChatId}/proposals/${body1.proposal.id}`, ownerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_apply_req_1",
      appliedResultMessageId: "m_apply_res_1"
    });
    expect(linkApplyResult.status).toBe(200);
    expect(((await linkApplyResult.json()) as { proposal: Record<string, unknown> }).proposal).toMatchObject({
      status: "applied",
      appliedRequestMessageId: "m_apply_req_1",
      appliedResultMessageId: "m_apply_res_1"
    });
    await ownerWs.nextOf(FRAME.proposalEvent);

    const clobberApply = await api("PATCH", `/chat2/${sourceChatId}/proposals/${body1.proposal.id}`, driverTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_other_req"
    });
    expect(clobberApply.status).toBe(409);
    expect(((await clobberApply.json()) as { error: string }).error).toBe("stale_proposal_apply");

    // Private fork STILL remains completely unshared and inaccessible to Owner!
    const ownerStillDenied = await api("GET", `/chat2/${privateForkId}/rows`, ownerTok);
    expect(ownerStillDenied.status).toBe(403);
    const sharesList = (await (await api("GET", `/org/${orgId}/shares`, ownerTok)).json()) as {
      shares: Array<{ chatId: string }>;
    };
    expect(sharesList.shares.some((s) => s.chatId === privateForkId)).toBe(false);

    ownerWs.socket.close();
  });

  it("enforces stale-base and overlapping-file conflicts, revocation between preview and post, frozen shares, invalid paths, and WS reconnect sync", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const driverId = newUserId("driver");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" },
      { userId: driverId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const driverTok = bearerOf(driverId, orgId);
    const sourceChatId = newId("chat_conflict");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${sourceChatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          title: "Billing service",
          orgRole: "none",
          members: [
            { userId: viewerId, role: "viewer" },
            { userId: driverId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${sourceChatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          confirmLocalDriver: true,
          title: "Billing service",
          orgRole: "none",
          members: [
            { userId: viewerId, role: "viewer" },
            { userId: driverId, role: "driver" }
          ]
        })
      ).status
    ).toBe(200);

    // Reject unsafe absolute paths & traversal in proposal diffs.
    const badPath = await api("POST", `/chat2/${sourceChatId}/proposals`, viewerTok, {
      title: "Bad path",
      rationale: "Should fail",
      changes: [{ kind: "diff", filePath: "/Users/secret/.env", diffText: "+LEAK=1" }]
    });
    expect(badPath.status).toBe(400);
    const badTrav = await api("POST", `/chat2/${sourceChatId}/proposals`, viewerTok, {
      title: "Bad traversal",
      rationale: "Should fail",
      changes: [{ kind: "diff", filePath: "../secrets.txt", diffText: "+LEAK=1" }]
    });
    expect(badTrav.status).toBe(400);

    // Post Proposal A at baseHeadSeq=0, then advance source chat with an intervening edit (headSeq=1)!
    const propA = (
      (await (
        await api("POST", `/chat2/${sourceChatId}/proposals`, viewerTok, {
          title: "Update invoice rounding",
          rationale: "Use banker's rounding",
          baseMessageId: "m_0",
          baseHeadSeq: 0,
          changes: [{ kind: "diff", filePath: "src/billing/round.rs", diffText: "+round_even(x)" }]
        })
      ).json()) as { proposal: { id: string } }
    ).proposal;

    // Intervening source edit advances ChatRoom headSeq from 0 -> 1.
    const ownerAdvanceWs = await connectChatWs(sourceChatId, ownerTok, "dev-owner");
    ownerAdvanceWs.sendFrame(FRAME.push, { batchId: "src-advance-1" }, enc.encode("Intervening source update"));
    await ownerAdvanceWs.nextOf(FRAME.ack);
    ownerAdvanceWs.socket.close();

    // Accepting Proposal A without acknowledgeStale MUST fail with 409 stale_base!
    const staleAccept = await api("PATCH", `/chat2/${sourceChatId}/proposals/${propA.id}`, ownerTok, {
      action: "accept"
    });
    expect(staleAccept.status).toBe(409);
    const staleBody = (await staleAccept.json()) as { error: string; baseHeadSeq: number; currentRoomHeadSeq: number };
    expect(staleBody.error).toBe("stale_base");
    expect(staleBody.baseHeadSeq).toBe(0);
    expect(staleBody.currentRoomHeadSeq).toBeGreaterThan(0);

    // Explicit acknowledgeStale: true allows accepting Proposal A cleanly.
    const ackAccept = await api("PATCH", `/chat2/${sourceChatId}/proposals/${propA.id}`, ownerTok, {
      action: "accept",
      acknowledgeStale: true
    });
    expect(ackAccept.status).toBe(200);

    // Post Proposal B at current headSeq=1 touching the SAME file src/billing/round.rs -> 409 proposal_conflict!
    const propB = (
      (await (
        await api("POST", `/chat2/${sourceChatId}/proposals`, driverTok, {
          title: "Alternative rounding tweak",
          rationale: "Different precision",
          baseHeadSeq: staleBody.currentRoomHeadSeq,
          changes: [{ kind: "diff", filePath: "src/billing/round.rs", diffText: "+round_half_up(x)" }]
        })
      ).json()) as { proposal: { id: string } }
    ).proposal;

    const conflictAccept = await api("PATCH", `/chat2/${sourceChatId}/proposals/${propB.id}`, ownerTok, {
      action: "accept"
    });
    expect(conflictAccept.status).toBe(409);
    const conflictBody = (await conflictAccept.json()) as {
      error: string;
      conflictingFiles: string[];
      conflictingProposalIds: string[];
    };
    expect(conflictBody.error).toBe("proposal_conflict");
    expect(conflictBody.conflictingFiles).toEqual(["src/billing/round.rs"]);
    expect(conflictBody.conflictingProposalIds).toEqual([propA.id]);

    // WS reconnect sync (`FRAME.proposalsSync`) converges both proposals and currentRoomHeadSeq!
    const reconnectWs = await connectChatWs(sourceChatId, driverTok, "dev-driver-reconn");
    reconnectWs.sendFrame(FRAME.proposalsSync, { afterSeq: 0 });
    const syncFrame = await reconnectWs.nextOf(FRAME.proposalsSync);
    const syncBody = JSON.parse(dec.decode(syncFrame.payload)) as {
      proposals: Array<{ id: string; status: string }>;
      currentRoomHeadSeq: number;
    };
    expect(syncBody.currentRoomHeadSeq).toBeGreaterThan(0);
    expect(syncBody.proposals.map((p) => [p.id, p.status])).toEqual([
      [propA.id, "accepted"],
      [propB.id, "open"]
    ]);
    reconnectWs.socket.close();

    // Changed access between preview and post: Owner removes Viewer & demotes Driver to Viewer.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${sourceChatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          title: "Billing service",
          orgRole: "none",
          members: [{ userId: driverId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    // Revoked Viewer cannot POST or GET proposals anymore (403)!
    const revokedPost = await api("POST", `/chat2/${sourceChatId}/proposals`, viewerTok, {
      title: "Late post after revocation",
      rationale: "Should be blocked",
      changes: [{ kind: "note", content: "Nope" }]
    });
    expect(revokedPost.status).toBe(403);
    const revokedGet = await api("GET", `/chat2/${sourceChatId}/proposals`, viewerTok);
    expect(revokedGet.status).toBe(403);

    // Demoted Driver (now Viewer) cannot accept Proposal B (403)!
    const demotedAccept = await api("PATCH", `/chat2/${sourceChatId}/proposals/${propB.id}`, driverTok, {
      action: "accept",
      acknowledgeStale: true
    });
    expect(demotedAccept.status).toBe(403);

    // Owner leaving org freezes the local share -> remaining member can read proposals (200) but POST/PATCH return 409 frozen!
    await webhook("organization_membership.deleted", {
      object: "organization_membership",
      id: `om_${ownerId}_${orgId}`,
      user_id: ownerId,
      organization_id: orgId,
      status: "inactive",
      role: { slug: "admin" },
      created_at: "2026-10-01T10:00:00.000Z",
      updated_at: "2026-10-02T10:00:00.000Z"
    });
    const frozenGet = await api("GET", `/chat2/${sourceChatId}/proposals`, driverTok);
    expect(frozenGet.status).toBe(200);
    expect(((await frozenGet.json()) as { frozen: boolean }).frozen).toBe(true);
    const frozenPost = await api("POST", `/chat2/${sourceChatId}/proposals`, driverTok, {
      title: "Post on frozen",
      rationale: "Blocked",
      changes: [{ kind: "note", content: "Frozen" }]
    });
    expect(frozenPost.status).toBe(409);
    const frozenPatch = await api("PATCH", `/chat2/${sourceChatId}/proposals/${propB.id}`, driverTok, {
      action: "decline"
    });
    expect(frozenPatch.status).toBe(409);
  });

  it("enforces declined-to-reopen transitions, payload-checked idempotency, conflicting result rejection, and post-dispatch link_apply after head bump", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const chatId = newId("chat_transitions");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          title: "Transition checks",
          orgRole: "none",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const path = `/chat2/${chatId}/proposals`;
    const reqBody = {
      clientRequestId: `prop_${crypto.randomUUID()}`,
      title: "Tighten retry jitter",
      rationale: "Avoid synchronized bursts",
      baseHeadSeq: 0,
      changes: [{ id: "chg_1", kind: "note", title: "Summary", content: "Add +/-15% jitter" }]
    };

    const created = await api("POST", path, viewerTok, reqBody);
    expect(created.status).toBe(201);
    const { proposal } = (await created.json()) as { proposal: { id: string; revSeq: number } };

    // Exact same clientRequestId + identical payload is an idempotent 200 duplicate.
    const dup = await api("POST", path, viewerTok, reqBody);
    expect(dup.status).toBe(200);
    expect(((await dup.json()) as { duplicate: boolean }).duplicate).toBe(true);

    // Same clientRequestId with a different payload MUST return 409 proposal_request_conflict.
    const conflictReq = await api("POST", path, viewerTok, {
      ...reqBody,
      changes: [{ id: "chg_1", kind: "note", title: "Summary", content: "Different change from another device" }]
    });
    expect(conflictReq.status).toBe(409);
    const conflictReqBody = (await conflictReq.json()) as { error: string; proposal: { id: string } };
    expect(conflictReqBody.error).toBe("proposal_request_conflict");
    expect(conflictReqBody.proposal.id).toBe(proposal.id);

    // Declined proposal rejects accept and link_apply with 409 proposal_declined until reopened.
    const declinedRes = await api("PATCH", `${path}/${proposal.id}`, ownerTok, {
      action: "decline",
      expectedRevSeq: proposal.revSeq
    });
    expect(declinedRes.status).toBe(200);
    const declined = ((await declinedRes.json()) as { proposal: { revSeq: number; status: string } }).proposal;
    expect(declined.status).toBe("declined");

    const applyDeclined = await api("PATCH", `${path}/${proposal.id}`, ownerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_apply_req_1",
      expectedRevSeq: declined.revSeq,
      acknowledgeStale: true
    });
    expect(applyDeclined.status).toBe(409);
    expect(((await applyDeclined.json()) as { error: string }).error).toBe("proposal_declined");

    const acceptDeclined = await api("PATCH", `${path}/${proposal.id}`, ownerTok, {
      action: "accept",
      expectedRevSeq: declined.revSeq,
      acknowledgeStale: true
    });
    expect(acceptDeclined.status).toBe(409);
    expect(((await acceptDeclined.json()) as { error: string }).error).toBe("proposal_declined");

    // Reopen first, then owner dispatches the apply turn (which itself advances roomHead 0 -> 1).
    const reopenedRes = await api("PATCH", `${path}/${proposal.id}`, ownerTok, {
      action: "reopen",
      expectedRevSeq: declined.revSeq
    });
    expect(reopenedRes.status).toBe(200);
    const reopened = ((await reopenedRes.json()) as { proposal: { revSeq: number; status: string } }).proposal;
    expect(reopened.status).toBe("open");

    const ownerWs = await connectChatWs(chatId, ownerTok, "dev-owner");
    ownerWs.sendFrame(FRAME.push, { batchId: "apply-send-1" }, enc.encode("Apply proposal prompt"));
    await ownerWs.nextOf(FRAME.ack);
    ownerWs.socket.close();

    // Post-dispatch link_apply with acknowledgeStale: true succeeds even though the send bumped roomHead.
    const linkedReq = await api("PATCH", `${path}/${proposal.id}`, ownerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_apply_req_1",
      expectedRevSeq: reopened.revSeq,
      acknowledgeStale: true
    });
    expect(linkedReq.status).toBe(200);

    // Attach result once -> 200; repeat exact same result -> 200 idempotent; conflicting result -> 409 stale_proposal_apply!
    const linkedResA = await api("PATCH", `${path}/${proposal.id}`, ownerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_apply_req_1",
      appliedResultMessageId: "m_apply_res_a"
    });
    expect(linkedResA.status).toBe(200);

    const linkedResADup = await api("PATCH", `${path}/${proposal.id}`, ownerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_apply_req_1",
      appliedResultMessageId: "m_apply_res_a"
    });
    expect(linkedResADup.status).toBe(200);
    expect(((await linkedResADup.json()) as { idempotent: boolean }).idempotent).toBe(true);

    const linkedResConflict = await api("PATCH", `${path}/${proposal.id}`, ownerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_apply_req_1",
      appliedResultMessageId: "m_apply_res_b"
    });
    expect(linkedResConflict.status).toBe(409);
    const linkedConflictBody = (await linkedResConflict.json()) as {
      error: string;
      proposal: { appliedResultMessageId: string };
    };
    expect(linkedConflictBody.error).toBe("stale_proposal_apply");
    expect(linkedConflictBody.proposal.appliedResultMessageId).toBe("m_apply_res_a");
  });

  it("binds stale/conflict acknowledgment to the exact reviewed head and conflict set while keeping post-send link_apply green", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const chatId = newId("chat_ack_bound");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          title: "Bound ack checks",
          orgRole: "none",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const path = `/chat2/${chatId}/proposals`;
    const propA = ((await (await api("POST", path, viewerTok, {
      title: "Proposal A",
      rationale: "Update jwt.rs",
      baseHeadSeq: 0,
      changes: [{ id: "c1", kind: "diff", filePath: "src/jwt.rs", diffText: "+check_a();" }]
    })).json()) as { proposal: { id: string; revSeq: number } }).proposal;

    const propB = ((await (await api("POST", path, viewerTok, {
      title: "Proposal B",
      rationale: "Alternative jwt.rs update",
      baseHeadSeq: 0,
      changes: [{ id: "c1", kind: "diff", filePath: "src/jwt.rs", diffText: "+check_b();" }]
    })).json()) as { proposal: { id: string; revSeq: number } }).proposal;

    // Advance source head 0 -> 1.
    const ws = await connectChatWs(chatId, ownerTok, "dev-owner");
    ws.sendFrame(FRAME.push, { batchId: "head-1" }, enc.encode("Source edit 1"));
    await ws.nextOf(FRAME.ack);

    // Owner accepts propB (at head 1, no conflicts yet).
    expect(
      (
        await api("PATCH", `${path}/${propB.id}`, ownerTok, {
          action: "accept",
          expectedRevSeq: propB.revSeq,
          acknowledgeStale: true,
          acknowledgedRoomHeadSeq: 1,
          acknowledgedConflictFiles: [],
          acknowledgedConflictProposalIds: []
        })
      ).status
    ).toBe(200);

    // Stale-bound accept on propA carrying old empty conflict set MUST fail with 409 proposal_conflict!
    const staleConflictAck = await api("PATCH", `${path}/${propA.id}`, ownerTok, {
      action: "accept",
      expectedRevSeq: propA.revSeq,
      acknowledgeStale: true,
      acknowledgedRoomHeadSeq: 1,
      acknowledgedConflictFiles: [],
      acknowledgedConflictProposalIds: []
    });
    expect(staleConflictAck.status).toBe(409);
    const staleConflictBody = (await staleConflictAck.json()) as {
      error: string;
      conflictingFiles: string[];
      conflictingProposalIds: string[];
    };
    expect(staleConflictBody.error).toBe("proposal_conflict");
    expect(staleConflictBody.conflictingFiles).toEqual(["src/jwt.rs"]);
    expect(staleConflictBody.conflictingProposalIds).toEqual([propB.id]);

    // Advance head 1 -> 2: accept with acknowledgedRoomHeadSeq=1 MUST fail with 409 stale_base even with updated conflicts!
    ws.sendFrame(FRAME.push, { batchId: "head-2" }, enc.encode("Source edit 2"));
    await ws.nextOf(FRAME.ack);
    const staleHeadAck = await api("PATCH", `${path}/${propA.id}`, ownerTok, {
      action: "accept",
      expectedRevSeq: propA.revSeq,
      acknowledgeStale: true,
      acknowledgedRoomHeadSeq: 1,
      acknowledgedConflictFiles: ["src/jwt.rs"],
      acknowledgedConflictProposalIds: [propB.id]
    });
    expect(staleHeadAck.status).toBe(409);
    expect(((await staleHeadAck.json()) as { error: string }).error).toBe("stale_base");

    // Accept with exact fresh head=2 + exact conflicts SUCCEEDS!
    const goodAccept = await api("PATCH", `${path}/${propA.id}`, ownerTok, {
      action: "accept",
      expectedRevSeq: propA.revSeq,
      acknowledgeStale: true,
      acknowledgedRoomHeadSeq: 2,
      acknowledgedConflictFiles: ["src/jwt.rs"],
      acknowledgedConflictProposalIds: [propB.id]
    });
    expect(goodAccept.status).toBe(200);
    const acceptedA = ((await goodAccept.json()) as { proposal: { revSeq: number } }).proposal;

    // Owner sends apply prompt -> roomHead bumps 2 -> 3.
    ws.sendFrame(FRAME.push, { batchId: "head-3-apply" }, enc.encode("Apply Proposal A"));
    await ws.nextOf(FRAME.ack);
    ws.socket.close();

    // Post-send link_apply STILL succeeds with acknowledgedRoomHeadSeq=2 and exact conflicts!
    const goodLink = await api("PATCH", `${path}/${propA.id}`, ownerTok, {
      action: "link_apply",
      appliedRequestMessageId: "m_req_a",
      expectedRevSeq: acceptedA.revSeq,
      acknowledgeStale: true,
      acknowledgedRoomHeadSeq: 2,
      acknowledgedConflictFiles: ["src/jwt.rs"],
      acknowledgedConflictProposalIds: [propB.id]
    });
    expect(goodLink.status).toBe(200);
  });
});
