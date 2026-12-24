import { env } from "cloudflare:workers";
import { runInDurableObject } from "cloudflare:test";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { VaultProviderId } from "../../src/api";
import { connectionAad } from "../../src/connections";
import { envelopeKid, loadKeyring, open, recordAad, sealJson } from "../../src/crypto";
import { toBase64 } from "../../src/encoding";
import { accountStub, connectionsStub } from "../../src/names";
import { connectGithub, githubConnectRoutes, json, mockUpstream, nextTs, setup, signedGrant, value, vault } from "./helpers";

afterEach(() => vi.restoreAllMocks());

const KEY = "sk-ant-api03-rotation-test-key-7777";
const PROVIDER: VaultProviderId = "anthropic-key";

const currentOnly = () => loadKeyring({ VAULT_KEK: env.VAULT_KEK });
const previousOnly = () => loadKeyring({ VAULT_KEK: env.VAULT_KEK_PREVIOUS });
const retiredKey = () => loadKeyring({ VAULT_KEK: toBase64(crypto.getRandomValues(new Uint8Array(32))) });

const withKey = async () => {
  const ctx = await setup();
  value(await vault().putCredential(ctx.caller, PROVIDER, { material: { key: KEY }, authorizedDevices: [ctx.device.deviceId] }));
  return ctx;
};

const record = (userId: string) =>
  runInDurableObject(accountStub(env, userId, PROVIDER), (_instance, state) =>
    state.storage.sql.exec<{ generation: number; envelope: string }>("SELECT generation, envelope FROM accounts").toArray()[0]!
  );

const replaceEnvelope = (userId: string, envelope: string) =>
  runInDurableObject(accountStub(env, userId, PROVIDER), (_instance, state) => {
    state.storage.sql.exec("UPDATE accounts SET envelope = ?", envelope);
  });

describe("KEK rotation", () => {
  it("seals new records under VAULT_KEK", async () => {
    const { userId } = await withKey();
    expect(envelopeKid((await record(userId)).envelope)).toBe((await currentOnly()).current.kid);
  });

  it("opens a record sealed under VAULT_KEK_PREVIOUS and re-wraps it under VAULT_KEK before returning", async () => {
    const { userId, caller, device } = await withKey();
    const aad = recordAad(userId, PROVIDER, 1);
    const previous = await previousOnly();
    await replaceEnvelope(userId, await sealJson(previous, { key: KEY }, aad));
    expect(envelopeKid((await record(userId)).envelope)).toBe(previous.current.kid);

    const logs: string[] = [];
    vi.spyOn(console, "log").mockImplementation((line: unknown) => void logs.push(String(line)));
    const grant = value(await vault().grant(caller, await signedGrant(device, userId, PROVIDER)));
    expect(grant).toMatchObject({ accessToken: KEY, generation: 1 });

    const after = await record(userId);
    expect(after.generation).toBe(1);
    const current = await currentOnly();
    expect(envelopeKid(after.envelope)).toBe(current.current.kid);
    expect(await open(current, after.envelope, aad)).toMatchObject({ plaintext: JSON.stringify({ key: KEY }), rewrap: false });
    expect(logs.map((line) => JSON.parse(line))).toContainEqual({
      event: "vault.rewrap",
      provider: PROVIDER,
      from: previous.current.kid,
      to: current.current.kid
    });
  });

  it("a record sealed under a key no longer configured is unavailable, naming the kid", async () => {
    const { userId, caller, device } = await withKey();
    const retired = await retiredKey();
    await replaceEnvelope(userId, await sealJson(retired, { key: KEY }, recordAad(userId, PROVIDER, 1)));

    const result = await vault().grant(caller, await signedGrant(device, userId, PROVIDER));
    expect(result).toMatchObject({ ok: false, error: "unavailable", status: 503 });
    expect(!result.ok && result.message).toBe(`record sealed under key ${retired.current.kid}, which is no longer configured`);
    expect(value(await vault().status(caller)).connections.find((c) => c.provider === PROVIDER)).toBeDefined();
    value(await vault().putCredential(caller, PROVIDER, { material: { key: KEY }, authorizedDevices: [device.deviceId] }));
    expect(value(await vault().grant(caller, await signedGrant(device, userId, PROVIDER))).generation).toBe(2);
  });

  it("AAD still binds a record to its user: a copied envelope does not open", async () => {
    const alice = await withKey();
    const bob = await withKey();
    await replaceEnvelope(bob.userId, (await record(alice.userId)).envelope);
    expect(await vault().grant(bob.caller, await signedGrant(bob.device, bob.userId, PROVIDER))).toMatchObject({
      ok: false,
      error: "unavailable",
      status: 500
    });
    value(await vault().grant(alice.caller, await signedGrant(alice.device, alice.userId, PROVIDER)));
  });

  it("sweeps unread accounts and connections on list/accounts/alarm and explicit rewrap() so KEK retirement does not brick them", async () => {
    const { userId, caller } = await withKey();
    const previous = await previousOnly();
    const current = await currentOnly();

    // Re-seal the unread anthropic-key account under VAULT_KEK_PREVIOUS.
    await replaceEnvelope(userId, await sealJson(previous, { key: KEY }, recordAad(userId, PROVIDER, 1)));
    expect(envelopeKid((await record(userId)).envelope)).toBe(previous.current.kid);

    // Calling accounts() automatically sweeps and re-wraps unread accounts to VAULT_KEK.
    expect(value(await vault().accounts(caller, PROVIDER))).toHaveLength(1);
    expect(envelopeKid((await record(userId)).envelope)).toBe(current.current.kid);

    // Also verify explicit rewrap() + alarm() on VaultConnections for unread connections.
    value(
      await vault().putConnection(caller, "mcp:unread", {
        name: "Unread",
        url: "https://unread.example.com/mcp",
        authKind: "headers",
        material: { kind: "headers", headers: { Authorization: "Bearer secret-unread" } }
      })
    );
    const connStub = connectionsStub(env, userId);
    const connAad = connectionAad(userId, "mcp:unread", 1);
    const prevConnEnv = await sealJson(
      previous,
      { kind: "headers", headers: { Authorization: "Bearer secret-unread" } },
      connAad
    );
    await runInDurableObject(connStub, (_inst, state) => {
      state.storage.sql.exec("UPDATE connections SET envelope = ? WHERE id = 'mcp:unread'", prevConnEnv);
    });
    expect(
      await runInDurableObject(connStub, (_inst, state) =>
        envelopeKid(state.storage.sql.exec<{ envelope: string }>("SELECT envelope FROM connections WHERE id = 'mcp:unread'").toArray()[0]!.envelope)
      )
    ).toBe(previous.current.kid);

    // Calling listConnections() sweeps unread connections to VAULT_KEK.
    expect(value(await vault().listConnections(caller)).connections).toHaveLength(1);
    expect(
      await runInDurableObject(connStub, (_inst, state) =>
        envelopeKid(state.storage.sql.exec<{ envelope: string }>("SELECT envelope FROM connections WHERE id = 'mcp:unread'").toArray()[0]!.envelope)
      )
    ).toBe(current.current.kid);

    // Re-seal again under previous and verify alarm() re-wraps connections too.
    await runInDurableObject(connStub, (_inst, state) => {
      state.storage.sql.exec("UPDATE connections SET envelope = ? WHERE id = 'mcp:unread'", prevConnEnv);
    });
    await runInDurableObject(connStub, async (inst) => {
      await (inst as unknown as { alarm(): Promise<void> }).alarm();
    });
    expect(
      await runInDurableObject(connStub, (_inst, state) =>
        envelopeKid(state.storage.sql.exec<{ envelope: string }>("SELECT envelope FROM connections WHERE id = 'mcp:unread'").toArray()[0]!.envelope)
      )
    ).toBe(current.current.kid);
  });

  it("re-wraps github_tokens, github_flows, and github_revocations on open, alarm, and explicit rewrap()", async () => {
    const { userId, caller, device } = await setup();
    const previous = await previousOnly();
    const current = await currentOnly();

    const INSTALLATIONS = "https://api.github.com/user/installations?per_page=100";
    const MINT_URL = "https://api.github.com/app/installations/77/access_tokens";
    const REVOKE_USER = "https://api.github.com/applications/Iv1.testclient/token";
    let revokeDown = true;

    mockUpstream({
      ...githubConnectRoutes({ access_token: "ghu_rotate_user_tok", token_type: "bearer" }),
      [INSTALLATIONS]: () => json({ installations: [{ id: 77, account: { login: "acme", type: "Organization" }, suspended_at: null }] }),
      "https://api.github.com/repos/acme/app": () => json({ permissions: { push: true } }),
      [MINT_URL]: () => json({ token: "ghs_rotate_install_tok", expires_at: new Date(Date.now() + 3_600_000).toISOString() }, 201),
      [REVOKE_USER]: () => (revokeDown ? json({ message: "down" }, 502) : new Response(null, { status: 204 })),
      "https://api.github.com/installation/token": () => (revokeDown ? json({ message: "down" }, 502) : new Response(null, { status: 204 }))
    });

    await connectGithub(caller, device.deviceId);
    // Mint a cached installation token (populates github_tokens).
    const grant = value(await vault().grant(caller, await signedGrant(device, userId, "github", nextTs(), "acme/app")));
    expect(grant.accessToken).toBe("ghs_rotate_install_tok");
    // Start a pending GitHub device flow (populates github_flows).
    const flow = value(await vault().githubDeviceStart(caller, [device.deviceId]));

    const ghStub = accountStub(env, userId, "github");
    // Seed a pending revocation row + re-seal github_tokens, github_flows, and github_revocations under VAULT_KEK_PREVIOUS.
    await runInDurableObject(ghStub, async (_inst, state) => {
      const tokRow = state.storage.sql.exec<{ id: string }>("SELECT id FROM github_tokens LIMIT 1").toArray()[0]!;
      const prevTokEnv = await sealJson(previous, "ghs_rotate_install_tok", `${userId}|github|installation-token:${tokRow.id}`);
      state.storage.sql.exec("UPDATE github_tokens SET envelope = ? WHERE id = ?", prevTokEnv, tokRow.id);

      const prevFlowEnv = await sealJson(previous, "dc", `${userId}|github|flow:${flow.flowId}`);
      state.storage.sql.exec("UPDATE github_flows SET envelope = ? WHERE flow_id = ?", prevFlowEnv, flow.flowId);

      const revAad = `${userId}|github|installation-token:rev1`;
      const prevRevEnv = await sealJson(previous, "ghs_pending_revoke_tok", revAad);
      state.storage.sql.exec(
        "INSERT INTO github_revocations (id, kind, envelope, aad, login, give_up_at, attempts, next_at) VALUES (?, 'installation', ?, ?, 'login:octocat', ?, 0, ?)",
        "rev1",
        prevRevEnv,
        revAad,
        Date.now() + 3_600_000,
        Date.now() + 3_600_000
      );
    });

    // Explicit rewrap() re-wraps github_tokens, github_flows, and github_revocations in one pass.
    const rewrapped = value(await ghStub.rewrap(userId, "github"));
    expect(rewrapped).toEqual({ rewrapped: 3, skipped: 0 });

    const kidsAfterExplicit = await runInDurableObject(ghStub, (_inst, state) => ({
      tok: envelopeKid(state.storage.sql.exec<{ envelope: string }>("SELECT envelope FROM github_tokens LIMIT 1").toArray()[0]!.envelope),
      flow: envelopeKid(state.storage.sql.exec<{ envelope: string }>("SELECT envelope FROM github_flows LIMIT 1").toArray()[0]!.envelope),
      rev: envelopeKid(state.storage.sql.exec<{ envelope: string }>("SELECT envelope FROM github_revocations WHERE id = 'rev1'").toArray()[0]!.envelope)
    }));
    expect(kidsAfterExplicit).toEqual({
      tok: current.current.kid,
      flow: current.current.kid,
      rev: current.current.kid
    });

    // Re-seal github_revocations under VAULT_KEK_PREVIOUS again and verify alarm() re-wraps it even while upstream is still returning 502.
    await runInDurableObject(ghStub, async (_inst, state) => {
      const revAad = `${userId}|github|installation-token:rev1`;
      const prevRevEnv = await sealJson(previous, "ghs_pending_revoke_tok", revAad);
      state.storage.sql.exec("UPDATE github_revocations SET envelope = ?, next_at = 0 WHERE id = 'rev1'", prevRevEnv);
    });
    await runInDurableObject(ghStub, async (inst) => {
      await (inst as unknown as { alarm(): Promise<void> }).alarm();
    });
    const revKidAfterAlarm = await runInDurableObject(ghStub, (_inst, state) =>
      envelopeKid(state.storage.sql.exec<{ envelope: string }>("SELECT envelope FROM github_revocations WHERE id = 'rev1'").toArray()[0]!.envelope)
    );
    expect(revKidAfterAlarm).toBe(current.current.kid);

    // Once upstream recovers, alarm drains the re-wrapped revocation cleanly.
    revokeDown = false;
    await runInDurableObject(ghStub, async (inst, state) => {
      state.storage.sql.exec("UPDATE github_revocations SET next_at = 0 WHERE id = 'rev1'");
      await (inst as unknown as { alarm(): Promise<void> }).alarm();
    });
    const remainingRevocations = await runInDurableObject(ghStub, (_inst, state) =>
      state.storage.sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM github_revocations").toArray()[0]!.n
    );
    expect(remainingRevocations).toBe(0);
  });
});
