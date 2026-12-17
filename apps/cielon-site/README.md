# Cielon

Open [index.html](./index.html) in a browser. The site ships with its fonts, artwork, icons and JavaScript. The site works directly from disk. The live homepage also shows recent changes through a small Cloudflare Worker. Visitors need no account or API keys.

The playground is a scripted local simulation. A visitor can invite Maya, keep her comment private or edit it into a draft, switch agents, and change the device view. No prompts, comments, invitations or payments leave the page. Only theme and motion preferences are kept in local storage. A session flag limits the opening animation to the first visit in a tab.

## Preview

From this directory, run a local static server and open [the homepage](http://127.0.0.1:4322/).

    python3 -m http.server 4322 --bind 127.0.0.1

Open the command palette with ⌘ K or Ctrl K. Use the arrow keys, Enter and Escape. The bottom corner controls the theme and motion. Reduced motion disables the intro, moving sky and 3D effects. Without WebGL 2 the access icons use lightweight image animations.

For routing checks, run Wrangler from the repository root and open a missing nested URL. The custom 404 should retain its artwork and link back to the homepage.

    ./edge/node_modules/.bin/wrangler dev --local --config apps/cielon-site/wrangler.jsonc

## Editing

- Edit the copy and agent descriptions in `index.html`. The changelog in that file is a fallback for offline previews and storage outages.
- The standalone error page is in `404.html`. Its root-relative assets work on nested paths.
- `site.css`, `sharing.css` and `experience.css` style the page, access section and interactive features.
- `appearance.js` applies saved settings before paint. `site.js` handles the playground, palette, themes, logo surprise and mobile navigation.
- `motion/` contains the editable scene, shaders, geometry and interaction code for the six access icons. The renderer stops between gestures and offscreen.
- `assets/` contains Cielon artwork, agent marks and Bricolage Grotesque, Newsreader and JetBrains Mono with their licenses. The site uses the desktop app’s cloud layers from `apps/zgx/ui/assets/art/` in WebP format.

The generated files `motion.js` and `marks.css` are included. To rebuild after changing the models or SVG marks, or regenerate the two portable HTML files after any edit, run these commands from the site directory with Node.js and npm.

    cd motion
    npm ci
    npm run build

The portable files `cielon-preview.html` and `cielon-404.html` can be opened directly from disk. Keep them together for the return link. The builder includes the Three.js and font licenses in the standalone HTML.

## Mac team releases

The homepage reads the public update manifest from the `cielon-install` Worker
through the `TEAM_INSTALLER` service binding. It verifies the Ed25519 signature
and checks that the app and engine versions match. Publishing a signed team
release updates the version in **Get Cielon** without another site deployment.
The version is omitted in static previews or when the manifest is unavailable
or invalid. The installer link and changelog still work. Community releases
follow the separate [Community release steps](../../community/README.md#maintainer-release-process).

## Automatic changelog

The [Cielon changelog workflow](../../.github/workflows/cielon-changelog.yml) runs after a push to `main`. It reads merged pull requests targeting `main`, sorts them by merge time and publishes the four newest eligible notes. Each one links to its pull request. Dates use Mountain time in Boise. Direct commits, open PRs and closed requests that did not merge get no entry. A merge describes project progress and does not imply a binary release.

**Writing a pull request.** A descriptive title and a short opening sentence are usually enough. For example, `fix(chat): Restore drafts after reconnecting` goes under Fixes. The workflow uses the opening sentence for the summary and turns the title into a short description if the body is empty. It uses local text rules without calling an AI service. The first four PRs have curated copy in [notes.mjs](changelog/notes.mjs).

- Add a `## Changelog` section with a sentence for visitors to choose the wording. This also includes a change that would otherwise be filtered. Keep the title under 80 characters and the summary under 200.
- Write `Changelog: skip` anywhere on its own line to leave out a change. The `changelog:skip` label works too.
- Use `changelog:feature`, `changelog:improvement` or `changelog:fix` for an explicit category. By default, conventional commit prefixes, labels and changed paths help exclude dependency bumps, internal maintenance and changes limited to tests or documentation.
- To correct a published entry, update its PR description or labels and select **Actions → Cielon changelog → Run workflow** on `main`. The next push also picks up edits.

**How it works.** The GitHub job reads the public repository and signs a small JSON payload. The site accepts signed writes at `PUT /api/changelog`. The Worker checks the signature, timestamp and entry format before updating a single Workers KV key. It renders plain text and fixed GitHub links into the homepage. No browser request to GitHub is needed. An empty or failed refresh keeps the last feed. If the Worker cannot read it, the bundled notes stay visible. Publication can take a short time to reach every location.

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
