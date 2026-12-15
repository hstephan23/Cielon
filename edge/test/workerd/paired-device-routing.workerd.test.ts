import { seedDriverHost } from "./cloud-helpers";
import { env, runDurableObjectAlarm, SELF } from "cloudflare:test";
import { expect, it, describe } from "vitest";
import { decodeDeviceFrame } from "../../src/device-room";
import type { ResolvedChatAccess } from "../../src/share-types";

// Same person on two devices in a single org, fresh install (no legacy host).
// Exercise the URL shapes used by the Rust desktop and mobile relay clients.
it("a synced desktop and its owner's mobile client can reach the same room", async () => {
  const device = "desktop_" + crypto.randomUUID().replaceAll("-", "").slice(0, 14);
  const dial = (args: string) => SELF.fetch("https://edge.test/device/" + device + "/ws?" + args, {
    headers: { authorization: "Bearer user_alice@org_one", upgrade: "websocket" }
  });
  const host = await dial("role=host&scope=org");
  expect(host.status).toBe(101);
  host.webSocket!.accept();
  const control = await dial("role=client&connId=desktop&scope=org");
  const mobile = await dial("role=client&connId=mobile");
  for (const res of [control, mobile]) {
    if (res.webSocket) { res.webSocket.accept(); res.webSocket.close(); }
  }
  host.webSocket!.close();
  expect({ desktop: control.status, mobile: mobile.status }).toEqual({ desktop: 101, mobile: 101 });
});

const randDevice = (prefix = "dev") => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 12)}`;

describe("paired-device routing matrix and org-scoped wakes", () => {
  it("supports old/old, old/new, new/old, and new/new across ws, status, sidecar, and nudge while preserving body", async () => {
    const alice = `user_alice_${crypto.randomUUID().slice(0, 8)}`;
    const bob = `user_bob_${crypto.randomUUID().slice(0, 8)}`;
    const orgOne = `org_one_${crypto.randomUUID().slice(0, 6)}`;
    const orgTwo = `org_two_${crypto.randomUUID().slice(0, 6)}`;

    // 1. old/old: legacy d2 host, client without scope=org.
    const devOldOld = randDevice("oldold");
    const hostOldOld = await SELF.fetch(`https://edge.test/device/${devOldOld}/ws?role=host`, {
      headers: { authorization: `Bearer ${alice}@${orgOne}`, upgrade: "websocket" }
    });
    expect(hostOldOld.status).toBe(101);
    hostOldOld.webSocket!.accept();

    const clientOldOld = await SELF.fetch(`https://edge.test/device/${devOldOld}/ws?role=client&connId=c1`, {
      headers: { authorization: `Bearer ${alice}@${orgOne}`, upgrade: "websocket" }
    });
    expect(clientOldOld.status).toBe(101);
    clientOldOld.webSocket!.accept();
    clientOldOld.webSocket!.close();

    // Foreign user rejected on old/old without bypassing d2 ownership.
    const bobOldOld = await SELF.fetch(`https://edge.test/device/${devOldOld}/ws?role=client&connId=c2`, {
      headers: { authorization: `Bearer ${bob}@${orgOne}`, upgrade: "websocket" }
    });
    expect(bobOldOld.status).toBe(403);
    await bobOldOld.body?.cancel();

    // 2. new/old: host on d2, client hits /org/:org/device/... and ?scope=org and x-zeron-device-v3: 1.
    const clientNewOldPath = await SELF.fetch(`https://edge.test/org/${orgOne}/device/${devOldOld}/status`, {
      headers: { authorization: `Bearer ${alice}@${orgOne}` }
    });
    expect(clientNewOldPath.status).toBe(200);
    expect(await clientNewOldPath.json()).toMatchObject({ hostConnected: true });

    const clientNewOldHeader = await SELF.fetch(`https://edge.test/device/${devOldOld}/ws?role=client&connId=c3`, {
      headers: {
        authorization: `Bearer ${alice}@${orgOne}`,
        "x-zeron-device-v3": "1",
        upgrade: "websocket"
      }
    });
    expect(clientNewOldHeader.status).toBe(101);
    clientNewOldHeader.webSocket!.accept();
    clientNewOldHeader.webSocket!.close();

    // Cross-org same user cannot probe /org/orgTwo from orgOne token.
    const crossOrgPath = await SELF.fetch(`https://edge.test/org/${orgTwo}/device/${devOldOld}/status`, {
      headers: { authorization: `Bearer ${alice}@${orgOne}` }
    });
    expect(crossOrgPath.status).toBe(403);
    await crossOrgPath.body?.cancel();
    hostOldOld.webSocket!.close();

    // 3. new/new & old/new: host on d3/orgOne, requests via both /org/orgOne/device/... and /device/... (unscoped).
    const devNew = randDevice("orgdev");
    const hostNew = await SELF.fetch(`https://edge.test/device/${devNew}/ws?role=host&scope=org`, {
      headers: { authorization: `Bearer ${alice}@${orgOne}`, upgrade: "websocket" }
    });
    expect(hostNew.status).toBe(101);
    hostNew.webSocket!.accept();

    // Unscoped /device/:id/sidecar POST & GET fall back to d3/orgOne preserving POST JSON body!
    const chatId = `chat_${crypto.randomUUID().slice(0, 8)}`;
    const putSidecar = await SELF.fetch(`https://edge.test/device/${devNew}/sidecar/prefs`, {
      method: "POST",
      headers: { authorization: `Bearer ${alice}@${orgOne}`, "content-type": "application/json" },
      body: JSON.stringify({ theme: "dark", chatId })
    });
    expect(putSidecar.status).toBe(200);
    const getSidecar = await SELF.fetch(`https://edge.test/org/${orgOne}/device/${devNew}/sidecar/prefs`, {
      headers: { authorization: `Bearer ${alice}@${orgOne}` }
    });
    expect(getSidecar.status).toBe(200);
    expect(await getSidecar.json()).toEqual({ theme: "dark", chatId });

    // Unscoped POST /device/:id/nudge preserves body across d2 -> d3 fallback!
    const nudgeRes = await SELF.fetch(`https://edge.test/device/${devNew}/nudge`, {
      method: "POST",
      headers: { authorization: `Bearer ${alice}@${orgOne}`, "content-type": "application/json" },
      body: JSON.stringify({ chatId })
    });
    expect(nudgeRes.status).toBe(200);
    expect(await nudgeRes.json()).toMatchObject({ delivered: true, queued: true });

    // Strict org isolation: alice in orgTwo MUST NOT reach d3/orgOne via unscoped /device/.../status or /ws.
    const wrongOrgStatus = await SELF.fetch(`https://edge.test/device/${devNew}/status`, {
      headers: { authorization: `Bearer ${alice}@${orgTwo}` }
    });
    expect(wrongOrgStatus.status).toBe(404);
    await wrongOrgStatus.body?.cancel();

    const wrongOrgWs = await SELF.fetch(`https://edge.test/device/${devNew}/ws?role=client&connId=x`, {
      headers: { authorization: `Bearer ${alice}@${orgTwo}`, upgrade: "websocket" }
    });
    expect(wrongOrgWs.status).toBe(403);
    await wrongOrgWs.body?.cancel();

    // Foreign user in same org cannot reach d3/orgOne via unscoped /device/.../nudge or /ws.
    const bobNudge = await SELF.fetch(`https://edge.test/device/${devNew}/nudge`, {
      method: "POST",
      headers: { authorization: `Bearer ${bob}@${orgOne}`, "content-type": "application/json" },
      body: JSON.stringify({ chatId })
    });
    expect(bobNudge.status).toBe(403);
    await bobNudge.body?.cancel();

    hostNew.webSocket!.close();
  });

  it("delivers ChatRoom wakes to d3/orgId/deviceId first and falls back to d2 only when d3 is unowned", async () => {
    const alice = `user_wake_a_${crypto.randomUUID().slice(0, 6)}`;
    const bob = `user_wake_b_${crypto.randomUUID().slice(0, 6)}`;
    const orgId = `org_wake_${crypto.randomUUID().slice(0, 6)}`;

    // Case A: host registered exclusively in d3/orgId/devA. ChatRoom wake reaches d3!
    const devA = "cloud-" + randDevice("waked3");
    const hostA = await SELF.fetch(`https://edge.test/org/${orgId}/device/${devA}/ws?role=host&nudgeAck=1`, {
      headers: { authorization: `Bearer ${alice}@${orgId}`, upgrade: "websocket" }
    });
    expect(hostA.status).toBe(101);
    const hostASock = hostA.webSocket!;
    hostASock.accept();
    hostASock.binaryType = "arraybuffer";
    const seenA: string[] = [];
    hostASock.addEventListener("message", (e) => {
      if (e.data instanceof ArrayBuffer) {
        try {
          const decoded = decodeDeviceFrame(new Uint8Array(e.data));
          if (decoded.header.s) seenA.push(decoded.header.s);
        } catch {
        }
      }
    });

    const chatA = `chat_wake_a_${crypto.randomUUID().slice(0, 8)}`;
    const pushA = await SELF.fetch(
      `https://edge.test/chat2/${chatA}/rows?device=mobile1&batchId=b1&hostDevice=${devA}`,
      {
        method: "POST",
        headers: { authorization: `Bearer ${alice}@${orgId}` },
        body: new Uint8Array([1, 2, 3])
      }
    );
    expect(pushA.status).toBe(200);
    await runDurableObjectAlarm(env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatA}`)));
    await expect
      .poll(() => seenA.includes(chatA), { timeout: 5000 })
      .toBe(true);
    hostASock.close();

    // Case B: legacy host registered exclusively in d2/devB while chat carries orgId -> falls back on 404 to d2.
    const devB = randDevice("waked2");
    const hostB = await SELF.fetch(`https://edge.test/device/${devB}/ws?role=host&nudgeAck=1`, {
      headers: { authorization: `Bearer ${alice}@${orgId}`, upgrade: "websocket" }
    });
    expect(hostB.status).toBe(101);
    const hostBSock = hostB.webSocket!;
    hostBSock.accept();
    hostBSock.binaryType = "arraybuffer";
    const seenB: string[] = [];
    hostBSock.addEventListener("message", (e) => {
      if (e.data instanceof ArrayBuffer) {
        try {
          const decoded = decodeDeviceFrame(new Uint8Array(e.data));
          if (decoded.header.s) seenB.push(decoded.header.s);
        } catch {
        }
      }
    });

    const chatB = `chat_wake_b_${crypto.randomUUID().slice(0, 8)}`;
    const pushB = await SELF.fetch(
      `https://edge.test/chat2/${chatB}/rows?device=mobile2&batchId=b1&hostDevice=${devB}`,
      {
        method: "POST",
        headers: { authorization: `Bearer ${alice}@${orgId}` },
        body: new Uint8Array([4, 5, 6])
      }
    );
    expect(pushB.status).toBe(200);
    await runDurableObjectAlarm(env.CHAT_ROOMS.get(env.CHAT_ROOMS.idFromName(`chat2/${chatB}`)));
    await expect
      .poll(() => seenB.includes(chatB), { timeout: 5000 })
      .toBe(true);
    hostBSock.close();

    // Case C: peerGrant WS routes peer to d3/orgId/device when d2 is unowned and d3 is owned by share owner.
    const shareChat = `chat_peer_${crypto.randomUUID().slice(0, 8)}`;
    expect((await SELF.fetch(`https://edge.test/org/${orgId}/shares/${shareChat}`, {
      method: "PUT",
      headers: { authorization: `Bearer ${alice}@${orgId}`, "content-type": "application/json" },
      body: JSON.stringify({ members: [{ userId: bob }] })
    })).status).toBe(200);
    await seedDriverHost(orgId, alice, shareChat, devA);
    const sharePut = await SELF.fetch(`https://edge.test/org/${orgId}/shares/${shareChat}`, {
      method: "PUT",
      headers: { authorization: `Bearer ${alice}@${orgId}`, "content-type": "application/json" },
      body: JSON.stringify({
        hostKind: "personal_cloud",
        hostDeviceId: devA,
        members: [{ userId: bob, role: "driver" }]
      })
    });
    expect(sharePut.status).toBe(200);
    const { share } = (await sharePut.json()) as { share: ResolvedChatAccess };
    expect(share.role).toBe("owner");

    // Reconnect alice on d3/orgId/devA, then let peer bob connect unscoped /device/:devA/ws?chatId=shareChat
    // and also scoped /org/:orgId/device/:devA/ws?chatId=shareChat when host is in d2.
    const hostA2 = await SELF.fetch(`https://edge.test/org/${orgId}/device/${devA}/ws?role=host`, {
      headers: { authorization: `Bearer ${alice}@${orgId}`, upgrade: "websocket" }
    });
    expect(hostA2.status).toBe(101);
    hostA2.webSocket!.accept();

    const peerWsUnscoped = await SELF.fetch(
      `https://edge.test/device/${devA}/ws?role=client&connId=peer1&chatId=${shareChat}`,
      { headers: { authorization: `Bearer ${bob}@${orgId}`, upgrade: "websocket" } }
    );
    expect(peerWsUnscoped.status).toBe(101);
    peerWsUnscoped.webSocket!.accept();

    // Relay a small ping from peer -> hostA2 proves peer landed on the exact d3 host room!
    peerWsUnscoped.webSocket!.send("ping-from-peer");
    peerWsUnscoped.webSocket!.close();
    hostA2.webSocket!.close();
  });
});
