import { seedDriverHost } from "./cloud-helpers";
import { SELF, env, runInDurableObject } from "cloudflare:test";
import { exportPKCS8, generateKeyPair } from "jose";
import { describe, expect, it } from "vitest";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import { decodeDeviceFrame, encodeDeviceFrame, type DeviceFrameHeader } from "../../src/device-room";
import {
  AUTH_USER_HEADER,
  PEER_GRANT_HEADER,
  PREVIEW_CHAT_ID_HEADER,
  USER_ID_HEADER,
  type Env
} from "../../src/env";
import { PREVIEW_PUBLISHER_HEADER } from "../../src/preview-room";
import { apnsSharePayload } from "../../src/push-notify";
import type { CommandAuthorRecord, SharedPeerGrant } from "../../src/share-types";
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
  const ws = res.webSocket!;
  ws.accept();
  ws.binaryType = "arraybuffer";
  const frames: Frame[] = [];
  const waiters: Array<() => void> = [];
  let closed: { code: number; reason: string } | undefined;
  ws.addEventListener("message", (event) => {
    if (!(event.data instanceof ArrayBuffer)) return;
    const frame = decodeFrame(new Uint8Array(event.data));
    if (frame) frames.push(frame);
    waiters.splice(0).forEach((wake) => wake());
  });
  ws.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
    waiters.splice(0).forEach((wake) => wake());
  });
  const sendFrame = (type: Frame["type"], header: Record<string, unknown>, payload?: Uint8Array) => {
    const encoded = encodeFrame(type, header, payload);
    ws.send(encoded.buffer.slice(encoded.byteOffset, encoded.byteOffset + encoded.byteLength) as ArrayBuffer);
  };
  const nextOf = async (type: Frame["type"]): Promise<Frame> => {
    for (;;) {
      const idx = frames.findIndex((f) => f.type === type);
      if (idx >= 0) return frames.splice(idx, 1)[0]!;
      if (closed) throw new Error(`socket closed (${closed.code}: ${closed.reason})`);
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
  };
  const waitForClosed = async () => {
    await expect.poll(() => closed).toBeDefined();
    return closed!;
  };
  sendFrame(FRAME.hello, { cursor: 0, device });
  const state = await nextOf(FRAME.state);
  return { ws, state, frames, sendFrame, nextOf, getClosed: () => closed, waitForClosed };
};

interface DeviceSocket {
  status: number;
  ws?: WebSocket;
  frames: Array<{ header: DeviceFrameHeader; payload: Uint8Array }>;
  getClosed: () => { code: number; reason: string } | undefined;
  waitForClosed: () => Promise<{ code: number; reason: string }>;
  nextHeader: (pred: (h: DeviceFrameHeader, payload: Uint8Array) => boolean) => Promise<{ header: DeviceFrameHeader; payload: Uint8Array }>;
}

const dialDevice = async (
  path: string,
  token: string,
  extraHeaders: Record<string, string> = {}
): Promise<DeviceSocket> => {
  const res = await SELF.fetch(`https://edge.test${path}`, {
    headers: {
      authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
      upgrade: "websocket",
      ...extraHeaders
    }
  });
  if (res.status !== 101) {
    await res.body?.cancel();
    return {
      status: res.status,
      frames: [],
      getClosed: () => undefined,
      waitForClosed: async () => { throw new Error("not connected"); },
      nextHeader: async () => { throw new Error("not connected"); }
    };
  }
  const ws = res.webSocket!;
  ws.accept();
  ws.binaryType = "arraybuffer";
  const frames: Array<{ header: DeviceFrameHeader; payload: Uint8Array }> = [];
  const waiters: Array<() => void> = [];
  let closed: { code: number; reason: string } | undefined;
  ws.addEventListener("message", (event) => {
    if (event.data instanceof ArrayBuffer) {
      frames.push(decodeDeviceFrame(new Uint8Array(event.data)));
      waiters.splice(0).forEach((wake) => wake());
    }
  });
  ws.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
    waiters.splice(0).forEach((wake) => wake());
  });
  const nextHeader = async (pred: (h: DeviceFrameHeader, payload: Uint8Array) => boolean) => {
    for (;;) {
      const idx = frames.findIndex((f) => pred(f.header, f.payload));
      if (idx >= 0) return frames.splice(idx, 1)[0]!;
      if (closed) throw new Error(`device socket closed (${closed.code}: ${closed.reason})`);
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
  };
  const waitForClosed = async () => {
    await expect.poll(() => closed).toBeDefined();
    return closed!;
  };
  return { status: 101, ws, frames, getClosed: () => closed, waitForClosed, nextHeader };
};

interface PreviewSocket {
  status: number;
  ws?: WebSocket;
  messages: Record<string, unknown>[];
  getClosed: () => { code: number; reason: string } | undefined;
  waitForClosed: () => Promise<{ code: number; reason: string }>;
  nextMessage: (pred: (m: Record<string, unknown>) => boolean) => Promise<Record<string, unknown>>;
}

const dialPreview = async (
  path: string,
  token?: string,
  extraHeaders: Record<string, string> = {}
): Promise<PreviewSocket> => {
  const res = await SELF.fetch(`https://edge.test${path}`, {
    headers: {
      ...(token ? { authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}` } : {}),
      upgrade: "websocket",
      ...extraHeaders
    }
  });
  if (res.status !== 101) {
    await res.body?.cancel();
    return {
      status: res.status,
      messages: [],
      getClosed: () => undefined,
      waitForClosed: async () => { throw new Error("not connected"); },
      nextMessage: async () => { throw new Error("not connected"); }
    };
  }
  const ws = res.webSocket!;
  ws.accept();
  const messages: Record<string, unknown>[] = [];
  const waiters: Array<() => void> = [];
  let closed: { code: number; reason: string } | undefined;
  ws.addEventListener("message", (event) => {
    if (typeof event.data === "string") {
      try {
        messages.push(JSON.parse(event.data) as Record<string, unknown>);
      } catch {
      }
      waiters.splice(0).forEach((wake) => wake());
    }
  });
  ws.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
    waiters.splice(0).forEach((wake) => wake());
  });
  const nextMessage = async (pred: (m: Record<string, unknown>) => boolean) => {
    for (;;) {
      const idx = messages.findIndex(pred);
      if (idx >= 0) return messages.splice(idx, 1)[0]!;
      if (closed) throw new Error(`preview socket closed (${closed.code}: ${closed.reason})`);
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
  };
  const waitForClosed = async () => {
    await expect.poll(() => closed).toBeDefined();
    return closed!;
  };
  return { status: 101, ws, messages, getClosed: () => closed, waitForClosed, nextMessage };
};

const sampleService = (deviceId: string, id: string, chatId?: string, port = 3000) => ({
  id,
  projectId: "proj-1",
  projectName: "Repo",
  projectCwd: "/workspace/repo",
  deviceId,
  deviceName: "Host Mac",
  hostname: `${id}.app.localhost`,
  name: `svc-${id}`,
  cwd: "/workspace/repo",
  port,
  pid: 1234,
  startedAt: 1700000000000,
  zeronOwned: true,
  ...(chatId !== undefined ? { chatId } : {})
});

describe("Milestone 3 — Live Co-Driving, Tiered Host Boundaries & Session Previews", () => {
  it("records and verifies ChatRoom command authors via 0x19/0x1a and HTTP, blocking viewers, frozen sessions, and hijacks", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    const viewerId = newUserId("viewer");
    const outsiderId = newUserId("outsider");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" },
      { userId: viewerId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const outsiderTok = bearerOf(outsiderId, orgId);

    // Unshared chat preserves owner command-author record & query.
    const unsharedChatId = newId("unsharedcmd");
    const unsharedPost = await api("POST", `/chat2/${unsharedChatId}/command-authors`, ownerTok, {
      commandId: "cmd-unshared-1",
      authorUserId: "spoofed-user",
      role: "driver"
    });
    expect(unsharedPost.status).toBe(200);
    const unsharedRecord = (await unsharedPost.json()) as CommandAuthorRecord;
    expect(unsharedRecord).toMatchObject({
      commandId: "cmd-unshared-1",
      authorUserId: ownerId,
      role: "owner"
    });
    expect(typeof unsharedRecord.createdAt).toBe("number");
    expect((await api("GET", `/chat2/${unsharedChatId}/command-authors/cmd-unshared-1`, ownerTok)).status).toBe(200);
    expect((await api("GET", `/chat2/${unsharedChatId}/command-authors/missing`, ownerTok)).status).toBe(404);

    // Shared chat setup.
    const chatId = newId("cmdchat");
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { members: [{ userId: driverId }] })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "local", confirmLocalDriver: true,
          hostDeviceId: "host-mac-1",
          members: [
            { userId: driverId, role: "driver" },
            { userId: viewerId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    const ownerWs = await connectChatWs(chatId, ownerTok, "dev-owner");
    const driverWs = await connectChatWs(chatId, driverTok, "dev-driver");
    const viewerWs = await connectChatWs(chatId, viewerTok, "dev-viewer");

    // Driver sends FRAME.driverCmd (0x19) with spoofed author fields -> room stamps real authorUserId & role.
    driverWs.sendFrame(
      FRAME.driverCmd,
      { commandId: "cmd-drv-1", authorUserId: ownerId, role: "owner" },
      enc.encode(JSON.stringify({ commandId: "cmd-drv-1", authorUserId: ownerId, role: "owner" }))
    );

    const ownerSeen = await ownerWs.nextOf(FRAME.driverCmdBroadcast);
    const driverSeen = await driverWs.nextOf(FRAME.driverCmdBroadcast);
    const viewerSeen = await viewerWs.nextOf(FRAME.driverCmdBroadcast);
    for (const frame of [ownerSeen, driverSeen, viewerSeen]) {
      expect(frame.header).toMatchObject({
        commandId: "cmd-drv-1",
        authorUserId: driverId,
        role: "driver"
      });
      expect(typeof frame.header.createdAt).toBe("number");
      expect(JSON.parse(dec.decode(frame.payload))).toEqual(frame.header);
    }

    // Owner tries to hijack cmd-drv-1 via WS 0x19 -> rejected with FRAME.error.
    ownerWs.sendFrame(FRAME.driverCmd, {}, enc.encode(JSON.stringify({ commandId: "cmd-drv-1" })));
    const hijackErr = await ownerWs.nextOf(FRAME.error);
    expect(hijackErr.header.code).toBe("forbidden");

    // Owner tries to hijack cmd-drv-1 via HTTP POST -> 409 conflict.
    const httpHijack = await api("POST", `/chat2/${chatId}/command-authors`, ownerTok, {
      commandId: "cmd-drv-1"
    });
    expect(httpHijack.status).toBe(409);
    await httpHijack.body?.cancel();

    // Same user re-submitting same commandId is idempotent.
    const sameRetry = await api("POST", `/chat2/${chatId}/command-authors`, driverTok, {
      commandId: "cmd-drv-1"
    });
    expect(sameRetry.status).toBe(200);
    expect((await sameRetry.json()) as CommandAuthorRecord).toMatchObject({
      commandId: "cmd-drv-1",
      authorUserId: driverId,
      role: "driver"
    });

    // Viewer cannot send 0x19 or POST /command-authors, and outsider cannot query GET.
    viewerWs.sendFrame(FRAME.driverCmd, {}, enc.encode(JSON.stringify({ commandId: "cmd-viewer-1" })));
    const viewerErr = await viewerWs.nextOf(FRAME.error);
    expect(viewerErr.header.code).toBe("forbidden");
    expect(
      (await api("POST", `/chat2/${chatId}/command-authors`, viewerTok, { commandId: "cmd-viewer-1" })).status
    ).toBe(403);
    expect((await api("GET", `/chat2/${chatId}/command-authors/cmd-viewer-1`, viewerTok)).status).toBe(404);
    expect((await api("GET", `/chat2/${chatId}/command-authors/cmd-drv-1`, viewerTok)).status).toBe(200);
    expect((await api("GET", `/chat2/${chatId}/command-authors/cmd-drv-1`, outsiderTok)).status).toBe(403);

    // Owner posts command via HTTP POST -> broadcasts 0x1a and stores in command_authors.
    const ownerHttpPost = await api("POST", `/chat2/${chatId}/command-authors`, ownerTok, {
      commandId: "cmd-own-2",
      authorUserId: driverId
    });
    expect(ownerHttpPost.status).toBe(200);
    expect((await ownerHttpPost.json()) as CommandAuthorRecord).toMatchObject({
      commandId: "cmd-own-2",
      authorUserId: ownerId,
      role: "owner"
    });
    const drvSawOwn = await driverWs.nextOf(FRAME.driverCmdBroadcast);
    expect(drvSawOwn.header).toMatchObject({
      commandId: "cmd-own-2",
      authorUserId: ownerId,
      role: "owner"
    });

    // Freezing share blocks 0x19 and POST /command-authors for driver & owner, while GET still works.
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { frozen: true })).status).toBe(200);
    driverWs.sendFrame(FRAME.driverCmd, {}, enc.encode(JSON.stringify({ commandId: "cmd-frozen-1" })));
    const frozenErr = await driverWs.nextOf(FRAME.error);
    expect(frozenErr.header.code).toBe("session_frozen");
    expect(
      (await api("POST", `/chat2/${chatId}/command-authors`, driverTok, { commandId: "cmd-frozen-1" })).status
    ).toBe(403);
    expect(
      (await api("POST", `/chat2/${chatId}/command-authors`, ownerTok, { commandId: "cmd-frozen-2" })).status
    ).toBe(403);
    expect((await api("GET", `/chat2/${chatId}/command-authors/cmd-drv-1`, driverTok)).status).toBe(200);

    // Verify SQLite command_authors table rows directly.
    const chatRoom = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    await runInDurableObject(chatRoom, (_inst, state) => {
      const rows = state.storage.sql
        .exec<{ command_id: string; author_user_id: string; role: string }>(
          "SELECT command_id, author_user_id, role FROM command_authors ORDER BY command_id"
        )
        .toArray();
      expect(rows).toEqual([
        { command_id: "cmd-drv-1", author_user_id: driverId, role: "driver" },
        { command_id: "cmd-own-2", author_user_id: ownerId, role: "owner" }
      ]);
    });

    ownerWs.ws.close();
    driverWs.ws.close();
    viewerWs.ws.close();
  });

  it("enforces DeviceRoom tiered peer grants, strips forged headers, gates terminal frames, and revokes on policy/share changes", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    const viewerId = newUserId("viewer");
    const outsiderId = newUserId("outsider");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" },
      { userId: viewerId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const outsiderTok = bearerOf(outsiderId, orgId);

    const personalDevice = "cloud-" + newId("machine");
    const otherDevice = newId("othermac");
    const personalChat = newId("personalchat");
    const childChat = newId("childchat");

    await seedDriverHost(orgId, ownerId, personalChat, personalDevice);
    expect((await api("PUT", `/org/${orgId}/shares/${personalChat}`, ownerTok, { members: [{ userId: driverId }] })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${personalChat}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: personalDevice,
          spaceId: "sp-local-1",
          localWriteOptIn: true,
          localTerminalOptIn: false,
          ownerOnlyApprovals: true,
          members: [
            { userId: driverId, role: "driver" },
            { userId: viewerId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    expect(
      (
        await api("POST", `/org/${orgId}/shares/children`, ownerTok, {
          childChatId: childChat,
          parentChatId: personalChat
        })
      ).status
    ).toBe(200);

    // Direct OrgRoom.resolveDeviceAccess and /resolve-device-access DO checks.
    const orgRoom = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(`org1/${orgId}`));
    const expectedGrant: SharedPeerGrant = {
      userId: driverId,
      orgId,
      chatId: personalChat,
      rootChatId: personalChat,
      spaceId: "sp-local-1",
      role: "driver",
      hostKind: "personal_cloud",
      allowFileWrite: true,
      allowTerminal: false,
      ownerOnlyApprovals: true
    };
    expect(await orgRoom.resolveDeviceAccess(personalDevice, driverId, personalChat)).toEqual(expectedGrant);
    expect(await orgRoom.resolveDeviceAccess(personalDevice, driverId, childChat)).toEqual({
      ...expectedGrant,
      chatId: childChat
    });
    expect(await orgRoom.resolveDeviceAccess(otherDevice, driverId, personalChat)).toBeNull();
    expect(await orgRoom.resolveDeviceAccess(personalDevice, viewerId, personalChat)).toBeNull();
    expect(await orgRoom.resolveDeviceAccess(personalDevice, outsiderId, personalChat)).toBeNull();

    const doResolveOk = await orgRoom.fetch("https://org/resolve-device-access", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: driverId, "content-type": "application/json" },
      body: JSON.stringify({ deviceId: personalDevice, userId: driverId, chatId: personalChat })
    });
    expect(doResolveOk.status).toBe(200);
    expect(await doResolveOk.json()).toEqual({ grant: expectedGrant });

    const doResolveViewer = await orgRoom.fetch("https://org/resolve-device-access", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: viewerId, "content-type": "application/json" },
      body: JSON.stringify({ deviceId: personalDevice, userId: viewerId, chatId: personalChat })
    });
    expect(doResolveViewer.status).toBe(403);

    // Host connects to d3/{orgId}/{personalDevice}.
    const hostConn = await dialDevice(`/org/${orgId}/device/${personalDevice}/ws?role=host`, ownerTok);
    expect(hostConn.status).toBe(101);

    // Viewer, outsider, missing chatId, wrong device, and non-owner role=host are all refused (403),
    // even if sending a forged x-cielon-peer-grant header!
    const forgedGrantHeader = JSON.stringify({
      userId: viewerId,
      orgId,
      chatId: personalChat,
      rootChatId: personalChat,
      spaceId: "sp-local-1",
      role: "owner",
      hostKind: "org_cloud",
      allowFileWrite: true,
      allowTerminal: true,
      ownerOnlyApprovals: false
    });
    expect(
      (
        await dialDevice(`/org/${orgId}/device/${personalDevice}/ws?role=client&chatId=${personalChat}`, viewerTok, {
          [PEER_GRANT_HEADER]: forgedGrantHeader
        })
      ).status
    ).toBe(403);
    expect(
      (await dialDevice(`/device/${personalDevice}/ws?role=client&chatId=${personalChat}`, viewerTok)).status
    ).toBe(403);
    expect(
      (await dialDevice(`/org/${orgId}/device/${personalDevice}/ws?role=client&chatId=${personalChat}`, outsiderTok)).status
    ).toBe(403);
    expect(
      (await dialDevice(`/org/${orgId}/device/${personalDevice}/ws?role=client`, driverTok)).status
    ).toBe(403);
    expect(
      (await dialDevice(`/org/${orgId}/device/${otherDevice}/ws?role=client&chatId=${personalChat}`, driverTok)).status
    ).toBe(403);
    expect(
      (await dialDevice(`/org/${orgId}/device/${personalDevice}/ws?role=host&chatId=${personalChat}`, driverTok)).status
    ).toBe(403);

    // Owner client strips any forged x-cielon-peer-grant header and never attaches peerUserId/peerGrant.
    const ownerClient = await dialDevice(`/org/${orgId}/device/${personalDevice}/ws?role=client`, ownerTok, {
      [PEER_GRANT_HEADER]: forgedGrantHeader
    });
    expect(ownerClient.status).toBe(101);
    ownerClient.ws!.send(
      encodeDeviceFrame(
        {
          s: "owner-s1",
          k: "rpc",
          peerUserId: "spoofed",
          peerGrant: JSON.parse(forgedGrantHeader) as SharedPeerGrant
        },
        enc.encode("ok")
      )
    );
    const ownerAtHost = await hostConn.nextHeader((h) => h.s === "owner-s1");
    expect(ownerAtHost.header.peerUserId).toBeUndefined();
    expect(ownerAtHost.header.peerGrant).toBeUndefined();
    ownerClient.ws!.close();

    // Driver connects with forged x-cielon-peer-grant header AND forged binary frame peerGrant.
    // Worker strips the HTTP header, stamps the genuine grant, and DeviceRoom overwrites the frame header.
    const driverConn = await dialDevice(
      `/org/${orgId}/device/${personalDevice}/ws?role=client&chatId=${personalChat}`,
      driverTok,
      { [PEER_GRANT_HEADER]: forgedGrantHeader }
    );
    expect(driverConn.status).toBe(101);

    // allowTerminal=false blocks k:"term" with relay error "forbidden" and never reaches host.
    driverConn.ws!.send(encodeDeviceFrame({ s: "term-1", k: "term" }, enc.encode("ls")));
    const termErr = await driverConn.nextHeader((h) => h.s === "term-1");
    expect(termErr.header.k).toBe(" relay");
    expect(JSON.parse(dec.decode(termErr.payload))).toEqual({ error: "forbidden" });

    // k:"rpc", k:"rpc-chunk", k:"echo" are allowed and reach host with genuine peerGrant stamped.
    for (const k of ["rpc", "rpc-chunk", "echo"]) {
      driverConn.ws!.send(
        encodeDeviceFrame(
          {
            s: `s-${k}`,
            k,
            peerUserId: "spoofed-peer",
            peerGrant: JSON.parse(forgedGrantHeader) as SharedPeerGrant
          },
          enc.encode("ping")
        )
      );
      const delivered = await hostConn.nextHeader((h) => h.s === `s-${k}`);
      expect(delivered.header.peerUserId).toBe(driverId);
      expect(delivered.header.peerGrant).toEqual(expectedGrant);
    }
    expect(hostConn.frames.some((f) => f.header.s === "term-1")).toBe(false);

    // Also test /device/:deviceId/ws?role=client&chatId=... with auth.orgId (legacy d2 room path).
    const hostD2 = await dialDevice(`/device/${personalDevice}/ws?role=host`, ownerTok);
    expect(hostD2.status).toBe(101);
    const driverD2 = await dialDevice(`/device/${personalDevice}/ws?role=client&chatId=${personalChat}`, driverTok);
    expect(driverD2.status).toBe(101);
    driverD2.ws!.send(encodeDeviceFrame({ s: "d2-rpc", k: "rpc" }, enc.encode("hi")));
    const deliveredD2 = await hostD2.nextHeader((h) => h.s === "d2-rpc");
    expect(deliveredD2.header.peerUserId).toBe(driverId);
    expect(deliveredD2.header.peerGrant).toEqual(expectedGrant);

    // Capability tightening (localWriteOptIn turned off) evicts active driver sockets with 4403!
    expect(
      (await api("PUT", `/org/${orgId}/shares/${personalChat}`, ownerTok, { localWriteOptIn: false })).status
    ).toBe(200);
    expect((await driverConn.waitForClosed()).code).toBe(4403);
    expect((await driverD2.waitForClosed()).code).toBe(4403);

    // Turning localTerminalOptIn=true allows k:"term" frames!
    expect(
      (await api("PUT", `/org/${orgId}/shares/${personalChat}`, ownerTok, { localTerminalOptIn: true })).status
    ).toBe(200);
    const driverTermConn = await dialDevice(
      `/org/${orgId}/device/${personalDevice}/ws?role=client&chatId=${personalChat}`,
      driverTok
    );
    expect(driverTermConn.status).toBe(101);
    driverTermConn.ws!.send(encodeDeviceFrame({ s: "term-ok", k: "term" }, enc.encode("pwd")));
    const deliveredTerm = await hostConn.nextHeader((h) => h.s === "term-ok");
    expect(deliveredTerm.header.peerUserId).toBe(driverId);
    expect(deliveredTerm.header.peerGrant?.allowTerminal).toBe(true);

    // Downgrading driver to viewer closes DeviceRoom socket with 4403 and refuses reconnect!
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${personalChat}`, ownerTok, {
          members: [{ userId: driverId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect((await driverTermConn.waitForClosed()).code).toBe(4403);
    expect(
      (await dialDevice(`/org/${orgId}/device/${personalDevice}/ws?role=client&chatId=${personalChat}`, driverTok)).status
    ).toBe(403);

    expect((await api("PATCH", `/org/${orgId}/policies`, ownerTok, { allowLocalHostDrivers: false })).status).toBe(200);

    // Org Cloud share grants allowFileWrite: true & allowTerminal: true by default.
    const orgCloudDevice = "org-cloud-" + newId("machine");
    const orgCloudChat = newId("orgcloudchat");
    await seedDriverHost(orgId, ownerId, orgCloudChat, orgCloudDevice);
    expect((await api("PUT", `/org/${orgId}/shares/${orgCloudChat}`, ownerTok, { hostKind: "org_cloud", hostDeviceId: orgCloudDevice, members: [{ userId: driverId }] })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${orgCloudChat}`, ownerTok, {
          hostKind: "org_cloud",
          hostDeviceId: orgCloudDevice,
          spaceId: "sp-org-1",
          members: [{ userId: driverId, role: "driver" }]
        })
      ).status
    ).toBe(200);
    expect(await orgRoom.resolveDeviceAccess(orgCloudDevice, driverId, orgCloudChat)).toEqual({
      userId: driverId,
      orgId,
      chatId: orgCloudChat,
      rootChatId: orgCloudChat,
      spaceId: "sp-org-1",
      role: "driver",
      hostKind: "org_cloud",
      allowFileWrite: true,
      allowTerminal: true,
      ownerOnlyApprovals: false
    });

    // Member revocation via webhook evicts org_cloud DeviceRoom socket with 4403.
    const cloudHost = await dialDevice(`/org/${orgId}/device/${orgCloudDevice}/ws?role=host`, ownerTok);
    expect(cloudHost.status).toBe(101);
    const cloudDriver = await dialDevice(
      `/org/${orgId}/device/${orgCloudDevice}/ws?role=client&chatId=${orgCloudChat}`,
      driverTok
    );
    expect(cloudDriver.status).toBe(101);

    await webhook("organization_membership.deleted", {
      object: "organization_membership",
      id: `om_${driverId}_${orgId}`,
      user_id: driverId,
      organization_id: orgId,
      status: "inactive",
      role: { slug: "member" },
      created_at: "2026-10-01T10:00:00.000Z",
      updated_at: new Date().toISOString()
    });
    expect((await cloudDriver.waitForClosed()).code).toBe(4403);
    expect(await orgRoom.resolveDeviceAccess(orgCloudDevice, driverId, orgCloudChat)).toBeNull();

    cloudHost.ws!.close();
    hostConn.ws!.close();
    hostD2.ws!.close();
  });

  it("scopes PreviewRoom to chatId, enforces publisher role, strips internal headers, and closes revoked peers with 4403", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    const viewerId = newUserId("viewer");
    const outsiderId = newUserId("outsider");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" },
      { userId: viewerId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const outsiderTok = bearerOf(outsiderId, orgId);

    const chatId = newId("prevchat");
    await seedDriverHost(orgId, ownerId, chatId, "cloud-prev-host-1");
    const otherChatId = newId("otherchat");
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { members: [{ userId: driverId }] })).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: "cloud-prev-host-1",
          members: [
            { userId: driverId, role: "driver" },
            { userId: viewerId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    // Auth / ACL / publisher role checks.
    expect((await dialPreview(`/preview/chat/${chatId}/ws?device=a`)).status).toBe(401);
    expect((await dialPreview(`/preview/chat/${chatId}/ws?device=a`, outsiderTok)).status).toBe(403);
    expect(
      (await dialPreview(`/preview/chat/${chatId}/ws?device=d1&role=publisher`, driverTok)).status
    ).toBe(403);
    expect(
      (await dialPreview(`/preview/chat/${chatId}/ws?device=v1&role=publisher`, viewerTok)).status
    ).toBe(403);

    // Viewer forging internal headers (x-cielon-preview-publisher / x-cielon-preview-chat-id / x-cielon-user-id)
    // has them stripped by Worker; viewer cannot publish catalog and gets closed 1008 if attempted.
    const viewerSpoofed = await dialPreview(
      `/preview/chat/${chatId}/ws?device=v-spoof`,
      viewerTok,
      {
        [PREVIEW_PUBLISHER_HEADER]: "1",
        [PREVIEW_CHAT_ID_HEADER]: otherChatId,
        [USER_ID_HEADER]: ownerId
      }
    );
    expect(viewerSpoofed.status).toBe(101);
    viewerSpoofed.ws!.send(
      JSON.stringify({
        type: "catalog",
        services: [sampleService("v-spoof", "svc-bad", chatId)]
      })
    );
    expect((await viewerSpoofed.waitForClosed()).code).toBe(1008);

    // Owner connects as publisher and publishes mixed services across chatId, otherChatId, and unscoped.
    const publisher = await dialPreview(
      `/preview/chat/${chatId}/ws?device=host-pub&role=publisher`,
      ownerTok
    );
    expect(publisher.status).toBe(101);

    const driverViewer = await dialPreview(`/preview/chat/${chatId}/ws?device=drv-view`, driverTok);
    expect(driverViewer.status).toBe(101);
    const ownerViewer = await dialPreview(`/preview/chat/${chatId}/ws?device=own-view`, ownerTok);
    expect(ownerViewer.status).toBe(101);

    publisher.ws!.send(
      JSON.stringify({
        type: "catalog",
        services: [
          sampleService("host-pub", "svc-match", chatId, 3001),
          sampleService("host-pub", "svc-other", otherChatId, 3002),
          sampleService("host-pub", "svc-nochat", undefined, 3003)
        ]
      })
    );

    const drvCatalog = await driverViewer.nextMessage(
      (m) => m.type === "catalog" && Array.isArray(m.services) && (m.services as unknown[]).length > 0
    );
    const ownCatalog = await ownerViewer.nextMessage(
      (m) => m.type === "catalog" && Array.isArray(m.services) && (m.services as unknown[]).length > 0
    );
    for (const msg of [drvCatalog, ownCatalog]) {
      expect(msg.device).toBe("host-pub");
      expect(msg.services).toEqual([sampleService("host-pub", "svc-match", chatId, 3001)]);
    }

    // Late-joining viewer also receives strictly filtered catalog backfill.
    const lateViewer = await dialPreview(`/preview/chat/${chatId}/ws?device=late-view`, viewerTok);
    expect(lateViewer.status).toBe(101);
    const lateCatalog = await lateViewer.nextMessage(
      (m) => m.type === "catalog" && m.device === "host-pub"
    );
    expect(lateCatalog.services).toEqual([sampleService("host-pub", "svc-match", chatId, 3001)]);

    // Verify DO room name preview-chat1/{chatId} and peer-user tags.
    const previewRoom = env.PREVIEW_ROOMS.get(env.PREVIEW_ROOMS.idFromName(`preview-chat1/${chatId}`));
    await runInDurableObject(previewRoom, (_inst, state) => {
      expect(state.getWebSockets(`peer-user:${viewerId}`).length).toBe(1);
      expect(state.getWebSockets(`peer-user:${driverId}`).length).toBe(1);
    });

    // Direct POST /revoke-peer closes matching user socket with 4403 while keeping other viewers open.
    const revokeRes = await previewRoom.fetch("https://preview/revoke-peer", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: ownerId, "content-type": "application/json" },
      body: JSON.stringify({ userId: viewerId })
    });
    expect(revokeRes.status).toBe(200);
    expect((await lateViewer.waitForClosed()).code).toBe(4403);
    expect(driverViewer.getClosed()).toBeUndefined();

    // Removing driver from share closes driver's preview socket with 4403.
    expect(
      (await api("DELETE", `/org/${orgId}/shares/${chatId}/members/${driverId}`, ownerTok)).status
    ).toBe(200);
    expect((await driverViewer.waitForClosed()).code).toBe(4403);
    expect(ownerViewer.getClosed()).toBeUndefined();

    // Freezing share blocks new preview connections (403) and closes remaining viewer sockets (4403).
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { frozen: true })).status).toBe(200);
    expect((await ownerViewer.waitForClosed()).code).toBe(4403);
    expect((await dialPreview(`/preview/chat/${chatId}/ws?device=v2`, viewerTok)).status).toBe(403);

    publisher.ws!.close();

    // Existing /preview/:orgId/ws route stays intact.
    const legacy = await dialPreview(`/preview/${orgId}/ws?device=leg-1`, ownerTok);
    expect(legacy.status).toBe(101);
    legacy.ws!.close();
  });

  it("handles share_invited and mention APNs best-effort without throwing when APNs is unset or configured", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const peerId = newUserId("peer");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: peerId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const chatId = newId("pushchat");

    // Register a push target for peerId in RegistryRoom.
    const peerRegistry = env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${orgId}/${peerId}`));
    expect(
      (
        await peerRegistry.fetch("https://registry/push-target?device=ios-peer", {
          method: "POST",
          headers: { [AUTH_USER_HEADER]: peerId },
          body: JSON.stringify({ token: "cd".repeat(32), environment: "sandbox" })
        })
      ).status
    ).toBe(200);

    // 1. APNs unset (default) -> share_invited & mention succeed as safe no-op.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          title: "Push Session",
          members: [{ userId: peerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/chat2/${chatId}/comments`, ownerTok, {
          body: "Review @peer please",
          mentions: [peerId]
        })
      ).status
    ).toBe(200);

    // 2. APNs configured -> OrgRoom dispatches best-effort and never throws even if APNs endpoint fails.
    const { privateKey } = await generateKeyPair("ES256", { extractable: true });
    const keyP8 = await exportPKCS8(privateKey);
    const orgRoom = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(`org1/${orgId}`));
    for (const stub of [orgRoom, peerRegistry]) {
      await runInDurableObject(stub, (instance) => {
        const target = instance as unknown as { env: Record<string, unknown> };
        target.env = {
          ...target.env,
          APNS_KEY_P8: keyP8,
          APNS_KEY_ID: "KEY1234567",
          APNS_TEAM_ID: "5XY3M483YQ",
          APNS_TOPIC: "dev.cielon.ios"
        };
      });
    }

    const chatId2 = newId("pushchat2");
    const shareRes = await api("PUT", `/org/${orgId}/shares/${chatId2}`, ownerTok, {
      title: "Push Session 2",
      members: [{ userId: peerId, role: "viewer" }]
    });
    expect(shareRes.status).toBe(200);

    const commentRes = await api("POST", `/chat2/${chatId2}/comments`, ownerTok, {
      body: "Ping @peer",
      mentions: [peerId]
    });
    expect(commentRes.status).toBe(200);

    const payload = apnsSharePayload(chatId2, "mention", {
      title: "Push Session 2",
      actorUserId: ownerId,
      bodyPreview: "Ping @peer"
    });
    const directPush = await peerRegistry.fetch("https://registry/push-notify", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: peerId, "content-type": "application/json" },
      body: JSON.stringify({ chatId: chatId2, category: "mention", collapseId: chatId2, payload })
    });
    expect(directPush.status).toBe(200);
    expect(await directPush.json()).toMatchObject({ configured: true, targets: 1 });
  });

  it("isolates shared-chat viewer device IDs, blocks catalog DoS & signaling hijack, and rejects viewer-to-viewer signaling", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerAId = newUserId("viewera");
    const viewerBId = newUserId("viewerb");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerAId, role: "member" },
      { userId: viewerBId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const viewerATok = bearerOf(viewerAId, orgId);
    const viewerBTok = bearerOf(viewerBId, orgId);
    const chatId = newId("prevsec");

    await seedDriverHost(orgId, ownerId, chatId, "cloud-prevsec-1");
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: "cloud-prevsec-1",
          members: [
            { userId: viewerAId, role: "viewer" },
            { userId: viewerBId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    // Owner publishes a catalog on device "host-pub".
    const publisher = await dialPreview(`/preview/chat/${chatId}/ws?device=host-pub&role=publisher`, ownerTok);
    expect(publisher.status).toBe(101);
    const publishedSvc = sampleService("host-pub", "svc-live", chatId, 3001);
    publisher.ws!.send(JSON.stringify({ type: "catalog", services: [publishedSvc] }));

    // Viewer A attempts to spoof the publisher's device ID ("host-pub")!
    const spoofViewer = await dialPreview(`/preview/chat/${chatId}/ws?device=host-pub`, viewerATok);
    expect(spoofViewer.status).toBe(101);
    const spoofCatalog = await spoofViewer.nextMessage(
      (m) => m.type === "catalog" && m.device === "host-pub"
    );
    expect(spoofCatalog.services).toEqual([publishedSvc]);

    // Viewer B connects with the same query param ("host-pub"): receives ONLY publisher's catalog, NEVER viewer A's device ID!
    const viewerB = await dialPreview(`/preview/chat/${chatId}/ws?device=host-pub`, viewerBTok);
    expect(viewerB.status).toBe(101);
    const viewerBCatalog = await viewerB.nextMessage(
      (m) => m.type === "catalog" && m.device === "host-pub"
    );
    expect(viewerBCatalog.services).toEqual([publishedSvc]);
    await new Promise((r) => setTimeout(r, 80));
    expect(viewerB.messages.filter((m) => m.type === "catalog" && m.device !== "host-pub")).toEqual([]);

    // Viewer A disconnects: must NOT delete publisher's catalog or broadcast "gone" for "host-pub" to Viewer B!
    const previewRoom = env.PREVIEW_ROOMS.get(env.PREVIEW_ROOMS.idFromName(`preview-chat1/${chatId}`));
    spoofViewer.ws!.close();
    await expect
      .poll(() =>
        runInDurableObject(previewRoom, (_inst, state) => state.getWebSockets(`peer-user:${viewerAId}`).length)
      )
      .toBe(0);
    await new Promise((r) => setTimeout(r, 80));
    expect(viewerB.messages.some((m) => m.type === "gone")).toBe(false);

    // A fresh Viewer A reconnects and STILL receives the publisher's intact catalog!
    const viewerA = await dialPreview(`/preview/chat/${chatId}/ws?device=viewer-dev`, viewerATok);
    expect(viewerA.status).toBe(101);
    const intactCatalog = await viewerA.nextMessage(
      (m) => m.type === "catalog" && m.device === "host-pub"
    );
    expect(intactCatalog.services).toEqual([publishedSvc]);
    await new Promise((r) => setTimeout(r, 80));
    // Must not leak viewerB's device ID in catalog backfill.
    expect(viewerA.messages.filter((m) => m.type === "catalog" && m.device !== "host-pub")).toEqual([]);

    // Viewer A signals publisher "host-pub" -> publisher receives signal (not viewerB!), and reply reaches Viewer A.
    viewerA.ws!.send(
      JSON.stringify({ type: "signal", to: "host-pub", signal: { kind: "connect", session: "sess_1" } })
    );
    const pubSignal = await publisher.nextMessage((m) => m.type === "signal");
    expect(pubSignal.signal).toEqual({ kind: "connect", session: "sess_1" });
    const viewerAServerDevice = pubSignal.from as string;
    expect(viewerAServerDevice).not.toBe("host-pub");
    expect(viewerAServerDevice.startsWith("viewer_")).toBe(true);
    expect(viewerB.messages.some((m) => m.type === "signal")).toBe(false);

    const sampleOffer = {
      kind: "offer",
      session: "sess_1",
      sdp: { type: "offer", sdp: "v=0\r\na=fingerprint:sha-256 AA:BB\r\n" }
    };
    publisher.ws!.send(JSON.stringify({ type: "signal", to: viewerAServerDevice, signal: sampleOffer }));
    const rxOffer = await viewerA.nextMessage((m) => m.type === "signal");
    expect(rxOffer).toEqual({ type: "signal", from: "host-pub", signal: sampleOffer });

    // Viewer B attempts viewer-to-viewer signaling directly targeting Viewer A's internal device ID -> closed 1008, Viewer A gets nothing!
    viewerB.ws!.send(
      JSON.stringify({ type: "signal", to: viewerAServerDevice, signal: { kind: "connect", session: "hijack_1" } })
    );
    expect((await viewerB.waitForClosed()).code).toBe(1008);
    await new Promise((r) => setTimeout(r, 80));
    expect(viewerA.messages.some((m) => m.type === "signal")).toBe(false);

    // Defense in depth: direct DO connection attempting to spoof publisher's device ID is rejected with 409.
    const directSpoof = await previewRoom.fetch("https://preview/ws?device=host-pub", {
      headers: {
        upgrade: "websocket",
        [AUTH_USER_HEADER]: viewerBId,
        [USER_ID_HEADER]: viewerBId,
        [PREVIEW_CHAT_ID_HEADER]: chatId
      }
    });
    expect(directSpoof.status).toBe(409);

    viewerA.ws!.close();
    publisher.ws!.close();
  });

  it("disabling allowWholeOrgShare immediately revokes existing whole-org drivers from ChatRoom, PreviewRoom, and future access", async () => {
    const orgId = newId("org");
    const adminId = newUserId("admin");
    const ownerId = newUserId("owner");
    const wholeOrgUserId = newUserId("wholeorg");
    const explicitViewerId = newUserId("explicit");

    await seedOrg(orgId, [
      { userId: adminId, role: "admin" },
      { userId: ownerId, role: "member" },
      { userId: wholeOrgUserId, role: "member" },
      { userId: explicitViewerId, role: "member" }
    ]);

    const adminTok = bearerOf(adminId, orgId);
    const ownerTok = bearerOf(ownerId, orgId);
    const wholeOrgTok = bearerOf(wholeOrgUserId, orgId);
    const explicitTok = bearerOf(explicitViewerId, orgId);
    const chatId = newId("wholeorg_chat");

    await seedDriverHost(orgId, ownerId, chatId, "cloud-wo-1");
    // Step 1: share as whole-org viewer + explicit viewer, then promote whole-org to driver.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: "cloud-wo-1",
          orgRole: "viewer",
          members: [{ userId: explicitViewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: "cloud-wo-1",
          orgRole: "driver",
          members: [{ userId: explicitViewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    // Connect live ChatRoom, PreviewRoom, and OrgRoom sockets for whole-org driver and explicit viewer.
    const wholeOrgChat = await connectChatWs(chatId, wholeOrgTok, "wo-chat-dev");
    expect(wholeOrgChat.state.header).toMatchObject({ role: "driver" });
    const explicitChat = await connectChatWs(chatId, explicitTok, "exp-chat-dev");
    expect(explicitChat.state.header).toMatchObject({ role: "viewer" });

    const publisher = await dialPreview(`/preview/chat/${chatId}/ws?device=cloud-wo-1&role=publisher`, ownerTok);
    expect(publisher.status).toBe(101);
    const wholeOrgPreview = await dialPreview(`/preview/chat/${chatId}/ws?device=wo-prev`, wholeOrgTok);
    expect(wholeOrgPreview.status).toBe(101);
    const explicitPreview = await dialPreview(`/preview/chat/${chatId}/ws?device=exp-prev`, explicitTok);
    expect(explicitPreview.status).toBe(101);

    // Admin disables allowWholeOrgShare policy.
    const patchRes = await api("PATCH", `/org/${orgId}/policies`, adminTok, { allowWholeOrgShare: false });
    expect(patchRes.status).toBe(200);

    // Existing whole-org driver sockets are immediately evicted with 4403 from both ChatRoom and PreviewRoom.
    expect((await wholeOrgChat.waitForClosed()).code).toBe(4403);
    expect((await wholeOrgPreview.waitForClosed()).code).toBe(4403);

    // Explicit member sockets remain connected and unaffected.
    expect(explicitChat.getClosed()).toBeUndefined();
    expect(explicitPreview.getClosed()).toBeUndefined();

    // Future ChatRoom HTTP, ChatRoom WS, and PreviewRoom WS requests from whole-org user are rejected with 403.
    expect((await api("GET", `/chat2/${chatId}/stats`, wholeOrgTok)).status).toBe(403);
    expect((await dialPreview(`/preview/chat/${chatId}/ws?device=wo-retry`, wholeOrgTok)).status).toBe(403);
    expect(
      (
        await SELF.fetch(`https://edge.test/chat2/${chatId}/ws?device=wo-retry&chatId=${chatId}`, {
          headers: { authorization: `Bearer ${wholeOrgTok}`, upgrade: "websocket" }
        })
      ).status
    ).toBe(403);

    // Even if a legacy DB row still has org_role='driver' while allowWholeOrgShare=false, access stays denied!
    const orgRoom = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(`org1/${orgId}`));
    await runInDurableObject(orgRoom, (_inst, state) => {
      state.storage.sql.exec("UPDATE shares SET org_role = 'driver' WHERE chat_id = ?", chatId);
    });
    expect((await api("GET", `/chat2/${chatId}/stats`, wholeOrgTok)).status).toBe(403);
    expect((await dialPreview(`/preview/chat/${chatId}/ws?device=wo-legacy`, wholeOrgTok)).status).toBe(403);
    expect((await api("GET", `/chat2/${chatId}/stats`, explicitTok)).status).toBe(200);

    explicitChat.ws.close();
    explicitPreview.ws!.close();
    publisher.ws!.close();
  });
});
