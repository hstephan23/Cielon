# Customization: Templates, Liquid, Themes & Plugins

Cielon separates **layout** (Templates), **colors** (Themes), and **extensions** (Plugins) into clean layers — so you can switch themes without changing layout, preview custom interfaces safely, and extend Cielon with signed plugins.

---

## Templates & Cielon Liquid

A **template** is a folder of Luau UI files (`app.luau`, `screens/`, `ds/`, `assets/`) laid over Cielon's built-in interface in `<data>/templates/.live/`. Any file a template omits automatically inherits Cielon's own copy, and edits hot-reload in place without losing state.

Open **Settings → Templates** to switch between the four built-in templates:

- **Cielon v3** (`cielon`, default) — Inset rounded cards under the title bar with split chats (up to 6 panes side by side).
- **Cielon v2** (`cielon-v2`) — Classic single-page layout (one chat at a time, no cards). Bundled and updated automatically with Cielon.
- **Cielon Liquid** (`cielon-liquid`) — The v3 multi-pane layout styled with glass panels and a refractive composer that follows light and dark schemes.
- **Cielon Horizon** (`cielon-horizon`) — Overhead Orbital Fleet Horizon Deck for active Navigators, slim Constellation Rail with a floating glass sidebar drawer (and optional Pin), and quiet floating Bridge Pills over a Liquid glass stage.

### Tuning Cielon Liquid

With **Frosted glass** enabled, open **Settings → Appearance → Cielon Liquid**:

- **Glass presets:** Choose **Crystal** (bright edge, clear tint), **Frosted** (soft neutral tint), **Smoked** (denser slate tint), or **Solid** (disables glass effects).
- **Adaptive contrast:** Automatically raises surface opacity whenever text might become hard to read, calculated from the light/dark scheme, background dimming, and blur — without inspecting your desktop wallpaper. OS Reduced Transparency and High Contrast settings always take priority.
- **Glass only:** Shows your desktop directly through the window. Turn it off to bring back the twilight sky, **Desktop blend**, **Background dimming**, and your new-chat wallpaper.
- **Reset to defaults** restores Frosted, Adaptive contrast, Glass only, 80% desktop blend, and 30% dimming without touching your wallpaper or other settings.
- If you duplicated Liquid locally, click **Use built-in Liquid** to return to the latest bundled version while keeping your custom copy in Settings → Templates.

### Safe Mode & automatic fallback

A broken template can never lock you out of Cielon:

- **Per-file fallback:** If one Luau file fails to load or render, Cielon swaps just that file back to its built-in copy and reports the error.
- **Protected surfaces:** Templates can never override `screens/plugins/`, `screens/templates/`, `account/`, `.luaurc`, or the permission consent window (`ui/consent.luau`).
- **Safe Mode:** Forces Cielon's built-in UI until you choose a template again in Settings → Templates. Activate it anytime by:
  - Choosing **View → Use Cielon v3** from the menu bar
  - Holding **Option (`⌥`) / Alt** while launching Cielon
  - Running `cielon --safe-mode` (or `cielon template use cielon` while closed)
  - Clicking **Revert** on a preview toast
  - *(Automatic)* Two consecutive launch crashes under a custom template trigger Safe Mode automatically.

### Preview & consent security model

Templates created or switched by an AI agent (via MCP tools), modified after being kept, or imported from a third party start in **restricted preview mode** (shown under a `"Previewing <name>"` toast with **Keep** and **Revert**).

While previewing, Cielon blocks spawning external programs, using plugin capabilities or account tokens, opening web pages/links/remote images, mutating files/chats/projects/agent accounts, and sending prompts to agents. Clicking **Keep** opens Cielon's own isolated consent window — no agent, plugin, or IPC call can keep a template on your behalf.

For authoring templates (including `theme.luau`, element IDs, and MCP tools), see the [Template Authoring Reference](../../apps/zgx/docs/templates.md).

---

## Themes

Themes are **data-only color palettes** completely separate from templates — they cannot run code and work across every template (`v3`, `v2`, `Liquid`, or custom). Choose separate Light and Dark themes in **Settings → Themes** or **Settings → Appearance** (stored device-locally in `theme-library.json` and `theme-choice.json`).

### 19 built-in theme families (29 variants)

Cielon ships with: **Cielon** (Light / Dark), **VS Code Default** (Light+ / Dark+), **Catppuccin** (Latte / Mocha), **Tokyo Night** (Light / Dark), **Dracula**, **GitHub** (Light / Dark), **Ayu** (Light / Dark / Mirage), **Gruvbox** (Light / Dark), **Rosé Pine** (Dawn / Moon), **Nord**, **One Dark Pro**, **Atom One Dark**, **Night Owl** (Light / Dark), **Winter is Coming** (Light / Dark Blue), **Palenight**, **SynthWave '84**, **Shades of Purple**, **Cobalt2**, and **Andromeda**.

### Importing VS Code themes

In **Settings → Themes**, import any VS Code `.json` or `.jsonc` color theme file (via file picker, drag-and-drop, or asking an agent via `create_theme { vscode }`). Cielon resolves `include` chains, `colors`, `tokenColors`, and `semanticTokenColors` into a compiled theme family.

### Automatic WCAG contrast hardening

Cielon automatically ensures every built-in, imported, or agent-created theme stays legible without overwriting your original source palette:

- Primary text, muted text, tone inks, and syntax colors (except comments & punctuation) are hardened to at least **4.5:1** contrast against their surfaces.
- Faint text, tone fills, accent primary, comments, and punctuation are hardened to at least **3.0:1**.
- Inspect any adjusted roles in the mapping review (`get_theme`'s `adjusted` list).

### Frosted vs. Opaque surfaces

Your **Frosted glass** preference in **Settings → Appearance** is independent of light/dark appearance, theme family, and accent override — and automatically drops to opaque when OS **Reduce Transparency** is enabled.

For the palette JSON schema and agent MCP theme tools, see the [Theme Authoring Reference](../../apps/zgx/docs/themes.md).

---

## Plugins

Plugins add sidebar badges, companion panel tabs, custom pages, new-chat visuals, and optional headless background services (`service.luau`). They live in `<data>/plugins/<id>/` with a `cielon-plugin.json` manifest, `init.luau`, and `cielon.luau` (legacy `zeron-plugin.json` and `zeron.luau` remain supported).

### Built-in plugins (3)

| Plugin | What it provides |
| --- | --- |
| **`git`** | Companion Git tab with working-tree diffs, staging/discarding, commits, branch switching, and commit history graph (runs a headless `service.luau` on the checkout's host device). |
| **`github`** | Pull request status badges in the sidebar and a dedicated PR tab in chats (uses `gh` and `git`). |
| **`parallax-scenes`** | 14 animated member-card parallax scenes behind the new-chat view (`violet-dusk`, `aurora`, `blossom`, `lighthouse`, `canyon`, `lotus`, `icebergs`, `wheat`, `volcano`, `terraces`, `surf`, `saturnine`, `rooftops`, `station`, plus `shuffle` and configurable motion depth). |

### Ed25519 signing, verification & consent

- **Cryptographic attribution:** Each device generates an Ed25519 plugin signing key registered to your account on Edge. The engine verifies plugin signatures and serves immutable snapshots to the desktop UI (`by Cielon`, `by you`, `Made on one of your devices`, `by @username`, `Unverified`, or blocked if `Changed since you allowed it`).
- **Isolated consent window:** Installing a third-party `.cielon-plugin` bundle (or legacy `.zeron-plugin`, from file, URL, GitHub release, or git repo), installing via an agent, requesting privileged permissions (`commands`, `native`, `service`, `devices`, `ui.replace`, `accounts.switch`, `models.set`, `messages.send`), or upgrading with escalated permissions requires explicit confirmation in Cielon's isolated consent window (`ui/consent.luau`).
- **CLI workflow:** Scaffold, sign, verify, and export plugins from the terminal:
  ```sh
  cielon plugin new my-plugin --name "My Plugin" --permission ui.add --permission sessions.read
  cielon plugin sign my-plugin
  cielon plugin verify my-plugin
  cielon plugin export my-plugin --to ./my-plugin.cielon-plugin
  ```

For the full manifest, hooks, SQLite storage (`cielon.db`), cross-device messaging, and guardrail spec, see the [Plugin Authoring Reference](../../apps/zgx/docs/plugins.md).

---

## Localization

Cielon formats interface copy using ICU MessageFormat catalogs (`apps/zgx/ui/locales/`, including `en.json` and `zh-Hans.json`). See the [i18n guide](../../apps/zgx/docs/i18n.md) for adding or updating translations.
