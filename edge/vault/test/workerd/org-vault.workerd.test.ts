import { env } from "cloudflare:workers";
import { runInDurableObject } from "cloudflare:test";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  ANTIGRAVITY_VAULT_GRANT_REFUSAL,
  ANTIGRAVITY_VAULT_UPLOAD_REFUSAL,
  ORG_VAULT_OAUTH_GRANT_REFUSAL,
  ORG_VAULT_OAUTH_REFUSAL,
  VAULT_KEY_PROVIDERS,
  type GrantManyRequest,
  type VaultCaller,
  type VaultProviderId
} from "../../src/api";
import { accountStub, devicesStub } from "../../src/names";
import { makeDevice, type TestDevice } from "../support";
import {
  DAY,
  codexMaterial,
  codexTokens,
  connectGithub,
  githubConnectRoutes,
  json,
  mockUpstream,
  nextTs,
  signedGrant,
  value,
  vault
} from "./helpers";

afterEach(() => vi.restoreAllMocks());

const HOUR = 60 * 60_000;
const API = "https://api.github.com";
const INSTALLATIONS = `${API}/user/installations?per_page=100`;
const mintUrl = (id: number) => `${API}/app/installations/${id}/access_tokens`;

const orgUser = (userId: string, orgId: string, isAdmin?: boolean): VaultCaller => ({
  userId,
  orgId,
  kind: "user",
  scope: "org",
  ...(isAdmin !== undefined ? { isAdmin } : {})
});

const orgRunner = (userId: string, orgId: string, deviceId: string): VaultCaller => ({
  userId,
  orgId,
  kind: "runner",
  deviceId,
  scope: "org"
});

const batchGrant = async (
  device: TestDevice,
  principalId: string,
  providers: readonly VaultProviderId[],
  repo?: string,
  ts = nextTs()
): Promise<GrantManyRequest> => ({
  providers,
  deviceId: device.deviceId,
  ts,
  sig: await device.sign(`zeron-vault-grant\n${principalId}\n${device.deviceId}\n${providers.join(",")}\n${ts}`),
  ...(repo !== undefined ? { repo } : {})
});

const seedLegacyOrgOauthRow = async (
  orgId: string,
  provider: VaultProviderId,
  authorizedDevices: readonly string[],
  slot = `aLegacy_${provider.replaceAll("-", "")}`
) => {
  await runInDurableObject(accountStub(env, orgId, provider, "org"), (_instance, state) => {
    state.storage.sql.exec(
      "INSERT INTO meta (key, value) VALUES ('owner', ?), ('provider', ?), ('scope', 'org'), ('active', ?), ('last_generation', '1') ON CONFLICT(key) DO UPDATE SET value = excluded.value",
      orgId,
      provider,
      slot
    );
    const now = Date.now();
    state.storage.sql.exec(
      `INSERT INTO accounts (slot, generation, status, kind, identity, account, profile, authorized_devices, envelope,
         created_at, updated_at, hard_expires_at, last_refresh_at, last_attempt_at, last_error, failures)
       VALUES (?, 1, 'connected', 'oauth', ?, ?, ?, ?, 'legacy-envelope', ?, ?, NULL, NULL, NULL, NULL, 0)`,
      slot,
      `legacy:${provider}`,
      `legacy-${provider}@example.com`,
      JSON.stringify({ email: `legacy-${provider}@example.com` }),
      JSON.stringify(authorizedDevices),
      now,
      now
    );
  });
  return slot;
};

describe("Org Vault isolation, ownership, revocation and purge", () => {
  it("isolates org vault DO namespaces from personal vault even with matching IDs", async () => {
    const sharedId = `id_${crypto.randomUUID()}`;
    const orgCaller = orgUser("alice", sharedId);
    const personalCaller: VaultCaller = { userId: sharedId, orgId: "personal", kind: "user" };

    const orgDev = await makeDevice(`mac-org-${crypto.randomUUID()}`);
    const personalDev = await makeDevice(`mac-personal-${crypto.randomUUID()}`);

    value(
      await vault().enrollDevice(orgCaller, {
        deviceId: orgDev.deviceId,
        kind: "laptop",
        publicKey: orgDev.publicKey,
        ownerUserId: "alice"
      })
    );
    value(
      await vault().enrollDevice(personalCaller, {
        deviceId: personalDev.deviceId,
        kind: "laptop",
        publicKey: personalDev.publicKey
      })
    );

    const orgKey = `sk-org-openai-${crypto.randomUUID()}`;
    const personalKey = `sk-personal-openai-${crypto.randomUUID()}`;
    value(
      await vault().putCredential(orgCaller, "openai-key", {
        material: { key: orgKey },
        authorizedDevices: [orgDev.deviceId]
      })
    );
    value(
      await vault().putCredential(personalCaller, "openai-key", {
        material: { key: personalKey },
        authorizedDevices: [personalDev.deviceId]
      })
    );

    // Org status sees orgDev only; personal status sees personalDev only.
    const orgStatus = value(await vault().status(orgCaller));
    expect(orgStatus.devices.map((d) => d.deviceId)).toEqual([orgDev.deviceId]);
    expect(orgStatus.devices[0]?.ownerUserId).toBe("alice");

    const personalStatus = value(await vault().status(personalCaller));
    expect(personalStatus.devices.map((d) => d.deviceId)).toEqual([personalDev.deviceId]);
    expect(personalStatus.devices[0]?.ownerUserId).toBeUndefined();

    // Org grant signs over orgId principal, not userId; cross-signing with personal userId fails.
    const tsWrong = nextTs();
    const wrongPrincipalSig = await orgDev.grantSig("alice", "openai-key", tsWrong);
    const badGrant = await vault().grant(orgCaller, {
      provider: "openai-key",
      deviceId: orgDev.deviceId,
      ts: tsWrong,
      sig: wrongPrincipalSig
    });
    expect(badGrant.ok).toBe(false);

    const orgGrant = value(await vault().grant(orgCaller, await signedGrant(orgDev, sharedId, "openai-key")));
    expect(orgGrant.accessToken).toBe(orgKey);

    const personalGrant = value(await vault().grant(personalCaller, await signedGrant(personalDev, sharedId, "openai-key")));
    expect(personalGrant.accessToken).toBe(personalKey);
  });

  it("prevents cross-member laptop spoofing and enrollment hijacking in org vault", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const alice = orgUser("alice", orgId);
    const bob = orgUser("bob", orgId);

    const aliceLaptop = await makeDevice(`mac-alice-${crypto.randomUUID()}`);
    const bobLaptop = await makeDevice(`mac-bob-${crypto.randomUUID()}`);
    value(
      await vault().enrollDevice(alice, {
        deviceId: aliceLaptop.deviceId,
        kind: "laptop",
        publicKey: aliceLaptop.publicKey,
        ownerUserId: "alice"
      })
    );
    value(
      await vault().enrollDevice(bob, {
        deviceId: bobLaptop.deviceId,
        kind: "laptop",
        publicKey: bobLaptop.publicKey,
        ownerUserId: "bob"
      })
    );
    value(
      await vault().putCredential(alice, "openai-key", {
        material: { key: "sk-org-spoof-test-0001" },
        authorizedDevices: [aliceLaptop.deviceId, bobLaptop.deviceId]
      })
    );
    value(
      await vault().putConnection(alice, "mcp:org", {
        name: "Org MCP",
        url: "https://example.com/mcp",
        transport: "http",
        authKind: "headers",
        authorizedDevices: [aliceLaptop.deviceId, bobLaptop.deviceId],
        enabled: true,
        material: { kind: "headers", headers: { Authorization: "Bearer sec" } }
      })
    );

    // Bob cannot re-enroll Alice's deviceId under Bob.
    const hijack = await vault().enrollDevice(bob, {
      deviceId: aliceLaptop.deviceId,
      kind: "laptop",
      publicKey: bobLaptop.publicKey,
      ownerUserId: "bob"
    });
    expect(hijack.ok).toBe(false);
    if (!hijack.ok) expect(hijack.error).toBe("forbidden");

    // Bob cannot request a grant using Alice's deviceId.
    const spoofGrant = await vault().grant(bob, await signedGrant(aliceLaptop, orgId, "openai-key"));
    expect(spoofGrant.ok).toBe(false);
    if (!spoofGrant.ok) expect(spoofGrant.error).toBe("forbidden");

    const tsMany = nextTs();
    const spoofMany = await vault().grantMany(bob, {
      providers: ["openai-key"],
      deviceId: aliceLaptop.deviceId,
      ts: tsMany,
      sig: await aliceLaptop.grantSig(orgId, "openai-key", tsMany)
    });
    expect(spoofMany.ok).toBe(false);
    if (!spoofMany.ok) expect(spoofMany.error).toBe("forbidden");

    const tsConn = nextTs();
    const spoofConn = await vault().grantConnection(bob, {
      id: "mcp:org",
      deviceId: aliceLaptop.deviceId,
      ts: tsConn,
      sig: await aliceLaptop.grantSig(orgId, "conn:mcp:org", tsConn)
    });
    expect(spoofConn.ok).toBe(false);
    if (!spoofConn.ok) expect(spoofConn.error).toBe("forbidden");

    const tsConns = nextTs();
    const spoofConns = await vault().grantConnections(bob, {
      ids: ["mcp:org"],
      deviceId: aliceLaptop.deviceId,
      ts: tsConns,
      sig: await aliceLaptop.grantSig(orgId, "conns:mcp:org", tsConns)
    });
    expect(spoofConns.ok).toBe(false);
    if (!spoofConns.ok) expect(spoofConns.error).toBe("forbidden");

    // Alice succeeds with her own device.
    expect((await vault().grant(alice, await signedGrant(aliceLaptop, orgId, "openai-key"))).ok).toBe(true);
    const tsAliceConn = nextTs();
    expect(
      (
        await vault().grantConnection(alice, {
          id: "mcp:org",
          deviceId: aliceLaptop.deviceId,
          ts: tsAliceConn,
          sig: await aliceLaptop.grantSig(orgId, "conn:mcp:org", tsAliceConn)
        })
      ).ok
    ).toBe(true);
  });

  it("allows org-cloud-* runners and rejects personal cloud-* runners on org vault", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const admin = orgUser("admin", orgId);

    const orgCloudDev = await makeDevice(`org-cloud-${crypto.randomUUID()}`);
    const personalCloudDev = await makeDevice(`cloud-${crypto.randomUUID()}`);

    value(
      await vault().enrollDevice(admin, {
        deviceId: orgCloudDev.deviceId,
        kind: "cloud",
        publicKey: orgCloudDev.publicKey
      })
    );
    value(
      await vault().enrollDevice(admin, {
        deviceId: personalCloudDev.deviceId,
        kind: "cloud",
        publicKey: personalCloudDev.publicKey
      })
    );
    const apiKey = `sk-org-runner-${crypto.randomUUID()}`;
    value(
      await vault().putCredential(admin, "openai-key", {
        material: { key: apiKey },
        authorizedDevices: [orgCloudDev.deviceId, personalCloudDev.deviceId]
      })
    );

    // Personal cloud runner token is rejected on org vault.
    const personalDenied = await vault().grant(
      orgRunner("alice", orgId, personalCloudDev.deviceId),
      await signedGrant(personalCloudDev, orgId, "openai-key")
    );
    expect(personalDenied.ok).toBe(false);
    if (!personalDenied.ok) expect(personalDenied.error).toBe("forbidden");

    // Org cloud runner token succeeds.
    const allowed = value(
      await vault().grant(
        orgRunner("alice", orgId, orgCloudDev.deviceId),
        await signedGrant(orgCloudDev, orgId, "openai-key")
      )
    );
    expect(allowed.accessToken).toBe(apiKey);
  });

  it("revokes only departed user's laptops on revokeUserDevices and keeps org-cloud + other members working", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const alice = orgUser("alice", orgId);
    const bob = orgUser("bob", orgId);

    const aliceMac = await makeDevice(`mac-alice-${crypto.randomUUID()}`);
    const bobMac = await makeDevice(`mac-bob-${crypto.randomUUID()}`);
    const orgRunnerDev = await makeDevice(`org-cloud-${crypto.randomUUID()}`);

    value(
      await vault().enrollDevice(alice, {
        deviceId: aliceMac.deviceId,
        kind: "laptop",
        publicKey: aliceMac.publicKey,
        ownerUserId: "alice"
      })
    );
    value(
      await vault().enrollDevice(bob, {
        deviceId: bobMac.deviceId,
        kind: "laptop",
        publicKey: bobMac.publicKey,
        ownerUserId: "bob"
      })
    );
    value(
      await vault().enrollDevice(bob, {
        deviceId: orgRunnerDev.deviceId,
        kind: "cloud",
        publicKey: orgRunnerDev.publicKey
      })
    );
    value(
      await vault().putCredential(bob, "openai-key", {
        material: { key: "sk-org-revoke-test-0001" },
        authorizedDevices: [aliceMac.deviceId, bobMac.deviceId, orgRunnerDev.deviceId]
      })
    );

    const revoked = value(await vault().revokeUserDevices(orgId, "alice"));
    expect(revoked.revoked).toBe(1);

    const aliceDenied = await vault().grant(alice, await signedGrant(aliceMac, orgId, "openai-key"));
    expect(aliceDenied.ok).toBe(false);
    if (!aliceDenied.ok) expect(aliceDenied.error).toBe("device_revoked");

    expect((await vault().grant(bob, await signedGrant(bobMac, orgId, "openai-key"))).ok).toBe(true);
    expect(
      (await vault().grant(orgRunner("bob", orgId, orgRunnerDev.deviceId), await signedGrant(orgRunnerDev, orgId, "openai-key"))).ok
    ).toBe(true);
  });

  it("purgeOrg wipes org vault objects completely and marks them purged without affecting personal vault", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const admin = orgUser("admin", orgId);
    const personal: VaultCaller = { userId: "admin", orgId: "personal", kind: "user" };

    const dev = await makeDevice(`mac-${crypto.randomUUID()}`);
    value(await vault().enrollDevice(admin, { deviceId: dev.deviceId, kind: "laptop", publicKey: dev.publicKey }));
    value(await vault().enrollDevice(personal, { deviceId: dev.deviceId, kind: "laptop", publicKey: dev.publicKey }));
    value(
      await vault().putCredential(admin, "openai-key", {
        material: { key: "sk-org-purge-test-0001" },
        authorizedDevices: [dev.deviceId]
      })
    );
    value(
      await vault().putCredential(personal, "codex", {
        material: codexMaterial(codexTokens(Date.now() + DAY)),
        authorizedDevices: [dev.deviceId]
      })
    );

    const purged = value(await vault().purgeOrg(orgId));
    expect(purged.pendingRevocations).toBe(0);

    const afterStatus = await vault().status(admin);
    expect(afterStatus.ok).toBe(false);
    if (!afterStatus.ok) {
      expect(afterStatus.error).toBe("forbidden");
      expect(afterStatus.message).toBe("this account was deleted");
    }

    // Personal vault remains intact.
    const personalStatus = value(await vault().status(personal));
    expect(personalStatus.devices).toHaveLength(1);
    expect(personalStatus.connections).toHaveLength(1);
  });

  it("allows empty authorizedDevices in org vault for enrolled org devices while keeping personal vault strict", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const admin = orgUser("admin", orgId);
    const alice = orgUser("alice", orgId);
    const personal: VaultCaller = { userId: "alice", orgId: "personal", kind: "user" };

    const orgRunnerDev = await makeDevice(`org-cloud-${crypto.randomUUID()}`);
    const personalCloudDev = await makeDevice(`cloud-${crypto.randomUUID()}`);
    const aliceMac = await makeDevice(`mac-alice-${crypto.randomUUID()}`);
    const personalMac = await makeDevice(`mac-personal-${crypto.randomUUID()}`);

    value(
      await vault().enrollDevice(admin, {
        deviceId: orgRunnerDev.deviceId,
        kind: "cloud",
        publicKey: orgRunnerDev.publicKey
      })
    );
    value(
      await vault().enrollDevice(admin, {
        deviceId: personalCloudDev.deviceId,
        kind: "cloud",
        publicKey: personalCloudDev.publicKey
      })
    );
    value(
      await vault().enrollDevice(alice, {
        deviceId: aliceMac.deviceId,
        kind: "laptop",
        publicKey: aliceMac.publicKey,
        ownerUserId: "alice"
      })
    );
    value(
      await vault().enrollDevice(personal, {
        deviceId: personalMac.deviceId,
        kind: "laptop",
        publicKey: personalMac.publicKey
      })
    );

    const orgKey = `sk-org-empty-auth-${crypto.randomUUID()}`;
    const personalTokens = codexTokens(Date.now() + DAY);
    value(
      await vault().putCredential(admin, "openai-key", {
        material: { key: orgKey },
        authorizedDevices: []
      })
    );
    value(
      await vault().putCredential(personal, "codex", {
        material: codexMaterial(personalTokens),
        authorizedDevices: []
      })
    );

    // Org vault allows enrolled org-cloud runner and enrolled owning laptop.
    const runnerGrant = value(
      await vault().grant(orgRunner("alice", orgId, orgRunnerDev.deviceId), await signedGrant(orgRunnerDev, orgId, "openai-key"))
    );
    expect(runnerGrant.accessToken).toBe(orgKey);
    const macGrant = value(await vault().grant(alice, await signedGrant(aliceMac, orgId, "openai-key")));
    expect(macGrant.accessToken).toBe(orgKey);

    // Personal cloud-* runner and personal vault with authorizedDevices: [] still fail.
    const badRunner = await vault().grant(
      orgRunner("alice", orgId, personalCloudDev.deviceId),
      await signedGrant(personalCloudDev, orgId, "openai-key")
    );
    expect(badRunner.ok).toBe(false);
    if (!badRunner.ok) expect(badRunner.error).toBe("forbidden");

    const personalDenied = await vault().grant(personal, await signedGrant(personalMac, "alice", "codex"));
    expect(personalDenied.ok).toBe(false);
    if (!personalDenied.ok) expect(personalDenied.error).toBe("not_authorized");
  });

  it("blocks non-admins from self-unrevoking admin-revoked laptops or claiming legacy unowned device rows", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const admin = orgUser("admin", orgId, true);
    const bob = orgUser("bob", orgId, false);
    const bobDefault = orgUser("bob", orgId);

    const bobMac = await makeDevice(`mac-bob-${crypto.randomUUID()}`);
    const adminMac = await makeDevice(`mac-admin-${crypto.randomUUID()}`);
    const orgCloudDev = await makeDevice(`org-cloud-${crypto.randomUUID()}`);

    value(
      await vault().enrollDevice(bob, {
        deviceId: bobMac.deviceId,
        kind: "laptop",
        publicKey: bobMac.publicKey,
        ownerUserId: "bob"
      })
    );
    value(
      await vault().enrollDevice(admin, {
        deviceId: adminMac.deviceId,
        kind: "laptop",
        publicKey: adminMac.publicKey,
        ownerUserId: "admin"
      })
    );
    value(
      await vault().enrollDevice(admin, {
        deviceId: orgCloudDev.deviceId,
        kind: "cloud",
        publicKey: orgCloudDev.publicKey
      })
    );
    value(
      await vault().putCredential(admin, "openai-key", {
        material: { key: "sk-org-admin-revoke-0001" },
        authorizedDevices: [bobMac.deviceId, adminMac.deviceId, orgCloudDev.deviceId]
      })
    );

    // 1. Admin revokes Bob's laptop.
    value(await vault().revokeDevice(admin, bobMac.deviceId));

    // Bob rotates to a brand-new keypair and tries to re-enroll the revoked deviceId -> REJECTED!
    const bobRotated = await makeDevice(bobMac.deviceId);
    for (const caller of [bob, bobDefault]) {
      const selfUnrevoke = await vault().enrollDevice(caller, {
        deviceId: bobMac.deviceId,
        kind: "laptop",
        publicKey: bobRotated.publicKey,
        ownerUserId: "bob"
      });
      expect(selfUnrevoke.ok).toBe(false);
      if (!selfUnrevoke.ok) {
        expect(selfUnrevoke.error).toBe("device_revoked");
        expect(selfUnrevoke.status).toBe(403);
      }
    }
    // Grants with both old and rotated keys remain denied.
    expect(await vault().grant(bob, await signedGrant(bobMac, orgId, "openai-key"))).toMatchObject({
      ok: false,
      error: "device_revoked"
    });
    expect(await vault().grant(bob, await signedGrant(bobRotated, orgId, "openai-key"))).toMatchObject({
      ok: false,
      error: "device_revoked"
    });

    // 2. Seed a legacy unowned laptop row (owner_user_id IS NULL) in VaultDevices SQLite.
    const legacyDev = await makeDevice(`mac-legacy-${crypto.randomUUID()}`);
    await runInDurableObject(devicesStub(env, orgId, "org"), (_inst, state) => {
      state.storage.sql.exec(
        "INSERT INTO devices (device_id, kind, public_key, enrolled_at, revoked_at, last_grant_ts, parent_id, owner_user_id) VALUES (?, 'laptop', ?, ?, NULL, 0, NULL, NULL)",
        legacyDev.deviceId,
        legacyDev.publicKey,
        Date.now()
      );
    });

    // Non-admin Bob cannot claim the legacy unowned laptop OR overwrite an unowned org-cloud row!
    const bobClaimKey = await makeDevice(legacyDev.deviceId);
    const claimLegacy = await vault().enrollDevice(bob, {
      deviceId: legacyDev.deviceId,
      kind: "laptop",
      publicKey: bobClaimKey.publicKey,
      ownerUserId: "bob"
    });
    expect(claimLegacy.ok).toBe(false);
    if (!claimLegacy.ok) {
      expect(claimLegacy.error).toBe("forbidden");
      expect(claimLegacy.status).toBe(403);
    }

    const claimCloud = await vault().enrollDevice(bob, {
      deviceId: orgCloudDev.deviceId,
      kind: "laptop",
      publicKey: bobClaimKey.publicKey,
      ownerUserId: "bob"
    });
    expect(claimCloud.ok).toBe(false);
    if (!claimCloud.ok) {
      expect(claimCloud.error).toBe("forbidden");
      expect(claimCloud.status).toBe(403);
    }

    // Legacy row stays unowned with its original key untouched.
    const statusAfter = value(await vault().status(admin));
    expect(statusAfter.devices.find((d) => d.deviceId === legacyDev.deviceId)?.ownerUserId).toBeUndefined();

    // 3. Admin can rotate their own revoked laptop with a fresh key, but still cannot reuse the revoked key or hijack Bob's device.
    value(await vault().revokeDevice(admin, adminMac.deviceId));
    expect(
      await vault().enrollDevice(admin, {
        deviceId: adminMac.deviceId,
        kind: "laptop",
        publicKey: adminMac.publicKey,
        ownerUserId: "admin"
      })
    ).toMatchObject({ ok: false, error: "device_revoked" });

    const adminRotated = await makeDevice(adminMac.deviceId);
    value(
      await vault().enrollDevice(admin, {
        deviceId: adminMac.deviceId,
        kind: "laptop",
        publicKey: adminRotated.publicKey,
        ownerUserId: "admin"
      })
    );
    expect((await vault().grant(admin, await signedGrant(adminRotated, orgId, "openai-key"))).ok).toBe(true);

    // Admin still cannot re-enroll Bob's deviceId under admin ownership.
    const adminHijackBob = await vault().enrollDevice(admin, {
      deviceId: bobMac.deviceId,
      kind: "laptop",
      publicKey: (await makeDevice(bobMac.deviceId)).publicKey,
      ownerUserId: "admin"
    });
    expect(adminHijackBob).toMatchObject({ ok: false, error: "forbidden" });
  });

  it("rejects consumer OAuth uploads in Org Vault while allowing all API keys and GitHub App", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const admin = orgUser("admin", orgId, true);
    const runnerDev = await makeDevice(`org-cloud-${crypto.randomUUID()}`);
    const runner = orgRunner("alice", orgId, runnerDev.deviceId);

    value(
      await vault().enrollDevice(admin, {
        deviceId: runnerDev.deviceId,
        kind: "cloud",
        publicKey: runnerDev.publicKey
      })
    );

    const oauthUploads: readonly [VaultProviderId, Record<string, unknown>, string][] = [
      ["codex", codexMaterial(codexTokens(Date.now() + DAY)), ORG_VAULT_OAUTH_REFUSAL],
      [
        "claude",
        {
          claudeAiOauth: {
            accessToken: "sk-ant-oat01-org",
            refreshToken: "sk-ant-ort01-org",
            expiresAt: Date.now() + HOUR,
            scopes: ["user:inference"]
          }
        },
        ORG_VAULT_OAUTH_REFUSAL
      ],
      ["copilot", { copilotToken: "gho_abcdefghijklmnopqrstuvwxyz0123", login: "octocat" }, ORG_VAULT_OAUTH_REFUSAL],
      [
        "grok",
        {
          grokAuth: {
            key: "xai-access",
            refresh_token: "xai-refresh",
            expires_at: new Date(Date.now() + HOUR).toISOString(),
            oidc_issuer: "https://auth.x.ai",
            oidc_client_id: "client-1"
          },
          scope: "https://auth.x.ai::client-1"
        },
        ORG_VAULT_OAUTH_REFUSAL
      ],
      [
        "xai-oauth",
        { xaiOauth: { tokens: { access_token: "at", refresh_token: "rt" } } },
        ORG_VAULT_OAUTH_REFUSAL
      ],
      [
        "nous",
        {
          nousAuth: {
            access_token: "at",
            refresh_token: "rt",
            portal_base_url: "https://portal.nousresearch.com",
            inference_base_url: "https://inference-api.nousresearch.com/v1"
          }
        },
        ORG_VAULT_OAUTH_REFUSAL
      ],
      [
        "devin",
        { devinCredentials: { windsurf_api_key: "devin-key-0123456789", api_server_url: "https://server.codeium.com" } },
        ORG_VAULT_OAUTH_REFUSAL
      ],
      [
        "muse",
        { museAuth: { providers: { meta: { access_token: "meta-at", refresh_token: "meta-rt" } } } },
        ORG_VAULT_OAUTH_REFUSAL
      ],
      [
        "antigravity",
        { antigravityToken: { token: { refresh_token: "1//rt" } } },
        ANTIGRAVITY_VAULT_UPLOAD_REFUSAL
      ]
    ];

    for (const [provider, material, expectedMessage] of oauthUploads) {
      const putRes = await vault().putCredential(admin, provider, {
        material: material as never,
        authorizedDevices: [runnerDev.deviceId]
      });
      expect(putRes, `putCredential(${provider})`).toMatchObject({
        ok: false,
        error: "bad_request",
        status: 400,
        message: expectedMessage
      });
      // Direct VaultAccount.put also rejects org OAuth uploads.
      const directRes = await accountStub(env, orgId, provider, "org").put(
        orgId,
        provider,
        material as never,
        [runnerDev.deviceId],
        undefined,
        "org"
      );
      expect(directRes, `account.put(${provider})`).toMatchObject({
        ok: false,
        error: "bad_request",
        status: 400,
        message: expectedMessage
      });
    }

    // All API key providers succeed for PUT + grant + grantMany in Org Vault.
    const uploadedKeys = new Map<VaultProviderId, string>();
    for (const provider of VAULT_KEY_PROVIDERS) {
      const key = `sk-${provider}-org-team-0123456789`;
      uploadedKeys.set(provider, key);
      value(
        await vault().putCredential(admin, provider, {
          material: { key },
          authorizedDevices: [runnerDev.deviceId]
        })
      );
      const granted = value(await vault().grant(runner, await signedGrant(runnerDev, orgId, provider)));
      expect(granted.accessToken, provider).toBe(key);
    }

    // GitHub App connects via device flow and grants repo-scoped installation tokens in Org Vault.
    mockUpstream({
      ...githubConnectRoutes(),
      [INSTALLATIONS]: () => json({ installations: [{ id: 77, account: { login: "octo-org", type: "Organization" }, suspended_at: null }] }),
      [`${API}/repos/octo-org/app`]: () => json({ permissions: { push: true } }),
      [mintUrl(77)]: () => json({ token: "ghs_org_install_token_001", expires_at: new Date(Date.now() + HOUR).toISOString() }, 201)
    });
    await connectGithub(admin, runnerDev.deviceId);
    const ghGrant = value(
      await vault().grant(runner, await signedGrant(runnerDev, orgId, "github", nextTs(), "octo-org/app"))
    );
    expect(ghGrant).toMatchObject({ provider: "github", accessToken: "ghs_org_install_token_001", installationId: 77 });

    // grantMany works for all API keys + github in a single signed batch.
    const allowedBatch = [...VAULT_KEY_PROVIDERS, "github" as const].sort();
    const reply = value(
      await vault().grantMany(runner, await batchGrant(runnerDev, orgId, allowedBatch, "octo-org/app"))
    );
    expect(reply.missing).toEqual([]);
    expect(reply.grants.map((g) => g.provider)).toEqual(allowedBatch);
    for (const [provider, key] of uploadedKeys) {
      expect(reply.grants.find((g) => g.provider === provider)?.accessToken).toBe(key);
    }
    expect(reply.grants.find((g) => g.provider === "github")?.accessToken).toBe("ghs_org_install_token_001");
  });

  it("refuses leasing or activating legacy Org Vault OAuth rows without upstream calls, keeps grantMany API keys working, and preserves cleanup", async () => {
    const orgId = `org_${crypto.randomUUID()}`;
    const admin = orgUser("admin", orgId, true);
    const runnerDev = await makeDevice(`org-cloud-${crypto.randomUUID()}`);
    const runner = orgRunner("alice", orgId, runnerDev.deviceId);

    value(
      await vault().enrollDevice(admin, {
        deviceId: runnerDev.deviceId,
        kind: "cloud",
        publicKey: runnerDev.publicKey
      })
    );
    value(
      await vault().putCredential(admin, "openai-key", {
        material: { key: "sk-org-team-openai-9999" },
        authorizedDevices: [runnerDev.deviceId]
      })
    );
    value(
      await vault().putCredential(admin, "anthropic-key", {
        material: { key: "sk-ant-api03-team-9999" },
        authorizedDevices: [runnerDev.deviceId]
      })
    );

    // Seed legacy org OAuth rows directly in SQLite as if uploaded before the restriction.
    const codexSlot = await seedLegacyOrgOauthRow(orgId, "codex", [runnerDev.deviceId]);
    const claudeSlot = await seedLegacyOrgOauthRow(orgId, "claude", [runnerDev.deviceId]);
    const grokSlot = await seedLegacyOrgOauthRow(orgId, "grok", [runnerDev.deviceId]);
    const agSlot = await seedLegacyOrgOauthRow(orgId, "antigravity", [runnerDev.deviceId]);

    // Zero outbound OAuth refresh / usage calls allowed.
    const upstream = mockUpstream({
      ...githubConnectRoutes(),
      [INSTALLATIONS]: () => json({ installations: [{ id: 88, account: { login: "octo-org", type: "Organization" }, suspended_at: null }] }),
      [`${API}/repos/octo-org/app`]: () => json({ permissions: { push: true } }),
      [mintUrl(88)]: () => json({ token: "ghs_org_batch_token_001", expires_at: new Date(Date.now() + HOUR).toISOString() }, 201)
    });
    await connectGithub(admin, runnerDev.deviceId);
    const githubCalls = upstream.calls.length;

    // status and accounts still inspect legacy OAuth rows cleanly.
    const status = value(await vault().status(admin));
    expect(status.connections.map((c) => c.provider)).toEqual(
      expect.arrayContaining(["codex", "claude", "grok", "antigravity", "openai-key", "anthropic-key", "github"])
    );
    expect(value(await vault().accounts(admin, "codex"))).toMatchObject([{ slot: codexSlot, active: true }]);
    expect(value(await vault().accounts(admin, "claude"))).toMatchObject([{ slot: claudeSlot, active: true }]);

    // Single grants reject every legacy OAuth row with 409 needs_reconnect without touching upstream.
    for (const [provider, expectedMessage] of [
      ["codex", ORG_VAULT_OAUTH_GRANT_REFUSAL],
      ["claude", ORG_VAULT_OAUTH_GRANT_REFUSAL],
      ["grok", ORG_VAULT_OAUTH_GRANT_REFUSAL],
      ["antigravity", ANTIGRAVITY_VAULT_GRANT_REFUSAL]
    ] as const) {
      const res = await vault().grant(runner, await signedGrant(runnerDev, orgId, provider));
      expect(res, `grant(${provider})`).toMatchObject({
        ok: false,
        error: "needs_reconnect",
        status: 409,
        message: expectedMessage
      });
      // Direct VaultAccount.grant also refuses.
      const direct = await accountStub(env, orgId, provider, "org").grant(
        orgId,
        provider,
        runnerDev.deviceId,
        undefined,
        undefined,
        undefined,
        false,
        false,
        undefined,
        "org"
      );
      expect(direct, `account.grant(${provider})`).toMatchObject({
        ok: false,
        error: "needs_reconnect",
        status: 409,
        message: expectedMessage
      });
    }
    expect(upstream.calls).toHaveLength(githubCalls);

    // accountUsage refuses legacy org claude OAuth without hitting Anthropic, and returns not_found for codex.
    expect(await vault().accountUsage(admin, "claude", claudeSlot)).toMatchObject({
      ok: false,
      error: "needs_reconnect",
      status: 409,
      message: ORG_VAULT_OAUTH_GRANT_REFUSAL
    });
    expect(await vault().accountUsage(admin, "codex", codexSlot)).toMatchObject({
      ok: false,
      error: "not_found",
      status: 404
    });
    expect(upstream.calls).toHaveLength(githubCalls);

    // grantMany still grants API keys + github while rejecting legacy OAuth rows in `missing`.
    const mixedProviders: VaultProviderId[] = ["anthropic-key", "antigravity", "claude", "codex", "github", "grok", "openai-key"];
    const mixed = value(await vault().grantMany(runner, await batchGrant(runnerDev, orgId, mixedProviders, "octo-org/app")));
    expect(mixed.grants.map((g) => [g.provider, g.accessToken])).toEqual([
      ["anthropic-key", "sk-ant-api03-team-9999"],
      ["github", "ghs_org_batch_token_001"],
      ["openai-key", "sk-org-team-openai-9999"]
    ]);
    expect(mixed.missing).toEqual([
      { provider: "antigravity", error: "needs_reconnect", message: ANTIGRAVITY_VAULT_GRANT_REFUSAL },
      { provider: "claude", error: "needs_reconnect", message: ORG_VAULT_OAUTH_GRANT_REFUSAL },
      { provider: "codex", error: "needs_reconnect", message: ORG_VAULT_OAUTH_GRANT_REFUSAL },
      { provider: "grok", error: "needs_reconnect", message: ORG_VAULT_OAUTH_GRANT_REFUSAL }
    ]);
    // Only GitHub App endpoints were called for the batch.
    expect(upstream.calls.slice(githubCalls).every((c) => c.url.startsWith(API))).toBe(true);

    // activateAccount allows deactivating (slot: null) but refuses activating a slot on legacy org OAuth rows.
    const deactivated = value(await vault().activateAccount(admin, "codex", null));
    expect(deactivated).toMatchObject([{ slot: codexSlot, active: false }]);
    expect(await vault().activateAccount(admin, "codex", codexSlot)).toMatchObject({
      ok: false,
      error: "bad_request",
      status: 400,
      message: ORG_VAULT_OAUTH_REFUSAL
    });
    expect(await vault().activateAccount(admin, "antigravity", agSlot)).toMatchObject({
      ok: false,
      error: "bad_request",
      status: 400,
      message: ANTIGRAVITY_VAULT_UPLOAD_REFUSAL
    });

    // forgetAccount cleanly removes a legacy OAuth slot.
    expect(value(await vault().forgetAccount(admin, "codex", codexSlot))).toEqual([]);
    expect(value(await vault().accounts(admin, "codex"))).toEqual([]);

    // disconnect cleanly removes all legacy OAuth slots for a provider.
    const afterDisconnect = value(await vault().disconnect(admin, "claude"));
    expect(afterDisconnect.connections.find((c) => c.provider === "claude")).toBeUndefined();
    expect(value(await vault().accounts(admin, "claude"))).toEqual([]);

    // purgeOrg cleanly wipes remaining legacy OAuth rows (grok, antigravity) along with org data.
    expect(value(await vault().purgeOrg(orgId))).toMatchObject({ pendingRevocations: expect.any(Number) });
    const grokTables = await runInDurableObject(accountStub(env, orgId, "grok", "org"), (_inst, state) =>
      state.storage.sql
        .exec<{ name: string }>("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE '\\_%' ESCAPE '\\' AND name NOT LIKE 'sqlite_%'")
        .toArray()
        .map((r) => r.name)
    );
    expect(grokTables).toEqual(["purge_marker"]);
    expect(grokSlot).toBeTruthy();
  });

  it("keeps Personal Vault unchanged for allowed consumer OAuth providers while still rejecting antigravity", async () => {
    const userId = `user_${crypto.randomUUID()}`;
    const personal: VaultCaller = { userId, orgId: "personal", kind: "user" };
    const mac = await makeDevice(`mac-${crypto.randomUUID()}`);
    value(await vault().enrollDevice(personal, { deviceId: mac.deviceId, kind: "laptop", publicKey: mac.publicKey }));

    const tokens = codexTokens(Date.now() + DAY);
    value(
      await vault().putCredential(personal, "codex", {
        material: codexMaterial(tokens),
        authorizedDevices: [mac.deviceId]
      })
    );
    const codexGrant = value(await vault().grant(personal, await signedGrant(mac, userId, "codex")));
    expect(codexGrant.accessToken).toBe(tokens.access_token);

    const agPut = await vault().putCredential(personal, "antigravity", {
      material: { antigravityToken: { token: { refresh_token: "1//rt" } } } as never,
      authorizedDevices: [mac.deviceId]
    });
    expect(agPut).toMatchObject({
      ok: false,
      error: "bad_request",
      status: 400,
      message: ANTIGRAVITY_VAULT_UPLOAD_REFUSAL
    });
  });
});
