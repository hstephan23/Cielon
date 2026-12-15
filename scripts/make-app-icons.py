#!/usr/bin/env python3

import io
import re
import shutil
import subprocess
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ART = ROOT / "dist/icon"
DOCUMENT = ROOT / "dist/macos/Cielon.icon"

INK = "#141418"
IVORY = "#F4F1EA"
MARK = re.search(r' d="([^"]+)"', (ART / "cielon-mark-solid-ink.svg").read_text()).group(1)
LOGO_SVG = (ROOT / "assets/icons/zeron-logo.svg").read_text()
LOGO = re.search(r' d="([^"]+)"', LOGO_SVG).group(1)
TIGHT = 780

CORNER_OVER_TILE = 185.4 / 824


def rsvg(svg, size):
    png = subprocess.run(
        ["rsvg-convert", "-w", str(size), "-h", str(size)],
        input=svg.encode(),
        capture_output=True,
        check=True,
    ).stdout
    return Image.open(io.BytesIO(png)).convert("RGBA")


def logo_svg(fill):
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {TIGHT} {TIGHT}">'
        f'<path fill="{fill}" d="{LOGO}"/></svg>\n'
    )


def inset(icon, size, tile):
    canvas = Image.new("RGBA", (size, size))
    scaled = icon.resize((tile, tile), Image.LANCZOS)
    at = (size - tile) // 2
    canvas.alpha_composite(scaled, (at, at))
    return canvas


def macos_before_26(tile):
    shadow = rsvg(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">'
        '<filter id="s" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="14"/></filter>'
        f'<rect x="100" y="112" width="824" height="824" rx="{824 * CORNER_OVER_TILE}" '
        'fill="#000" fill-opacity=".32" filter="url(#s)"/></svg>',
        1024,
    )
    shadow.alpha_composite(inset(tile, 1024, 824))
    return shadow


def windows_ico(tile, path):
    frames = []
    for size in (16, 24, 32, 48, 64, 128, 256):
        inner = size - 2 * round(size / 32)
        frames.append(inset(tile, size, inner))
    frames[-1].save(
        path,
        format="ICO",
        sizes=[f.size for f in frames],
        append_images=frames[:-1],
        bitmap_format="png",
    )


def adaptive_favicon():
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {TIGHT} {TIGHT}">\n'
        "<style>\n"
        f".mark{{fill:{INK}}}\n"
        f"@media (prefers-color-scheme:dark){{.mark{{fill:{IVORY}}}}}\n"
        "</style>\n"
        f'<path class="mark" d="{LOGO}"/>\n'
        "</svg>\n"
    )


def android_foreground():
    scale = round(72 / 1024, 5)
    at = round((108 - 1024 * scale) / 2, 4)
    return (
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<!-- Written by scripts/make-app-icons.py. -->\n"
        '<vector xmlns:android="http://schemas.android.com/apk/res/android"\n'
        '    android:width="108dp"\n'
        '    android:height="108dp"\n'
        '    android:viewportWidth="108"\n'
        '    android:viewportHeight="108">\n'
        f'    <group android:translateX="{at}" android:translateY="{at}" android:scaleX="{scale}" android:scaleY="{scale}">\n'
        "        <path\n"
        '            android:fillColor="@color/icon_foreground"\n'
        f'            android:pathData="{MARK}" />\n'
        "    </group>\n"
        "</vector>\n"
    )


def main():
    full_bleed = Image.open(ART / "cielon-full-bleed-1024.png").convert("RGB")
    dark_bleed = Image.open(ART / "cielon-full-bleed-dark-1024.png").convert("RGB")
    tile = Image.open(ART / "cielon-macos-tile.png").convert("RGBA")

    (DOCUMENT / "Assets").mkdir(parents=True, exist_ok=True)
    shutil.copyfile(ART / "cielon-full-bleed-1024.png", DOCUMENT / "Assets/icon.png")
    macos_before_26(tile).save(ROOT / "dist/macos/icon-1024.png")

    inset(tile, 1024, 896).save(ROOT / "dist/cielon.png")
    windows_ico(tile, ROOT / "dist/windows/cielon.ico")
    (ROOT / "dist/cielon.svg").write_text(
        '<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024" fill="none">\n'
        '  <defs>\n'
        '    <linearGradient id="cielon-sky" x1="0.5" y1="0" x2="0.5" y2="1">\n'
        '      <stop offset="0%" stop-color="#222740"/>\n'
        '      <stop offset="48%" stop-color="#8A90BD"/>\n'
        '      <stop offset="72%" stop-color="#F6D8C2"/>\n'
        '      <stop offset="74%" stop-color="#FAF0EA"/>\n'
        '      <stop offset="100%" stop-color="#C0C8DC"/>\n'
        '    </linearGradient>\n'
        '    <linearGradient id="cielon-glass" x1="0.3" y1="0.1" x2="0.7" y2="0.95">\n'
        '      <stop offset="0%" stop-color="#FFFFFF" stop-opacity="0.92"/>\n'
        '      <stop offset="50%" stop-color="#E6E9F6" stop-opacity="0.72"/>\n'
        '      <stop offset="100%" stop-color="#FFFFFF" stop-opacity="0.88"/>\n'
        '    </linearGradient>\n'
        '  </defs>\n'
        f'  <rect x="100" y="100" width="824" height="824" rx="{824 * CORNER_OVER_TILE:.2f}" fill="url(#cielon-sky)"/>\n'
        f'  <path fill="url(#cielon-glass)" stroke="#FFFFFF" stroke-opacity="0.6" stroke-width="10" transform="translate(512 512) scale(.76) translate(-512 -512)" d="{MARK}"/>\n'
        "</svg>\n"
    )

    ios = ROOT / "apps/ios/Zeron/Assets.xcassets/AppIcon.appiconset"
    full_bleed.save(ios / "AppIcon1024.png")
    dark_bleed.save(ios / "AppIcon1024-dark.png")
    tinted = rsvg(
        '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1024 1024">'
        f'<rect width="1024" height="1024" fill="#000"/><path fill="#fff" d="{MARK}"/></svg>',
        1024,
    )
    tinted.convert("RGB").save(ios / "AppIcon1024-tinted.png")

    (ROOT / "apps/android/app/src/main/res/drawable/ic_launcher_foreground.xml").write_text(android_foreground())

    site = ROOT / "apps/landing/public"
    (site / "favicon.svg").write_text(adaptive_favicon())
    rsvg(logo_svg(INK), 128).save(site / "assets/cielon-favicon-light.png")
    rsvg(logo_svg(IVORY), 128).save(site / "assets/cielon-favicon-dark.png")
    full_bleed.resize((180, 180), Image.LANCZOS).save(site / "assets/cielon-app-icon.png")

    (ROOT / "apps/admin-web/public/favicon.svg").write_text(adaptive_favicon())

    (ROOT / "assets/icons/zeron-logo.svg").write_text(logo_svg("currentColor"))
    (ROOT / "apps/zgx/ui/assets/icons/ui/zeron-logo.svg").write_text(logo_svg("currentColor"))
    (ROOT / "apps/zgx/ui/assets/icons/zeron-mark.svg").write_text((ART / "cielon-mark-solid-ink.svg").read_text())
    (ROOT / "apps/ios/Zeron/Assets.xcassets/zeron-logo.imageset/zeron-logo.svg").write_text(logo_svg("#000000"))
    (ROOT / "apps/android/icons/zeron.svg").write_text(logo_svg("#000000"))

    favicons = ROOT / "apps/zgx/ui/assets/favicons"
    inset(tile, 64, 60).save(favicons / "zeron.png")
    full_bleed.resize((64, 64), Image.LANCZOS).save(favicons / "ios.png")


if __name__ == "__main__":
    main()
