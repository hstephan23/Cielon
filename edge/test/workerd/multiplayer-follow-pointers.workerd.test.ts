import { SELF, env, runInDurableObject } from "cloudflare:test";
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
  const waitForClosed = async () => {
    await expect.poll(() => closed).toBeDefined();
    return closed!;
  };
  sendFrame(FRAME.hello, { cursor: 0, device });
  const state = await nextOf(FRAME.state);
  return { socket, state, frames, sendFrame, nextOf, waitForClosed };
};

const parsePresencePayload = (frame: Frame): Record<string, unknown> => {
  if (frame.payload.byteLength === 0) return {};
  return JSON.parse(dec.decode(frame.payload)) as Record<string, unknown>;
};

describe("Multiplayer Follow & Ephemeral Live Pointers (Milestone 4)", () => {
  it("propagates sanitized viewport and short-lived normalized pointers between participants with zero echo and drops stale seq frames", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const chatId = newId("chat_m4");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "org_cloud",
          title: "Follow & Point test",
          orgRole: "none",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const ownerWs = await connectChatWs(chatId, ownerTok, "dev-owner");
    const viewerWs = await connectChatWs(chatId, viewerTok, "dev-viewer");

    // Owner publishes a message viewport + preview pointer, attempting to smuggle private fields & excessive TTL.
    const now = Date.now();
    ownerWs.sendFrame(
      FRAME.presence,
      { userId: "spoof", device: "spoof-dev", role: "viewer", state: "viewing", at: now },
      enc.encode(
        JSON.stringify({
          viewport: {
            kind: "preview",
            previewId: "svc_web",
            previewPath: "/settings",
            revision: "started:1760000100",
            seq: 5,
            url: "http://localhost:3000/settings?token=secret",
            scrollY: 999
          },
          pointer: {
            kind: "preview",
            targetId: "svc_web",
            subtarget: "/settings",
            revision: "started:1760000100",
            x: 0.42,
            y: 0.65,
            rect: { x: 0.4, y: 0.6, w: 0.25, h: 0.1 },
            label: "Save button",
            seq: 10,
            ttlMs: 999_999
          },
          draft: "my private unsent draft",
          fileContents: "SECRET_KEY=123"
        })
      )
    );

    const rx = await viewerWs.nextOf(FRAME.presence);
    expect(rx.header).toMatchObject({
      userId: ownerId,
      device: "dev-owner",
      role: "owner",
      state: "viewing"
    });
    const body = parsePresencePayload(rx);
    expect(body.draft).toBeUndefined();
    expect(body.fileContents).toBeUndefined();
    expect(body.viewport).toMatchObject({
      kind: "preview",
      previewId: "svc_web",
      previewPath: "/settings",
      revision: "started:1760000100",
      seq: 5
    });
    expect((body.viewport as Record<string, unknown>).url).toBeUndefined();
    expect((body.viewport as Record<string, unknown>).scrollY).toBeUndefined();
    expect(body.pointer).toMatchObject({
      kind: "preview",
      targetId: "svc_web",
      subtarget: "/settings",
      revision: "started:1760000100",
      x: 0.42,
      y: 0.65,
      rect: { x: 0.4, y: 0.6, w: 0.25, h: 0.1 },
      label: "Save button",
      seq: 10
    });
    // Pointer TTL is strictly clamped to <= 6000ms.
    const exp = (body.pointer as { expiresAt: number }).expiresAt;
    expect(exp - now).toBeGreaterThanOrEqual(400);
    expect(exp - now).toBeLessThanOrEqual(6_500);

    // Zero echo back to ownerWs!
    expect(ownerWs.frames.filter((f) => f.type === FRAME.presence)).toEqual([]);

    // Delayed stale viewport (seq 3 < 5) and stale pointer (seq 7 < 10) are dropped and never regress viewer!
    ownerWs.sendFrame(
      FRAME.presence,
      { state: "viewing", at: Date.now() },
      enc.encode(
        JSON.stringify({
          viewport: { kind: "message", messageId: "m_stale", seq: 3 },
          pointer: { kind: "preview", targetId: "svc_web", x: 0.1, y: 0.1, seq: 7 }
        })
      )
    );
    // Unsafe private path & URL payloads are rejected without leaking!
    ownerWs.sendFrame(
      FRAME.presence,
      { state: "viewing", at: Date.now() },
      enc.encode(
        JSON.stringify({
          viewport: { kind: "code", filePath: "/Users/owner/.ssh/id_rsa", seq: 6 },
          pointer: {
            kind: "diff",
            targetId: "tool_1",
            subtarget: "../../etc/passwd",
            x: 0.5,
            y: 0.5,
            seq: 11
          }
        })
      )
    );
    // Follow up with a valid newer update (seq 7 / 12) so we can assert no stale or unsafe frames preceded it.
    ownerWs.sendFrame(
      FRAME.presence,
      { state: "viewing", at: Date.now() },
      enc.encode(
        JSON.stringify({
          viewport: { kind: "diff", messageId: "m_42", artifactId: "tool_1", filePath: "src/auth.rs", hunkHeader: "@@ -10,4 +10,6 @@", line: 12, revision: "rev_a", seq: 7 },
          pointer: null
        })
      )
    );
    const rx2 = await viewerWs.nextOf(FRAME.presence);
    const body2 = parsePresencePayload(rx2);
    expect(body2.viewport).toMatchObject({
      kind: "diff",
      messageId: "m_42",
      artifactId: "tool_1",
      filePath: "src/auth.rs",
      hunkHeader: "@@ -10,4 +10,6 @@",
      line: 12,
      revision: "rev_a",
      seq: 7
    });
    expect(body2.pointer).toBeNull();

    // Durable chat rows are unaffected (zero rows written by ephemeral presence).
    const statsRes = await api("GET", `/chat2/${chatId}/stats`, ownerTok);
    const stats = (await statsRes.json()) as { rowCount: number; presenceMembers?: Array<Record<string, unknown>> };
    expect(stats.rowCount).toBe(0);
    expect(stats.presenceMembers?.length).toBe(1);
    expect((stats.presenceMembers?.[0]?.viewport as Record<string, unknown>)?.filePath).toBe("src/auth.rs");
    expect(stats.presenceMembers?.[0]?.pointer).toBeUndefined();

    ownerWs.socket.close();
    viewerWs.socket.close();
  });

  it("isolates multiple devices per participant, preserves older client compatibility, and purges presence immediately on revocation or demotion", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);
    const chatId = newId("chat_m4_multi");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          title: "Multi-device & ACL test",
          orgRole: "none",
          members: [{ userId: driverId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          confirmLocalDriver: true,
          title: "Multi-device & ACL test",
          orgRole: "none",
          members: [{ userId: driverId, role: "driver" }]
        })
      ).status
    ).toBe(200);

    const ownerWs = await connectChatWs(chatId, ownerTok, "dev-owner");
    const driverLaptop = await connectChatWs(chatId, driverTok, "dev-laptop");
    const driverTablet = await connectChatWs(chatId, driverTok, "dev-tablet");

    // Driver announces two distinct devices: laptop on m_1, tablet as an older client (bare state, no payload).
    driverLaptop.sendFrame(
      FRAME.presence,
      { state: "viewing", at: Date.now() },
      enc.encode(
        JSON.stringify({
          viewport: { kind: "message", messageId: "m_1", seq: 1 },
          pointer: { kind: "diff", targetId: "tool_diff_1", x: 0.25, y: 0.75, seq: 1, ttlMs: 500 }
        })
      )
    );
    const pLaptop = await ownerWs.nextOf(FRAME.presence);
    expect(pLaptop.header).toMatchObject({ userId: driverId, device: "dev-laptop", role: "driver" });
    expect(parsePresencePayload(pLaptop).viewport).toMatchObject({ kind: "message", messageId: "m_1" });

    // Older client tablet sends bare state without viewport/pointer.
    driverTablet.sendFrame(FRAME.presence, { state: "commenting", at: Date.now() });
    const pTablet = await ownerWs.nextOf(FRAME.presence);
    expect(pTablet.header).toMatchObject({ userId: driverId, device: "dev-tablet", role: "driver", state: "commenting" });
    expect(pTablet.payload.byteLength).toBe(0);

    // Wait for short-lived 500ms pointer to expire -> a newly joining client receives laptop's viewport WITHOUT the expired pointer!
    await new Promise((r) => setTimeout(r, 600));
    const ownerWs2 = await connectChatWs(chatId, ownerTok, "dev-owner-2");
    const replay1 = await ownerWs2.nextOf(FRAME.presence);
    const replay2 = await ownerWs2.nextOf(FRAME.presence);
    const replays = [replay1, replay2];
    const laptopReplay = replays.find((f) => f.header.device === "dev-laptop");
    const tabletReplay = replays.find((f) => f.header.device === "dev-tablet");
    expect(laptopReplay).toBeDefined();
    expect(tabletReplay).toBeDefined();
    const laptopBody = parsePresencePayload(laptopReplay!);
    expect(laptopBody.viewport).toMatchObject({ kind: "message", messageId: "m_1" });
    expect(laptopBody.pointer).toBeUndefined();

    // Closing driverLaptop sends "left" ONLY for dev-laptop; dev-tablet remains active!
    driverLaptop.socket.close();
    const leftLaptop = await ownerWs.nextOf(FRAME.presence);
    expect(leftLaptop.header).toMatchObject({ userId: driverId, device: "dev-laptop", state: "left" });
    expect(leftLaptop.payload.byteLength).toBe(0);

    // Demoting driverId to viewer broadcasts updated role for dev-tablet.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          title: "Multi-device & ACL test",
          orgRole: "none",
          members: [{ userId: driverId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    const demotedPresence = await ownerWs.nextOf(FRAME.presence);
    expect(demotedPresence.header).toMatchObject({
      userId: driverId,
      device: "dev-tablet",
      role: "viewer",
      state: "commenting"
    });

    // Revoking driverId immediately closes dev-tablet AND broadcasts state="left" to ownerWs!
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "local",
          title: "Multi-device & ACL test",
          orgRole: "none",
          members: []
        })
      ).status
    ).toBe(200);
    const revokedClose = await driverTablet.waitForClosed();
    expect(revokedClose.code).toBe(4403);
    const revokedLeft = await ownerWs.nextOf(FRAME.presence);
    expect(revokedLeft.header).toMatchObject({
      userId: driverId,
      device: "dev-tablet",
      state: "left"
    });

    ownerWs.socket.close();
    ownerWs2.socket.close();
  });

  it("preserves per-device high-water marks across clear/expiry, blocks duplicate lifetime renewal, and rejects traversal preview paths", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const chatId = newId("chat_hw");
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "owner-dev",
          hostKind: "org_cloud",
          title: "Pointer HWM test",
          orgRole: "none",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const sender = await connectChatWs(chatId, ownerTok, "owner-dev");
    const receiver = await connectChatWs(chatId, viewerTok, "reader-dev");
    const send = (data: Record<string, unknown>) =>
      sender.sendFrame(FRAME.presence, { state: "viewing", at: Date.now() }, enc.encode(JSON.stringify(data)));
    const next = async () => parsePresencePayload(await receiver.nextOf(FRAME.presence));
    const point = (seq: number, subtarget = "/board/") => ({
      kind: "preview",
      targetId: "web",
      subtarget,
      revision: "rev_42",
      x: 0.35,
      y: 0.66,
      seq,
      ttlMs: 500
    });
    const view = (seq: number) => ({ kind: "message", messageId: `m_${seq}`, seq });

    try {
      // 1. Trailing slash normalizes to /board; duplicate seq=9 with newer viewport cannot renew expiresAt.
      send({ pointer: point(9), viewport: view(1) });
      const first = await next();
      expect(first.pointer).toMatchObject({ seq: 9, subtarget: "/board" });
      await new Promise((r) => setTimeout(r, 120));
      send({ pointer: point(9), viewport: view(2) });
      const dupMixed = await next();
      expect(dupMixed.viewport).toMatchObject({ seq: 2 });
      expect(dupMixed.pointer).toEqual(first.pointer);

      // 2. Explicit clear preserves high-water mark so delayed seq=7 cannot resurrect while viewport seq=3 flows.
      send({ pointer: null });
      expect((await next()).pointer).toBeNull();
      send({ pointer: point(7), viewport: view(3) });
      const afterClear = await next();
      expect(afterClear.viewport).toMatchObject({ seq: 3 });
      expect(afterClear.pointer ?? null).toBeNull();

      // 3. After expiry of seq=10, delayed seq=8 cannot resurrect while viewport seq=4 flows.
      send({ pointer: point(10), viewport: view(4) });
      expect((await next()).pointer).toMatchObject({ seq: 10 });
      await new Promise((r) => setTimeout(r, 600));
      send({ pointer: point(8), viewport: view(5) });
      const afterExpiry = await next();
      expect(afterExpiry.viewport).toMatchObject({ seq: 5 });
      expect(afterExpiry.pointer ?? null).toBeNull();

      // 4. Encoded/dot-segment traversal preview paths are rejected while valid viewport flows.
      send({ pointer: point(11, "/checkout/%2e%2e/admin"), viewport: view(6) });
      const traversal = await next();
      expect(traversal.viewport).toMatchObject({ seq: 6 });
      expect(traversal.pointer ?? null).toBeNull();
    } finally {
      sender.socket.close();
      receiver.socket.close();
    }
  });

  it("preserves openDoor and typingDraft across hello backfill, pointer sweep, DO hibernation, and refresh heartbeats", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const chatId = newId("chat_opendoor");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "org_cloud",
          title: "Open door & typingDraft regression",
          orgRole: "none",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const ownerWs = await connectChatWs(chatId, ownerTok, "dev-owner");
    // Owner sets openDoor: true, typingDraft, and a short-lived 500ms pointer.
    ownerWs.sendFrame(
      FRAME.presence,
      { state: "typing", at: Date.now() },
      enc.encode(
        JSON.stringify({
          openDoor: true,
          typingDraft: "checking edge presence fix",
          pointer: {
            kind: "preview",
            targetId: "svc_web",
            x: 0.5,
            y: 0.5,
            seq: 1,
            ttlMs: 500
          }
        })
      )
    );

    // (a) Joining peer receives existing peer's openDoor and typingDraft in hello backfill!
    const joiner1 = await connectChatWs(chatId, viewerTok, "dev-join-1");
    const helloPresence1 = await joiner1.nextOf(FRAME.presence);
    expect(helloPresence1.header).toMatchObject({
      userId: ownerId,
      device: "dev-owner",
      state: "typing"
    });
    expect(parsePresencePayload(helloPresence1)).toMatchObject({
      openDoor: true,
      typingDraft: "checking edge presence fix"
    });

    // (b) Wait for short-lived pointer to expire so sweepPresence runs -> openDoor and typingDraft survive!
    await new Promise((r) => setTimeout(r, 600));
    const joiner2 = await connectChatWs(chatId, viewerTok, "dev-join-2");
    const helloPresence2 = await joiner2.nextOf(FRAME.presence);
    expect(helloPresence2.header).toMatchObject({
      userId: ownerId,
      device: "dev-owner",
      state: "typing"
    });
    const body2 = parsePresencePayload(helloPresence2);
    expect(body2.openDoor).toBe(true);
    expect(body2.typingDraft).toBe("checking edge presence fix");
    expect(body2.pointer).toBeUndefined();

    // GET /stats also reports openDoor and typingDraft accurately.
    const statsRes = await api("GET", `/chat2/${chatId}/stats`, ownerTok);
    expect(statsRes.status).toBe(200);
    const stats = (await statsRes.json()) as { presenceMembers?: Array<Record<string, unknown>> };
    expect(stats.presenceMembers).toEqual([
      expect.objectContaining({
        userId: ownerId,
        deviceId: "dev-owner",
        openDoor: true,
        typingDraft: "checking edge presence fix"
      })
    ]);

    // (c) Simulate DO hibernation (clear in-memory presence maps, preserving only serialized WS attachments).
    const chatRoom = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    await runInDurableObject(chatRoom, (instance) => {
      const target = instance as unknown as {
        presence: Map<string, number>;
        presenceMembers: Map<string, unknown>;
        presenceHighWater: Map<string, unknown>;
        presenceAnnounced: Set<WebSocket>;
      };
      target.presence.clear();
      target.presenceMembers.clear();
      target.presenceHighWater.clear();
      target.presenceAnnounced.clear();
    });

    const joinerAfterHibernate = await connectChatWs(chatId, viewerTok, "dev-join-3");
    const helloAfterHibernate = await joinerAfterHibernate.nextOf(FRAME.presence);
    expect(helloAfterHibernate.header).toMatchObject({
      userId: ownerId,
      device: "dev-owner",
      state: "typing"
    });
    expect(parsePresencePayload(helloAfterHibernate)).toMatchObject({
      openDoor: true
    });

    // (d) 15s openDoor refresh heartbeat (state unchanged, openDoor still true) is NOT silently dropped!
    ownerWs.sendFrame(
      FRAME.presence,
      { state: "viewing", at: Date.now() },
      enc.encode(JSON.stringify({ openDoor: true }))
    );
    const switchToViewing = await joinerAfterHibernate.nextOf(FRAME.presence);
    expect(switchToViewing.header.state).toBe("viewing");
    expect(parsePresencePayload(switchToViewing).openDoor).toBe(true);

    // Send a second identical refresh heartbeat while already viewing + openDoor: true.
    const refreshAt = Date.now() + 15_000;
    ownerWs.sendFrame(
      FRAME.presence,
      { state: "viewing", at: refreshAt },
      enc.encode(JSON.stringify({ openDoor: true }))
    );
    const heartbeatRx = await joinerAfterHibernate.nextOf(FRAME.presence);
    expect(heartbeatRx.header).toMatchObject({
      userId: ownerId,
      device: "dev-owner",
      state: "viewing",
      at: refreshAt
    });
    expect(parsePresencePayload(heartbeatRx)).toMatchObject({ openDoor: true });

    ownerWs.socket.close();
    joiner1.socket.close();
    joiner2.socket.close();
    joinerAfterHibernate.socket.close();
  });
});
