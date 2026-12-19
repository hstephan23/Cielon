# Cielon Edge Service

Cielon's optional backend runs on **Cloudflare Workers + SQLite Durable Objects + R2** with no external database servers. It powers multi-device CRDT sync, accountless Ed25519 teams, multiplayer session sharing, live preview tunnels, remote terminal relay fallback, and (optionally) WorkOS authentication, Credential Vault (`edge/vault`), and Cloud sandboxes.

For a complete step-by-step deployment walkthrough covering **minimal accountless-teams hosting (`AUTH_MODE=native`)**, **full WorkOS + Vault + Cloud hosting**, **GCP GCE & Firecracker microVMs**, and **private macOS installer hosting**, see **[Self-Hosting Edge & Cloud](../docs/guides/self-hosting.md)**.

## Local development

The checked-in Wrangler configurations (`edge/wrangler.jsonc` and `edge/vault/wrangler.jsonc`) are strictly for local development and dry runs — never commit production routes, account IDs, or secrets into them.

```sh
# Install dependencies in both Workers
(cd edge && npm ci)
(cd edge/vault && npm ci)

# Run Edge locally
cd edge
npm run dev

# Verify packaging and tests without deploying
npm run build
npm test
(cd vault && npm run build)
```

To point a local source build of Cielon at a local dev Edge, set `CIELON_EDGE_URL` explicitly (and `CIELON_EDGE_TOKEN` for explicit `dev` auth mode, or `CIELON_AUTH_MODE=native` for local accountless teams). Existing Zeron credentials and service environment variables are ignored.

## Deployment profiles at a glance

| Profile | Auth mode | What you deploy |
| --- | --- | --- |
| **Accountless Teams (Minimal)** | `AUTH_MODE="native"` | Single Edge Worker (`SESSION_ROOMS`, `DEVICE_ROOMS`, `REGISTRY_ROOMS`, `CHAT_ROOMS`, `PREVIEW_ROOMS`, `USER_DIRECTORY`, `ORG_ROOMS` + R2 `BLOBS`), ES256 `USER_JWT_*` keys, and optional `ALLOW_OPEN_TEAM_CREATION="false"` + `SERVER_JOIN_SECRET`. |
| **Full Team & Cloud** | `AUTH_MODE="workos"` or `"hybrid"` | Deploy [`edge/vault`](vault/README.md) first (service binding `VAULT`), then Edge with all 12 Durable Objects, 6 Workflows, R2 buckets, D1 `ERRORS_DB`, WorkOS secrets, and `SANDBOX_PROVIDER` (`boat`, `gcp`, or `gcp-microvm`). |
| **Private Mac Installer** | Team edition | Optional [`edge/cielon-install`](cielon-install/README.md) Worker + private R2 bucket for authenticated macOS DMGs and signed updates. |

## Related docs

- [Self-Hosting Edge & Cloud](../docs/guides/self-hosting.md) — Complete bindings, secrets, GCP setup, and Firecracker microVM host guide
- [Credential Vault (`edge/vault`)](vault/README.md) — Trust boundary, GitHub App setup, secrets, and `VAULT_KEK` rotation
- [Self-Hosted macOS Installer (`edge/cielon-install`)](cielon-install/README.md) — Private R2 installer Worker and `mac-team-release.yml`
- [Website (`apps/cielon-site`)](../apps/cielon-site/README.md) — Independent `cielon.dev` Cloudflare Worker deployment
- [Desktop build configuration](../apps/zgx/README.md#running-it) — Compile-time and runtime endpoint configuration
