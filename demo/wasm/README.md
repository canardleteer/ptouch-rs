# Offline renderer demo

This temporary `ephemeral/wasm-renderer-demo` branch includes the built
[standalone.html](standalone.html) for remote review. Download its raw file,
save it as HTML and open it in Firefox; no build is needed.

Fix any WASM renderer problems on the single `feat/wasm-renderer` branch,
then bring those fixes into the demo branch and rebuild the HTML snapshot.
Keep demo interface changes on the demo branch.

Build from the repository root:

```sh
python3 demo/wasm/build.py
```

Double-click `target/wasm-demo/index.html`, or open that file in Firefox.
The HTML contains the bindings, WASM, DejaVu Sans, the GUI's bundled Droid
Sans Fallback and Noto Emoji fonts, four sample layouts and 16 sample native
references. It works from `file://` without a server, Node.js,
network access or a printer. The page's content security policy blocks
network connections. Builds write generated files under the ignored
`target/`; `standalone.html` is a committed snapshot only on this temporary
preview branch.

Building requires Python 3.11+, Cargo, rustup and a local DejaVu Sans font.
The build installs the WASM target if missing, and installs the exact
`wasm-bindgen-cli` version from `Cargo.lock` into `target/wasm-demo/tools`
unless a matching binary is already available. Those first installations
and any uncached Cargo dependencies require network access. On systems
where the font is elsewhere, use `--font /path/to/DejaVuSans.ttf`.
Subsequent builds reuse the installed tools and Cargo caches.

Choose a sample and an output preset to compare pixels, element bounds and
diagnostics. References cover 70, 76 and 128 dots at 180 DPI, and 150 dots
at 360 DPI, with `PORT 01`, `PORT 02` and `UPLINK` as the patch panel values.
The native generator runs `TextRenderer::with_bundled_fallbacks` and
`render_document` independently of the WASM bindings. It records layout
errors as reference results too; an error matching native output is an
expected result, not a failed comparison. The separate native PNGs, packed
bitmaps and manifest are in `target/wasm-demo/native/`.

The primary font supplies ordinary Latin text. Droid Sans Fallback and Noto
Emoji fill missing CJK and emoji glyphs in labels and SVGs; both remain
available when the primary font is replaced. Four additional native
references with mixed Latin, CJK and emoji text verify browser fallback
rendering at every preset. Try `中` and `🦀` in the patch panel values to see
the bundled fonts render without installing them on your computer.

Compare mode places both images in one scrollable workspace with the same
origin and scale. Difference mode highlights changed or missing pixels in
pink and shows matching ink in gray. Fit adjusts to the viewport; actual
pixels and integer zoom preserve pixel edges. Physical dimensions describe
the printable bitmap at the selected DPI, not the full tape width.

Source and template edits render automatically. Local `.ptl`, modern ZIP/XML
`.lbx`, supported images (including SVG), and font files can be selected or
dropped onto the page. Multi-sheet LBX files use the importer's default
sheet. Imported layouts can be edited as `.ptl`. Custom files, edited values,
edited source, custom output settings and replaced fonts have no matching
native reference; their live WASM previews remain available. Resetting a
sample restores its source and values; **Use default** restores the embedded
font. PNG export always downloads the WASM bitmap at its original pixel
size, without zoom or outlines.

To repeat the browser checks, install Firefox and geckodriver, then run:

```sh
python3 demo/wasm/verify.py
```

The check uses Python's standard library to drive headless Firefox. It sets
Firefox offline before opening the HTML directly from disk, checks all
16 comparisons and expected errors, exercises editing and recovery, file
selection and drop, font replacement with CJK/emoji fallbacks retained,
mixed-font rendering against native references, zoom, synchronized comparison
and PNG download, and saves desktop/narrow/difference/font screenshots under
`target/wasm-demo/`. A temporary copy with one altered native pixel verifies
that the difference counter and highlight can detect a mismatch; additional
copies exercise mismatched dimensions and bounds. No server serves the
demo; geckodriver's loopback port is only browser automation.
Use `--geckodriver /path/to/geckodriver` or
`--replacement-font /path/to/another/font.ttf` if needed. Use a geckodriver
version that supports `--allow-system-access` so the check can set the
browser's actual offline state.

The embedded licenses are available under **About & licenses**. The demo
uses the renderer's existing licenses and includes the DejaVu, Droid Sans
Fallback (Apache-2.0), and Noto Emoji (OFL-1.1) notices.
