import { describe, expect, it } from "vitest";
import type { Verified } from "./auth";
import { runnerRefusal } from "./runner-policy";

const runner: Verified = { userId: "u", orgId: "o", kind: "runner", deviceId: "cloud-1" };
const user: Verified = { userId: "u", orgId: "o", kind: "user" };
const refused = (auth: Verified, method: string, path: string) =>
  runnerRefusal(auth, method, new URL(`https://edge.test${path}`)) !== undefined;

const REFUSED: [string, string][] = [
  ["GET", "/auth/orgs"],
  ["POST", "/auth/orgs"],
  ["POST", "/auth/orgs/org_1/invitations"],
  ["GET", "/onboarding"],
  ["POST", "/onboarding"],
  ["GET", "/cloud/o"],
  ["POST", "/cloud/o/enable"],
  ["DELETE", "/cloud/o"],
  ["GET", "/cloud/o/usage"],
  ["GET", "/cloud/o/sessions"],
  ["POST", "/cloud/o/sessions/c1/retry"],
  ["GET", "/cloud/o/projects"],
  ["POST", "/cloud/o/billing/checkout"],
  ["GET", "/vault/o"],
  ["PUT", "/vault/o/credentials/codex"],
  ["POST", "/vault/o/devices/cloud-1/revoke"],
  ["POST", "/vault/o/disable"],
  ["POST", "/vault/o/github/device"],
  ["GET", "/vault/o/grant"],
  ["GET", "/vault/o/accounts/claude"],
  ["POST", "/vault/o/accounts/claude/active"],
  ["DELETE", "/vault/o/accounts/codex/a1"],
  ["GET", "/vault/o/accounts/codex/a1/usage"],
  ["PUT", "/vault/o/connections/mcp:linear"],
  ["PATCH", "/vault/o/connections/mcp:linear"],
  ["DELETE", "/vault/o/connections/mcp:linear"],
  ["POST", "/vault/o/connections/mcp:linear/disconnect"],
  ["GET", "/vault/o/connections/mcp:linear"],
  ["POST", "/vault/o/connections"],
  ["GET", "/device/laptop-1/ws?role=host"],
  ["GET", "/device/laptop-1/ws?role=HOST"],
  ["GET", "/device/laptop-1/sidecar/repos"],
  ["POST", "/device/laptop-1/sidecar/repos"],
  ["POST", "/device/laptop-1/status"],
  ["GET", "/org/o/ws"],
  ["GET", "/org/o/policies"],
  ["PATCH", "/org/o/policies"],
  ["GET", "/org/o/shares"],
  ["GET", "/org/o/shares/c1"],
  ["PUT", "/org/o/shares/c1"],
  ["DELETE", "/org/o/shares/c1"],
  ["POST", "/org/o/shares/c1/members"],
  ["DELETE", "/org/o/shares/c1/members/u2"],
  ["GET", "/org/o/shares/c1/pending-decision"],
  ["DELETE", "/org/o/shares/c1/pending-decision"],
  ["POST", "/org/o/shares/c1/pending-decision/dec_1"],
  ["GET", "/org/o/shares/children"],
  ["GET", "/org/o/notifications"],
  ["POST", "/org/o/notifications/n1/read"],
  ["GET", "/org/o/device/laptop-1/ws?role=host"],
  ["GET", "/org/o/device/laptop-1/sidecar/repos"],
  ["POST", "/org/o/device/laptop-1/status"],
  ["GET", "/preview/o/other"],
  ["GET", "/something-new/o"],
  ["GET", "/session/c1/ws"],
  ["GET", "/tail/c1"],
  ["GET", "/stats/c1"],
  ["GET", "/diff/c1"],
  ["POST", "/diff/c1"],
  ["GET", "/snapshot/c1"],
  ["POST", "/append/c1"],
  ["GET", "/workspace/o/ws"],
  ["GET", "/workspace/o/tail"],
  ["GET", "/registry/o/stats"],
  ["POST", "/registry/o/reset"],
  ["POST", "/registry/o/push-target"],
  ["DELETE", "/registry/o/push-target"],
  ["POST", "/chat2/c1/reset"],
  ["POST", "/chat2/c1/purge"],
  ["POST", "/chat2/c1/control-grants"],
  ["PATCH", "/chat2/c1/control-grants/cg1"],
  ["POST", "/chat2/c1/proposals"],
  ["PATCH", "/chat2/c1/proposals/prop1"],
  ["POST", "/chat2/c1/comments"],
  ["PATCH", "/chat2/c1/comments/cmt1"],
  ["DELETE", "/chat2/c1/comments/cmt1"],
  ["POST", "/chat2/c1/comments/cmt1/request-review"],
  ["POST", "/chat2/c1/reactions"],
  ["DELETE", "/chat2/c1/reactions"],
  ["POST", "/chat2/c1/command-authors"],
  ["POST", "/chat2/c1/mentions"]
];

describe("runner policy", () => {
  it("refuses account, vault admin, other devices, legacy rooms and registry internals — for runners only", () => {
    for (const [method, path] of REFUSED) {
      expect(refused(runner, method, path), `${method} ${path}`).toBe(true);
      expect(refused(user, method, path), `${method} ${path} (user)`).toBe(false);
    }
  });

  it("allows grants, its own device room, other devices as a client, chats, and row sync", () => {
    for (const [method, path] of [
      ["POST", "/vault/o/grant"],
      ["POST", "/vault/o/grants"],
      ["GET", "/vault/o/connections"],
      ["GET", "/vault/o/connections?kind=mcp"],
      ["POST", "/vault/o/connections/grant"],
      ["POST", "/vault/o/connections/grants"],
      ["GET", "/device/cloud-1/ws?role=host"],
      ["GET", "/device/cloud-1/ws?role=client"],
      ["POST", "/device/cloud-1/nudge"],
      ["POST", "/device/cloud-1/sidecar/repos"],
      ["GET", "/device/laptop-1/status"],
      ["GET", "/device/laptop-1/ws?role=client"],
      ["GET", "/device/laptop-1/ws"],
      ["POST", "/device/laptop-1/nudge"],
      ["GET", "/device/cloud-2/ws?role=client"],
      ["GET", "/device/cloud-2/ws"],
      ["POST", "/device/cloud-2/nudge"],
      ["GET", "/org/o/device/cloud-1/ws?role=host"],
      ["GET", "/org/o/device/laptop-1/status"],
      ["GET", "/org/o/device/laptop-1/ws?role=client"],
      ["POST", "/org/o/device/laptop-1/nudge"],
      ["POST", "/cloud/o/sessions"],
      ["DELETE", "/cloud/o/sessions/c2"],
      ["POST", "/cloud/o/sessions/c2/wake"],
      ["POST", "/cloud/o/sessions/c2/sleep"],
      ["GET", "/registry/o/ws"],
      ["GET", "/registry/o/rows"],
      ["POST", "/registry/o/push"],
      ["POST", "/org/o/shares/children"],
      ["POST", "/org/o/shares/c1/pending-decision"],
      ["DELETE", "/org/o/shares/c1/pending-decision/dec_1"],
      ["GET", "/chat2/c1/ws"],
      ["GET", "/chat2/c1/rows"],
      ["POST", "/chat2/c1/rows"],
      ["GET", "/chat2/c1/checkpoint"],
      ["POST", "/chat2/c1/checkpoint"],
      ["POST", "/chat2/c1/checkpoint-part"],
      ["POST", "/chat2/c1/checkpoint-upload-part"],
      ["POST", "/chat2/c1/checkpoint-upload-commit"],
      ["GET", "/chat2/c1/tail"],
      ["PUT", "/chat2/c1/tail"],
      ["GET", "/chat2/c1/diff"],
      ["PUT", "/chat2/c1/diff"],
      ["GET", "/chat2/c1/stats"],
      ["POST", "/chat2/c1/control-grants/authorize-command"],
      ["GET", "/chat2/c1/command-authors/cmd1"],
      ["PUT", "/blob/c1/p1"],
      ["POST", "/runner/heartbeat"],
      ["PUT", "/attachments/a1"],
      ["GET", "/preview/o/ws"],
      ["GET", "/preview/chat/c1/ws"]
    ]) {
      expect(refused(runner, method!, path!), `${method} ${path}`).toBe(false);
    }
  });

  it("enforces org cloud and org vault runner routes only for org-cloud-* devices", () => {
    const orgRunner: Verified = { userId: "u", orgId: "o", kind: "runner", deviceId: "org-cloud-1" };
    for (const [method, path] of [
      ["POST", "/cloud/org/o/sessions"],
      ["DELETE", "/cloud/org/o/sessions/c1"],
      ["POST", "/cloud/org/o/sessions/c1/wake"],
      ["POST", "/cloud/org/o/sessions/c1/sleep"],
      ["POST", "/vault/org/o/grant"],
      ["POST", "/vault/org/o/grants"],
      ["GET", "/vault/org/o/connections"],
      ["POST", "/vault/org/o/connections/grant"],
      ["POST", "/vault/org/o/connections/grants"]
    ]) {
      expect(refused(orgRunner, method!, path!), `orgRunner ${method} ${path}`).toBe(false);
      expect(refused(runner, method!, path!), `personal runner ${method} ${path}`).toBe(true);
    }
    for (const [method, path] of [
      ["GET", "/cloud/org/o"],
      ["POST", "/cloud/org/o/enable"],
      ["POST", "/cloud/org/o/billing/checkout"],
      ["PUT", "/cloud/org/o/members/u/cap"],
      ["PUT", "/vault/org/o/credentials/codex"],
      ["POST", "/vault/org/o/devices/enroll"]
    ]) {
      expect(refused(orgRunner, method!, path!), `orgRunner admin ${method} ${path}`).toBe(true);
    }
  });

  it("allows org-cloud-* runners read-only org catalog and signing-key routes while forbidding personal runners and writes", () => {
    const orgRunner: Verified = { userId: "u", orgId: "o", kind: "runner", deviceId: "org-cloud-1" };
    for (const [method, path] of [
      ["GET", "/org/o/signing-keys"],
      ["GET", "/org/o/catalog"],
      ["GET", "/org/o/catalog?kind=mcp&autoLoadCloud=1"],
      ["GET", "/org/o/catalog/plugin/demo/1.0.0/artifact"]
    ]) {
      expect(refused(orgRunner, method!, path!), `orgRunner ${method} ${path}`).toBe(false);
      expect(refused(runner, method!, path!), `personal runner ${method} ${path}`).toBe(true);
      expect(refused(user, method!, path!), `user ${method} ${path}`).toBe(false);
    }
    for (const [method, path] of [
      ["POST", "/org/o/signing-keys"],
      ["DELETE", "/org/o/signing-keys/abc"],
      ["POST", "/org/o/catalog"],
      ["PATCH", "/org/o/catalog/plugin/demo/1.0.0"],
      ["DELETE", "/org/o/catalog/plugin/demo/1.0.0"],
      ["POST", "/org/o/catalog/plugin/demo/1.0.0/artifact"],
      ["GET", "/org/o/catalog/plugin/demo/1.0.0"]
    ]) {
      expect(refused(orgRunner, method!, path!), `orgRunner write ${method} ${path}`).toBe(true);
      expect(refused(runner, method!, path!), `personal runner write ${method} ${path}`).toBe(true);
    }
  });
});
