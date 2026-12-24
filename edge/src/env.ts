import type { VaultRpc } from "../vault/src/api";
import type { AccountPurgeParams, OrgPurgeParams } from "./account-purge";
import type { CloudAccount, LifecycleParams, ProvisionParams } from "./cloud/cloud-account";
import type { OrgCloudAccount } from "./cloud/org-cloud-account";
import type { CloudIndex } from "./cloud/cloud-index";
import type { CloudPool } from "./cloud/cloud-pool";
import type { OrgRoom } from "./org-room";

export interface Env {
  SESSION_ROOMS: DurableObjectNamespace;
  DEVICE_ROOMS: DurableObjectNamespace;
  PREVIEW_ROOMS: DurableObjectNamespace;
  /** Per-user workspace registries (`reg1/{orgId}/{userId}`) — the row-table
   * replacement for the Loro workspace doc (docs/registry-sync.md). */
  REGISTRY_ROOMS: DurableObjectNamespace;
  /** chat2 session rooms (`chat2/{chatId}`) — dumb authenticated log relays
   * replacing SessionRoom's loro-aware s2 rooms (docs/chat2-sync.md). */
  CHAT_ROOMS: DurableObjectNamespace;
  /** Per-organization control plane (`org1/{orgId}`; org-room.ts). */
  ORG_ROOMS: DurableObjectNamespace<OrgRoom>;
  BLOBS: R2Bucket;
  /** Per-user limits on attachment bytes stored and not yet collected by a
   * Cloud machine (attachment-blobs.ts). Unset ⇒ 1 GiB and 500 files. */
  ATTACHMENT_QUOTA_BYTES?: string;
  ATTACHMENT_QUOTA_OBJECTS?: string;
  /** Release artifacts (headless tarballs, dmgs, latest.txt) served at
   * /releases/* for the curl-install flow. */
  RELEASES: R2Bucket;
  /** The hosted model list this deployment serves at /models/v1.json
   * (src/model-list.ts): "staging", or unset for none (404). */
  MODEL_LIST?: string;
  WORKOS_CLIENT_ID?: string;
  /** "workos" (verify AuthKit JWTs), "native" (accountless Ed25519/ES256),
   * "hybrid" (both native and WorkOS), or "dev" (bearer == userId, never prod). */
  AUTH_MODE: string;
  TEST_CHAOS?: string;
  /** ES256 JWK (JSON) pair for native accountless user JWTs (secrets). */
  USER_JWT_PRIVATE_KEY?: string;
  USER_JWT_PUBLIC_KEY?: string;
  /** Optional self-hosted toggle: set "false"/"0"/"off" to require SERVER_JOIN_SECRET
   * when creating new teams on a private self-hosted Edge. Unset ⇒ open creation. */
  ALLOW_OPEN_TEAM_CREATION?: string;
  /** Optional operator secret required for POST /auth/orgs when ALLOW_OPEN_TEAM_CREATION is disabled. */
  SERVER_JOIN_SECRET?: string;
  /** "1": ChatRoom also stores its head on every push. Set this and wait out
   * one bookkeeping flush (5 min) before rolling back past the release that
   * derives the head from the rows: older code reads the stored copy, and a
   * stale one collides on `rows.seq`. */
  CHAT_ROOM_WRITE_THROUGH?: string;
  /** "1": RegistryRoom also stores its seq on every push. Set this and wait
   * out one bookkeeping flush (5 min) before rolling back past the release
   * that derives the seq from the rows: older code reads the stored copy,
   * and a stale one would stamp new rows below cursors clients already hold. */
  REGISTRY_ROOM_WRITE_THROUGH?: string;
  /** Who the chat rooms offer the relay layer to (docs/design/relay-layer.md): "1" for
   * everyone, or a comma-separated list of user ids. Empty, nothing changes at all. */
  CHAT_RELAY_LAYER?: string;
  /** Optional overrides for the WorkOS trust anchor. */
  WORKOS_ISSUER?: string;
  WORKOS_JWKS_URL?: string;
  /** WorkOS secret API key (wrangler secret) — powers the absorbed /auth/*
   * routes (code exchange, refresh, orgs). Unset ⇒ those routes answer 501,
   * matching the old apps/server dev-mode behavior. */
  WORKOS_API_KEY?: string;
  /** Signing secret of the WorkOS webhook endpoint `https://<edge>/workos/webhook`
   * (wrangler secret), subscribed to created/updated/deleted of user,
   * organization and organization_membership. Unset ⇒ that route answers 503
   * and WorkOS retries. */
  WORKOS_WEBHOOK_SECRET?: string;
  /** Every WorkOS user and organization, with members (`users1`; user-directory.ts). */
  USER_DIRECTORY?: DurableObjectNamespace<import("./user-directory").UserDirectory>;
  /** APNs auth key (contents of AuthKey_XXXX.p8, wrangler secret) and its
   * key id. Unset ⇒ session notifications are decided and logged, not sent. */
  APNS_KEY_P8?: string;
  APNS_KEY_ID?: string;
  /** Apple team id and the app's bundle id (defaults: the Cielon iOS app). */
  APNS_TEAM_ID?: string;
  APNS_TOPIC?: string;

  // ── Cloud device (docs/design/cloud-device.md). Every binding is optional:
  //    deployments without them (the dev/test wrangler configs) answer
  //    `available: false` / 503 on the Cloud routes and nothing else changes.
  /** Per-user Cloud account: projects, sessions, metering (`cloud1/{orgId}/{userId}`). */
  CLOUD_ACCOUNTS?: DurableObjectNamespace<CloudAccount>;
  /** Organization-shared Cloud account (`org-cloud1/{orgId}`). */
  ORG_CLOUD_ACCOUNTS?: DurableObjectNamespace<OrgCloudAccount>;
  /** The billing walk list (`index1`). */
  CLOUD_INDEX?: DurableObjectNamespace<CloudIndex>;
  /** Optional GCP warm-standby VM pool (`pool1`). Opt-in via `CLOUD_POOL_SIZE > 0`. */
  CLOUD_POOL?: DurableObjectNamespace<CloudPool>;
  CLOUD_PROVISION?: Workflow<ProvisionParams>;
  CLOUD_WAKE?: Workflow<LifecycleParams>;
  CLOUD_SLEEP?: Workflow<LifecycleParams>;
  CLOUD_DELETE?: Workflow<LifecycleParams>;
  ACCOUNT_PURGE?: Workflow<AccountPurgeParams>;
  ORG_PURGE?: Workflow<OrgPurgeParams>;
  /** cielon-vault's `VaultApi` entrypoint (service binding; no HTTP). */
  VAULT?: VaultRpc;
  /** Provider for NEW Cloud sandboxes (cloud/providers): "boat" (default),
   * "gcp" (locked-down private-VPC Shielded GCE VMs), "gcp-microvm" (Firecracker
   * KVM microVMs on GCP hosts over Cloudflare Tunnel), or "fake" (in-memory, local dev only). */
  SANDBOX_PROVIDER?: string;
  /** Sandbox auto-stop, seconds; unset = none (idle sleep is ours). Needed
   * when the provider account forces auto-stop (Boat trial: ≤7200). */
  CLOUD_TTL_SECONDS?: string;
  /** Boat API key (secret). Needs sandbox.create/read/update/stop/resume/
   * delete + exec + usage read. Unset ⇒ the Boat provider is unavailable. */
  BOAT_API_KEY?: string;
  /** Default `https://boat.dev/api/v1`. */
  BOAT_API_BASE?: string;
  /** GCP Compute Engine provider settings (`SANDBOX_PROVIDER="gcp"`). */
  GCP_PROJECT_ID?: string;
  /** GCE zone for new Cloud sandboxes (default `us-west1-b`). */
  GCP_ZONE?: string;
  /** Private VPC subnetwork for Cloud sandboxes (name, `regions/...`, or full `projects/...` path). */
  GCP_SUBNETWORK?: string;
  /** Base GCE image or family (default Ubuntu 24.04 LTS). */
  GCP_IMAGE?: string;
  /** Persistent disk type (default `pd-balanced`). */
  GCP_DISK_TYPE?: string;
  /** Optional machine-type overrides per Cielon machine size. */
  GCP_MACHINE_SMALL?: string;
  GCP_MACHINE_DEFAULT?: string;
  GCP_MACHINE_LARGE?: string;
  GCP_MACHINE_XLARGE?: string;
  /** GCP sleep mode: "suspend" (ACPI S3 RAM freeze — 2-5s wake; requires N4/C3/N2/N2D/C4)
   * or "stop" (cold poweroff — required on E2). Defaults to "suspend" when the default
   * machine type supports suspend, otherwise "stop". */
  GCP_SLEEP_MODE?: string;
  /** Optional regional git bundle mirror URL template (supports `{repo}`, `{owner}`, `{name}`)
   * passed to Cloud runners as `ZERON_CLOUD_REPO_MIRROR_URL` to accelerate initial clones. */
  CLOUD_REPO_MIRROR_URL?: string;
  /** Optional Cloudflare Durable Object locationHint (e.g. `wnam`, `enam`, `weur`, `apac`)
   * for Cloud DOs. When unset on `SANDBOX_PROVIDER="gcp"`, auto-derived from `GCP_ZONE`. */
  CLOUD_DO_LOCATION_HINT?: string;
  /** Warm standby GCP VM pool target count (default `0` = disabled, max `20`). */
  CLOUD_POOL_SIZE?: string;
  /** Standby pool parking mode: `"running"` (default, ~2-5s claim) or `"suspended"` (~5-8s claim, $0 compute while idle). */
  CLOUD_POOL_MODE?: string;
  /** Machine size kept warm in the standby pool (defaults to `CLOUD_MACHINE`). */
  CLOUD_POOL_MACHINE?: string;
  /** Minimal-privilege GCP Service Account JSON key (secret) for GCE lifecycle. */
  GCP_SERVICE_ACCOUNT_KEY?: string;
  /** Base HTTPS URL of the Firecracker microVM host daemon (`SANDBOX_PROVIDER="gcp-microvm"`),
   * typically fronted by a private Cloudflare Tunnel (`https://microvm.example.com`). Optional
   * when `GCP_MICROVM_VPC` (Cloudflare Workers VPC Service binding) is configured. */
  GCP_MICROVM_HOST_URL?: string;
  /** Optional Cloudflare Workers VPC Service binding routing privately over a Cloudflare Tunnel
   * directly to the GCP microVM host without exposing any public hostname or DNS record. */
  GCP_MICROVM_VPC?: Fetcher;
  /** Shared HMAC-SHA256 signing secret (wrangler secret) authenticating Edge -> microVM host requests. */
  GCP_MICROVM_AUTH_SECRET?: string;
  /** Idle minutes before an unused Cloud session sleeps (default 20). */
  CLOUD_IDLE_MINUTES?: string;
  /** Seconds before a wake reads `slow` and a stuck resume is kicked (default 45). */
  CLOUD_WAKE_SLOW_SECONDS?: string;
  /** Credits a user gets the first time they turn Cloud on (default 0). */
  CLOUD_STARTING_CREDITS?: string;
  /** Provider billable seconds per credit from `CLOUD_CREDIT_RATE_FROM` on:
   * what the provider bills for a minute of a small machine, so a credit is a
   * minute of it. Larger machines scale by the provider's multiplier. */
  CLOUD_CREDIT_SECONDS?: string;
  /** The first UTC day (`YYYY-MM-DD`) charged at `CLOUD_CREDIT_SECONDS`; every
   * day before it stays at 60. Anything else means no cutover: every day at
   * 60, whatever `CLOUD_CREDIT_SECONDS` says. */
  CLOUD_CREDIT_RATE_FROM?: string;
  /** Stripe (cloud/stripe.ts): API key, webhook signing secret and the
   * Price ids of the monthly plans and the credit pack. Billing reads as
   * unavailable until all are set. */
  STRIPE_SECRET_KEY?: string;
  STRIPE_WEBHOOK_SECRET?: string;
  STRIPE_PRICE_BASE?: string;
  STRIPE_PRICE_PRO?: string;
  STRIPE_PRICE_MAX?: string;
  STRIPE_PRICE_CREDITS?: string;
  /** The Billing Portal configuration Cloud's customers get (its plans,
   * switching, cancelling). Unset ⇒ the account's default portal. */
  STRIPE_PORTAL_CONFIGURATION?: string;
  /** Stripe API origin override (tests point it at a fake). */
  STRIPE_API_URL?: string;
  /** Origin session engines talk to; default = the creating request's
   * origin. For dev tunnels. */
  CLOUD_EDGE_URL?: string;
  /** Most sessions awake at once per user (default 5). */
  CLOUD_MAX_AWAKE?: string;
  /** Most Cloud sessions (awake or asleep, each keeping its sandbox) per user
   * (default 50). */
  CLOUD_MAX_SESSIONS?: string;
  /** Who Cloud is offered to: `everyone`, or WorkOS user/org ids separated
   * by commas or spaces. Anyone else reads Cloud as unavailable, so every
   * client hides it. Unset ⇒ nobody (everyone under AUTH_MODE=dev). A
   * secret, so it changes without a deploy. */
  CLOUD_ACCESS?: string;
  /** Independent staged-rollout gates mirroring `CLOUD_ACCESS` plus explicit
   * `none` / `off` / `false` / `0` killswitches. */
  ORG_MULTIPLAYER_ACCESS?: string;
  ORG_DRIVING_ACCESS?: string;
  ORG_CLOUD_ACCESS?: string;
  ORG_CATALOG_ACCESS?: string;
  /** Named provider snapshot new session sandboxes start from (engine
   * pre-installed, no identity). Unset ⇒ a blank machine + install. */
  CLOUD_TEMPLATE?: string;
  /** Where session machines check their repository out (default
   * `/home/user`); a local stack whose machines are processes on one
   * computer points it at a scratch folder (scripts/cloud-dev.sh). */
  CLOUD_PROJECTS_ROOT?: string;
  /** Machine size for new sessions without a default of their own: small · default · large · xlarge. */
  CLOUD_MACHINE?: string;
  /** ES256 JWK (JSON) pair for runner JWTs (secrets). */
  RUNNER_JWT_PRIVATE_KEY?: string;
  RUNNER_JWT_PUBLIC_KEY?: string;
  /** Operator bearer for /admin/cloud/usage (secret). Unset ⇒ route 404s. */
  ADMIN_TOKEN?: string;
  /** Who may sign into the admin dashboard (`admin.cielon.dev`) with a WorkOS
   * account: WorkOS user ids (`user_…`), emails (`alice@cielon.dev`), domains
   * (`@cielon.dev`), or WorkOS org ids (`org_…`) separated by commas or spaces.
   * Unset ⇒ nobody (everyone under AUTH_MODE=dev). Set as a Worker secret/var
   * in Cloudflare so access changes take effect immediately without a deploy. */
  ADMIN_ACCESS?: string;
  CIELON_SUPERADMIN?: string;
  /** Legacy alias for `CIELON_SUPERADMIN`, kept for backward compatibility. */
  ZERON_SUPERADMIN?: string;
  /** HMAC signing secret for `admin.cielon.dev` session cookies (wrangler secret).
   * When unset, derives a domain-separated key from WORKOS_API_KEY / ADMIN_TOKEN. */
  ADMIN_SESSION_SECRET?: string;
  /** D1 database storing error/crash issues, events, and FTS5 search index
   * (migrations/0001_errors.sql). Optional until provisioned. */
  ERRORS_DB?: D1Database;
  /** Per-review Durable Object running the custom PR review harness + on-demand Boat.dev VM. */
  PR_REVIEWERS?: DurableObjectNamespace<import("./pr-reviewer-do").PrReviewer>;
  /** Optional GitHub App webhook HMAC-SHA256 secret for POST /webhooks/github auto-sync. */
  GITHUB_WEBHOOK_SECRET?: string;
  /** Optional registered OpenAI "Sign in with ChatGPT" OAuth client ID (`oaiapp_...`) for
   * 1-click web callback on `admin.cielon.dev/connections/chatgpt/siwc/callback`. When unset,
   * Cielon Admin uses OpenAI's official `dynamic_agent_client` SIWC registration flow. */
  OPENAI_SIWC_CLIENT_ID?: string;
  /** Optional confidential client secret for a pre-registered Sign in with ChatGPT web app. */
  OPENAI_SIWC_CLIENT_SECRET?: string;
  /** Error ingest rate limit per client IP (POST /telemetry/errors). Unset ⇒ unlimited. */
  ERROR_INGEST?: RateLimit;
  /** Days to retain raw `error_events` rows in D1 (default 90). */
  ERROR_RETENTION_DAYS?: string;
  /** Public card reads per client IP (card-gate.ts). Unset ⇒ unlimited. */
  CARD_READS?: RateLimit;
  /** The cards' still pictures (card-image.ts), keyed by the public card. */
  CARD_IMAGES?: R2Bucket;
  /** Browser Run, which draws a card's picture from its player page. Unset ⇒
   * pictures not yet in CARD_IMAGES answer 404. */
  BROWSER?: Fetcher;
  /** Cloudflare Workers Static Assets binding (`public/card/*`, `public/admin/*`). */
  ASSETS?: Fetcher;
}

/** APNs settings, when push is set up for this deployment. */
export const apnsConfig = (env: Env) =>
  env.APNS_KEY_P8 && env.APNS_KEY_ID
    ? {
        keyP8: env.APNS_KEY_P8,
        keyId: env.APNS_KEY_ID,
        teamId: env.APNS_TEAM_ID ?? "5XY3M483YQ",
        topic: env.APNS_TOPIC ?? "dev.cielon.ios"
      }
    : undefined;

/** Header the Worker stamps on requests it forwards into DOs after verifying
 * the caller's JWT. DOs trust it blindly — they are only reachable through
 * the Worker (design §2: "DO never sees an unauthenticated frame"). */
export const AUTH_USER_HEADER = "x-cielon-auth-user";
/** Internal Worker->DO user id header used alongside AUTH_USER_HEADER in
 * session-scoped preview rooms; always stripped on external ingress. */
export const USER_ID_HEADER = "x-cielon-user-id";
/** Worker-controlled, like the user header: the caller's org, for a chat room
 * that has to ask the registry who hosts its chat. */
export const AUTH_ORG_HEADER = "x-cielon-auth-org";
/** Worker-controlled: whether the authenticated org member holds admin role.
 * Stripped on inbound forwards so only Worker routes may assert it. */
export const AUTH_ORG_ADMIN_HEADER = "x-cielon-auth-org-admin";

/** Header the Worker stamps on requests forwarded into workspace-doc rooms
 * (`ws/{orgId}`). Membership (JWT org claim == orgId) is enforced at the
 * Worker; the SessionRoom DO sees this and skips its per-chat
 * claim-on-first-join ownership discipline for the room. */
export const ROOM_KIND_HEADER = "x-cielon-room-kind";

/** Header the Worker stamps on every DO forward made with a RUNNER bearer
 * (the Cloud device): the verified device id from the runner JWT's `dev`
 * claim. Always stripped from inbound requests first, so only the Worker can
 * assert it. RegistryRoom restricts such callers to rows their device owns
 * (registry-runner.ts). */
export const RUNNER_DEVICE_HEADER = "x-cielon-runner-device";

/** Companion of RUNNER_DEVICE_HEADER: the runner's account (logical Cloud
 * device, JWT `cld`). A session runner may read its account's project
 * spaces. Same strip-then-stamp discipline. */
export const RUNNER_ACCOUNT_HEADER = "x-cielon-runner-account";

/** Companion of RUNNER_DEVICE_HEADER on a forward into another chat's or
 * device's room that the runner reaches only through its session's
 * `devices` reach: the revocation epoch the registry admitted it at
 * (runner-revocation.ts). Same strip-then-stamp discipline. */
export const RUNNER_EPOCH_HEADER = "x-cielon-runner-epoch";

/** Header the Worker stamps on a device-room client dial whose calling device
 * it verified (device-link.ts): a runner's own device, or a device that
 * proved possession of its registered plugin key. DeviceRoom puts it on every
 * frame that client relays (`fromDevice`) and echoes it on the 101 response
 * (Tier 3 client-facing header; stripped on inbound forwards). */
export const CALLER_DEVICE_HEADER = "x-zeron-caller-device";

/** Internal Worker->DO header carrying a verified JSON `SharedPeerGrant` for
 * non-owner DeviceRoom peer connections. Always stripped on external ingress. */
export const PEER_GRANT_HEADER = "x-cielon-peer-grant";

/** Internal Worker->DO header scoping a PreviewRoom connection to a single
 * shared session `chatId`. Always stripped on external ingress. */
export const PREVIEW_CHAT_ID_HEADER = "x-cielon-preview-chat-id";

/** Internal Worker->DO header marking a PreviewRoom connection as a publisher.
 * Always stripped on external ingress. */
export const PREVIEW_PUBLISHER_HEADER = "x-cielon-preview-publisher";

/** Internal Worker->DO header marking a PreviewRoom connection as a sign-in
 * session. Always stripped on external ingress. */
export const PREVIEW_SIGN_IN_HEADER = "x-cielon-preview-sign-in";

/** Internal Worker->DO header carrying verified resolved `OrgFeatures` JSON.
 * Always stripped on external ingress. */
export const ORG_FEATURES_HEADER = "x-cielon-org-features";

/** All internal Worker->DO headers (both current `x-cielon-*` and legacy
 * `x-zeron-*` names) stripped on external ingress before forwarding to any DO.
 * Never strips client-facing headers (`x-zeron-device-v3`, `x-zeron-sha256`,
 * `x-zeron-signing-key`, `x-zeron-signature`, `x-zeron-blob-rev`,
 * `x-zeron-cloud-states`, `x-zeron-vault-providers`, `x-zeron-admin`,
 * `x-cielon-admin`, `x-cielon-server-secret`). */
export const INTERNAL_STRIPPED_HEADERS: readonly string[] = [
  AUTH_USER_HEADER,
  USER_ID_HEADER,
  AUTH_ORG_HEADER,
  AUTH_ORG_ADMIN_HEADER,
  ROOM_KIND_HEADER,
  RUNNER_DEVICE_HEADER,
  RUNNER_ACCOUNT_HEADER,
  RUNNER_EPOCH_HEADER,
  CALLER_DEVICE_HEADER,
  PEER_GRANT_HEADER,
  PREVIEW_CHAT_ID_HEADER,
  PREVIEW_PUBLISHER_HEADER,
  PREVIEW_SIGN_IN_HEADER,
  ORG_FEATURES_HEADER,
  "x-cielon-caller-device",
  "x-zeron-auth-user",
  "x-zeron-user-id",
  "x-zeron-auth-org",
  "x-zeron-auth-org-admin",
  "x-zeron-room-kind",
  "x-zeron-runner-device",
  "x-zeron-runner-account",
  "x-zeron-runner-epoch",
  "x-zeron-peer-grant",
  "x-zeron-preview-chat-id",
  "x-zeron-preview-publisher",
  "x-zeron-preview-sign-in",
  "x-zeron-org-features"
];

/** Strip all internal Worker->DO headers (both `x-cielon-*` and legacy `x-zeron-*`)
 * from an inbound request's headers before forwarding into a Durable Object. */
export const stripInternalHeaders = (headers: Headers): void => {
  for (const name of INTERNAL_STRIPPED_HEADERS) {
    headers.delete(name);
  }
};
