# Teams without sign-in

Proposal for Cielon desktop · 16 December 2026

**Recommendation.** Track membership separately in each team. Let the app prove membership with a device key whenever it reconnects. Use invitations to enroll new members and separate permissions to share work.

## The experience

Maya and Sam both chose **Skip sign-in**. Maya creates **Checkout**, enters the name she wants her team to see and sends Sam an invitation. Sam opens Cielon, pastes the invite, and enters a display name. Maya approves the request. Tomorrow, both reopen Cielon and see Checkout again. Neither needs an email address, a WorkOS organization, or a Cielon login.

Maya has 40 local chats. **Joining Checkout exposes zero of them.** When she chooses **Share with Checkout** on one thread, she can review exactly what Sam will see. Sam can leave a Team Note. Maya still decides what reaches her agent.

This proposal assumes a Cielon-operated or team-hosted copy of the existing edge service is acceptable. It covers creating a team and inviting people first. Sharing a selected local chat is a separate delivery step. Existing WorkOS organizations keep their current rules.

## What identifies a member?

Give each member a stable, random ID within one team. Give each of their authorized devices its own key pair for that team. The server stores the public key and checks that the device can sign a fresh challenge. The private key stays on the device. A member can change their display name or replace their device while keeping the same authorship and permissions.

| Question | Where the answer lives |
| --- | --- |
| Which teams should appear on this computer? | A local index of server, team ID, member ID and key reference, partitioned by local profile |
| Who is Sam in Checkout? | Checkout's roster entry, with a member ID, display name, role and status |
| Is this an authorized device for Sam? | An active public key linked to that member, plus proof of possession |
| Can Sam read this thread? | Active membership and a separate grant for this share |
| Who wrote a note last month? | The member ID stamped by the server when it accepted the note |

Generate the first key when someone explicitly creates or joins a team. The same installation uses unrelated keys and member IDs in two teams. No server-wide user record, email lookup, hardware fingerprint or transmission of the local profile UUID is needed. This limits correlation through identifiers. A server can still observe network metadata and any content sent to it.

**The tradeoff is recovery.** A fresh install cannot discover every team by email. A key proves continuity of a device credential. It cannot verify someone's real-world name. Make both facts clear before a creator relies on a team.

## Why this approach

| Option | Benefit | Cost or limitation |
| --- | --- | --- |
| Trust a local profile UUID or device ID | Already present | Anyone presenting the same identifier would be indistinguishable from the member. |
| Use a permanent secret link for the team | Very easy to distribute | Copies confer the same access. Removing one reader and attributing notes become unreliable. |
| Create a silent global account per install | Simple list of teams from the server | Creates a cross-team identity and still requires a recovery design. |
| **Use a roster and per-team device keys** | Individual removal, attribution and no signup | Requires local key storage, invitations and explicit device replacement. |
| Run everything peer to peer | No central roster service | Offline invitations, consistent removals, history availability and connectivity become new infrastructure projects. |

The existing edge already runs durable rooms. Start there. Support the same protocol on a self-hosted edge. Distinguish teams by **server origin and team ID**. A link must never silently change the configured server or send existing credentials to another host.

## The first release

1. **Create.** Show Teams in the signed-out shell. Ask for team name and display name. Create the team, first admin and first device together. Offer a one-time recovery code and recommend adding a second admin. The local workspace stays open.
2. **Invite.** An admin chooses **Copy invitation** and sends it through a channel they trust. Each invite is for one member, expires after 24 hours by default and can be cancelled. Start with a paste field in **Join team** so a new install can always use it. Add direct opening through the existing Cielon URL handler.
3. **Join.** Preview the server, team and inviter. Only **Request to join** reserves the invitation. Bind the pending request to the applicant's new public key. Show both sides the same short verification code derived from that request. The admin can check it with Sam over a known channel before approval. Anyone with a forwarded invite can request access. They cannot read the roster or any chats while waiting. Rejection permanently closes the invite. Issue a new one if needed.
4. **Return.** The app reads the local team index and proves possession silently. If offline, show the team as offline and keep local work usable. If the key is missing, offer recovery or a fresh invitation. Never match by display name.
5. **Manage.** Admins invite, approve, rename the team, change roles and remove members. Members can leave. Prevent the last admin from leaving or demoting themselves until another admin exists or they explicitly delete the team. Require fresh proof and a clear confirmation for deletion or changes to admins.

### Device loss and removal

- A member with an existing device can approve a new device after checking a pairing code. The new device gets a fresh key. Team pairing confers no remote access to the original computer.
- A member who has lost all devices can use a saved, high-entropy, single-use recovery code for that team. Store only its digest on the server. Require proof of the new key, rotate the code, invalidate old keys and sessions, and notify the team. Recovery works only for an active membership.
- Without a code or an authorized device, an admin can remove the old membership and invite the person anew. Give them a new member ID and require new chat grants. Preserve the original authorship of old notes. If the last admin loses every recovery method, there is no automatic ownership reset. Explain this when issuing the code.
- Removing a member disables their keys, recovery, sessions and pending invitations they issued. End their open connections and revoke chat grants. A later invite cannot revive their former permissions. Distinguish **Remove this device** from **Remove member**.

The initial internal demo can use one device per member. Recovery, last-admin protection and revocation are release criteria before real teams depend on it. Include the server and team locator in the recovery kit so someone with an empty local index knows where to restore access. Treat that kit like a password.

## Where this fits in Cielon

### Keep the existing sign-in boundary

- [Organization routes](../../edge/src/auth-routes.ts) use WorkOS for creation, membership and email invitations. [Organization access](../../edge/src/org-access.ts) consults WorkOS when configured. Dropping the API key does not supply a replacement for these operations.
- [Edge authentication](../../edge/src/auth.ts) accepts caller-supplied identities in development. [Engine auth](../../crates/engine/src/auth.rs) constructs a development identity when the WorkOS client ID is absent. [Startup](../../crates/engine/src/lib.rs) then selects `Development`. Keep development mode explicit. A production build with Teams enabled and no WorkOS configuration needs to start signed out in `Local`.
- [Engine profiles](../../crates/engine/src/profile.rs) separate local data from synced stores. [OrgSync](../../crates/engine/src/org_sync.rs) follows the signed-in organization, and [share controls](../../apps/zgx/ui/screens/chat/share_controls.luau) use account state for membership and presence. Introduce a separate Teams client and a UI context with server, team, member, role, capabilities and connection state. Leave `AuthState`, `session.json`, the engine's workspace scope and existing organization switcher alone.
- [Desktop endpoints](../../apps/zgx/src/auth.rs) default to Zeron hosts. Explicitly configure the Cielon Teams endpoint in both development and packaged builds. Keep the feature off until that endpoint is configured. No invitation, key or chat should be sent to an upstream default.

### Give each team one authority

Add a narrow `/teams/v1` handler in [the edge router](../../edge/src/index.ts) and one SQLite-backed `TeamRoom` Durable Object per team. This is a new binding on the same edge service. It keeps invite redemption, role changes and revocation atomic within one team. It also avoids turning an unverified team member into a general `Verified.kind = "user"` accepted by account, registry, device, cloud or vault routes.

The existing [OrgRoom](../../edge/src/org-room.ts) includes WorkOS membership repair, account offboarding and permissive membership fallbacks when directory state is missing. Keep those behaviors outside the new path. Reuse share types, role checks where applicable and the existing Viewer and Team Notes presentation. If team membership is unknown or unavailable, deny access.

| State in one room | Essential data |
| --- | --- |
| Team | Server-generated ID, name, status, creation time |
| Members | Random member ID, display name, role, status, recovery digest, membership version |
| Devices | Credential ID, member ID, public key, label, revocation time |
| Invites and requests | Secret digest, issuer, expiry, state, applicant key, approval outcome |
| Challenges and sessions | Digest or nonce, purpose, key binding, expiry, use or revocation state |
| Shares and grants, added later | Share ID, owner, selected member IDs, revision, state, published text and notes |

Use a separate random ID for every team, member and share. A lost creation response must be retryable with the original key and creation request ID. One way is to issue a short-lived signed creation ticket containing the reserved team ID and public key before the first room write. Persist the pending local record before submitting. Retrying the ticket can only return the original result.

### Protocol and safeguards

1. **Enrollment and renewal.** Reuse the Ed25519 primitives in [the Rust runner](../../crates/engine/src/runner.rs) and [the edge verifier](../../edge/src/cloud/crypto.ts) with separate keys and a Teams-specific message format. Sign a canonical challenge binding purpose, server origin, team or create ticket, key, request digest, random nonce and expiry. Verify and consume it once. Use an OS credential store for private keys. Fail visibly if secure storage is unavailable. [NIST describes challenge-based proof of possession](https://pages.nist.gov/800-63-4/sp800-63b/authenticators/).
2. **Invitations.** Use a random 256-bit secret. Send it only to the configured HTTPS endpoint in a request body. Store its digest, never log the secret and never redeem on link preview. Commit the transition from unused to pending in one transaction. A retry by the same key resumes that request. A competing key loses. Approval rechecks expiry, issuer, applicant and admin status before creating the membership. [OWASP's single-use token guidance](https://cheatsheetseries.owasp.org/cheatsheets/Forgot_Password_Cheat_Sheet.html) informs this design.
3. **Access.** Return a short-lived opaque session, scoped to one team and device, held in memory. Accept it only under the Teams routes in a dedicated authorization scheme. Check current member, key, session and resource permissions for each operation. Derive note authors and roles on the server. Never accept client-supplied admin or author fields. Close expired and revoked sockets and check grants before sending updates. See [OWASP authorization](https://cheatsheetseries.owasp.org/cheatsheets/Authorization_Cheat_Sheet.html) and [WebSocket guidance](https://cheatsheetseries.owasp.org/cheatsheets/WebSocket_Security_Cheat_Sheet.html).
4. **Abuse controls.** Limit creation and challenges before allocating rooms. Limit invite attempts by network and team. Cap pending requests, members, notes, retained data and update rates per team. Expire unused tickets and pending requests. Record membership and access changes without raw invite links, challenges, credentials or chat bodies. Key creation is cheap, so per-key quotas alone are insufficient.

For paste and direct opening, keep invite material out of shared UI state, analytics and error output. [The current link handler](../../apps/zgx/src/links.rs) logs unrecognized URLs and broadcasts ordinary navigation across windows. Intercept and redact invite URLs before either path, pass only a temporary handle to the join view, and support paste as a fallback. On systems that expose URL arguments, stick to paste.

### Client boundary

Keep key access, request signing and the team connection in a dedicated Rust module. Expose typed operations for the local desktop, such as `CreateTeam`, `RequestJoin`, `ReviewJoin`, `WatchTeam` and `RemoveMember`. Reject calls from agents, plugins and remote peers. Never expose a generic signing operation. The desktop should receive display data and available actions, with all access decisions checked again by the server. Key local caches by server, team and member. Hide them on profile change and discard events from a previous team selection.

## Sharing an existing local chat

Keep the general sync transport disabled in `Local`. Enabling it for the profile would also enable other workspace services. [Session publication](../session-publication.md) can republish historical operations, and [local import](../../crates/engine/src/local_import.rs) copies far more than the selected messages. Neither is a safe implementation of a previewed selection.

Begin with a **review copy**. The owner selects one local chat, previews the text and checks the recipients. **Everyone currently on the team** resolves to a fixed list of active member IDs at publication. Require reconfirmation if that list changed. Future members get no past shares automatically. An admin has no special right to read another member's chats.

Build the preview and upload from the same immutable, versioned payload. Start with visible user and assistant text from [message entries](../../crates/doc/src/schema.rs), using an explicit allowlist of [part types](../../crates/doc/src/parts.rs). Assign new message IDs. Omit system prompts, reasoning, tool payloads, paths from metadata, file contents from attachments, subagent links, approval requests, credentials, raw command history and agent resume state. Text itself can contain sensitive information. Let the user exclude messages and warn that the server and recipients can read exactly the submitted text. Never promise automated secret removal.

Use a fresh share ID and a local mapping to the source chat. Store the bounded copy and human-only notes in the team room for the pilot. The recipient opens a read-only view, with no local engine command channel. **Publish update** sends another reviewed revision. Later, **Share live** can send filtered changes while the owner is connected, with a persistent sharing indicator. Test ordering, reconnection and bandwidth before enabling live updates. Evaluate extracting the [ChatRoom](../../edge/src/chat-room.ts) comment and presence logic at this point. Avoid its general owner-claim and command routes for team credentials.

**Stop sharing** ends publication locally and revokes server access. Offline, label the server action pending until acknowledged. On confirmation, remove the published copy and notes, retain a tombstone to reject delayed writes, and drop viewer caches. Apply the same cleanup to shares owned by a departing member. Removing a viewer leaves their previous notes attributed to them. Revocation cannot recall copies someone has already saved. Deleting a team purges its shared content and credentials. Local originals survive every operation.

Exclude Driver control, remote files, approvals, cloud spending, vault access and personal device sync from this release. Keep WorkOS-managed chats outside this export path. Signing in later must never silently merge a team, transfer access or move local chats.

## Build order and proof

**1. Prove the roster with two signed-out desktops.** Add the Teams binding, route and local client behind an opt-in flag, with a dedicated test origin. Add Create, Join, Pending, Approve, Members and Remove in the desktop shell. Use two temporary data directories, no WorkOS API key, no saved session and no development bearer. Create a team, invite, approve, restart both apps and remove the second member while connected. Block all WorkOS network calls in this test. No registry, chat, file or device sync traffic should occur. This is the first useful demo and can ship independently of chat sharing once step 2 passes.

**2. Make membership durable.** Add admin succession, device replacement, recovery, team deletion, quotas, direct link handling and clear offline states. Exercise the following in [edge integration tests](../../edge/test/workerd), Rust and [desktop fixtures](../../apps/zgx/ui/tests).

- Race two keys against the same invitation. Exactly one can become pending. Scanners, cancelled invites, expired codes and duplicate approvals create no extra members.
- Change a name, copy a local UUID, replay a signed challenge and try the same credentials on another team or server. None of these transfers access.
- Remove a connected member. Check an existing socket, a new request with the old session, a queued write, a saved recovery code and an attempted reconnect. Reinvite the same display name and confirm the old grants remain gone.
- Lose the only admin device, redeem the recovery code once, then try the old device. Race two demotions and retain at least one admin. Verify pairing another device does not enable remote workspace access.
- With WorkOS enabled alongside Teams, run the existing organization and multiplayer suites. Reject Teams credentials on all unrelated routes and reject WorkOS, runner and development identities on Teams routes. Verify that invitations, recovery codes and session secrets never appear in logs.

**3. Prove selective sharing.** Add the preview, fixed audience, published copy, Team Notes and Stop sharing. Put distinct markers in a private chat, an excluded message, a tool output, a deleted edit and an included message. Inspect outbound payloads and server storage. Only the included marker may cross. Verify the note never reaches the agent, a later team member sees no historical copy, and removing access wins over an in-flight update.

**4. Pilot live viewing.** Measure room throughput and stored bytes with realistic transcripts before choosing to keep a single room or split out per-share storage. Reuse the existing transcript delta code only after filtering. Show the owner's connected state and last published revision. A network break must leave the original chat usable. Launch desktop first, then port the same membership protocol to mobile.

Roll out on a Cielon-controlled test deployment, then a small opt-in cohort. Track aggregate creation, join, reconnect and revocation outcomes. A server switch should stop new enrollment independently of revocation and deletion so current members can still retire their teams. No migration of WorkOS organizations or local stores is required.
