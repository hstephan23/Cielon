# Cielon

Open [index.html](./index.html) in a browser to preview the site. It has no build step, remote dependencies or analytics. To preview over HTTP, run the following from this directory and open [the local page](http://127.0.0.1:4322/).

```sh
python3 -m http.server 4322 --bind 127.0.0.1
```

## Editing

- `index.html` contains the copy, sample session, agent directory, questions and links.
- `site.css` controls layout, glass effects, typography and motion. The page respects reduced motion.
- `site.js` handles the compact navigation and scripted walkthrough. It runs entirely in the browser. The sample invitation and messages never leave the page.
- `assets/` contains the Cielon Liquid artwork, app and agent marks, social preview and locally served fonts. Manrope and JetBrains Mono licenses are included in `assets/fonts/`.

## Publishing

The site is independent of the original landing page and its deployment workflow. Serve `index.html`, `site.css`, `site.js` and the complete `assets/` folder together on a static host. Once a domain is selected, use its absolute URL for `og:image` in `index.html`.

The source links point to the Cielon fork. The Mac installer requires a TCD team account. Update those links when a public Cielon release is available.
