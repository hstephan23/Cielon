# Accountless Teams

Accountless Teams (native organizations) let you collaborate with teammates and sync across your own devices **without creating an account, email login, or WorkOS organization**. Every installation generates a local **Ed25519 cryptographic identity** and authenticates via signed challenges against `edge.cielon.dev` or any self-hosted Cielon Edge server.

Accountless Teams are built into **Cielon Community**, standard desktop builds, headless servers, and mobile clients.

---

## How cryptographic identity works

- **Local Ed25519 identity:** When you first create or join a team, Cielon generates a 32-byte Ed25519 root key and a per-device Ed25519 keypair stored in `{data_dir}/native-identity.json` (your display name lives in `native-profile.json`, and your team list in `teams.json`).
- **Deterministic ID:** Your identity ID has the format `cid_<26 base32 chars>` derived from your public key (`SHA-256("cielon-id:v1:" || root_pubkey)`). No email address or password is ever sent to a server.
- **Zero exposure of personal chats:** Joining or creating a team exposes **zero** of your **Personal (Local)** chats. Local sessions remain isolated in `{data_dir}/profiles/local/` unless you explicitly share/promote one.
- **Primary vs. Delegate devices:**
  - **Primary (`full`)** holds the root seed — it can pair additional devices, sync encrypted team bookmarks, export your recovery key, and revoke lost devices.
  - **Delegate (`delegate`)** holds only its own device key plus a root-signed delegation certificate (`DeviceDelegationCert`) — it can participate in teams normally without holding the root seed.

---

## Create a team

### In the desktop app

1. Click the organization switcher at the top of the sidebar (starts on **Personal (Local)**) and choose **Create organization…** — or click **Share** on any personal chat and choose **Create & share**.
2. Enter:
   - **Organization name** (1–80 characters)
   - **Server password** *(required when connecting to a password-gated Edge such as `https://edge.cielon.dev`; optional on open self-hosted servers)*
   - **Server URL (optional)** — leave blank for `https://edge.cielon.dev`, or enter your own self-hosted Edge URL (e.g., `https://edge.yourcompany.com`).
3. Confirm. Cielon creates the organization, enrolls this device as an Admin, and opens a dedicated per-org engine daemon.

### From the CLI

```sh
cielon team create "Checkout Team" \
  --edge https://edge.cielon.dev \
  --server-secret "$YOUR_EDGE_PASSWORD"
```

---

## Invite teammates & join a team

Joining an existing team via an invite link or code **never** requires the server creation password.

### Create an invite link (Admins)

- **Desktop:** Open **Settings → Members → Shareable invite links → Create invite link**. Choose **Role** (`Member` or `Admin`), optional **Max uses** (up to 1,000), and whether to **Require approval** before joining → **Generate link**.
- **CLI:**
  ```sh
  cielon team invite <org_id> --role member --max-uses 10 --expires-hours 168
  # Approval-gated invite that never expires:
  cielon team invite <org_id> --role member --require-approval --never-expires
  ```

Invite codes look like `CLN-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX` (120 bits of entropy, stored SHA-256-hashed on Edge) and can be shared either as raw codes or as deep links (`cielon://join?edge=...&code=CLN-...`). Admins can list and revoke active links anytime (`cielon team invites <org_id>`, `cielon team revoke-invite <org_id> <invite_id>`).

### Join with an invite

- **Desktop:** Open the sidebar switcher → **Join with invite code…** (or open a `cielon://join?...` link), paste the code or link, and click **Preview** to inspect the team name, member count, role, and server URL (custom servers display a clear notice). Enter your display name and click **Join team**.
- **CLI:**
  ```sh
  cielon team join "CLN-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX" --name "Maya"
  # Preview before joining:
  cielon team join "cielon://join?edge=..." --preview
  ```

### Approval-gated joins

When an invite requires approval, applicants wait until an Admin approves them under **Settings → Members → Pending join requests** (or via CLI: `cielon team requests <org_id>`, `cielon team approve <org_id> <request_id>`, `cielon team deny <org_id> <request_id>`). Pending applicants cannot read the team roster or any shared sessions.

---

## Promote a local chat to a team

You can start working privately in **Personal (Local)** mode and bring a thread into a team whenever you want a review:

1. Click **Share** on the personal chat.
2. In **Share personal chat to a team**, pick an existing team (**Move to team**) or create one inline (**Create & share**).
3. What happens depends on whether the agent is currently running:
   - **Idle chat:** Moves the chat into the team's workspace ready to share with Viewers.
   - **Turn currently running:** Keeps your active local turn undisturbed and shares a **snapshot copy** into the team.

---

## Recovery keys

Because there is no central password reset, back up your **Recovery Key** as soon as you create an identity you plan to rely on.

- **Format:** `CLN-REC-XXXX-...` (your 32-byte Ed25519 root seed + 2-byte SHA-256 checksum).
- **Export:** **Settings → Profile → Cielon Identity → Recovery Key → Export key…** (or `cielon identity recovery-key`). Store it in a password manager — treat it like a master password.
- **Restore on a fresh machine:** **Settings → Profile → Cielon Identity → Restore…** (or `cielon identity restore <CLN-REC-...>`).

> [!WARNING]
> **Store your Recovery Key safely.** Nobody — including the Edge operator — can recover an accountless Ed25519 identity if you lose every authorized device and do not have your `CLN-REC-...` recovery key.

---

## Zero-knowledge E2EE device pairing

Pair a second computer, Linux server, or phone without typing your recovery key. Pairing uses an ephemeral **X25519** key exchange + **HKDF-SHA256** + **AES-256-GCM** relayed through Edge so the server never sees plaintext keys or team bookmarks (sessions expire after 5 minutes).

1. **On an existing Primary device:** Open **Settings → Profile → Multi-Device Pairing → Pair a new device…** (or `cielon pair start`). You get an 8-character code (`XXXX-XXXX`) and a `cielon://pair?...` deep link.
2. **On the new device:** Open **Settings → Profile → Link this device…** (or `cielon pair join <CODE> --name "Work Laptop"`).
3. **Verify the 6-digit code (SAS):** Both devices independently derive the same 6-digit verification code (`XXX XXX`) from the pairing handshake. Confirm the digits match visually before approving.
4. **Approve:** On the existing device, optionally toggle **Trust as primary device** (grants full root seed; leave off for a `Delegate` device) and click **Approve device**. The new device automatically receives its delegation certificate, display name, and team list.

### Encrypted team bookmarks & device revocation

- **Encrypted Team Bookmarks:** Primary devices can sync their list of teams (`teams.json`) end-to-end encrypted (`AES-256-GCM` keyed from your root seed) via **Settings → Profile → Encrypted Team Bookmarks → Sync now** or `cielon pair sync-teams`.
- **Revoking a lost device:** From any Primary device, open **Settings → Profile**, locate the device, and click **Revoke** (or run `cielon identity devices` and `cielon identity revoke-device <device_id>`). Revocation is root-signed and immediately closes active sessions for that device.

---

## Multi-Edge routing & per-org daemons

A single Cielon installation (including Community) can belong to multiple teams hosted on **different Edge servers** at the same time — for example:

- **Personal (Local)** — completely offline on your machine
- **Team A** on `https://edge.cielon.dev`
- **Team B** on your company's self-hosted `https://edge.internal.example.com`

Switching organizations in the sidebar never kills running agents in another organization. Cielon spawns an isolated detached engine daemon per active organization (bound to an ephemeral loopback port, idle exit after 15 minutes when no turns, PTYs, or remote teammates are active), keeping SQLite stores, Loro docs, tokens, and Edge endpoints strictly separated under `{data_dir}/orgs/{org_id}/{user_id}/`.

Want to run your own server for accountless teams? See **[Self-Hosting Edge & Cloud](self-hosting.md)**.
