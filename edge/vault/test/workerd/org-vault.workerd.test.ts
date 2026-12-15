import { describe, expect, it } from "vitest";
import type { VaultCaller } from "../../src/api";
import { makeDevice } from "../support";
import { DAY, codexMaterial, codexTokens, nextTs, signedGrant, value, vault } from "./helpers";

const orgUser = (userId: string, orgId: string): VaultCaller => ({
  userId,
  orgId,
  kind: "user",
  scope: "org"
});

const orgRunner = (userId: string, orgId: string, deviceId: string): VaultCaller => ({
  userId,
  orgId,
  kind: "runner",
  deviceId,
  scope: "org"
});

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

    const orgTokens = codexTokens(Date.now() + DAY);
    const personalTokens = codexTokens(Date.now() + DAY);
    value(
      await vault().putCredential(orgCaller, "codex", {
        material: codexMaterial(orgTokens),
        authorizedDevices: [orgDev.deviceId]
      })
    );
    value(
      await vault().putCredential(personalCaller, "codex", {
        material: codexMaterial(personalTokens),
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
    const wrongPrincipalSig = await orgDev.grantSig("alice", "codex", tsWrong);
    const badGrant = await vault().grant(orgCaller, {
      provider: "codex",
      deviceId: orgDev.deviceId,
      ts: tsWrong,
      sig: wrongPrincipalSig
    });
    expect(badGrant.ok).toBe(false);

    const orgGrant = value(await vault().grant(orgCaller, await signedGrant(orgDev, sharedId, "codex")));
    expect(orgGrant.accessToken).toBe(orgTokens.access_token);

    const personalGrant = value(await vault().grant(personalCaller, await signedGrant(personalDev, sharedId, "codex")));
    expect(personalGrant.accessToken).toBe(personalTokens.access_token);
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
      await vault().putCredential(alice, "codex", {
        material: codexMaterial(codexTokens(Date.now() + DAY)),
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
    const spoofGrant = await vault().grant(bob, await signedGrant(aliceLaptop, orgId, "codex"));
    expect(spoofGrant.ok).toBe(false);
    if (!spoofGrant.ok) expect(spoofGrant.error).toBe("forbidden");

    const tsMany = nextTs();
    const spoofMany = await vault().grantMany(bob, {
      providers: ["codex"],
      deviceId: aliceLaptop.deviceId,
      ts: tsMany,
      sig: await aliceLaptop.grantSig(orgId, "codex", tsMany)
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
    expect((await vault().grant(alice, await signedGrant(aliceLaptop, orgId, "codex"))).ok).toBe(true);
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
    const tokens = codexTokens(Date.now() + DAY);
    value(
      await vault().putCredential(admin, "codex", {
        material: codexMaterial(tokens),
        authorizedDevices: [orgCloudDev.deviceId, personalCloudDev.deviceId]
      })
    );

    // Personal cloud runner token is rejected on org vault.
    const personalDenied = await vault().grant(
      orgRunner("alice", orgId, personalCloudDev.deviceId),
      await signedGrant(personalCloudDev, orgId, "codex")
    );
    expect(personalDenied.ok).toBe(false);
    if (!personalDenied.ok) expect(personalDenied.error).toBe("forbidden");

    // Org cloud runner token succeeds.
    const allowed = value(
      await vault().grant(
        orgRunner("alice", orgId, orgCloudDev.deviceId),
        await signedGrant(orgCloudDev, orgId, "codex")
      )
    );
    expect(allowed.accessToken).toBe(tokens.access_token);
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
      await vault().putCredential(bob, "codex", {
        material: codexMaterial(codexTokens(Date.now() + DAY)),
        authorizedDevices: [aliceMac.deviceId, bobMac.deviceId, orgRunnerDev.deviceId]
      })
    );

    const revoked = value(await vault().revokeUserDevices(orgId, "alice"));
    expect(revoked.revoked).toBe(1);

    const aliceDenied = await vault().grant(alice, await signedGrant(aliceMac, orgId, "codex"));
    expect(aliceDenied.ok).toBe(false);
    if (!aliceDenied.ok) expect(aliceDenied.error).toBe("device_revoked");

    expect((await vault().grant(bob, await signedGrant(bobMac, orgId, "codex"))).ok).toBe(true);
    expect(
      (await vault().grant(orgRunner("bob", orgId, orgRunnerDev.deviceId), await signedGrant(orgRunnerDev, orgId, "codex"))).ok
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
      await vault().putCredential(admin, "codex", {
        material: codexMaterial(codexTokens(Date.now() + DAY)),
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

    const orgTokens = codexTokens(Date.now() + DAY);
    const personalTokens = codexTokens(Date.now() + DAY);
    value(
      await vault().putCredential(admin, "codex", {
        material: codexMaterial(orgTokens),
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
      await vault().grant(orgRunner("alice", orgId, orgRunnerDev.deviceId), await signedGrant(orgRunnerDev, orgId, "codex"))
    );
    expect(runnerGrant.accessToken).toBe(orgTokens.access_token);
    const macGrant = value(await vault().grant(alice, await signedGrant(aliceMac, orgId, "codex")));
    expect(macGrant.accessToken).toBe(orgTokens.access_token);

    // Personal cloud-* runner and personal vault with authorizedDevices: [] still fail.
    const badRunner = await vault().grant(
      orgRunner("alice", orgId, personalCloudDev.deviceId),
      await signedGrant(personalCloudDev, orgId, "codex")
    );
    expect(badRunner.ok).toBe(false);
    if (!badRunner.ok) expect(badRunner.error).toBe("forbidden");

    const personalDenied = await vault().grant(personal, await signedGrant(personalMac, "alice", "codex"));
    expect(personalDenied.ok).toBe(false);
    if (!personalDenied.ok) expect(personalDenied.error).toBe("not_authorized");
  });
});
