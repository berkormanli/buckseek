# Buckseek Brand Guidelines

**Direction:** Concept A — *Aperture Bucket* (tapered object-storage bucket with a negative-space seeker eye and range pupil)  
**Palette:** Swiss Monochrome (single flat ink per surface; zero gradients, filters, shadows, or rasters)  
**Wordmark:** `buckseek` outlined as pure vector `<path>` glyphs from SIL OFL **Instrument Sans Bold** (zero live `<text>`)

---

## Directory Map

```text
branding-pack/
├── symbol/{svg,png}/         # Standalone mark (color, color-dark, color-tile, mono-graphite, black, white; PNGs 256/512/1024)
├── lockup/{svg,png}/         # Horizontal symbol + outlined wordmark (PNGs 600/1200/2400w)
├── wordmark/{svg,png}/       # Standalone outlined wordmark (PNGs 1200w)
├── favicon-pack/             # Adaptive favicon.svg, static light/dark SVGs, multi-res favicon.ico (16/32/48), PNGs, maskable-512, manifest, head snippet
├── app-icon/{svg,png}/       # Rounded-square app icons (512/1024) & circle-safe avatars (512)
├── social/                   # 1280×640 GitHub Social Preview / Open Graph PNGs (dark & light)
├── preview/                  # brand-sheet.png contact sheet + interactive presentation-board.html
└── README.md                 # This guide
```

---

## Colour Specification

| Swatch | HEX | RGB | CMYK | Pantone (approx.) | Approved Use |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **Obsidian Ink** | `#111111` | `17, 17, 17` | `0, 0, 0, 93` | Black 6 C | Primary mark & wordmark on light surfaces; dark tile fill |
| **Graphite Mono** | `#27272A` | `39, 39, 42` | `7, 7, 0, 84` | 447 C | Muted monochrome UI / watermark variant |
| **Chalk** | `#F4F4F5` | `244, 244, 245` | `0, 0, 0, 4` | Cool Gray 1 C | Reversed mark & wordmark on dark surfaces (`#0D1117`, `#000000`) |
| **Pure Black** | `#000000` | `0, 0, 0` | `0, 0, 0, 100` | Process Black C | Print / stencil / high-contrast fallback |
| **Pure White** | `#FFFFFF` | `255, 255, 255` | `0, 0, 0, 0` | — | Reversed icon glyph inside `#111111` tile/avatar |
| **Warm Paper** | `#F7F6F2` | `247, 246, 242` | `0, 0, 2, 3` | Warm Gray 1 C | Light editorial background |
| **GitHub Dark** | `#0D1117` | `13, 17, 23` | `94, 79, 55, 86` | 433 C | Dark surface & code block background |

---

## Usage Rules

- **Light vs. Dark surfaces:** Use `*-color.*` (`#111111`) on `#FFFFFF` / `#F7F6F2` and `*-color-dark.*` (`#F4F4F5`) on `#0D1117` / `#000000`.
- **Clear space:** Maintain at least `0.5×` the symbol height unobstructed on all four sides.
- **Minimum sizes:** `16 px` for the standalone symbol, `96 px` wide for the horizontal lockup.
- **Do not:** Add gradients, drop shadows, outer strokes, distort proportions, re-typeset the wordmark in an unoutlined font, or place dark ink on dark surfaces.

---

## Favicon Installation

Copy the files in `favicon-pack/` to your static publish root and paste `favicon-pack/head-snippet.html` into `<head>`:

```html
<link rel="icon" href="/favicon.ico" sizes="48x48">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="icon" type="image/png" sizes="32x32" href="/favicon-32x32.png">
<link rel="icon" type="image/png" sizes="16x16" href="/favicon-16x16.png">
<link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png">
<link rel="manifest" href="/site.webmanifest">
```

---

## GitHub Social Preview Upload

1. Open repository **Settings → General → Social preview**.
2. Click **Edit → Upload an image...** and select `branding-pack/social/buckseek-og-dark.png` (`1280×640`).
