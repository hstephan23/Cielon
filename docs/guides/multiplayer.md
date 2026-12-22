# Multiplayer & Sharing

Cielon is designed so you can pull up a chair beside a teammate working with an AI coding agent — read the full thread, leave human-only comments, suggest fixes, or take temporary turns driving — without ever surrendering control of your computer or your agent approvals.

Every personal session starts **100% private** (even from organization admins) until you explicitly share it.

---

## Roles & the Viewer-first model

Shared sessions use three roles:

| Role | What they can see and do |
| --- | --- |
| **Owner** | Full control of the thread, host device, share roster, Driver grants, Freeze / Make private, and all local approval requests. |
| **Viewer** *(default)* | Read the complete transcript, inspect diffs/attachments/shared previews, write **Team Notes**, fork privately, and request temporary control. Cannot send prompts to the agent. |
| **Driver** | Everything a Viewer can do, plus send prompts to the coding agent in the shared thread (subject to host security rules below). |

### Viewer-first invitation rule

You always invite teammates — or the entire organization (`Org Viewers`) — as **Viewers** first. Promoting someone to **Driver** is a separate, deliberate step. Org admins can also control whether org-wide sharing is allowed (`Allow org-wide session sharing`) in **Settings → Organization**.

### Freezing & unsharing

- **Freeze:** Switches the shared session to read-only history and Team Notes, blocks new agent turns and proposals, and immediately terminates any active temporary control grants.
- **Make private:** Immediately revokes all guest access (fail-closed) and returns the thread to private ownership.

---

## Pre-send routing: Agent vs. Thread discussion vs. Team Notes

On any shared thread, the composer clearly labels where your message will go **before** you press Send:

- **Agent** (`Agent`, `Agent · Queue`, `Agent · Steer`, `Agent · Wait`) — Dispatched to the coding agent (available to Owners, Drivers, or Viewers with an active control grant).
- **Thread discussion** — When you `@mention` a teammate in the composer *without* `@cielon`, the message posts inline as a human discussion note without triggering an agent turn. *(Note: inline thread text may still appear in context on a future agent turn. Add `@cielon` to invoke the agent.)*
- **Team Note** — Lives in the **Team Notes** panel and inline comment cards, explicitly marked **Not visible to the coding agent**.

---

## Team Notes & "Review in composer"

**Team Notes** keep code-review conversations strictly between humans until you decide to act on them:

- **Rich anchors:** Anchor a note to a specific transcript message, a code range (`Code · path:lines`), a diff hunk (`Diff · path:lines`), or a live shared preview (`Preview · target`, with staleness detection if the file or preview revision changes).
- **`@mention` auto-invite:** If the Owner `@mentions` an organization teammate who does not yet have access, Cielon warns that sending will grant them **Viewer** access to the thread. Non-owners can prompt the Owner to invite them.
- **Review lifecycle:** Mark notes with **Notify for review**, filter by `All` / `Open` / `Resolved`, and **Resolve** or **Reopen** once addressed.
- **Review in composer:** Click **Review in composer** on any Team Note to copy it into your composer draft with a `Reviewing note from {name}` link chip. Rewrite or refine it into an agent instruction, optionally switch models or agents, and send — Cielon links the note directly to the **Reviewed prompt** and **Result**.

---

## Consented Request Control

Instead of making a teammate a permanent Driver, a Viewer can click **Request control** (optionally adding a short reason) to ask the Owner for temporary driving access in one of three scopes:

| Scope | How it works |
| --- | --- |
| **1 turn** | Allows exactly **one** approved agent prompt, then automatically reverts to Viewer. Never unlocks direct device, file, or terminal access. |
| **15 minutes** | Server-clock-enforced 15-minute driving window; automatically expires back to Viewer when the clock runs out. |
| **This session** | Stays active until the Owner clicks **Revoke** or the requester clicks **Release control**. |

### Safety & automatic revocation

- Only the **Owner** can **Approve** or **Decline** a control request. Either the **Owner** or the **Requester** can **Revoke** / **Release control** instantly.
- On a **Local** machine, approving requires both the org policy **Allow remote drivers on local devices** and explicit Owner confirmation that approvals remain owner-only.
- On a **Cloud** session, approving automatically isolates the session from the Owner's other devices (`Isolated` reach).
- Active grants automatically terminate if the session is frozen, org policy disables local drivers, the host changes, or a new grant supersedes it.

---

## Fork & Propose

When a teammate wants to explore an idea privately without disturbing the shared thread:

1. **Fork:** Click **Fork** on the session (or up to a specific message) to spin off a completely **private** copy into your own **Local project** (with optional branch + Git worktree) or **Cloud** sandbox (`Personal Cloud` / `Org Cloud`).
2. **Explore privately:** Run agents, edit files, and run tests in your private fork. Nothing is shared back automatically.
3. **Propose back:** Click **Propose back** to cherry-pick up to 20 diff items or change notes (up to 96 KB total; unsafe or out-of-workspace paths are automatically skipped), add a title, explanation, and optional test evidence, and preview the exact payload before posting.
4. **Review & Apply:** Proposals appear under **Team Notes → Proposals**. Cielon automatically detects if the source thread has moved ahead (**stale base**) or if files overlap (**conflict**), requiring explicit acknowledgment before an Owner or Driver can **Accept**, **Decline**, or stage into the composer to **Apply**.

---

## Catch me up, Follow, Point & Guest Origin Bar

- **Catch me up:** Generated **100% locally** from the loaded transcript and Team Notes — no AI model call and zero private notes leaked. Groups unseen activity since your last visit into **Decisions**, **Work done**, and **Questions still open** with deep links.
- **Follow & Point:** Click a teammate's presence badge to **Follow** their scroll, message, file, or preview view in real time (scroll or press `Esc` to detach), or use **Point** to highlight elements together on a shared live preview.
- **Personal Inbox:** Collects all `@mentions`, invites, review requests, proposals, pending approvals, and control requests across your organization in one view.
- **Guest Origin Bar:** For non-owner guests (Viewers, Drivers, or frozen sessions), Cielon hides the Owner's device/branch/worktree pickers and API cost estimate, displaying a clear origin pill (`From <Owner> · Local / Personal Cloud / Org Cloud`) alongside the live context ring.

---

## Local vs. Cloud security boundaries

Cielon enforces strict, server-backed security boundaries depending on where the shared session runs:

| Host type | AI account & billing | Direct guest file / terminal access | Tool & command approvals |
| --- | --- | --- | --- |
| **Local computer** | Runs on the Owner's machine using the Owner's AI account. Requires org policy `Allow remote drivers on local devices` + Owner confirmation. | **Always disabled** (server hard-enforces no direct peer file or terminal access for guests). | **Owner-only** (hard-enforced by Edge; guests can never answer approval prompts). |
| **Personal Cloud** | Runs in the creator's Cloud sandbox using the creator's credits & AI account. Automatically switches reach to **Isolated** when a Driver is added. | Configurable by Owner. | Configurable (`ownerOnlyApprovals`). |
| **Org Cloud** | Runs in an Org Cloud sandbox using organization credits (counted toward the creator's monthly cap). Automatically switches reach to **Isolated** when a Driver is added. | Enabled automatically for Drivers. | Configurable (`ownerOnlyApprovals`). |

> [!WARNING]
> On a **Local** session, even though direct file/terminal access is disabled and approval prompts stay Owner-only, prompts sent by a **Driver** still run the agent on your computer — including actions your agent is configured to run automatically without asking for approval. Keep teammates as **Viewers** (or grant **1 turn** control) whenever you want tighter review.

### Provider account-sharing rules

Individual consumer OAuth sessions for **Google Antigravity**, **OpenAI Codex**, and **Anthropic Claude Code** stay **owner-driven** in accordance with each provider's Terms of Service, which prohibit sharing an individual consumer account across multiple users.

On those sessions, teammates still have full **Viewer** access, **Team Notes**, **Catch me up**, **Follow & Point**, and **Fork & Propose** (running agents on their own subscription and machine). Shared **Driver** turns require API-key billing, enterprise authentication, or an **Org Cloud** sandbox:

- **Google Antigravity:** `GEMINI_API_KEY`, enterprise auth (`agent-platform` / `GOOGLE_CLOUD_PROJECT`), or **Org Cloud**.
- **OpenAI Codex:** `OPENAI_API_KEY` / `CODEX_API_KEY` (env or API-key login in `auth.json`), or **Org Cloud**.
- **Anthropic Claude Code:** `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN`, enterprise cloud auth (`CLAUDE_CODE_USE_BEDROCK`, `CLAUDE_CODE_USE_VERTEX`, `CLAUDE_CODE_USE_FOUNDRY`), or **Org Cloud**.
