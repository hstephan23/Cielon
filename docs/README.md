# Cielon Documentation

Welcome to the Cielon documentation hub. These guides cover installing and using Cielon, collaborating with teammates, customizing the workspace, running headless or CLI workflows, and self-hosting Cielon Edge and Cloud infrastructure.

You can also browse the user and operator guides on the web at **[cielon.dev/docs](https://cielon.dev/docs)**.

---

## User & Operator Guides

| Guide | What it covers |
| --- | --- |
| **[Getting Started](guides/getting-started.md)** | Community vs. Team vs. Private Self-Hosted editions, Apple Silicon Mac installation, building from source (macOS, Linux, Windows), and Personal (Local) mode. |
| **[AI Coding Agents](guides/agents.md)** | All 12 built-in coding agents (native & ACP), switching agents mid-thread, explicit CLI installs, dynamic ACP Registry & custom agents, multi-account switching, and rate limits. |
| **[Navigators & Fleets](guides/navigators.md)** | Autonomous multi-agent orchestration across harnesses with Fleet Presets, Mission Board, adaptive worktree isolation, cross-harness Reviewer gates, watchdogs, guardrails, and CLI/MCP tools. |
| **[Workspace & Shortcuts](guides/workspace.md)** | Spaces, Ribbon Horizon home, split chats (up to 6 panes), composer mentions/commands/queueing, companion panel (Files, Git, Ghostty terminals, Browser & annotations, Previews), on-device dictation, Appshots, worktree storage, and keyboard shortcuts. |
| **[Multiplayer & Sharing](guides/multiplayer.md)** | Viewer & Driver roles, Team Notes & Review in composer, Consented Request Control (1 turn / 15m / session), Fork & Propose, Catch me up, Follow & Point, Guest Origin Bar, and Local vs. Cloud security boundaries. |
| **[Accountless Teams](guides/accountless-teams.md)** | Creating and joining teams without WorkOS sign-in using Ed25519 keys, shareable invite links, approval-gated joins, promoting local chats, recovery keys, E2EE device pairing with 6-digit verification codes, and multi-edge routing. |
| **[Customization](guides/customization.md)** | Templates (`Cielon v3`, `Cielon v2`, `Cielon Liquid`), Safe Mode, preview consent, data-only Themes (19 built-in families + VS Code import + WCAG contrast hardening), signed Plugins, and localization. |
| **[Cloud & API Usage](guides/cloud-and-usage.md)** | Estimated API cost tracking, past & future cost graphs (`Settings → Usage`), `models.dev` rate fallback, Personal Cloud vs. Org Cloud sandboxes, credits, and sandbox providers (`boat`, `gcp`, `gcp-microvm`). |
| **[CLI, MCP & Headless](guides/cli-and-mcp.md)** | Complete `cielon` CLI reference (`headless`, `daemon`, `team`, `identity`, `pair`, `mcp`, `tool`, `plugin`, `template`), agent fast-path tools, external MCP servers, and mobile companion apps (iOS & Android). |
| **[Self-Hosting Edge & Cloud](guides/self-hosting.md)** | Deploying a minimal accountless-teams Edge (`AUTH_MODE=native`), full WorkOS + Vault + Cloud self-hosting, GCP GCE and GCP Firecracker microVM sandboxes, and the self-hosted macOS installer Worker. |

---

## Subsystem & Platform Guides

### Desktop App (`apps/zgx`)
- [ZGX Desktop Developer Guide](../apps/zgx/README.md) — Rust host + hot-reloading Luau UI, design system rules, and gallery workbench
- [Composer Specification](../apps/zgx/docs/composer.md) — Sizing contract, API cost popover, and geometry constants
- [Template Authoring Reference](../apps/zgx/docs/templates.md) — Overlay structure, `theme.luau`, element IDs, and MCP tools
- [Theme Authoring Reference](../apps/zgx/docs/themes.md) — Palette schema, WCAG legibility rules, and MCP tools
- [Plugin Authoring Reference](../apps/zgx/docs/plugins.md) — Manifest format, permissions, headless `service.luau`, signing, and MCP tools
- [Localization (`i18n`)](../apps/zgx/docs/i18n.md) — ICU MessageFormat catalogs

### Releases, Services & Clients
- [Cielon Community for Mac](../community/README.md) — Local preview builds, Ed25519 signing, and release workflow
- [Cielon Edge Service](../edge/README.md) — Local Worker development and deployment overview
- [Credential Vault (`cielon-vault`)](../edge/vault/README.md) — Trust boundary, GitHub App setup, secrets, and KEK rotation
- [Self-Hosted macOS Installer Worker](../edge/cielon-install/README.md) — Private R2 downloads and `mac-team-release.yml`
- [Website (`cielon.dev`)](../apps/cielon-site/README.md) — Static site, `/docs` generator, `/community` page, and automatic changelog
- [Cielon for iOS](../apps/ios/README.md) & [Cielon for Android](../apps/android/README.md) — Shared Rust mobile core via UniFFI

---

## Reference Notes

Focused operational and subsystem references in [`docs/reference/`](reference/):

- [Explicit Agent Installation](../crates/harness/README.md) — Vendor installer commands and safety guarantees
- [Cielon MCP Server Internals](mcp.md) — Stdio/HTTP/UDS protocol, IPC auth, and parent links
- [Managed Worktree Storage](reference/worktree-storage.md) — Build cache budgets, hibernation, and recovery
- [Project Actions](reference/project-actions.md) — Saved project shell commands and worktree setup hooks
- [Desktop Dictation](reference/desktop-dictation.md) — On-device transcription model details
- [Browser Annotations](reference/browser-annotations.md), [Browser Profiles](reference/browser-profiles.md), and [Browser on Linux](reference/linux-browser.md)
- [Shared Message Queue](reference/message-queue.md) — Queue semantics across the session document
- [Windows Development](reference/windows-development.md) — Native x64 and ARM64 build prerequisites
- [CI & Merge Queue](reference/ci.md) — Test matrix, planner, and admission checks

---

## Architecture & Engineering Internals

- [Architecture Overview](../ARCHITECTURE.md) — Topology, local-first profiles, Loro data model, Cargo workspaces, and crate map
- [Contributing Guide](../CONTRIBUTORS.md) — Setup, test suites, cross-version compatibility rules, and PR guidelines
- [Domain Context](../CONTEXT.md) — Shared domain vocabulary
- **Design Specifications (`docs/design/`):** [Navigator](design/navigator.md), [Accountless Teams](design/accountless-teams.md), [Multiplayer & Organizations](design/multiplayer-and-organizations.md), [Cloud Device & Vault](design/cloud-device.md), [Cloud Attachments](design/cloud-attachments.md), [Managed Worktrees](design/managed-worktrees.md), [Relay Layer](design/relay-layer.md), [Relay Mobile](design/relay-mobile.md)
- **Architecture Decision Records (`docs/adr/`):** [0001 Custom Themes](adr/0001-custom-themes-compile-to-resolved-families.md), [0002 Surface Preference](adr/0002-separate-surface-preference-from-theme-selection.md)
- **Sync, Performance & Research:** [chat2 Sync](chat2-sync.md), [Registry Sync](registry-sync.md), [Transport Reliability](transport-reliability.md), [Sync Resource Resilience](sync-resource-resilience.md), [Mobile Rewrite](mobile-rewrite.md), and topic notes in `docs/performance-*.md`, `docs/regressions/`, and `docs/research/`.
