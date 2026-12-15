import { describe, expect, it } from "vitest";
import { accountName, connectionsName, devicesName } from "./names";
import { isCaller } from "./validate";

describe("org vault naming and caller validation", () => {
  it("keeps personal and org DO namespaces completely separate", () => {
    expect(devicesName("id_1")).toBe("dev1/id_1");
    expect(devicesName("id_1", "personal")).toBe("dev1/id_1");
    expect(devicesName("id_1", "org")).toBe("vault-org-devices/id_1");

    expect(accountName("id_1", "codex")).toBe("acct1/id_1/codex");
    expect(accountName("id_1", "codex", "personal")).toBe("acct1/id_1/codex");
    expect(accountName("id_1", "codex", "org")).toBe("vault-org/id_1/codex");

    expect(connectionsName("id_1")).toBe("conn1/id_1");
    expect(connectionsName("id_1", "personal")).toBe("conn1/id_1");
    expect(connectionsName("id_1", "org")).toBe("vault-org-conn/id_1");
  });

  it("validates scope and requires orgId when scope is org", () => {
    expect(isCaller({ userId: "u1", orgId: "personal", kind: "user" })).toBe(true);
    expect(isCaller({ userId: "u1", orgId: "org1", kind: "user", scope: "org" })).toBe(true);
    expect(isCaller({ userId: "u1", orgId: "", kind: "user", scope: "org" })).toBe(false);
    expect(isCaller({ userId: "u1", orgId: "org1", kind: "user", scope: "invalid" })).toBe(false);
  });
});
