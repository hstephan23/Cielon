import { describe, expect, it } from "vitest";
import { toBase64 } from "../encoding";
import { appJwt, clearGithubAppKeyCache, installUrl, isRepoFullName, pkcs8Der } from "./github-app";

const pem = (label: string, der: Uint8Array) =>
  `-----BEGIN ${label}-----\n${toBase64(der).replace(/.{64}/g, "$&\n")}\n-----END ${label}-----\n`;

const rsaPair = async () =>
  (await crypto.subtle.generateKey(
    { name: "RSASSA-PKCS1-v1_5", modulusLength: 2048, publicExponent: new Uint8Array([1, 0, 1]), hash: "SHA-256" },
    true,
    ["sign", "verify"]
  )) as CryptoKeyPair;

describe("GitHub App keys", () => {
  it("wraps GitHub's PKCS#1 download into the exact PKCS#8 WebCrypto exports, and passes PKCS#8 through", async () => {
    const pair = await rsaPair();
    const pkcs8 = new Uint8Array((await crypto.subtle.exportKey("pkcs8", pair.privateKey)) as ArrayBuffer);
    const pkcs1 = pkcs8.subarray(26);
    expect(pkcs8Der(pem("RSA PRIVATE KEY", pkcs1))).toEqual(pkcs8);
    expect(pkcs8Der(pem("PRIVATE KEY", pkcs8))).toEqual(pkcs8);
    expect(pkcs8Der(pem("RSA PRIVATE KEY", pkcs1).replace(/\n/g, "\\n"))).toEqual(pkcs8);
    expect(() => pkcs8Der(pem("EC PRIVATE KEY", pkcs1))).toThrow();
  });

  it("signs an RS256 App JWT that verifies, issued by the client id, under GitHub's 10-minute cap", async () => {
    const pair = await rsaPair();
    const pkcs8 = new Uint8Array((await crypto.subtle.exportKey("pkcs8", pair.privateKey)) as ArrayBuffer);
    const now = Date.UTC(2026, 9, 1, 12);
    const jwt = await appJwt("Iv23.client", pem("RSA PRIVATE KEY", pkcs8.subarray(26)), now);
    const [header, claims, signature] = jwt.split(".") as [string, string, string];
    const decode = (part: string) =>
      Uint8Array.from(atob(part.replace(/-/g, "+").replace(/_/g, "/")), (c) => c.charCodeAt(0));
    const valid = await crypto.subtle.verify(
      "RSASSA-PKCS1-v1_5",
      pair.publicKey,
      decode(signature),
      new TextEncoder().encode(`${header}.${claims}`)
    );
    expect(valid).toBe(true);
    const payload = JSON.parse(new TextDecoder().decode(decode(claims)));
    expect(payload).toEqual({ iss: "Iv23.client", iat: now / 1000 - 60, exp: now / 1000 + 540 });
  });

  it("handles concurrent cold-cache appJwt() calls cleanly without sharing unresolved importKey promises", async () => {
    clearGithubAppKeyCache();
    const [pairA, pairB] = await Promise.all([rsaPair(), rsaPair()]);
    const pkcs8A = new Uint8Array((await crypto.subtle.exportKey("pkcs8", pairA.privateKey)) as ArrayBuffer);
    const pkcs8B = new Uint8Array((await crypto.subtle.exportKey("pkcs8", pairB.privateKey)) as ArrayBuffer);
    const pemA = pem("PRIVATE KEY", pkcs8A);
    const pemB = pem("RSA PRIVATE KEY", pkcs8B.subarray(26));
    const now = Date.UTC(2026, 9, 1, 12);

    const [jwtA1, jwtA2, jwtB, badResult] = await Promise.all([
      appJwt("Iv23.a", pemA, now),
      appJwt("Iv23.a", pemA, now),
      appJwt("Iv23.b", pemB, now),
      appJwt("Iv23.bad", "-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----", now).catch((e: unknown) => e)
    ]);

    expect(badResult).toBeInstanceOf(Error);
    expect(jwtA1).toBe(jwtA2);

    const verify = async (jwt: string, pub: CryptoKey) => {
      const [h, c, s] = jwt.split(".") as [string, string, string];
      const sig = Uint8Array.from(atob(s.replace(/-/g, "+").replace(/_/g, "/")), (ch) => ch.charCodeAt(0));
      return crypto.subtle.verify("RSASSA-PKCS1-v1_5", pub, sig, new TextEncoder().encode(`${h}.${c}`));
    };
    expect(await verify(jwtA1, pairA.publicKey)).toBe(true);
    expect(await verify(jwtB, pairB.publicKey)).toBe(true);
  });
});

describe("repository names", () => {
  it("accepts owner/name only", () => {
    for (const ok of ["octocat/Hello-World", "acme-inc/app.js", "a/b", "Org1/repo_name"]) {
      expect(isRepoFullName(ok)).toBe(true);
    }
    for (const bad of ["octocat", "/app", "octocat/", "-x/app", "a/b/c", "a b/c", "a/..%2f", "", 42]) {
      expect(isRepoFullName(bad)).toBe(false);
    }
  });

  it("builds the install link from the slug", () => {
    expect(installUrl("zeron")).toBe("https://github.com/apps/zeron/installations/new");
  });
});
