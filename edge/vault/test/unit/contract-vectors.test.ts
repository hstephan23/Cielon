import fs from "node:fs";
import path from "node:path";
import { describe, expect, it, vi } from "vitest";

vi.mock("cloudflare:workers", () => ({
  DurableObject: class {},
  WorkerEntrypoint: class {}
}));

import { VAULT_PROVIDERS, isOrgVaultAllowedProvider, type VaultProviderId } from "../../src/api";
import { GRANT_WINDOW_MS, grantMessage } from "../../src/devices";
import { fromBase64Url, toHex, utf8 } from "../../src/encoding";

const CONTRACTS_DIR = path.resolve(import.meta.dirname, "../../../../contracts/v1");

function loadContract<T>(name: string): T {
  return JSON.parse(fs.readFileSync(path.join(CONTRACTS_DIR, name), "utf8")) as T;
}

describe("vault contracts/v1/crypto-vectors.json", () => {
  interface CryptoFixture {
    vaultGrants: Array<{
      name: string;
      userId: string;
      deviceId: string;
      subject: string;
      ts: number;
      canonicalMessage: string;
      canonicalHex: string;
      publicKey: string;
      signature: string;
    }>;
  }

  const fixture = loadContract<CryptoFixture>("crypto-vectors.json");

  it("canonicalizes every Vault grant message identically to Rust and verifies Ed25519 signatures", async () => {
    expect(GRANT_WINDOW_MS).toBe(120_000);
    expect(fixture.vaultGrants.length).toBeGreaterThanOrEqual(4);

    for (const vec of fixture.vaultGrants) {
      const msg = grantMessage(vec.userId, vec.deviceId, vec.subject, vec.ts);
      expect(msg, vec.name).toBe(vec.canonicalMessage);
      expect(toHex(utf8(msg)), vec.name).toBe(vec.canonicalHex);

      const rawKey = fromBase64Url(vec.publicKey);
      expect(rawKey.length, vec.name).toBe(32);
      const sig = fromBase64Url(vec.signature);
      expect(sig.length, vec.name).toBe(64);

      const key = await crypto.subtle.importKey("raw", rawKey, { name: "Ed25519" }, false, ["verify"]);
      const valid = await crypto.subtle.verify({ name: "Ed25519" }, key, sig, utf8(msg));
      expect(valid, `Ed25519 verify failed for ${vec.name}`).toBe(true);

      const tampered = await crypto.subtle.verify(
        { name: "Ed25519" },
        key,
        sig,
        utf8(grantMessage(vec.userId, vec.deviceId, `${vec.subject}-tampered`, vec.ts))
      );
      expect(tampered, `tampered subject must fail for ${vec.name}`).toBe(false);
    }
  });
});

describe("vault contracts/v1/http-routes.json", () => {
  interface HttpRoutesFixture {
    routes: Array<{ group: string; method: string; path: string; examplePath: string }>;
  }

  const fixture = loadContract<HttpRoutesFixture>("http-routes.json");

  it("uses valid VaultProviderId values in vault route contract fixtures", () => {
    const vaultRoutes = fixture.routes.filter((r) => r.group === "vault");
    expect(vaultRoutes.length).toBeGreaterThan(0);

    for (const r of vaultRoutes) {
      const match = /^\/vault(?:\/org)?\/[^/]+\/credentials\/([^/?]+)/.exec(r.examplePath);
      if (match) {
        const provider = match[1] as VaultProviderId;
        expect(VAULT_PROVIDERS).toContain(provider);
        expect(isOrgVaultAllowedProvider(provider)).toBe(true);
      }
    }
  });
});
