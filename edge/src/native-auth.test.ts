import { exportJWK, generateKeyPair } from "jose";
import { describe, expect, it } from "vitest";
import { verifyToken } from "./auth";
import { b64urlEncode } from "./cloud/crypto";
import type { Env } from "./env";
import {
  NATIVE_USER_ID_RE,
  NATIVE_USER_TOKEN_TTL_MS,
  base32LowerEncode,
  deriveNativeUserId,
  deviceCertMessage,
  generateInviteCode,
  hashInviteCode,
  inviteCodeHint,
  mintNativeUserToken,
  normalizeInviteCode,
  verifyDeviceDelegationCert,
  type DeviceDelegationCert
} from "./native-auth";

const genEd25519 = async () => {
  const pair = (await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair;
  const pub = b64urlEncode(new Uint8Array((await crypto.subtle.exportKey("raw", pair.publicKey)) as ArrayBuffer));
  const sign = async (msg: string) =>
    b64urlEncode(
      new Uint8Array(await crypto.subtle.sign({ name: "Ed25519" }, pair.privateKey, new TextEncoder().encode(msg)))
    );
  return { pub, sign };
};

const es256Keys = async () => {
  const { privateKey, publicKey } = await generateKeyPair("ES256", { extractable: true });
  return {
    USER_JWT_PRIVATE_KEY: JSON.stringify(await exportJWK(privateKey)),
    USER_JWT_PUBLIC_KEY: JSON.stringify(await exportJWK(publicKey))
  };
};

describe("native auth crypto & tokens", () => {
  it("encodes RFC 4648 base32 lower without padding", () => {
    const enc = (s: string) => base32LowerEncode(new TextEncoder().encode(s));
    expect(enc("")).toBe("");
    expect(enc("f")).toBe("my");
    expect(enc("fo")).toBe("mzxq");
    expect(enc("foo")).toBe("mzxw6");
    expect(enc("foobar")).toBe("mzxw6ytboi");
  });

  it("derives deterministic cid_ user IDs from Ed25519 root public keys", async () => {
    const root = await genEd25519();
    const id1 = await deriveNativeUserId(root.pub);
    const id2 = await deriveNativeUserId(root.pub);
    expect(id1).toBe(id2);
    expect(id1).toMatch(NATIVE_USER_ID_RE);
    expect(await deriveNativeUserId("not-a-key")).toBeUndefined();
  });

  it("verifies signed device delegation certificates and rejects tampering", async () => {
    const root = await genEd25519();
    const dev = await genEd25519();
    const userId = (await deriveNativeUserId(root.pub))!;
    const now = 1_800_000_000_000;
    const cert: DeviceDelegationCert = {
      v: 1,
      userId,
      rootPubKey: root.pub,
      deviceId: "dev_macbook_1",
      devicePubKey: dev.pub,
      issuedAt: now,
      tier: "full",
      deviceName: "Alice's Mac",
      platform: "macos"
    };
    const sig = await root.sign(deviceCertMessage(cert));
    expect(await verifyDeviceDelegationCert(cert, sig, now)).toEqual(cert);

    // Tampered device key fails
    const other = await genEd25519();
    expect(await verifyDeviceDelegationCert({ ...cert, devicePubKey: other.pub }, sig, now)).toBeUndefined();
    // Wrong signer fails
    const badSig = await dev.sign(deviceCertMessage(cert));
    expect(await verifyDeviceDelegationCert(cert, badSig, now)).toBeUndefined();
    // Future issuedAt beyond skew fails
    const futureCert = { ...cert, issuedAt: now + 10 * 60_000 };
    expect(await verifyDeviceDelegationCert(futureCert, await root.sign(deviceCertMessage(futureCert)), now)).toBeUndefined();
  });

  it("mints and verifies native ES256 JWTs without setting runner deviceId", async () => {
    const keys = await es256Keys();
    const env = { AUTH_MODE: "native", ...keys } as Env;
    const root = await genEd25519();
    const userId = (await deriveNativeUserId(root.pub))!;
    const now = Date.now();
    const minted = await mintNativeUserToken(env, { userId, nativeDeviceId: "dev_1", orgId: "org_abc" }, now);
    expect(minted?.expiresAt).toBe(now + NATIVE_USER_TOKEN_TTL_MS);

    const verified = await verifyToken(env, minted!.accessToken);
    expect(verified).toEqual({
      userId,
      nativeDeviceId: "dev_1",
      orgId: "org_abc",
      kind: "user",
      authMethod: "native"
    });
    expect(verified?.deviceId).toBeUndefined();

    // Native mode rejects plain dev bearers and tokens signed by other keys
    expect(await verifyToken(env, "alice@org_abc")).toBeUndefined();
    const otherKeys = await es256Keys();
    const forged = await mintNativeUserToken({ USER_JWT_PRIVATE_KEY: otherKeys.USER_JWT_PRIVATE_KEY }, { userId, nativeDeviceId: "dev_1" });
    expect(await verifyToken(env, forged!.accessToken)).toBeUndefined();
  });

  it("generates, normalizes, hints, and hashes shareable invite codes", async () => {
    const code = generateInviteCode();
    expect(code).toMatch(/^CLN(-[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{4}){6}$/);
    expect(normalizeInviteCode(`  ${code.toLowerCase().replaceAll("-", " ")}  `)).toBe(code);
    expect(normalizeInviteCode(code.slice(4))).toBe(code);
    expect(normalizeInviteCode("CLN-INVALID")).toBeUndefined();
    expect(inviteCodeHint(code)).toBe(`${code.slice(0, 8)}…`);
    const h1 = await hashInviteCode(code);
    const h2 = await hashInviteCode(code);
    expect(h1).toBe(h2);
    expect(h1).not.toContain(code.slice(4, 10));
  });
});
