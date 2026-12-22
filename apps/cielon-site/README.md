# Cielon

Open [index.html](./index.html) in a browser. The site ships with its fonts, artwork, icons and JavaScript. The site works directly from disk. A Cloudflare Worker serves recent changes at `/changelog` and version numbers on the homepage. Visitors need no account or API keys.

The desktop preview simulates three sessions locally. Visitors can edit Maya’s note as a draft, switch Navigator captains, and try the Mission Board approval controls. Drafts stay on the page and commands never run. Only theme and motion preferences are kept in local storage. A session flag limits the opening animation to the first visit in a tab.

## Preview

From this directory, run a local static server and open [the homepage](http://127.0.0.1:4322/).

    python3 -m http.server 4322 --bind 127.0.0.1

Open the command palette with ⌘ K or Ctrl K. Use the arrow keys, Enter and Escape. The header controls the theme and motion. Reduced motion displays all three intro paragraphs at full opacity and disables the moving sky, session cycling and 3D effects.

For routing checks, run Wrangler from the repository root and open a missing nested URL. The custom 404 should retain its artwork and link back to the homepage.

    ./edge/node_modules/.bin/wrangler dev --local --config apps/cielon-site/wrangler.jsonc

## Editing

- Edit the copy and agent descriptions in `index.html`. The notes in `changelog/index.html` are a fallback for static previews and storage outages.
- The standalone error page is in `404.html`. Its root-relative assets work on nested paths.
- `site.css` styles the shared header, footer, command palette and changelog. `experience.css` styles the homepage and the desktop preview. `showcase.css` and `showcase.js` control the capability cards and scroll animation.
- `appearance.js` applies saved settings before paint. `site.js` handles the playground, palette, themes, logo surprise and mobile navigation.
- `motion/` contains the editable scene, shaders, geometry and interaction code for the six access icons. The renderer stops between gestures and offscreen.
- `assets/` contains Cielon artwork, agent marks and Bricolage Grotesque, Newsreader and JetBrains Mono with their licenses. The site uses the desktop app’s cloud layers from `apps/zgx/ui/assets/art/` in WebP format.

The generated files `motion.js` and `marks.css` are included. To rebuild after changing the models or SVG marks, or regenerate the two portable HTML files after any edit, run these commands from the site directory with Node.js and npm.

    cd motion
    npm ci
    npm run build

The portable files `cielon-preview.html` and `cielon-404.html` can be opened directly from disk. Keep them together for the return link. The builder includes the Three.js and font licenses in the standalone HTML.

## Documentation (`/docs`)

The `/docs` portal on `cielon.dev` is statically generated directly from [`docs/guides/*.md`](../../docs/guides/) so repository documentation and web documentation stay in sync with zero runtime dependencies.

- Source guides live in `docs/guides/*.md`.
- Styling and client search/theme behavior live in `docs/docs.css` and `docs/docs.js`.
- `docs-build.mjs` compiles the guides into `docs/index.html`, `docs/<slug>/index.html`, and `docs/search-index.json`, verifying every relative repository link along the way.

After editing any guide under `docs/guides/`, regenerate and verify from the repository root:

```sh
node apps/cielon-site/docs-build.mjs
node apps/cielon-site/docs-build.mjs --check
node --test apps/cielon-site/docs-build.test.mjs
```

## Mac Community and Team releases

The homepage reads the signed Team manifest from the `cielon-install` Worker
through the `TEAM_INSTALLER` service binding, and the signed Community manifest
from Workers KV (`community-release:v1`, with a verified bundled fallback in
`community/bundled-release.mjs`). Both verify Ed25519 signatures and matching
app/engine versions.

- `/community` serves the verified Community install page with a SHA-256 pinned
  Terminal command (avoiding macOS browser quarantine for ad hoc builds) plus a
  direct GitHub Release DMG link.
- `/community/install.rb` serves the matching Ruby installer generated from the
  verified Ed25519 manifest.
- `PUT /api/community-release` accepts HMAC-authenticated (`CIELON_CHANGELOG_KEY`),
  Ed25519-signed Community manifests with monotonic version checks so publishing
  a new Community release updates `cielon.dev` without another site deployment.

See [Community release steps](../../community/README.md#maintainer-release-process)
for releasing Community builds.

## Automatic changelog

The [Cielon changelog workflow](../../.github/workflows/cielon-changelog.yml) runs whenever a GitHub Release is published, edited, unpublished or deleted (and when the changelog scripts on `main` change). In addition, `community/release.mjs` refreshes the feed directly after publishing a Community release so Actions runs using `GITHUB_TOKEN` also update `/changelog` immediately. It reads the ten newest stable GitHub Releases (`community-v*` / `v*`), compares consecutive tags for user-facing commits and merged PRs, and publishes plain-text release notes. Dates use Mountain time in Boise. Drafts and prereleases are excluded.

**Writing release notes.** By default, commit subjects and merged PR titles between consecutive release tags are cleaned and filtered automatically without calling an AI service, skipping internal maintenance, dependency bumps and Navigator review waves.

- Add a `## Changelog` or `## Highlights` section to a GitHub Release body (with an optional `### Subtitle`, intro sentence and `- ` bullet list) to override the auto-generated wording for that release. Keep titles under 80 characters, summaries under 220 and bullets under 180.
- Write `Changelog: skip` anywhere on its own line in a release body to exclude that release, or `Category: Features` / `Improvements` / `Fixes` to set its label explicitly.
- Editing a GitHub Release description automatically triggers a refresh, or you can run **Actions → Cielon changelog → Run workflow** on `main`.

**How it works.** The publisher reads public GitHub release and commit-comparison data and signs a small JSON payload. The site accepts signed writes at `PUT /api/changelog`. The Worker checks the signature, timestamp and entry format before updating Workers KV (`changelog:v2`). It renders plain text and fixed GitHub release links into `/changelog`. No browser request to GitHub is needed. An empty or failed refresh keeps the last feed. If the Worker cannot read it, the bundled notes stay visible. Publication can take a short time to reach every location.

The signing key `CIELON_CHANGELOG_KEY` belongs in GitHub Actions secrets and the `cielon-site` Worker secrets. It grants access to this feed only. Keep both values identical and outside Git. A regular Wrangler deployment retains the existing Worker secret. To rotate it, install a new random key on both sides and rerun the workflow. The KV binding `CHANGELOG` is declared in `wrangler.jsonc`.

Run these from the repository root to test and preview. The preview reads public GitHub data and prints HTML without publishing it.

```sh
node --test apps/cielon-site/changelog/*.test.mjs
node apps/cielon-site/changelog/publish.mjs
```

## Publishing

[cielon.dev](https://cielon.dev/) uses Cloudflare Workers Static Assets with a Worker for the homepage and changelog endpoint. The site has its own deployment, independent of the original landing page and the app backend. `.assetsignore` limits uploads to the public HTML, CSS, JavaScript and asset files.

From the repository root, use the Wrangler CLI installed with the `edge` dependencies. Sign in to the Cloudflare account that manages `cielon.dev`. The first command checks the site locally. The second publishes it.

```sh
./edge/node_modules/.bin/wrangler deploy --config apps/cielon-site/wrangler.jsonc --dry-run
./edge/node_modules/.bin/wrangler deploy --config apps/cielon-site/wrangler.jsonc
```

The separate `cielon-www-redirect` Worker redirects `www.cielon.dev` to HTTPS on the main domain, preserving the path and query string. Deploy it only when changing the redirect.

```sh
./edge/node_modules/.bin/wrangler deploy --config apps/cielon-site/wrangler.www.jsonc
```

The source links point to the Cielon fork. The Mac installer requires a team account. Use the [Community release steps](../../community/README.md#maintainer-release-process) to enable the public installer once GitHub hosts the verified DMG.
