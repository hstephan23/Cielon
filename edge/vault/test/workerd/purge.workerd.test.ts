import { env } from "cloudflare:workers";
import { runInDurableObject } from "cloudflare:test";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { VaultCaller } from "../../src/api";
import type { Env } from "../../src/env";
import { accountStub, connectionsStub, devicesStub } from "../../src/names";
import { makeDevice } from "../support";
import { DAY, codexMaterial, codexTokens, connectGithub, githubConnectRoutes, json, mockUpstream, nextTs, setup, signedGrant, value, vault } from "./helpers";

afterEach(() => vi.restoreAllMocks());

const vaultEnv = env as unknown as Env;
const REVOKE_USER_TOKEN = "https://api.github.com/applications/Iv1.testclient/token";

const dumpStorage = (stub: DurableObjectStub) =>
  runInDurableObject(stub, (_instance, state) => {
    const tables = state.storage.sql
      .exec<{ name: string }>("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '\\_%' ESCAPE '\\' AND name NOT LIKE 'sqlite_%'")
      .toArray();
    return {
      tables: tables.map(({ name }) => name).sort(),
      rows: JSON.stringify(tables.map(({ name }) => state.storage.sql.exec(`SELECT * FROM "${name}"`).toArray()))
    };
  });

describe("purgeUser", () => {
  it("drops every credential, connection, device and audit row, and revokes GitHub upstream", async () => {
    const { userId, caller, device } = await setup();
    const anthropicKey = "sk-ant-api03-PURGEPURGEPURGE-wxyz";
    const upstream = mockUpstream({
      ...githubConnectRoutes({ access_token: "ghu_PURGE_user_token", token_type: "bearer" }),
      [REVOKE_USER_TOKEN]: () => new Response(null, { status: 204 })
    });
    const devices = [device.deviceId];
    value(await vault().putCredential(caller, "codex", { material: codexMaterial(codexTokens(Date.now() + 5 * DAY)), authorizedDevices: devices }));
    value(await vault().putCredential(caller, "anthropic-key", { material: { key: anthropicKey }, authorizedDevices: devices }));
    await connectGithub(caller, device.deviceId);
    value(
      await vault().putConnection(caller, "mcp:linear", {
        name: "Linear",
        url: "https://mcp.linear.app/mcp",
        authKind: "headers",
        material: { kind: "headers", headers: { Authorization: "Bearer PURGE-mcp-secret" } }
      })
    );

    expect(value(await vault().purgeUser(userId))).toEqual({ pendingRevocations: 0 });
    expect(upstream.count(REVOKE_USER_TOKEN)).toBe(1);

    for (const stub of [
      accountStub(vaultEnv, userId, "codex"),
      accountStub(vaultEnv, userId, "anthropic-key"),
      accountStub(vaultEnv, userId, "github"),
      connectionsStub(vaultEnv, userId),
      devicesStub(vaultEnv, userId)
    ]) {
      const dump = await dumpStorage(stub);
      expect(dump.tables).toEqual(["purge_marker"]);
      expect(dump.rows).not.toMatch(/PURGE|ghu_|sk-ant|rt-/);
    }

    const after = await vault().status(caller);
    expect(after.ok).toBe(false);
    expect(await vault().putCredential(caller, "anthropic-key", { material: { key: anthropicKey }, authorizedDevices: devices })).toMatchObject({
      ok: false,
      error: "forbidden"
    });
    expect(value(await vault().purgeUser(userId))).toEqual({ pendingRevocations: 0 });
  });

  it("keeps retrying a GitHub revocation that failed, then wipes the leftovers", async () => {
    const { userId, caller, device } = await setup();
    let down = true;
    mockUpstream({
      ...githubConnectRoutes({ access_token: "ghu_PURGE_retry_token", token_type: "bearer" }),
      [REVOKE_USER_TOKEN]: () => (down ? json({ message: "boom" }, 502) : new Response(null, { status: 204 }))
    });
    await connectGithub(caller, device.deviceId);

    const first = value(await vault().purgeUser(userId));
    expect(first.pendingRevocations).toBe(1);
    expect((await vault().status(caller)).ok).toBe(false);

    down = false;
    const github = accountStub(vaultEnv, userId, "github");
    await runInDurableObject(github, async (instance, state) => {
      state.storage.sql.exec("UPDATE github_revocations SET next_at = 0");
      await (instance as unknown as { alarm(): Promise<void> }).alarm();
    });
    const dump = await dumpStorage(github);
    expect(dump.tables).toEqual(["purge_marker"]);
  });

  it("refuses to purge an object that belongs to someone else", async () => {
    const { userId } = await setup();
    const result = await accountStub(vaultEnv, userId, "codex").purge("user_someone_else", "codex");
    expect(result).toMatchObject({ ok: false, error: "forbidden" });
    const devices = await devicesStub(vaultEnv, userId).purge("user_someone_else");
    expect(devices).toMatchObject({ ok: false, error: "forbidden" });
  });

  it("purgeOrg passes vaultScope === 'org' on cold org VaultAccount, clears github_sessions immediately, and leaves zero stale rows", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const adminCaller: VaultCaller = { userId: "admin_1", orgId, kind: "user", scope: "org", isAdmin: true };
    const runnerDev = await makeDevice(`org-cloud-${crypto.randomUUID()}`);
    const runnerCaller: VaultCaller = { userId: "alice", orgId, kind: "runner", deviceId: runnerDev.deviceId, scope: "org" };

    value(
      await vault().enrollDevice(adminCaller, {
        deviceId: runnerDev.deviceId,
        kind: "cloud",
        publicKey: runnerDev.publicKey
      })
    );
    value(
      await vault().putCredential(adminCaller, "anthropic-key", {
        material: { key: "sk-ant-api03-ORG-PURGE-KEY-9999" },
        authorizedDevices: [runnerDev.deviceId]
      })
    );
    value(
      await vault().putConnection(adminCaller, "mcp:org-linear", {
        name: "Org Linear",
        url: "https://mcp.linear.app/mcp",
        authKind: "headers",
        material: { kind: "headers", headers: { Authorization: "Bearer ORG-PURGE-MCP" } }
      })
    );

    const INSTALLATIONS = "https://api.github.com/user/installations?per_page=100";
    const MINT_URL = "https://api.github.com/app/installations/91/access_tokens";
    let revokeDown = true;
    mockUpstream({
      ...githubConnectRoutes({ access_token: "ghu_ORG_PURGE_token", token_type: "bearer" }),
      [INSTALLATIONS]: () => json({ installations: [{ id: 91, account: { login: "acme-org", type: "Organization" }, suspended_at: null }] }),
      "https://api.github.com/repos/acme-org/repo": () => json({ permissions: { push: true } }),
      [MINT_URL]: () => json({ token: "ghs_ORG_PURGE_install", expires_at: new Date(Date.now() + 3_600_000).toISOString() }, 201),
      [REVOKE_USER_TOKEN]: () => (revokeDown ? json({ message: "down" }, 502) : new Response(null, { status: 204 })),
      "https://api.github.com/installation/token": () => (revokeDown ? json({ message: "down" }, 502) : new Response(null, { status: 204 }))
    });

    await connectGithub(adminCaller, runnerDev.deviceId);
    // Mint an installation token so github_sessions and github_tokens are both populated.
    value(await vault().grant(runnerCaller, await signedGrant(runnerDev, orgId, "github", nextTs(), "acme-org/repo")));

    const orgGhStub = accountStub(vaultEnv, orgId, "github", "org");
    // Simulate a legacy/cold org VaultAccount whose meta table lost the 'scope' key before purgeOrg runs.
    await runInDurableObject(orgGhStub, (_inst, state) => {
      expect(state.storage.sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM github_sessions").toArray()[0]!.n).toBe(1);
      state.storage.sql.exec("DELETE FROM meta WHERE key = 'scope'");
    });

    // Run purgeOrg while GitHub revocation endpoint is down (pendingRevocations > 0).
    const purged = value(await vault().purgeOrg(orgId));
    expect(purged.pendingRevocations).toBe(2);

    // Verify org VaultAccount recorded scope === 'org' AND cleared github_sessions immediately!
    const midState = await runInDurableObject(orgGhStub, (inst, state) => ({
      metaScope: state.storage.sql.exec<{ value: string }>("SELECT value FROM meta WHERE key = 'scope'").toArray()[0]?.value,
      vaultScope: (inst as unknown as { vaultScope: string }).vaultScope,
      sessions: state.storage.sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM github_sessions").toArray()[0]!.n,
      accounts: state.storage.sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM accounts").toArray()[0]!.n,
      tokens: state.storage.sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM github_tokens").toArray()[0]!.n
    }));
    expect(midState).toEqual({
      metaScope: "org",
      vaultScope: "org",
      sessions: 0,
      accounts: 0,
      tokens: 0
    });

    // Confirm personal devices DO was NOT polluted by the org purge audit!
    const personalDevicesDump = await dumpStorage(devicesStub(vaultEnv, orgId, "personal"));
    expect(personalDevicesDump.rows).not.toContain("github_revoke");

    // Once upstream revocation recovers, alarm drains pending revocations and wipes everything to purge_marker only.
    revokeDown = false;
    await runInDurableObject(orgGhStub, async (inst, state) => {
      state.storage.sql.exec("UPDATE github_revocations SET next_at = 0");
      await (inst as unknown as { alarm(): Promise<void> }).alarm();
    });

    for (const stub of [
      accountStub(vaultEnv, orgId, "anthropic-key", "org"),
      accountStub(vaultEnv, orgId, "github", "org"),
      connectionsStub(vaultEnv, orgId, "org"),
      devicesStub(vaultEnv, orgId, "org")
    ]) {
      const dump = await dumpStorage(stub);
      expect(dump.tables).toEqual(["purge_marker"]);
      expect(dump.rows).not.toMatch(/ORG-PURGE|ghu_|ghs_|acme-org/);
    }
  });
});
