# Cielon Live Studio Split & Multiplayer

**No separate Team page and no chore inbox — make Cielon’s existing split panes feel like a live team studio.** Keep your own coding session beside teammates’ live previews, streaming diffs, and agent chats in one luminous Cielon Liquid workspace.

[Open Live Studio study](./cielon-workspace-concepts.html#studio) · [Project map](./cielon-workspace-concepts.html#map) · [Compare](./cielon-workspace-concepts.html#compare)

## In scope

- Turn Cielon’s real multi-pane split canvas ([split.luau](../../apps/zgx/ui/screens/shell/split.luau)) into an ambient **Live Studio** (`1 + 2 Split`, `2 × 2 Studio`, and 1-click **Zoom** into full in-session pairing) instead of adding a separate Team lobby or approval inbox.
- Match Cielon’s real visual system: [Cielon Liquid](../../apps/zgx/ui/templates/cielon-liquid/ds/liquid.luau) (`Crystal`, `Frosted`, `Smoked`, `Solid`, plus `Twilight sky` using `glass-sky.webp` and neutral `Glass only` desktop blur), [zeron-dark.json](../../apps/zgx/ui/ds/themes/zeron-dark.json), [zeron-light.json](../../apps/zgx/ui/ds/themes/zeron-light.json), and generative wave avatars ([avatar.luau](../../apps/zgx/ui/ds/avatar.luau)).
- Keep in-session multiplayer lightweight and spatial: per-pane lenses (`Preview | Diff | Chat`), click-to-Point across panes ([pointer_overlay.luau](../../apps/zgx/ui/screens/chat/pointer_overlay.luau)), 1-click Follow ([follow.luau](../../apps/zgx/ui/screens/chat/follow.luau)), and an ambient **Open door** toggle on your own session.
- **Implemented (Slice 1 — solo & shared multi-chat Studio Split in `apps/zgx/ui/`):**
  - 1-click **Open in split** on single chats, multi-selected chats (`Open {n} chats in split`), project menus (`Open active chats in split`), shared sidebar rows (context menu + drag-to-split), and Command Palette (`⌘K` alternate action).
  - Instant layout presets (**`1 + 2 Studio`**, **`2 × 2 Grid`**, **`Side by side`**) via the titlebar Split Layout menu, split tab context menus, and `View` / `⌘K` commands.
  - Smooth tmux-style **Pane Zoom (`⤢`)** on any split pane (via pane header, titlebar menu, or `Zoom split pane`), with **`Escape`** or titlebar **Restore split** restoring the exact split layout while keeping drafts intact.
- **Implemented (Slice 2 — per-pane `Chat | Files | Preview` lenses inside split panes):**
  - Compact 28px split pane headers in [page.luau](../../apps/zgx/ui/screens/shell/page.luau) with drag-to-rearrange handle, live status dot, chat title, per-pane **`Chat | Files | Preview`** segmented lens toggle, Zoom, and Close.
  - Independent `Files.Tab` (`split-files-{id}`) and `Browser.Browser` (`split:{id}`, seeding from existing session browser tabs or detected live preview URLs) mounted directly per split pane without stealing composer focus from another active pane.
  - Automatic floating-composer hiding in [composer.luau](../../apps/zgx/ui/screens/chat/composer.luau) whenever the focused split pane is on `Files` or `Preview`, with `Focus composer` (`⌘L`) flipping back to `Chat` and restoring drafts intact, plus lens commands in [title_bar.luau](../../apps/zgx/ui/screens/shell/title_bar.luau) and [keys.luau](../../apps/zgx/ui/screens/shell/keys.luau).
- **Implemented (Slice 3 — multi-pane live presence, 1-click Follow, and ambient Open door):**
  - Bounded multi-pane `WatchChatPresence` subscriptions (`multiplayer.pane_presence` + `multiplayer.watch_pane_presence`, capped at 6 mounted split panes, org-isolated and revocation-purged) in [multiplayer.rs](../../apps/zgx/src/multiplayer.rs) and [multiplayer.luau](../../apps/zgx/ui/account/multiplayer.luau).
  - Live presence avatars, 1-click **Follow** (single teammate instant follow; multi-teammate picker popover), and unfocused split-pane Follow/Pointer continuity in [follow.luau](../../apps/zgx/ui/screens/chat/follow.luau), [page.luau](../../apps/zgx/ui/screens/shell/page.luau), and [lane_tab.luau](../../apps/zgx/ui/screens/chat/lane_tab.luau) so you can watch a teammate move in Pane 2 without losing focus or drafts in Pane 1.
  - Ephemeral **Open door** presence signal wired end-to-end (`openDoor?: boolean` across [share-types.ts](../../edge/src/share-types.ts), [chat-room.ts](../../edge/src/chat-room.ts), [entities.rs](../../crates/proto/src/entities.rs), [chat_client.rs](../../crates/sync/src/chat_client.rs), [doc_host.rs](../../crates/engine/src/doc_host.rs), [rpc.rs](../../crates/engine/src/rpc.rs), and [multiplayer.rs](../../apps/zgx/src/multiplayer.rs)), toggled with 1 click in [share_controls.luau](../../apps/zgx/ui/screens/chat/share_controls.luau) and surfaced with a soft **Open door** badge + 1-click **Open in split** button on shared sidebar rows in [shared_section.luau](../../apps/zgx/ui/screens/shell/shared_section.luau).
- **Implemented (Slice 4 — Live Typing & Opt-In Live Draft Preview):**
  - Ephemeral `typingDraft?: string` wired end-to-end across [share-types.ts](../../edge/src/share-types.ts), [chat-room.ts](../../edge/src/chat-room.ts), [entities.rs](../../crates/proto/src/entities.rs), [chat_client.rs](../../crates/sync/src/chat_client.rs), [doc_host.rs](../../crates/engine/src/doc_host.rs), [rpc.rs](../../crates/engine/src/rpc.rs), [multiplayer.rs](../../apps/zgx/src/multiplayer.rs), and [multiplayer.luau](../../apps/zgx/ui/account/multiplayer.luau) — sanitized, capped at 240 chars, never persisted to chat history, never re-announced stale on reconnect, and cleared automatically whenever `state != "typing"`, cleared, paused, sent, idle (4s), or leaving the chat.
  - Privacy-first [typing.luau](../../apps/zgx/ui/screens/chat/typing.luau): composers ([composer.luau](../../apps/zgx/ui/screens/chat/composer.luau) and [lane_tab.luau](../../apps/zgx/ui/screens/chat/lane_tab.luau)) emit `state = "typing"` in shared chats without leaking draft text by default; live keystrokes (throttled ~120ms) stream only when **Share draft** is toggled on (`#composer-share-draft-toggle` or `#share-draft-btn` in [share_controls.luau](../../apps/zgx/ui/screens/chat/share_controls.luau)) or while **Open door** is active (with 1-click pause anytime).
  - Frosted live-draft pill (`#live-typing-pill-{cid}`) floats right above the composer in both single-pane and unfocused split panes ([dock.luau](../../apps/zgx/ui/screens/chat/dock.luau), [composer.luau](../../apps/zgx/ui/screens/chat/composer.luau), [lane_tab.luau](../../apps/zgx/ui/screens/chat/lane_tab.luau)), paired with a subtle pulsing typing indicator (`#split-typing-{id}`) in split pane headers ([page.luau](../../apps/zgx/ui/screens/shell/page.luau)).

## Chosen direction: Live Studio Split (no separate Team page)

Earlier iterations explored a standalone Team Command Center lobby and a Team Inbox triage queue. Both created extra chrome and administrative chores. **Cielon already supports placing shared sessions inside split panes** ([split.luau:281](../../apps/zgx/ui/screens/shell/split.luau#L281))—so the cleanest, most alive team workspace is your existing split canvas:

- **1 + 2 Split & 2 × 2 Studio Wall.** Work in your own session on the left (`Payment tests`, draft preserved) while glancing at Sam’s live running preview (`Receipt preview` on `:3000`) and Jules’s live streaming diff (`Retry policy`, `Driver` on Org Cloud) beside you—or switch to **2 × 2 Studio** to see four live Liquid glass panes side by side with the sidebar collapsed (`⌘B`).
- **Per-pane Lens Switcher (`Preview` | `Diff` | `Chat`).** Flip any split pane directly between its live preview, live diff, and chat thread without needing a separate companion panel open for every pane.
- **Spatial Point & Follow across panes.** Click directly on `pay_042` in Sam’s preview tile (or line 42 in Jules’s diff) to drop a live pointer without taking control or prompting their agent. Click **Follow** on Sam’s pane header so that single tile tracks him if he moves from the receipt to `checkout.ts`, while your own pane stays untouched.
- **1-click Zoom & `Escape` back to Split.** Click `⤢` on any tile to zoom into full in-session pairing (Chat + Live Preview/Diff side by side); press `Escape` to detach Follow, clear Point, and return straight to your split wall.
- **Ambient “Open door” instead of tickets.** Toggle **Open door** right on your session header to let teammates know they’re welcome to pull your session into their split—no forms, no inbox chores.

### What exists today vs. what real implementation needs

1. **Already built:** Split trees of up to 6 panes including shared sessions ([split.luau](../../apps/zgx/ui/screens/shell/split.luau#L281)), real-time `Follow` viewport sync ([follow.luau](../../apps/zgx/ui/screens/chat/follow.luau)), artifact-normalized `PointerOverlay` ([pointer_overlay.luau](../../apps/zgx/ui/screens/chat/pointer_overlay.luau)), live tunneled previews ([previews.luau](../../apps/zgx/ui/screens/panel/previews.luau)), and Cielon Liquid glass ([liquid.luau](../../apps/zgx/ui/templates/cielon-liquid/ds/liquid.luau)).
2. **New capability 1 — Multi-pane active subscriptions:** Today [multiplayer.luau](../../apps/zgx/ui/account/multiplayer.luau#L1193-L1212) tracks live presence and transcript streams for one active chat at a time. Live Studio requires scoping subscriptions to the **currently mounted split panes** (at most 4–6 visible panes, keeping privacy and bandwidth strictly bounded to what you actively placed in your split).
3. **New capability 2 — Per-pane Lens (`Chat | Preview | Diff`):** Allow any leaf pane in [page.luau](../../apps/zgx/ui/screens/shell/page.luau) to display its session’s live preview or live diff directly inside the split slot rather than only inside the window-level right Companion Panel.
4. **New capability 3 — Ephemeral “Open door” presence signal:** A lightweight session toggle (opt-in, clears automatically when closed or frozen) that highlights welcoming sessions in teammates’ sidebars without turning collaboration into a notification queue.

### What exists and what would change

**Before joining.** Start with the [shared chat list](../../apps/zgx/ui/screens/shell/shared_section.luau#L86-L153) and known [share details](../../apps/zgx/ui/account/multiplayer.luau#L18-L41) such as title, role, branch and frozen state. The desktop [presence feed](../../apps/zgx/ui/account/multiplayer.luau#L1193-L1212) covers one chat at a time. It can return an empty list for a different chat even while two teammates are there. Leave the headcount out and show **Live status unknown** when needed.

**Invitations.** The [Inbox](../../apps/zgx/ui/screens/shell/inbox.luau#L16) handles mentions and [requests to review a note](../../apps/zgx/ui/screens/panel/team_notes.luau#L833-L853). A live invitation needs its own way to reach eligible teammates, expire or be cancelled. Show what the person offered and when. A recent message or a running agent gives no indication that the owner welcomes company. Showing all active chats would also require a reliable way to check presence across chats.

**Opening the chat.** Browsing Team should leave Maya’s presence unchanged. Opening a shared chat [shows other participants that Maya is viewing it](../../apps/zgx/ui/screens/chat/share_controls.luau#L247-L281). Explain this beside the button. Confirm Sam is still present before offering **Follow Sam**. If Sam has left, Maya can still read the request and leave a Team Note while she has access and the chat is active.

**Working together.** Cielon already supports [Follow and Point](../guides/multiplayer.md) and [stopping Follow with Escape or a local scroll](../../apps/zgx/ui/screens/chat/follow.luau#L652-L703). The new part is linking a request to a saved place and offering a return trip after the two people inspect different things. Try reusing the anchors that Team Notes already uses for messages, diffs and previews.

**Access and interruptions.** Keep private chats out of Team. Recheck access when opening an invitation. Maya joins with her existing Viewer role. Following and pointing leave agent control with Sam. [Eligible viewers](../../apps/zgx/ui/screens/chat/control_grants.luau#L222-L233) can separately [request control from the owner](../guides/multiplayer.md#consented-request-control). If the target has changed, explain that and offer the permitted chat instead of pointing to the wrong revision.

**Trial checks.** Use **End request** to see the invitation disappear while the chat remains accessible. A frozen chat should stay read-only. Revoking access should remove the entire entry. In a future trial with two clients, have Sam switch chats between the invitation and Maya’s arrival. Check that the overview never labels an unobserved chat empty and that Maya cannot follow a stale location. The local mockup uses sample activity and simulates the request ending.

## Proposed roadmap

Test the first two ideas together. The other studies offer ways to extend the team workflow if the trial uncovers a need.

| Priority | Experiment | What would make it worth keeping |
| --- | --- | --- |
| 1 | **Team command center** · Find a request among shared chats. | Maya can tell who needs help, what they asked and which chats welcome company without opening each one. |
| 2 | **Live session** · Join at the saved spot and follow a teammate. | Maya can find the payment, follow Sam to the change and return to her draft. Both people know who controls the agent. |
| 3 | **Project map** · Show waits between visible chats. | Explain why the release is paused and open the dependency faster than with a list of requests. |
| 4 | **Focus** · Jump to a pending request and highlight failed attempts. | With six chats, find both requests the current person can answer. Keep owner approvals off a viewer’s list. |
| 5 | **Team review** · Find unresolved notes with a reply. | After clearing Catch Up, locate the response and see what is still untested. Reading it leaves the note open. |
| 6 | **Compare** · Check two anonymous patches against the same case. | Identify which patch fails after a restart and recognize an outdated result. Keep identities hidden and votes separate. |

## Four supporting studies

The [shared session example](../../README.md#how-a-shared-session-works) asks whether a retry could charge a customer twice. The study uses fictional data to make that question concrete. The findings come from the source and documentation. Usability in the live app is still untested.

### Team review

**Try it.** In the [team sketch](./cielon-workspace-concepts.html#review), play Maya. Select Mark caught up, Open with reply and See result. Sam asked the agent to retry after a lost response. It kept the app running. A restart still needs testing.

**Separate reading from resolving.** [Catch Up](../../apps/zgx/ui/screens/chat/catch_up.luau#L522-L589) shows new results. Add **Open with reply** to the [Team Notes filters](../../apps/zgx/ui/screens/panel/team_notes.luau#L1437-L1469). Include visible, unresolved notes in this chat with a linked agent result. Keep them discoverable after the update has been read and even before anyone resolves a note.

**Show the history.** Use the [linked request and reply](../../apps/zgx/ui/screens/chat/thread_comments.luau#L1620-L1730) so the reader can check what the agent was asked. [Editing or reopening a note](../../edge/src/chat-room.ts#L2805-L2855) can retain an earlier result. A [new review request clears that result](../../edge/src/chat-room.ts#L2852-L2917). The review timestamp can refer to the request. Use the reply itself to check its age or label the timing unknown.

**Respect existing roles.** In an active shared chat, the [author, owner or driver](../../apps/zgx/ui/screens/chat/thread_comments.luau#L534-L550) can resolve or reopen the note. Keep frozen sessions read-only. A viewer can flag a concern. The owner or driver chooses what to send through [Review in composer](../guides/multiplayer.md).

#### Extending review to several chats

Maya can have **zero unread notifications and one open review**. The [Personal Inbox](../../edge/src/share-types.ts#L205-L206) has no notification type for an agent result. [Review requests](../../edge/src/org-room.ts#L3488-L3523) reach eligible owners and drivers. Reading one [updates the notification](../../edge/src/org-room.ts#L4369-L4382) independently of the note.

The desktop currently [loads notes for the active chat](../../apps/zgx/ui/account/multiplayer.luau#L1218-L1236). For a broader trial, let a person choose shared chats and [refresh the notes in each](../../edge/src/chat-room.ts#L2398-L2410). Show which chats were checked and which are unavailable. Remove entries when [access is revoked](../../apps/zgx/src/multiplayer.rs#L2312-L2335). Only label work as assigned to someone after a person explicitly takes it.

**Trial check.** Read every notification. Confirm that Maya can still find the open note. Start another review and verify that the old reply drops out of the filter. Disconnect one chat and check that the list shows incomplete coverage. Remove access and check that its details disappear.

### Focus

**Try it.** Edit the draft in Payment tests. Use Next request twice, then return to Payment tests and expand the activity row.

- **Next request.** [Activity](../../apps/zgx/ui/screens/shell/activity.luau) sorts returning chats by recency. [Next session](../../apps/zgx/ui/screens/shell/init.luau#L155-L168) steps through sidebar order. Try a command that visits just the pending questions and approvals this person can answer. An optional count makes it visible.
- **Failed attempts.** The [summary](../../apps/zgx/ui/ds/activity.luau#L120-L140) puts the count last, where the [row can fade](../../apps/zgx/ui/ds/activity.luau#L1331-L1382). Place a symbol and count near the arrow. Keep the row height and show the final outcome separately.

A test run in progress should never count as a question. Check for duplicate [subagent requests](../../apps/zgx/ui/screens/shell/sidebar_status.luau), [owner permissions](../../apps/zgx/ui/screens/shell/inbox.luau#L124-L145), unavailable sessions and changes in order while navigating. Opening a request leaves it unanswered.

### Project map

**Try it.** Select Receipt preview, open the chat and return to the map. Under Shared files, switch between Separate worktrees and Shared folder. Press Escape to return to the original chat.

**Start with real waits and decisions.** Show how long each task has been waiting and link to a visible chat only when the engine [records a wait for that chat](../../crates/proto/src/entities.rs#L555-L601). A chat can launch another agent and keep working. A process such as a test can block progress without a chat to open.

**Keep the overview temporary.** Leave the [split layout](../../apps/zgx/ui/screens/shell/split.luau) in place. Check that leaving the map restores the draft, reading position and keyboard focus. If a pane closes or access changes, return to an available pane and omit restricted details.

**Test shared files separately.** Use the [device and Git directory](../../crates/engine/src/repos.rs#L395-L432) to tell the following cases apart.

| What Cielon knows | What the map could show |
| --- | --- |
| Two chats use one folder. A person may have edited it too. | Group the chats. A [change since the turn began](../../crates/engine/src/diff_sync.rs#L1729-L1759) is visible to both. Its author is unknown. |
| Two worktrees show changes to the same path. | Flag the path for review. The edits could affect different lines. |
| Both chats contain [recorded edits](../../apps/zgx/ui/screens/chat/proposals.luau#L334-L365) to that file. | Link each report to its source so someone can inspect the actual changes. |
| A snapshot is missing, stale or incomplete. | Show that the comparison is unavailable. An empty list could wrongly suggest the work is independent. |

### Compare

**Try it.** Both approaches pass Lost response. Choose App restart, then Simulate an edit to B. The second result becomes out of date.

[Blind Comparison](../../apps/zgx/ui/screens/chat/comparison.luau#L167-L226) already runs two Codex models in [temporary copies of the same commit](../../crates/engine/src/blind_comparison.rs#L235-L267). The engine [saves test outcomes before it captures the final patches](../../crates/engine/src/blind_comparison.rs#L491-L535). A passing result may cover an earlier edit or a different test.

**Check the final code.** Try the same user-selected test on both final patches under equivalent conditions. Link each outcome to the check, environment, base and exact patch. Later runs would need to recreate the temporary copies. Mark missing, incomplete or outdated results explicitly.

**Keep comparisons private.** Today [only the local owner can access the record](../../crates/engine/src/blind_comparison.rs#L163-L188) through a [local call](../../crates/engine/src/rpc.rs#L6448-L6461). Preserve the [identity reveal after voting](../../crates/engine/src/blind_comparison.rs#L110-L143). If team sharing becomes a priority, explore a separate preview after voting where the owner picks what to share. Exclude raw logs and prompts by default. Sharing and applying a patch would each require a separate choice.

## Visual details to test

- In each layout, check whether people can identify the teammate, request, saved location and role. Reserve the strongest action for joining or opening that chat.
- In the live session, give the shared preview or diff most of the space. Keep the question, who controls the agent and the option to follow visible beside it. On narrow screens, stack the two areas.
- Put the original team note next to the part of the preview it refers to. Show the person’s request and the agent’s reply together, with names and times. Keep the action to resolve the note separate.
- Keep the chat quiet. Use the existing Geist typeface, restrained dividers and a single accent for the selected item. Use both text and symbols for status.
- Check whether the gallery thumbnails help someone find the right chat and whether the glass keeps names and requests readable against a bright sky.
- Keep the design compatible with [opaque surfaces and Liquid](../guides/customization.md). Respect reduced motion and transparency. A static line should convey the same relationship as a moving one.
- Try the same task in a small split pane and a wide window. Watch for unreadable labels, lost keyboard focus and drafts that disappear when changing views.

## What could distinguish Cielon

[VS Code’s Agents window](https://code.visualstudio.com/docs/agents/run/agents-window) already organizes parallel sessions and supports inbox review. [Cursor’s 3.0 release notes](https://cursor.com/changelog/3-0) describe comparing runs across isolated worktrees. A useful test for Cielon is whether someone can trace a blocked task to a decision and tell which behavior a particular patch has demonstrated.

Two further ideas are worth exploring if that proves valuable.

- **Before and after in Team Notes.** Pair a [preview annotation](../guides/workspace.md) with a second capture at the same window size. Let a reviewer slide between them and flag a change in size or revision before sharing.
- **Resume on another device.** Open the exact question or review note on a paired phone. Preserve owner restrictions and show whether the result changed while the device was away.

## Open questions

- Where should the chosen visual treatment apply beyond Team and live sessions, if anywhere? Consider solo chats and the rest of the desktop app separately.
- When should Join live appear in Team? Consider explicit requests, invitations to pair and any active shared chat.
- How far should working together live go? The mockup explores pointing and following. Taking turns driving the agent and simultaneous editing would change the scope.
- Should the overview remain an optional view or become the first screen when returning to a project?
- Which platforms should the first trial cover?
