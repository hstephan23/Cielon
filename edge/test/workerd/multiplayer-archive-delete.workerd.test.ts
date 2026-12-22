import { SELF, env, introspectWorkflow, runInDurableObject } from "cloudflare:test";
import { beforeAll, describe, expect, it } from "vitest";
import migrationSql from "../../migrations/0001_errors.sql?raw";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import { addCredits, ensureMeteringTables } from "../../src/cloud/metering";
import { orgCloudAccountName } from "../../src/cloud/policy";
import { AUTH_ORG_HEADER, AUTH_USER_HEADER, type Env } from "../../src/env";
import { orgRoomName } from "../../src/org-policies";
import { encodeHlc, type Op } from "../../src/registry-core";
import type { ControlGrant, ShareRecord } from "../../src/share-types";
import { signWorkOsPayload } from "../../src/user-directory";
import { call, enroll, enrollCodeFor, REPO, runnerKey, seedDriverHost } from "./cloud-helpers";

const SECRET = "workos_whsec_test";
const enc = new TextEncoder();

const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 12)}`;
const newUserId = (label: string) => newId(`user_${label}`);
const bearerOf = (userId: string, orgId: string) => `${userId}@${orgId}`;

let hlcTick = 1;
const nextHlc = (device = "mac-1") => encodeHlc(Date.now() + hlcTick, hlcTick++, device);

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

const rowPayload = (obj: unknown): Uint8Array => enc.encode(JSON.stringify(obj));

interface OrgWsClient {
  ws: WebSocket;
  messages: Record<string, unknown>[];
  getClosed: () => { code: number; reason: string } | undefined;
}

const connectOrgWs = async (token: string, orgId: string, device = "mac-1"): Promise<OrgWsClient> => {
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
  let closed: { code: number; reason: string } | undefined;
  ws.addEventListener("message", (event) => {
    if (typeof event.data === "string") {
      try {
        messages.push(JSON.parse(event.data) as Record<string, unknown>);
      } catch {
      }
    }
  });
  ws.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
  });
  await expect.poll(() => messages.some((m) => m.type === "hello")).toBe(true);
  return { ws, messages, getClosed: () => closed };
};

interface ChatWsClient {
  socket: WebSocket;
  state: Frame;
  frames: Frame[];
  getClosed: () => { code: number; reason: string } | undefined;
  sendFrame: (type: Frame["type"], header: Record<string, unknown>, payload?: Uint8Array) => void;
  nextOf: (type: Frame["type"]) => Promise<Frame>;
  waitForClosed: () => Promise<{ code: number; reason: string }>;
}

const connectChatWs = async (
  chatId: string,
  token: string,
  device: string
): Promise<ChatWsClient> => {
  const res = await SELF.fetch(
    `https://edge.test/chat2/${encodeURIComponent(chatId)}/ws?device=${encodeURIComponent(device)}&chatId=${encodeURIComponent(chatId)}`,
    {
      headers: {
        authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
        upgrade: "websocket"
      }
    }
  );
  expect(res.status, `chat ws upgrade failed for ${chatId}`).toBe(101);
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
      if (closed) {
        throw new Error(`socket closed (${closed.code}: ${closed.reason}) before frame 0x${type.toString(16)}`);
      }
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
  };
  const waitForClosed = async (): Promise<{ code: number; reason: string }> => {
    while (!closed) {
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
    return closed;
  };
  sendFrame(FRAME.hello, { device, cursor: 0 });
  const state = await nextOf(FRAME.state);
  return { socket, state, frames, getClosed: () => closed, sendFrame, nextOf, waitForClosed };
};

const connectRawWs = async (path: string, token: string) => {
  const res = await SELF.fetch(`https://edge.test${path}`, {
    headers: {
      authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
      upgrade: "websocket"
    }
  });
  expect(res.status, `ws upgrade failed for ${path}`).toBe(101);
  const ws = res.webSocket!;
  ws.accept();
  let closed: { code: number; reason: string } | undefined;
  const waiters: Array<() => void> = [];
  ws.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
    waiters.splice(0).forEach((w) => w());
  });
  const waitForClosed = async () => {
    while (!closed) await new Promise<void>((r) => waiters.push(r));
    return closed;
  };
  return { ws, getClosed: () => closed, waitForClosed };
};

const chatStub = (chatId: string) => env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
const orgStub = (orgId: string) => env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
const orgCloudStub = (orgId: string) =>
  env.ORG_CLOUD_ACCOUNTS!.get(env.ORG_CLOUD_ACCOUNTS!.idFromName(orgCloudAccountName(orgId)));

const sqlTables = (stub: DurableObjectStub) =>
  runInDurableObject(stub, (_instance, state) =>
    state.storage.sql
      .exec<{ name: string }>(
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '\\_%' ESCAPE '\\' AND name NOT LIKE 'sqlite_%'"
      )
      .toArray()
      .map((r) => r.name)
      .sort()
  );

const applyMigration = async (db: D1Database) => {
  const statements: string[] = [];
  let buf = "";
  let inTrigger = false;
  for (const rawLine of migrationSql.split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || line.startsWith("--")) continue;
    buf += `${rawLine}\n`;
    if (/^CREATE\s+TRIGGER\b/i.test(line)) inTrigger = true;
    if (inTrigger) {
      if (/\bEND;\s*$/i.test(line)) {
        statements.push(buf.trim());
        buf = "";
        inTrigger = false;
      }
    } else if (line.endsWith(";")) {
      statements.push(buf.trim());
      buf = "";
    }
  }
  if (buf.trim()) statements.push(buf.trim());
  for (const stmt of statements) await db.prepare(stmt).run();
};

describe("Multiplayer archive, delete cascade, hard-purge, admin cleanup, and RegistryRoom propagation", () => {
  beforeAll(async () => {
    await applyMigration(env.ERRORS_DB);
  });
  it("syncs archive/unarchive across OrgRoom, ChatRoom, children, control grants, and peer sockets while keeping owner writable", async () => {
    const orgId = newId("org_arch");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    const viewerId = newUserId("viewer");
    const rootChatId = newId("chat_root");
    const childChatId = newId("chat_child");
    const hostDeviceId = `cloud-${crypto.randomUUID().slice(0, 8)}`;

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" },
      { userId: viewerId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);

    // Seed cloud host for driver promotion + DeviceRoom peer sockets.
    await seedDriverHost(orgId, ownerId, rootChatId, hostDeviceId);
    await seedDriverHost(orgId, ownerId, childChatId, hostDeviceId);

    // Owner initializes ChatRoom + share (viewer-first, then promote driver + enable control grants).
    expect((await api("GET", `/chat2/${rootChatId}/stats`, ownerTok)).status).toBe(200);
    expect((await api("GET", `/chat2/${childChatId}/stats`, ownerTok)).status).toBe(200);

    const createRes = await api("PUT", `/org/${orgId}/shares/${rootChatId}`, ownerTok, {
      hostKind: "personal_cloud",
      hostDeviceId,
      title: "Archive Target",
      supportsControlGrants: true,
      members: [
        { userId: driverId, role: "viewer" },
        { userId: viewerId, role: "viewer" }
      ]
    });
    expect(createRes.status).toBe(200);
    const created = ((await createRes.json()) as { share: ShareRecord }).share;
    expect(created.archived).toBe(false);
    expect(created.frozen).toBe(false);

    // Verify shares schema includes archived column.
    const shareCols = await runInDurableObject(orgStub(orgId), (_i, state) =>
      state.storage.sql
        .exec<{ name: string }>("PRAGMA table_info(shares)")
        .toArray()
        .map((r) => r.name)
    );
    expect(shareCols).toContain("archived");

    // Promote driverId to driver and register childChatId.
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${rootChatId}/members`, ownerTok, {
          userId: driverId,
          role: "driver"
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/children`, ownerTok, {
          childChatId,
          parentChatId: rootChatId
        })
      ).status
    ).toBe(200);

    // Viewer requests a temporary control grant and owner approves it.
    const reqGrantRes = await api("POST", `/chat2/${rootChatId}/control-grants`, viewerTok, {
      scope: "fifteen_minutes",
      reason: "Help test archive"
    });
    expect(reqGrantRes.status).toBe(201);
    const grant = ((await reqGrantRes.json()) as { grant: ControlGrant }).grant;
    expect(
      (
        await api("PATCH", `/chat2/${rootChatId}/control-grants/${grant.id}`, ownerTok, {
          action: "approve"
        })
      ).status
    ).toBe(200);

    // Connect OrgRoom WS, ChatRoom WS (owner, driver, viewer on root + driver on child), DeviceRoom peer WS, PreviewRoom WS.
    const driverOrgWs = await connectOrgWs(driverTok, orgId, "drv-mac");
    const ownerChatWs = await connectChatWs(rootChatId, ownerTok, "owner-mac");
    const driverRootWs = await connectChatWs(rootChatId, driverTok, "drv-mac");
    const driverChildWs = await connectChatWs(childChatId, driverTok, "drv-mac");
    const viewerRootWs = await connectChatWs(rootChatId, viewerTok, "vw-mac");

    // Claim device room for owner and connect peer driver socket + preview viewer socket.
    const devRoom = env.DEVICE_ROOMS.get(env.DEVICE_ROOMS.idFromName(`d3/${orgId}/${hostDeviceId}`));
    expect(
      (await devRoom.fetch("https://device/claim", { method: "POST", headers: { [AUTH_USER_HEADER]: ownerId } })).status
    ).toBe(200);
    const driverDeviceWs = await connectRawWs(
      `/org/${orgId}/device/${hostDeviceId}/ws?role=client&device=drv-mac&chatId=${rootChatId}`,
      driverTok
    );
    const driverPreviewWs = await connectRawWs(
      `/preview/chat/${rootChatId}/ws?device=drv-mac`,
      driverTok
    );

    // Non-owner cannot archive.
    expect((await api("PUT", `/org/${orgId}/shares/${rootChatId}`, driverTok, { archived: true })).status).toBe(403);

    // Owner archives the share.
    const beforeAclVer = created.aclVersion;
    const archRes = await api("PUT", `/org/${orgId}/shares/${rootChatId}`, ownerTok, { archived: true });
    expect(archRes.status).toBe(200);
    const archivedShare = ((await archRes.json()) as { share: ShareRecord }).share;
    expect(archivedShare.archived).toBe(true);
    expect(archivedShare.frozen).toBe(false);
    expect(archivedShare.aclVersion).toBeGreaterThan(beforeAclVer);

    // OrgRoom WS broadcasts share_upsert with archived: true.
    await expect
      .poll(() =>
        driverOrgWs.messages.find(
          (m) => m.type === "share_upsert" && (m.share as ShareRecord).chatId === rootChatId && (m.share as ShareRecord).archived === true
        )
      )
      .toBeDefined();

    // Active control grant expired with reason "share_archived".
    const grantsAfterArch = (await (
      await api("GET", `/chat2/${rootChatId}/control-grants`, viewerTok)
    ).json()) as { grants: ControlGrant[]; activeGrant: ControlGrant | null };
    expect(grantsAfterArch.activeGrant).toBeNull();
    expect(grantsAfterArch.grants.find((g) => g.id === grant.id)).toMatchObject({
      status: "expired",
      expireReason: "share_archived"
    });

    // Connected non-owner ChatRoom sockets on root AND child get FRAME.state with frozen: true.
    const drvRootState = await driverRootWs.nextOf(FRAME.state);
    expect(drvRootState.header.frozen).toBe(true);
    const drvChildState = await driverChildWs.nextOf(FRAME.state);
    expect(drvChildState.header.frozen).toBe(true);
    const vwRootState = await viewerRootWs.nextOf(FRAME.state);
    expect(vwRootState.header.frozen).toBe(true);

    // DeviceRoom & PreviewRoom peer sockets revoked on archive.
    expect((await driverDeviceWs.waitForClosed()).code).toBe(4403);
    expect((await driverPreviewWs.waitForClosed()).code).toBe(4403);

    // Non-owner mutations blocked across ALL write surfaces on root AND child.
    driverRootWs.sendFrame(FRAME.push, { batchId: "b-arch-1" }, rowPayload({ x: 1 }));
    expect((await driverRootWs.nextOf(FRAME.error)).header.code).toBe("read_only");

    driverRootWs.sendFrame(FRAME.driverCmd, {}, enc.encode(JSON.stringify({ commandId: "cmd-arch-1" })));
    expect((await driverRootWs.nextOf(FRAME.error)).header.code).toBe("session_frozen");

    driverRootWs.sendFrame(FRAME.commentPost, {}, enc.encode(JSON.stringify({ body: "ws blocked" })));
    expect((await driverRootWs.nextOf(FRAME.error)).header.code).toBe("session_frozen");

    expect(
      (await api("POST", `/chat2/${rootChatId}/rows?device=drv-mac&batchId=b-http-1`, driverTok, { rows: [1] })).status
    ).toBe(403);
    expect(
      (await api("POST", `/chat2/${childChatId}/rows?device=drv-mac&batchId=b-http-c`, driverTok, { rows: [1] })).status
    ).toBe(403);

    const archComment = await api("POST", `/chat2/${rootChatId}/comments`, driverTok, { body: "blocked comment" });
    expect(archComment.status).toBe(403);
    expect(await archComment.json()).toMatchObject({ error: "share_frozen" });

    const archReaction = await api("POST", `/chat2/${rootChatId}/reactions`, driverTok, {
      messageId: "msg_1",
      emoji: "👍"
    });
    expect(archReaction.status).toBe(403);
    expect(await archReaction.json()).toMatchObject({ error: "session_frozen" });

    const archProposal = await api("POST", `/chat2/${rootChatId}/proposals`, driverTok, {
      title: "Blocked proposal",
      rationale: "Archived",
      changes: [{ id: "c1", kind: "note", content: "hi" }]
    });
    expect(archProposal.status).toBe(409);

    const archControlGrant = await api("POST", `/chat2/${rootChatId}/control-grants`, viewerTok, {
      scope: "one_turn"
    });
    expect(archControlGrant.status).toBe(403);
    expect(await archControlGrant.json()).toMatchObject({ error: "session_frozen" });

    const archCmdAuthor = await api("POST", `/chat2/${rootChatId}/command-authors`, driverTok, {
      commandId: "cmd-arch-http"
    });
    expect(archCmdAuthor.status).toBe(403);

    // Non-owner can still READ while archived.
    expect((await api("GET", `/chat2/${rootChatId}/comments`, driverTok)).status).toBe(200);
    expect((await api("GET", `/chat2/${rootChatId}/reactions`, driverTok)).status).toBe(200);
    expect((await api("GET", `/chat2/${rootChatId}/proposals`, driverTok)).status).toBe(200);

    // Owner is NOT frozen by archive (can still post comments & rows even after a guest read cached ACL!).
    const ownerCommentWhileArch = await api("POST", `/chat2/${rootChatId}/comments`, ownerTok, {
      body: "Owner note while archived"
    });
    expect(ownerCommentWhileArch.status).toBe(200);

    // Owner unarchives -> restores non-owner write access!
    const unarchRes = await api("PUT", `/org/${orgId}/shares/${rootChatId}`, ownerTok, { archived: false });
    expect(unarchRes.status).toBe(200);
    const unarchived = ((await unarchRes.json()) as { share: ShareRecord }).share;
    expect(unarchived.archived).toBe(false);
    expect(unarchived.aclVersion).toBeGreaterThan(archivedShare.aclVersion);

    await expect
      .poll(() =>
        driverOrgWs.messages.find(
          (m) =>
            m.type === "share_upsert" &&
            (m.share as ShareRecord).chatId === rootChatId &&
            (m.share as ShareRecord).archived === false &&
            (m.share as ShareRecord).aclVersion === unarchived.aclVersion
        )
      )
      .toBeDefined();

    const drvUnarchState = await driverRootWs.nextOf(FRAME.state);
    expect(drvUnarchState.header.frozen).toBe(false);
    const drvChildUnarchState = await driverChildWs.nextOf(FRAME.state);
    expect(drvChildUnarchState.header.frozen).toBe(false);

    // Driver can post comments and reactions again after unarchive.
    expect((await api("POST", `/chat2/${rootChatId}/comments`, driverTok, { body: "Back!" })).status).toBe(200);
    expect(
      (await api("POST", `/chat2/${rootChatId}/reactions`, driverTok, { messageId: "msg_1", emoji: "🎉" })).status
    ).toBe(200);

    driverOrgWs.ws.close();
    ownerChatWs.socket.close();
    driverRootWs.socket.close();
    driverChildWs.socket.close();
    viewerRootWs.socket.close();
  });

  it("enforces ChatRoom::handlePostCommentHttp frozen guard (403 share_frozen) and blocks comment edit/delete/WS post on frozen shares", async () => {
    const orgId = newId("org_frz");
    const ownerId = newUserId("owner");
    const guestId = newUserId("guest");
    const chatId = newId("chat_frz");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: guestId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const guestTok = bearerOf(guestId, orgId);

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "mac-1",
          members: [{ userId: guestId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const beforeFreeze = await api("POST", `/chat2/${chatId}/comments`, guestTok, { body: "Initial comment" });
    expect(beforeFreeze.status).toBe(200);
    const commentId = ((await beforeFreeze.json()) as { comment: { id: string } }).comment.id;

    // Freeze the share.
    expect((await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { frozen: true })).status).toBe(200);

    // Both guest and owner get 403 share_frozen on POST /comments.
    const guestPost = await api("POST", `/chat2/${chatId}/comments`, guestTok, { body: "Blocked guest" });
    expect(guestPost.status).toBe(403);
    expect(await guestPost.json()).toMatchObject({ error: "share_frozen" });

    const ownerPost = await api("POST", `/chat2/${chatId}/comments`, ownerTok, { body: "Blocked owner" });
    expect(ownerPost.status).toBe(403);
    expect(await ownerPost.json()).toMatchObject({ error: "share_frozen" });

    // Edit body and delete comment also return 403 share_frozen.
    const editRes = await api("PATCH", `/chat2/${chatId}/comments/${commentId}`, guestTok, { body: "Edited" });
    expect(editRes.status).toBe(403);
    expect(await editRes.json()).toMatchObject({ error: "share_frozen" });

    const delRes = await api("DELETE", `/chat2/${chatId}/comments/${commentId}`, guestTok);
    expect(delRes.status).toBe(403);
    expect(await delRes.json()).toMatchObject({ error: "share_frozen" });

    // Reads still work.
    expect((await api("GET", `/chat2/${chatId}/comments`, guestTok)).status).toBe(200);
  });

  it("cascades DELETE /shares/:chatId across children, cleans notifications/visits/grants/pending decisions, kicks with chat_deleted, and hard-purges rooms", async () => {
    const orgId = newId("org_del");
    const ownerId = newUserId("owner");
    const guestId = newUserId("guest");
    const rootChatId = newId("chat_droot");
    const childA = newId("chat_dchild_a");
    const childB = newId("chat_dchild_b");
    const grandChild = newId("chat_dgrand");
    const hostDeviceId = `cloud-${crypto.randomUUID().slice(0, 8)}`;

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: guestId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const guestTok = bearerOf(guestId, orgId);

    await seedDriverHost(orgId, ownerId, rootChatId, hostDeviceId);
    await seedDriverHost(orgId, ownerId, childA, hostDeviceId);
    await seedDriverHost(orgId, ownerId, childB, hostDeviceId);
    await seedDriverHost(orgId, ownerId, grandChild, hostDeviceId);

    // Initialize all ChatRooms as owner.
    for (const cid of [rootChatId, childA, childB, grandChild]) {
      expect((await api("GET", `/chat2/${cid}/stats`, ownerTok)).status).toBe(200);
    }

    // Create root share + independent share on childB + register childA, childB, and grandChild.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${rootChatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId,
          title: "Root To Delete",
          supportsControlGrants: true,
          members: [{ userId: guestId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${childB}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId,
          title: "Independent Child Share",
          members: [{ userId: guestId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (await api("POST", `/org/${orgId}/shares/children`, ownerTok, { childChatId: childA, parentChatId: rootChatId }))
        .status
    ).toBe(200);
    expect(
      (await api("POST", `/org/${orgId}/shares/children`, ownerTok, { childChatId: childB, parentChatId: rootChatId }))
        .status
    ).toBe(200);
    expect(
      (await api("POST", `/org/${orgId}/shares/children`, ownerTok, { childChatId: grandChild, parentChatId: childA }))
        .status
    ).toBe(200);

    // Seed notifications (mentions + pending decisions), visits, and pending control grant on root & children.
    expect(
      (
        await api("POST", `/chat2/${rootChatId}/comments`, ownerTok, {
          body: "Check root",
          mentions: [guestId]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/chat2/${childA}/comments`, ownerTok, {
          body: "Check childA",
          mentions: [guestId]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${rootChatId}/pending-decision`, ownerTok, {
          decisionId: "dec_root_1",
          decisionKind: "approval",
          promptPreview: "Approve root"
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${childA}/pending-decision`, ownerTok, {
          decisionId: "dec_child_1",
          decisionKind: "approval",
          promptPreview: "Approve child"
        })
      ).status
    ).toBe(200);
    expect((await api("PUT", `/org/${orgId}/visits/${rootChatId}`, guestTok, { visitedAt: Date.now() })).status).toBe(200);
    expect((await api("PUT", `/org/${orgId}/visits/${childA}`, guestTok, { visitedAt: Date.now() })).status).toBe(200);
    expect(
      (await api("POST", `/chat2/${rootChatId}/control-grants`, guestTok, { scope: "one_turn" })).status
    ).toBe(201);

    // Connect live OrgRoom WS, ChatRoom WSs (owner + guest on root & childA), PreviewRoom WS.
    const guestOrgWs = await connectOrgWs(guestTok, orgId, "guest-mac");
    const ownerRootWs = await connectChatWs(rootChatId, ownerTok, "owner-mac");
    const guestRootWs = await connectChatWs(rootChatId, guestTok, "guest-mac");
    const guestChildWs = await connectChatWs(childA, guestTok, "guest-mac");
    const guestPreviewWs = await connectRawWs(`/preview/chat/${rootChatId}/ws?device=guest-mac`, guestTok);

    // Delete with ?reason=chat_deleted&purgeRoom=1.
    const delRes = await api(
      "DELETE",
      `/org/${orgId}/shares/${rootChatId}?reason=chat_deleted&purgeRoom=1`,
      ownerTok
    );
    expect(delRes.status).toBe(200);

    // OrgRoom WS broadcasts share_remove with reason: "chat_deleted" and all childChatIds.
    await expect
      .poll(() =>
        guestOrgWs.messages.find((m) => m.type === "share_remove" && m.chatId === rootChatId)
      )
      .toBeDefined();
    const removeEvt = guestOrgWs.messages.find(
      (m) => m.type === "share_remove" && m.chatId === rootChatId
    ) as { type: string; chatId: string; reason: string; childChatIds: string[]; aclVersion: number };
    expect(removeEvt.reason).toBe("chat_deleted");
    expect(new Set(removeEvt.childChatIds)).toEqual(new Set([childA, childB, grandChild]));

    // notifications_sync emitted for root AND every child.
    await expect
      .poll(() => {
        const cleared = new Set(
          guestOrgWs.messages
            .filter((m) => m.type === "notifications_sync" && typeof m.clearedChatId === "string")
            .map((m) => m.clearedChatId as string)
        );
        return [rootChatId, childA, childB, grandChild].every((id) => cleared.has(id));
      })
      .toBe(true);

    // Guest ChatRoom WSs (root & child) and Owner ChatRoom WS (via /purge) close with 4403 "chat_deleted".
    expect(await guestRootWs.waitForClosed()).toEqual({ code: 4403, reason: "chat_deleted" });
    expect(await guestChildWs.waitForClosed()).toEqual({ code: 4403, reason: "chat_deleted" });
    expect(await ownerRootWs.waitForClosed()).toEqual({ code: 4403, reason: "chat_deleted" });
    expect(await guestPreviewWs.waitForClosed()).toEqual({ code: 4403, reason: "chat_deleted" });

    // All ChatRooms (root + children) are hard-purged (410 Gone and only purge_marker table remains).
    for (const cid of [rootChatId, childA, childB, grandChild]) {
      expect((await api("GET", `/chat2/${cid}/stats`, ownerTok)).status).toBe(410);
      expect(await sqlTables(chatStub(cid))).toEqual(["purge_marker"]);
    }

    // OrgRoom tables have ZERO leftover live shares, share_children, share_members, pending decisions, notifications, visits, or active grants.
    const leftovers = await runInDurableObject(orgStub(orgId), (_i, state) => {
      const sql = state.storage.sql;
      return {
        liveShares: sql.exec("SELECT chat_id FROM shares WHERE deleted_at IS NULL").toArray().length,
        children: sql.exec("SELECT child_chat_id FROM share_children").toArray().length,
        members: sql.exec("SELECT user_id FROM share_members").toArray().length,
        decisions: sql.exec("SELECT decision_id FROM org_pending_decisions").toArray().length,
        notifications: sql.exec("SELECT id FROM org_notifications").toArray().length,
        visits: sql.exec("SELECT chat_id FROM org_chat_visits").toArray().length,
        liveGrants: sql.exec("SELECT id FROM control_grants WHERE status IN ('pending', 'approved')").toArray().length,
        expiredReason: (
          sql.exec("SELECT expire_reason FROM control_grants WHERE chat_id = ?", rootChatId).toArray()[0] as
            | { expire_reason: string }
            | undefined
        )?.expire_reason
      };
    });
    expect(leftovers).toEqual({
      liveShares: 0,
      children: 0,
      members: 0,
      decisions: 0,
      notifications: 0,
      visits: 0,
      liveGrants: 0,
      expiredReason: "share_deleted"
    });

    guestOrgWs.ws.close();
  });

  it("supports default unshared DELETE (access_revoked without purging room) and JSON body options on DELETE /shares/:chatId", async () => {
    const orgId = newId("org_unsh");
    const ownerId = newUserId("owner");
    const guestId = newUserId("guest");
    const chatUnshared = newId("chat_unsh");
    const chatBodyDel = newId("chat_bodydel");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: guestId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const guestTok = bearerOf(guestId, orgId);

    // 1. Default unshare: kicks guest with access_revoked, leaves ChatRoom intact for owner.
    expect((await api("GET", `/chat2/${chatUnshared}/stats`, ownerTok)).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatUnshared}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "mac-1",
          members: [{ userId: guestId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    const guestWs1 = await connectChatWs(chatUnshared, guestTok, "guest-mac");
    const unshRes = await api("DELETE", `/org/${orgId}/shares/${chatUnshared}`, ownerTok);
    expect(unshRes.status).toBe(200);
    expect(await guestWs1.waitForClosed()).toEqual({ code: 4403, reason: "access_revoked" });
    expect((await api("GET", `/chat2/${chatUnshared}/stats`, ownerTok)).status).toBe(200);

    // 2. JSON body { reason: "chat_deleted", purgeRoom: true } kicks guest with chat_deleted AND purges room.
    expect((await api("GET", `/chat2/${chatBodyDel}/stats`, ownerTok)).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatBodyDel}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "mac-1",
          members: [{ userId: guestId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    const guestWs2 = await connectChatWs(chatBodyDel, guestTok, "guest-mac");
    const bodyDelRes = await api("DELETE", `/org/${orgId}/shares/${chatBodyDel}`, ownerTok, {
      reason: "chat_deleted",
      purgeRoom: true
    });
    expect(bodyDelRes.status).toBe(200);
    expect(await guestWs2.waitForClosed()).toEqual({ code: 4403, reason: "chat_deleted" });
    expect((await api("GET", `/chat2/${chatBodyDel}/stats`, ownerTok)).status).toBe(410);
  });

  it("unregisters and purges a single child via DELETE /org/:orgId/shares/children/:childChatId without affecting root or siblings", async () => {
    const orgId = newId("org_chdel");
    const ownerId = newUserId("owner");
    const guestId = newUserId("guest");
    const rootChatId = newId("chat_root");
    const childKeep = newId("chat_keep");
    const childDrop = newId("chat_drop");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: guestId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const guestTok = bearerOf(guestId, orgId);

    for (const cid of [rootChatId, childKeep, childDrop]) {
      expect((await api("GET", `/chat2/${cid}/stats`, ownerTok)).status).toBe(200);
    }

    // Create root share and bump aclVersion > 1 to verify child ACL sync is never rejected as stale!
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${rootChatId}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "mac-1",
          title: "v1",
          members: [{ userId: guestId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${rootChatId}`, ownerTok, {
          title: "v2"
        })
      ).status
    ).toBe(200);
    expect(
      (await api("POST", `/org/${orgId}/shares/children`, ownerTok, { childChatId: childKeep, parentChatId: rootChatId }))
        .status
    ).toBe(200);
    expect(
      (await api("POST", `/org/${orgId}/shares/children`, ownerTok, { childChatId: childDrop, parentChatId: rootChatId }))
        .status
    ).toBe(200);

    // Seed notification & visit on childDrop.
    expect(
      (await api("POST", `/chat2/${childDrop}/comments`, ownerTok, { body: "Hi", mentions: [guestId] })).status
    ).toBe(200);
    expect((await api("PUT", `/org/${orgId}/visits/${childDrop}`, guestTok, { visitedAt: Date.now() })).status).toBe(200);

    const guestOrgWs = await connectOrgWs(guestTok, orgId, "guest-mac");
    const guestRootWs = await connectChatWs(rootChatId, guestTok, "guest-mac");
    const guestKeepWs = await connectChatWs(childKeep, guestTok, "guest-mac");
    const guestDropWs = await connectChatWs(childDrop, guestTok, "guest-mac");

    // Non-owner forbidden.
    expect((await api("DELETE", `/org/${orgId}/shares/children/${childDrop}`, guestTok)).status).toBe(403);

    // Owner deletes childDrop with chat_deleted + purgeRoom=1.
    const res = await api(
      "DELETE",
      `/org/${orgId}/shares/children/${childDrop}?reason=chat_deleted&purgeRoom=1`,
      ownerTok
    );
    expect(res.status).toBe(200);
    expect(await res.json()).toMatchObject({ ok: true, childChatId: childDrop, removedChatIds: [childDrop] });

    // Only childDrop guest WS closed with 4403 chat_deleted; root & sibling stay open!
    expect(await guestDropWs.waitForClosed()).toEqual({ code: 4403, reason: "chat_deleted" });
    expect(guestRootWs.getClosed()).toBeUndefined();
    expect(guestKeepWs.getClosed()).toBeUndefined();

    // notifications_sync cleared childDrop.
    await expect
      .poll(() =>
        guestOrgWs.messages.some((m) => m.type === "notifications_sync" && m.clearedChatId === childDrop)
      )
      .toBe(true);

    // childDrop is purged (410 Gone); root & childKeep stay live (200).
    expect((await api("GET", `/chat2/${childDrop}/stats`, ownerTok)).status).toBe(410);
    expect((await api("GET", `/chat2/${rootChatId}/stats`, guestTok)).status).toBe(200);
    expect((await api("GET", `/chat2/${childKeep}/stats`, guestTok)).status).toBe(200);

    guestOrgWs.ws.close();
    guestRootWs.socket.close();
    guestKeepWs.socket.close();
  });

  it("allows Org Admins to delete abandoned frozen shares and abandoned Org Cloud sessions while blocking active session deletion", async () => {
    const orgId = newId("org_adm");
    const adminId = newUserId("admin");
    const bobId = newUserId("bob");
    const charlieId = newUserId("charlie");
    const activeShareChat = newId("chat_act");
    const frozenShareChat = newId("chat_frz");
    const activeOcChat = newId("chat_oc_act");
    const abandonedOcChat = newId("chat_oc_abn");

    await seedOrg(orgId, [
      { userId: adminId, role: "admin" },
      { userId: bobId, role: "member" },
      { userId: charlieId, role: "member" }
    ]);
    const adminTok = bearerOf(adminId, orgId);
    const bobTok = bearerOf(bobId, orgId);
    const charlieTok = bearerOf(charlieId, orgId);

    // 1. Active vs Frozen local shares owned by Bob.
    expect((await api("GET", `/chat2/${activeShareChat}/stats`, bobTok)).status).toBe(200);
    expect((await api("GET", `/chat2/${frozenShareChat}/stats`, bobTok)).status).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${activeShareChat}`, bobTok, {
          hostKind: "local",
          hostDeviceId: "bob-mac",
          orgRole: "viewer"
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${frozenShareChat}`, bobTok, {
          hostKind: "local",
          hostDeviceId: "bob-mac",
          orgRole: "viewer",
          frozen: true
        })
      ).status
    ).toBe(200);

    // Neither admin nor non-admin can delete Bob's ACTIVE share.
    expect((await api("DELETE", `/org/${orgId}/shares/${activeShareChat}`, adminTok)).status).toBe(403);
    expect((await api("DELETE", `/org/${orgId}/shares/${activeShareChat}`, charlieTok)).status).toBe(403);

    // Non-admin CANNOT delete Bob's FROZEN share, but Org Admin CAN (and purge it!).
    expect((await api("DELETE", `/org/${orgId}/shares/${frozenShareChat}`, charlieTok)).status).toBe(403);
    const adminDelFrozen = await api(
      "DELETE",
      `/org/${orgId}/shares/${frozenShareChat}?reason=chat_deleted&purgeRoom=1`,
      adminTok
    );
    expect(adminDelFrozen.status).toBe(200);
    expect((await api("GET", `/org/${orgId}/shares/${frozenShareChat}`, adminTok)).status).toBe(404);
    expect((await api("GET", `/chat2/${frozenShareChat}/stats`, bobTok)).status).toBe(410);

    // 2. Org Cloud sessions: active vs abandoned (frozen share / needsAdmin).
    await runInDurableObject(orgCloudStub(orgId), (instance) => {
      const sql = (instance as unknown as { sql(): SqlStorage }).sql();
      ensureMeteringTables(sql);
      addCredits(sql, { at: Date.now(), credits: 500, reason: "seed" });
    });
    expect((await call("POST", `/cloud/org/${orgId}/enable`, `Bearer ${adminTok}`, {})).status).toBe(200);

    const createActive = await call("POST", `/cloud/org/${orgId}/sessions`, `Bearer ${bobTok}`, {
      chatId: activeOcChat,
      spaceId: "sp1",
      repo: REPO
    });
    expect(createActive.status).toBe(200);
    const activeDev = ((await createActive.json()) as { deviceId: string }).deviceId;
    const code1 = await enrollCodeFor(activeDev);
    const key1 = await runnerKey();
    expect((await enroll({ orgId, userId: bobId }, activeDev, code1, key1.publicKey)).status).toBe(200);
    await expect
      .poll(
        async () =>
          ((await (await call("GET", `/cloud/org/${orgId}/sessions`, `Bearer ${bobTok}`)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === activeOcChat)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");

    // Admin CANNOT delete Bob's active Org Cloud session.
    expect((await call("DELETE", `/cloud/org/${orgId}/sessions/${activeOcChat}`, `Bearer ${adminTok}`)).status).toBe(403);
    expect((await call("DELETE", `/cloud/org/${orgId}/sessions/${activeOcChat}`, `Bearer ${charlieTok}`)).status).toBe(403);

    // Create a second Org Cloud session and mark it abandoned (needsAdmin: true via reassignUserSessions(bob, null)).
    const createAbn = await call("POST", `/cloud/org/${orgId}/sessions`, `Bearer ${bobTok}`, {
      chatId: abandonedOcChat,
      spaceId: "sp1",
      repo: REPO
    });
    expect(createAbn.status).toBe(200);
    const abnDev = ((await createAbn.json()) as { deviceId: string }).deviceId;
    const code2 = await enrollCodeFor(abnDev);
    const key2 = await runnerKey();
    expect((await enroll({ orgId, userId: bobId }, abnDev, code2, key2.publicKey)).status).toBe(200);
    await expect
      .poll(
        async () =>
          ((await (await call("GET", `/cloud/org/${orgId}/sessions`, `Bearer ${bobTok}`)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === abandonedOcChat)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");

    // Put activeOcChat's share into frozen state (another abandoned condition) AND reassign abandonedOcChat to needsAdmin.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${activeOcChat}`, bobTok, {
          hostKind: "org_cloud",
          hostDeviceId: activeDev,
          orgRole: "viewer",
          frozen: true
        })
      ).status
    ).toBe(200);

    // Non-admin still cannot delete frozen Org Cloud session, but Org Admin CAN!
    expect((await call("DELETE", `/cloud/org/${orgId}/sessions/${activeOcChat}`, `Bearer ${charlieTok}`)).status).toBe(403);
    const delFrozenOc = await call("DELETE", `/cloud/org/${orgId}/sessions/${activeOcChat}`, `Bearer ${adminTok}`);
    expect(delFrozenOc.status).toBe(200);

    // Abandon abandonedOcChat via needsAdmin (no replacement admin) -> non-admin gets 403, Org Admin CAN delete!
    const freezeRes = await orgCloudStub(orgId).reassignUserSessions(bobId, null);
    expect(freezeRes.frozen).toBeGreaterThanOrEqual(1);
    expect((await call("DELETE", `/cloud/org/${orgId}/sessions/${abandonedOcChat}`, `Bearer ${charlieTok}`)).status).toBe(403);
    const delAbnOc = await call("DELETE", `/cloud/org/${orgId}/sessions/${abandonedOcChat}`, `Bearer ${adminTok}`);
    expect(delAbnOc.status).toBe(200);
  });

  it("marks purged user's local and personal_cloud shares deleted in AccountPurgeWorkflow while preserving transferred org_cloud shares", async () => {
    const orgId = newId("org_ap");
    const adminId = newUserId("admin");
    const doomedId = newUserId("doomed");
    const localChat = newId("chat_ap_loc");
    const localChild = newId("chat_ap_ch");
    const personalCloudChat = newId("chat_ap_pc");
    const orgCloudChat = newId("chat_ap_oc");
    const pcDevice = `cloud-${crypto.randomUUID().slice(0, 8)}`;

    await seedOrg(orgId, [
      { userId: adminId, role: "admin" },
      { userId: doomedId, role: "member" }
    ]);
    const adminTok = bearerOf(adminId, orgId);
    const doomedTok = bearerOf(doomedId, orgId);

    // Enable Org Cloud and create an Org Cloud session owned by doomedId.
    await runInDurableObject(orgCloudStub(orgId), (instance) => {
      const sql = (instance as unknown as { sql(): SqlStorage }).sql();
      ensureMeteringTables(sql);
      addCredits(sql, { at: Date.now(), credits: 500, reason: "seed" });
    });
    expect((await call("POST", `/cloud/org/${orgId}/enable`, `Bearer ${adminTok}`, {})).status).toBe(200);
    const ocRes = await call("POST", `/cloud/org/${orgId}/sessions`, `Bearer ${doomedTok}`, {
      chatId: orgCloudChat,
      spaceId: "sp1",
      repo: REPO
    });
    expect(ocRes.status).toBe(200);
    const ocDevice = ((await ocRes.json()) as { deviceId: string }).deviceId;
    const ocCode = await enrollCodeFor(ocDevice);
    const ocKey = await runnerKey();
    expect((await enroll({ orgId, userId: doomedId }, ocDevice, ocCode, ocKey.publicKey)).status).toBe(200);
    await expect
      .poll(
        async () =>
          ((await (await call("GET", `/cloud/org/${orgId}/sessions`, `Bearer ${doomedTok}`)).json()) as {
            sessions: { chatId: string; state: string }[];
          }).sessions.find((s) => s.chatId === orgCloudChat)?.state,
        { timeout: 15_000, interval: 50 }
      )
      .toBe("ready");

    // Seed ChatRooms and RegistryRoom for doomedId.
    for (const cid of [localChat, localChild, personalCloudChat, orgCloudChat]) {
      expect((await api("GET", `/chat2/${cid}/stats`, doomedTok)).status).toBe(200);
    }
    const regPush = await api("POST", `/registry/${orgId}/push?device=doomed-mac`, doomedTok, {
      batch: crypto.randomUUID(),
      ops: [localChat, localChild, personalCloudChat, orgCloudChat].map(
        (id): Op => ({
          kind: "chats",
          id,
          op: "upsert",
          hlc: nextHlc("doomed-mac"),
          set: { id, title: id }
        })
      )
    });
    expect(regPush.status).toBe(200);

    // Share all three root chats with adminId + register localChild under localChat.
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${localChat}`, doomedTok, {
          hostKind: "local",
          hostDeviceId: "doomed-mac",
          members: [{ userId: adminId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/children`, doomedTok, {
          childChatId: localChild,
          parentChatId: localChat
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${personalCloudChat}`, doomedTok, {
          hostKind: "personal_cloud",
          hostDeviceId: pcDevice,
          members: [{ userId: adminId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${orgCloudChat}`, doomedTok, {
          hostKind: "org_cloud",
          hostDeviceId: ocDevice,
          members: [{ userId: adminId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const adminOrgWs = await connectOrgWs(adminTok, orgId, "admin-mac");

    // Run AccountPurgeWorkflow directly (like admin deletion).
    const deletionId = `del_${crypto.randomUUID().replaceAll("-", "")}`;
    await using purges = await introspectWorkflow(env.ACCOUNT_PURGE);
    await env.ACCOUNT_PURGE.create({
      id: deletionId,
      params: { deletionId, userId: doomedId, orgIds: [orgId] }
    });
    const [wf] = await purges.get();
    await wf!.waitForStatus("complete");

    // Admin OrgRoom WS received share_remove (reason: "chat_deleted") for localChat & personalCloudChat.
    await expect
      .poll(() =>
        adminOrgWs.messages.some(
          (m) => m.type === "share_remove" && m.chatId === localChat && m.reason === "chat_deleted"
        )
      )
      .toBe(true);
    await expect
      .poll(() =>
        adminOrgWs.messages.some(
          (m) => m.type === "share_remove" && m.chatId === personalCloudChat && m.reason === "chat_deleted"
        )
      )
      .toBe(true);

    // No frozen ghosts in GET /org/:orgId/shares: local & personal_cloud are GONE, org_cloud transferred to admin!
    const sharesAfter = (await (await api("GET", `/org/${orgId}/shares`, adminTok)).json()) as {
      shares: ShareRecord[];
    };
    expect(sharesAfter.shares.find((s) => s.chatId === localChat)).toBeUndefined();
    expect(sharesAfter.shares.find((s) => s.chatId === personalCloudChat)).toBeUndefined();
    expect(sharesAfter.shares.find((s) => s.chatId === orgCloudChat)).toMatchObject({
      ownerUserId: adminId,
      frozen: false
    });

    // Local, child, and personal_cloud rooms are purged (410 Gone); org_cloud room survived under admin!
    expect((await api("GET", `/chat2/${localChat}/stats`, adminTok)).status).toBe(410);
    expect((await api("GET", `/chat2/${localChild}/stats`, adminTok)).status).toBe(410);
    expect((await api("GET", `/chat2/${personalCloudChat}/stats`, adminTok)).status).toBe(410);
    expect((await api("GET", `/chat2/${orgCloudChat}/stats`, adminTok)).status).toBe(200);

    // Clean up Org Cloud session.
    expect((await call("DELETE", `/cloud/org/${orgId}/sessions/${orgCloudChat}`, `Bearer ${adminTok}`)).status).toBe(200);
    adminOrgWs.ws.close();
  });

  it("propagates RegistryRoom chat archive/unarchive/delete transitions to OrgRoom and logs exact /push-notify categories", async () => {
    const orgId = newId("org_reg");
    const ownerId = newUserId("owner");
    const guestId = newUserId("guest");
    const sharedChat = newId("chat_reg_sh");
    const sharedChild = newId("chat_reg_ch");
    const unsharedChat = newId("chat_reg_un");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: guestId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const guestTok = bearerOf(guestId, orgId);

    for (const cid of [sharedChat, sharedChild]) {
      expect((await api("GET", `/chat2/${cid}/stats`, ownerTok)).status).toBe(200);
    }
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${sharedChat}`, ownerTok, {
          hostKind: "local",
          hostDeviceId: "owner-mac",
          title: "Registry Propagated",
          members: [{ userId: guestId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/children`, ownerTok, {
          childChatId: sharedChild,
          parentChatId: sharedChat
        })
      ).status
    ).toBe(200);

    // 1. Seed initial chats via HTTP /registry/:orgId/push (unshared + shared + child).
    expect(
      (
        await api("POST", `/registry/${orgId}/push?device=owner-mac`, ownerTok, {
          batch: crypto.randomUUID(),
          ops: [
            { kind: "chats", id: sharedChat, op: "upsert", hlc: nextHlc("owner-mac"), set: { id: sharedChat, title: "S", archived: false } },
            { kind: "chats", id: sharedChild, op: "upsert", hlc: nextHlc("owner-mac"), set: { id: sharedChild, title: "C" } },
            { kind: "chats", id: unsharedChat, op: "upsert", hlc: nextHlc("owner-mac"), set: { id: unsharedChat, title: "U" } }
          ]
        })
      ).status
    ).toBe(200);

    // Archiving & deleting an UNSHARED chat succeeds cleanly with no error.
    expect(
      (
        await api("POST", `/registry/${orgId}/push?device=owner-mac`, ownerTok, {
          batch: crypto.randomUUID(),
          ops: [{ kind: "chats", id: unsharedChat, op: "update", hlc: nextHlc("owner-mac"), set: { archived: true } }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/registry/${orgId}/push?device=owner-mac`, ownerTok, {
          batch: crypto.randomUUID(),
          ops: [{ kind: "chats", id: unsharedChat, op: "delete", hlc: nextHlc("owner-mac") }]
        })
      ).status
    ).toBe(200);

    // 2. Archive sharedChat via RegistryRoom HTTP push -> propagates to OrgRoom & ChatRoom!
    const guestOrgWs = await connectOrgWs(guestTok, orgId, "guest-mac");
    const guestChatWs = await connectChatWs(sharedChat, guestTok, "guest-mac");

    const archPushRes = await api("POST", `/registry/${orgId}/push?device=owner-mac`, ownerTok, {
      batch: crypto.randomUUID(),
      ops: [{ kind: "chats", id: sharedChat, op: "update", hlc: nextHlc("owner-mac"), set: { archived: true } }]
    });
    expect(archPushRes.status).toBe(200);
    expect(await archPushRes.json()).toMatchObject({ applied: 1 });

    await expect
      .poll(async () => {
        const res = await api("GET", `/org/${orgId}/shares/${sharedChat}`, guestTok);
        if (!res.ok) return false;
        return ((await res.json()) as { share: ShareRecord }).share.archived;
      })
      .toBe(true);
    const archivedState = await guestChatWs.nextOf(FRAME.state);
    expect(archivedState.header.frozen).toBe(true);

    // Idempotent second internal archive call does not bump aclVersion.
    const aclBeforeIdemp = ((await (await api("GET", `/org/${orgId}/shares/${sharedChat}`, ownerTok)).json()) as {
      share: ShareRecord;
    }).share.aclVersion;
    const idempRes = await orgStub(orgId).fetch("https://org/internal/chat-archived", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: ownerId, [AUTH_ORG_HEADER]: orgId, "content-type": "application/json" },
      body: JSON.stringify({ chatId: sharedChat, archived: true })
    });
    expect(idempRes.status).toBe(200);
    expect(await idempRes.json()).toMatchObject({ ok: true, handled: false, archived: true });
    const aclAfterIdemp = ((await (await api("GET", `/org/${orgId}/shares/${sharedChat}`, ownerTok)).json()) as {
      share: ShareRecord;
    }).share.aclVersion;
    expect(aclAfterIdemp).toBe(aclBeforeIdemp);

    // 3. Unarchive sharedChat via RegistryRoom WebSocket push!
    const regWsRes = await SELF.fetch(`https://edge.test/registry/${orgId}/ws?device=owner-mac`, {
      headers: { authorization: `Bearer ${ownerTok}`, upgrade: "websocket" }
    });
    expect(regWsRes.status).toBe(101);
    const regWs = regWsRes.webSocket!;
    regWs.accept();
    const regFrames: Array<Record<string, unknown>> = [];
    regWs.addEventListener("message", (event) => {
      if (typeof event.data === "string") regFrames.push(JSON.parse(event.data) as Record<string, unknown>);
    });
    regWs.send(JSON.stringify({ t: "hello", cursor: 0, device: "owner-mac" }));
    await expect.poll(() => regFrames.some((f) => f.t === "state")).toBe(true);

    const unarchBatch = crypto.randomUUID();
    regWs.send(
      JSON.stringify({
        t: "push",
        batch: unarchBatch,
        ops: [{ kind: "chats", id: sharedChat, op: "update", hlc: nextHlc("owner-mac"), set: { archived: false } }]
      })
    );
    await expect.poll(() => regFrames.some((f) => f.t === "ack" && f.batch === unarchBatch)).toBe(true);

    await expect
      .poll(async () => {
        const res = await api("GET", `/org/${orgId}/shares/${sharedChat}`, guestTok);
        if (!res.ok) return true;
        return ((await res.json()) as { share: ShareRecord }).share.archived;
      })
      .toBe(false);
    const unarchState = await guestChatWs.nextOf(FRAME.state);
    expect(unarchState.header.frozen).toBe(false);

    // 4. Delete sharedChild via RegistryRoom push -> unregisters & purges child, keeping root alive!
    const guestChildWs = await connectChatWs(sharedChild, guestTok, "guest-mac");
    expect(
      (
        await api("POST", `/registry/${orgId}/push?device=owner-mac`, ownerTok, {
          batch: crypto.randomUUID(),
          ops: [{ kind: "chats", id: sharedChild, op: "delete", hlc: nextHlc("owner-mac") }]
        })
      ).status
    ).toBe(200);
    expect(await guestChildWs.waitForClosed()).toEqual({ code: 4403, reason: "chat_deleted" });
    await expect.poll(async () => (await api("GET", `/chat2/${sharedChild}/stats`, ownerTok)).status).toBe(410);
    expect((await api("GET", `/org/${orgId}/shares/${sharedChat}`, guestTok)).status).toBe(200);

    // 5. Delete sharedChat via RegistryRoom push -> deletes share, kicks guest with chat_deleted, purges ChatRoom!
    expect(
      (
        await api("POST", `/registry/${orgId}/push?device=owner-mac`, ownerTok, {
          batch: crypto.randomUUID(),
          ops: [{ kind: "chats", id: sharedChat, op: "delete", hlc: nextHlc("owner-mac") }]
        })
      ).status
    ).toBe(200);
    expect(await guestChatWs.waitForClosed()).toEqual({ code: 4403, reason: "chat_deleted" });
    await expect.poll(async () => (await api("GET", `/org/${orgId}/shares/${sharedChat}`, ownerTok)).status).toBe(404);
    await expect.poll(async () => (await api("GET", `/chat2/${sharedChat}/stats`, ownerTok)).status).toBe(410);

    // 6. RegistryRoom /push-notify logs review_request and pending_decision accurately (not collapsed into share_invited).
    const regStub = env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${orgId}/${guestId}`));
    expect(
      (
        await regStub.fetch("https://registry/push-target?device=ios-guest", {
          method: "POST",
          headers: { [AUTH_USER_HEADER]: guestId },
          body: JSON.stringify({ token: "cd".repeat(32), environment: "production" })
        })
      ).status
    ).toBe(200);

    await runInDurableObject(regStub, async (instance) => {
      const target = instance as unknown as { env: Env };
      const origEnv = target.env;
      target.env = {
        ...origEnv,
        APNS_KEY_P8: "not-a-real-key",
        APNS_KEY_ID: "TESTKEY123"
      };
      try {
        for (const category of ["share_invited", "mention", "review_request", "pending_decision"] as const) {
          const res = await instance.fetch(
            new Request("https://registry/push-notify", {
              method: "POST",
              headers: { [AUTH_USER_HEADER]: guestId, "content-type": "application/json" },
              body: JSON.stringify({
                chatId: `chat_${category}`,
                category,
                collapseId: `chat_${category}`,
                payload: { aps: { alert: { title: "Test", body: category } } }
              })
            })
          );
          expect(res.status).toBe(200);
        }
      } finally {
        target.env = origEnv;
      }
    });

    const regStats = (await (
      await regStub.fetch("https://registry/stats", { headers: { [AUTH_USER_HEADER]: guestId } })
    ).json()) as { pushLog: Array<{ chatId: string; category: string; device: string }> };
    expect(regStats.pushLog.map((e) => [e.chatId, e.category])).toEqual([
      ["chat_share_invited", "share_invited"],
      ["chat_mention", "mention"],
      ["chat_review_request", "review_request"],
      ["chat_pending_decision", "pending_decision"]
    ]);

    regWs.close();
    guestOrgWs.ws.close();
  });
});
