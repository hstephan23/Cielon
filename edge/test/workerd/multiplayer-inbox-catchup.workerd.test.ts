import { SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import type { ChatVisitCursor, OrgNotification, SessionComment } from "../../src/share-types";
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

interface OrgWsClient {
  socket: WebSocket;
  messages: Array<Record<string, unknown>>;
  nextMatching: (pred: (m: Record<string, unknown>) => boolean) => Promise<Record<string, unknown>>;
  closedPromise: Promise<{ code: number; reason: string }>;
}

const connectOrgWs = async (orgId: string, token: string, device: string): Promise<OrgWsClient> => {
  const res = await SELF.fetch(
    `https://edge.test/org/${encodeURIComponent(orgId)}/ws?device=${encodeURIComponent(device)}`,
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
  const messages: Array<Record<string, unknown>> = [];
  const waiters: Array<() => void> = [];
  let closed: { code: number; reason: string } | undefined;
  let resolveClosed!: (c: { code: number; reason: string }) => void;
  const closedPromise = new Promise<{ code: number; reason: string }>((r) => {
    resolveClosed = r;
  });
  socket.addEventListener("message", (event) => {
    if (typeof event.data !== "string") return;
    try {
      const parsed = JSON.parse(event.data) as Record<string, unknown>;
      messages.push(parsed);
    } catch {
    }
    waiters.splice(0).forEach((w) => w());
  });
  socket.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
    resolveClosed(closed);
    waiters.splice(0).forEach((w) => w());
  });
  const nextMatching = async (
    pred: (m: Record<string, unknown>) => boolean
  ): Promise<Record<string, unknown>> => {
    for (;;) {
      const idx = messages.findIndex(pred);
      if (idx >= 0) return messages.splice(idx, 1)[0]!;
      if (closed) throw new Error(`org ws closed (${closed.code}: ${closed.reason})`);
      await new Promise<void>((resolve) => waiters.push(resolve));
    }
  };
  return { socket, messages, nextMatching, closedPromise };
};

interface NotifPageResponse {
  notifications: OrgNotification[];
  unreadCount: number;
  hasMore: boolean;
  nextCursor: { beforeCreatedAt: number; beforeId: string } | null;
}

describe("Multiplayer Personal Inbox & Catch-Up Visits (Milestone 3)", () => {
  it("paginates past 100 notifications with authoritative unreadCount and converges durable read acks across sockets and reconnect", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const chatId = newId("chat");

    const putRes = await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
      hostDeviceId: "mac-host",
      hostKind: "local",
      title: "High-volume thread",
      orgRole: "none",
      members: [{ userId: viewerId, role: "viewer" }]
    });
    expect(putRes.status).toBe(200);
    await putRes.body?.cancel();

    // 1 invite notification already created; add 114 mention notifications => 115 total unread.
    for (let i = 0; i < 114; i++) {
      const mRes = await api("POST", `/chat2/${chatId}/mentions`, ownerTok, {
        messageId: `msg_${String(i).padStart(4, "0")}`,
        mentions: [viewerId],
        bodyPreview: `Ping #${i}`
      });
      expect(mRes.status).toBe(200);
      await mRes.body?.cancel();
    }

    const ws1 = await connectOrgWs(orgId, viewerTok, "dev-1");
    const hello1 = await ws1.nextMatching((m) => m.type === "hello");
    expect(hello1.unreadCount).toBe(115);
    expect(Array.isArray(hello1.unreadNotifications)).toBe(true);
    expect((hello1.unreadNotifications as OrgNotification[]).length).toBe(50);

    const ws2 = await connectOrgWs(orgId, viewerTok, "dev-2");
    const hello2 = await ws2.nextMatching((m) => m.type === "hello");
    expect(hello2.unreadCount).toBe(115);

    // Paginate through all 115 items in pages of 40 without duplicates or truncation at 100.
    const seen = new Set<string>();
    const allIds: string[] = [];
    let cursor: { beforeCreatedAt: number; beforeId: string } | null = null;
    let pages = 0;
    for (;;) {
      pages += 1;
      const qs = new URLSearchParams({ limit: "40" });
      if (cursor) {
        qs.set("beforeCreatedAt", String(cursor.beforeCreatedAt));
        qs.set("beforeId", cursor.beforeId);
      }
      const res = await api("GET", `/org/${orgId}/notifications?${qs.toString()}`, viewerTok);
      expect(res.status).toBe(200);
      const page = (await res.json()) as NotifPageResponse;
      expect(page.unreadCount).toBe(115);
      for (const n of page.notifications) {
        expect(seen.has(n.id)).toBe(false);
        seen.add(n.id);
        allIds.push(n.id);
      }
      if (!page.hasMore) {
        expect(page.nextCursor).toBeNull();
        break;
      }
      expect(page.nextCursor).not.toBeNull();
      cursor = page.nextCursor;
    }
    expect(pages).toBe(3);
    expect(allIds.length).toBe(115);

    // Durable single-item read acknowledgement converges on BOTH live sockets.
    const firstId = allIds[0]!;
    const readOneRes = await api("POST", `/org/${orgId}/notifications/${firstId}/read`, viewerTok);
    expect(readOneRes.status).toBe(200);
    const readOne = (await readOneRes.json()) as { ok: boolean; id: string; readAt: number; unreadCount: number };
    expect(readOne.ok).toBe(true);
    expect(readOne.unreadCount).toBe(114);

    const sync1 = await ws1.nextMatching((m) => m.type === "notifications_sync");
    const sync2 = await ws2.nextMatching((m) => m.type === "notifications_sync");
    expect(sync1.unreadCount).toBe(114);
    expect(sync1.readIds).toEqual([firstId]);
    expect(sync2.unreadCount).toBe(114);

    // Durable mark-all-read converges to 0 across live sockets and fresh reconnect.
    const readAllRes = await api("POST", `/org/${orgId}/notifications/read-all`, viewerTok, {});
    expect(readAllRes.status).toBe(200);
    const readAll = (await readAllRes.json()) as { ok: boolean; markedCount: number; unreadCount: number };
    expect(readAll.ok).toBe(true);
    expect(readAll.markedCount).toBe(114);
    expect(readAll.unreadCount).toBe(0);

    const syncAll1 = await ws1.nextMatching((m) => m.type === "notifications_sync" && m.unreadCount === 0);
    const syncAll2 = await ws2.nextMatching((m) => m.type === "notifications_sync" && m.unreadCount === 0);
    expect(syncAll1.readAll).toBe(true);
    expect(syncAll2.readAll).toBe(true);

    const ws3 = await connectOrgWs(orgId, viewerTok, "dev-3");
    const hello3 = await ws3.nextMatching((m) => m.type === "hello");
    expect(hello3.unreadCount).toBe(0);
    expect(hello3.unreadNotifications).toEqual([]);

    ws1.socket.close();
    ws2.socket.close();
    ws3.socket.close();
  });

  it("filters and purges BOTH historical read and unread notifications on member removal, org restriction, unshare, and org revocation", async () => {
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

    const chatDirect = newId("chat_direct");
    const chatOrgWide = newId("chat_org");
    const chatUnshare = newId("chat_unshare");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatDirect}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          title: "Direct thread",
          orgRole: "none",
          members: [
            { userId: viewerAId, role: "viewer" },
            { userId: viewerBId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatOrgWide}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          title: "Org-wide thread",
          orgRole: "viewer",
          members: []
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatUnshare}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          title: "Unshare thread",
          orgRole: "none",
          members: [
            { userId: viewerAId, role: "viewer" },
            { userId: viewerBId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    // Seed mentions across all 3 chats for viewerA and viewerB
    for (const cid of [chatDirect, chatOrgWide, chatUnshare]) {
      const mRes = await api("POST", `/chat2/${cid}/mentions`, ownerTok, {
        messageId: `m_${cid}`,
        mentions: [viewerAId, viewerBId],
        bodyPreview: `Secret details for ${cid}`
      });
      expect(mRes.status).toBe(200);
      await mRes.body?.cancel();
    }

    // Mark ONE notification from each chat as READ for viewerA so both read & unread exist!
    const beforePage = (await (await api("GET", `/org/${orgId}/notifications?limit=50`, viewerATok)).json()) as NotifPageResponse;
    const directReadId = beforePage.notifications.find((n) => n.chatId === chatDirect && n.kind === "mention")!.id;
    const orgWideReadId = beforePage.notifications.find((n) => n.chatId === chatOrgWide && n.kind === "mention")!.id;
    const unshareReadId = beforePage.notifications.find((n) => n.chatId === chatUnshare && n.kind === "mention")!.id;
    for (const nid of [directReadId, orgWideReadId, unshareReadId]) {
      expect((await api("POST", `/org/${orgId}/notifications/${nid}/read`, viewerATok)).status).toBe(200);
    }

    const wsA = await connectOrgWs(orgId, viewerATok, "dev-a");
    await wsA.nextMatching((m) => m.type === "hello");
    const wsB = await connectOrgWs(orgId, viewerBTok, "dev-b");
    await wsB.nextMatching((m) => m.type === "hello");

    // 1) Remove viewerA from chatDirect -> BOTH read mention AND unread invite for chatDirect must disappear!
    expect((await api("DELETE", `/org/${orgId}/shares/${chatDirect}/members/${viewerAId}`, ownerTok)).status).toBe(200);
    const syncDirect = await wsA.nextMatching(
      (m) => m.type === "notifications_sync" && m.clearedChatId === chatDirect
    );
    expect(typeof syncDirect.unreadCount).toBe("number");
    const afterDirect = (await (await api("GET", `/org/${orgId}/notifications?limit=50`, viewerATok)).json()) as NotifPageResponse;
    expect(afterDirect.notifications.some((n) => n.chatId === chatDirect)).toBe(false);
    expect((await api("POST", `/org/${orgId}/notifications/${directReadId}/read`, viewerATok)).status).toBe(404);

    // 2) Restrict chatOrgWide from org_role='viewer' to org_role='none' -> historical read mention vanishes!
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatOrgWide}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          title: "Org-wide thread",
          orgRole: "none",
          members: []
        })
      ).status
    ).toBe(200);
    const afterRestrict = (await (await api("GET", `/org/${orgId}/notifications?limit=50`, viewerATok)).json()) as NotifPageResponse;
    expect(afterRestrict.notifications.some((n) => n.chatId === chatOrgWide)).toBe(false);

    // 3) Unshare chatUnshare completely -> BOTH read & unread notifications vanish!
    expect((await api("DELETE", `/org/${orgId}/shares/${chatUnshare}`, ownerTok)).status).toBe(200);
    const afterUnshare = (await (await api("GET", `/org/${orgId}/notifications?limit=50`, viewerATok)).json()) as NotifPageResponse;
    expect(afterUnshare.notifications.some((n) => n.chatId === chatUnshare)).toBe(false);
    expect(afterUnshare.unreadCount).toBe(0);

    // 4) Org revocation for viewerB closes socket and blocks all future notification reads
    await webhook("organization_membership.deleted", {
      object: "organization_membership",
      id: `om_${viewerBId}_${orgId}`,
      user_id: viewerBId,
      organization_id: orgId,
      status: "inactive",
      role: { slug: "member" },
      created_at: "2026-10-01T10:00:00.000Z",
      updated_at: "2026-10-01T11:00:00.000Z"
    });
    const closedB = await wsB.closedPromise;
    expect(closedB.code).toBe(4403);
    const revokedListRes = await api("GET", `/org/${orgId}/notifications`, viewerBTok);
    expect(revokedListRes.status).toBe(403);
    await revokedListRes.body?.cancel();

    wsA.socket.close();
  });

  it("delivers review_request and pending_decision strictly to authorized roles and respects ownerOnlyApprovals and demotion", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    const viewerId = newUserId("viewer");
    const outsiderId = newUserId("outsider");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" },
      { userId: viewerId, role: "member" },
      { userId: outsiderId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const driverTok = bearerOf(driverId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const outsiderTok = bearerOf(outsiderId, orgId);
    const chatId = newId("chat_local");

    // Local shared thread with Driver + Viewer (local approvals are ALWAYS owner-only!)
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          title: "Local auth review",
          orgRole: "none",
          members: [
            { userId: driverId, role: "viewer" },
            { userId: viewerId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          confirmLocalDriver: true,
          title: "Local auth review",
          orgRole: "none",
          ownerOnlyApprovals: true,
          members: [
            { userId: driverId, role: "driver" },
            { userId: viewerId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);

    // 1) Viewer posts a comment with requestReview=true -> Owner & Driver get review_request, Viewer & Outsider do NOT.
    const cmtRes = await api("POST", `/chat2/${chatId}/comments`, viewerTok, {
      body: "Please review this token expiry check",
      requestReview: true,
      anchor: {
        kind: "code",
        filePath: "src/auth.rs",
        startLine: 10,
        endLine: 15,
        revision: "abc123",
        excerpt: "check_exp(&claims)"
      }
    });
    expect(cmtRes.status).toBe(200);
    const { comment } = (await cmtRes.json()) as { comment: SessionComment };

    // Duplicate explicit request-review while unread deduplicates cleanly
    const dupReq = await api("POST", `/chat2/${chatId}/comments/${comment.id}/request-review`, viewerTok, {});
    expect(dupReq.status).toBe(200);
    const dupJson = (await dupReq.json()) as { ok: boolean; notified: number };
    expect(dupJson.notified).toBe(0);

    const ownerNotes = (await (await api("GET", `/org/${orgId}/notifications?kind=review_request`, ownerTok)).json()) as NotifPageResponse;
    const driverNotes = (await (await api("GET", `/org/${orgId}/notifications?kind=review_request`, driverTok)).json()) as NotifPageResponse;
    const viewerNotes = (await (await api("GET", `/org/${orgId}/notifications?kind=review_request`, viewerTok)).json()) as NotifPageResponse;
    const outsiderNotes = (await (await api("GET", `/org/${orgId}/notifications?kind=review_request`, outsiderTok)).json()) as NotifPageResponse;
    expect(ownerNotes.notifications.length).toBe(1);
    expect(ownerNotes.notifications[0]!.payload.commentId).toBe(comment.id);
    expect(ownerNotes.notifications[0]!.payload.anchorKind).toBe("code");
    expect(driverNotes.notifications.length).toBe(1);
    expect(viewerNotes.notifications.length).toBe(0);
    expect(outsiderNotes.notifications.length).toBe(0);

    // 2) Viewer CANNOT spoof pending_decision
    const spoofRes = await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, viewerTok, {
      decisionId: "dec_spoof",
      decisionKind: "approval",
      promptPreview: "Run rm -rf"
    });
    expect(spoofRes.status).toBe(403);
    await spoofRes.body?.cancel();

    // 3) Owner-only approval on local thread -> ONLY Owner receives pending_decision (NOT Driver, NOT Viewer)
    const approvalRes = await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, ownerTok, {
      decisionId: "dec_local_approve",
      decisionKind: "approval",
      toolName: "shell",
      promptPreview: "Run cargo test"
    });
    expect(approvalRes.status).toBe(200);
    const approvalJson = (await approvalRes.json()) as { ok: boolean; notified: number };
    expect(approvalJson.notified).toBe(1);

    // Duplicate decisionId is idempotent
    const approvalDup = await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, ownerTok, {
      decisionId: "dec_local_approve",
      decisionKind: "approval",
      toolName: "shell",
      promptPreview: "Run cargo test"
    });
    expect(approvalDup.status).toBe(200);
    expect(((await approvalDup.json()) as { notified: number }).notified).toBe(0);

    // 4) Non-approval question -> Owner AND Driver receive pending_decision (NOT Viewer)
    const questionRes = await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, ownerTok, {
      decisionId: "dec_question",
      decisionKind: "question",
      promptPreview: "Use RS256 or EdDSA?"
    });
    expect(questionRes.status).toBe(200);
    expect(((await questionRes.json()) as { notified: number }).notified).toBe(2);

    const ownerDecs = (await (await api("GET", `/org/${orgId}/notifications?kind=pending_decision`, ownerTok)).json()) as NotifPageResponse;
    const driverDecs = (await (await api("GET", `/org/${orgId}/notifications?kind=pending_decision`, driverTok)).json()) as NotifPageResponse;
    const viewerDecs = (await (await api("GET", `/org/${orgId}/notifications?kind=pending_decision`, viewerTok)).json()) as NotifPageResponse;
    expect(ownerDecs.notifications.map((n) => n.payload.decisionId).sort()).toEqual([
      "dec_local_approve",
      "dec_question"
    ]);
    expect(driverDecs.notifications.map((n) => n.payload.decisionId)).toEqual(["dec_question"]);
    expect(viewerDecs.notifications.length).toBe(0);

    // 5) Driver CANNOT clear an owner-only approval alert; only Owner (or host runner) may clear it,
    //    and a delayed duplicate POST after clear NEVER reopens the resolved decision!
    const driverClearRes = await api(
      "DELETE",
      `/org/${orgId}/shares/${chatId}/pending-decision/dec_local_approve`,
      driverTok
    );
    expect(driverClearRes.status).toBe(403);
    await driverClearRes.body?.cancel();
    const stillPending = (await (await api("GET", `/org/${orgId}/notifications?kind=pending_decision`, ownerTok)).json()) as NotifPageResponse;
    expect(stillPending.notifications.map((n) => n.payload.decisionId)).toContain("dec_local_approve");

    const clearRes = await api("DELETE", `/org/${orgId}/shares/${chatId}/pending-decision/dec_local_approve`, ownerTok);
    expect(clearRes.status).toBe(200);
    expect(((await clearRes.json()) as { cleared: number }).cleared).toBe(1);
    const ownerDecsAfterClear = (await (await api("GET", `/org/${orgId}/notifications?kind=pending_decision`, ownerTok)).json()) as NotifPageResponse;
    expect(ownerDecsAfterClear.notifications.map((n) => n.payload.decisionId)).toEqual(["dec_question"]);

    const lateDup = await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, ownerTok, {
      decisionId: "dec_local_approve",
      decisionKind: "approval",
      toolName: "shell",
      promptPreview: "Run cargo test"
    });
    expect(lateDup.status).toBe(200);
    expect(((await lateDup.json()) as { notified: number }).notified).toBe(0);
    const ownerDecsAfterLateDup = (await (await api("GET", `/org/${orgId}/notifications?kind=pending_decision`, ownerTok)).json()) as NotifPageResponse;
    expect(ownerDecsAfterLateDup.notifications.map((n) => n.payload.decisionId)).toEqual(["dec_question"]);

    // 6) Demoting Driver -> Viewer purges Driver's review_request AND pending_decision notifications immediately!
    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          title: "Local auth review",
          orgRole: "none",
          members: [
            { userId: driverId, role: "viewer" },
            { userId: viewerId, role: "viewer" }
          ]
        })
      ).status
    ).toBe(200);
    const driverAfterDemote = (await (await api("GET", `/org/${orgId}/notifications`, driverTok)).json()) as NotifPageResponse;
    expect(driverAfterDemote.notifications.some((n) => n.kind === "review_request" || n.kind === "pending_decision")).toBe(false);
  });

  it("keeps per-viewer catch-up visit cursors monotonic, isolated per user, separate from notification read status, and purged on revocation", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const viewerTok = bearerOf(viewerId, orgId);
    const chatId = newId("chat_visits");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          title: "Catch-up thread",
          orgRole: "none",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    // Create an unread mention for viewer so we can prove visit updates and notification reads stay separate
    expect(
      (
        await api("POST", `/chat2/${chatId}/mentions`, ownerTok, {
          messageId: "m_1",
          mentions: [viewerId],
          bodyPreview: "Check this out"
        })
      ).status
    ).toBe(200);

    const wsViewer = await connectOrgWs(orgId, viewerTok, "dev-v1");
    await wsViewer.nextMatching((m) => m.type === "hello");
    const wsOwner = await connectOrgWs(orgId, ownerTok, "dev-o1");
    await wsOwner.nextMatching((m) => m.type === "hello");

    const t1 = Date.now() - 5_000;
    const t2 = Date.now() - 1_000;

    // Viewer records visit cursor -> does NOT mark viewer's unread notifications read, and does NOT touch owner!
    const v1Res = await api("PUT", `/org/${orgId}/visits/${chatId}`, viewerTok, {
      visitedAt: t2,
      lastMessageId: "m_2",
      lastCommentSeq: 5,
      lastReactionSeq: 2
    });
    expect(v1Res.status).toBe(200);
    const { visit: v1 } = (await v1Res.json()) as { visit: ChatVisitCursor };
    expect(v1.lastMessageId).toBe("m_2");
    expect(v1.lastCommentSeq).toBe(5);
    expect(v1.lastReactionSeq).toBe(2);

    const wsUpdate = await wsViewer.nextMatching((m) => m.type === "visit_update");
    expect((wsUpdate.visit as ChatVisitCursor).lastMessageId).toBe("m_2");

    // Monotonicity: attempting to rewind visit cursor with older timestamp OR equal timestamp + lower watermarks must NOT regress!
    const rewindRes = await api("PUT", `/org/${orgId}/visits/${chatId}`, viewerTok, {
      visitedAt: t1,
      lastMessageId: "m_1",
      lastCommentSeq: 2,
      lastReactionSeq: 1
    });
    expect(rewindRes.status).toBe(200);
    const { visit: vAfterRewind } = (await rewindRes.json()) as { visit: ChatVisitCursor };
    expect(vAfterRewind.lastVisitedAt).toBe(t2);
    expect(vAfterRewind.lastMessageId).toBe("m_2");
    expect(vAfterRewind.lastCommentSeq).toBe(5);
    expect(vAfterRewind.lastReactionSeq).toBe(2);

    const sameMsOlder = await api("PUT", `/org/${orgId}/visits/${chatId}`, viewerTok, {
      visitedAt: t2,
      lastMessageId: "m_earlier",
      lastCommentSeq: 3,
      lastReactionSeq: 1
    });
    expect(sameMsOlder.status).toBe(200);
    const { visit: vAfterTie } = (await sameMsOlder.json()) as { visit: ChatVisitCursor };
    expect(vAfterTie.lastMessageId).toBe("m_2");
    expect(vAfterTie.lastCommentSeq).toBe(5);
    expect(vAfterTie.lastReactionSeq).toBe(2);

    const sameMsExactTie = await api("PUT", `/org/${orgId}/visits/${chatId}`, viewerTok, {
      visitedAt: t2,
      lastMessageId: "m_other",
      lastCommentSeq: 5,
      lastReactionSeq: 2
    });
    expect(sameMsExactTie.status).toBe(200);
    const { visit: vAfterExactTie } = (await sameMsExactTie.json()) as { visit: ChatVisitCursor };
    expect(vAfterExactTie.lastMessageId).toBe("m_2");

    // Viewer's unread notifications are STILL unread (visit cursor never alters notification readAt)
    const viewerNotifs = (await (await api("GET", `/org/${orgId}/notifications`, viewerTok)).json()) as NotifPageResponse;
    expect(viewerNotifs.unreadCount).toBe(2); // share_invited + mention

    // Marking all viewer notifications read NEVER alters viewer's visit cursor!
    expect((await api("POST", `/org/${orgId}/notifications/read-all`, viewerTok, {})).status).toBe(200);
    const visitsAfterReadAll = (await (await api("GET", `/org/${orgId}/visits`, viewerTok)).json()) as {
      visits: ChatVisitCursor[];
    };
    expect(visitsAfterReadAll.visits.length).toBe(1);
    expect(visitsAfterReadAll.visits[0]!.lastCommentSeq).toBe(5);

    // Owner's visit history is completely separate (empty until owner records their own visit)
    const ownerVisits = (await (await api("GET", `/org/${orgId}/visits`, ownerTok)).json()) as {
      visits: ChatVisitCursor[];
    };
    expect(ownerVisits.visits).toEqual([]);
    expect(wsOwner.messages.some((m) => m.type === "visit_update")).toBe(false);

    // Removing viewer from the share purges viewer's visit cursor and rejects subsequent writes
    expect((await api("DELETE", `/org/${orgId}/shares/${chatId}/members/${viewerId}`, ownerTok)).status).toBe(200);
    const viewerVisitsRevoked = (await (await api("GET", `/org/${orgId}/visits`, viewerTok)).json()) as {
      visits: ChatVisitCursor[];
    };
    expect(viewerVisitsRevoked.visits).toEqual([]);
    const putRevoked = await api("PUT", `/org/${orgId}/visits/${chatId}`, viewerTok, {
      visitedAt: Date.now(),
      lastMessageId: "m_3",
      lastCommentSeq: 6
    });
    expect(putRevoked.status).toBe(404);
    await putRevoked.body?.cancel();

    wsViewer.socket.close();
    wsOwner.socket.close();
  });

  it("persists pending decisions across OrgRoom WS reconnect, clears on run exit, and rejects late POST replays after reconnect", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const driverId = newUserId("driver");
    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: driverId, role: "member" }
    ]);
    const ownerTok = bearerOf(ownerId, orgId);
    const chatId = newId("chat_reconn");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: "mac-host",
          hostKind: "local",
          title: "Reconnect pending approval",
          orgRole: "none",
          members: [{ userId: driverId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const decisionId = "dec_reconn_1";
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, ownerTok, {
          decisionId,
          decisionKind: "approval",
          toolName: "Bash",
          promptPreview: "Run migration script?"
        })
      ).status
    ).toBe(200);

    // First socket connects and sees the pending approval in hello.
    const ws1 = await connectOrgWs(orgId, ownerTok, "dev-1");
    const hello1 = await ws1.nextMatching((m) => m.type === "hello");
    expect(hello1.unreadCount).toBe(1);
    expect(
      (hello1.unreadNotifications as OrgNotification[]).some(
        (n) => n.kind === "pending_decision" && n.payload?.decisionId === decisionId
      )
    ).toBe(true);

    // Disconnect and reconnect while still pending -> still present in hello with identical count.
    ws1.socket.close();
    await ws1.closedPromise;
    const ws2 = await connectOrgWs(orgId, ownerTok, "dev-1");
    const hello2 = await ws2.nextMatching((m) => m.type === "hello");
    expect(hello2.unreadCount).toBe(1);
    expect(
      (hello2.unreadNotifications as OrgNotification[]).some(
        (n) => n.kind === "pending_decision" && n.payload?.decisionId === decisionId
      )
    ).toBe(true);

    // Run exits / stops -> DELETE clears the decision and emits notifications_sync with clearedIds.
    const delRes = await api("DELETE", `/org/${orgId}/shares/${chatId}/pending-decision/${decisionId}`, ownerTok);
    expect(delRes.status).toBe(200);
    const syncClear = await ws2.nextMatching(
      (m) => m.type === "notifications_sync" && Array.isArray(m.clearedIds) && (m.clearedIds as string[]).length === 1
    );
    expect(syncClear.unreadCount).toBe(0);

    // Reconnect after clear + delayed late POST replay -> stays cleared, never resurrected.
    ws2.socket.close();
    await ws2.closedPromise;
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, ownerTok, {
          decisionId,
          decisionKind: "approval",
          toolName: "Bash",
          promptPreview: "Run migration script?"
        })
      ).status
    ).toBe(200);

    const ws3 = await connectOrgWs(orgId, ownerTok, "dev-1");
    const hello3 = await ws3.nextMatching((m) => m.type === "hello");
    expect(hello3.unreadCount).toBe(0);
    expect(hello3.unreadNotifications).toEqual([]);
    ws3.socket.close();
  });

  it("allows Cloud Runners to POST and DELETE /org/:orgId/shares/:chatId/pending-decision for their hosted share", async () => {
    const orgId = newId("org");
    const ownerId = newUserId("owner");
    const viewerId = newUserId("viewer");

    await seedOrg(orgId, [
      { userId: ownerId, role: "admin" },
      { userId: viewerId, role: "member" }
    ]);

    const ownerTok = bearerOf(ownerId, orgId);
    const runnerDevice = `cloud-${crypto.randomUUID().slice(0, 8)}`;
    const runnerTok = `runner:${ownerId}@${orgId}:${runnerDevice}`;
    const otherRunnerTok = `runner:${ownerId}@${orgId}:cloud-other`;
    const chatId = newId("chat_runner_pd");

    expect(
      (
        await api("PUT", `/org/${orgId}/shares/${chatId}`, ownerTok, {
          hostDeviceId: runnerDevice,
          hostKind: "personal_cloud",
          title: "Cloud runner pending decision",
          orgRole: "none",
          members: [{ userId: viewerId, role: "viewer" }]
        })
      ).status
    ).toBe(200);

    const ownerWs = await connectOrgWs(orgId, ownerTok, "owner-ui");
    await ownerWs.nextMatching((m) => m.type === "hello");

    const decisionId = "dec_cloud_1";
    const postRes = await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, runnerTok, {
      decisionId,
      decisionKind: "approval",
      toolName: "Bash",
      promptPreview: "Deploy edge worker?"
    });
    expect(postRes.status).toBe(200);

    const notifMsg = await ownerWs.nextMatching(
      (m) => m.type === "notification" && (m.notification as OrgNotification)?.kind === "pending_decision"
    );
    expect((notifMsg.notification as OrgNotification).payload?.decisionId).toBe(decisionId);

    // A runner from a different device not hosting the chat is still refused by runnerChatGate (403).
    expect(
      (
        await api("POST", `/org/${orgId}/shares/${chatId}/pending-decision`, otherRunnerTok, {
          decisionId: "dec_bad",
          decisionKind: "approval"
        })
      ).status
    ).toBe(403);

    // Hosting runner clears the pending decision via DELETE.
    const delRes = await api("DELETE", `/org/${orgId}/shares/${chatId}/pending-decision/${decisionId}`, runnerTok);
    expect(delRes.status).toBe(200);
    const clearedMsg = await ownerWs.nextMatching(
      (m) => m.type === "notifications_sync" && Array.isArray(m.clearedIds) && (m.clearedIds as string[]).length === 1
    );
    expect(clearedMsg.unreadCount).toBe(0);

    ownerWs.socket.close();
  });
});
