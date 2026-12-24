import { b64urlEncode } from "../crypto";
import { SandboxError } from "../sandbox-provider";

export type GcpAuthFetch = (input: string, init?: RequestInit) => Promise<Response>;

export interface GcpServiceAccountKey {
  readonly clientEmail: string;
  readonly privateKey: string;
  readonly privateKeyId?: string;
  readonly tokenUri: string;
}

const DEFAULT_TOKEN_URI = "https://oauth2.googleapis.com/token";
const COMPUTE_SCOPE = "https://www.googleapis.com/auth/compute";
const TOKEN_TTL_SECONDS = 3600;
const REFRESH_SKEW_MS = 5 * 60_000;
const OAUTH_TIMEOUT_MS = 15_000;
const MAX_CACHE_ENTRIES = 8;

const derCache = new Map<string, Uint8Array<ArrayBuffer>>();
const keyCache = new Map<string, CryptoKey>();
const sharedTokenCache = new Map<string, { readonly accessToken: string; readonly expiresAt: number }>();

export const clearGcpAuthCaches = (): void => {
  derCache.clear();
  keyCache.clear();
  sharedTokenCache.clear();
};

const cachedDer = (pem: string): Uint8Array<ArrayBuffer> => {
  let bytes = derCache.get(pem);
  if (!bytes) {
    bytes = pemToPkcs8Der(pem);
    if (derCache.size >= MAX_CACHE_ENTRIES) derCache.clear();
    derCache.set(pem, bytes);
  }
  return bytes;
};

const RSA_ALGORITHM_IDENTIFIER = [
  0x30, 0x0d, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00
];

const derLength = (length: number): number[] => {
  if (length < 0x80) return [length];
  const bytes: number[] = [];
  for (let rest = length; rest > 0; rest >>>= 8) bytes.unshift(rest & 0xff);
  return [0x80 | bytes.length, ...bytes];
};

const der = (tag: number, body: ArrayLike<number>): number[] => [tag, ...derLength(body.length), ...Array.from(body)];

const fromBase64 = (text: string): Uint8Array<ArrayBuffer> => {
  const binary = atob(text);
  const bytes = new Uint8Array(new ArrayBuffer(binary.length));
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
};

export const pemToPkcs8Der = (pem: string): Uint8Array<ArrayBuffer> => {
  const normalized = pem.replace(/\\n/g, "\n");
  const body = fromBase64(
    normalized.replace(/-----(BEGIN|END) [A-Z ]+-----/g, "").replace(/\s+/g, "")
  );
  if (normalized.includes("BEGIN PRIVATE KEY")) return body;
  if (!normalized.includes("BEGIN RSA PRIVATE KEY")) {
    throw new SandboxError("config", "GCP service account private_key must be a PEM RSA private key", "bad_service_account_key", "gcp");
  }
  const wrapped = der(0x30, [0x02, 0x01, 0x00, ...RSA_ALGORITHM_IDENTIFIER, ...der(0x04, body)]);
  return Uint8Array.from(wrapped);
};

export const parseGcpServiceAccountKey = (raw: string): GcpServiceAccountKey => {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    throw new SandboxError("config", "GCP_SERVICE_ACCOUNT_KEY must be valid JSON", "bad_service_account_key", "gcp");
  }
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new SandboxError("config", "GCP_SERVICE_ACCOUNT_KEY must be a JSON object", "bad_service_account_key", "gcp");
  }
  const rec = parsed as Record<string, unknown>;
  const clientEmail = typeof rec.client_email === "string" ? rec.client_email.trim() : "";
  const privateKey = typeof rec.private_key === "string" ? rec.private_key.trim() : "";
  const privateKeyId = typeof rec.private_key_id === "string" && rec.private_key_id.trim() ? rec.private_key_id.trim() : undefined;
  const tokenUri = typeof rec.token_uri === "string" && rec.token_uri.trim() ? rec.token_uri.trim() : DEFAULT_TOKEN_URI;
  if (!clientEmail || !privateKey) {
    throw new SandboxError(
      "config",
      "GCP_SERVICE_ACCOUNT_KEY is missing client_email or private_key",
      "bad_service_account_key",
      "gcp"
    );
  }
  let parsedUri: URL;
  try {
    parsedUri = new URL(tokenUri);
  } catch {
    throw new SandboxError("config", "GCP_SERVICE_ACCOUNT_KEY has an invalid token_uri", "bad_service_account_key", "gcp");
  }
  if (parsedUri.protocol !== "https:") {
    throw new SandboxError("config", "GCP token_uri must use https", "bad_service_account_key", "gcp");
  }
  return {
    clientEmail,
    privateKey,
    ...(privateKeyId ? { privateKeyId } : {}),
    tokenUri
  };
};

const encodeJson = (value: unknown): string => b64urlEncode(new TextEncoder().encode(JSON.stringify(value)));

export class GcpTokenProvider {
  private readonly account: GcpServiceAccountKey;
  private readonly doFetch: GcpAuthFetch;
  private readonly now: () => number;
  private readonly tokenUri: string;
  private readonly sharedCacheKey?: string;
  private cached?: { readonly accessToken: string; readonly expiresAt: number };

  constructor(options: {
    readonly serviceAccountKey: string;
    readonly tokenUri?: string;
    readonly fetch?: GcpAuthFetch;
    readonly now?: () => number;
  }) {
    this.account = parseGcpServiceAccountKey(options.serviceAccountKey);
    this.tokenUri = options.tokenUri ?? this.account.tokenUri;
    this.doFetch = options.fetch ?? ((input, init) => fetch(input, init));
    this.now = options.now ?? Date.now;
    // Share plain resolved token strings across requests only when using the
    // default runtime fetch/clock (never share in-flight Promises across requests).
    if (!options.fetch && !options.now) {
      this.sharedCacheKey = `${this.account.clientEmail}\0${this.tokenUri}\0${this.account.privateKeyId ?? ""}\0${this.account.privateKey.length}`;
    }
  }

  private async getSigningKey(): Promise<CryptoKey> {
    const cached = keyCache.get(this.account.privateKey);
    if (cached) return cached;
    try {
      const derBytes = cachedDer(this.account.privateKey);
      // Import in the caller's request context; never cache an unresolved Promise<CryptoKey>.
      const key = await crypto.subtle.importKey(
        "pkcs8",
        derBytes,
        { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
        false,
        ["sign"]
      );
      if (keyCache.size >= MAX_CACHE_ENTRIES) keyCache.clear();
      keyCache.set(this.account.privateKey, key);
      return key;
    } catch (e: unknown) {
      if (e instanceof SandboxError) throw e;
      throw new SandboxError(
        "config",
        `GCP service account private_key could not be imported: ${e instanceof Error ? e.message : String(e)}`,
        "bad_service_account_key",
        "gcp"
      );
    }
  }

  private async signAssertion(nowMs: number): Promise<string> {
    const iat = Math.floor(nowMs / 1000);
    const header = {
      alg: "RS256",
      typ: "JWT",
      ...(this.account.privateKeyId ? { kid: this.account.privateKeyId } : {})
    };
    const payload = {
      iss: this.account.clientEmail,
      scope: COMPUTE_SCOPE,
      aud: this.tokenUri,
      iat,
      exp: iat + TOKEN_TTL_SECONDS
    };
    const signingInput = `${encodeJson(header)}.${encodeJson(payload)}`;
    const key = await this.getSigningKey();
    const signature = await crypto.subtle.sign(
      { name: "RSASSA-PKCS1-v1_5" },
      key,
      new TextEncoder().encode(signingInput)
    );
    return `${signingInput}.${b64urlEncode(new Uint8Array(signature))}`;
  }

  async getAccessToken(forceRefresh = false): Promise<string> {
    const nowMs = this.now();
    const entry = this.cached ?? (this.sharedCacheKey ? sharedTokenCache.get(this.sharedCacheKey) : undefined);
    if (!forceRefresh && entry && nowMs + REFRESH_SKEW_MS < entry.expiresAt) {
      this.cached = entry;
      return entry.accessToken;
    }
    // Never share an in-flight fetch Promise across concurrent requests in workerd
    // (doing so throws "Cannot perform I/O on behalf of a different request").
    return this.exchangeToken(nowMs);
  }

  invalidate(): void {
    this.cached = undefined;
    if (this.sharedCacheKey) sharedTokenCache.delete(this.sharedCacheKey);
  }

  private async exchangeToken(nowMs: number): Promise<string> {
    const assertion = await this.signAssertion(nowMs);
    let response: Response;
    try {
      response = await this.doFetch(this.tokenUri, {
        method: "POST",
        signal: AbortSignal.timeout(OAUTH_TIMEOUT_MS),
        headers: {
          "content-type": "application/x-www-form-urlencoded",
          accept: "application/json"
        },
        body: new URLSearchParams({
          grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer",
          assertion
        }).toString()
      });
    } catch (e) {
      throw new SandboxError("retryable", `GCP OAuth unreachable: ${String(e)}`, "oauth_network", "gcp");
    }
    const text = await response.text();
    let parsed: Record<string, unknown> | undefined;
    try {
      const json = text ? JSON.parse(text) : undefined;
      if (typeof json === "object" && json !== null && !Array.isArray(json)) {
        parsed = json as Record<string, unknown>;
      }
    } catch {
      parsed = undefined;
    }
    if (!response.ok) {
      const code = typeof parsed?.error === "string" ? parsed.error : `oauth_http_${response.status}`;
      const desc =
        typeof parsed?.error_description === "string"
          ? parsed.error_description
          : text.slice(0, 200) || `HTTP ${response.status}`;
      const retryable = response.status === 408 || response.status === 429 || response.status >= 500;
      throw new SandboxError(retryable ? "retryable" : "config", `GCP auth failed (${code}): ${desc}`, code, "gcp");
    }
    const accessToken = typeof parsed?.access_token === "string" ? parsed.access_token : "";
    const expiresIn = typeof parsed?.expires_in === "number" && Number.isFinite(parsed.expires_in) ? parsed.expires_in : TOKEN_TTL_SECONDS;
    if (!accessToken) {
      throw new SandboxError("retryable", "GCP OAuth reply had no access_token", "invalid_oauth_response", "gcp");
    }
    const next = { accessToken, expiresAt: nowMs + Math.max(60, expiresIn) * 1000 };
    this.cached = next;
    if (this.sharedCacheKey) {
      if (sharedTokenCache.size >= MAX_CACHE_ENTRIES) sharedTokenCache.clear();
      sharedTokenCache.set(this.sharedCacheKey, next);
    }
    return accessToken;
  }
}
