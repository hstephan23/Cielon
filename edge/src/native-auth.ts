import { SignJWT, decodeJwt, importJWK, jwtVerify, type JWK } from "jose";
import { b64urlEncode, parseEd25519PublicKey, sha256B64url, verifyEd25519 } from "./cloud/crypto";
import type { Env } from "./env";

export const NATIVE_USER_ISSUER = "cielon-edge-user";
export const NATIVE_USER_TOKEN_TTL_MS = 15 * 60 * 1000;
export const NATIVE_CHALLENGE_TTL_MS = 60 * 1000;
export const NATIVE_CERT_MAX_FUTURE_SKEW_MS = 5 * 60 * 1000;

export const NATIVE_USER_ID_RE = /^cid_[a-z2-7]{26}$/;
export const NATIVE_DEVICE_ID_RE = /^[A-Za-z0-9_-]{1,128}$/;

export type NativeDeviceTier = "full" | "delegate";
export type NativeChallengePurpose = "token" | "step_up" | "revoke_device";

export interface DeviceDelegationCert {
  readonly v: 1;
  readonly userId: string;
  readonly rootPubKey: string;
  readonly deviceId: string;
  readonly devicePubKey: string;
  readonly issuedAt: number;
  readonly tier: NativeDeviceTier;
  readonly deviceName?: string;
  readonly platform?: string;
}

export interface NativeUserClaims {
  readonly userId: string;
  readonly nativeDeviceId: string;
  readonly orgId?: string;
}

export interface MintedNativeToken {
  readonly accessToken: string;
  readonly expiresAt: number;
}

const BASE32_LOWER = "abcdefghijklmnopqrstuvwxyz234567";
const INVITE_ALPHABET = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ"; // 32 chars (5 bits each, no 0/O/1/I)
const INVITE_CHARS = 24; // 120 bits of entropy
const INVITE_CHAR_RE = /^[23456789ABCDEFGHJKLMNPQRSTUVWXYZ]{24}$/;
const CHALLENGE_PURPOSES = new Set<string>(["token", "step_up", "revoke_device"]);
const DEVICE_TIERS = new Set<string>(["full", "delegate"]);

export const base32LowerEncode = (bytes: Uint8Array): string => {
  let out = "";
  let bits = 0;
  let value = 0;
  for (const byte of bytes) {
    value = (value << 8) | byte;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      out += BASE32_LOWER[(value >>> bits) & 31]!;
    }
  }
  if (bits > 0) {
    out += BASE32_LOWER[(value << (5 - bits)) & 31]!;
  }
  return out;
};

export const canonicalEd25519Key = (key: unknown): string | undefined => {
  if (typeof key !== "string") return undefined;
  const raw = parseEd25519PublicKey(key);
  return raw && b64urlEncode(raw) === key ? key : undefined;
};

export const deriveNativeUserId = async (rootPubKey: string): Promise<string | undefined> => {
  const canonical = canonicalEd25519Key(rootPubKey);
  if (!canonical) return undefined;
  const raw = parseEd25519PublicKey(canonical)!;
  const prefix = new TextEncoder().encode("cielon-id:v1:");
  const input = new Uint8Array(prefix.length + raw.length);
  input.set(prefix, 0);
  input.set(raw, prefix.length);
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", input)).subarray(0, 16);
  return `cid_${base32LowerEncode(digest)}`;
};

export const isNativeChallengePurpose = (value: unknown): value is NativeChallengePurpose =>
  typeof value === "string" && CHALLENGE_PURPOSES.has(value);

export const deviceCertMessage = (cert: DeviceDelegationCert): string =>
  `cielon-device-cert:v1\n${cert.userId}\n${cert.rootPubKey}\n${cert.deviceId}\n${cert.devicePubKey}\n${cert.issuedAt}\n${cert.tier}`;

export const nativeTokenMessage = (
  userId: string,
  deviceId: string,
  orgId: string,
  nonce: string
): string => `cielon-auth-token:v1\n${userId}\n${deviceId}\n${orgId}\n${nonce}`;

export const nativeStepUpMessage = (userId: string, deviceId: string, nonce: string): string =>
  `cielon-step-up:v1\n${userId}\n${deviceId}\n${nonce}`;

export const nativeDeviceRevokeMessage = (
  userId: string,
  targetDeviceId: string,
  nonce: string
): string => `cielon-device-revoke:v1\n${userId}\n${targetDeviceId}\n${nonce}`;

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

export const parseDeviceDelegationCert = (
  raw: unknown,
  nowMs = Date.now()
): DeviceDelegationCert | undefined => {
  if (!isPlainObject(raw)) return undefined;
  if (raw.v !== 1) return undefined;
  const userId = typeof raw.userId === "string" ? raw.userId : undefined;
  const rootPubKey = canonicalEd25519Key(raw.rootPubKey);
  const deviceId = typeof raw.deviceId === "string" ? raw.deviceId : undefined;
  const devicePubKey = canonicalEd25519Key(raw.devicePubKey);
  const issuedAt = typeof raw.issuedAt === "number" ? raw.issuedAt : undefined;
  const tier = typeof raw.tier === "string" && DEVICE_TIERS.has(raw.tier) ? (raw.tier as NativeDeviceTier) : undefined;
  if (!userId || !NATIVE_USER_ID_RE.test(userId) || !rootPubKey || !devicePubKey || !tier) return undefined;
  if (!deviceId || !NATIVE_DEVICE_ID_RE.test(deviceId)) return undefined;
  if (
    issuedAt === undefined ||
    !Number.isSafeInteger(issuedAt) ||
    issuedAt <= 0 ||
    issuedAt > nowMs + NATIVE_CERT_MAX_FUTURE_SKEW_MS
  ) {
    return undefined;
  }
  let deviceName: string | undefined;
  if (raw.deviceName !== undefined && raw.deviceName !== null) {
    if (typeof raw.deviceName !== "string") return undefined;
    const trimmed = raw.deviceName.trim();
    if (trimmed.length > 128) return undefined;
    if (trimmed.length > 0) deviceName = trimmed;
  }
  let platform: string | undefined;
  if (raw.platform !== undefined && raw.platform !== null) {
    if (typeof raw.platform !== "string") return undefined;
    const trimmed = raw.platform.trim();
    if (trimmed.length > 32) return undefined;
    if (trimmed.length > 0) platform = trimmed;
  }
  return {
    v: 1,
    userId,
    rootPubKey,
    deviceId,
    devicePubKey,
    issuedAt,
    tier,
    ...(deviceName !== undefined ? { deviceName } : {}),
    ...(platform !== undefined ? { platform } : {})
  };
};

export const verifyDeviceDelegationCert = async (
  rawCert: unknown,
  certSig: unknown,
  nowMs = Date.now()
): Promise<DeviceDelegationCert | undefined> => {
  if (typeof certSig !== "string" || certSig.length === 0) return undefined;
  const cert = parseDeviceDelegationCert(rawCert, nowMs);
  if (!cert) return undefined;
  const derived = await deriveNativeUserId(cert.rootPubKey);
  if (derived !== cert.userId) return undefined;
  const valid = await verifyEd25519(cert.rootPubKey, deviceCertMessage(cert), certSig);
  return valid ? cert : undefined;
};

// ── ES256 native user JWTs ───────────────────────────────────────────────────

const keyCache = new Map<string, Promise<{ key: CryptoKey | Uint8Array; kid?: string }>>();

const importEs256Key = (jwkJson: string) => {
  let cached = keyCache.get(jwkJson);
  if (!cached) {
    cached = (async () => {
      const jwk = JSON.parse(jwkJson) as JWK;
      return { key: await importJWK(jwk, "ES256"), kid: jwk.kid };
    })();
    cached.catch(() => keyCache.delete(jwkJson));
    keyCache.set(jwkJson, cached);
  }
  return cached;
};

export const mintNativeUserToken = async (
  env: Pick<Env, "USER_JWT_PRIVATE_KEY">,
  claims: NativeUserClaims,
  now = Date.now()
): Promise<MintedNativeToken | undefined> => {
  if (!env.USER_JWT_PRIVATE_KEY) return undefined;
  const expiresAt = now + NATIVE_USER_TOKEN_TTL_MS;
  const { key, kid } = await importEs256Key(env.USER_JWT_PRIVATE_KEY);
  const payload = {
    kind: "user",
    auth: "native",
    dev: claims.nativeDeviceId,
    ...(claims.orgId ? { org_id: claims.orgId } : {})
  };
  const accessToken = await new SignJWT(payload)
    .setProtectedHeader(kid ? { alg: "ES256", kid } : { alg: "ES256" })
    .setIssuer(NATIVE_USER_ISSUER)
    .setSubject(claims.userId)
    .setIssuedAt(Math.floor(now / 1000))
    .setExpirationTime(Math.floor(expiresAt / 1000))
    .sign(key);
  return { accessToken, expiresAt };
};

export const claimsNativeUserIssuer = (token: string): boolean => {
  try {
    return decodeJwt(token).iss === NATIVE_USER_ISSUER;
  } catch {
    return false;
  }
};

export const verifyNativeUserJwt = async (
  publicKeyJwk: string,
  token: string
): Promise<NativeUserClaims | undefined> => {
  try {
    const { key } = await importEs256Key(publicKeyJwk);
    const { payload } = await jwtVerify(token, key, {
      issuer: NATIVE_USER_ISSUER,
      algorithms: ["ES256"]
    });
    const { sub, org_id: orgId, dev, kind, auth } = payload;
    if (kind !== "user" || auth !== "native") return undefined;
    if (typeof sub !== "string" || !NATIVE_USER_ID_RE.test(sub)) return undefined;
    if (typeof dev !== "string" || !NATIVE_DEVICE_ID_RE.test(dev)) return undefined;
    if (orgId !== undefined && (typeof orgId !== "string" || orgId.length === 0)) return undefined;
    return {
      userId: sub,
      nativeDeviceId: dev,
      ...(orgId ? { orgId } : {})
    };
  } catch {
    return undefined;
  }
};

// ── Shareable team invite codes ──────────────────────────────────────────────

export const generateInviteCode = (): string => {
  const bytes = crypto.getRandomValues(new Uint8Array(INVITE_CHARS));
  let chars = "";
  for (let i = 0; i < INVITE_CHARS; i++) {
    chars += INVITE_ALPHABET[bytes[i]! & 31]!;
  }
  return `CLN-${chars.slice(0, 4)}-${chars.slice(4, 8)}-${chars.slice(8, 12)}-${chars.slice(12, 16)}-${chars.slice(16, 20)}-${chars.slice(20, 24)}`;
};

export const normalizeInviteCode = (raw: unknown): string | undefined => {
  if (typeof raw !== "string") return undefined;
  const cleaned = raw.trim().toUpperCase().replace(/[\s-]+/g, "");
  const body = cleaned.startsWith("CLN") ? cleaned.slice(3) : cleaned;
  if (!INVITE_CHAR_RE.test(body)) return undefined;
  return `CLN-${body.slice(0, 4)}-${body.slice(4, 8)}-${body.slice(8, 12)}-${body.slice(12, 16)}-${body.slice(16, 20)}-${body.slice(20, 24)}`;
};

export const hashInviteCode = async (normalizedCode: string): Promise<string> =>
  sha256B64url(`cielon-invite:v1:${normalizedCode}`);

export const inviteCodeHint = (normalizedCode: string): string => `${normalizedCode.slice(0, 8)}…`;

export const isNativeMode = (env: Pick<Env, "AUTH_MODE">): boolean =>
  env.AUTH_MODE === "native" || env.AUTH_MODE === "hybrid";

export const isOpenTeamCreationAllowed = (env: Pick<Env, "ALLOW_OPEN_TEAM_CREATION">): boolean => {
  const raw = env.ALLOW_OPEN_TEAM_CREATION?.trim().toLowerCase();
  if (!raw) return true;
  return raw !== "false" && raw !== "0" && raw !== "off" && raw !== "no";
};
