import { SELF, env, introspectWorkflow } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { b64urlEncode } from "../../src/cloud/crypto";
import { type Env } from "../../src/env";
import {
  CATALOG_FORMATS,
  canonicalJson,
  encodeStandardBase64,
  orgCatalogR2Key,
  orgKeyProofMessage,
  pluginKeyFingerprint,
  sha256Hex,
  type OrgCatalogItem,
  type OrgCatalogKind,
  type OrgSigningKey
} from "../../src/org-catalog";
import { MAX_LIVE_STEP_UPS, STEP_UP_TTL_MS, newStepUpToken, stepUpHash } from "../../src/step-up";
import { signWorkOsPayload } from "../../src/user-directory";

const WORKOS_SECRET = "workos_whsec_test";
const edgeEnv = { ...(env as unknown as Env), WORKOS_API_KEY: "sk_test" };
const enc = new TextEncoder();
const dec = new TextDecoder();
const newId = (prefix: string) => `${prefix}_${crypto.randomUUID().replaceAll("-", "").slice(0, 10)}`;

interface Signer {
  readonly key: string;
  sign(message: string): Promise<string>;
}

const newSigner = async (): Promise<Signer> => {
  const pair = (await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair;
  const raw = new Uint8Array((await crypto.subtle.exportKey("raw", pair.publicKey)) as ArrayBuffer);
  return {
    key: b64urlEncode(raw),
    sign: async (msg: string) =>
      b64urlEncode(new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, pair.privateKey, enc.encode(msg))))
  };
};

const makePackageBytes = async (
  signer: Signer,
  kind: OrgCatalogKind,
  manifestInput: Record<string, unknown>,
  rawFiles: Record<string, Uint8Array> = {}
): Promise<{ rawBytes: Uint8Array; sha256: string; base64: string }> => {
  const fileHashes: Record<string, string> = {};
  const filesB64: Record<string, string> = {};
  for (const [rel, bytes] of Object.entries(rawFiles)) {
    fileHashes[rel] = await sha256Hex(bytes);
    filesB64[rel] = encodeStandardBase64(bytes);
  }
  const spec = CATALOG_FORMATS[kind];
  const manifestForSig = { ...manifestInput, signature: { key: signer.key, files: fileHashes } };
  const sig = await signer.sign(`${spec.prefix}${canonicalJson(manifestForSig)}`);
  const rawBytes = enc.encode(
    JSON.stringify({
      format: spec.format,
      manifest: { ...manifestInput, signature: { key: signer.key, files: fileHashes, sig } },
      files: filesB64
    })
  );
  return {
    rawBytes,
    sha256: await sha256Hex(rawBytes),
    base64: encodeStandardBase64(rawBytes)
  };
};

const workosWebhook = async (event: string, data: Record<string, unknown>) => {
  const payload = JSON.stringify({
    id: `evt_${crypto.randomUUID()}`,
    event,
    data,
    created_at: new Date().toISOString()
  });
  const t = Date.now();
  const v1 = await signWorkOsPayload(WORKOS_SECRET, t, payload);
  const res = await SELF.fetch("https://edge.test/workos/webhook", {
    method: "POST",
    headers: { "content-type": "application/json", "workos-signature": `t=${t}, v1=${v1}` },
    body: payload
  });
  expect(res.status).toBe(200);
  await res.body?.cancel();
};

const workosControl = (path: "__users" | "__memberships" | "__orgs", body: unknown) =>
  fetch(`https://api.workos.com/${path}`, { method: "POST", body: JSON.stringify(body) }).then(
    (r) => r.json() as Promise<Record<string, string>>
  );

const seedOrg = async (
  orgId: string,
  orgName: string,
  members: ReadonlyArray<{ readonly userId: string; readonly role: "admin" | "member" }>
) => {
  const stamp = "2026-12-01T10:00:00.000Z";
  await workosControl("__orgs", { id: orgId, name: orgName });
  await workosWebhook("organization.created", {
    object: "organization",
    id: orgId,
    name: orgName,
    external_id: null,
    domains: [],
    created_at: stamp,
    updated_at: stamp
  });
  for (const m of members) {
    await workosControl("__users", { id: m.userId, email: `${m.userId}@example.net`, email_verified: true });
    await workosControl("__memberships", {
      user_id: m.userId,
      organization_id: orgId,
      role: m.role,
      email: `${m.userId}@example.net`,
      organization_name: orgName
    });
    await workosWebhook("organization_membership.created", {
      object: "organization_membership",
      id: `om_${m.userId}_${orgId}`,
      user_id: m.userId,
      organization_id: orgId,
      status: "active",
      role: { slug: m.role },
      created_at: stamp,
      updated_at: stamp
    });
  }
};

const api = (method: string, path: string, token?: string, body?: unknown, headers: Record<string, string> = {}) =>
  SELF.fetch(`https://edge.test${path}`, {
    method,
    headers: {
      ...(token ? { authorization: token.startsWith("Bearer ") ? token : `Bearer ${token}` } : {}),
      ...(body !== undefined ? { "content-type": "application/json" } : {}),
      ...headers
    },
    ...(body !== undefined ? { body: JSON.stringify(body) } : {})
  });

const jsonOf = async <T = Record<string, unknown>>(res: Response): Promise<{ status: number; body: T }> => ({
  status: res.status,
  body: (await res.json()) as T
});

const issueStepUp = async (userId: string): Promise<string> => {
  const token = newStepUpToken();
  const hash = (await stepUpHash(token))!;
  const dir = env.USER_DIRECTORY!.get(env.USER_DIRECTORY!.idFromName("users1"));
  await dir.issueStepUp(userId, hash, STEP_UP_TTL_MS, MAX_LIVE_STEP_UPS);
  return token;
};

const connectOrgWs = async (token: string, orgId: string) => {
  const res = await SELF.fetch(`https://edge.test/org/${orgId}/ws?device=dev1`, {
    headers: { authorization: `Bearer ${token}`, upgrade: "websocket" }
  });
  expect(res.status).toBe(101);
  const ws = res.webSocket!;
  ws.accept();
  const messages: Record<string, unknown>[] = [];
  ws.addEventListener("message", (evt) => {
    if (typeof evt.data === "string") {
      messages.push(JSON.parse(evt.data) as Record<string, unknown>);
    }
  });
  await expect.poll(() => messages.some((m) => m.type === "hello")).toBe(true);
  return { ws, messages };
};

describe("Milestone 5: Org Catalog & Signing Keys", () => {
  it("enforces step-up key registration, refuses tampered/untrusted/revoked publishes before R2, supports runner policy and revocation", async () => {
    const orgId = newId("org_m5");
    const admin = newId("user_admin");
    const member = newId("user_member");
    const outsider = newId("user_outsider");
    await seedOrg(orgId, "Catalog Corp", [
      { userId: admin, role: "admin" },
      { userId: member, role: "member" }
    ]);

    const adminTok = `${admin}@${orgId}`;
    const memberTok = `${member}@${orgId}`;
    const outsiderTok = `${outsider}@${orgId}`;

    const wsConn = await connectOrgWs(memberTok, orgId);

    const signer = await newSigner();
    const untrustedSigner = await newSigner();
    const proof = await signer.sign(orgKeyProofMessage(orgId, signer.key));

    // 1. Non-admin member & outsider cannot register or revoke signing keys.
    expect((await api("POST", `/org/${orgId}/signing-keys`, memberTok, { key: signer.key, label: "Dev", proof, stepUp: await issueStepUp(member) })).status).toBe(403);
    expect((await api("POST", `/org/${orgId}/signing-keys`, outsiderTok, { key: signer.key, label: "Dev", proof, stepUp: await issueStepUp(outsider) })).status).toBe(403);

    // 2. Admin without step-up ticket gets 403 step_up_required; wrong user's step-up fails too.
    expect(await jsonOf(await api("POST", `/org/${orgId}/signing-keys`, adminTok, { key: signer.key, label: "Release Key", proof }))).toMatchObject({
      status: 403,
      body: { error: "step_up_required" }
    });
    expect(
      await jsonOf(
        await api("POST", `/org/${orgId}/signing-keys`, adminTok, {
          key: signer.key,
          label: "Release Key",
          proof,
          stepUp: await issueStepUp(member)
        })
      )
    ).toMatchObject({ status: 403, body: { error: "step_up_required" } });

    // 3. Bad proof returns 400 invalid_proof and does not consume valid step-up ticket.
    const adminStepUp = await issueStepUp(admin);
    expect(
      await jsonOf(
        await api("POST", `/org/${orgId}/signing-keys`, adminTok, {
          key: signer.key,
          label: "Release Key",
          proof: await untrustedSigner.sign(orgKeyProofMessage(orgId, signer.key)),
          stepUp: adminStepUp
        })
      )
    ).toMatchObject({ status: 400, body: { error: "invalid_proof" } });

    // 4. Valid step-up + proof registers key 201 and broadcasts org_signing_key_updated; ticket is single-use.
    const reg = await jsonOf<{ key: OrgSigningKey }>(
      await api("POST", `/org/${orgId}/signing-keys`, adminTok, {
        key: signer.key,
        label: "Release Key",
        proof,
        stepUp: adminStepUp
      })
    );
    expect(reg.status).toBe(201);
    expect(reg.body.key).toMatchObject({
      key: signer.key,
      fingerprint: await pluginKeyFingerprint(signer.key),
      label: "Release Key",
      addedBy: admin,
      revokedAt: null,
      revokedBy: null
    });
    await expect.poll(() => wsConn.messages.some((m) => m.type === "org_signing_key_updated")).toBe(true);

    // Same ticket cannot be reused; registering duplicate active key returns 409 key_exists when given fresh step-up.
    expect((await api("POST", `/org/${orgId}/signing-keys`, adminTok, { key: signer.key, label: "Release Key", proof, stepUp: adminStepUp })).status).toBe(403);
    expect(
      await jsonOf(
        await api("POST", `/org/${orgId}/signing-keys`, adminTok, {
          key: signer.key,
          label: "Release Key",
          proof,
          stepUp: await issueStepUp(admin)
        })
      )
    ).toMatchObject({ status: 409, body: { error: "key_exists" } });

    // 5. Tampered signature or untrusted key writes NOTHING to R2!
    const validPlugin = await makePackageBytes(
      signer,
      "plugin",
      { id: "org-plugin", name: "Org Plugin", version: "1.0.0", entry: "init.luau" },
      { "init.luau": enc.encode("return true") }
    );
    const tamperedParsed = JSON.parse(dec.decode(validPlugin.rawBytes)) as {
      format: string;
      manifest: Record<string, unknown>;
      files: Record<string, string>;
    };
    tamperedParsed.files["init.luau"] = encodeStandardBase64(enc.encode("return false"));
    const tamperedB64 = encodeStandardBase64(enc.encode(JSON.stringify(tamperedParsed)));

    expect(
      await jsonOf(
        await api("POST", `/org/${orgId}/catalog`, adminTok, {
          kind: "plugin",
          id: "org-plugin",
          version: "1.0.0",
          artifactBase64: tamperedB64
        })
      )
    ).toMatchObject({ status: 400, body: { error: "tampered_signature" } });
    expect((await env.BLOBS.list({ prefix: `org-catalog/${orgId}/` })).objects).toHaveLength(0);

    const untrustedPlugin = await makePackageBytes(
      untrustedSigner,
      "plugin",
      { id: "untrusted-plug", name: "Untrusted", version: "1.0.0" },
      { "init.luau": enc.encode("return 1") }
    );
    expect(
      await jsonOf(
        await api("POST", `/org/${orgId}/catalog`, adminTok, {
          kind: "plugin",
          id: "untrusted-plug",
          version: "1.0.0",
          artifactBase64: untrustedPlugin.base64
        })
      )
    ).toMatchObject({ status: 403, body: { error: "untrusted_signing_key" } });
    expect((await env.BLOBS.list({ prefix: `org-catalog/${orgId}/` })).objects).toHaveLength(0);

    // Non-admin member cannot publish.
    expect(
      (
        await api("POST", `/org/${orgId}/catalog`, memberTok, {
          kind: "plugin",
          id: "org-plugin",
          version: "1.0.0",
          artifactBase64: validPlugin.base64
        })
      ).status
    ).toBe(403);

    // 6. Admin publishes plugin, template, theme, and mcp.
    const pubPlugin = await jsonOf<{ item: OrgCatalogItem }>(
      await api("POST", `/org/${orgId}/catalog`, adminTok, {
        kind: "plugin",
        id: "org-plugin",
        version: "1.0.0",
        description: "Verified org plugin",
        recommended: true,
        autoLoadCloud: false,
        artifactBase64: validPlugin.base64
      })
    );
    expect(pubPlugin.status).toBe(201);
    expect(pubPlugin.body.item).toMatchObject({
      kind: "plugin",
      id: "org-plugin",
      version: "1.0.0",
      name: "Org Plugin",
      description: "Verified org plugin",
      sha256: validPlugin.sha256,
      r2Key: orgCatalogR2Key(orgId, "plugin", "org-plugin", "1.0.0"),
      signingKey: signer.key,
      signerLabel: "Release Key",
      signerRevoked: false,
      orgVerified: true,
      recommended: true,
      autoLoadCloud: false,
      publishedBy: admin
    });

    const validMcp = await makePackageBytes(signer, "mcp", {
      id: "org-mcp",
      name: "Org MCP",
      version: "0.1.0",
      url: "https://mcp.example.com"
    });
    const pubMcp = await jsonOf<{ item: OrgCatalogItem }>(
      await api("POST", `/org/${orgId}/catalog`, adminTok, {
        kind: "mcp",
        id: "org-mcp",
        version: "0.1.0",
        autoLoadCloud: true,
        artifactBase64: validMcp.base64
      })
    );
    expect(pubMcp.status).toBe(201);

    const validTheme = await makePackageBytes(signer, "theme", {
      id: "org-theme",
      name: "Org Theme",
      version: "1.2.0"
    });
    expect(
      (
        await api("POST", `/org/${orgId}/catalog`, adminTok, {
          kind: "theme",
          id: "org-theme",
          version: "1.2.0",
          artifactBase64: validTheme.base64
        })
      ).status
    ).toBe(201);

    const validTemplate = await makePackageBytes(
      signer,
      "template",
      { id: "org-tpl", name: "Org Tpl", version: "1.0.0" },
      { "app.luau": enc.encode("return {}") }
    );
    expect(
      (
        await api("POST", `/org/${orgId}/catalog`, adminTok, {
          kind: "template",
          id: "org-tpl",
          version: "1.0.0",
          artifactBase64: validTemplate.base64
        })
      ).status
    ).toBe(201);

    await expect.poll(() => wsConn.messages.filter((m) => m.type === "org_catalog_updated").length).toBe(4);

    // Reconnect WS -> hello includes additive signingKeys & catalogItems!
    const wsHello = await connectOrgWs(memberTok, orgId);
    expect(wsHello.messages[0]).toMatchObject({
      type: "hello",
      orgId,
      signingKeys: [expect.objectContaining({ key: signer.key })],
      catalogItems: expect.arrayContaining([
        expect.objectContaining({ kind: "plugin", id: "org-plugin", orgVerified: true }),
        expect.objectContaining({ kind: "mcp", id: "org-mcp", autoLoadCloud: true })
      ])
    });

    // 7. Member reads & filters catalog and downloads artifact with integrity headers.
    const autoList = await jsonOf<{ items: OrgCatalogItem[] }>(
      await api("GET", `/org/${orgId}/catalog?autoLoadCloud=1`, memberTok)
    );
    expect(autoList.status).toBe(200);
    expect(autoList.body.items.map((i) => i.id)).toEqual(["org-mcp"]);

    const kindList = await jsonOf<{ items: OrgCatalogItem[] }>(
      await api("GET", `/org/${orgId}/catalog?kind=plugin`, memberTok)
    );
    expect(kindList.status).toBe(200);
    expect(kindList.body.items.map((i) => i.id)).toEqual(["org-plugin"]);

    const dl = await api("GET", `/org/${orgId}/catalog/plugin/org-plugin/1.0.0/artifact`, memberTok);
    expect(dl.status).toBe(200);
    expect(dl.headers.get("x-zeron-sha256")).toBe(validPlugin.sha256);
    expect(dl.headers.get("x-zeron-signing-key")).toBe(signer.key);
    expect(dl.headers.get("x-zeron-signature")).toBe(pubPlugin.body.item.signature);
    expect(dl.headers.get("cache-control")).toBe("no-store");
    expect(new Uint8Array(await dl.arrayBuffer())).toEqual(validPlugin.rawBytes);

    // 8. Admin PATCH updates flags/metadata; member gets 403.
    expect(
      (
        await api("PATCH", `/org/${orgId}/catalog/plugin/org-plugin/1.0.0`, memberTok, {
          autoLoadCloud: true
        })
      ).status
    ).toBe(403);
    const patched = await jsonOf<{ item: OrgCatalogItem }>(
      await api("PATCH", `/org/${orgId}/catalog/plugin/org-plugin/1.0.0`, adminTok, {
        recommended: false,
        autoLoadCloud: true,
        name: "Org Plugin v2"
      })
    );
    expect(patched.status).toBe(200);
    expect(patched.body.item).toMatchObject({
      name: "Org Plugin v2",
      recommended: false,
      autoLoadCloud: true
    });

    // 9. Runner policies: org-cloud-* allowed on GET signing-keys/catalog/artifact, denied on writes & wrong org;
    //    personal cloud-* runner denied everywhere!
    const orgRunnerTok = `runner:${member}@${orgId}:org-cloud-1`;
    const otherOrgRunnerTok = `runner:${member}@other_org:org-cloud-2`;
    const personalRunnerTok = `runner:${member}@${orgId}:cloud-1`;

    expect((await api("GET", `/org/${orgId}/signing-keys`, orgRunnerTok)).status).toBe(200);
    expect((await api("GET", `/org/${orgId}/catalog?autoLoadCloud=1`, orgRunnerTok)).status).toBe(200);
    const runnerArtifact = await api("GET", `/org/${orgId}/catalog/mcp/org-mcp/0.1.0/artifact`, orgRunnerTok);
    expect(runnerArtifact.status).toBe(200);
    await runnerArtifact.body?.cancel();

    expect((await api("POST", `/org/${orgId}/catalog`, orgRunnerTok, { kind: "mcp", id: "x", version: "1", artifactBase64: validMcp.base64 })).status).toBe(403);
    expect((await api("PATCH", `/org/${orgId}/catalog/mcp/org-mcp/0.1.0`, orgRunnerTok, { recommended: true })).status).toBe(403);
    expect((await api("DELETE", `/org/${orgId}/catalog/mcp/org-mcp/0.1.0`, orgRunnerTok)).status).toBe(403);
    expect((await api("POST", `/org/${orgId}/signing-keys`, orgRunnerTok, { key: untrustedSigner.key, proof: "x" })).status).toBe(403);
    expect((await api("DELETE", `/org/${orgId}/signing-keys/${signer.key}`, orgRunnerTok)).status).toBe(403);

    expect((await api("GET", `/org/${orgId}/signing-keys`, otherOrgRunnerTok)).status).toBe(403);
    expect((await api("GET", `/org/${orgId}/catalog`, otherOrgRunnerTok)).status).toBe(403);
    expect((await api("GET", `/org/${orgId}/catalog/mcp/org-mcp/0.1.0/artifact`, otherOrgRunnerTok)).status).toBe(403);

    expect((await api("GET", `/org/${orgId}/signing-keys`, personalRunnerTok)).status).toBe(403);
    expect((await api("GET", `/org/${orgId}/catalog`, personalRunnerTok)).status).toBe(403);
    expect((await api("GET", `/org/${orgId}/catalog/mcp/org-mcp/0.1.0/artifact`, personalRunnerTok)).status).toBe(403);

    // 10. Admin deletes theme -> R2 object removed and GET /artifact returns 404.
    expect((await api("DELETE", `/org/${orgId}/catalog/theme/org-theme/1.2.0`, memberTok)).status).toBe(403);
    const delTheme = await jsonOf<{ deleted: boolean; r2Key: string }>(
      await api("DELETE", `/org/${orgId}/catalog/theme/org-theme/1.2.0`, adminTok)
    );
    expect(delTheme.status).toBe(200);
    expect(delTheme.body.deleted).toBe(true);
    expect(await env.BLOBS.get(delTheme.body.r2Key)).toBeNull();
    expect((await api("GET", `/org/${orgId}/catalog/theme/org-theme/1.2.0/artifact`, memberTok)).status).toBe(404);

    // 11. Admin revokes signing key -> cannot re-add (409 key_revoked), cannot publish (403 revoked_signing_key),
    //     catalog items degrade to orgVerified: false / signerRevoked: true, artifact download returns 403!
    expect((await api("DELETE", `/org/${orgId}/signing-keys/${signer.key}`, memberTok)).status).toBe(403);
    const revoked = await jsonOf<{ revoked: boolean; key: OrgSigningKey }>(
      await api("DELETE", `/org/${orgId}/signing-keys/${signer.key}`, adminTok)
    );
    expect(revoked.status).toBe(200);
    expect(revoked.body.revoked).toBe(true);
    expect(revoked.body.key.revokedBy).toBe(admin);
    expect(revoked.body.key.revokedAt).toEqual(expect.any(Number));

    expect(
      await jsonOf(
        await api("POST", `/org/${orgId}/signing-keys`, adminTok, {
          key: signer.key,
          label: "Re-add",
          proof,
          stepUp: await issueStepUp(admin)
        })
      )
    ).toMatchObject({ status: 409, body: { error: "key_revoked" } });

    const newFromRevoked = await makePackageBytes(
      signer,
      "plugin",
      { id: "after-revoke", name: "After", version: "1.0.0" },
      { "init.luau": enc.encode("return 1") }
    );
    expect(
      await jsonOf(
        await api("POST", `/org/${orgId}/catalog`, adminTok, {
          kind: "plugin",
          id: "after-revoke",
          version: "1.0.0",
          artifactBase64: newFromRevoked.base64
        })
      )
    ).toMatchObject({ status: 403, body: { error: "revoked_signing_key" } });
    expect(await env.BLOBS.get(orgCatalogR2Key(orgId, "plugin", "after-revoke", "1.0.0"))).toBeNull();

    const listAfterRevoke = await jsonOf<{ items: OrgCatalogItem[] }>(
      await api("GET", `/org/${orgId}/catalog`, memberTok)
    );
    expect(listAfterRevoke.status).toBe(200);
    expect(listAfterRevoke.body.items.length).toBeGreaterThan(0);
    for (const item of listAfterRevoke.body.items) {
      expect(item.signerRevoked).toBe(true);
      expect(item.orgVerified).toBe(false);
    }

    expect(
      await jsonOf(await api("GET", `/org/${orgId}/catalog/plugin/org-plugin/1.0.0/artifact`, memberTok))
    ).toMatchObject({ status: 403, body: { error: "revoked_signing_key" } });
    expect(
      await jsonOf(await api("GET", `/org/${orgId}/catalog/mcp/org-mcp/0.1.0/artifact`, orgRunnerTok))
    ).toMatchObject({ status: 403, body: { error: "revoked_signing_key" } });

    wsConn.ws.close();
    wsHello.ws.close();
  });

  it("cleans up org-catalog/{orgId}/ R2 objects during OrgPurgeWorkflow without touching other orgs", async () => {
    const orgA = newId("org_m5a");
    const orgB = newId("org_m5b");
    const admin = newId("user_admin");
    await seedOrg(orgA, "Purge Catalog Corp", [{ userId: admin, role: "admin" }]);
    await seedOrg(orgB, "Keep Catalog Corp", [{ userId: admin, role: "admin" }]);

    const signer = await newSigner();
    for (const orgId of [orgA, orgB]) {
      const proof = await signer.sign(orgKeyProofMessage(orgId, signer.key));
      const regRes = await api("POST", `/org/${orgId}/signing-keys`, `${admin}@${orgId}`, {
        key: signer.key,
        label: "Key",
        proof,
        stepUp: await issueStepUp(admin)
      });
      expect(regRes.status).toBe(201);
      const pkg = await makePackageBytes(signer, "theme", { id: "corp-theme", name: "Corp", version: "1.0.0" });
      const pubRes = await api("POST", `/org/${orgId}/catalog`, `${admin}@${orgId}`, {
        kind: "theme",
        id: "corp-theme",
        version: "1.0.0",
        artifactBase64: pkg.base64
      });
      expect(pubRes.status).toBe(201);
    }

    expect((await env.BLOBS.list({ prefix: `org-catalog/${orgA}/` })).objects).toHaveLength(1);
    expect((await env.BLOBS.list({ prefix: `org-catalog/${orgB}/` })).objects).toHaveLength(1);

    const { handleAuthRoute } = await import("../../src/auth-routes");
    await using orgPurges = await introspectWorkflow(env.ORG_PURGE);
    const delUrl = new URL(`https://edge.test/auth/orgs/${orgA}`);
    const delRes = (await handleAuthRoute(
      new Request(delUrl, {
        method: "DELETE",
        headers: { authorization: `Bearer ${admin}@${orgA}`, "content-type": "application/json" },
        body: JSON.stringify({ confirm: "Purge Catalog Corp", stepUp: await issueStepUp(admin) })
      }),
      edgeEnv,
      delUrl
    ))!;
    expect(delRes.status).toBe(200);

    const [wf] = await orgPurges.get();
    await wf!.waitForStatus("complete");

    expect((await env.BLOBS.list({ prefix: `org-catalog/${orgA}/` })).objects).toHaveLength(0);
    expect((await env.BLOBS.list({ prefix: `org-catalog/${orgB}/` })).objects).toHaveLength(1);
  });
});
