import { SELF, env, runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import { getMeta, headSeq, setMeta } from "../../src/chat-log";
import { AUTH_ORG_HEADER, AUTH_USER_HEADER } from "../../src/env";
import { hasRelayQueue, queueLength } from "../../src/chat-relay";
import { pendingChatWake } from "../../src/chat-wakes";
import { seedDriverHost } from "./cloud-helpers";

const user = "regressions-owner";
const room = (name: string) => env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${name}`));
const bytes = (fill: number, len = 16) => new Uint8Array(len).fill(fill);

const withEnv = (name: string, vars: Record<string, string>) =>
  runInDurableObject(room(name), instance => {
    const target = instance as unknown as { env: Record<string, unknown> };
    target.env = { ...target.env, ...vars };
  });

const seedLegacyRoom = (name: string, rows: number) =>
  runInDurableObject(room(name), (_instance, state) => {
    const sql = state.storage.sql;
    sql.exec("DROP TABLE rows");
    sql.exec("CREATE TABLE rows (seq INTEGER PRIMARY KEY, device TEXT NOT NULL, batch_id TEXT NOT NULL UNIQUE, bytes BLOB NOT NULL, received_at INTEGER NOT NULL)");
    for (let seq = 1; seq <= rows; seq++) {
      sql.exec("INSERT INTO rows VALUES (?, 'viewer', ?, x'01', 0)", seq, `legacy-${seq}`);
    }
    setMeta(sql, "headSeq", String(rows));
  });

const connect = async (name: string, device: string, relay = false) => {
  const response = await room(name).fetch(`https://chat/ws?device=${device}&chatId=${name}`, {
    headers: { [AUTH_USER_HEADER]: user, upgrade: "websocket" }
  });
  const socket = response.webSocket!;
  socket.accept();
  socket.binaryType = "arraybuffer";
  const frames: Frame[] = [];
  const waiters: Array<() => void> = [];
  socket.addEventListener("message", event => {
    const frame = decodeFrame(new Uint8Array(event.data as ArrayBuffer));
    if (frame) frames.push(frame);
    waiters.splice(0).forEach(wake => wake());
  });
  const nextOf = async (type: Frame["type"], ms = 3000): Promise<Frame | "timeout"> => {
    const deadline = Date.now() + ms;
    for (;;) {
      const index = frames.findIndex(f => f.type === type);
      if (index >= 0) return frames.splice(index, 1)[0]!;
      const left = deadline - Date.now();
      if (left <= 0) return "timeout";
      await Promise.race([
        new Promise<void>(resolve => waiters.push(resolve)),
        new Promise<void>(resolve => setTimeout(resolve, left))
      ]);
    }
  };
  const sendFrame = (type: Frame["type"], header: Record<string, unknown>, payload?: Uint8Array) => {
    const frame = encodeFrame(type, header, payload);
    socket.send(frame.buffer.slice(frame.byteOffset, frame.byteOffset + frame.byteLength) as ArrayBuffer);
  };
  sendFrame(FRAME.hello, { cursor: 0, device, ...(relay ? { relay: 1 } : {}) });
  return { socket, frames, nextOf, sendFrame };
};

describe("relay layer regressions", () => {
  it("a pre-#1251 room still acks a replay older than the dedupe window (HTTP)", async () => {
    const name = crypto.randomUUID();
    await seedLegacyRoom(name, 4200);
    let status: number | string;
    try {
      const response = await room(name).fetch(
        `https://chat/rows?device=viewer&batchId=legacy-1&chatId=${name}`,
        { method: "POST", headers: { [AUTH_USER_HEADER]: user }, body: bytes(1) }
      );
      status = response.status;
      await response.arrayBuffer();
    } catch (error) {
      status = String(error);
    }
    expect(status).toBe(200);
  });

  it("a pre-#1251 room still acks a replay older than the dedupe window (socket)", async () => {
    const name = crypto.randomUUID();
    await seedLegacyRoom(name, 4200);
    const client = await connect(name, "viewer");
    await client.nextOf(FRAME.state);
    client.sendFrame(FRAME.push, { batchId: "legacy-1" }, bytes(1));
    const ack = await client.nextOf(FRAME.ack);
    expect(ack).not.toBe("timeout");
  });

  it("an old client's hello survives a queued batch already stored past the window", async () => {
    const name = crypto.randomUUID();
    await seedLegacyRoom(name, 4200);
    await withEnv(name, { CHAT_RELAY_LAYER: "1" });
    const viewer = await connect(name, "viewer", true);
    await viewer.nextOf(FRAME.state);
    viewer.sendFrame(FRAME.enqueue, { batchId: "legacy-1" }, bytes(2));
    expect(await viewer.nextOf(FRAME.queued)).not.toBe("timeout");
    const old = await connect(name, "old");
    expect(await old.nextOf(FRAME.state)).not.toBe("timeout");
  });

  it("with write-through on, a drained row keeps the stored head current", async () => {
    const name = crypto.randomUUID();
    await withEnv(name, { CHAT_RELAY_LAYER: "1", CHAT_ROOM_WRITE_THROUGH: "1" });
    const viewer = await connect(name, "viewer", true);
    await viewer.nextOf(FRAME.state);
    viewer.sendFrame(FRAME.enqueue, { batchId: "q1" }, bytes(2));
    await viewer.nextOf(FRAME.queued);
    const old = await connect(name, "old");
    await old.nextOf(FRAME.state);
    const heads = await runInDurableObject(room(name), (_instance, state) => ({
      derived: headSeq(state.storage.sql),
      stored: Number(getMeta(state.storage.sql, "headSeq") ?? "0")
    }));
    expect(heads.stored).toBe(heads.derived);
  });

  it("an at-floor checkpoint can't replace a newer one with an older or empty doc", async () => {
    const name = crypto.randomUUID();
    await withEnv(name, { CHAT_RELAY_LAYER: "1" });
    const writer = await connect(name, "other-device");
    await writer.nextOf(FRAME.state);
    for (const batch of ["a", "b"]) {
      writer.sendFrame(FRAME.push, { batchId: batch }, bytes(1));
      await writer.nextOf(FRAME.ack);
    }
    const full = await room(name).fetch("https://chat/checkpoint?seqCovered=2", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: user, "x-chat2-frontier": "AQ==" },
      body: bytes(7, 64)
    });
    await full.arrayBuffer();
    expect(full.status).toBe(200);
    const stale = await room(name).fetch("https://chat/checkpoint?seqCovered=0&atFloor=1", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: user, "x-chat2-frontier": "AA==" },
      body: bytes(0, 8)
    });
    await stale.arrayBuffer();
    const served = await room(name).fetch("https://chat/checkpoint", { headers: { [AUTH_USER_HEADER]: user } });
    const body = new Uint8Array(await served.arrayBuffer());
    expect(body.byteLength).toBe(64);
  });
  it("a connected old socket gets a message queued after it said hello", async () => {
    const name = crypto.randomUUID();
    await withEnv(name, { CHAT_RELAY_LAYER: "1" });
    const old = await connect(name, "old-build-host");
    await old.nextOf(FRAME.state);
    const viewer = await connect(name, "viewer", true);
    await viewer.nextOf(FRAME.state);
    viewer.sendFrame(FRAME.enqueue, { batchId: "m1" }, bytes(2));
    await viewer.nextOf(FRAME.queued);
    expect(await old.nextOf(FRAME.row, 1000)).not.toBe("timeout");
  });

  it("chatHost queries owner RegistryRoom and handleDelivered fails closed for non-owner guests", async () => {
    const name = crypto.randomUUID();
    const orgId = `org_${crypto.randomUUID().slice(0, 8)}`;
    const ownerId = `owner_${crypto.randomUUID().slice(0, 8)}`;
    const guestId = `guest_${crypto.randomUUID().slice(0, 8)}`;
    await withEnv(name, { CHAT_RELAY_LAYER: "1" });

    // Seed OrgRoom share so ownerId owns the chat and guestId is a driver.
    const hostDevice = "cloud-owner-host";
    const ownerTok = `${ownerId}@${orgId}`;
    await seedDriverHost(orgId, ownerId, name, hostDevice);
    const putViewer = await SELF.fetch(`https://edge.test/org/${orgId}/shares/${name}`, {
      method: "PUT",
      headers: { authorization: `Bearer ${ownerTok}`, "content-type": "application/json" },
      body: JSON.stringify({
        hostKind: "personal_cloud",
        hostDeviceId: hostDevice,
        members: [{ userId: guestId, role: "viewer" }]
      })
    });
    expect(putViewer.status).toBe(200);
    await putViewer.body?.cancel();
    const putDriver = await SELF.fetch(`https://edge.test/org/${orgId}/shares/${name}`, {
      method: "PUT",
      headers: { authorization: `Bearer ${ownerTok}`, "content-type": "application/json" },
      body: JSON.stringify({
        hostKind: "personal_cloud",
        hostDeviceId: hostDevice,
        members: [{ userId: guestId, role: "driver" }]
      })
    });
    expect(putDriver.status).toBe(200);
    await putDriver.body?.cancel();

    const connectAs = async (uid: string, device: string, relay = true, extraHello: Record<string, unknown> = {}) => {
      const response = await room(name).fetch(`https://chat/ws?device=${device}&chatId=${name}`, {
        headers: {
          [AUTH_USER_HEADER]: uid,
          [AUTH_ORG_HEADER]: orgId,
          upgrade: "websocket"
        }
      });
      expect(response.status).toBe(101);
      const socket = response.webSocket!;
      socket.accept();
      socket.binaryType = "arraybuffer";
      const frames: Frame[] = [];
      const waiters: Array<() => void> = [];
      socket.addEventListener("message", event => {
        const frame = decodeFrame(new Uint8Array(event.data as ArrayBuffer));
        if (frame) frames.push(frame);
        waiters.splice(0).forEach(wake => wake());
      });
      const nextOf = async (type: Frame["type"], ms = 3000): Promise<Frame | "timeout"> => {
        const deadline = Date.now() + ms;
        for (;;) {
          const index = frames.findIndex(f => f.type === type);
          if (index >= 0) return frames.splice(index, 1)[0]!;
          const left = deadline - Date.now();
          if (left <= 0) return "timeout";
          await Promise.race([
            new Promise<void>(resolve => waiters.push(resolve)),
            new Promise<void>(resolve => setTimeout(resolve, left))
          ]);
        }
      };
      const sendFrame = (type: Frame["type"], header: Record<string, unknown>, payload?: Uint8Array) => {
        const frame = encodeFrame(type, header, payload);
        socket.send(frame.buffer.slice(frame.byteOffset, frame.byteOffset + frame.byteLength) as ArrayBuffer);
      };
      sendFrame(FRAME.hello, { cursor: 0, device, ...(relay ? { relay: 1 } : {}), ...extraHello });
      expect(await nextOf(FRAME.state)).not.toBe("timeout");
      return { socket, sendFrame, nextOf };
    };

    const queueCount = () =>
      runInDurableObject(room(name), (_instance, state) =>
        hasRelayQueue(state.storage.sql) ? queueLength(state.storage.sql) : 0
      );

    // Owner enqueues batch "m1".
    const ownerSender = await connectAs(ownerId, "owner-phone", true);
    ownerSender.sendFrame(FRAME.enqueue, { batchId: "m1" }, bytes(5));
    expect(await ownerSender.nextOf(FRAME.queued)).not.toBe("timeout");
    expect(await queueCount()).toBe(1);

    // 1) Owner's registry has NO chat row (host === null): guest's delivered MUST fail closed (not delete m1!).
    const guest = await connectAs(guestId, "guest-dev", true);
    guest.sendFrame(FRAME.delivered, { batchIds: ["m1"] });
    guest.sendFrame(FRAME.probe, {});
    expect(await guest.nextOf(FRAME.probeOk)).not.toBe("timeout");
    await new Promise(resolve => setTimeout(resolve, 100));
    expect(await queueCount()).toBe(1);

    // 2) Guest poisons their OWN RegistryRoom claiming guest-dev hosts the chat: MUST STILL fail closed!
    const guestRegistry = env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${orgId}/${guestId}`));
    await runInDurableObject(guestRegistry, (_instance, state) => {
      state.storage.sql.exec(
        "INSERT INTO rows (kind, id, seq, deleted, del_hlc, fields, clocks) VALUES ('chats', ?, 1, 0, NULL, ?, '{}')",
        name,
        JSON.stringify({ deviceId: "guest-dev" })
      );
    });
    guest.sendFrame(FRAME.delivered, { batchIds: ["m1"] });
    guest.sendFrame(FRAME.probe, {});
    expect(await guest.nextOf(FRAME.probeOk)).not.toBe("timeout");
    await new Promise(resolve => setTimeout(resolve, 100));
    expect(await queueCount()).toBe(1);

    // 3) Owner's RegistryRoom records hostDevice; guest spoofing device=hostDevice is blocked at hello
    //    and STILL cannot retire m1!
    const ownerRegistry = env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${orgId}/${ownerId}`));
    await runInDurableObject(ownerRegistry, (_instance, state) => {
      state.storage.sql.exec(
        "INSERT INTO rows (kind, id, seq, deleted, del_hlc, fields, clocks) VALUES ('chats', ?, 1, 0, NULL, ?, '{}') ON CONFLICT(kind, id) DO UPDATE SET fields = excluded.fields",
        name,
        JSON.stringify({ deviceId: hostDevice })
      );
    });
    const spoofRes = await room(name).fetch(`https://chat/ws?device=${hostDevice}&chatId=${name}`, {
      headers: { [AUTH_USER_HEADER]: guestId, [AUTH_ORG_HEADER]: orgId, upgrade: "websocket" }
    });
    expect(spoofRes.status).toBe(101);
    const spoofSocket = spoofRes.webSocket!;
    spoofSocket.accept();
    spoofSocket.binaryType = "arraybuffer";
    const spoofFrames: Frame[] = [];
    spoofSocket.addEventListener("message", event => {
      const frame = decodeFrame(new Uint8Array(event.data as ArrayBuffer));
      if (frame) spoofFrames.push(frame);
    });
    const sendSpoof = (type: Frame["type"], header: Record<string, unknown>) => {
      const frame = encodeFrame(type, header);
      spoofSocket.send(frame.buffer.slice(frame.byteOffset, frame.byteOffset + frame.byteLength) as ArrayBuffer);
    };
    sendSpoof(FRAME.hello, { cursor: 0, device: hostDevice, relay: 1 });
    await expect.poll(() => spoofFrames.find(f => f.type === FRAME.error)?.header.code).toBe("forbidden");
    sendSpoof(FRAME.delivered, { batchIds: ["m1"] });
    sendSpoof(FRAME.probe, {});
    await expect.poll(() => spoofFrames.some(f => f.type === FRAME.probeOk)).toBe(true);
    await new Promise(resolve => setTimeout(resolve, 100));
    expect(await queueCount()).toBe(1);

    // 4) Genuine owner on hostDevice retires m1 cleanly.
    const ownerHost = await connectAs(ownerId, hostDevice, true);
    ownerHost.sendFrame(FRAME.delivered, { batchIds: ["m1"] });
    await expect.poll(() => queueCount()).toBe(0);
    ownerHost.socket.close();
    await expect
      .poll(() =>
        runInDurableObject(room(name), (_instance, state) =>
          state.getWebSockets().filter(ws => {
            const s = ws.deserializeAttachment() as { userId?: string; device?: string } | null;
            return s?.userId === ownerId && s?.device === hostDevice;
          }).length
        )
      )
      .toBe(0);

    // 5) Non-relay guest connecting with gen: 3 (no hostDevice hint) wakes OWNER's host from OWNER's registry,
    // even though guest's own registry still points to "guest-dev" and spoofSocket tried to spoof hostDevice!
    const guestLegacy = await connectAs(guestId, "guest-legacy", false, { gen: 3 });
    await expect
      .poll(() =>
        runInDurableObject(room(name), (_instance, state) => pendingChatWake(state.storage.sql))
      )
      .toMatchObject({ host_device: hostDevice, user_id: ownerId });

    for (const c of [ownerSender, guest, guestLegacy]) c.socket.close();
    spoofSocket.close();
  });
});

