import { describe, expect, it } from "vitest";
import { b64urlEncode } from "./cloud/crypto";
import {
  CATALOG_FORMATS,
  ORG_SIGNING_KEY_PROOF_PREFIX,
  canonicalJson,
  encodeStandardBase64,
  orgCatalogR2Key,
  orgKeyProofMessage,
  pluginKeyFingerprint,
  sha256Hex,
  verifyCatalogPackage,
  verifyOrgKeyProof,
  type OrgCatalogKind
} from "./org-catalog";

const enc = new TextEncoder();

interface TestSigner {
  readonly key: string;
  sign(message: string): Promise<string>;
}

const newSigner = async (): Promise<TestSigner> => {
  const pair = (await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair;
  const rawPub = new Uint8Array((await crypto.subtle.exportKey("raw", pair.publicKey)) as ArrayBuffer);
  return {
    key: b64urlEncode(rawPub),
    sign: async (message: string) =>
      b64urlEncode(new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, pair.privateKey, enc.encode(message))))
  };
};

const makeSignedPackage = async (
  signer: TestSigner,
  kind: OrgCatalogKind,
  manifestInput: Record<string, unknown>,
  rawFiles: Record<string, Uint8Array>
): Promise<{ rawBytes: Uint8Array; sha256: string }> => {
  const fileHashes: Record<string, string> = {};
  const filesB64: Record<string, string> = {};
  for (const [rel, bytes] of Object.entries(rawFiles)) {
    fileHashes[rel] = await sha256Hex(bytes);
    filesB64[rel] = encodeStandardBase64(bytes);
  }
  const spec = CATALOG_FORMATS[kind];
  const manifestForSig = {
    ...manifestInput,
    signature: {
      key: signer.key,
      files: fileHashes
    }
  };
  const payload = `${spec.prefix}${canonicalJson(manifestForSig)}`;
  const sig = await signer.sign(payload);
  const pkg = {
    format: spec.format,
    manifest: {
      ...manifestInput,
      signature: {
        key: signer.key,
        files: fileHashes,
        sig
      }
    },
    files: filesB64
  };
  const rawBytes = enc.encode(JSON.stringify(pkg));
  return { rawBytes, sha256: await sha256Hex(rawBytes) };
};

describe("org-catalog canonicalJson & keys", () => {
  it("matches Rust signing::canonical_json byte-for-byte", () => {
    const value = { b: [2, { z: 1, a: "x y" }], B: true, a: null };
    expect(canonicalJson(value)).toBe('{"B":true,"a":null,"b":[2,{"a":"x y","z":1}]}');

    const payload = {
      name: "Pin",
      id: "pin",
      signature: {
        key: "KEY",
        files: { "init.luau": "abc123" }
      }
    };
    expect(`zeron-plugin:v1\n${canonicalJson(payload)}`).toBe(
      'zeron-plugin:v1\n{"id":"pin","name":"Pin","signature":{"files":{"init.luau":"abc123"},"key":"KEY"}}'
    );
    expect(canonicalJson({ a: 1, skip: undefined, list: [1, undefined, "x"] })).toBe('{"a":1,"list":[1,null,"x"]}');
  });

  it("verifies org key proofs bound to orgId and key", async () => {
    const signer = await newSigner();
    const other = await newSigner();
    const orgId = "org_test_1";
    const msg = orgKeyProofMessage(orgId, signer.key);
    expect(msg).toBe(`${ORG_SIGNING_KEY_PROOF_PREFIX}${orgId}:${signer.key}`);

    const proof = await signer.sign(msg);
    expect(await verifyOrgKeyProof(orgId, signer.key, proof)).toBe(true);
    expect(await verifyOrgKeyProof("org_other", signer.key, proof)).toBe(false);
    expect(await verifyOrgKeyProof(orgId, other.key, proof)).toBe(false);
    expect(await verifyOrgKeyProof(orgId, signer.key, await signer.sign(`zeron-plugin-key:v1:${signer.key}`))).toBe(
      false
    );
    expect(await verifyOrgKeyProof(orgId, "bad", proof)).toBe(false);

    const fp = await pluginKeyFingerprint(signer.key);
    expect(fp).toMatch(/^[0-9a-f]{4}(?: [0-9a-f]{4}){7}$/);
  });

  it("formats R2 catalog keys cleanly", () => {
    expect(orgCatalogR2Key("org_1", "plugin", "my-plugin", "1.2.3")).toBe("org-catalog/org_1/plugin/my-plugin/1.2.3");
  });
});

describe("verifyCatalogPackage", () => {
  it("verifies signed packages across all 4 kinds", async () => {
    const signer = await newSigner();

    const plugin = await makeSignedPackage(
      signer,
      "plugin",
      { id: "org-lint", name: "Org Lint", version: "1.0.0", entry: "init.luau", permissions: ["ui.add"] },
      { "init.luau": enc.encode("return 1"), "lib/helper.luau": enc.encode("return 2") }
    );
    const pluginRes = await verifyCatalogPackage({
      kind: "plugin",
      id: "org-lint",
      version: "1.0.0",
      rawBytes: plugin.rawBytes,
      expectedSha256: plugin.sha256
    });
    expect(pluginRes).toMatchObject({
      ok: true,
      kind: "plugin",
      id: "org-lint",
      version: "1.0.0",
      name: "Org Lint",
      sha256: plugin.sha256,
      signingKey: signer.key,
      payloadPrefix: "zeron-plugin:v1\n"
    });

    const template = await makeSignedPackage(
      signer,
      "template",
      { id: "org-tpl", name: "Org Template", version: "", zeron_version: "0.2.0" },
      { "app.luau": enc.encode("return {}"), "preview.png": new Uint8Array([1, 2, 3, 4]) }
    );
    const tplRes = await verifyCatalogPackage({
      kind: "template",
      id: "org-tpl",
      version: "1.0.0",
      rawBytes: template.rawBytes
    });
    expect(tplRes).toMatchObject({
      ok: true,
      kind: "template",
      id: "org-tpl",
      version: "1.0.0",
      payloadPrefix: "zeron-template:v1\n"
    });

    const theme = await makeSignedPackage(
      signer,
      "theme",
      { id: "org-dark", name: "Org Dark", version: "2.1.0+r1", dark: { bg: "#111111" } },
      {}
    );
    const themeRes = await verifyCatalogPackage({
      kind: "theme",
      id: "org-dark",
      version: "2.1.0+r1",
      rawBytes: theme.rawBytes
    });
    expect(themeRes).toMatchObject({
      ok: true,
      kind: "theme",
      id: "org-dark",
      version: "2.1.0+r1",
      payloadPrefix: "zeron-theme:v1\n"
    });

    const mcp = await makeSignedPackage(
      signer,
      "mcp",
      { id: "linear-mcp", name: "Linear MCP", version: "0.5.0", url: "https://mcp.linear.app/sse" },
      {}
    );
    const mcpRes = await verifyCatalogPackage({
      kind: "mcp",
      id: "linear-mcp",
      version: "0.5.0",
      rawBytes: mcp.rawBytes
    });
    expect(mcpRes).toMatchObject({
      ok: true,
      kind: "mcp",
      id: "linear-mcp",
      version: "0.5.0",
      payloadPrefix: "zeron-mcp:v1\n"
    });
  });

  it("rejects sha256 mismatch, tampered files, tampered manifest, and cross-kind payloads", async () => {
    const signer = await newSigner();
    const other = await newSigner();
    const { rawBytes, sha256 } = await makeSignedPackage(
      signer,
      "plugin",
      { id: "sec-plug", name: "Sec", version: "1.0.0" },
      { "init.luau": enc.encode("print(1)") }
    );

    expect(
      await verifyCatalogPackage({
        kind: "plugin",
        id: "sec-plug",
        version: "1.0.0",
        rawBytes,
        expectedSha256: "0".repeat(64)
      })
    ).toMatchObject({ ok: false, error: "sha256_mismatch" });

    // Cross-kind confusion fails format check.
    expect(
      await verifyCatalogPackage({ kind: "template", id: "sec-plug", version: "1.0.0", rawBytes })
    ).toMatchObject({ ok: false, error: "invalid_package" });

    // Tampered file bytes fail signature file hash check.
    const pkgTamperedFile = JSON.parse(new TextDecoder().decode(rawBytes)) as {
      format: string;
      manifest: Record<string, unknown> & { signature: { key: string; files: Record<string, string>; sig: string } };
      files: Record<string, string>;
    };
    pkgTamperedFile.files["init.luau"] = encodeStandardBase64(enc.encode("print(2)"));
    expect(
      await verifyCatalogPackage({
        kind: "plugin",
        id: "sec-plug",
        version: "1.0.0",
        rawBytes: enc.encode(JSON.stringify(pkgTamperedFile))
      })
    ).toMatchObject({ ok: false, error: "tampered_signature" });

    // Tampered manifest field fails Ed25519 verification.
    const pkgTamperedManifest = JSON.parse(new TextDecoder().decode(rawBytes)) as typeof pkgTamperedFile;
    pkgTamperedManifest.manifest.name = "Evil";
    expect(
      await verifyCatalogPackage({
        kind: "plugin",
        id: "sec-plug",
        version: "1.0.0",
        rawBytes: enc.encode(JSON.stringify(pkgTamperedManifest))
      })
    ).toMatchObject({ ok: false, error: "tampered_signature" });

    // Swapped signing key fails Ed25519 verification.
    const pkgSwappedKey = JSON.parse(new TextDecoder().decode(rawBytes)) as typeof pkgTamperedFile;
    pkgSwappedKey.manifest.signature.key = other.key;
    expect(
      await verifyCatalogPackage({
        kind: "plugin",
        id: "sec-plug",
        version: "1.0.0",
        rawBytes: enc.encode(JSON.stringify(pkgSwappedKey))
      })
    ).toMatchObject({ ok: false, error: "tampered_signature" });

    // Missing signature fails.
    const pkgUnsigned = JSON.parse(new TextDecoder().decode(rawBytes)) as {
      format: string;
      manifest: Record<string, unknown>;
      files: Record<string, string>;
    };
    delete pkgUnsigned.manifest.signature;
    expect(
      await verifyCatalogPackage({
        kind: "plugin",
        id: "sec-plug",
        version: "1.0.0",
        rawBytes: enc.encode(JSON.stringify(pkgUnsigned))
      })
    ).toMatchObject({ ok: false, error: "tampered_signature" });

    expect(sha256).toHaveLength(64);
  });

  it("rejects unsafe paths, non-empty theme/mcp files, and id/version mismatches", async () => {
    const signer = await newSigner();

    for (const badPath of [
      "/etc/passwd",
      "../evil.luau",
      "a/../b.luau",
      ".git/config",
      "ui/.hidden.luau",
      "a\\b.luau",
      "C:cmd",
      "a\0b",
      "a//b.luau",
      "./init.luau"
    ]) {
      const { rawBytes } = await makeSignedPackage(
        signer,
        "plugin",
        { id: "bad-path", version: "1.0.0" },
        { [badPath]: enc.encode("x") }
      );
      expect(
        await verifyCatalogPackage({ kind: "plugin", id: "bad-path", version: "1.0.0", rawBytes }),
        badPath
      ).toMatchObject({ ok: false, error: "invalid_package" });
    }

    for (const kind of ["theme", "mcp"] as const) {
      const { rawBytes } = await makeSignedPackage(
        signer,
        kind,
        { id: "has-files", version: "1.0.0" },
        { "extra.json": enc.encode("{}") }
      );
      expect(
        await verifyCatalogPackage({ kind, id: "has-files", version: "1.0.0", rawBytes }),
        kind
      ).toMatchObject({ ok: false, error: "invalid_package" });
    }

    const valid = await makeSignedPackage(
      signer,
      "plugin",
      { id: "good-id", version: "1.0.0" },
      { "init.luau": enc.encode("return 1") }
    );
    expect(
      await verifyCatalogPackage({ kind: "plugin", id: "other-id", version: "1.0.0", rawBytes: valid.rawBytes })
    ).toMatchObject({ ok: false, error: "invalid_package" });
    expect(
      await verifyCatalogPackage({ kind: "plugin", id: "good-id", version: "2.0.0", rawBytes: valid.rawBytes })
    ).toMatchObject({ ok: false, error: "invalid_package" });

    const badVer = await makeSignedPackage(
      signer,
      "plugin",
      { id: "good-id", version: "1.0.0/bad" },
      { "init.luau": enc.encode("return 1") }
    );
    expect(
      await verifyCatalogPackage({ kind: "plugin", id: "good-id", version: "", rawBytes: badVer.rawBytes })
    ).toMatchObject({ ok: false, error: "invalid_package" });
  });
});
