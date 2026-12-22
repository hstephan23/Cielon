import { SELF, env } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { AUTH_USER_HEADER } from "../../src/env";
import { signWorkOsPayload } from "../../src/user-directory";
import { call, readySession, runnerToken, seedDriverHost, userBearer, waitForSession } from "./cloud-helpers";

const SECRET = "workos_whsec_test";
const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 12)}`;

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
  const stamp = "2026-12-16T10:00:00.000Z";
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
      id: `om_${crypto.randomUUID().slice(0, 12)}`,
      user_id: userId,
      organization_id: orgId,
      status: "active",
      role: { slug: role },
      created_at: stamp,
      updated_at: stamp
    });
  }
};

describe("Cloud Driver nudge, status, and Personal Cloud wake", () => {
  it("allows verified Org Cloud Drivers to nudge and check status, while blocking Viewers, wrong chatIds, and Local shares", async () => {
    const orgId = newId("org");
    const owner = { userId: newId("user_owner"), orgId };
    const driver = { userId: newId("user_driver"), orgId };
    const viewer = { userId: newId("user_viewer"), orgId };
    await seedOrg(orgId, [
      { userId: owner.userId, role: "admin" },
      { userId: driver.userId, role: "member" },
      { userId: viewer.userId, role: "member" }
    ]);

    const chatId = newId("chat");
    const otherChatId = newId("other");
    const deviceId = `org-cloud-${crypto.randomUUID().slice(0, 10)}`;
    await seedDriverHost(orgId, owner.userId, chatId, deviceId);

    // Owner claims d3 device room.
    const claimRes = await env.DEVICE_ROOMS.get(env.DEVICE_ROOMS.idFromName(`d3/${orgId}/${deviceId}`)).fetch(
      "https://device/claim",
      { method: "POST", headers: { [AUTH_USER_HEADER]: owner.userId } }
    );
    expect(claimRes.status).toBe(200);

    // Share with driver + viewer (viewer-first, then promote driver).
    const shareRes = await call("PUT", `/org/${orgId}/shares/${chatId}`, userBearer(owner), {
      title: "Org Cloud Shared",
      hostDeviceId: deviceId,
      hostKind: "org_cloud",
      members: [
        { userId: driver.userId, role: "viewer" },
        { userId: viewer.userId, role: "viewer" }
      ]
    });
    expect(shareRes.status, await shareRes.clone().text()).toBe(200);
    const promoteRes = await call("POST", `/org/${orgId}/shares/${chatId}/members`, userBearer(owner), {
      userId: driver.userId,
      role: "driver"
    });
    expect(promoteRes.status, await promoteRes.clone().text()).toBe(200);

    // Driver nudges using JSON body only (same shape as doc_host_delivery.rs).
    const driverNudge = await call(
      "POST",
      `/device/${deviceId}/nudge`,
      userBearer(driver),
      { chatId },
      { "x-zeron-device-v3": "1" }
    );
    expect(driverNudge.status, await driverNudge.clone().text()).toBe(200);
    expect(await driverNudge.json()).toMatchObject({ queued: true });

    // Driver can check device status when scoped to the shared chat.
    const driverStatus = await call(
      "GET",
      `/device/${deviceId}/status?chatId=${encodeURIComponent(chatId)}`,
      userBearer(driver),
      undefined,
      { "x-zeron-device-v3": "1" }
    );
    expect(driverStatus.status, await driverStatus.clone().text()).toBe(200);

    // Driver cannot nudge a DIFFERENT chatId even if query string names the authorized chat.
    const spoofNudge = await call(
      "POST",
      `/device/${deviceId}/nudge?chatId=${encodeURIComponent(chatId)}`,
      userBearer(driver),
      { chatId: otherChatId },
      { "x-zeron-device-v3": "1" }
    );
    expect(spoofNudge.status).toBe(403);

    // Viewer is refused on both nudge and status.
    const viewerNudge = await call(
      "POST",
      `/device/${deviceId}/nudge`,
      userBearer(viewer),
      { chatId },
      { "x-zeron-device-v3": "1" }
    );
    expect(viewerNudge.status).toBe(403);
    const viewerStatus = await call(
      "GET",
      `/device/${deviceId}/status?chatId=${encodeURIComponent(chatId)}`,
      userBearer(viewer),
      undefined,
      { "x-zeron-device-v3": "1" }
    );
    expect(viewerStatus.status).toBe(403);

    // Local share Driver is still refused from touching DeviceRoom nudge/status.
    const localChatId = newId("localchat");
    const localDeviceId = newId("mac");
    await env.DEVICE_ROOMS.get(env.DEVICE_ROOMS.idFromName(`d3/${orgId}/${localDeviceId}`)).fetch(
      "https://device/claim",
      { method: "POST", headers: { [AUTH_USER_HEADER]: owner.userId } }
    );
    const localShare = await call("PUT", `/org/${orgId}/shares/${localChatId}`, userBearer(owner), {
      title: "Local Thread",
      hostDeviceId: localDeviceId,
      hostKind: "local",
      members: [{ userId: driver.userId, role: "viewer" }]
    });
    expect(localShare.status).toBe(200);
    const localPromote = await call("POST", `/org/${orgId}/shares/${localChatId}/members`, userBearer(owner), {
      userId: driver.userId,
      role: "driver",
      confirmLocalDriver: true
    });
    expect(localPromote.status).toBe(200);
    const localDriverNudge = await call(
      "POST",
      `/device/${localDeviceId}/nudge`,
      userBearer(driver),
      { chatId: localChatId },
      { "x-zeron-device-v3": "1" }
    );
    expect(localDriverNudge.status).toBe(403);
  });

  it("wakes an owner's sleeping Personal Cloud session when a verified Driver nudges or manually wakes it", async () => {
    const orgId = newId("org");
    const owner = { userId: newId("user_alice"), orgId };
    const driver = { userId: newId("user_bob"), orgId };
    const viewer = { userId: newId("user_carol"), orgId };
    await seedOrg(orgId, [
      { userId: owner.userId, role: "admin" },
      { userId: driver.userId, role: "member" },
      { userId: viewer.userId, role: "member" }
    ]);

    const s = await readySession(owner, newId("pchat"));

    // Share Personal Cloud session and promote Bob to Driver (automatically isolates reach).
    const shareRes = await call("PUT", `/org/${orgId}/shares/${s.chatId}`, userBearer(owner), {
      title: "Personal Cloud Shared",
      hostDeviceId: s.deviceId,
      hostKind: "personal_cloud",
      members: [
        { userId: driver.userId, role: "viewer" },
        { userId: viewer.userId, role: "viewer" }
      ]
    });
    expect(shareRes.status, await shareRes.clone().text()).toBe(200);
    const promoteRes = await call("POST", `/org/${orgId}/shares/${s.chatId}/members`, userBearer(owner), {
      userId: driver.userId,
      role: "driver"
    });
    expect(promoteRes.status, await promoteRes.clone().text()).toBe(200);

    // Put Alice's Personal Cloud sandbox to sleep.
    const sleepRes = await call("POST", `/cloud/${orgId}/sessions/${s.chatId}/sleep`, userBearer(owner), {});
    expect(sleepRes.status).toBe(200);
    await waitForSession(owner, s.chatId, "sleeping");

    // Viewer cannot wake Alice's Personal Cloud session.
    const viewerWake = await call("POST", `/cloud/${orgId}/sessions/${s.chatId}/wake`, userBearer(viewer), {});
    expect(viewerWake.status).toBe(404);

    // Driver cannot resize Alice's machine on wake.
    const driverResizeWake = await call("POST", `/cloud/${orgId}/sessions/${s.chatId}/wake`, userBearer(driver), {
      machine: "large"
    });
    expect(driverResizeWake.status).toBe(404);

    // Driver manual wake starts waking Alice's sleeping Personal Cloud sandbox.
    const driverWake = await call("POST", `/cloud/${orgId}/sessions/${s.chatId}/wake`, userBearer(driver), {});
    expect(driverWake.status, await driverWake.clone().text()).toBe(200);
    const woke = (await driverWake.json()) as { state: string };
    expect(["starting", "ready"]).toContain(woke.state);
    await waitForSession(owner, s.chatId, "starting");
    await runnerToken(owner, s.deviceId, s.key);
    await waitForSession(owner, s.chatId, "ready");

    // Put it back to sleep, then test Driver auto-wake via POST /device/{deviceId}/nudge!
    const sleepRes2 = await call("POST", `/cloud/${orgId}/sessions/${s.chatId}/sleep`, userBearer(owner), {});
    expect(sleepRes2.status).toBe(200);
    await waitForSession(owner, s.chatId, "sleeping");

    const nudgeRes = await call(
      "POST",
      `/device/${s.deviceId}/nudge`,
      userBearer(driver),
      { chatId: s.chatId },
      { "x-zeron-device-v3": "1" }
    );
    expect(nudgeRes.status, await nudgeRes.clone().text()).toBe(200);
    expect(await nudgeRes.json()).toMatchObject({ queued: true });
    await waitForSession(owner, s.chatId, "starting");
    await runnerToken(owner, s.deviceId, s.key);
    await waitForSession(owner, s.chatId, "ready");
  });
});
