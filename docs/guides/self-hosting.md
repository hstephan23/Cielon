# Self-Hosting Edge & Cloud

Cielon's backend runs on **Cloudflare Workers + SQLite Durable Objects + R2** with zero external database servers (no Postgres or Redis required). You can self-host at two levels:

- **Profile A — Minimal Accountless Teams Edge (`AUTH_MODE=native`):** Just one Cloudflare Worker + R2 bucket. Supports accountless Ed25519 teams, multiplayer sharing, Team Notes, Consented Request Control, Fork & Propose, E2EE device pairing, remote terminals, previews, and mobile sync — **with no WorkOS account, no Vault Worker, and no Cloud VMs required**.
- **Profile B — Full Team & Cloud Deployment (`AUTH_MODE=workos` or `hybrid`):** Adds WorkOS authentication, the separate `cielon-vault` credential Worker, Cloud sandboxes (`boat`, `gcp`, or `gcp-microvm` Firecracker KVM microVMs), and optional private macOS release hosting (`edge/cielon-install`).

---

## Prerequisites & local verification

Install dependencies for both Workers from the repository root:

```sh
(cd edge && npm ci)
(cd edge/vault && npm ci)
```

Verify local packaging and run the unit tests before creating your private Wrangler config:

```sh
(cd edge && npm run build && npm test)
(cd edge/vault && npm run build)
```

> [!IMPORTANT]
> The checked-in `edge/wrangler.jsonc` and `edge/vault/wrangler.jsonc` are strictly for local development and dry runs. Create your own private, untracked Wrangler configs (e.g., `edge/wrangler.prod.jsonc` and `edge/vault/wrangler.prod.jsonc`) with your own Cloudflare account, custom domain routes, R2 bucket names, and secrets — and never commit credentials or private keys to Git.

---

## Profile A: Minimal Accountless Teams Edge (`AUTH_MODE=native`)

This is the fastest way for a team using **Cielon Community** (or source builds) to run their own private sync and multiplayer server.

### 1. Create an R2 bucket

```sh
cd edge
npx wrangler r2 bucket create cielon-blobs
```

### 2. Generate an ES256 signing key pair

Edge signs short-lived (15-minute) user JWTs after verifying a device's Ed25519 challenge signature. Generate a P-256 (ES256) JWK pair locally with Node.js 22+:

```sh
node -e '
const { generateKeyPairSync } = require("node:crypto");
const { privateKey, publicKey } = generateKeyPairSync("ec", { namedCurve: "P-256" });
console.log("PRIVATE:", JSON.stringify(privateKey.export({ format: "jwk" })));
console.log("PUBLIC: ", JSON.stringify(publicKey.export({ format: "jwk" })));
'
```

### 3. Configure your private `wrangler.native.jsonc`

Start from `edge/wrangler.jsonc`, keep `compatibility_flags: ["nodejs_compat"]`, `alias: { "loro-crdt": "loro-crdt/base64" }`, and bind:

- **Route:** Your custom HTTPS domain (e.g., `edge.yourcompany.com`)
- **Durable Objects (SQLite migrations `v1`–`v8`):** `SESSION_ROOMS` (`SessionRoom`), `DEVICE_ROOMS` (`DeviceRoom`), `REGISTRY_ROOMS` (`RegistryRoom`), `CHAT_ROOMS` (`ChatRoom`), `PREVIEW_ROOMS` (`PreviewRoom`), `USER_DIRECTORY` (`UserDirectory`), `ORG_ROOMS` (`OrgRoom`)
- **R2 Bucket:** `BLOBS` → `cielon-blobs`
- **Vars:**
  ```jsonc
  "vars": {
    "AUTH_MODE": "native",
    "CHAT_RELAY_LAYER": "1",
    "ALLOW_OPEN_TEAM_CREATION": "false",
    "ORG_MULTIPLAYER_ACCESS": "everyone",
    "ORG_DRIVING_ACCESS": "everyone"
  }
  ```

### 4. Set secrets and deploy

```sh
cd edge
npx wrangler secret put USER_JWT_PRIVATE_KEY --config wrangler.native.jsonc
npx wrangler secret put USER_JWT_PUBLIC_KEY  --config wrangler.native.jsonc

# Required when ALLOW_OPEN_TEAM_CREATION is "false" (password-gated team creation):
npx wrangler secret put SERVER_JOIN_SECRET   --config wrangler.native.jsonc

npx wrangler deploy --config wrangler.native.jsonc
```

### 5. Connect from Cielon Community

In Cielon, open the sidebar switcher → **Create organization…**, enter your organization name, your `SERVER_JOIN_SECRET` in **Server password**, and `https://edge.yourcompany.com` in **Server URL**. Invite teammates with a shareable invite link — they automatically connect to your server without needing the creation password.

### Access control & quota variables

| Variable / Secret | Purpose |
| --- | --- |
| `ALLOW_OPEN_TEAM_CREATION` | Set to `"false"` to require `SERVER_JOIN_SECRET` when creating a new team (unset or `"true"` allows open creation). |
| `SERVER_JOIN_SECRET` | Secret password verified in constant time via `X-Cielon-Server-Secret` / `serverSecret` on `POST /auth/orgs`. |
| `ORG_MULTIPLAYER_ACCESS` / `ORG_DRIVING_ACCESS` / `ORG_CATALOG_ACCESS` | `"everyone"`, comma/space-separated org or user IDs, or `"none"` to disable. |
| `ATTACHMENT_QUOTA_BYTES` / `ATTACHMENT_QUOTA_OBJECTS` | Per-account attachment limits (defaults: `1 GiB` and `500` objects). |
| `APNS_KEY_P8`, `APNS_KEY_ID`, `APNS_TEAM_ID`, `APNS_TOPIC` | Optional Apple Push Notification service credentials for iOS wake notifications. |

---

## Profile B: Full Team & Cloud Self-Host (`AUTH_MODE=workos` or `hybrid`)

To enable WorkOS SSO/email organizations, encrypted provider credential vaults, and hosted Cloud sandboxes:

### 1. Deploy the Credential Vault first (`edge/vault/`)

Edge connects to the Vault Worker (`cielon-vault`, or `cielon-vault-local` in the checked-in local Wrangler config; existing legacy self-hosted deployments may keep `zeron-vault`) over a **service binding** (`VAULT`, entrypoint `VaultApi`) with zero public HTTP routes. Always deploy Vault **before** Edge.

1. Create a GitHub App (Device Flow on, Expire user authorization tokens on, Webhooks off; Repository permissions: Contents R/W, Pull requests R/W, Workflows R/W; no account permissions) and download its private key PEM.
2. Generate and back up a 32-byte AES-256-GCM key encryption key (`VAULT_KEK`) offline — losing it renders stored Vault credentials unreadable.
3. Configure your private Vault Wrangler config with its three SQLite Durable Objects (`VAULT_DEVICES`, `VAULT_ACCOUNTS`, `VAULT_CONNECTIONS`) and upload secrets:
   ```sh
   cd edge/vault
   openssl rand -base64 32 | npx wrangler secret put VAULT_KEK --config wrangler.prod.jsonc
   npx wrangler secret put GITHUB_APP_CLIENT_ID      --config wrangler.prod.jsonc
   npx wrangler secret put GITHUB_APP_CLIENT_SECRET  --config wrangler.prod.jsonc
   npx wrangler secret put GITHUB_APP_PRIVATE_KEY    --config wrangler.prod.jsonc < app.private-key.pem
   npx wrangler secret put GITHUB_APP_SLUG           --config wrangler.prod.jsonc
   npx wrangler deploy --config wrangler.prod.jsonc
   ```
   Cloud and Org Cloud Antigravity authenticate via `gemini-key` (`GEMINI_API_KEY`) only, per Google Antigravity Terms of Service — no Google OAuth client secrets are required on Vault. See [`edge/vault/README.md`](../../edge/vault/README.md) for zero-downtime `VAULT_KEK` rotation (`VAULT_KEK_PREVIOUS`).

### 2. Deploy the full Edge Worker (`edge/`)

Include all 12 Durable Object bindings (`v1`–`v10`), all 6 Workflows (`CLOUD_PROVISION`, `CLOUD_WAKE`, `CLOUD_SLEEP`, `CLOUD_DELETE`, `ACCOUNT_PURGE`, `ORG_PURGE`), R2 buckets (`BLOBS`, `RELEASES`, `CARD_IMAGES`), the `VAULT` service binding, D1 `ERRORS_DB` (apply `edge/migrations/`), and optional `BROWSER` / `ASSETS` / rate limits.

- **Subdomain isolation:** Route the admin SPA (`apps/admin-web`, built via `npm run admin-assets`) to a dedicated `admin.<domain>` host and public member cards to `pages.<domain>`.
- **Auth secrets:** `WORKOS_CLIENT_ID`, `WORKOS_API_KEY`, `WORKOS_WEBHOOK_SECRET` (plus `USER_JWT_PRIVATE_KEY` / `USER_JWT_PUBLIC_KEY` if using `AUTH_MODE=hybrid`).
- **Cloud control plane secrets & vars:**
  - `RUNNER_JWT_PRIVATE_KEY` & `RUNNER_JWT_PUBLIC_KEY` (ES256 JWK pair for session runner tokens)
  - `CLOUD_ACCESS` & `ORG_CLOUD_ACCESS` (`"everyone"` or allowlisted IDs)
  - `SANDBOX_PROVIDER`: `"boat"`, `"gcp"`, or `"gcp-microvm"`
  - Optional tuning: `CLOUD_MACHINE` (`small|default|large|xlarge`), `CLOUD_IDLE_MINUTES` (default `20`), `CLOUD_MAX_AWAKE` (default `5`), `CLOUD_MAX_SESSIONS` (default `50`), `CLOUD_REPO_MIRROR_URL`.

---

## Cloud Sandbox Providers: Boat, GCP GCE & GCP Firecracker microVMs

### Option 1: Boat.dev (`SANDBOX_PROVIDER="boat"`)

Set `BOAT_API_KEY` as a Worker secret (and optionally `BOAT_API_BASE`, defaulting to `https://boat.dev/api/v1`).

### Option 2: GCP Shielded GCE VMs (`SANDBOX_PROVIDER="gcp"`)

Runs isolated Shielded Ubuntu 24.04 VMs inside a private VPC with zero public IPs, outbound Cloud NAT (Endpoint-Independent Mapping enabled for WebRTC P2P terminals), deny-inbound and deny-lateral firewalls, and fast ACPI S3 RAM suspend/resume:

1. **Provision private VPC, NAT, firewalls & least-privilege service account:**
   ```sh
   ./scripts/gcp-cloud-setup.sh
   ```
2. **Bake the `cielon-cloud-base` image** (pre-installs headless `cielon-engine`, Node 22, `gh`, agent CLIs, and early metadata bootstrap):
   ```sh
   ./scripts/gcp-bake-image.sh
   ```
3. **Configure Edge:** Set `SANDBOX_PROVIDER="gcp"`, `GCP_PROJECT_ID`, `GCP_SUBNETWORK`, `GCP_ZONE`, `GCP_IMAGE="family/cielon-cloud-base"`, `GCP_SLEEP_MODE="suspend"`, and secret `GCP_SERVICE_ACCOUNT_KEY` (service account JSON).
4. **Optional speedups:** Enable a warm standby pool with `CLOUD_POOL_SIZE` (up to `20`, `CLOUD_POOL_MODE="suspended"` or `"running"`), and sync hot repositories as shallow GCS bundles using `scripts/gcp-repo-mirror-sync.sh` + `CLOUD_REPO_MIRROR_URL`.

### Option 3: GCP Firecracker KVM microVMs (`SANDBOX_PROVIDER="gcp-microvm"`)

Runs lightweight **Firecracker KVM microVMs** managed by the Rust host daemon [`crates/microvm-host`](../../crates/microvm-host) (`cielon-microvm-host`) on a dedicated GCP KVM host (nested-virt `n2-standard-16` with `enable-vmx` or bare-metal `c3-standard-192-metal` with NVMe Local SSDs).

Key architecture highlights:
- **O(1) storage & snapshots:** LVM thinpool snapshots on NVMe (`cielon-vg/thinpool`) with full Firecracker memory + vmstate snapshot suspend/resume.
- **Strict host firewalling:** Deterministic `/30` TAP interfaces (`172.24.0.0/16`) governed by `nftables` (`table inet cielon_microvm`) that allow outbound NAT while dropping guest→GCE metadata (`169.254.169.254`), microVM-to-microVM lateral traffic, and host VPC neighbors.
- **MMDS v2 bootstrap & private control plane:** Guests receive session credentials via Firecracker MMDS v2 (`169.254.169.254/latest/meta-data/cielon-session-env`). Edge signs every host API call with HMAC-SHA256 (`GCP_MICROVM_AUTH_SECRET`, ±120s replay window) over a private **Cloudflare Workers VPC** (`GCP_MICROVM_VPC`) or `cloudflared` tunnel (`GCP_MICROVM_HOST_URL`) — zero public IP required on the KVM host.

Setup workflow:

```sh
# 1. Provision private VPC, IAP SSH rule, KVM host VM, Firecracker + LVM thinpool + systemd units
./scripts/gcp-microvm-setup.sh

# 2. On the Linux KVM host (as root), bake vmlinux + Ubuntu 24.04 ext4 rootfs into LVM thin base
sudo ./scripts/gcp-microvm-bake.sh

# 3. Verify KVM, Firecracker, kernel, and rootfs readiness on the host
cielon-microvm-host check
```

Then set `SANDBOX_PROVIDER="gcp-microvm"`, secret `GCP_MICROVM_AUTH_SECRET` (matching `/etc/cielon-microvm/env` on the host), and bind `GCP_MICROVM_VPC` or set `GCP_MICROVM_HOST_URL` on your Edge Worker.

---

## Self-hosted macOS builds & private installer

To distribute signed desktop builds pre-wired to your self-hosted Edge:

- Build with `--features selfhost` and compile-time env vars `CIELON_DEFAULT_EDGE_URL`, `CIELON_DEFAULT_WORKOS_CLIENT_ID`, `CIELON_SELFHOST_INSTALL_ORIGIN`, and `CIELON_SELFHOST_UPDATE_PUBKEY` (plus optional `CIELON_SELFHOST_BUNDLE_ID`).
- Deploy `edge/cielon-install/` (private R2 bucket + service binding to your Edge Worker) and configure `.github/workflows/mac-team-release.yml` as documented in [`edge/cielon-install/README.md`](../../edge/cielon-install/README.md).
