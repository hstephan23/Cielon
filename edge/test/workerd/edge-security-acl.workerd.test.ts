import { env, introspectWorkflow, runInDurableObject, SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import {
  SHA256_HEADER,
  attachmentKey,
  sharedAttachmentKey,
  sharedSidecarKey,
  sidecarKey
} from "../../src/attachment-blobs";
import { decodeFrame, encodeFrame, FRAME, type Frame } from "../../src/chat-frames";
import { appendRow, getMeta, setMeta } from "../../src/chat-log";
import { orgCloudAccountName } from "../../src/cloud/policy";
import { decodeDeviceFrame, encodeDeviceFrame, type DeviceFrameHeader } from "../../src/device-room";
import {
  AUTH_ORG_HEADER,
  AUTH_USER_HEADER,
  RUNNER_DEVICE_HEADER,
  RUNNER_EPOCH_HEADER,
  type Env
} from "../../src/env";
import { orgRoomName } from "../../src/org-policies";
import { RUNNER_DROP_PATH } from "../../src/runner-revocation";
import {
  MAX_LIVE_CHALLENGES,
  MAX_LIVE_CHALLENGES_PER_CLIENT,
  signWorkOsPayload
} from "../../src/user-directory";
import { evictDo } from "./chaos";
import {
  REPO,
  call,
  enroll,
  enrollCodeFor,
  readySession,
  runnerKey,
  runnerToken,
  seedDriverHost
} from "./cloud-helpers";
import worker from "./fixture";

const SECRET = "workos_whsec_test";
const enc = new TextEncoder();
const dec = new TextDecoder();

const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 12)}`;
const newUserId = (label: string) => newId(`user_${label}`);
const bearerOf = (userId: string, orgId?: string) => (orgId ? `${userId}@${orgId}` : userId);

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

const connectChatWs = async (
  chatId: string,
  token: string,
  device?: string,
  opts: { skipHello?: boolean; hostDevice?: string } = {}
) => {
  const devQ = device !== undefined ? `device=${encodeURIComponent(device)}&` : "";
  const hostQ = opts.hostDevice ? `&hostDevice=${encodeURIComponent(opts.hostDevice)}` : "";
  const res = await SELF.fetch(
    `https://edge.test/chat2/${encodeURIComponent(chatId)}/ws?${devQ}chatId=${encodeURIComponent(chatId)}${hostQ}`,
    {
      headers: {
        authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
        upgrade: "websocket"
      }
    }
  );
  if (res.status !== 101) {
    await res.body?.cancel();
    return { status: res.status };
  }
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
    socket.send(
      encoded.buffer.slice(encoded.byteOffset, encoded.byteOffset + encoded.byteLength) as ArrayBuffer
    );
  };
  const nextOf = async (type: Frame["type"], timeoutMs = 2500): Promise<Frame> => {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const idx = frames.findIndex((f) => f.type === type);
      if (idx >= 0) return frames.splice(idx, 1)[0]!;
      if (closed) {
        throw new Error(`socket closed (${closed.code}: ${closed.reason}) before frame 0x${type.toString(16)}`);
      }
      const left = deadline - Date.now();
      if (left <= 0) {
        throw new Error(`timed out waiting for frame 0x${type.toString(16)} (seen: ${frames.map((f) => f.type).join(",")})`);
      }
      await new Promise<void>((resolve) => {
        const t = setTimeout(resolve, Math.min(left, 50));
        waiters.push(() => {
          clearTimeout(t);
          resolve();
        });
      });
    }
  };
  let stateFrame: Frame | undefined;
  if (!opts.skipHello) {
    sendFrame(FRAME.hello, { cursor: 0, ...(device !== undefined ? { device } : {}) });
    stateFrame = await nextOf(FRAME.state);
  }
  return {
    status: 101 as const,
    socket,
    state: stateFrame,
    frames,
    sendFrame,
    nextOf,
    getClosed: () => closed,
    close: () => {
      try {
        socket.close();
      } catch {
      }
    }
  };
};

describe("1. Cross-org ChatRoom ACL protection & OrgRoom fail-closed membership", () => {
  it("never lets caller token orgId override persisted aclState.orgId or wipe acl_members/frozen across eviction", async () => {
    const orgA = newId("org_a");
    const orgB = newId("org_b");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_xorg");

    await seedOrg(orgA, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    await seedOrg(orgB, [{ userId: ownerId, role: "admin" }]);

    const ownerA = bearerOf(ownerId, orgA);
    const ownerB = bearerOf(ownerId, orgB);
    const ownerNoOrg = bearerOf(ownerId);
    const viewerA = bearerOf(viewerId, orgA);

    const init = await connectChatWs(chatId, ownerA, "host-mac");
    expect(init.status).toBe(101);
    init.close!();

    const sharePutRes = await api("PUT", `/org/${orgA}/shares/${chatId}`, ownerA, {
      hostDeviceId: "host-mac",
      hostKind: "local",
      title: "Org A secret",
      orgRole: "none",
      members: [{ userId: viewerId, role: "viewer" }]
    });
    expect(sharePutRes.status).toBe(200);
    await sharePutRes.body?.cancel();

    // Freeze the share in Org A via revoking owner or setting frozen=1 directly.
    const orgAStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgA)));
    await orgAStub.onMemberRevoked(ownerId);

    const getChatStub = () => env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    await evictDo(getChatStub());

    // Cross-org WS upgrade & HTTP calls with owner@orgB MUST be rejected 403 and NEVER wipe Org A ACL!
    const crossWs = await connectChatWs(chatId, ownerB, "host-mac");
    expect(crossWs.status).toBe(403);
    const crossHttp = await api("GET", `/chat2/${chatId}/stats`, ownerB);
    expect(crossHttp.status).toBe(403);
    await crossHttp.body?.cancel();

    // Even a token with no orgId MUST still honor Org A's revoked/frozen state (effectiveOrgId = aclState.orgId).
    const noOrgWs = await connectChatWs(chatId, ownerNoOrg, "host-mac");
    expect(noOrgWs.status).toBe(403);

    // Verify persisted ACL state & acl_members were NOT wiped or unfrozen!
    const persisted = await runInDurableObject(getChatStub(), (_instance, state) => {
      const aclRaw = getMeta(state.storage.sql, "aclState");
      const members = state.storage.sql
        .exec<{ user_id: string; role: string }>("SELECT user_id, role FROM acl_members")
        .toArray();
      return {
        acl: aclRaw ? (JSON.parse(aclRaw) as Record<string, unknown>) : null,
        members
      };
    });
    expect(persisted.acl).toMatchObject({
      orgId: orgA,
      frozen: true,
      deleted: false
    });
    expect(persisted.members).toEqual([{ user_id: viewerId, role: "viewer" }]);

    // Viewer in Org A still sees the frozen share intact (read-only).
    const viewerStats = await api("GET", `/chat2/${chatId}/stats`, viewerA);
    expect(viewerStats.status).toBe(200);
    await viewerStats.body?.cancel();
  });

  it("OrgRoom fails closed on UserDirectory RPC errors and denies unrecorded outsiders when anyMembersRecorded is false", async () => {
    const orgRecorded = newId("org_rpc");
    const ownerId = newUserId("owner");
    const memberId = newUserId("member");
    const chatId = newId("chat_rpc");

    await seedOrg(orgRecorded, [
      { userId: ownerId, role: "admin" },
      { userId: memberId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgRecorded);

    expect(
      (
        await api("PUT", `/org/${orgRecorded}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "host-mac",
          hostKind: "local",
          orgRole: "viewer",
          members: [{ userId: memberId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    // 1. UserDirectory RPC error MUST fail closed (active: false -> access: null & authorizeCommand denied).
    const orgStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgRecorded)));
    const rpcFailOutcome = await runInDurableObject(orgStub, async (instance) => {
      const room = instance as unknown as {
        env: Env;
        resolveChatAccessDetail: (c: string, u: string) => Promise<{ shareExists: boolean; access: unknown }>;
        authorizeCommandDispatch: (i: {
          chatId: string;
          orgId: string;
          userId: string;
          commandId: string;
          phase: "check";
        }) => Promise<{ allowed: boolean; statusCode: number; reason?: string }>;
      };
      const origEnv = room.env;
      const brokenDir = new Proxy(origEnv.USER_DIRECTORY!, {
        get(target, prop, receiver) {
          if (prop === "get") {
            return () => ({
              orgMembershipStatus: async () => {
                throw new Error("simulated UserDirectory outage");
              }
            });
          }
          const v = Reflect.get(target, prop, receiver);
          return typeof v === "function" ? v.bind(target) : v;
        }
      });
      room.env = new Proxy(origEnv, {
        get(target, prop, receiver) {
          if (prop === "USER_DIRECTORY") return brokenDir;
          return Reflect.get(target, prop, receiver);
        }
      });
      try {
        const ownerDetail = await room.resolveChatAccessDetail(chatId, ownerId);
        const memberDetail = await room.resolveChatAccessDetail(chatId, memberId);
        const authCheck = await room.authorizeCommandDispatch({
          chatId,
          orgId: orgRecorded,
          userId: ownerId,
          commandId: "cmd_rpc_down",
          phase: "check"
        });
        return { ownerDetail, memberDetail, authCheck };
      } finally {
        room.env = origEnv;
      }
    });
    expect(rpcFailOutcome.ownerDetail.access).toBeNull();
    expect(rpcFailOutcome.memberDetail.access).toBeNull();
    expect(rpcFailOutcome.authCheck).toMatchObject({
      allowed: false,
      statusCode: 403,
      reason: "membership_revoked"
    });

    // 2. When anyMembersRecorded === false, unrecorded outsiders CANNOT access whole-org shares!
    const orgUnrecorded = newId("org_unrec");
    const devOwner = newUserId("devowner");
    const outsider = newUserId("outsider");
    const unrecChat = newId("chat_unrec");

    expect(
      (
        await api("PUT", `/org/${orgUnrecorded}/shares/${unrecChat}`, bearerOf(devOwner, orgUnrecorded), {
          hostDeviceId: "host-dev",
          hostKind: "local",
          orgRole: "viewer"
        })
      ).status
    ).toBe(200);

    const unrecStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgUnrecorded)));
    const outsiderDetail = await unrecStub.resolveChatAccessDetail(unrecChat, outsider);
    expect(outsiderDetail.shareExists).toBe(true);
    expect(outsiderDetail.access).toBeNull();

    // Outsider HTTP / WS access to ChatRoom is rejected 403.
    expect((await api("GET", `/chat2/${unrecChat}/stats`, bearerOf(outsider, orgUnrecorded))).status).toBe(403);

    // Non-dev AUTH_MODE fails closed even for share owner when anyMembersRecorded === false.
    const prodResult = await runInDurableObject(unrecStub, async (instance) => {
      const room = instance as unknown as {
        env: Env;
        resolveChatAccessDetail: (c: string, u: string) => Promise<{ access: unknown }>;
      };
      const origEnv = room.env;
      room.env = { ...origEnv, AUTH_MODE: "workos" };
      try {
        return await room.resolveChatAccessDetail(unrecChat, devOwner);
      } finally {
        room.env = origEnv;
      }
    });
    expect(prodResult.access).toBeNull();
  });
});

describe("2. Cloud Runner control-plane boundary & HTTP revocation", () => {
  it("blocks runner JWTs from chat2 control-plane mutations while preserving runner sync and authorize-command", async () => {
    const orgId = newId("org_rb");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);

    const cloud = await readySession({ userId: ownerId, orgId });
    const runnerTok = await runnerToken({ userId: ownerId, orgId }, cloud.deviceId, cloud.key);
    const chatId = cloud.chatId;

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: cloud.deviceId,
          spaceId: cloud.spaceId,
          supportsControlGrants: true,
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    // Seed a comment, proposal, and control grant as human users.
    const cmtRes = await api("POST", `/chat2/${chatId}/comments`, viewerTok, { body: "Human note" });
    expect(cmtRes.status).toBe(200);
    const commentId = ((await cmtRes.json()) as { comment: { id: string } }).comment.id;

    const propRes = await api("POST", `/chat2/${chatId}/proposals`, viewerTok, {
      title: "Fix bug",
      rationale: "Needs patch",
      changes: [{ id: "c1", kind: "note", content: "patch" }]
    });
    expect(propRes.status).toBe(201);
    const proposalId = ((await propRes.json()) as { proposal: { id: string } }).proposal.id;

    const grantRes = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, { scope: "one_turn" });
    expect(grantRes.status).toBe(201);
    const grantId = ((await grantRes.json()) as { grant: { id: string } }).grant.id;

    // ALL control-plane mutations MUST be refused (403) for runner JWTs!
    const forbiddenCalls: Array<[string, string, unknown?]> = [
      ["PATCH", `/chat2/${chatId}/control-grants/${grantId}`, { action: "approve" }],
      ["POST", `/chat2/${chatId}/control-grants`, { scope: "session" }],
      ["POST", `/chat2/${chatId}/reset`, {}],
      ["POST", `/chat2/${chatId}/purge`, {}],
      ["POST", `/chat2/${chatId}/proposals`, { title: "t", rationale: "r", changes: [] }],
      ["PATCH", `/chat2/${chatId}/proposals/${proposalId}`, { action: "accept" }],
      ["POST", `/chat2/${chatId}/comments`, { body: "spoofed comment" }],
      ["PATCH", `/chat2/${chatId}/comments/${commentId}`, { body: "edited by runner" }],
      ["DELETE", `/chat2/${chatId}/comments/${commentId}`],
      ["POST", `/chat2/${chatId}/comments/${commentId}/request-review`, {}],
      ["POST", `/chat2/${chatId}/reactions`, { messageId: "m1", emoji: "👍" }],
      ["DELETE", `/chat2/${chatId}/reactions`, { messageId: "m1", emoji: "👍" }],
      ["POST", `/chat2/${chatId}/command-authors`, { commandId: "cmd_run_spoof" }],
      ["POST", `/chat2/${chatId}/mentions`, { messageId: "m1", mentions: [viewerId] }]
    ];
    for (const [method, path, body] of forbiddenCalls) {
      const res = await api(method, path, runnerTok, body);
      expect(res.status, `runner ${method} ${path}`).toBe(403);
      await res.body?.cancel();
    }

    // Defense-in-depth: direct ChatRoom DO fetch with RUNNER_DEVICE_HEADER also blocks purge/reset/control-plane!
    const chatStub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    for (const [method, path, body] of [
      ["POST", "/purge", {}],
      ["POST", "/reset", {}],
      ["PATCH", `/control-grants/${grantId}`, { action: "approve" }],
      ["PATCH", `/proposals/${proposalId}`, { action: "accept" }],
      ["POST", "/comments", { body: "direct runner comment" }],
      ["DELETE", `/comments/${commentId}`]
    ] as Array<[string, string, unknown?]>) {
      const res = await chatStub.fetch(`https://chat${path}?chatId=${chatId}`, {
        method,
        headers: {
          [AUTH_USER_HEADER]: ownerId,
          [AUTH_ORG_HEADER]: orgId,
          [RUNNER_DEVICE_HEADER]: cloud.deviceId,
          "content-type": "application/json"
        },
        ...(body !== undefined ? { body: JSON.stringify(body) } : {})
      });
      expect(res.status, `DO direct runner ${method} ${path}`).toBe(403);
      await res.body?.cancel();
    }

    // Legitimate runner sync routes MUST keep working!
    const postRow = await SELF.fetch(
      `https://edge.test/chat2/${chatId}/rows?device=${cloud.deviceId}&batchId=b_runner_1`,
      {
        method: "POST",
        headers: { authorization: `Bearer ${runnerTok}` },
        body: new Uint8Array([1, 2, 3, 4])
      }
    );
    expect(postRow.status).toBe(200);
    await postRow.body?.cancel();

    expect((await api("GET", `/chat2/${chatId}/rows?after=0`, runnerTok)).status).toBe(200);
    expect((await api("GET", `/chat2/${chatId}/stats`, runnerTok)).status).toBe(200);

    const postCkpt = await SELF.fetch(`https://edge.test/chat2/${chatId}/checkpoint?seqCovered=1`, {
      method: "POST",
      headers: { authorization: `Bearer ${runnerTok}`, "x-chat2-frontier": "AQ==" },
      body: new Uint8Array(64).fill(0x5a)
    });
    expect(postCkpt.status).toBe(200);
    await postCkpt.body?.cancel();
    expect((await api("GET", `/chat2/${chatId}/checkpoint`, runnerTok)).status).toBe(200);

    const putTail = await SELF.fetch(`https://edge.test/chat2/${chatId}/tail`, {
      method: "PUT",
      headers: { authorization: `Bearer ${runnerTok}`, "content-type": "application/json" },
      body: JSON.stringify({ tail: true })
    });
    expect(putTail.status).toBe(200);
    await putTail.body?.cancel();

    const putDiff = await SELF.fetch(`https://edge.test/chat2/${chatId}/diff`, {
      method: "PUT",
      headers: { authorization: `Bearer ${runnerTok}`, "content-type": "application/json" },
      body: JSON.stringify({ diff: true })
    });
    expect(putDiff.status).toBe(200);
    await putDiff.body?.cancel();

    // Runner authorize-command still works cleanly.
    const authCmd = await api("POST", `/chat2/${chatId}/control-grants/authorize-command`, runnerTok, {
      commandId: "cmd_check_1",
      userId: ownerId,
      phase: "check"
    });
    expect(authCmd.status).toBe(200);
    expect(((await authCmd.json()) as { allowed: boolean }).allowed).toBe(true);

    // Runner WS sync works, while WS commentPost & driverCmd are rejected with FRAME.error forbidden.
    const runnerWs = await connectChatWs(chatId, runnerTok, cloud.deviceId);
    expect(runnerWs.status).toBe(101);
    runnerWs.sendFrame!(FRAME.commentPost, { body: "runner ws comment" });
    const cmtErr = await runnerWs.nextOf!(FRAME.error);
    expect(cmtErr.header.code).toBe("forbidden");
    runnerWs.sendFrame!(FRAME.driverCmd, { commandId: "cmd_ws_runner" });
    const cmdErr = await runnerWs.nextOf!(FRAME.error);
    expect(cmdErr.header.code).toBe("forbidden");
    runnerWs.close!();
  });

  it("enforces runner revocation on HTTP routes in both ChatRoom and DeviceRoom across eviction", async () => {
    const ownerId = newUserId("owner");
    const runnerDev = `cloud-${newId("rev")}`;
    const chatId = newId("chat_rev");
    const deviceId = newId("dev_rev");

    const getChatStub = () => env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    const getDeviceStub = () => env.DEVICE_ROOMS.get(env.DEVICE_ROOMS.idFromName(`d2/${deviceId}`));

    // Claim rooms as owner.
    expect(
      (await getChatStub().fetch("https://chat/claim-owner", { method: "POST", headers: { [AUTH_USER_HEADER]: ownerId } }))
        .status
    ).toBe(204);
    expect(
      (await getDeviceStub().fetch("https://device/claim", { method: "POST", headers: { [AUTH_USER_HEADER]: ownerId } }))
        .status
    ).toBe(200);

    // Drop runner at epoch 5 on both rooms, then evict both DOs to confirm persistence!
    for (const [getStub, host] of [
      [getChatStub, "https://chat"],
      [getDeviceStub, "https://device"]
    ] as const) {
      const stub = getStub();
      const dropRes = await stub.fetch(`${host}${RUNNER_DROP_PATH}`, {
        method: "POST",
        headers: { [AUTH_USER_HEADER]: ownerId, "content-type": "application/json" },
        body: JSON.stringify({ device: runnerDev, epoch: 5 })
      });
      expect(dropRes.status).toBe(200);
      await dropRes.body?.cancel();
      await evictDo(stub);
    }

    const chatStub = getChatStub();
    const deviceStub = getDeviceStub();

    const staleHeaders = {
      [AUTH_USER_HEADER]: ownerId,
      [RUNNER_DEVICE_HEADER]: runnerDev,
      [RUNNER_EPOCH_HEADER]: "4"
    };
    const freshHeaders = {
      [AUTH_USER_HEADER]: ownerId,
      [RUNNER_DEVICE_HEADER]: runnerDev,
      [RUNNER_EPOCH_HEADER]: "5"
    };

    // Stale runner epoch MUST be rejected (403) on ALL ChatRoom HTTP routes (not just /ws)!
    for (const [method, path, body] of [
      ["GET", `/stats?chatId=${chatId}`],
      ["GET", `/rows?after=0&chatId=${chatId}`],
      ["POST", `/rows?device=${runnerDev}&batchId=b1&chatId=${chatId}`, new Uint8Array([1])],
      ["POST", `/checkpoint?seqCovered=0&chatId=${chatId}`, new Uint8Array([1])],
      ["PUT", `/tail?chatId=${chatId}`, JSON.stringify({ t: 1 })],
      ["PUT", `/diff?chatId=${chatId}`, JSON.stringify({ d: 1 })]
    ] as Array<[string, string, BodyInit?]>) {
      const res = await chatStub.fetch(`https://chat${path}`, {
        method,
        headers: staleHeaders,
        ...(body !== undefined ? { body } : {})
      });
      expect(res.status, `stale chat ${method} ${path}`).toBe(403);
      await res.body?.cancel();
    }
    // Fresh runner epoch succeeds!
    const freshChatStats = await chatStub.fetch(`https://chat/stats?chatId=${chatId}`, { headers: freshHeaders });
    expect(freshChatStats.status).toBe(200);
    await freshChatStats.body?.cancel();

    // Stale runner epoch MUST be rejected (403) on ALL DeviceRoom HTTP routes (not just /ws)!
    for (const [method, path, body] of [
      ["GET", "/status"],
      ["POST", "/nudge", JSON.stringify({ chatId })],
      ["POST", "/sidecar/repos", JSON.stringify({ repos: [] })],
      ["GET", "/sidecar/repos"]
    ] as Array<[string, string, BodyInit?]>) {
      const res = await deviceStub.fetch(`https://device${path}`, {
        method,
        headers: { ...staleHeaders, ...(body ? { "content-type": "application/json" } : {}) },
        ...(body !== undefined ? { body } : {})
      });
      expect(res.status, `stale device ${method} ${path}`).toBe(403);
      await res.body?.cancel();
    }
    // Fresh runner epoch succeeds on DeviceRoom HTTP!
    const freshDevStatus = await deviceStub.fetch("https://device/status", { headers: freshHeaders });
    expect(freshDevStatus.status).toBe(200);
    await freshDevStatus.body?.cancel();
  });
});

describe("3. Transferred Org Cloud blob ownership & permanent-driver ownerDrivenReason ToS gate", () => {
  it("never falls back to customMetadata.ownerUserId on org-scoped or transferred Org Cloud blobs when orgId is omitted or foreign", async () => {
    const orgA = newId("org_blob_a");
    const orgB = newId("org_blob_b");
    const alice = newUserId("alice");
    const bob = newUserId("bob");
    const chatId = newId("chat_oc_blob");

    await seedOrg(orgA, [
      { userId: alice, role: "admin" },
      { userId: bob, role: "admin" }
    ]);
    await seedOrg(orgB, [{ userId: alice, role: "admin" }]);

    const aliceA = bearerOf(alice, orgA);
    const aliceB = bearerOf(alice, orgB);
    const aliceNoOrg = bearerOf(alice);
    const bobA = bearerOf(bob, orgA);

    // Seed Org Cloud account & session owned by alice, then transfer to bob!
    const orgCloudStub = env.ORG_CLOUD_ACCOUNTS.get(env.ORG_CLOUD_ACCOUNTS.idFromName(orgCloudAccountName(orgA)));
    const { addCredits, ensureMeteringTables } = await import("../../src/cloud/metering");
    await runInDurableObject(orgCloudStub, (instance) => {
      const sql = (instance as unknown as { sql(): SqlStorage }).sql();
      ensureMeteringTables(sql);
      addCredits(sql, { at: Date.now(), credits: 500, reason: "seed" });
    });
    expect((await call("POST", `/cloud/org/${orgA}/enable`, `Bearer ${aliceA}`, {})).status).toBe(200);
    const created = await call("POST", `/cloud/org/${orgA}/sessions`, `Bearer ${aliceA}`, {
      chatId,
      spaceId: "sp1",
      repo: REPO
    });
    expect(created.status).toBe(200);
    const { deviceId } = (await created.json()) as { deviceId: string };
    const key = await runnerKey();
    expect((await enroll({ orgId: orgA, userId: alice }, deviceId, await enrollCodeFor(deviceId), key.publicKey)).status).toBe(200);

    // Share the Org Cloud session and upload both attachment and sidecar as Alice.
    expect(
      (
        await api("PUT", `/org/${orgA}/shares/${chatId}`, aliceA, {
          hostKind: "org_cloud",
          hostDeviceId: deviceId,
          spaceId: "sp1",
          title: "Org cloud blob session",
          members: [{ userId: bob, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const attBytes = enc.encode("confidential-org-cloud-attachment");
    const putAtt = await SELF.fetch(`https://edge.test/blob/${chatId}/attachments/up1`, {
      method: "PUT",
      headers: { authorization: `Bearer ${aliceA}`, "content-length": String(attBytes.byteLength) },
      body: attBytes
    });
    expect(putAtt.status).toBe(200);
    await putAtt.body?.cancel();

    const putSidecar = await SELF.fetch(`https://edge.test/blob/${chatId}/part1`, {
      method: "PUT",
      headers: { authorization: `Bearer ${aliceA}`, "content-type": "text/plain" },
      body: "confidential-org-cloud-sidecar"
    });
    expect(putSidecar.status).toBe(200);
    await putSidecar.body?.cancel();

    // Confirm R2 customMetadata carries orgId and hostKind: "org_cloud".
    const storedAtt = await env.BLOBS.head(sharedAttachmentKey(chatId, "up1"));
    expect(storedAtt?.customMetadata).toMatchObject({
      ownerUserId: alice,
      orgId: orgA,
      hostKind: "org_cloud"
    });
    const storedSidecar = await env.BLOBS.head(sharedSidecarKey(chatId, "part1"));
    expect(storedSidecar?.customMetadata).toMatchObject({
      ownerUserId: alice,
      orgId: orgA,
      hostKind: "org_cloud"
    });

    // Also plant an unshared private-key Org Cloud attachment with customMetadata.orgId = orgA.
    await env.BLOBS.put(attachmentKey(alice, chatId, "priv1"), enc.encode("private-org-cloud-att"), {
      customMetadata: { ownerUserId: alice, orgId: orgA, hostKind: "org_cloud" }
    });
    await env.BLOBS.put(sidecarKey(alice, chatId, "privpart1"), enc.encode("private-org-cloud-sidecar"), {
      customMetadata: { ownerUserId: alice, orgId: orgA, hostKind: "org_cloud" }
    });

    // Transfer session from Alice -> Bob, revoke Alice in Org A (freezes share), and admin Bob deletes share so reads hit unshared path!
    await orgCloudStub.reassignUserSessions(alice, bob);
    await env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgA))).onMemberRevoked(alice);
    expect((await api("DELETE", `/org/${orgA}/shares/${chatId}`, bobA)).status).toBe(200);

    // Alice omitting orgId OR passing orgB gets 404 (never falls back to customMetadata.ownerUserId);
    // Alice passing orgA gets 403 (membership_revoked).
    for (const badToken of [aliceNoOrg, aliceB]) {
      for (const path of [
        `/blob/${chatId}/attachments/up1`,
        `/blob/${chatId}/attachments/priv1`,
        `/blob/${chatId}/part1`,
        `/blob/${chatId}/privpart1`
      ]) {
        const g = await api("GET", path, badToken);
        expect(g.status, `GET ${path} as ${badToken}`).toBe(404);
        await g.body?.cancel();
        const h = await api("HEAD", path, badToken);
        expect(h.status, `HEAD ${path} as ${badToken}`).toBe(404);
        await h.body?.cancel();
      }
      const delAtt = await api("DELETE", `/blob/${chatId}/attachments/up1`, badToken);
      expect(delAtt.status, `DELETE up1 as ${badToken}`).toBe(404);
      await delAtt.body?.cancel();
      const putBlocked = await SELF.fetch(`https://edge.test/blob/${chatId}/attachments/hijack`, {
        method: "PUT",
        headers: { authorization: `Bearer ${badToken}`, "content-length": "3" },
        body: "bad"
      });
      expect(putBlocked.status, `PUT hijack as ${badToken}`).toBe(403);
      await putBlocked.body?.cancel();
    }
    const aliceAStat = await api("GET", `/blob/${chatId}/attachments/up1`, aliceA);
    expect(aliceAStat.status).toBe(403);
    await aliceAStat.body?.cancel();

    // New owner Bob in Org A CAN still read the transferred shared attachment & sidecar!
    const bobReadAtt = await api("GET", `/blob/${chatId}/attachments/up1`, bobA);
    expect(bobReadAtt.status).toBe(200);
    expect(dec.decode(new Uint8Array(await bobReadAtt.arrayBuffer()))).toBe("confidential-org-cloud-attachment");

    const bobReadSidecar = await api("GET", `/blob/${chatId}/part1`, bobA);
    expect(bobReadSidecar.status).toBe(200);
    expect(await bobReadSidecar.text()).toBe("confidential-org-cloud-sidecar");

    // Standalone org-scoped R2 blob without ChatRoom/OrgCloudAccount record STILL rejects omitted/foreign orgId.
    const orphanChat = newId("chat_orphan_org");
    await env.BLOBS.put(sharedAttachmentKey(orphanChat, "u1"), enc.encode("org-secret"), {
      customMetadata: { ownerUserId: bob, orgId: orgA, hostKind: "org_cloud" }
    });
    const bobNoOrg = bearerOf(bob);
    const bobB = bearerOf(bob, orgB);
    const bobNoOrgRes = await api("GET", `/blob/${orphanChat}/attachments/u1`, bobNoOrg);
    expect(bobNoOrgRes.status).toBe(404);
    await bobNoOrgRes.body?.cancel();
    const bobBRes = await api("GET", `/blob/${orphanChat}/attachments/u1`, bobB);
    expect(bobBRes.status).toBe(404);
    await bobBRes.body?.cancel();
    const bobOrphan = await api("GET", `/blob/${orphanChat}/attachments/u1`, bobA);
    expect(bobOrphan.status).toBe(200);
    await bobOrphan.body?.cancel();
  });

  it("enforces ownerDrivenReason for existing permanent drivers in resolveDeviceAccess and ChatRoom write paths across eviction", async () => {
    const orgId = newId("org_tos");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    const chatId = newId("chat_tos_perm");
    const device = `cloud-${newId("dev")}`;

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);

    await seedDriverHost(orgId, ownerId, chatId, device);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: device,
          spaceId: "sp1",
          title: "Permanent driver ToS gate",
          members: [{ userId: driverId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
          userId: driverId,
          role: "driver"
        })
      ).status
    ).toBe(200);

    // Before ownerDrivenReason: permanent driver CAN get DeviceRoom grant and push rows.
    const getOrgStub = () => env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    const getChatStub = () => env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`));
    expect(await getOrgStub().resolveDeviceAccess(device, driverId, chatId)).not.toBeNull();

    // Owner toggles ownerDrivenReason ON (consumer OAuth).
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          ownerDrivenReason: "antigravity_consumer_oauth"
        })
      ).status
    ).toBe(200);

    // Evict BOTH OrgRoom and ChatRoom to verify gate survives DO eviction!
    await evictDo(getOrgStub());
    await evictDo(getChatStub());

    // 1. resolveDeviceAccess returns null and DeviceRoom WS dial fails 403!
    expect(await getOrgStub().resolveDeviceAccess(device, driverId, chatId)).toBeNull();
    const devDial = await SELF.fetch(
      `https://edge.test/org/${orgId}/device/${device}/ws?role=client&chatId=${chatId}`,
      { headers: { authorization: `Bearer ${driverTok}`, upgrade: "websocket" } }
    );
    expect(devDial.status).toBe(403);
    await devDial.body?.cancel();

    // 2. ChatRoom HTTP write paths (POST /rows, POST /checkpoint, PUT /tail, PUT /diff) return 403 provider_tos_owner_only!
    const driverRow = await SELF.fetch(
      `https://edge.test/chat2/${chatId}/rows?device=drv-laptop&batchId=b_tos_1`,
      { method: "POST", headers: { authorization: `Bearer ${driverTok}` }, body: new Uint8Array([1, 2]) }
    );
    expect(driverRow.status).toBe(403);
    expect(await driverRow.json()).toMatchObject({
      error: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth"
    });

    const driverCkpt = await SELF.fetch(`https://edge.test/chat2/${chatId}/checkpoint?seqCovered=0`, {
      method: "POST",
      headers: { authorization: `Bearer ${driverTok}`, "x-chat2-frontier": "AQ==" },
      body: new Uint8Array([1, 2, 3])
    });
    expect(driverCkpt.status).toBe(403);
    expect(await driverCkpt.json()).toMatchObject({ error: "provider_tos_owner_only" });

    const driverTail = await SELF.fetch(`https://edge.test/chat2/${chatId}/tail`, {
      method: "PUT",
      headers: { authorization: `Bearer ${driverTok}` },
      body: "{}"
    });
    expect(driverTail.status).toBe(403);
    await driverTail.body?.cancel();

    // 3. ChatRoom WS FRAME.push fails with provider_tos_owner_only!
    const driverWs = await connectChatWs(chatId, driverTok, "drv-laptop");
    expect(driverWs.status).toBe(101);
    driverWs.sendFrame!(FRAME.push, { batchId: "ws_tos_1" }, new Uint8Array([9, 8]));
    const pushErr = await driverWs.nextOf!(FRAME.error);
    expect(pushErr.header).toMatchObject({
      code: "provider_tos_owner_only",
      reason: "antigravity_consumer_oauth",
      batchId: "ws_tos_1"
    });

    // 4. Owner write paths STILL succeed!
    const ownerRow = await SELF.fetch(
      `https://edge.test/chat2/${chatId}/rows?device=${device}&batchId=b_owner_ok`,
      { method: "POST", headers: { authorization: `Bearer ${ownerTok}` }, body: new Uint8Array([7, 7]) }
    );
    expect(ownerRow.status).toBe(200);
    await ownerRow.body?.cancel();

    // 5. Clearing ownerDrivenReason restores permanent driver write & device access!
    expect(
      (await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, { ownerDrivenReason: null })).status
    ).toBe(200);
    expect(await getOrgStub().resolveDeviceAccess(device, driverId, chatId)).not.toBeNull();
    driverWs.sendFrame!(FRAME.push, { batchId: "ws_tos_after_clear" }, new Uint8Array([5, 6]));
    const pushAck = await driverWs.nextOf!(FRAME.ack);
    expect(pushAck.header.batchId).toBe("ws_tos_after_clear");
    driverWs.close!();
  });
});

describe("4. ChatRoom checkpoint Range safety, purge/backup fence, hello validation, presence hibernation, and chunked body caps", () => {
  it("refuses bare Range 206 splice when checkpoint advances to a higher seqCovered across eviction", async () => {
    const roomName = `chat2/${newId("range_adv")}`;
    const getStub = () => env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(roomName));
    const stub1 = getStub();
    await runInDurableObject(stub1, (_instance, state) => {
      appendRow(state.storage.sql, "host", "r1", new Uint8Array([1]), 1);
      appendRow(state.storage.sql, "host", "r2", new Uint8Array([2]), 2);
    });

    const v1 = new Uint8Array(64).fill(0xaa);
    const p1 = await stub1.fetch("https://chat/checkpoint?seqCovered=1", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: "u1", "x-chat2-frontier": "AQEU" },
      body: v1
    });
    expect(p1.status).toBe(200);
    await p1.arrayBuffer();
    const g1 = await stub1.fetch("https://chat/checkpoint", { headers: { [AUTH_USER_HEADER]: "u1" } });
    const etag1 = g1.headers.get("etag")!;
    await g1.arrayBuffer();

    // Advance checkpoint to seqCovered=2 (DIFFERENT, higher seqCovered!).
    const v2 = new Uint8Array(96).fill(0xbb);
    const p2 = await stub1.fetch("https://chat/checkpoint?seqCovered=2", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: "u1", "x-chat2-frontier": "AgEUAgY=" },
      body: v2
    });
    expect(p2.status).toBe(200);
    await p2.arrayBuffer();

    // Evict DO so checkpointSameSeqReplaced must be read from SQLite on cold wake.
    await evictDo(stub1);
    const stub = getStub();

    // Bare Range (no If-Range) MUST receive 200 full v2, never 206 splice!
    const bare = await stub.fetch("https://chat/checkpoint", {
      headers: { [AUTH_USER_HEADER]: "u1", range: "bytes=32-" }
    });
    expect(bare.status).toBe(200);
    const etag2 = bare.headers.get("etag")!;
    expect(etag2).not.toBe(etag1);
    expect(new Uint8Array(await bare.arrayBuffer())).toEqual(v2);

    // Stale If-Range also receives 200 full v2.
    const stale = await stub.fetch("https://chat/checkpoint", {
      headers: { [AUTH_USER_HEADER]: "u1", range: "bytes=32-", "if-range": etag1 }
    });
    expect(stale.status).toBe(200);
    expect(new Uint8Array(await stale.arrayBuffer())).toEqual(v2);

    // Matching If-Range receives 206 partial v2.
    const match = await stub.fetch("https://chat/checkpoint", {
      headers: { [AUTH_USER_HEADER]: "u1", range: "bytes=32-", "if-range": etag2 }
    });
    expect(match.status).toBe(206);
    expect(new Uint8Array(await match.arrayBuffer())).toEqual(v2.subarray(32));
  });

  it("deletes >8 MiB backupCheckpointObject on /reset and /purge, and deletes in-flight backup puts on concurrent /purge", async () => {
    const name = newId("bk_purge");
    const stub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${name}`));
    const big = new Uint8Array(9 * 1024 * 1024).fill(0x42);

    // 1. Upload >8 MiB checkpoint, run backup, verify R2 object exists, then /reset deletes it.
    await runInDurableObject(stub, (_i, state) => {
      appendRow(state.storage.sql, "host", "r1", new Uint8Array([1]), 1);
    });
    const post1 = await stub.fetch("https://chat/checkpoint?seqCovered=1", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: "u1", "x-chat2-frontier": "AQEU" },
      body: big
    });
    expect(post1.status).toBe(200);
    await post1.arrayBuffer();

    const firstObjKey = await runInDurableObject(stub, async (instance, state) => {
      await (instance as unknown as { backup(): Promise<void> }).backup();
      return getMeta(state.storage.sql, "backupCheckpointObject");
    });
    expect(firstObjKey).toBeTruthy();
    expect(await env.BLOBS.head(firstObjKey!)).not.toBeNull();

    const resetRes = await stub.fetch("https://chat/reset", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: "u1" }
    });
    expect(resetRes.status).toBe(200);
    await resetRes.arrayBuffer();
    expect(await env.BLOBS.head(firstObjKey!)).toBeNull();

    // 2. Upload >8 MiB checkpoint again, back up, then /purge deletes BOTH latest.json and backupCheckpointObject.
    await runInDurableObject(stub, (_i, state) => {
      appendRow(state.storage.sql, "host", "r2", new Uint8Array([2]), 2);
    });
    const post2 = await stub.fetch("https://chat/checkpoint?seqCovered=1", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: "u1", "x-chat2-frontier": "AgEUAgY=" },
      body: big
    });
    expect(post2.status).toBe(200);
    await post2.arrayBuffer();

    const secondInfo = await runInDurableObject(stub, async (instance, state) => {
      await (instance as unknown as { backup(): Promise<void> }).backup();
      return {
        id: state.id.toString(),
        objKey: getMeta(state.storage.sql, "backupCheckpointObject")
      };
    });
    expect(secondInfo.objKey).toBeTruthy();
    expect(await env.BLOBS.head(secondInfo.objKey!)).not.toBeNull();
    expect(await env.BLOBS.head(`backup/chat2/${secondInfo.id}/latest.json`)).not.toBeNull();

    const purgeRes = await stub.fetch("https://chat/purge", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: "u1" }
    });
    expect(purgeRes.status).toBe(200);
    await purgeRes.arrayBuffer();
    expect(await env.BLOBS.head(secondInfo.objKey!)).toBeNull();
    expect(await env.BLOBS.head(`backup/chat2/${secondInfo.id}/latest.json`)).toBeNull();

    // 3. Concurrent /purge during in-flight backup() put of latest.json MUST delete the resurrected object!
    const raceStub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${newId("bk_race")}`));
    const rPost = await raceStub.fetch("https://chat/rows?device=d1&batchId=rb1", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: "u1" },
      body: new Uint8Array([1, 2, 3])
    });
    expect(rPost.status).toBe(200);
    await rPost.arrayBuffer();

    const raceLatestKey = await runInDurableObject(raceStub, async (instance, state) => {
      const room = instance as unknown as {
        env: Env;
        backup: () => Promise<void>;
        fetch: (req: Request) => Promise<Response>;
      };
      const origEnv = room.env;
      const origBlobs = origEnv.BLOBS;
      let signalPut!: () => void;
      const putInFlight = new Promise<void>((resolve) => {
        signalPut = resolve;
      });
      let releasePut!: () => void;
      const gatePut = new Promise<void>((resolve) => {
        releasePut = resolve;
      });
      const latestKey = `backup/chat2/${state.id.toString()}/latest.json`;
      room.env = {
        ...origEnv,
        BLOBS: new Proxy(origBlobs, {
          get(target, prop, receiver) {
            if (prop === "put") {
              return async (...args: Parameters<R2Bucket["put"]>) => {
                signalPut();
                await gatePut;
                return target.put(...args);
              };
            }
            const v = Reflect.get(target, prop, receiver);
            return typeof v === "function" ? v.bind(target) : v;
          }
        })
      };
      try {
        const backupPromise = room.backup();
        await putInFlight;

        const purge = await room.fetch(
          new Request("https://chat/purge", { method: "POST", headers: { [AUTH_USER_HEADER]: "u1" } })
        );
        expect(purge.status).toBe(200);
        await purge.arrayBuffer();

        // Now let the in-flight put finish — generation fence MUST delete latest.json immediately!
        releasePut();
        await backupPromise;
      } finally {
        room.env = origEnv;
      }
      return latestKey;
    });
    expect(await env.BLOBS.head(raceLatestKey)).toBeNull();
  });

  it("validates handleHello device, rejects mid-session rotation, and blocks non-owner hostDeviceId spoofing", async () => {
    const orgId = newId("org_hello");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_hello");
    const hostDevice = "host-mac-primary";

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);

    const ownerWs = await connectChatWs(chatId, ownerTok, hostDevice);
    expect(ownerWs.status).toBe(101);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: hostDevice,
          hostKind: "local",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    // 1. Invalid device values (empty, oversized, invalid chars) are rejected with bad_device.
    const badWs = await connectChatWs(chatId, ownerTok, undefined, { skipHello: true });
    expect(badWs.status).toBe(101);
    for (const badDevice of ["", "x".repeat(129), "bad/dev", "dev with spaces"]) {
      badWs.sendFrame!(FRAME.hello, { device: badDevice });
      const err = await badWs.nextOf!(FRAME.error);
      expect(err.header.code, `device=${badDevice}`).toBe("bad_device");
    }
    // Missing device with no URL device also rejected.
    badWs.sendFrame!(FRAME.hello, {});
    expect((await badWs.nextOf!(FRAME.error)).header.code).toBe("bad_device");

    // 2. Valid hello followed by mid-session device rotation is rejected with device_mismatch.
    badWs.sendFrame!(FRAME.hello, { device: "owner-ipad" });
    expect((await badWs.nextOf!(FRAME.state)).type).toBe(FRAME.state);
    badWs.sendFrame!(FRAME.hello, { device: "rotated-device" });
    expect((await badWs.nextOf!(FRAME.error)).header.code).toBe("device_mismatch");
    badWs.close!();

    // 3. Non-owner peer attempting to spoof hostDeviceId is rejected (even after DO eviction).
    await evictDo(env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`)));
    const spoofWs = await connectChatWs(chatId, viewerTok, undefined, { skipHello: true });
    expect(spoofWs.status).toBe(101);
    spoofWs.sendFrame!(FRAME.hello, { device: hostDevice });
    expect((await spoofWs.nextOf!(FRAME.error)).header.code).toBe("forbidden");
    // Legitimate viewer device succeeds cleanly.
    spoofWs.sendFrame!(FRAME.hello, { device: "viewer-laptop" });
    expect((await spoofWs.nextOf!(FRAME.state)).type).toBe(FRAME.state);
    spoofWs.close!();
    ownerWs.close!();
  });

  it("restores presenceViewport from WS attachment after DO hibernation so heartbeats preserve viewport", async () => {
    const orgId = newId("org_pres");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_pres_hib");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "dev-owner",
          hostKind: "org_cloud",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const ownerWs = await connectChatWs(chatId, ownerTok, "dev-owner");
    const viewerWs = await connectChatWs(chatId, viewerTok, "dev-viewer");
    expect(ownerWs.status).toBe(101);
    expect(viewerWs.status).toBe(101);

    ownerWs.sendFrame!(
      FRAME.presence,
      { state: "viewing", at: Date.now() },
      enc.encode(
        JSON.stringify({
          viewport: { kind: "code", filePath: "src/chat-room.ts", line: 42, seq: 7 }
        })
      )
    );
    const initial = await viewerWs.nextOf!(FRAME.presence);
    expect(JSON.parse(dec.decode(initial.payload))).toMatchObject({
      viewport: { kind: "code", filePath: "src/chat-room.ts", line: 42, seq: 7 }
    });

    // Simulate WebSocket hibernation wake: clear all in-memory presence Maps while WS attachments survive!
    await runInDurableObject(env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatId}`)), (instance) => {
      const room = instance as unknown as {
        presence: Map<string, number>;
        presenceMembers: Map<string, unknown>;
        presenceHighWater: Map<string, unknown>;
        presenceAnnounced: Set<WebSocket>;
      };
      room.presence.clear();
      room.presenceMembers.clear();
      room.presenceHighWater.clear();
      room.presenceAnnounced.clear();
    });

    // Owner sends a bare heartbeat (no viewport field) after hibernation!
    ownerWs.sendFrame!(FRAME.presence, { state: "viewing", at: Date.now() });
    const afterHb = await viewerWs.nextOf!(FRAME.presence);
    expect(JSON.parse(dec.decode(afterHb.payload))).toMatchObject({
      viewport: { kind: "code", filePath: "src/chat-room.ts", line: 42, seq: 7 }
    });

    // Stale viewport seq (3 < 7) is still rejected after hibernation!
    ownerWs.sendFrame!(
      FRAME.presence,
      { state: "viewing", at: Date.now() },
      enc.encode(JSON.stringify({ viewport: { kind: "code", filePath: "src/stale.ts", line: 1, seq: 3 } }))
    );

    // Late-joining viewer ALSO receives the preserved viewport (seq 7, not wiped or regressed)!
    const lateViewer = await connectChatWs(chatId, viewerTok, "dev-viewer-2");
    expect(lateViewer.status).toBe(101);
    const backfill = await lateViewer.nextOf!(FRAME.presence);
    expect(JSON.parse(dec.decode(backfill.payload))).toMatchObject({
      viewport: { kind: "code", filePath: "src/chat-room.ts", line: 42, seq: 7 }
    });

    lateViewer.close!();
    viewerWs.close!();
    ownerWs.close!();
  });

  it("enforces streaming/chunked body size limits on POST /rows, PUT /tail, and PUT /diff without Content-Length", async () => {
    const stub = env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${newId("chunked_caps")}`));
    const streamOf = (totalBytes: number, chunkSize = 256 * 1024) =>
      new ReadableStream<Uint8Array>({
        start(controller) {
          let left = totalBytes;
          while (left > 0) {
            const n = Math.min(left, chunkSize);
            controller.enqueue(new Uint8Array(n).fill(0x61));
            left -= n;
          }
          controller.close();
        }
      });

    // >1 MiB chunked body on POST /rows -> 413
    const rowOver = await stub.fetch("https://chat/rows?device=d1&batchId=b_over", {
      method: "POST",
      headers: { [AUTH_USER_HEADER]: "u1" },
      body: streamOf(1024 * 1024 + 64)
    });
    expect(rowOver.status).toBe(413);
    await rowOver.body?.cancel();

    // >4 MiB chunked body on PUT /tail and PUT /diff -> 413
    for (const path of ["/tail", "/diff"]) {
      const over = await stub.fetch(`https://chat${path}`, {
        method: "PUT",
        headers: { [AUTH_USER_HEADER]: "u1" },
        body: streamOf(4 * 1024 * 1024 + 64)
      });
      expect(over.status, `chunked PUT ${path}`).toBe(413);
      await over.body?.cancel();
    }
  });
});

describe("5. DeviceRoom, OrgRoom, PreviewRoom, native-auth challenges, and /card/* host isolation", () => {
  it("DeviceRoom validates connId, isolates cross-user collisions, supersedes same-user collisions, and prefers latest OPEN host on cold wake", async () => {
    const orgId = newId("org_dev");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    const chatId = newId("chat_dev_conn");
    const device = `cloud-${newId("mac")}`;

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);

    await seedDriverHost(orgId, ownerId, chatId, device);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: device,
          spaceId: "sp1",
          members: [{ userId: driverId, role: "viewer" }]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, {
          userId: driverId,
          role: "driver"
        })
      ).status
    ).toBe(200);

    // 1. Invalid connId formats rejected 400.
    for (const bad of ["", "x".repeat(129), "bad/id", "has space"]) {
      const res = await SELF.fetch(
        `https://edge.test/org/${orgId}/device/${device}/ws?role=client&connId=${encodeURIComponent(bad)}`,
        { headers: { authorization: `Bearer ${ownerTok}`, upgrade: "websocket" } }
      );
      expect(res.status, `connId=${bad}`).toBe(400);
      await res.body?.cancel();
    }

    // 2. Host connects; Owner and Peer Driver BOTH connect with the SAME connId="shared-id"!
    const hostRes = await SELF.fetch(`https://edge.test/org/${orgId}/device/${device}/ws?role=host`, {
      headers: { authorization: `Bearer ${ownerTok}`, upgrade: "websocket" }
    });
    expect(hostRes.status).toBe(101);
    const hostWs = hostRes.webSocket!;
    hostWs.accept();
    hostWs.binaryType = "arraybuffer";
    const hostInbox: Array<{ header: DeviceFrameHeader; payload: Uint8Array }> = [];
    hostWs.addEventListener("message", (e) => {
      if (e.data instanceof ArrayBuffer) {
        hostInbox.push(decodeDeviceFrame(new Uint8Array(e.data)));
      }
    });

    const dialClient = async (tok: string, q: string) => {
      const r = await SELF.fetch(`https://edge.test/org/${orgId}/device/${device}/ws?role=client&${q}`, {
        headers: { authorization: `Bearer ${tok}`, upgrade: "websocket" }
      });
      expect(r.status).toBe(101);
      const ws = r.webSocket!;
      ws.accept();
      ws.binaryType = "arraybuffer";
      const inbox: Array<{ header: DeviceFrameHeader; payload: Uint8Array }> = [];
      let closed: { code: number; reason: string } | undefined;
      ws.addEventListener("message", (e) => {
        if (e.data instanceof ArrayBuffer) inbox.push(decodeDeviceFrame(new Uint8Array(e.data)));
      });
      ws.addEventListener("close", (e) => {
        closed = { code: e.code, reason: e.reason };
      });
      return { ws, inbox, getClosed: () => closed };
    };

    const ownerClient = await dialClient(ownerTok, "connId=shared-id");
    const peerClient = await dialClient(driverTok, `connId=shared-id&chatId=${chatId}`);

    ownerClient.ws.send(encodeDeviceFrame({ s: "from-owner", k: "rpc" }, enc.encode("o")));
    peerClient.ws.send(encodeDeviceFrame({ s: "from-peer", k: "rpc" }, enc.encode("p")));
    await expect.poll(() => hostInbox.length).toBe(2);

    const ownerFrom = hostInbox.find((f) => f.header.s === "from-owner")!.header.from!;
    const peerFrom = hostInbox.find((f) => f.header.s === "from-peer")!.header.from!;
    expect(ownerFrom).toBe("shared-id");
    expect(peerFrom).not.toBe(ownerFrom);

    // Host replies to each independently — ZERO cross-user leakage!
    hostWs.send(encodeDeviceFrame({ s: "reply-owner", k: "rpc", to: ownerFrom }, enc.encode("secret-owner")));
    hostWs.send(encodeDeviceFrame({ s: "reply-peer", k: "rpc", to: peerFrom }, enc.encode("secret-peer")));
    await expect.poll(() => ownerClient.inbox.length).toBe(1);
    await expect.poll(() => peerClient.inbox.length).toBe(1);
    expect(dec.decode(ownerClient.inbox[0]!.payload)).toBe("secret-owner");
    expect(dec.decode(peerClient.inbox[0]!.payload)).toBe("secret-peer");

    // 3. Same-user connId collision supersedes the older connection with 4409.
    const ownerClient2 = await dialClient(ownerTok, "connId=shared-id");
    await expect.poll(() => ownerClient.getClosed()?.code).toBe(4409);
    hostWs.send(encodeDeviceFrame({ s: "reply-owner-2", k: "rpc", to: "shared-id" }, enc.encode("to-new")));
    await expect.poll(() => ownerClient2.inbox.length).toBe(1);
    expect(dec.decode(ownerClient2.inbox[0]!.payload)).toBe("to-new");

    ownerClient2.ws.close();
    peerClient.ws.close();
    hostWs.close();

    // 4. Cold-wake liveHost(): superseded older host cannot hijack traffic even if still present with newer ping!
    const coldDevName = `d2/${newId("cold_host")}`;
    const coldDev = env.DEVICE_ROOMS.get(env.DEVICE_ROOMS.idFromName(coldDevName));
    const hA = await coldDev.fetch("https://device/ws?role=host", {
      headers: { [AUTH_USER_HEADER]: ownerId, upgrade: "websocket" }
    });
    expect(hA.status).toBe(101);
    const wsA = hA.webSocket!;
    wsA.accept();

    // Wait 10ms so joinedAt of B > joinedAt of A, then connect Host B (superseding Host A).
    await new Promise((r) => setTimeout(r, 10));
    const hB = await coldDev.fetch("https://device/ws?role=host", {
      headers: { [AUTH_USER_HEADER]: ownerId, upgrade: "websocket" }
    });
    expect(hB.status).toBe(101);
    const wsB = hB.webSocket!;
    wsB.accept();
    wsB.binaryType = "arraybuffer";
    const seenOnB: string[] = [];
    wsB.addEventListener("message", (e) => {
      if (e.data instanceof ArrayBuffer) {
        seenOnB.push(decodeDeviceFrame(new Uint8Array(e.data)).header.s);
      }
    });

    // Simulate cold-wake hibernation (clears in-memory currentHostSocketId & hostLastSeenAt) while sockets stay open,
    // and also inject a synthetic closing/superseded older host with a fresher lastSeenAt timestamp:
    // liveHost() MUST still prefer Host B (latest joinedAt, non-superseded)!
    await runInDurableObject(coldDev, (instance, state) => {
      const room = instance as unknown as {
        currentHostSocketId?: string;
        hostLastSeenAt: Map<string, number>;
        liveHost: () => WebSocket | undefined;
      };
      room.currentHostSocketId = undefined;
      room.hostLastSeenAt.clear();
      const origGetWs = state.getWebSockets.bind(state);
      const liveB = origGetWs("host").find((s) => !(s.deserializeAttachment() as { superseded?: boolean } | null)?.superseded)!;
      const bState = liveB.deserializeAttachment() as { joinedAt: number; socketId: string };
      const closingOlderHost = {
        readyState: WebSocket.OPEN,
        deserializeAttachment: () => ({
          userId: ownerId,
          role: "host",
          connId: "old-closing",
          socketId: "old-closing-sock",
          joinedAt: bState.joinedAt - 5000
        })
      } as unknown as WebSocket;
      room.hostLastSeenAt.set("old-closing-sock", Date.now() + 10_000);
      state.getWebSockets = ((tag?: string) =>
        tag === "host" ? [closingOlderHost, liveB] : origGetWs(tag)) as typeof state.getWebSockets;
      try {
        expect(room.liveHost()).toBe(liveB);
      } finally {
        state.getWebSockets = origGetWs;
        room.hostLastSeenAt.clear();
      }
    });
    const cli = await coldDev.fetch("https://device/ws?role=client&connId=c_cold", {
      headers: { [AUTH_USER_HEADER]: ownerId, upgrade: "websocket" }
    });
    expect(cli.status).toBe(101);
    const cliWs = cli.webSocket!;
    cliWs.accept();
    cliWs.send(encodeDeviceFrame({ s: "after-cold-wake", k: "rpc" }, enc.encode("hello-b")));
    await expect.poll(() => seenOnB.includes("after-cold-wake")).toBe(true);
    cliWs.close();
    wsB.close();
    wsA.close();
  });

  it("OrgRoom coalesces concurrent cold-wake prepareDriver calls instead of returning spurious 403", async () => {
    const orgId = newId("org_coal");
    const ownerId = newUserId("owner");
    const driver1 = newUserId("drv1");
    const driver2 = newUserId("drv2");
    const chatId = newId("chat_coal");
    const device = `cloud-${newId("coal")}`;

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driver1, role: "member" },
      { userId: driver2, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);

    await seedDriverHost(orgId, ownerId, chatId, device);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: device,
          spaceId: "sp1",
          members: [
            { userId: driver1, role: "viewer" },
            { userId: driver2, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);
    for (const d of [driver1, driver2]) {
      expect(
        (await api("POST", `/org/${orgId}/shares/${chatId}/members`, ownerTok, { userId: d, role: "driver" })).status
      ).toBe(200);
    }

    // Evict OrgRoom so in-memory `isolated` map is completely empty, then reopen fresh stub!
    const getOrgStub = () => env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    await evictDo(getOrgStub());
    const orgStub = getOrgStub();

    // Fire 4 concurrent cold-wake access resolutions simultaneously!
    const results = await Promise.all([
      orgStub.resolveChatAccessDetail(chatId, driver1),
      orgStub.resolveChatAccessDetail(chatId, driver2),
      orgStub.resolveDeviceAccess(device, driver1, chatId),
      orgStub.resolveDeviceAccess(device, driver2, chatId)
    ]);

    expect(results[0].access?.role).toBe("driver");
    expect(results[1].access?.role).toBe("driver");
    expect(results[2]?.role).toBe("driver");
    expect(results[3]?.role).toBe("driver");
  });

  it("OrgRoom rejects fractional orgCloudMemberMonthlyCreditCap values on PATCH and readPolicies", async () => {
    const orgId = newId("org_cap");
    const adminId = newUserId("admin");
    await seedOrg(orgId, [{ userId: adminId, role: "admin" }]);
    const adminTok = bearerOf(adminId, orgId);

    for (const badCap of [12.5, 0.01, -0.5, 999.99]) {
      const res = await api("PATCH", `/org/${orgId}/policies`, adminTok, {
        orgCloudMemberMonthlyCreditCap: badCap
      });
      expect(res.status, `cap=${badCap}`).toBe(400);
      await res.body?.cancel();
    }

    const ok = await api("PATCH", `/org/${orgId}/policies`, adminTok, {
      orgCloudMemberMonthlyCreditCap: 250
    });
    expect(ok.status).toBe(200);
    expect(((await ok.json()) as { policies: { orgCloudMemberMonthlyCreditCap: number | null } }).policies.orgCloudMemberMonthlyCreditCap).toBe(250);

    // Corrupted fractional row in SQLite is ignored safely by readPolicies().
    const orgStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    await runInDurableObject(orgStub, (_i, state) => {
      state.storage.sql.exec(
        "UPDATE policies SET value_json = '42.5' WHERE key = 'orgCloudMemberMonthlyCreditCap'"
      );
    });
    const policies = await orgStub.getPolicies();
    expect(policies.orgCloudMemberMonthlyCreditCap).toBeNull();
  });

  it("PreviewRoom drops in-flight publisher answer to a just-disconnected viewer without closing publisher or wiping catalog", async () => {
    const orgId = newId("org_prev");
    const ownerId = newUserId("owner");
    const viewerAId = newUserId("va");
    const viewerBId = newUserId("vb");
    const chatId = newId("chat_prev");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerAId, role: "member" },
      { userId: viewerBId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const vaTok = bearerOf(viewerAId, orgId);
    const vbTok = bearerOf(viewerBId, orgId);

    const pubDevice = `cloud-${newId("pub")}`;
    await seedDriverHost(orgId, ownerId, chatId, pubDevice);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: pubDevice,
          members: [
            { userId: viewerAId, role: "viewer" },
            { userId: viewerBId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    const dial = async (tok: string, query: string) => {
      const res = await SELF.fetch(`https://edge.test/preview/chat/${chatId}/ws?${query}`, {
        headers: { authorization: `Bearer ${tok}`, upgrade: "websocket" }
      });
      expect(res.status).toBe(101);
      const ws = res.webSocket!;
      ws.accept();
      const msgs: Record<string, unknown>[] = [];
      let closed: { code: number; reason: string } | undefined;
      ws.addEventListener("message", (e) => {
        if (typeof e.data === "string") msgs.push(JSON.parse(e.data) as Record<string, unknown>);
      });
      ws.addEventListener("close", (e) => {
        closed = { code: e.code, reason: e.reason };
      });
      return { ws, msgs, getClosed: () => closed };
    };

    const pub = await dial(ownerTok, `device=${pubDevice}&role=publisher`);
    const va = await dial(vaTok, "device=va-1");
    const vb = await dial(vbTok, "device=vb-1");

    const svc = {
      id: "svc-1",
      projectId: "p1",
      projectName: "App",
      projectCwd: "/app",
      deviceId: pubDevice,
      deviceName: "Cloud",
      hostname: "web.app.localhost",
      name: "web",
      cwd: "/app",
      port: 3000,
      pid: 123,
      startedAt: 1000,
      zeronOwned: true,
      chatId
    };
    pub.ws.send(JSON.stringify({ type: "catalog", services: [svc] }));
    await expect.poll(() => vb.msgs.some((m) => m.type === "catalog" && (m.services as unknown[]).length === 1)).toBe(true);

    // Viewer A initiates connect, publisher receives Viewer A's namespaced device id.
    va.ws.send(JSON.stringify({ type: "signal", to: pubDevice, signal: { kind: "connect", session: "s1" } }));
    await expect.poll(() => pub.msgs.some((m) => m.type === "signal")).toBe(true);
    const vaDevice = pub.msgs.find((m) => m.type === "signal")!.from as string;

    // Viewer A disconnects before publisher's answer arrives!
    va.ws.close();
    await expect.poll(() => pub.msgs.some((m) => m.type === "gone" && m.device === vaDevice)).toBe(true);

    // Publisher sends in-flight answer targeting the just-disconnected Viewer A!
    const validSdp = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\na=fingerprint:sha-256 00:11\r\n";
    pub.ws.send(
      JSON.stringify({
        type: "signal",
        to: vaDevice,
        signal: { kind: "answer", session: "s1", sdp: { type: "answer", sdp: validSdp } }
      })
    );

    await expect.poll(() => pub.msgs.filter((m) => m.type === "gone" && m.device === vaDevice).length).toBeGreaterThanOrEqual(2);
    // Publisher WS MUST stay OPEN and preview_catalog MUST stay intact!
    expect(pub.getClosed()).toBeUndefined();
    expect(vb.msgs.some((m) => m.type === "gone" && m.device === pubDevice)).toBe(false);

    // A newly joining Viewer C still receives Publisher's catalog!
    const vc = await dial(vbTok, "device=vc-1");
    await expect.poll(() => vc.msgs.some((m) => m.type === "catalog" && (m.services as unknown[]).length === 1)).toBe(true);

    // Unsolicited publisher signal to a LIVE viewer (vb) who never connected STILL closes publisher 1008.
    const vbRoom = env.PREVIEW_ROOMS.get(env.PREVIEW_ROOMS.idFromName(`preview-chat1/${chatId}`));
    const vbDevice = await runInDurableObject(vbRoom, (_i, state) => {
      for (const ws of state.getWebSockets()) {
        const a = ws.deserializeAttachment() as { device?: string; publisher?: boolean } | null;
        if (a?.device && !a.publisher && a.device.endsWith("_vb-1")) return a.device;
      }
      return undefined;
    });
    expect(vbDevice).toBeTruthy();
    pub.ws.send(
      JSON.stringify({
        type: "signal",
        to: vbDevice!,
        signal: { kind: "answer", session: "s2", sdp: { type: "answer", sdp: validSdp } }
      })
    );
    await expect.poll(() => pub.getClosed()?.code).toBe(1008);

    vc.ws.close();
    vb.ws.close();
  });

  it("prevents unauthenticated POST /auth/native/challenge eviction DoS with 429 per-client and global caps", async () => {
    const dir = env.USER_DIRECTORY!.get(env.USER_DIRECTORY!.idFromName("users1"));
    // Clear any prior challenges from other tests in this shared workerd isolate.
    await runInDurableObject(dir, (_i, state) => {
      state.storage.sql.exec("DELETE FROM native_challenges");
    });

    // Legitimate user gets a challenge from IP 198.51.100.1.
    const legitRes = await SELF.fetch("https://edge.test/auth/native/challenge", {
      method: "POST",
      headers: { "content-type": "application/json", "cf-connecting-ip": "198.51.100.1" },
      body: JSON.stringify({ purpose: "token" })
    });
    expect(legitRes.status).toBe(200);
    const legit = (await legitRes.json()) as { nonce: string; expiresAt: number };

    // Attacker floods MAX_LIVE_CHALLENGES_PER_CLIENT challenges from IP 203.0.113.9 -> next returns 429!
    for (let i = 0; i < MAX_LIVE_CHALLENGES_PER_CLIENT; i++) {
      const r = await SELF.fetch("https://edge.test/auth/native/challenge", {
        method: "POST",
        headers: { "content-type": "application/json", "cf-connecting-ip": "203.0.113.9" },
        body: JSON.stringify({ purpose: "token" })
      });
      expect(r.status).toBe(200);
      await r.body?.cancel();
    }
    const perIpBlocked = await SELF.fetch("https://edge.test/auth/native/challenge", {
      method: "POST",
      headers: { "content-type": "application/json", "cf-connecting-ip": "203.0.113.9" },
      body: JSON.stringify({ purpose: "token" })
    });
    expect(perIpBlocked.status).toBe(429);
    expect(perIpBlocked.headers.get("retry-after")).toBeTruthy();
    await perIpBlocked.body?.cancel();

    // Fill global table to MAX_LIVE_CHALLENGES unexpired rows directly, then verify fresh IP gets 429
    // AND the legitimate challenge was NEVER evicted!
    await runInDurableObject(dir, (_i, state) => {
      const sql = state.storage.sql;
      const now = Date.now();
      const exp = now + 60_000;
      const cur = sql.exec("SELECT COUNT(*) AS n FROM native_challenges").one().n as number;
      state.storage.transactionSync(() => {
        for (let i = cur; i < MAX_LIVE_CHALLENGES; i++) {
          sql.exec(
            "INSERT INTO native_challenges (nonce, purpose, created_at, expires_at, client_key) VALUES (?, 'token', ?, ?, ?)",
            `fill_${i}_${crypto.randomUUID().slice(0, 8)}`,
            now + i,
            exp,
            `ip_${i % 500}`
          );
        }
      });
    });

    const globalBlocked = await SELF.fetch("https://edge.test/auth/native/challenge", {
      method: "POST",
      headers: { "content-type": "application/json", "cf-connecting-ip": "192.0.2.55" },
      body: JSON.stringify({ purpose: "token" })
    });
    expect(globalBlocked.status).toBe(429);
    await globalBlocked.body?.cancel();

    // Legitimate oldest challenge MUST STILL exist and be consumable!
    expect(await dir.consumeNativeChallenge(legit.nonce, "token")).toBe(true);

    // Clean up seeded challenges so subsequent tests have an empty table.
    await runInDurableObject(dir, (_i, state) => {
      state.storage.sql.exec("DELETE FROM native_challenges");
    });
  });

  it("serves /card/* publicly via env.ASSETS on the main edge host while keeping host isolation intact", async () => {
    const fakeAssets: Fetcher = {
      fetch: async (input: RequestInfo | URL) => {
        const u = new URL(typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url);
        if (u.pathname === "/card/card-page.js") {
          return new Response("export const ok = true;", {
            status: 200,
            headers: { "content-type": "application/javascript; charset=utf-8" }
          });
        }
        return new Response("not found", { status: 404 });
      }
    } as unknown as Fetcher;

    const customEnv: Env = { ...(env as unknown as Env), ASSETS: fakeAssets };
    const ctx: ExecutionContext = { waitUntil: () => {}, passThroughOnException: () => {}, props: {} };

    // Main edge host serves /card/* without authentication.
    const cardRes = await worker.fetch(new Request("https://edge.test/card/card-page.js"), customEnv, ctx);
    expect(cardRes.status).toBe(200);
    expect(await cardRes.text()).toBe("export const ok = true;");

    // Admin host rejects /card/* with 404 (host isolation).
    const adminRes = await worker.fetch(new Request("https://admin.cielon.dev/card/card-page.js"), customEnv, ctx);
    expect(adminRes.status).toBe(404);
    await adminRes.body?.cancel();
  });
});

describe("6. Wave 2 ACL, subagent sync, and org-purge regressions (#21, #22, #34)", () => {
  const dialDeviceWs = async (path: string, token: string) => {
    const res = await SELF.fetch(`https://edge.test${path}`, {
      headers: {
        authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}`,
        upgrade: "websocket"
      }
    });
    if (res.status !== 101) {
      await res.body?.cancel();
      return { status: res.status };
    }
    const ws = res.webSocket!;
    ws.accept();
    let closed: { code: number; reason: string } | undefined;
    ws.addEventListener("close", (event) => {
      closed = { code: event.code, reason: event.reason };
    });
    return {
      status: 101 as const,
      ws,
      getClosed: () => closed,
      close: () => {
        try {
          ws.close();
        } catch {
        }
      }
    };
  };

  it("disconnects already-connected permanent drivers on DeviceRoom when ownerDrivenReason is set while keeping temporary-only revocations intact (#21)", async () => {
    const orgId = newId("org_odr21");
    const ownerId = newUserId("owner");
    const permDriverId = newUserId("driver");
    const viewerId = newUserId("viewer");
    const chatId = newId("chat_odr21");
    const device = `cloud-${newId("dev")}`;

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: permDriverId, role: "member" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(permDriverId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);

    await seedDriverHost(orgId, ownerId, chatId, device);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: device,
          spaceId: "sp1",
          title: "Owner-driven permanent driver drop",
          supportsControlGrants: true,
          members: [
            { userId: permDriverId, role: "viewer" },
            { userId: viewerId, role: "viewer" }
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

    const grantReq = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
      scope: "fifteen_minutes"
    });
    expect(grantReq.status).toBe(201);
    const { grant } = await grantReq.json<{ grant: { id: string } }>();
    expect(
      (
        await api("PATCH", `/chat2/${chatId}/control-grants/${grant.id}`, ownerTok, {
          action: "approve"
        })
      ).status
    ).toBe(200);

    const wsBase = `/org/${orgId}/device/${device}/ws?role=`;
    const host = await dialDeviceWs(`${wsBase}host`, ownerTok);
    const permPeer = await dialDeviceWs(`${wsBase}client&chatId=${chatId}`, driverTok);
    const tempPeer = await dialDeviceWs(`${wsBase}client&chatId=${chatId}`, viewerTok);
    expect(host.status).toBe(101);
    expect(permPeer.status).toBe(101);
    expect(tempPeer.status).toBe(101);

    try {
      // 1. Disabling supportsControlGrants (without ownerDrivenReason) drops ONLY temporary peers.
      expect(
        (
          await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
            supportsControlGrants: false
          })
        ).status
      ).toBe(200);
      await expect.poll(() => tempPeer.getClosed!(), { timeout: 2000 }).toEqual({
        code: 4403,
        reason: "incompatible_host"
      });
      expect(permPeer.getClosed!()).toBeUndefined();
      expect(host.getClosed!()).toBeUndefined();

      // Re-enable control grants and reconnect a fresh temporary peer.
      expect(
        (
          await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
            supportsControlGrants: true
          })
        ).status
      ).toBe(200);
      const grantReq2 = await api("POST", `/chat2/${chatId}/control-grants`, viewerTok, {
        scope: "fifteen_minutes"
      });
      expect(grantReq2.status).toBe(201);
      const { grant: grant2 } = await grantReq2.json<{ grant: { id: string } }>();
      expect(
        (
          await api("PATCH", `/chat2/${chatId}/control-grants/${grant2.id}`, ownerTok, {
            action: "approve"
          })
        ).status
      ).toBe(200);
      const tempPeer2 = await dialDeviceWs(`${wsBase}client&chatId=${chatId}`, viewerTok);
      expect(tempPeer2.status).toBe(101);

      try {
        // 2. Setting ownerDrivenReason disconnects BOTH permanent drivers AND temporary peers immediately!
        expect(
          (
            await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
              ownerDrivenReason: "claude_consumer_oauth"
            })
          ).status
        ).toBe(200);

        await expect.poll(() => permPeer.getClosed!(), { timeout: 2000 }).toEqual({
          code: 4403,
          reason: "policy_denied"
        });
        await expect.poll(() => tempPeer2.getClosed!(), { timeout: 2000 }).toEqual({
          code: 4403,
          reason: "policy_denied"
        });
        expect(host.getClosed!()).toBeUndefined();
      } finally {
        tempPeer2.close?.();
      }
    } finally {
      permPeer.close?.();
      tempPeer.close?.();
      host.close?.();
    }
  });

  it("records --sub-- subagent rooms and fans out ACL sync, revocations, member removal, and purges without leaking into share_children (#22)", async () => {
    const orgId = newId("org_sub22");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    const driverId = newUserId("driver");
    const rootChat = newId("chat_sub_root");
    const childChat = newId("chat_sub_child");
    const rootSub = `${rootChat}--sub--agent1`;
    const childSub = `${childChat}--sub--agent2`;
    const device = `cloud-${newId("dev")}`;

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" },
      { userId: driverId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const driverTok = bearerOf(driverId, orgId);

    await seedDriverHost(orgId, ownerId, rootChat, device);
    // Owner initializes rooms first.
    for (const cid of [rootChat, childChat, rootSub, childSub]) {
      const r = await SELF.fetch(`https://edge.test/chat2/${cid}/rows?device=${device}&batchId=init`, {
        method: "POST",
        headers: { authorization: `Bearer ${ownerTok}` },
        body: new Uint8Array([1])
      });
      expect(r.status).toBe(200);
      await r.body?.cancel();
    }

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${rootChat}`, ownerTok, {
          hostKind: "personal_cloud",
          hostDeviceId: device,
          spaceId: "sp1",
          title: "Subagent ACL fan-out",
          members: [
            { userId: viewerId, role: "viewer" },
            { userId: driverId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${rootChat}/members`, ownerTok, {
          userId: driverId,
          role: "driver"
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("POST", `/org/${orgId}/shares/children`, ownerTok, {
          childChatId: childChat,
          parentChatId: rootChat,
          rootChatId: rootChat
        })
      ).status
    ).toBe(200);

    // Peers connect live WebSockets to both root's subagent room and child's subagent room.
    const viewerRootSubWs = await connectChatWs(rootSub, viewerTok, "viewer-mac");
    const viewerChildSubWs = await connectChatWs(childSub, viewerTok, "viewer-mac");
    const driverRootSubWs = await connectChatWs(rootSub, driverTok, "driver-mac");
    const driverChildSubWs = await connectChatWs(childSub, driverTok, "driver-mac");
    expect(viewerRootSubWs.status).toBe(101);
    expect(viewerChildSubWs.status).toBe(101);
    expect(driverRootSubWs.status).toBe(101);
    expect(driverChildSubWs.status).toBe(101);

    const orgStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    try {
      // Subagent rooms are tracked in share_subagents and NOT leaked into share_children.
      const dbState = await runInDurableObject(orgStub, (_inst, state) => ({
        children: state.storage.sql
          .exec<{ child_chat_id: string }>("SELECT child_chat_id FROM share_children WHERE root_chat_id = ?", rootChat)
          .toArray()
          .map((r) => r.child_chat_id),
        subagents: state.storage.sql
          .exec<{ child_chat_id: string }>(
            "SELECT child_chat_id FROM share_subagents WHERE root_chat_id = ? ORDER BY child_chat_id",
            rootChat
          )
          .toArray()
          .map((r) => r.child_chat_id)
      }));
      expect(dbState.children).toEqual([childChat]);
      expect(dbState.subagents).toEqual([childSub, rootSub].sort());

      // 1. Removing viewer from the share immediately disconnects viewer on BOTH --sub-- rooms!
      expect(
        (await api("DELETE", `/org/${orgId}/shares/${rootChat}/members/${viewerId}`, ownerTok)).status
      ).toBe(200);
      await expect.poll(() => viewerRootSubWs.getClosed!(), { timeout: 2000 }).toEqual({
        code: 4403,
        reason: "access_revoked"
      });
      await expect.poll(() => viewerChildSubWs.getClosed!(), { timeout: 2000 }).toEqual({
        code: 4403,
        reason: "access_revoked"
      });
      expect(driverRootSubWs.getClosed!()).toBeUndefined();
      expect(driverChildSubWs.getClosed!()).toBeUndefined();

      // 2. PUT share update (ownerDrivenReason) fans out /acl-sync to --sub-- ChatRoom's cached ACL!
      expect(
        (
          await api("PUT", `/org/${orgId}/shares/${rootChat}`, ownerTok, {
            ownerDrivenReason: "antigravity_consumer_oauth"
          })
        ).status
      ).toBe(200);
      const cachedSubAcl = await runInDurableObject(
        env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${rootSub}`)),
        (_inst, state) => {
          const raw = getMeta(state.storage.sql, "aclState");
          return raw ? (JSON.parse(raw) as { ownerDrivenReason?: string | null }) : null;
        }
      );
      expect(cachedSubAcl?.ownerDrivenReason).toBe("antigravity_consumer_oauth");

      // 3. Deleting the child chat deletes & purges childSub too, without leaking childSub into removedChatIds!
      const delChildRes = await api(
        "DELETE",
        `/org/${orgId}/shares/children/${childChat}?reason=chat_deleted&purgeRoom=1`,
        ownerTok
      );
      expect(delChildRes.status).toBe(200);
      const delChildBody = (await delChildRes.json()) as { removedChatIds: string[] };
      expect(delChildBody.removedChatIds).toEqual([childChat]);
      await expect.poll(() => driverChildSubWs.getClosed!(), { timeout: 2000 }).toMatchObject({
        code: 4403
      });
      const childSubAfterPurge = await api("GET", `/chat2/${childSub}/stats`, ownerTok);
      expect(childSubAfterPurge.status).toBe(410);
      await childSubAfterPurge.body?.cancel();

      // 4. Org membership revocation closes driver's live WebSocket on rootSub!
      await webhook("organization_membership.deleted", {
        object: "organization_membership",
        id: `om_${driverId}_${orgId}`,
        user_id: driverId,
        organization_id: orgId,
        status: "inactive",
        role: { slug: "member" },
        created_at: "2026-10-01T10:00:00.000Z",
        updated_at: "2026-10-02T10:00:00.000Z"
      });
      await expect.poll(() => driverRootSubWs.getClosed!(), { timeout: 2000 }).toEqual({
        code: 4403,
        reason: "membership_revoked"
      });

      // 5. Deleting the root share with chat_deleted cleans up share_subagents and purges rootSub!
      expect(
        (await api("DELETE", `/org/${orgId}/shares/${rootChat}?reason=chat_deleted&purgeRoom=1`, ownerTok)).status
      ).toBe(200);
      const remainingSubs = await runInDurableObject(orgStub, (_inst, state) =>
        state.storage.sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM share_subagents").one().n
      );
      expect(remainingSubs).toBe(0);
      const rootSubAfterPurge = await api("GET", `/chat2/${rootSub}/stats`, ownerTok);
      expect(rootSubAfterPurge.status).toBe(410);
      await rootSubAfterPurge.body?.cancel();
    } finally {
      viewerRootSubWs.close?.();
      viewerChildSubWs.close?.();
      driverRootSubWs.close?.();
      driverChildSubWs.close?.();
    }
  });

  it("enqueues ORG_PURGE idempotently on WorkOS organization.deleted webhook and fails closed in isDeviceBlockedForUser (#34)", async () => {
    const orgId = newId("org_whpurge34");
    const adminId = newUserId("admin");
    const memberId = newUserId("member");
    const memberChatId = newId("chat_whpurge");
    const memberDeviceId = newId("mac_whpurge");

    await seedOrg(orgId, [
      { userId: adminId, role: "admin" },
      { userId: memberId, role: "member" }
    ]);
    const memberTok = bearerOf(memberId, orgId);

    // Seed member's org-scoped registry, chat, device, and an org catalog blob.
    const regRoom = env.REGISTRY_ROOMS.get(env.REGISTRY_ROOMS.idFromName(`reg1/${orgId}/${memberId}`));
    await runInDurableObject(regRoom, (_i, state) => {
      state.storage.sql.exec(
        "INSERT INTO rows (kind, id, seq, deleted, del_hlc, fields, clocks) VALUES ('chats', ?, 1, 0, NULL, '{}', '{}')",
        memberChatId
      );
      state.storage.sql.exec(
        "INSERT INTO rows (kind, id, seq, deleted, del_hlc, fields, clocks) VALUES ('devices', ?, 2, 0, NULL, '{}', '{}')",
        memberDeviceId
      );
    });

    const chatInit = await SELF.fetch(`https://edge.test/chat2/${memberChatId}/rows?device=${memberDeviceId}&batchId=b1`, {
      method: "POST",
      headers: { authorization: `Bearer ${memberTok}` },
      body: new Uint8Array([1, 2])
    });
    expect(chatInit.status).toBe(200);
    await chatInit.body?.cancel();

    const devHost = await dialDeviceWs(`/org/${orgId}/device/${memberDeviceId}/ws?role=host`, memberTok);
    expect(devHost.status).toBe(101);
    devHost.close?.();

    await env.BLOBS.put(`org-catalog/${orgId}/theme/t1/1.0.0.bin`, "catalog-blob");

    // Verify OrgRoom is alive and device is NOT blocked before deletion.
    const orgStub = env.ORG_ROOMS.get(env.ORG_ROOMS.idFromName(orgRoomName(orgId)));
    expect(await orgStub.isDeviceBlockedForUser(memberDeviceId, memberId)).toBe(false);

    // Deliver WorkOS organization.deleted webhook and observe ORG_PURGE workflow!
    await using orgPurges = await introspectWorkflow(env.ORG_PURGE);
    await webhook("organization.deleted", {
      object: "organization",
      id: orgId,
      name: `Org ${orgId}`,
      external_id: null,
      domains: [],
      created_at: "2026-10-01T10:00:00.000Z",
      updated_at: "2026-10-04T10:00:00.000Z"
    });

    const instances = await orgPurges.get();
    expect(instances).toHaveLength(1);
    await instances[0]!.waitForStatus("complete");
    const whInstanceStatus = await (await env.ORG_PURGE.get(`orgdel_wh_${orgId}`)).status();
    expect(whInstanceStatus.status).toBe("complete");

    // Duplicate WorkOS webhook retry MUST succeed idempotently (HTTP 200) without failing on duplicate workflow id!
    await webhook("organization.deleted", {
      object: "organization",
      id: orgId,
      name: `Org ${orgId}`,
      external_id: null,
      domains: [],
      created_at: "2026-10-01T10:00:00.000Z",
      updated_at: "2026-10-04T10:00:00.000Z"
    });

    // Org Vault purgeOrg was invoked, catalog blob deleted, member's org chat & registry purged!
    const vaultCalls = await env.VAULT.calls();
    expect(vaultCalls.some((c) => c.method === "purgeOrg" && c.args[0] === orgId)).toBe(true);
    expect((await env.BLOBS.list({ prefix: `org-catalog/${orgId}/` })).objects).toHaveLength(0);
    const chatAfter = await api("GET", `/chat2/${memberChatId}/stats`, memberTok);
    expect(chatAfter.status).toBe(410);
    await chatAfter.body?.cancel();

    // OrgRoom.isDeviceBlockedForUser MUST fail closed (return true) once purged!
    expect(await orgStub.isDeviceBlockedForUser(memberDeviceId, memberId)).toBe(true);
    expect(await orgStub.isDeviceBlockedForUser("brand-new-device", adminId)).toBe(true);

    // DeviceRoom routes under the purged org MUST fail closed with 403!
    const hostRetry = await dialDeviceWs(`/org/${orgId}/device/brand-new-device/ws?role=host`, memberTok);
    expect(hostRetry.status).toBe(403);
    const statusRetry = await api("GET", `/org/${orgId}/device/brand-new-device/status`, memberTok);
    expect(statusRetry.status).toBe(403);
    await statusRetry.body?.cancel();
    const nudgeRetry = await api("POST", `/org/${orgId}/device/brand-new-device/nudge`, memberTok, {
      chatId: "any-chat"
    });
    expect(nudgeRetry.status).toBe(403);
    await nudgeRetry.body?.cancel();
  });
});
