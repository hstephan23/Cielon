import { SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import type { MessageReaction, SessionComment } from "../../src/share-types";
import { signWorkOsPayload } from "../../src/user-directory";

const SECRET = "workos_whsec_test";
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

const api = (method: string, path: string, token: string, body?: unknown) =>
  SELF.fetch(`https://edge.test${path}`, {
    method,
    headers: {
      authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
      ...(body !== undefined ? { "content-type": "application/json" } : {})
    },
    ...(body !== undefined ? { body: JSON.stringify(body) } : {})
  });

interface ChatWsClient {
  socket: WebSocket;
  frames: Frame[];
  sendFrame: (type: Frame["type"], header: Record<string, unknown>, payload?: Uint8Array) => void;
  nextOf: (type: Frame["type"]) => Promise<Frame>;
}

const connectChatWs = async (chatId: string, token: string, device: string): Promise<ChatWsClient> => {
  const res = await SELF.fetch(
    `https://edge.test/chat2/${encodeURIComponent(chatId)}/ws?device=${encodeURIComponent(device)}&chatId=${encodeURIComponent(chatId)}`,
    {
      headers: {
        authorization: `Bearer ${token}`,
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
  const sendFrame = (
    type: Frame["type"],
    header: Record<string, unknown>,
    payload?: Uint8Array
  ) => {
    const encoded = encodeFrame(type, header, payload);
    socket.send(
      encoded.buffer.slice(encoded.byteOffset, encoded.byteOffset + encoded.byteLength) as ArrayBuffer
    );
  };
  const nextOf = async (type: Frame["type"]): Promise<Frame> => {
    for (;;) {
      const idx = frames.findIndex((f) => f.type === type);
      if (idx >= 0) return frames.splice(idx, 1)[0]!;
      if (closed) throw new Error(`socket closed (${closed.code}: ${closed.reason}) before 0x${type.toString(16)}`);
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
  };
  sendFrame(FRAME.hello, { cursor: 0, device });
  await nextOf(FRAME.state);
  return { socket, frames, sendFrame, nextOf };
};

const setupSharedChat = async () => {
  const orgId = newId("org");
  const ownerId = newUserId("owner");
  const driverId = newUserId("driver");
  const viewerAId = newUserId("viewera");
  const viewerBId = newUserId("viewerb");
  const outsiderId = newUserId("outsider");
  await seedOrg(orgId, [
    { userId: ownerId, role: "admin" },
    { userId: driverId, role: "member" },
    { userId: viewerAId, role: "member" },
    { userId: viewerBId, role: "member" },
    { userId: outsiderId, role: "member" }
  ]);
  const ownerTok = bearerOf(ownerId, orgId);
  const driverTok = bearerOf(driverId, orgId);
  const viewerATok = bearerOf(viewerAId, orgId);
  const viewerBTok = bearerOf(viewerBId, orgId);
  const outsiderTok = bearerOf(outsiderId, orgId);
  const chatId = newId("chat");

  const initRes = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
    hostDeviceId: "mac-host",
    hostKind: "local",
    title: "M2 Review & Reactions",
    orgRole: "none",
    members: [
      { userId: driverId, role: "viewer" },
      { userId: viewerAId, role: "viewer" },
      { userId: viewerBId, role: "viewer" }
    ]
  });
  expect(initRes.status).toBe(200);
  await initRes.body?.cancel();

  const shareRes = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
    hostDeviceId: "mac-host",
    hostKind: "local",
    confirmLocalDriver: true,
    title: "M2 Review & Reactions",
    orgRole: "none",
    members: [
      { userId: driverId, role: "driver" },
      { userId: viewerAId, role: "viewer" },
      { userId: viewerBId, role: "viewer" }
    ]
  });
  expect(shareRes.status).toBe(200);
  await shareRes.body?.cancel();

  return {
    orgId,
    chatId,
    ownerId,
    driverId,
    viewerAId,
    viewerBId,
    outsiderId,
    ownerTok,
    driverTok,
    viewerATok,
    viewerBTok,
    outsiderTok
  };
};

describe("Multiplayer Review Anchors, Lifecycle & Reactions (Milestone 2)", () => {
  it("persists typed message/code/diff/preview anchors, validates inputs, clears on delete, and stays isolated from agent rows", async () => {
    const ctx = await setupSharedChat();
    const commentsPath = `/chat2/${ctx.chatId}/comments`;

    // Legacy comment without anchor remains backwards-compatible.
    const legacyRes = await api("POST", commentsPath, ctx.viewerATok, {
      body: "Legacy plain note",
      replyToMessageId: "msg_legacy"
    });
    expect(legacyRes.status).toBe(200);
    const { comment: legacy } = (await legacyRes.json()) as { comment: SessionComment };
    expect(legacy.anchor).toBeUndefined();
    expect(legacy.replyToMessageId).toBe("msg_legacy");
    expect(legacy.resolvedAt).toBeNull();
    expect(legacy.resolvedByUserId).toBeNull();

    // Message anchor persists excerpt + offsets and auto-fills replyToMessageId.
    const msgRes = await api("POST", commentsPath, ctx.viewerATok, {
      body: "Check this sentence",
      anchor: {
        kind: "message",
        messageId: "msg_42",
        excerpt: "retry backoff cap is 16s",
        startOffset: 12,
        endOffset: 36,
        revision: "rev_1"
      }
    });
    expect(msgRes.status).toBe(200);
    const { comment: msgAnchored } = (await msgRes.json()) as { comment: SessionComment };
    expect(msgAnchored.replyToMessageId).toBe("msg_42");
    expect(msgAnchored.anchor).toEqual({
      kind: "message",
      messageId: "msg_42",
      excerpt: "retry backoff cap is 16s",
      startOffset: 12,
      endOffset: 36,
      revision: "rev_1"
    });

    // Mismatched replyToMessageId vs message anchor is rejected.
    expect(
      (
        await api("POST", commentsPath, ctx.viewerATok, {
          body: "Mismatch",
          replyToMessageId: "msg_other",
          anchor: { kind: "message", messageId: "msg_42" }
        })
      ).status
    ).toBe(400);

    // Code, diff, and preview anchors persist stable identifiers and revisions.
    const codeRes = await api("POST", commentsPath, ctx.driverTok, {
      body: "Guard nil here",
      anchor: {
        kind: "code",
        filePath: "src/auth/token.rs",
        startLine: 44,
        endLine: 48,
        revision: "abc1234",
        excerpt: "let tok = header.strip_prefix(\"Bearer \")?;"
      }
    });
    expect(codeRes.status).toBe(200);
    const { comment: codeAnchored } = (await codeRes.json()) as { comment: SessionComment };
    expect(codeAnchored.anchor).toEqual({
      kind: "code",
      filePath: "src/auth/token.rs",
      startLine: 44,
      endLine: 48,
      revision: "abc1234",
      excerpt: "let tok = header.strip_prefix(\"Bearer \")?;"
    });

    const diffRes = await api("POST", commentsPath, ctx.ownerTok, {
      body: "Hunk drops error logging",
      anchor: {
        kind: "diff",
        filePath: "edge/src/chat-room.ts",
        startLine: 210,
        endLine: 216,
        side: "new",
        hunkHeader: "@@ -208,4 +210,7 @@",
        revision: "main..head",
        excerpt: "+ if (access.frozen) return json({ error: \"session_frozen\" }, 403);"
      }
    });
    expect(diffRes.status).toBe(200);
    const { comment: diffAnchored } = (await diffRes.json()) as { comment: SessionComment };
    expect(diffAnchored.anchor?.kind).toBe("diff");

    const previewRes = await api("POST", commentsPath, ctx.viewerATok, {
      body: "Button wraps on narrow width",
      anchor: {
        kind: "preview",
        previewId: "prev_web_1",
        url: "https://preview.example.test/checkout",
        selector: "button[data-testid='pay-now']",
        label: "Pay now button",
        excerpt: "Pay $49.00",
        x: 0.72,
        y: 0.41,
        revision: "build-88"
      }
    });
    expect(previewRes.status).toBe(200);
    const { comment: previewAnchored } = (await previewRes.json()) as { comment: SessionComment };
    expect(previewAnchored.anchor).toEqual({
      kind: "preview",
      previewId: "prev_web_1",
      url: "https://preview.example.test/checkout",
      selector: "button[data-testid='pay-now']",
      label: "Pay now button",
      excerpt: "Pay $49.00",
      x: 0.72,
      y: 0.41,
      revision: "build-88"
    });

    // Reject dangerous/malformed anchors.
    for (const badAnchor of [
      { kind: "preview", url: "javascript:alert(1)" },
      { kind: "preview", x: 1.5, label: "offscreen" },
      { kind: "preview" },
      { kind: "code", filePath: "a.rs", startLine: 10, endLine: 5 },
      { kind: "code", filePath: "bad\u0000path", startLine: 1 },
      { kind: "diff", filePath: "a.rs", startLine: 1, side: "invalid" },
      { kind: "unknown", filePath: "a.rs" }
    ]) {
      expect((await api("POST", commentsPath, ctx.viewerATok, { body: "bad", anchor: badAnchor })).status).toBe(400);
    }

    // Viewer posting code/diff/preview anchors still has NO write access to agent rows or command authors.
    expect((await api("POST", `/chat2/${ctx.chatId}/command-authors`, ctx.viewerATok, { commandId: "cmd_1" })).status).toBe(403);
    expect((await api("POST", `/chat2/${ctx.chatId}/rows?device=v1&batchId=b1`, ctx.viewerATok, {})).status).toBe(403);

    // Deleting an anchored comment clears body & anchor and broadcasts tombstone with higher revSeq.
    const delRes = await api("DELETE", `${commentsPath}/${previewAnchored.id}`, ctx.viewerATok);
    expect(delRes.status).toBe(200);
    const { comment: deleted } = (await delRes.json()) as { comment: SessionComment };
    expect(deleted.body).toBe("");
    expect(deleted.anchor).toBeUndefined();
    expect(deleted.deletedAt).not.toBeNull();
    expect(deleted.revSeq!).toBeGreaterThan(previewAnchored.revSeq!);

    // Agent row log stayed completely untouched.
    const stats = (await (await api("GET", `/chat2/${ctx.chatId}/stats`, ctx.ownerTok)).json()) as { rowCount: number };
    expect(stats.rowCount).toBe(0);
  });

  it("enforces resolve/reopen attribution, review provenance ACLs, permission changes, frozen guards, and reconnect convergence", async () => {
    const ctx = await setupSharedChat();
    const commentsPath = `/chat2/${ctx.chatId}/comments`;
    const ownerWs = await connectChatWs(ctx.chatId, ctx.ownerTok, "owner-dev");
    const driverWs = await connectChatWs(ctx.chatId, ctx.driverTok, "driver-dev");

    // Viewer A posts a suggestion comment.
    const createdRes = await api("POST", commentsPath, ctx.viewerATok, {
      body: "Use constant-time compare for signatures",
      anchor: { kind: "code", filePath: "src/verify.rs", startLine: 18, revision: "v1" }
    });
    expect(createdRes.status).toBe(200);
    const { comment: created } = (await createdRes.json()) as { comment: SessionComment };
    await ownerWs.nextOf(FRAME.commentEvent);
    await driverWs.nextOf(FRAME.commentEvent);

    // Viewer B (neither author nor owner/driver) cannot resolve Viewer A's comment.
    expect(
      (await api("PATCH", `${commentsPath}/${created.id}`, ctx.viewerBTok, { resolved: true })).status
    ).toBe(403);

    // Viewer A cannot link a reviewed agent run.
    expect(
      (
        await api("PATCH", `${commentsPath}/${created.id}`, ctx.viewerATok, {
          review: { requestMessageId: "req_forged" }
        })
      ).status
    ).toBe(403);

    // Driver links reviewed prompt; server derives reviewedByUserId from auth header (ignoring forged fields).
    const linkReqRes = await api("PATCH", `${commentsPath}/${created.id}`, ctx.driverTok, {
      review: { requestMessageId: "msg_req_1" },
      reviewedByUserId: ctx.ownerId
    });
    expect(linkReqRes.status).toBe(200);
    const { comment: linkedReq } = (await linkReqRes.json()) as { comment: SessionComment };
    expect(linkedReq.reviewedRequestMessageId).toBe("msg_req_1");
    expect(linkedReq.reviewedResultMessageId).toBeUndefined();
    expect(linkedReq.reviewedByUserId).toBe(ctx.driverId);
    expect(linkedReq.editedAt).toBeNull();
    expect(linkedReq.revSeq!).toBeGreaterThan(created.revSeq!);
    await ownerWs.nextOf(FRAME.commentEvent);
    await driverWs.nextOf(FRAME.commentEvent);

    // Duplicate identical link is idempotent and does not bump revSeq.
    const dupLinkRes = await api("PATCH", `${commentsPath}/${created.id}`, ctx.driverTok, {
      review: { requestMessageId: "msg_req_1" }
    });
    expect(dupLinkRes.status).toBe(200);
    const { comment: dupLinked } = (await dupLinkRes.json()) as { comment: SessionComment };
    expect(dupLinked.revSeq).toBe(linkedReq.revSeq);

    // Disconnect driver before owner attaches result and resolves, then verify reconnect convergence.
    const driverLastRev = linkedReq.revSeq!;
    driverWs.socket.close();

    // Owner attaches result message; preserves original reviewedRequestMessageId and reviewedByUserId.
    const linkResultRes = await api("PATCH", `${commentsPath}/${created.id}`, ctx.ownerTok, {
      review: { resultMessageId: "msg_res_1" }
    });
    expect(linkResultRes.status).toBe(200);
    const { comment: linkedBoth } = (await linkResultRes.json()) as { comment: SessionComment };
    expect(linkedBoth.reviewedRequestMessageId).toBe("msg_req_1");
    expect(linkedBoth.reviewedResultMessageId).toBe("msg_res_1");
    expect(linkedBoth.reviewedByUserId).toBe(ctx.driverId);
    await ownerWs.nextOf(FRAME.commentEvent);

    // Viewer A resolves own comment (server derives resolvedByUserId = viewerAId, ignoring spoofed body).
    const res1 = await api("PATCH", `${commentsPath}/${created.id}`, ctx.viewerATok, {
      resolved: true,
      resolvedByUserId: ctx.ownerId
    });
    expect(res1.status).toBe(200);
    const { comment: resolved1 } = (await res1.json()) as { comment: SessionComment };
    expect(resolved1.resolvedByUserId).toBe(ctx.viewerAId);
    expect(typeof resolved1.resolvedAt).toBe("number");
    expect(resolved1.editedAt).toBeNull();
    await ownerWs.nextOf(FRAME.commentEvent);

    // Duplicate resolve is idempotent (no revSeq bump, original resolver kept).
    const dupRes = await api("PATCH", `${commentsPath}/${created.id}`, ctx.ownerTok, { resolved: true });
    expect(dupRes.status).toBe(200);
    const { comment: dupResolved } = (await dupRes.json()) as { comment: SessionComment };
    expect(dupResolved.revSeq).toBe(resolved1.revSeq);
    expect(dupResolved.resolvedByUserId).toBe(ctx.viewerAId);

    // Owner reopens, then edits prose; prose edit preserves anchor and review provenance.
    const reopenRes = await api("PATCH", `${commentsPath}/${created.id}`, ctx.ownerTok, { resolved: false });
    expect(reopenRes.status).toBe(200);
    const { comment: reopened } = (await reopenRes.json()) as { comment: SessionComment };
    expect(reopened.resolvedAt).toBeNull();
    expect(reopened.resolvedByUserId).toBeNull();
    expect(reopened.revSeq!).toBeGreaterThan(resolved1.revSeq!);
    await ownerWs.nextOf(FRAME.commentEvent);

    const editRes = await api("PATCH", `${commentsPath}/${created.id}`, ctx.viewerATok, {
      body: "Use subtle::ConstantTimeEq for signatures"
    });
    expect(editRes.status).toBe(200);
    const { comment: edited } = (await editRes.json()) as { comment: SessionComment };
    expect(edited.editedAt).not.toBeNull();
    expect(edited.anchor?.kind).toBe("code");
    expect(edited.reviewedRequestMessageId).toBe("msg_req_1");
    expect(edited.reviewedResultMessageId).toBe("msg_res_1");
    await ownerWs.nextOf(FRAME.commentEvent);

    // Reconnected driver catches up monotonically via WS commentsSync(afterSeq).
    const driverWs2 = await connectChatWs(ctx.chatId, ctx.driverTok, "driver-dev-2");
    driverWs2.sendFrame(FRAME.commentsSync, { afterSeq: driverLastRev });
    const syncFrame = await driverWs2.nextOf(FRAME.commentsSync);
    const syncBody = JSON.parse(new TextDecoder().decode(syncFrame.payload)) as {
      comments: SessionComment[];
      headSeq: number;
    };
    expect(syncBody.headSeq).toBe(edited.revSeq);
    expect(syncBody.comments).toHaveLength(1);
    expect(syncBody.comments[0]).toMatchObject({
      id: created.id,
      body: "Use subtle::ConstantTimeEq for signatures",
      resolvedAt: null,
      resolvedByUserId: null,
      reviewedRequestMessageId: "msg_req_1",
      reviewedResultMessageId: "msg_res_1",
      reviewedByUserId: ctx.driverId
    });

    // Demoting driver -> viewer immediately revokes ability to resolve others' comments or link reviews.
    const demoteRes = await api("PUT", `/org/${ctx.orgId}/shares/${ctx.chatId}`, ctx.ownerTok, {
      members: [
        { userId: ctx.driverId, role: "viewer" },
        { userId: ctx.viewerAId, role: "viewer" },
        { userId: ctx.viewerBId, role: "viewer" }
      ]
    });
    expect(demoteRes.status).toBe(200);
    await demoteRes.body?.cancel();
    expect(
      (await api("PATCH", `${commentsPath}/${created.id}`, ctx.driverTok, { resolved: true })).status
    ).toBe(403);
    expect(
      (
        await api("PATCH", `${commentsPath}/${created.id}`, ctx.driverTok, {
          review: { requestMessageId: "msg_req_2" }
        })
      ).status
    ).toBe(403);

    // Freezing the thread blocks resolve/reopen and review linking with 403 session_frozen while GET still works.
    const freezeRes = await api("PUT", `/org/${ctx.orgId}/shares/${ctx.chatId}`, ctx.ownerTok, {
      frozen: true,
      members: [
        { userId: ctx.driverId, role: "viewer" },
        { userId: ctx.viewerAId, role: "viewer" }
      ]
    });
    expect(freezeRes.status).toBe(200);
    await freezeRes.body?.cancel();
    const frozenResolve = await api("PATCH", `${commentsPath}/${created.id}`, ctx.ownerTok, { resolved: true });
    expect(frozenResolve.status).toBe(403);
    expect(await frozenResolve.json()).toMatchObject({ error: "session_frozen" });
    const frozenReview = await api("PATCH", `${commentsPath}/${created.id}`, ctx.ownerTok, {
      review: { resultMessageId: "msg_res_2" }
    });
    expect(frozenReview.status).toBe(403);
    expect(await frozenReview.json()).toMatchObject({ error: "session_frozen" });
    expect((await api("GET", commentsPath, ctx.viewerATok)).status).toBe(200);

    // Outsider / removed Viewer B gets 403.
    expect((await api("GET", commentsPath, ctx.viewerBTok)).status).toBe(403);
    expect((await api("GET", commentsPath, ctx.outsiderTok)).status).toBe(403);

    ownerWs.socket.close();
    driverWs2.socket.close();
  });

  it("syncs idempotent server-authenticated message reactions across reconnects, edits, multiple identities, and frozen/revoked states", async () => {
    const ctx = await setupSharedChat();
    const reactionsPath = `/chat2/${ctx.chatId}/reactions`;
    const commentsPath = `/chat2/${ctx.chatId}/comments`;

    const ownerWs = await connectChatWs(ctx.chatId, ctx.ownerTok, "owner-dev");
    const viewerWs = await connectChatWs(ctx.chatId, ctx.viewerATok, "viewer-dev");

    // Viewer adds 👍 on msg_1 (forged userId in body MUST be ignored in favor of auth header).
    const add1Res = await api("POST", reactionsPath, ctx.viewerATok, {
      messageId: "msg_1",
      emoji: "👍",
      userId: ctx.ownerId
    });
    expect(add1Res.status).toBe(200);
    const add1 = (await add1Res.json()) as { ok: boolean; reaction: MessageReaction; changed: boolean };
    expect(add1.changed).toBe(true);
    expect(add1.reaction.userId).toBe(ctx.viewerAId);
    expect(add1.reaction.messageId).toBe("msg_1");
    expect(add1.reaction.emoji).toBe("👍");
    expect(add1.reaction.removedAt).toBeNull();

    // Both connected participants receive FRAME.reactionEvent (0x1b).
    const ownerEv1 = await ownerWs.nextOf(FRAME.reactionEvent);
    const viewerEv1 = await viewerWs.nextOf(FRAME.reactionEvent);
    expect(ownerEv1.header).toMatchObject({ op: "add", messageId: "msg_1", userId: ctx.viewerAId, emoji: "👍" });
    expect(viewerEv1.header).toMatchObject({ op: "add", messageId: "msg_1", userId: ctx.viewerAId, emoji: "👍" });

    // Duplicate add by same user is idempotent (changed: false, same revSeq, no duplicate row).
    const dupAddRes = await api("POST", reactionsPath, ctx.viewerATok, { messageId: "msg_1", emoji: "👍" });
    expect(dupAddRes.status).toBe(200);
    const dupAdd = (await dupAddRes.json()) as { reaction: MessageReaction; changed: boolean };
    expect(dupAdd.changed).toBe(false);
    expect(dupAdd.reaction.revSeq).toBe(add1.reaction.revSeq);

    // Owner also adds 👍 on msg_1 -> distinct person row; both tracked separately.
    const addOwnerRes = await api("POST", reactionsPath, ctx.ownerTok, { messageId: "msg_1", emoji: "👍" });
    expect(addOwnerRes.status).toBe(200);
    const addOwner = (await addOwnerRes.json()) as { reaction: MessageReaction; changed: boolean };
    expect(addOwner.changed).toBe(true);
    expect(addOwner.reaction.userId).toBe(ctx.ownerId);
    await ownerWs.nextOf(FRAME.reactionEvent);
    await viewerWs.nextOf(FRAME.reactionEvent);

    // Invalid reaction inputs fail closed.
    expect((await api("POST", reactionsPath, ctx.ownerTok, { messageId: "msg_1", emoji: "   " })).status).toBe(400);
    expect((await api("POST", reactionsPath, ctx.ownerTok, { messageId: "msg_1", emoji: "a b" })).status).toBe(400);
    expect((await api("POST", reactionsPath, ctx.ownerTok, { messageId: "msg_1", emoji: "x".repeat(40) })).status).toBe(400);
    expect((await api("POST", reactionsPath, ctx.ownerTok, { messageId: "", emoji: "🔥" })).status).toBe(400);

    // Disconnect viewer while owner performs multiple mutations + comment edits, then reconnect to test convergence.
    const viewerLastSeq = addOwner.reaction.revSeq;
    viewerWs.socket.close();

    // Owner adds 🚀, then removes 👍, duplicates remove (idempotent), then adds+removes+re-adds 🔥.
    const rocketRes = await api("POST", reactionsPath, ctx.ownerTok, { messageId: "msg_2", emoji: "🚀" });
    expect(rocketRes.status).toBe(200);
    await ownerWs.nextOf(FRAME.reactionEvent);

    const rm1Res = await api("DELETE", reactionsPath, ctx.ownerTok, { messageId: "msg_1", emoji: "👍" });
    expect(rm1Res.status).toBe(200);
    const rm1 = (await rm1Res.json()) as { reaction: MessageReaction; changed: boolean };
    expect(rm1.changed).toBe(true);
    expect(rm1.reaction.removedAt).not.toBeNull();
    await ownerWs.nextOf(FRAME.reactionEvent);

    // Duplicate remove is idempotent; removing a never-added reaction is also idempotent.
    const dupRm = (await (
      await api("DELETE", reactionsPath, ctx.ownerTok, { messageId: "msg_1", emoji: "👍" })
    ).json()) as { reaction: MessageReaction; changed: boolean };
    expect(dupRm.changed).toBe(false);
    expect(dupRm.reaction.revSeq).toBe(rm1.reaction.revSeq);

    const ghostRm = (await (
      await api("DELETE", reactionsPath, ctx.ownerTok, { messageId: "msg_99", emoji: "🎉" })
    ).json()) as { reaction: MessageReaction | null; changed: boolean };
    expect(ghostRm.changed).toBe(false);
    expect(ghostRm.reaction).toBeNull();

    // Add -> remove -> re-add 🔥 reactivates with higher revSeq and removedAt: null.
    await (await api("POST", reactionsPath, ctx.driverTok, { messageId: "msg_1", emoji: "🔥" })).body?.cancel();
    await ownerWs.nextOf(FRAME.reactionEvent);
    await (await api("DELETE", reactionsPath, ctx.driverTok, { messageId: "msg_1", emoji: "🔥" })).body?.cancel();
    await ownerWs.nextOf(FRAME.reactionEvent);
    const readdRes = await api("POST", reactionsPath, ctx.driverTok, { messageId: "msg_1", emoji: "🔥" });
    const readd = (await readdRes.json()) as { reaction: MessageReaction; changed: boolean };
    expect(readd.changed).toBe(true);
    expect(readd.reaction.removedAt).toBeNull();
    await ownerWs.nextOf(FRAME.reactionEvent);

    // Posting and editing comments does not disturb reactions.
    const cRes = await api("POST", commentsPath, ctx.ownerTok, { body: "v1", replyToMessageId: "msg_1" });
    const { comment: c } = (await cRes.json()) as { comment: SessionComment };
    await (await api("PATCH", `${commentsPath}/${c.id}`, ctx.ownerTok, { body: "v2 edited" })).body?.cancel();

    // Viewer reconnects and catches up via WS FRAME.reactionsSync (0x1c) from viewerLastSeq.
    const viewerWs2 = await connectChatWs(ctx.chatId, ctx.viewerATok, "viewer-dev-2");
    viewerWs2.sendFrame(FRAME.reactionsSync, { afterSeq: viewerLastSeq });
    const syncFrame = await viewerWs2.nextOf(FRAME.reactionsSync);
    const delta = JSON.parse(new TextDecoder().decode(syncFrame.payload)) as {
      reactions: MessageReaction[];
      headSeq: number;
    };
    expect(delta.headSeq).toBe(readd.reaction.revSeq);

    // Apply initial + delta on viewer side and verify exact convergence with full GET /reactions on owner side.
    const viewerMap = new Map<string, MessageReaction>();
    const keyOf = (r: MessageReaction) => `${r.messageId}\0${r.userId}\0${r.emoji}`;
    const merge = (r: MessageReaction) => {
      const k = keyOf(r);
      const prev = viewerMap.get(k);
      if (!prev || r.revSeq > prev.revSeq) viewerMap.set(k, r);
    };
    merge(add1.reaction);
    merge(addOwner.reaction);
    for (const r of delta.reactions) merge(r);

    const fullOwner = (await (await api("GET", reactionsPath, ctx.ownerTok)).json()) as {
      reactions: MessageReaction[];
      headSeq: number;
    };
    expect(fullOwner.headSeq).toBe(delta.headSeq);
    const activeOf = (list: Iterable<MessageReaction>) =>
      [...list]
        .filter((r) => r.removedAt === null)
        .map((r) => `${r.messageId}|${r.userId}|${r.emoji}`)
        .sort();
    expect(activeOf(viewerMap.values())).toEqual(activeOf(fullOwner.reactions));
    expect(activeOf(viewerMap.values())).toEqual(
      [
        `msg_1|${ctx.driverId}|🔥`,
        `msg_1|${ctx.viewerAId}|👍`,
        `msg_2|${ctx.ownerId}|🚀`
      ].sort()
    );

    // Reactions NEVER synthesize agent rows.
    const stats = (await (await api("GET", `/chat2/${ctx.chatId}/stats`, ctx.ownerTok)).json()) as { rowCount: number };
    expect(stats.rowCount).toBe(0);

    // Frozen session rejects reaction mutations (403 session_frozen) while allowing reads; outsider gets 403.
    const freezeRes = await api("PUT", `/org/${ctx.orgId}/shares/${ctx.chatId}`, ctx.ownerTok, {
      frozen: true,
      members: [{ userId: ctx.viewerAId, role: "viewer" }]
    });
    expect(freezeRes.status).toBe(200);
    await freezeRes.body?.cancel();
    const frozenAdd = await api("POST", reactionsPath, ctx.ownerTok, { messageId: "msg_1", emoji: "❤️" });
    expect(frozenAdd.status).toBe(403);
    expect(await frozenAdd.json()).toMatchObject({ error: "session_frozen" });
    expect((await api("DELETE", reactionsPath, ctx.viewerATok, { messageId: "msg_1", emoji: "👍" })).status).toBe(403);
    expect((await api("GET", reactionsPath, ctx.viewerATok)).status).toBe(200);
    // Removed driver & outsider get 403 even on GET.
    expect((await api("GET", reactionsPath, ctx.driverTok)).status).toBe(403);
    expect((await api("GET", reactionsPath, ctx.outsiderTok)).status).toBe(403);

    ownerWs.socket.close();
    viewerWs2.socket.close();
  });

  it("clears stale results on re-review, binds results to expectedRequestMessageId, retains reopen attribution, and avoids lost concurrent edits", async () => {
    const ctx = await setupSharedChat();
    const chat = `/chat2/${ctx.chatId}/comments`;
    const created = await api("POST", chat, ctx.viewerATok, { body: "Review the wording" });
    expect(created.status).toBe(200);
    const { comment: c } = (await created.json()) as { comment: SessionComment };
    const path = `${chat}/${c.id}`;

    // 1. First review links req1 + res1.
    const first = await api("PATCH", path, ctx.driverTok, {
      review: { requestMessageId: "req1", resultMessageId: "res1" }
    });
    expect(first.status).toBe(200);
    const { comment: afterFirst } = (await first.json()) as { comment: SessionComment };
    expect(afterFirst.reviewedRequestMessageId).toBe("req1");
    expect(afterFirst.reviewedResultMessageId).toBe("res1");
    expect(afterFirst.reviewedByUserId).toBe(ctx.driverId);

    // 2. Second review switches req1 -> req2 and MUST clear previous res1.
    const second = await api("PATCH", path, ctx.ownerTok, {
      review: { requestMessageId: "req2" }
    });
    expect(second.status).toBe(200);
    const { comment: afterSecond } = (await second.json()) as { comment: SessionComment };
    expect(afterSecond.reviewedRequestMessageId).toBe("req2");
    expect(afterSecond.reviewedResultMessageId).toBeUndefined();
    expect(afterSecond.reviewedByUserId).toBe(ctx.ownerId);

    // 3. Delayed result for req1 (bound via expectedRequestMessageId) is rejected with 409 and cannot overwrite req2.
    const staleResult = await api("PATCH", path, ctx.driverTok, {
      review: { expectedRequestMessageId: "req1", resultMessageId: "res1_late" }
    });
    expect(staleResult.status).toBe(409);
    const staleBody = (await staleResult.json()) as { error: string; comment: SessionComment };
    expect(staleBody.error).toBe("stale_review_request");
    expect(staleBody.comment.reviewedRequestMessageId).toBe("req2");
    expect(staleBody.comment.reviewedResultMessageId).toBeUndefined();

    // 4. Matching result for req2 attaches cleanly; idempotent replay does not bump revSeq.
    const matched = await api("PATCH", path, ctx.ownerTok, {
      review: { expectedRequestMessageId: "req2", resultMessageId: "res2" }
    });
    expect(matched.status).toBe(200);
    const { comment: afterMatched } = (await matched.json()) as { comment: SessionComment };
    expect(afterMatched.reviewedRequestMessageId).toBe("req2");
    expect(afterMatched.reviewedResultMessageId).toBe("res2");

    const replay = await api("PATCH", path, ctx.ownerTok, {
      review: { expectedRequestMessageId: "req2", resultMessageId: "res2" }
    });
    expect(replay.status).toBe(200);
    const { comment: afterReplay } = (await replay.json()) as { comment: SessionComment };
    expect(afterReplay.revSeq).toBe(afterMatched.revSeq);

    // 5. Resolve then reopen retains reopenedAt + reopenedByUserId while clearing resolved fields.
    const resolvedRes = await api("PATCH", path, ctx.driverTok, { resolved: true });
    expect(resolvedRes.status).toBe(200);
    const { comment: resolvedComment } = (await resolvedRes.json()) as { comment: SessionComment };
    expect(resolvedComment.resolvedByUserId).toBe(ctx.driverId);
    expect(typeof resolvedComment.resolvedAt).toBe("number");

    const reopenedRes = await api("PATCH", path, ctx.ownerTok, { resolved: false });
    expect(reopenedRes.status).toBe(200);
    const { comment: reopenedComment } = (await reopenedRes.json()) as { comment: SessionComment };
    expect(reopenedComment.resolvedAt).toBeNull();
    expect(reopenedComment.resolvedByUserId).toBeNull();
    expect(typeof reopenedComment.reopenedAt).toBe("number");
    expect(reopenedComment.reopenedByUserId).toBe(ctx.ownerId);

    // 6. Concurrent unrelated PATCHes (body edit + resolve + new review link) do not overwrite each other.
    const [pBody, pResolve, pReview] = await Promise.all([
      api("PATCH", path, ctx.viewerATok, { body: "Review the updated wording" }),
      api("PATCH", path, ctx.driverTok, { resolved: true }),
      api("PATCH", path, ctx.ownerTok, { review: { requestMessageId: "req3", resultMessageId: "res3" } })
    ]);
    expect(pBody.status).toBe(200);
    expect(pResolve.status).toBe(200);
    expect(pReview.status).toBe(200);
    await Promise.all([pBody.body?.cancel(), pResolve.body?.cancel(), pReview.body?.cancel()]);

    const listed = (await (await api("GET", chat, ctx.ownerTok)).json()) as { comments: SessionComment[] };
    const finalComment = listed.comments.find((row) => row.id === c.id);
    expect(finalComment).toBeDefined();
    expect(finalComment!.body).toBe("Review the updated wording");
    expect(finalComment!.resolvedByUserId).toBe(ctx.driverId);
    expect(finalComment!.reviewedRequestMessageId).toBe("req3");
    expect(finalComment!.reviewedResultMessageId).toBe("res3");
    expect(finalComment!.reopenedByUserId).toBe(ctx.ownerId);
  });

  it("recovers an unlinked review from the desktop completion payload, guards reconnect retries, and rejects absolute code/diff paths", async () => {
    const ctx = await setupSharedChat();
    const url = `/chat2/${ctx.chatId}/comments`;

    // Absolute and traversal paths are rejected for BOTH code and diff anchors.
    for (const kind of ["code", "diff"] as const) {
      for (const badPath of ["/Users/example/atlas/src/auth.rs", "../secrets.rs", "C:\\Windows\\win.ini", "~/keys"]) {
        const badRes = await api("POST", url, ctx.driverTok, {
          body: "Should reject unsafe path",
          anchor: {
            kind,
            filePath: badPath,
            startLine: 10
          }
        });
        expect(badRes.status, `${kind} ${badPath}`).toBe(400);
        await badRes.body?.cancel();
      }
    }

    // Create a clean comment; simulate initial request-only PATCH failing before reaching Edge.
    const created = await api("POST", url, ctx.viewerATok, { body: "Investigate key rotation" });
    expect(created.status).toBe(200);
    const { comment: c } = (await created.json()) as { comment: SessionComment };
    const path = `${url}/${c.id}`;

    // 1. Desktop completion retry sends request + expected + result (+ previousRequestMessageId: null) onto unlinked note -> 200.
    const desktopRecovery = {
      requestMessageId: "reqA",
      expectedRequestMessageId: "reqA",
      resultMessageId: "resA"
    };
    const recovered = await api("PATCH", path, ctx.driverTok, { review: desktopRecovery });
    const recoveredPayload = (await recovered.json()) as { comment: SessionComment; error?: string };
    expect(recovered.status, recoveredPayload.error).toBe(200);
    expect(recoveredPayload.comment.reviewedRequestMessageId).toBe("reqA");
    expect(recoveredPayload.comment.reviewedResultMessageId).toBe("resA");

    // 2. Idempotent replay succeeds without advancing revSeq.
    const dup = await api("PATCH", path, ctx.driverTok, { review: desktopRecovery });
    expect(dup.status).toBe(200);
    const { comment: unchanged } = (await dup.json()) as { comment: SessionComment };
    expect(unchanged.revSeq).toBe(recoveredPayload.comment.revSeq);

    // 3. A newer review reqB supersedes reqA.
    const next = await api("PATCH", path, ctx.ownerTok, {
      review: { requestMessageId: "reqB", previousRequestMessageId: "reqA" }
    });
    expect(next.status).toBe(200);
    const { comment: afterB } = (await next.json()) as { comment: SessionComment };
    expect(afterB.reviewedRequestMessageId).toBe("reqB");
    expect(afterB.reviewedResultMessageId ?? null).toBeNull();

    // 4. Delayed desktop completion retry for reqA loses to reqB with 409 stale_review_request.
    const lateCompletion = await api("PATCH", path, ctx.driverTok, { review: desktopRecovery });
    expect(lateCompletion.status).toBe(409);
    const lateBody = (await lateCompletion.json()) as { error?: string; comment: SessionComment };
    expect(lateBody.error).toBe("stale_review_request");
    expect(lateBody.comment.reviewedRequestMessageId).toBe("reqB");

    // 5. Delayed reconnect retry of a request-only patch carrying previousRequestMessageId: null cannot clobber reqB!
    const lateReqOnly = await api("PATCH", path, ctx.driverTok, {
      review: { requestMessageId: "reqA", previousRequestMessageId: null }
    });
    expect(lateReqOnly.status).toBe(409);
    const lateReqBody = (await lateReqOnly.json()) as { error?: string; comment: SessionComment };
    expect(lateReqBody.error).toBe("stale_review_request");
    expect(lateReqBody.comment.reviewedRequestMessageId).toBe("reqB");
  });
});
