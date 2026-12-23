# Cloud & API Usage

Cielon tracks your estimated AI API spend locally across every chat — including subscription-backed and Community/Local sessions — and pairs it with **Cloud** sandboxes and credit metering on Team and self-hosted Cloud deployments.

---

## Estimated API cost tracking

Whenever an agent completes a turn and reports token usage, Cielon records four disjoint token buckets (`input`, `cache_read`, `cache_write`, `output`) and calculates estimated USD cost on the chat's registry row.

### How pricing is resolved

Each request is priced at the time it runs so future model price changes never retroactively alter historical totals:

1. **Provider-reported cost** — Used first whenever an agent reports an exact model-specific USD cost.
2. **Built-in list rates** — Compiled-in pricing for Anthropic Claude, OpenAI / Codex (including `Fast`, `Ultrafast`, and `Flex` speed tiers plus `>272k` long-context rates), and Google Gemini / Antigravity (including Gemini 4 / Helium). Built-in rates and speed-tier multipliers always take precedence.
3. **Cached `models.dev` fallback** — For newly released models not yet in the built-in table, Cielon fetches a daily ETag-cached snapshot from `https://models.dev/api.json` into `{data_dir}/model-rates/models-dev-v1.json` (24-hour TTL). You can point to a custom mirror or disable network rate lookups completely:
   ```sh
   # Disable models.dev rate fetches
   CIELON_MODEL_RATES_URL=off
   ```

> [!NOTE]
> An asterisk (`*`) marks a partial estimate when some tokens came from a model without a known price. Unpriced tokens still appear in your token counts. Deleting a chat removes its contribution; archiving a chat preserves it.

### In the composer

Chat owners see a compact **`Est. $X.XX`** chip beside the model picker after the first usage report (hidden for multiplayer guests, who see the Guest Origin Bar instead). Click the chip to open the **Estimated API cost** popover showing:

- Current chat total plus **Uncached input**, **Cache reads**, **Cache writes**, **Output**, and **By model**
- **All chats this month (UTC)** and **Projected this month**
- **View cost graphs** shortcut directly to **Settings → Usage**

### Past & future API cost graphs (`Settings → Usage`)

Open **Settings → Usage** (available in all editions, including Community and Personal Local mode):

- **Summary cards:** **This month (actual)**, **Projected month-end**, **Daily burn rate** (rolling 30 / 14 / 7 UTC-day average when daily records are complete, falling back to month-to-date pace), **Projected next 3 months**, **Annualized run rate**, and **All recorded past spend**.
- **Interactive cost graph:** Switch **Chart mode** between **Per period** bars and **Cumulative** totals across five time windows:
  - `Monthly (6m + 3m)`
  - `Monthly (12m + 6m)`
  - `This month (daily)`
  - `Daily (±14d)`
  - `Daily (±30d)`
- **Breakdowns:** **Spend by model** (top 12 models with tokens, chat counts, and percentage share) and **Top chats by cost** (top 10 chats across all devices, including archived).

---

## Cloud sandboxes

On Team and self-hosted Cloud deployments, **Cloud** lets you run any GitHub-backed project in its own hosted Linux sandbox instead of on your laptop. Your laptop can close or go offline while the agent keeps working, and you can follow or steer the session from desktop or mobile.

### How a Cloud session works

1. **Opt-in setup:** Enable Cloud in **Settings → Cloud**, install the Cielon GitHub App on the repositories you want Cloud to reach, and connect provider credentials **for Cloud** under **Settings → Providers** (with **Cloud** selected in the device switcher).
2. **Start a Cloud session:** Pick **Cloud** in the composer's device menu on any project whose `origin` remote maps to an accessible GitHub repository, select the branch, and choose an agent configured for Cloud.
3. **Dedicated machine per session:** Edge provisions an isolated sandbox running a standard headless `cielon-engine`, clones the selected branch with a short-lived (1-hour) GitHub App installation token, and drains your prompt. Side chats spawned by the agent run inside the same sandbox on the same files.
4. **Sleep & wake:** Idle sandboxes automatically sleep (default after 20 minutes of inactivity) and wake automatically the next time you send a message.
5. **Isolated credential vault (`cielon-vault`):** Your provider refresh tokens and API keys stay encrypted (AES-256-GCM) inside the separate service-binding-only Vault Worker — Cloud sandboxes only receive short-lived access grants signed by their enrolled Ed25519 session device key.

### Personal Cloud vs. Org Cloud

- **Personal Cloud:** Uses your personal Cloud credits and personal Cloud provider connections. Promoting a teammate to **Driver** (or approving temporary control) automatically isolates the session (`reach = isolated`) from your other devices.
- **Org Cloud:** Uses pooled organization Cloud credits (subject to optional per-member monthly caps set by org admins) and Org Vault connections. Drivers on Org Cloud automatically receive full companion parity (files, diffs, terminals, previews, and agent control), and the session isolates from the creator's other devices.

### Cloud machine sizes & credit metering

**1 credit = 1 minute of a `small` machine.** When Cloud is enabled, **Settings → Usage** displays your credit balance, awake machines, daily usage chart (`7d`, `30d`, `This month`, `Last month`, `90d`), machine states (`Awake`, `Starting`, `Sleeping`, `Stopping`, `Error`, `Expired`), disk usage, and org member breakdown.

| Profile | vCPU | Memory | Disk | Credit multiplier |
| --- | ---: | ---: | ---: | ---: |
| **`small`** | 2 vCPU | 4 GiB | 52 GiB | `0.5×` |
| **`default`** | 4 vCPU | 8 GiB | 52 GiB | `1.0×` |
| **`large`** | 8 vCPU | 16 GiB | 112 GiB | `2.0×` |
| **`xlarge`** | 16 vCPU | 32 GiB | 252 GiB | `5.56×` |

---

## Cloud sandbox providers (Operators)

Cielon Edge runs behind a provider-neutral sandbox interface (`SANDBOX_PROVIDER`) supporting three production backends:

| Provider (`SANDBOX_PROVIDER`) | How it runs | Highlights |
| --- | --- | --- |
| **`boat`** *(default)* | Managed Boat.dev sandboxes | Fastest setup; requires only `BOAT_API_KEY`. |
| **`gcp`** | Shielded GCE VMs in a private VPC | Zero public IPs, outbound Cloud NAT (with EIM for WebRTC P2P terminals), pre-baked `cielon-cloud-base` image, ACPI S3 RAM suspend/resume (2–5s wake), optional `CloudPool` warm standby pool, and regional GCS git bundle mirror. |
| **`gcp-microvm`** | Firecracker KVM microVMs via `cielon-microvm-host` | Dedicated GCP KVM host (`n2-standard-16` nested virt or `c3-standard-192-metal` bare metal) + NVMe LVM thinpool O(1) snapshots, full Firecracker memory snapshot suspend/resume, MMDS v2 bootstrap, strict `nftables` isolation, reached privately over Cloudflare Workers VPC or Tunnel. |

See **[Self-Hosting Edge & Cloud](self-hosting.md)** for full GCP and Firecracker microVM deployment instructions.
