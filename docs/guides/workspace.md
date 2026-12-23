# Workspace & Shortcuts

Cielon's desktop interface is built on **zgx** (a GPU-rendered Rust host running a hot-reloading Luau UI). Everything is organized around fast navigation across multiple repositories, simultaneous agent threads, and an integrated companion panel for files, Git, terminals, browser tabs, and live previews.

## Spaces & the Ribbon Horizon home

- **Spaces:** Each project in the sidebar is a **space** — a `(device, folder)` pair. In project view, Cielon automatically groups clones and Git worktrees of the same repository together using the repository's root commit identity (so renaming a folder or changing remote URL spellings does not split your project).
- **Ribbon Horizon home:** Opening a new chat presents a centered floating composer framed by twin opposing agent marquees that smoothly part as soon as you type or attach files (respecting reduced-motion preferences and compact window sizes).
- **Project Actions:** Attach named shell commands to any project under Project Actions — run them from the chat title bar, or designate one action to run automatically whenever Cielon creates a new Git worktree. See [Project Actions](../reference/project-actions.md).

---

## Split chats (up to 6 panes)

In **Cielon v3** and **Cielon Liquid**, you can monitor and steer multiple sessions side by side:

- Drag any session from the sidebar — or drag a pane header — onto the top, bottom, left, or right edge of an open chat to split the workspace.
- Arrange up to **6 panes simultaneously** in recursive horizontal and vertical splits.
- Drag dividers to resize proportionally, or reset to even proportions; layouts persist per tab.

Prefer a classic single-chat view with no cards? Switch to **Cielon v2** in **Settings → Templates**.

---

## The Composer

The composer adapts smoothly between a compact single-line pill and an expanded multi-line editor, preserving unsent drafts and attachments per chat.

### Mentions, commands, and skills

| Prefix | What it completes |
| --- | --- |
| **`@`** | Workspace files (fuzzy search via `fff-search`), links to other chats, carried attachments, and — inside an organization — teammates plus `@cielon`. Mentioning a teammate without `@cielon` sends an inline **Thread discussion** message without prompting the agent. |
| **`/`** | Agent-supplied slash commands and skills, plus built-in Cielon commands: `/model`, `/new`, `/resume`, `/settings`, and in-chat `/files`, `/terminal`, `/rename`, `/stop` (prefixed `cielon:<name>` if an agent defines the same name). |
| **`$`** | Harness skills (when skill completions are enabled). |

### Sending, steering, and queueing

- **Idle session:** Sends your prompt immediately to the active agent.
- **Busy session (Steer):** For agents that support live steering, sending redirects the agent at the next step boundary through its steering mailbox.
- **Busy session (Queue):** Add follow-up messages to the shared **message queue** tray. You can edit queued items, force-send immediately, or cancel before dispatch.
- **Questions & approvals:** When an agent requests permission or asks a structured question, an inline approval/question card rises directly inside the composer.

---

## Companion panel

Press `⌘R` (`Ctrl+R`) to toggle the per-session companion panel on the right. Its tab bar adapts to your active session:

- **Files (`⌘E`):** Browse the workspace file tree (local or remote over the relay), view syntax-highlighted source with line numbers, inspect diffs, and edit files inline.
- **Git & GitHub (built-in plugins):** Review working-tree changes, stage/discard hunks, commit, switch branches, inspect history graphs, and view pull request status and details without leaving the chat.
- **Terminals (`⌘J`):** Persistent session-scoped PTYs with a 1 MB replay buffer (closing the app never kills your terminal). Rendered with **Ghostty** on macOS and zgx's built-in terminal renderer on Linux and Windows. Remote host terminals automatically establish direct P2P WebRTC links (`cielon-term-link`) and fall back transparently through `DeviceRoom` when needed.
- **Embedded Browser (`⌘T`):** Native webviews (`WKWebView` on macOS, `WebView2` on Windows, `WebKitGTK 4.1` on Linux) with persistent profiles, address bar, in-page find, and **Annotate Element (`⌘⇧I`)** to capture a visual + DOM annotation straight into your composer draft.
- **Live Previews:** Cielon automatically detects local dev servers started in your session and can tunnel previews to your other devices or teammates through `PreviewRoom`.
- **Subagents, Side Chats & Team Notes:** Inspect spawned subagent transcripts, open child side chats, and collaborate in Team Notes right beside the main thread.

---

## On-device dictation

Cielon includes fully local, offline speech-to-text dictation powered by GGUF models via `transcribe_cpp` (requires AVX2 on `x86_64`). No audio leaves your machine.

1. Open **Settings → Voice** and download a model:
   - **Parakeet Ultra** (`parakeet-ultra-q8`, ~740 MB download, ~1.15 GB RAM) — Fast, high-accuracy transcription across **25 European languages**.
   - **Cohere Transcribe** (`cohere-transcribe-q5`, ~1.77 GB + 27 MB language-ID model, ~2.8 GB RAM) — Supports **14 languages** including Chinese, Japanese, Korean, Arabic, and Vietnamese.
2. Choose your microphone and how long the model stays warm in RAM (`instant`, `15s`, `1m`, `5m`, `15m`, `1h`, or `always`).
3. Hold **`⌘D`** (`Ctrl+D`) for more than 300ms (or click the composer microphone button) to dictate directly into your prompt.

---

## Appshots (macOS)

**Appshots** lets you snap the frontmost window of another macOS app — capturing both a high-resolution PNG screenshot and its Accessibility UI text tree — and attach it directly to a Cielon chat.

1. Open **Settings → Appshots** and grant macOS **Screen Recording** and **Accessibility** permissions.
2. Press **`Ctrl+Option+Space`** (customizable) from any other application.
3. Choose whether Appshots attaches to the current, last-used, or a new session.

---

## Managed worktree storage

Running parallel chats on isolated Git worktrees (`Branch → Checkout → Worktree`, or automatically via **Settings → General → Git → Create a worktree for each new chat**) keeps branches clean while preventing disk bloat.

In **Settings → General → Worktree storage**:

- **Manage new worktrees** *(opt-in)* enforces a soft **40 GB** device build-cache budget (clearing idle intermediates after 48 hours or when free disk space drops below 2% / 2 GB) and optionally shares compiler outputs via local `sccache`.
- **Hibernate archived worktrees** safely stages clean, merged, archived checkouts idle for 7 days with a 24-hour undo window — automatically restoring them if you later send a follow-up or open a terminal.
- Use **Preview cleanup** to inspect sizes and **Pin** any checkout you want excluded from automatic cleanup.

See the full [Worktree storage reference](../reference/worktree-storage.md).

---

## Keyboard shortcuts

Every shortcut can be customized in **Settings → Shortcuts** (with live conflict detection, per-row reset, and Restore Defaults). Below, `⌘` maps to `Ctrl` on Linux and Windows.

### Sessions

| Action | Default shortcut |
| --- | --- |
| New chat | `⌘ N` |
| New project (space) | `⌘ ⇧ N` |
| Choose model / agent | `⌘ /` |
| Focus composer | `⌘ L` |
| Pin / unpin session | `⌘ ⇧ P` |
| Archive session | `⌘ ⇧ A` |

### Panels & Browser

| Action | Default shortcut |
| --- | --- |
| Toggle sidebar | `⌘ B` |
| Toggle companion panel | `⌘ R` |
| Toggle Files tab | `⌘ E` |
| Toggle Terminal tab | `⌘ J` |
| New Browser tab | `⌘ T` |
| Reload Browser page | `⌘ ⇧ R` |
| Annotate browser element | `⌘ ⇧ I` |

### Navigation & App

| Action | Default shortcut |
| --- | --- |
| Command palette / Search | `⌘ K` |
| Next / previous session | `Ctrl Tab` / `Ctrl ⇧ Tab` |
| Jump to session 1–9 | `⌘ 1` … `⌘ 9` |
| Settings | `⌘ ,` |
| Find | `⌘ F` |
| Hold to dictate | `⌘ D` |
| Close window / tab | `⌘ W` |
| Capture Appshot (macOS, global) | `Ctrl ⌥ Space` |

> [!TIP]
> Additional actions — including **Open Location**, **Check for Updates**, **Reload Cielon**, and **Reload interface** — are available to bind in **Settings → Shortcuts**.
