import { SELF, env, runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import { chatRoute } from "../../src/chat-route";
import {
  AUTH_ORG_ADMIN_HEADER,
  AUTH_ORG_HEADER,
  AUTH_USER_HEADER,
  CALLER_DEVICE_HEADER,
  PEER_GRANT_HEADER,
  PREVIEW_CHAT_ID_HEADER,
  ROOM_KIND_HEADER,
  RUNNER_ACCOUNT_HEADER,
  RUNNER_DEVICE_HEADER,
  RUNNER_EPOCH_HEADER,
  USER_ID_HEADER
} from "../../src/env";
import { PREVIEW_PUBLISHER_HEADER, PREVIEW_SIGN_IN_HEADER } from "../../src/preview-room";
import type { OrgNotification, SessionComment } from "../../src/share-types";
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

const api = (
  method: string,
  path: string,
  token?: string,
  body?: unknown,
  extraHeaders: Record<string, string> = {}
) =>
  SELF.fetch(`https://edge.test${path}`, {
    method,
    headers: {
      ...(token ? { authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}` } : {}),
      ...(body !== undefined ? { "content-type": "application/json" } : {}),
      ...extraHeaders
    },
    ...(body !== undefined ? { body: JSON.stringify(body) } : {})
  });

const connectOrgWs = async (token: string, orgId: string, device = "mac-1") => {
  const res = await SELF.fetch(
    `https://edge.test/org/${orgId}/ws?device=${encodeURIComponent(device)}`,
    {
      headers: {
        authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
        upgrade: "websocket"
      }
    }
  );
  expect(res.status).toBe(101);
  const ws = res.webSocket!;
  ws.accept();
  const messages: Record<string, unknown>[] = [];
  ws.addEventListener("message", (event) => {
    if (typeof event.data === "string") {
      try {
        messages.push(JSON.parse(event.data) as Record<string, unknown>);
      } catch {
      }
    }
  });
  await expect.poll(() => messages.some((m) => m.type === "hello")).toBe(true);
  return { ws, messages };
};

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
  const waitForClosed = async () => {
    await expect.poll(() => closed).toBeDefined();
    return closed!;
  };
  sendFrame(FRAME.hello, { cursor: 0, device });
  const state = await nextOf(FRAME.state);
  return { socket, state, frames, sendFrame, nextOf, waitForClosed, getClosed: () => closed };
};

const applyCommentsDelta = (
  current: Map<string, SessionComment>,
  delta: readonly SessionComment[]
): SessionComment[] => {
  for (const comment of delta) {
    current.set(comment.id, comment);
  }
  return [...current.values()].sort((a, b) => a.seq - b.seq);
};

describe("Pre-M4 Hardening Pass", () => {
  it("converges comments via revSeq watermark across offline edits and soft-deletes (plus rev_seq=0 legacy fallback)", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const peerId = newUserId("peer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: peerId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const peerTok = bearerOf(peerId, orgId);
    const chatId = newId("cmt_harden");

    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { members: [{ userId: peerId }] })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "host-1",
          members: [{ userId: peerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const ownerWs = await connectChatWs(chatId, ownerTok, "dev-owner");
    const peerWs = await connectChatWs(chatId, peerTok, "dev-peer");

    // 1. Seed initial comment 1 (seq=1, revSeq=1) while peer is online.
    const c1Post = await api("POST", `/chat2/${chatId}/comments`, ownerTok, { body: "First comment" });
    expect(c1Post.status).toBe(200);
    const { comment: c1 } = (await c1Post.json()) as { comment: SessionComment };
    expect(c1).toMatchObject({ seq: 1, revSeq: 1, body: "First comment" });

    const ownerAddEv1 = await ownerWs.nextOf(FRAME.commentEvent);
    const peerAddEv1 = await peerWs.nextOf(FRAME.commentEvent);
    expect(ownerAddEv1.header).toMatchObject({ op: "add", seq: 1, revSeq: 1, id: c1.id });
    expect(peerAddEv1.header).toMatchObject({ op: "add", seq: 1, revSeq: 1, id: c1.id });

    // Peer records local state up to headSeq=1, then disconnects.
    const peerLocal = new Map<string, SessionComment>([[c1.id, c1]]);
    const chatRoomStub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    peerWs.socket.close();
    await expect
      .poll(() => runInDurableObject(chatRoomStub, (_inst, state) => state.getWebSockets().length))
      .toBe(1);

    // 2. While peer is offline: create c2 (seq=2, revSeq=2), edit c1 (PATCH -> revSeq=3),
    //    and soft-delete c2 (DELETE -> revSeq=4).
    const c2Post = await api("POST", `/chat2/${chatId}/comments`, ownerTok, { body: "Second comment" });
    expect(c2Post.status).toBe(200);
    const { comment: c2 } = (await c2Post.json()) as { comment: SessionComment };
    expect(c2).toMatchObject({ seq: 2, revSeq: 2, body: "Second comment" });
    const addEv2 = await ownerWs.nextOf(FRAME.commentEvent);
    expect(addEv2.header).toMatchObject({ op: "add", seq: 2, revSeq: 2, id: c2.id });

    const c1Patch = await api("PATCH", `/chat2/${chatId}/comments/${c1.id}`, ownerTok, {
      body: "First comment (edited offline)"
    });
    expect(c1Patch.status).toBe(200);
    const { comment: c1Edited } = (await c1Patch.json()) as { comment: SessionComment };
    expect(c1Edited).toMatchObject({
      seq: 1,
      revSeq: 3,
      id: c1.id,
      body: "First comment (edited offline)"
    });
    const editEv = await ownerWs.nextOf(FRAME.commentEvent);
    expect(editEv.header).toMatchObject({ op: "edit", seq: 1, revSeq: 3, id: c1.id });
    expect(JSON.parse(dec.decode(editEv.payload))).toMatchObject({
      op: "edit",
      comment: { seq: 1, revSeq: 3, body: "First comment (edited offline)" }
    });

    const c2Del = await api("DELETE", `/chat2/${chatId}/comments/${c2.id}`, ownerTok);
    expect(c2Del.status).toBe(200);
    const { comment: c2Deleted } = (await c2Del.json()) as { comment: SessionComment };
    expect(c2Deleted.seq).toBe(2);
    expect(c2Deleted.revSeq).toBe(4);
    expect(c2Deleted.body).toBe("");
    expect(c2Deleted.deletedAt).not.toBeNull();
    const delEv = await ownerWs.nextOf(FRAME.commentEvent);
    expect(delEv.header).toMatchObject({ op: "delete", seq: 2, revSeq: 4, id: c2.id });

    // 3. Reconnecting peer sends commentsSync { afterSeq: 1 } and receives BOTH edited c1 and soft-deleted c2.
    const peerReconnect = await connectChatWs(chatId, peerTok, "dev-peer");
    peerReconnect.sendFrame(FRAME.commentsSync, { afterSeq: 1 });
    const syncFrame = await peerReconnect.nextOf(FRAME.commentsSync);
    expect(syncFrame.header).toEqual({ headSeq: 4, afterSeq: 1, count: 2 });
    const syncBody = JSON.parse(dec.decode(syncFrame.payload)) as {
      comments: SessionComment[];
      headSeq: number;
    };
    expect(syncBody.headSeq).toBe(4);
    expect(syncBody.comments.map((c) => ({ seq: c.seq, revSeq: c.revSeq, id: c.id }))).toEqual([
      { seq: 1, revSeq: 3, id: c1.id },
      { seq: 2, revSeq: 4, id: c2.id }
    ]);
    const peerConverged = applyCommentsDelta(peerLocal, syncBody.comments);

    // 4. Fresh client syncs from afterSeq=0 and must match 100%.
    const freshWs = await connectChatWs(chatId, ownerTok, "dev-fresh");
    freshWs.sendFrame(FRAME.commentsSync, { afterSeq: 0 });
    const freshSync = await freshWs.nextOf(FRAME.commentsSync);
    const freshBody = JSON.parse(dec.decode(freshSync.payload)) as {
      comments: SessionComment[];
      headSeq: number;
    };
    expect(freshBody.headSeq).toBe(4);
    expect(peerConverged).toEqual(freshBody.comments);

    // 5. Verify subsequent edit/delete convergence when both comments already existed at afterSeq=4.
    const c3Post = await api("POST", `/chat2/${chatId}/comments`, ownerTok, { body: "Third comment" });
    expect(c3Post.status).toBe(200);
    const { comment: c3 } = (await c3Post.json()) as { comment: SessionComment };
    expect(c3).toMatchObject({ seq: 3, revSeq: 5 });

    // Edit c1 (revSeq=6) and soft-delete c3 (revSeq=7), then check afterSeq=5 catches both.
    const c1Patch2 = await api("PATCH", `/chat2/${chatId}/comments/${c1.id}`, ownerTok, {
      body: "First comment v3"
    });
    expect(c1Patch2.status).toBe(200);
    const c3Del = await api("DELETE", `/chat2/${chatId}/comments/${c3.id}`, ownerTok);
    expect(c3Del.status).toBe(200);

    const deltaRes = await api("GET", `/chat2/${chatId}/comments?afterSeq=5`, peerTok);
    expect(deltaRes.status).toBe(200);
    const deltaBody = (await deltaRes.json()) as { comments: SessionComment[]; headSeq: number };
    expect(deltaBody.headSeq).toBe(7);
    expect(deltaBody.comments.map((c) => ({ seq: c.seq, revSeq: c.revSeq }))).toEqual([
      { seq: 1, revSeq: 6 },
      { seq: 3, revSeq: 7 }
    ]);

    // 6. Verify legacy rev_seq=0 rows fall back to seq and bump revSeq above maxSeq on edit.
    const legacyChatId = newId("cmt_legacy");
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${legacyChatId}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "host-legacy"
        })
      ).status
    ).toBe(200);
    const legacyRoom = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${legacyChatId}`));
    await runInDurableObject(legacyRoom, (_inst, state) => {
      const cols = [...state.storage.sql.exec("PRAGMA table_info(comments)")].map((c) => c.name);
      expect(cols).toContain("rev_seq");
      state.storage.sql.exec("DELETE FROM meta WHERE key = 'commentRevSeq'");
      state.storage.sql.exec(
        `INSERT INTO comments (seq, id, chat_id, author_user_id, body, reply_to_message_id, mentions_json, created_at, edited_at, deleted_at, rev_seq)
         VALUES (1, 'cmt_leg1', ?, ?, 'legacy-1', NULL, '[]', 1000, NULL, NULL, 0),
                (2, 'cmt_leg2', ?, ?, 'legacy-2', NULL, '[]', 2000, NULL, NULL, 0)`,
        legacyChatId,
        ownerId,
        legacyChatId,
        ownerId
      );
    });
    const legacyInit = (await (
      await api("GET", `/chat2/${legacyChatId}/comments?afterSeq=0`, ownerTok)
    ).json()) as { comments: SessionComment[]; headSeq: number };
    expect(legacyInit.headSeq).toBe(2);
    expect(legacyInit.comments.map((c) => ({ seq: c.seq, revSeq: c.revSeq }))).toEqual([
      { seq: 1, revSeq: 1 },
      { seq: 2, revSeq: 2 }
    ]);

    const legacyEdit = await api("PATCH", `/chat2/${legacyChatId}/comments/cmt_leg1`, ownerTok, {
      body: "legacy-1-edited"
    });
    expect(legacyEdit.status).toBe(200);
    expect(((await legacyEdit.json()) as { comment: SessionComment }).comment).toMatchObject({
      seq: 1,
      revSeq: 3,
      body: "legacy-1-edited"
    });
    const legacyAfter2 = (await (
      await api("GET", `/chat2/${legacyChatId}/comments?afterSeq=2`, ownerTok)
    ).json()) as { comments: SessionComment[]; headSeq: number };
    expect(legacyAfter2.headSeq).toBe(3);
    expect(legacyAfter2.comments.map((c) => c.id)).toEqual(["cmt_leg1"]);

    ownerWs.socket.close();
    peerReconnect.socket.close();
    freshWs.socket.close();
  });

  it("replays active peer presence on hello and preserves left broadcast across DO hibernation", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" },
      { userId: viewerId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);

    // Unshared room with no announced presence emits zero extra frames after FRAME.state.
    const quietChat = newId("pres_quiet");
    const quietA = await connectChatWs(quietChat, ownerTok, "dev-q1");
    const quietB = await connectChatWs(quietChat, ownerTok, "dev-q2");
    await new Promise((r) => setTimeout(r, 20));
    expect(quietA.frames).toEqual([]);
    expect(quietB.frames).toEqual([]);
    quietA.socket.close();
    quietB.socket.close();

    // Shared chat presence replay test.
    const chatId = newId("pres_harden");
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { members: [{ userId: driverId }] })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "host-pres",
          members: [
            { userId: driverId, role: "viewer" },
            { userId: viewerId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    const clientA = await connectChatWs(chatId, ownerTok, "dev-a");
    clientA.sendFrame(FRAME.presence, { state: "viewing" });

    // Wait until Client A's attachment has persisted presenceState & presenceAt.
    const chatRoomStub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    await expect
      .poll(() =>
        runInDurableObject(chatRoomStub, (_inst, state) => {
          const sock = state.getWebSockets()[0];
          const att = sock?.deserializeAttachment() as Record<string, unknown> | null;
          return att?.presenceState;
        })
      )
      .toBe("viewing");

    // Client B joins fresh -> receives Client A's active presence immediately after FRAME.state.
    const clientB = await connectChatWs(chatId, driverTok, "dev-b");
    const replayForB = await clientB.nextOf(FRAME.presence);
    expect(replayForB.header).toMatchObject({
      userId: ownerId,
      device: "dev-a",
      state: "viewing",
      role: "owner"
    });
    expect(typeof replayForB.header.at).toBe("number");

    // Client C connects, receives replay, closes, and reconnects -> receives Client A's active presence again.
    const clientC1 = await connectChatWs(chatId, viewerTok, "dev-c");
    const replayForC1 = await clientC1.nextOf(FRAME.presence);
    expect(replayForC1.header).toMatchObject({
      userId: ownerId,
      device: "dev-a",
      state: "viewing",
      role: "owner"
    });
    clientC1.socket.close();
    await expect
      .poll(() => runInDurableObject(chatRoomStub, (_inst, state) => state.getWebSockets().length))
      .toBe(2);

    const clientC2 = await connectChatWs(chatId, viewerTok, "dev-c");
    const replayForC2 = await clientC2.nextOf(FRAME.presence);
    expect(replayForC2.header).toMatchObject({
      userId: ownerId,
      device: "dev-a",
      state: "viewing",
      role: "owner"
    });

    // Simulate DO hibernation by wiping in-memory presence tracking while attachments remain intact.
    await runInDurableObject(chatRoomStub, (inst) => {
      const target = inst as unknown as {
        presence: Map<string, number>;
        presenceMembers: Map<string, unknown>;
        presenceAnnounced: Set<WebSocket>;
      };
      target.presence.clear();
      target.presenceMembers.clear();
      target.presenceAnnounced.clear();
    });

    // Client D joins after hibernation -> still receives Client A's presence rebuilt from attachments.
    const clientD = await connectChatWs(chatId, driverTok, "dev-d");
    const replayForD = await clientD.nextOf(FRAME.presence);
    expect(replayForD.header).toMatchObject({
      userId: ownerId,
      device: "dev-a",
      state: "viewing",
      role: "owner"
    });

    // Simulate another hibernation right before Client A closes so webSocketClose must use attachment fallback.
    await runInDurableObject(chatRoomStub, (inst) => {
      const target = inst as unknown as {
        presence: Map<string, number>;
        presenceMembers: Map<string, unknown>;
        presenceAnnounced: Set<WebSocket>;
      };
      target.presence.clear();
      target.presenceMembers.clear();
      target.presenceAnnounced.clear();
    });

    clientA.socket.close();

    const leftForB = await clientB.nextOf(FRAME.presence);
    const leftForD = await clientD.nextOf(FRAME.presence);
    for (const ev of [leftForB, leftForD]) {
      expect(ev.header).toMatchObject({
        userId: ownerId,
        device: "dev-a",
        state: "left",
        role: "owner"
      });
    }

    // Expired presence (> PRESENCE_TTL_MS) is NOT replayed to newly joining clients.
    clientB.sendFrame(FRAME.presence, { state: "typing" });
    await clientD.nextOf(FRAME.presence);
    await runInDurableObject(chatRoomStub, (inst, state) => {
      const target = inst as unknown as {
        presence: Map<string, number>;
        presenceMembers: Map<string, { updatedAt: number }>;
      };
      target.presence.clear();
      target.presenceMembers.clear();
      for (const sock of state.getWebSockets()) {
        const att = sock.deserializeAttachment() as Record<string, unknown> | null;
        if (att?.device === "dev-b") {
          att.presenceAt = Date.now() - 60_000;
          sock.serializeAttachment(att);
        }
      }
    });
    const clientE = await connectChatWs(chatId, viewerTok, "dev-e");
    await new Promise((r) => setTimeout(r, 20));
    expect(clientE.frames.filter((f) => f.type === FRAME.presence)).toEqual([]);

    clientB.socket.close();
    clientC2.socket.close();
    clientD.socket.close();
    clientE.socket.close();
  });

  it("delivers offline share_invited & mention notifications on OrgRoom hello (up to latest 50 unread ascending)", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const userB = newUserId("userb");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: userB, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const userBTok = bearerOf(userB, orgId);
    const chatId = newId("org_notif_chat");

    // 1. Offline share_invited created while userB is disconnected.
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { members: [{ userId: userB }] })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          title: "Catch-Up Session",
          hostKind: "local",
          hostDeviceId: "host-1",
          members: [{ userId: userB, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    // 2. Offline mention created while userB is disconnected.
    expect(
      (
        await api("POST", `/chat2/${chatId}/comments`, ownerTok, {
          body: "Hey @userB look at this",
          mentions: [userB]
        })
      ).status
    ).toBe(200);

    // 3. userB connects /org/:orgId/ws -> hello.unreadNotifications includes both in ascending order.
    const conn1 = await connectOrgWs(userBTok, orgId, "mac-b1");
    const hello1 = conn1.messages[0] as {
      type: string;
      unreadNotifications: OrgNotification[];
    };
    expect(hello1.type).toBe("hello");
    expect(hello1.unreadNotifications).toHaveLength(2);
    expect(hello1.unreadNotifications.map((n) => n.kind)).toEqual(["share_invited", "mention"]);
    expect(hello1.unreadNotifications[0]).toMatchObject({
      recipientUserId: userB,
      kind: "share_invited",
      chatId,
      actorUserId: ownerId,
      readAt: null
    });
    expect(hello1.unreadNotifications[1]).toMatchObject({
      recipientUserId: userB,
      kind: "mention",
      chatId,
      actorUserId: ownerId,
      readAt: null
    });
    expect(hello1.unreadNotifications[0]!.createdAt).toBeLessThanOrEqual(
      hello1.unreadNotifications[1]!.createdAt
    );
    conn1.ws.close();

    // 4. Mark share_invited as read -> reconnect hello only carries remaining unread mention.
    const readRes = await api(
      "POST",
      `/org/${orgId}/notifications/${hello1.unreadNotifications[0]!.id}/read`,
      userBTok,
      {}
    );
    expect(readRes.status).toBe(200);

    const conn2 = await connectOrgWs(userBTok, orgId, "mac-b2");
    const hello2 = conn2.messages[0] as {
      unreadNotifications: OrgNotification[];
    };
    expect(hello2.unreadNotifications).toHaveLength(1);
    expect(hello2.unreadNotifications[0]!.id).toBe(hello1.unreadNotifications[1]!.id);
    conn2.ws.close();

    // 5. Verify latest-50 cap ordered ascending when >50 unread rows exist.
    const orgRoomStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(`org1/${orgId}`));
    await runInDurableObject(orgRoomStub, (_inst, state) => {
      state.storage.sql.exec("DELETE FROM org_notifications WHERE recipient_user_id = ?", userB);
      for (let i = 1; i <= 55; i++) {
        state.storage.sql.exec(
          `INSERT INTO org_notifications (id, recipient_user_id, kind, chat_id, actor_user_id, payload_json, created_at, read_at)
           VALUES (?, ?, 'mention', ?, ?, ?, ?, NULL)`,
          `notif_bulk_${i}`,
          userB,
          chatId,
          ownerId,
          JSON.stringify({ idx: i }),
          10_000 + i
        );
      }
    });

    const conn3 = await connectOrgWs(userBTok, orgId, "mac-b3");
    const hello3 = conn3.messages[0] as {
      unreadNotifications: OrgNotification[];
    };
    expect(hello3.unreadNotifications).toHaveLength(50);
    expect(hello3.unreadNotifications[0]!.id).toBe("notif_bulk_6");
    expect(hello3.unreadNotifications[49]!.id).toBe("notif_bulk_55");
    for (let i = 1; i < hello3.unreadNotifications.length; i++) {
      expect(hello3.unreadNotifications[i - 1]!.createdAt).toBeLessThanOrEqual(
        hello3.unreadNotifications[i]!.createdAt
      );
    }
    conn3.ws.close();
  });

  it("strips PREVIEW_PUBLISHER_HEADER, PREVIEW_SIGN_IN_HEADER, and other internal headers in chatRoute", async () => {
    let capturedHeaders: Headers | undefined;
    const fakeStub = {
      fetch: async (req: Request) => {
        capturedHeaders = req.headers;
        return new Response(JSON.stringify({ ok: true }), { status: 200 });
      }
    } as unknown as DurableObjectStub;
    const fakeNs = {
      idFromName: (name: string) => name as unknown as DurableObjectId,
      get: () => fakeStub
    } as unknown as DurableObjectNamespace;

    const req = new Request("https://edge.test/chat2/chat_123/stats", {
      method: "GET",
      headers: {
        [PREVIEW_PUBLISHER_HEADER]: "1",
        [PREVIEW_SIGN_IN_HEADER]: "1",
        [CALLER_DEVICE_HEADER]: "spoof-dev",
        [PEER_GRANT_HEADER]: "{}",
        [PREVIEW_CHAT_ID_HEADER]: "other_chat",
        [ROOM_KIND_HEADER]: "workspace",
        [RUNNER_DEVICE_HEADER]: "spoof-runner",
        [RUNNER_ACCOUNT_HEADER]: "spoof-acc",
        [RUNNER_EPOCH_HEADER]: "999",
        [AUTH_ORG_ADMIN_HEADER]: "1",
        [USER_ID_HEADER]: "spoof-user",
        [AUTH_USER_HEADER]: "spoof-auth-user",
        [AUTH_ORG_HEADER]: "spoof-org",
        "x-zeron-auth-user": "legacy-spoof-auth-user",
        "x-zeron-user-id": "legacy-spoof-user",
        "x-zeron-auth-org": "legacy-spoof-org",
        "x-zeron-auth-org-admin": "1",
        "x-zeron-room-kind": "workspace",
        "x-zeron-runner-device": "legacy-runner",
        "x-zeron-runner-account": "legacy-acc",
        "x-zeron-runner-epoch": "999",
        "x-zeron-peer-grant": "{}",
        "x-zeron-preview-chat-id": "legacy-chat",
        "x-zeron-preview-publisher": "1",
        "x-zeron-preview-sign-in": "1",
        "x-zeron-org-features": "{}"
      }
    });

    const res = await chatRoute(req, { CHAT_ROOMS: fakeNs }, "verified_user", "verified_org");
    expect(res?.status).toBe(200);
    expect(capturedHeaders).toBeDefined();
    for (const h of [
      PREVIEW_PUBLISHER_HEADER,
      PREVIEW_SIGN_IN_HEADER,
      CALLER_DEVICE_HEADER,
      PEER_GRANT_HEADER,
      PREVIEW_CHAT_ID_HEADER,
      ROOM_KIND_HEADER,
      RUNNER_DEVICE_HEADER,
      RUNNER_ACCOUNT_HEADER,
      RUNNER_EPOCH_HEADER,
      AUTH_ORG_ADMIN_HEADER,
      USER_ID_HEADER,
      "x-zeron-auth-user",
      "x-zeron-user-id",
      "x-zeron-auth-org",
      "x-zeron-auth-org-admin",
      "x-zeron-room-kind",
      "x-zeron-runner-device",
      "x-zeron-runner-account",
      "x-zeron-runner-epoch",
      "x-zeron-peer-grant",
      "x-zeron-preview-chat-id",
      "x-zeron-preview-publisher",
      "x-zeron-preview-sign-in",
      "x-zeron-org-features"
    ]) {
      expect(capturedHeaders!.get(h), h).toBeNull();
    }
    expect(capturedHeaders!.get(AUTH_USER_HEADER)).toBe("verified_user");
    expect(capturedHeaders!.get(AUTH_ORG_HEADER)).toBe("verified_org");
  });
});
