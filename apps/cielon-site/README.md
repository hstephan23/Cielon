# Cielon

Open [index.html](./index.html) in a browser. The site ships with its fonts, artwork, icons and JavaScript. It needs no account, API keys, backend or analytics.

The playground is a scripted local simulation. A visitor can invite Maya, keep her comment private or edit it into a draft, switch agents, and change the device view. No prompts, comments, invitations or payments leave the page. Only theme and motion preferences are kept in local storage. A session flag limits the opening animation to the first visit in a tab.

## Preview

From this directory, run a local static server and open [the homepage](http://127.0.0.1:4322/).

    python3 -m http.server 4322 --bind 127.0.0.1

Open the command palette with ⌘ K or Ctrl K. Use the arrow keys, Enter and Escape. The bottom corner controls the theme and motion. Reduced motion disables the intro, moving sky and 3D effects. Without WebGL 2 the access icons use lightweight image animations.

For routing checks, run Wrangler from the repository root and open a missing nested URL. The custom 404 should retain its artwork and link back to the homepage.

    ./edge/node_modules/.bin/wrangler dev --local --config apps/cielon-site/wrangler.jsonc

## Editing

- Edit the copy, agent descriptions and dated project notes in `index.html`. The notes link to commits and do not imply a published release.
- The standalone error page is in `404.html`. Its root-relative assets work on nested paths.
- `site.css`, `sharing.css` and `experience.css` style the page, access section and interactive features.
- `appearance.js` applies saved settings before paint. `site.js` handles the playground, palette, themes, logo surprise and mobile navigation.
- `motion/` contains the editable scene, shaders, geometry and interaction code for the six access icons. The renderer stops between gestures and offscreen.
- `assets/` contains Cielon artwork, agent marks and Manrope, Instrument Serif and JetBrains Mono with their licenses. The site uses the desktop app’s cloud layers from `apps/zgx/ui/assets/art/` in WebP format.

The generated files `motion.js` and `marks.css` are included. To rebuild after changing the models or SVG marks, or regenerate the two portable HTML files after any edit, run these commands from the site directory with Node.js and npm.

    cd motion
    npm ci
    npm run build

The portable files `cielon-preview.html` and `cielon-404.html` can be opened directly from disk. Keep them together for the return link. The builder includes the Three.js and font licenses in the standalone HTML.

## Publishing

[cielon.dev](https://cielon.dev/) uses Cloudflare Workers Static Assets. The site has its own deployment, independent of the original landing page and the app backend. `.assetsignore` limits uploads to the public HTML, CSS, JavaScript and asset files.

From the repository root, use the Wrangler CLI installed with the `edge` dependencies. Sign in to the Cloudflare account that manages `cielon.dev`. The first command checks the site locally. The second publishes it.

```sh
./edge/node_modules/.bin/wrangler deploy --config apps/cielon-site/wrangler.jsonc --dry-run
./edge/node_modules/.bin/wrangler deploy --config apps/cielon-site/wrangler.jsonc
```

The separate `cielon-www-redirect` Worker redirects `www.cielon.dev` to HTTPS on the main domain, preserving the path and query string. Deploy it only when changing the redirect.

```sh
./edge/node_modules/.bin/wrangler deploy --config apps/cielon-site/wrangler.www.jsonc
```

The source links point to the Cielon fork. The Mac installer requires a TCD team account. Use the [Community release steps](../../community/README.md#maintainer-release-process) to enable the public installer once GitHub hosts the verified DMG.
