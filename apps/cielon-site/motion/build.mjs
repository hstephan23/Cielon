import { build } from 'esbuild'
import fs from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

const root = fileURLToPath(new URL('../', import.meta.url))
const read = (file) => fs.readFileSync(path.join(root, file), 'utf8')
const write = (file, content) => fs.writeFileSync(path.join(root, file), content)
const types = {
  '.woff2': 'font/woff2',
  '.ttf': 'font/ttf',
  '.webp': 'image/webp',
  '.svg': 'image/svg+xml',
  '.jpg': 'image/jpeg',
  '.png': 'image/png',
}
function data(file) {
  const type = types[path.extname(file)]
  if (!type) throw Error(file)
  return 'data:' + type + ';base64,' + fs.readFileSync(path.join(root, file)).toString('base64')
}

await build({
  entryPoints: [path.join(root, 'motion/index.js')],
  bundle: true,
  target: 'es2020',
  minify: true,
  format: 'iife',
  outfile: path.join(root, 'motion.js'),
  banner: { js: '/*!\n' + read('motion/three-LICENSE.txt') + '\n*/' },
})
// File URLs cannot be used as external CSS masks in several browsers.
const marks = [...read('index.html').matchAll(/data-mark="([\w-]+)"/g)].map((match) => match[1])
write(
  'marks.css',
  '/* Generated from assets/marks by motion/build.mjs. */\n' +
    marks
      .map(
        (name) =>
          '[data-mark="' + name + '"]{--mark:url(' + data('assets/marks/' + name + '.svg') + ')}\n',
      )
      .join(''),
)

// Also make portable previews. File links are relative between these two pages.
const licenses = [
  'LICENSE',
  'motion/three-LICENSE.txt',
  'assets/fonts/jetbrains-mono-LICENSE.txt',
  'assets/fonts/BricolageGrotesque-OFL.txt',
  'assets/fonts/Newsreader-OFL.txt',
]
for (const [source, output] of [
  ['index.html', 'cielon-preview.html'],
  ['404.html', 'cielon-404.html'],
]) {
  const html = read(source)
    .replaceAll('href="/"', 'href="cielon-preview.html"')
    .replaceAll('href="/community"', 'href="https://cielon.dev/community"')
    .replaceAll('href="/changelog"', 'href="https://cielon.dev/changelog"')
    .replaceAll('href="/docs"', 'href="https://cielon.dev/docs"')
    .replaceAll('href="/docs/', 'href="https://cielon.dev/docs/')
    .replace(/(src|href)="\/?(assets\/[^"]+)"/g, (_, a, n) => a + '="' + data(n) + '"')
    .replace(
      /<link rel="stylesheet" href="\/?([^"]+)">/g,
      (_, name) =>
        '<style>\n' +
        read(name).replace(/url\(["']?(assets\/[^'")]+)["']?\)/g, (_, n) => 'url("' + data(n) + '")') +
        '\n</style>',
    )
    .replace(
      /<script src="\/?appearance.js"( data-intro)?><\/script>/,
      (_, init) => '<script' + (init || '') + '>' + read('appearance.js') + '</script>',
    )
    .replace(/  <script src="[^"]+" defer><\/script>\n/g, '')
    .replace(
      '</body>',
      () =>
        (source === 'index.html'
          ? ['site.js', 'showcase.js']
              .map((f) => '<script>\n' + read(f) + '\n</script>\n')
              .join('')
          : '') + '</body>',
    )
    .replace(
      '</html>',
      () => '</html>\n<!--\n' + licenses.map((n) => read(n).replaceAll('--', '—')).join('\n') + '\n-->',
    )
  write(output, html)
}
