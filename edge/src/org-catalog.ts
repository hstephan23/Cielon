import { b64urlEncode, parseEd25519PublicKey, pluginKeyFingerprint, verifyEd25519 } from "./cloud/crypto";

export { pluginKeyFingerprint };

export type OrgCatalogKind = "plugin" | "template" | "theme" | "mcp";

export const ORG_CATALOG_KINDS = new Set<OrgCatalogKind>(["plugin", "template", "theme", "mcp"]);

export const ORG_SIGNING_KEY_PROOF_PREFIX = "zeron-org-key:v1:";

export const CATALOG_FORMATS: Readonly<Record<OrgCatalogKind, { readonly format: string; readonly prefix: string }>> = {
  plugin: { format: "zeron-plugin:v1", prefix: "zeron-plugin:v1\n" },
  template: { format: "zeron-template:v1", prefix: "zeron-template:v1\n" },
  theme: { format: "zeron-theme:v1", prefix: "zeron-theme:v1\n" },
  mcp: { format: "zeron-mcp:v1", prefix: "zeron-mcp:v1\n" }
};

export const ID_RE = /^[a-z0-9][a-z0-9_-]{0,63}$/;
export const VERSION_RE = /^[A-Za-z0-9][A-Za-z0-9._+-]{0,31}$/;

const MAX_PACKAGE_FILES = 2_000;
const MAX_DECODED_PACKAGE_BYTES = 10 * 1024 * 1024;
const MAX_REL_PATH_BYTES = 1024;
const STD_B64_RE = /^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/;
const SHA256_HEX_RE = /^[0-9a-f]{64}$/;
const CONTROL_CHAR_RE = /[\u0000-\u001f\u007f]/;

export interface OrgSigningKey {
  readonly key: string;
  readonly fingerprint: string;
  readonly label: string;
  readonly addedBy: string;
  readonly createdAt: number;
  readonly revokedAt: number | null;
  readonly revokedBy: string | null;
}

export interface OrgCatalogItem {
  readonly kind: OrgCatalogKind;
  readonly id: string;
  readonly version: string;
  readonly name: string;
  readonly description: string;
  readonly sha256: string;
  readonly r2Key: string;
  readonly signingKey: string;
  readonly signerFingerprint: string;
  readonly signerLabel: string;
  readonly signerRevoked: boolean;
  readonly orgVerified: boolean;
  readonly signature: string;
  readonly recommended: boolean;
  readonly autoLoadCloud: boolean;
  readonly publishedBy: string;
  readonly publishedAt: number;
}

export interface VerifyCatalogPackageInput {
  readonly kind: OrgCatalogKind;
  readonly id: string;
  readonly version: string;
  readonly rawBytes: Uint8Array;
  readonly expectedSha256?: string;
}

export type VerifyCatalogPackageResult =
  | {
      readonly ok: true;
      readonly kind: OrgCatalogKind;
      readonly id: string;
      readonly version: string;
      readonly name: string;
      readonly description: string;
      readonly sha256: string;
      readonly signingKey: string;
      readonly signature: string;
      readonly payloadPrefix: string;
      readonly manifest: Record<string, unknown>;
      readonly fileHashes: Record<string, string>;
    }
  | {
      readonly ok: false;
      readonly error: string;
      readonly message: string;
    };

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

export const decodeUtf8Json = (bytes: Uint8Array): unknown =>
  JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes)) as unknown;

const fail = (error: string, message: string): VerifyCatalogPackageResult => ({ ok: false, error, message });

export const isOrgCatalogKind = (value: unknown): value is OrgCatalogKind =>
  typeof value === "string" && ORG_CATALOG_KINDS.has(value as OrgCatalogKind);

export const catalogKindFromFormat = (format: unknown): OrgCatalogKind | undefined => {
  if (typeof format !== "string") return undefined;
  for (const kind of ORG_CATALOG_KINDS) {
    if (CATALOG_FORMATS[kind].format === format) return kind;
  }
  return undefined;
};

export const orgCatalogR2Key = (orgId: string, kind: OrgCatalogKind, id: string, version: string): string =>
  `org-catalog/${orgId}/${kind}/${id}/${version}`;

export const parseOrgSigningKey = (key: unknown): string | undefined => {
  if (typeof key !== "string") return undefined;
  const raw = parseEd25519PublicKey(key);
  return raw && b64urlEncode(raw) === key ? key : undefined;
};

export const orgKeyProofMessage = (orgId: string, key: string): string =>
  `${ORG_SIGNING_KEY_PROOF_PREFIX}${orgId}:${key}`;

/** Verify Ed25519 signature over `zeron-org-key:v1:${orgId}:${key}`. */
export const verifyOrgKeyProof = async (orgId: string, key: string, proof: string): Promise<boolean> => {
  const canonical = parseOrgSigningKey(key);
  if (!canonical || !orgId || typeof proof !== "string") return false;
  return verifyEd25519(canonical, orgKeyProofMessage(orgId, canonical), proof);
};

/** Serialize JSON canonically matching Rust `signing::canonical_json`. */
export const canonicalJson = (value: unknown): string => {
  if (Array.isArray(value)) {
    return `[${value.map((item) => (item === undefined ? "null" : canonicalJson(item))).join(",")}]`;
  }
  if (typeof value === "object" && value !== null) {
    const obj = value as Record<string, unknown>;
    const keys = Object.keys(obj)
      .filter((k) => obj[k] !== undefined)
      .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    return `{${keys.map((k) => `${JSON.stringify(k)}:${canonicalJson(obj[k])}`).join(",")}}`;
  }
  return JSON.stringify(value) ?? "null";
};

export const sha256Hex = async (bytes: Uint8Array): Promise<string> => {
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return [...new Uint8Array(digest)].map((b) => b.toString(16).padStart(2, "0")).join("");
};

export const decodeStandardBase64 = (text: unknown): Uint8Array | undefined => {
  if (typeof text !== "string" || text.length % 4 !== 0 || !STD_B64_RE.test(text)) {
    return undefined;
  }
  try {
    const binary = atob(text);
    return Uint8Array.from(binary, (c) => c.charCodeAt(0));
  } catch {
    return undefined;
  }
};

export const encodeStandardBase64 = (bytes: Uint8Array): string => {
  let binary = "";
  const chunkSize = 0x8000;
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
};

export const isSafeCatalogRelPath = (relPath: string): boolean => {
  if (typeof relPath !== "string" || relPath.length === 0 || relPath.length > MAX_REL_PATH_BYTES) {
    return false;
  }
  if (relPath.startsWith("/") || relPath.endsWith("/")) return false;
  if (relPath.includes("\\") || relPath.includes(":") || relPath.includes("\0") || CONTROL_CHAR_RE.test(relPath)) {
    return false;
  }
  const parts = relPath.split("/");
  for (const part of parts) {
    if (part.length === 0 || part === "." || part === ".." || part.startsWith(".")) {
      return false;
    }
  }
  return true;
};

/** Verify package integrity, file paths, file SHA-256 hashes, and Ed25519 manifest signature. */
export const verifyCatalogPackage = async (
  input: VerifyCatalogPackageInput
): Promise<VerifyCatalogPackageResult> => {
  const { kind, id, version, rawBytes, expectedSha256 } = input;
  const actualSha256 = await sha256Hex(rawBytes);
  if (expectedSha256 !== undefined && expectedSha256.length > 0 && actualSha256 !== expectedSha256.toLowerCase()) {
    return fail("sha256_mismatch", "Package SHA-256 does not match expected checksum.");
  }

  if (!isOrgCatalogKind(kind)) {
    return fail("invalid_package", "Unknown catalog package kind.");
  }
  if (!ID_RE.test(id)) {
    return fail("invalid_package", "Invalid catalog item id.");
  }
  if (version.length > 0 && !VERSION_RE.test(version)) {
    return fail("invalid_package", "Invalid catalog item version.");
  }

  let parsed: unknown;
  try {
    parsed = decodeUtf8Json(rawBytes);
  } catch {
    return fail("invalid_package", "Catalog package must be valid UTF-8 JSON.");
  }
  if (!isPlainObject(parsed)) {
    return fail("invalid_package", "Catalog package must be a JSON object.");
  }

  const spec = CATALOG_FORMATS[kind];
  if (parsed.format !== spec.format) {
    return fail("invalid_package", `Package format must be ${spec.format}.`);
  }
  if (!isPlainObject(parsed.manifest) || !isPlainObject(parsed.files)) {
    return fail("invalid_package", "Catalog package must contain manifest and files objects.");
  }

  const manifest = parsed.manifest;
  const manifestId = manifest.id;
  if (typeof manifestId !== "string" || !ID_RE.test(manifestId) || manifestId !== id) {
    return fail("invalid_package", "Manifest id is missing, invalid, or does not match.");
  }

  const rawManifestVersion = manifest.version;
  if (rawManifestVersion !== undefined && rawManifestVersion !== null && typeof rawManifestVersion !== "string") {
    return fail("invalid_package", "Manifest version must be a string.");
  }
  const manifestVersion = typeof rawManifestVersion === "string" ? rawManifestVersion : "";
  if (manifestVersion.length > 0) {
    if (!VERSION_RE.test(manifestVersion)) {
      return fail("invalid_package", "Manifest version format is invalid.");
    }
    if (version.length > 0 && manifestVersion !== version) {
      return fail("invalid_package", "Manifest version does not match package version.");
    }
  }

  const fileEntries = Object.entries(parsed.files);
  if ((kind === "theme" || kind === "mcp") && fileEntries.length > 0) {
    return fail("invalid_package", `${kind} packages must have an empty files object.`);
  }
  if (fileEntries.length > MAX_PACKAGE_FILES) {
    return fail("invalid_package", "Catalog package contains too many files.");
  }

  const fileHashes: Record<string, string> = {};
  let totalDecodedBytes = 0;
  for (const [relPath, encoded] of fileEntries) {
    if (!isSafeCatalogRelPath(relPath)) {
      return fail("invalid_package", `Unsafe file path in package: ${relPath}`);
    }
    const bytes = decodeStandardBase64(encoded);
    if (!bytes) {
      return fail("invalid_package", `Invalid base64 payload for file ${relPath}.`);
    }
    totalDecodedBytes += bytes.byteLength;
    if (totalDecodedBytes > MAX_DECODED_PACKAGE_BYTES) {
      return fail("too_large", "Decoded package files exceed 10 MB limit.");
    }
    fileHashes[relPath] = await sha256Hex(bytes);
  }

  const sigRaw = manifest.signature;
  if (!isPlainObject(sigRaw)) {
    return fail("tampered_signature", "Package manifest is unsigned.");
  }
  const sigKey = parseOrgSigningKey(sigRaw.key);
  const sigValue = typeof sigRaw.sig === "string" ? sigRaw.sig : undefined;
  const sigFiles = sigRaw.files;
  if (!sigKey || !sigValue || !isPlainObject(sigFiles)) {
    return fail("tampered_signature", "Package signature block is malformed.");
  }

  const signedFileKeys = Object.keys(sigFiles);
  const actualFileKeys = Object.keys(fileHashes);
  if ((kind === "theme" || kind === "mcp") && signedFileKeys.length > 0) {
    return fail("tampered_signature", `${kind} package signature files must be empty.`);
  }
  if (signedFileKeys.length !== actualFileKeys.length) {
    return fail("tampered_signature", "Signed file manifest does not match package files.");
  }
  for (const relPath of actualFileKeys) {
    if (!Object.hasOwn(sigFiles, relPath)) {
      return fail("tampered_signature", "Signed file manifest does not match package files.");
    }
    const signedHash = sigFiles[relPath];
    if (typeof signedHash !== "string" || !SHA256_HEX_RE.test(signedHash) || signedHash !== fileHashes[relPath]) {
      return fail("tampered_signature", "Package file contents do not match signed hashes.");
    }
  }

  const manifestWithoutSig: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(manifest)) {
    if (k !== "signature" && v !== undefined) {
      Object.defineProperty(manifestWithoutSig, k, {
        value: v,
        enumerable: true,
        writable: true,
        configurable: true
      });
    }
  }
  const manifestWithSig: Record<string, unknown> = {
    ...manifestWithoutSig,
    signature: {
      key: sigKey,
      files: fileHashes
    }
  };
  const payload = `${spec.prefix}${canonicalJson(manifestWithSig)}`;
  if (!(await verifyEd25519(sigKey, payload, sigValue))) {
    return fail("tampered_signature", "Package Ed25519 signature verification failed.");
  }

  const name =
    typeof manifest.name === "string" && manifest.name.trim().length > 0 ? manifest.name.trim() : manifestId;
  const description = typeof manifest.description === "string" ? manifest.description.trim() : "";
  const resolvedVersion = version.length > 0 ? version : manifestVersion;

  return {
    ok: true,
    kind,
    id: manifestId,
    version: resolvedVersion,
    name,
    description,
    sha256: actualSha256,
    signingKey: sigKey,
    signature: sigValue,
    payloadPrefix: spec.prefix,
    manifest,
    fileHashes
  };
};
