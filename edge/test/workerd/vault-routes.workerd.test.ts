import { SELF, env } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import {
  ANTIGRAVITY_VAULT_UPLOAD_REFUSAL,
  ORG_VAULT_OAUTH_REFUSAL,
  VAULT_KEY_PROVIDERS,
  type VaultProviderId
} from "../../vault/src/api";
import { signWorkOsPayload } from "../../src/user-directory";
import { call, newUser, userBearer } from "./cloud-helpers";

const lastCall = async (method: string) => (await env.VAULT.calls()).filter((c) => c.method === method).at(-1)!;

describe("/vault routes → VAULT service binding", () => {
  it("maps each route to its RPC with the verified caller", async () => {
    const u = newUser();
    const bearer = userBearer(u);
    const caller = { userId: u.userId, orgId: "org1", kind: "user" };

    expect(await (await call("GET", "/vault/org1", bearer)).json()).toEqual({ connections: [], devices: [], available: true });
    expect((await lastCall("status")).args).toEqual([caller]);

    const put = { material: { claudeAiOauth: { accessToken: "a" } }, authorizedDevices: ["cloud-1"] };
    expect((await call("PUT", "/vault/org1/credentials/claude", bearer, put)).status).toBe(200);
    expect((await lastCall("putCredential")).args).toEqual([caller, "claude", put]);
    expect((await call("PATCH", "/vault/org1/credentials/codex", bearer, { authorizedDevices: ["cloud-1", "laptop-2"] })).status).toBe(200);
    expect((await lastCall("authorize")).args).toEqual([caller, "codex", ["cloud-1", "laptop-2"]]);
    expect((await call("DELETE", "/vault/org1/credentials/openai-key", bearer)).status).toBe(200);
    expect((await lastCall("disconnect")).args).toEqual([caller, "openai-key"]);

    const enroll = { deviceId: "laptop-2", kind: "laptop", publicKey: "a".repeat(43) };
    expect((await call("POST", "/vault/org1/devices/enroll", bearer, enroll)).status).toBe(200);
    expect((await lastCall("enrollDevice")).args).toEqual([caller, enroll]);
    expect((await call("POST", "/vault/org1/devices/laptop-2/revoke", bearer)).status).toBe(200);
    expect((await lastCall("revokeDevice")).args).toEqual([caller, "laptop-2"]);
    expect((await call("POST", "/vault/org1/disable", bearer, { disabled: true })).status).toBe(200);
    expect((await lastCall("setDisabled")).args).toEqual([caller, true]);

    const grant = { provider: "github", deviceId: "laptop-2", ts: 1_800_000_000_000, sig: "c2ln", repo: "octocat/app" };
    expect(await (await call("POST", "/vault/org1/grant", bearer, grant)).json()).toMatchObject({ provider: "github", accessToken: "tok" });
    expect((await lastCall("grant")).args).toEqual([caller, grant]);
    const forcedGrant = { provider: "grok", deviceId: "laptop-2", ts: 1_800_000_000_000, sig: "c2ln", forceRefresh: true };
    expect((await call("POST", "/vault/org1/grant", bearer, forcedGrant)).status).toBe(200);
    expect((await lastCall("grant")).args).toEqual([caller, forcedGrant]);

    expect(await (await call("POST", "/vault/org1/github/device", bearer, { authorizedDevices: ["cloud-1"] })).json()).toMatchObject({ flowId: "f1" });
    expect((await call("POST", "/vault/org1/github/device/f1", bearer)).status).toBe(200);
    expect((await lastCall("githubDevicePoll")).args).toEqual([caller, "f1"]);

    const listing = (await (await call("GET", "/vault/org1/github/repos?q=app", bearer)).json()) as {
      repos: Record<string, unknown>[];
      installations: Record<string, unknown>[];
    };
    expect(listing.repos[0]).toMatchObject({
      fullName: "acme/app",
      cloneUrl: "https://github.com/acme/app.git",
      defaultBranch: "main",
      private: true,
      pushedAt: 2,
      installationId: 7,
      account: "ada"
    });
    expect(listing.installations).toEqual([{ id: 7, target: "acme", targetType: "Organization", reachedBy: ["ada"] }]);
    expect((await lastCall("githubListing")).args).toEqual([caller, "app"]);

    expect(await (await call("DELETE", "/vault/org1/accounts/github/a1", bearer)).json()).toEqual({ accounts: [] });
    expect((await lastCall("forgetAccount")).args).toEqual([caller, "github", "a1"]);
    expect((await call("POST", "/vault/org1/grant", bearer, { ...grant, inheritFrom: "cloud-other" })).status).toBe(200);
    expect((await lastCall("grant")).args).toEqual([caller, grant]);

    expect(await (await call("GET", "/vault/org1/github/branches?repo=acme/app", bearer)).json()).toEqual({
      branches: ["main", "dev"]
    });
    expect((await lastCall("githubBranches")).args).toEqual([caller, "acme/app"]);

    expect(await (await call("GET", "/vault/org1/accounts/claude", bearer)).json()).toMatchObject({
      accounts: [{ slot: "a1", active: true }]
    });
    expect((await lastCall("accounts")).args).toEqual([caller, "claude"]);
    expect((await call("POST", "/vault/org1/accounts/codex/active", bearer, { slot: "a1" })).status).toBe(200);
    expect((await lastCall("activateAccount")).args).toEqual([caller, "codex", "a1"]);
    expect((await call("POST", "/vault/org1/accounts/codex/active", bearer, { slot: null })).status).toBe(200);
    expect((await lastCall("activateAccount")).args).toEqual([caller, "codex", null]);
    expect(await (await call("DELETE", "/vault/org1/accounts/anthropic-key/a1", bearer)).json()).toEqual({ accounts: [] });
    expect((await lastCall("forgetAccount")).args).toEqual([caller, "anthropic-key", "a1"]);
    expect((await call("PATCH", "/vault/org1/accounts/anthropic-key/a1", bearer, { displayName: "Work" })).status).toBe(200);
    expect((await lastCall("renameAccount")).args).toEqual([caller, "anthropic-key", "a1", "Work"]);
    expect((await call("PATCH", "/vault/org1/accounts/anthropic-key/a1", bearer, { displayName: null })).status).toBe(200);
    expect((await lastCall("renameAccount")).args).toEqual([caller, "anthropic-key", "a1", null]);
    for (const displayName of [7, "x".repeat(201), undefined]) {
      expect((await call("PATCH", "/vault/org1/accounts/anthropic-key/a1", bearer, { displayName })).status).toBe(400);
    }
    expect(await (await call("GET", "/vault/org1/accounts/claude/a1/usage", bearer)).json()).toMatchObject({
      body: { five_hour: { utilization: 10 } }
    });
    expect((await lastCall("accountUsage")).args).toEqual([caller, "claude", "a1"]);
  });

  it("batches grants for several providers, never github", async () => {
    const u = newUser();
    const bearer = userBearer(u);
    const caller = { userId: u.userId, orgId: "org1", kind: "user" };
    const batch = { providers: ["copilot", "grok", "openrouter-key"], deviceId: "laptop-2", ts: 1_800_000_000_000, sig: "c2ln" };
    const reply = (await (await call("POST", "/vault/org1/grants", bearer, batch)).json()) as { grants: { provider: string }[] };
    expect(reply.grants.map((g) => g.provider)).toEqual(["copilot", "grok", "openrouter-key"]);
    expect((await lastCall("grantMany")).args).toEqual([caller, batch]);
    for (const providers of [[], ["github"], ["nope"], "grok"]) {
      expect((await call("POST", "/vault/org1/grants", bearer, { ...batch, providers })).status, JSON.stringify(providers)).toBe(400);
    }
  });

  it("lists in a status only the providers the client says it understands", async () => {
    const u = newUser("rebind");
    const bearer = userBearer(u);
    for (const provider of ["codex", "grok", "openrouter-key"]) {
      expect((await call("PATCH", `/vault/org1/credentials/${provider}`, bearer, { authorizedDevices: ["cloud-1"] })).status).toBe(200);
    }
    const providers = async (headers: Record<string, string> = {}) =>
      ((await (await call("GET", "/vault/org1", bearer, undefined, headers)).json()) as { connections: { provider: string }[] }).connections.map(
        (c) => c.provider
      );
    expect(await providers()).toEqual(["codex"]);
    expect(await providers({ "x-zeron-vault-providers": "codex, grok,openrouter-key,some-later-key" })).toEqual([
      "codex",
      "grok",
      "openrouter-key"
    ]);
    const patched = (await (
      await call("PATCH", "/vault/org1/credentials/grok", bearer, { authorizedDevices: ["cloud-1"] })
    ).json()) as { connections: { provider: string }[] };
    expect(patched.connections.map((c) => c.provider)).toEqual(["codex"]);
  });

  it("validates shapes before calling the vault", async () => {
    const bearer = userBearer(newUser());
    const bad = async (method: string, path: string, body?: unknown) =>
      expect((await call(method, path, bearer, body)).status, `${method} ${path}`).toBe(400);
    await bad("PUT", "/vault/org1/credentials/bogus", { material: {}, authorizedDevices: [] });
    await bad("PUT", "/vault/org1/credentials/codex", { material: {} });
    await bad("PUT", "/vault/org1/credentials/codex", { material: "x", authorizedDevices: [] });
    await bad("PATCH", "/vault/org1/credentials/codex", { authorizedDevices: ["bad id!"] });
    await bad("POST", "/vault/org1/devices/enroll", { deviceId: "cloud-1", kind: "laptop", publicKey: "a".repeat(43) });
    await bad("POST", "/vault/org1/devices/enroll", { deviceId: "laptop-1", kind: "cloud", publicKey: "a".repeat(43) });
    await bad("POST", "/vault/org1/disable", { disabled: "yes" });
    await bad("POST", "/vault/org1/grant", { provider: "nope", deviceId: "d", ts: 1, sig: "s" });
    await bad("POST", "/vault/org1/grant", { provider: "codex", deviceId: "d", ts: "1", sig: "s" });
    await bad("POST", "/vault/org1/grant", { provider: "github", deviceId: "d", ts: 1, sig: "c2ln", repo: 7 });
    await bad("POST", "/vault/org1/grant", { provider: "grok", deviceId: "d", ts: 1, sig: "c2ln", forceRefresh: "yes" });
    await bad("POST", "/vault/org1/grant", { provider: "grok", deviceId: "d", ts: 1, sig: "c2ln", slot: "bad slot!" });
    await bad("GET", "/vault/org1/github/branches");
    await bad("GET", "/vault/org1/accounts/bogus");
    await bad("POST", "/vault/org1/accounts/codex/active", { slot: "bad id!" });
    await bad("POST", "/vault/org1/accounts/codex/active", {});
    await bad("DELETE", "/vault/org1/accounts/codex/bad%20id");
    await bad("PUT", "/vault/org1/credentials/codex", { material: { key: "x".repeat(600_000) }, authorizedDevices: [] });
    expect((await call("GET", "/vault/other-org", bearer)).status).toBe(403);
    expect((await call("GET", "/vault/org1/nope", bearer)).status).toBe(404);
  });

  it("translates vault results into HTTP status + {error, message}", async () => {
    const failing = await call("GET", "/vault/org1", userBearer(newUser("vault-fail")));
    expect(failing.status).toBe(409);
    expect(await failing.json()).toEqual({ error: "needs_reconnect", message: "Reconnect Codex." });

    const down = await call("GET", "/vault/org1", userBearer(newUser("vault-down")));
    expect(down.status).toBe(503);
    expect(await down.json()).toEqual({ error: "unavailable", message: "KMS down" });

    const thrown = await call("GET", "/vault/org1", userBearer(newUser("vault-throw")));
    expect(thrown.status).toBe(503);
    expect(await thrown.json()).toMatchObject({ error: "unavailable" });

    expect((await call("GET", "/vault/org1", userBearer(newUser("vault-weird")))).status).toBe(502);
  });

  it("maps /vault/{orgId}/connections routes to VaultConnections RPCs and validates shapes", async () => {
    const u = newUser();
    const bearer = userBearer(u);
    const caller = { userId: u.userId, orgId: "org1", kind: "user" };

    expect(await (await call("GET", "/vault/org1/connections", bearer)).json()).toEqual({ disabled: false, connections: [] });
    expect((await lastCall("listConnections")).args).toEqual([caller, undefined]);

    expect((await call("GET", "/vault/org1/connections?kind=mcp", bearer)).status).toBe(200);
    expect((await lastCall("listConnections")).args).toEqual([caller, "mcp"]);
    expect((await call("GET", "/vault/org1/connections?kind=bogus", bearer)).status).toBe(400);

    const putBody = {
      name: "Linear",
      url: "https://mcp.linear.app/sse",
      transport: "sse",
      authKind: "headers",
      authorizedDevices: ["*"],
      material: { kind: "headers", headers: { Authorization: "Bearer tok" } }
    };
    const putRes = await call("PUT", "/vault/org1/connections/mcp:linear", bearer, putBody);
    expect(putRes.status).toBe(200);
    expect(await putRes.json()).toMatchObject({ id: "mcp:linear", kind: "mcp", name: "Linear" });
    expect((await lastCall("putConnection")).args).toEqual([caller, "mcp:linear", putBody]);

    const granted = Array.from({ length: 405 }, (_, i) => `account.zone-${i}:read`);
    const oauthBody = { name: "Cloudflare", url: "https://mcp.cloudflare.com/mcp", authKind: "oauth" };
    expect((await call("PUT", "/vault/org1/connections/mcp:cloudflare", bearer, { ...oauthBody, scopes: granted.join(" ") })).status).toBe(200);
    expect((await lastCall("putConnection")).args).toEqual([caller, "mcp:cloudflare", { ...oauthBody, scopes: granted }]);
    expect((await call("PUT", "/vault/org1/connections/mcp:cloudflare", bearer, { ...oauthBody, scopes: 7 })).status).toBe(400);

    expect((await call("PATCH", "/vault/org1/connections/mcp%3Alinear", bearer, { enabled: false, accountLabel: null })).status).toBe(200);
    expect((await lastCall("updateConnection")).args).toEqual([caller, "mcp:linear", { enabled: false, accountLabel: null }]);

    expect((await call("POST", "/vault/org1/connections/mcp:linear/disconnect", bearer)).status).toBe(200);
    expect((await lastCall("disconnectConnectionAuth")).args).toEqual([caller, "mcp:linear"]);

    expect(await (await call("DELETE", "/vault/org1/connections/mcp:linear", bearer)).json()).toEqual({ deleted: true });
    expect((await lastCall("deleteConnection")).args).toEqual([caller, "mcp:linear"]);

    const grantBody = { id: "mcp:linear", deviceId: "laptop-1", ts: 1_800_000_000_000, sig: "c2ln", forceRefresh: true };
    expect(await (await call("POST", "/vault/org1/connections/grant", bearer, grantBody)).json()).toMatchObject({
      id: "mcp:linear",
      headers: { Authorization: "Bearer conn-tok" }
    });
    expect((await lastCall("grantConnection")).args).toEqual([caller, grantBody]);

    const batchBody = { ids: ["mcp:linear", "plugin:slack"], deviceId: "laptop-1", ts: 1_800_000_000_001, sig: "c2ln" };
    expect(await (await call("POST", "/vault/org1/connections/grants", bearer, batchBody)).json()).toMatchObject({
      grants: [expect.objectContaining({ id: "mcp:linear" }), expect.objectContaining({ id: "plugin:slack" })],
      missing: []
    });
    expect((await lastCall("grantConnections")).args).toEqual([caller, batchBody]);

    expect((await call("PUT", "/vault/org1/connections/bogus:id", bearer, putBody)).status).toBe(400);
    expect((await call("POST", "/vault/org1/connections/grant", bearer, { ...grantBody, id: "nope" })).status).toBe(400);
    expect((await call("POST", "/vault/org1/connections/grants", bearer, { ...batchBody, ids: [] })).status).toBe(400);
  });

  it("rejects antigravity credential uploads in personal and org scope while keeping legacy cleanup routes working", async () => {
    const u = newUser();
    const bearer = userBearer(u);
    const caller = { userId: u.userId, orgId: "org1", kind: "user" };
    const uploadBody = {
      material: { antigravityToken: { token: { refresh_token: "1//rt" } } },
      authorizedDevices: ["cloud-1"]
    };

    const putCallsBefore = (await env.VAULT.calls()).filter((c) => c.method === "putCredential").length;
    const personalRes = await call("PUT", "/vault/org1/credentials/antigravity", bearer, uploadBody);
    expect(personalRes.status).toBe(400);
    expect(await personalRes.json()).toEqual({ error: "bad_request", message: ANTIGRAVITY_VAULT_UPLOAD_REFUSAL });
    expect((await env.VAULT.calls()).filter((c) => c.method === "putCredential")).toHaveLength(putCallsBefore);

    // Personal legacy cleanup routes stay operational.
    expect((await call("GET", "/vault/org1/accounts/antigravity", bearer)).status).toBe(200);
    expect((await lastCall("accounts")).args).toEqual([caller, "antigravity"]);
    expect((await call("DELETE", "/vault/org1/accounts/antigravity/a1", bearer)).status).toBe(200);
    expect((await lastCall("forgetAccount")).args).toEqual([caller, "antigravity", "a1"]);
    expect((await call("DELETE", "/vault/org1/credentials/antigravity", bearer)).status).toBe(200);
    expect((await lastCall("disconnect")).args).toEqual([caller, "antigravity"]);

    // Seed an org + admin to verify /vault/org/:orgId/* routes as well.
    const orgId = `org_ag_${crypto.randomUUID().replaceAll("-", "").slice(0, 10)}`;
    const adminId = `user_ag_${crypto.randomUUID().replaceAll("-", "").slice(0, 10)}`;
    const stamp = "2026-10-01T10:00:00.000Z";
    const sendWebhook = async (event: string, data: Record<string, unknown>) => {
      const payload = JSON.stringify({
        id: `evt_${crypto.randomUUID()}`,
        event,
        data,
        created_at: new Date().toISOString()
      });
      const t = Date.now();
      const v1 = await signWorkOsPayload("workos_whsec_test", t, payload);
      const res = await SELF.fetch("https://edge.test/workos/webhook", {
        method: "POST",
        headers: { "content-type": "application/json", "workos-signature": `t=${t}, v1=${v1}` },
        body: payload
      });
      expect(res.status).toBe(200);
      await res.body?.cancel();
    };
    await sendWebhook("organization.created", {
      object: "organization",
      id: orgId,
      name: `Org ${orgId}`,
      external_id: null,
      domains: [],
      created_at: stamp,
      updated_at: stamp
    });
    await sendWebhook("user.created", {
      object: "user",
      id: adminId,
      email: `${adminId}@example.net`,
      first_name: "Admin",
      last_name: "User",
      profile_picture_url: null,
      created_at: stamp,
      updated_at: stamp
    });
    await sendWebhook("organization_membership.created", {
      object: "organization_membership",
      id: `om_${adminId}_${orgId}`,
      user_id: adminId,
      organization_id: orgId,
      status: "active",
      role: { slug: "admin" },
      created_at: stamp,
      updated_at: stamp
    });

    const adminBearer = `Bearer ${adminId}@${orgId}`;
    const orgCaller = { userId: adminId, orgId, kind: "user", scope: "org", isAdmin: true };
    const orgPutRes = await call("PUT", `/vault/org/${orgId}/credentials/antigravity`, adminBearer, uploadBody);
    expect(orgPutRes.status).toBe(400);
    expect(await orgPutRes.json()).toEqual({ error: "bad_request", message: ANTIGRAVITY_VAULT_UPLOAD_REFUSAL });
    expect((await env.VAULT.calls()).filter((c) => c.method === "putCredential")).toHaveLength(putCallsBefore);

    // Org legacy cleanup routes stay operational.
    expect((await call("GET", `/vault/org/${orgId}/accounts/antigravity`, adminBearer)).status).toBe(200);
    expect((await lastCall("accounts")).args).toEqual([orgCaller, "antigravity"]);
    expect((await call("DELETE", `/vault/org/${orgId}/accounts/antigravity/a1`, adminBearer)).status).toBe(200);
    expect((await lastCall("forgetAccount")).args).toEqual([orgCaller, "antigravity", "a1"]);
    expect((await call("DELETE", `/vault/org/${orgId}/credentials/antigravity`, adminBearer)).status).toBe(200);
    expect((await lastCall("disconnect")).args).toEqual([orgCaller, "antigravity"]);
  });

  it("restricts /vault/org/:orgId credential uploads and slot activation to API keys and GitHub App while keeping legacy cleanup and personal vault working", async () => {
    const orgId = `org_keys_${crypto.randomUUID().replaceAll("-", "").slice(0, 10)}`;
    const adminId = `user_keys_${crypto.randomUUID().replaceAll("-", "").slice(0, 10)}`;
    const stamp = "2026-10-01T10:00:00.000Z";
    const sendWebhook = async (event: string, data: Record<string, unknown>) => {
      const payload = JSON.stringify({
        id: `evt_${crypto.randomUUID()}`,
        event,
        data,
        created_at: new Date().toISOString()
      });
      const t = Date.now();
      const v1 = await signWorkOsPayload("workos_whsec_test", t, payload);
      const res = await SELF.fetch("https://edge.test/workos/webhook", {
        method: "POST",
        headers: { "content-type": "application/json", "workos-signature": `t=${t}, v1=${v1}` },
        body: payload
      });
      expect(res.status).toBe(200);
      await res.body?.cancel();
    };
    await sendWebhook("organization.created", {
      object: "organization",
      id: orgId,
      name: `Org ${orgId}`,
      external_id: null,
      domains: [],
      created_at: stamp,
      updated_at: stamp
    });
    await sendWebhook("user.created", {
      object: "user",
      id: adminId,
      email: `${adminId}@example.net`,
      first_name: "Admin",
      last_name: "User",
      profile_picture_url: null,
      created_at: stamp,
      updated_at: stamp
    });
    await sendWebhook("organization_membership.created", {
      object: "organization_membership",
      id: `om_${adminId}_${orgId}`,
      user_id: adminId,
      organization_id: orgId,
      status: "active",
      role: { slug: "admin" },
      created_at: stamp,
      updated_at: stamp
    });

    const adminBearer = `Bearer ${adminId}@${orgId}`;
    const orgCaller = { userId: adminId, orgId, kind: "user", scope: "org", isAdmin: true };
    const putCallsBefore = (await env.VAULT.calls()).filter((c) => c.method === "putCredential").length;
    const activateCallsBefore = (await env.VAULT.calls()).filter((c) => c.method === "activateAccount").length;

    const oauthProviders: readonly VaultProviderId[] = [
      "codex",
      "claude",
      "copilot",
      "grok",
      "xai-oauth",
      "nous",
      "devin",
      "muse"
    ];
    for (const provider of oauthProviders) {
      const res = await call("PUT", `/vault/org/${orgId}/credentials/${provider}`, adminBearer, {
        material: { token: "oauth-token" },
        authorizedDevices: ["org-cloud-1"]
      });
      expect(res.status, `PUT org ${provider}`).toBe(400);
      expect(await res.json()).toEqual({ error: "bad_request", message: ORG_VAULT_OAUTH_REFUSAL });

      const actRes = await call("POST", `/vault/org/${orgId}/accounts/${provider}/active`, adminBearer, { slot: "a1" });
      expect(actRes.status, `activate org ${provider}`).toBe(400);
      expect(await actRes.json()).toEqual({ error: "bad_request", message: ORG_VAULT_OAUTH_REFUSAL });
    }
    const agRes = await call("PUT", `/vault/org/${orgId}/credentials/antigravity`, adminBearer, {
      material: { antigravityToken: { token: { refresh_token: "1//rt" } } },
      authorizedDevices: ["org-cloud-1"]
    });
    expect(agRes.status).toBe(400);
    expect(await agRes.json()).toEqual({ error: "bad_request", message: ANTIGRAVITY_VAULT_UPLOAD_REFUSAL });
    expect((await env.VAULT.calls()).filter((c) => c.method === "putCredential")).toHaveLength(putCallsBefore);
    expect((await env.VAULT.calls()).filter((c) => c.method === "activateAccount")).toHaveLength(activateCallsBefore);

    // Org legacy OAuth cleanup routes remain operational (accounts, deactivate slot: null, forget, disconnect).
    for (const provider of ["codex", "claude"] as const) {
      expect((await call("GET", `/vault/org/${orgId}/accounts/${provider}`, adminBearer)).status).toBe(200);
      expect((await lastCall("accounts")).args).toEqual([orgCaller, provider]);
      expect((await call("POST", `/vault/org/${orgId}/accounts/${provider}/active`, adminBearer, { slot: null })).status).toBe(200);
      expect((await lastCall("activateAccount")).args).toEqual([orgCaller, provider, null]);
      expect((await call("DELETE", `/vault/org/${orgId}/accounts/${provider}/a1`, adminBearer)).status).toBe(200);
      expect((await lastCall("forgetAccount")).args).toEqual([orgCaller, provider, "a1"]);
      expect((await call("DELETE", `/vault/org/${orgId}/credentials/${provider}`, adminBearer)).status).toBe(200);
      expect((await lastCall("disconnect")).args).toEqual([orgCaller, provider]);
    }

    // All API keys and GitHub App remain allowed in Org Vault.
    for (const provider of VAULT_KEY_PROVIDERS) {
      const req = { material: { key: `sk-${provider}-org-0123456789` }, authorizedDevices: ["org-cloud-1"] };
      expect((await call("PUT", `/vault/org/${orgId}/credentials/${provider}`, adminBearer, req)).status, provider).toBe(200);
      expect((await lastCall("putCredential")).args).toEqual([orgCaller, provider, req]);
    }
    expect((await call("POST", `/vault/org/${orgId}/accounts/openai-key/active`, adminBearer, { slot: "a1" })).status).toBe(200);
    expect((await lastCall("activateAccount")).args).toEqual([orgCaller, "openai-key", "a1"]);
    expect((await call("POST", `/vault/org/${orgId}/github/device`, adminBearer, { authorizedDevices: ["org-cloud-1"] })).status).toBe(200);
    expect((await lastCall("githubDeviceStart")).args).toEqual([orgCaller, ["org-cloud-1"]]);

    // Personal vault routes continue allowing personal consumer OAuth providers unchanged.
    const u = newUser();
    const personalBearer = userBearer(u);
    const personalCaller = { userId: u.userId, orgId: "org1", kind: "user" };
    const codexPut = { material: { authJson: { tokens: { access_token: "at", refresh_token: "rt" } } }, authorizedDevices: ["cloud-1"] };
    expect((await call("PUT", "/vault/org1/credentials/codex", personalBearer, codexPut)).status).toBe(200);
    expect((await lastCall("putCredential")).args).toEqual([personalCaller, "codex", codexPut]);
    expect((await call("POST", "/vault/org1/accounts/codex/active", personalBearer, { slot: "a1" })).status).toBe(200);
    expect((await lastCall("activateAccount")).args).toEqual([personalCaller, "codex", "a1"]);
  });
});
