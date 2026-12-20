# Offline WASM renderer

Download the raw [standalone.html](standalone.html) from the temporary viewer branch
and open it in Firefox. It contains the renderer, five selectable fonts, the CJK
and emoji fallback fonts, starter icons, and the native comparisons. In the
picker, `Atkinson Hyperlegible · WASM` and `Label tape · WASM` come from the
compiled module. Try those alongside `DejaVu Sans · HTML` and the starter
icon collections.

For more fonts and icons, download a JSON pack and choose **Fonts & icons → Open
asset pack**. The LaBLEr pack includes Caveat, Comfortaa, Oswald, Pacifico, Zilla
Slab, and 2,122 searchable Material Icons. The other pack includes Font Awesome
Free Solid, Octicons, and Devicons. [Downloads and corresponding source](downloads/README.md)

Choose a primary font in the picker or open a local TTF, OTF, or TTC. The page
supplies Droid Sans Fallback and Noto Emoji for every primary font. Try `中` and
`🦀` in a patch panel field to see both fallbacks. Select
FiraCode Nerd Font Mono to use glyphs copied from the [Nerd Fonts cheat sheet](https://www.nerdfonts.com/cheat-sheet).

Choose an icon in the picker to add it at the end of a label. **Save .ptl** embeds
the icon's SVG and its credits in the editable template. **Download PNG** captures
the current rendered pixels, including filled-in values. Icon credits can be
copied from the export panel. You can also open a local PTL, modern LBX, image,
font, or asset pack by dropping it on the page.

## Build and compare

Use Python 3.11 or newer with [FontTools](requirements.txt), Cargo, and rustup.

```sh
python3 -m pip install -r demo/wasm/requirements.txt
python3 demo/wasm/build.py
```

Open `target/wasm-demo/index.html` from disk. The build also writes the reusable
bindings, WASM, asset packs, and native fixtures under `target/wasm-demo/`.
The build uses the exact wasm-bindgen CLI version in `Cargo.lock` and installs it
if needed. Use `--offline` once the Rust target, matching CLI, and Cargo sources
are available locally.

The demo builds with `wasm-assets` and reads [embedded-assets.toml](embedded-assets.toml)
to add the sample icon to the basic font. Use `--asset-manifest /path/to/assets.toml`
to try your own fonts and SVGs. Use `--page-assets-only` to supply the entire
catalog from the HTML and downloadable packs.

Compare mode stacks native and WASM output at one scale. Difference mode marks
changed pixels in pink. The native generator uses the same primary and fallback
font bytes at the four preset resolutions. Original samples and template values
have references for the default fonts and the LaBLEr faces. Edits and additional
local files have a live WASM preview.

```sh
python3 demo/wasm/verify.py
```

The verifier opens the page from disk in offline Firefox through geckodriver. It
checks native parity, fallback and Nerd glyph rendering, icon pack search,
portable exports, edit and file recovery, zoom, and PNG download. Run
`--page /path/to/standalone.html` to check a release with its packs beside the HTML
or under `downloads/`. Set `--replacement-font` to a local face for the custom
font check.

## Supply assets from another page

The [module download](downloads/README.md) includes `renderer.js`, its WASM
module, and TypeScript declarations. Include `renderer.js` in your page. Serve
the module and font files with the page, or supply equivalent `Uint8Array` data
from inline assets or a file input.

```js
await wasm_bindgen({ module_or_path: "./renderer_bg.wasm" });

async function readBytes(path) {
  const response = await fetch(path);
  if (!response.ok) throw new Error("Could not load " + path);
  return new Uint8Array(await response.arrayBuffer());
}

const [primary, cjk, emoji] = await Promise.all([
  readBytes("./DejaVuSans.ttf"),
  readBytes("./DroidSansFallback.ttf"),
  readBytes("./NotoEmoji.ttf"),
]);
const renderer = new wasm_bindgen.Renderer(primary, [cjk, emoji]);
const layoutResponse = await fetch("./label.ptl");
if (!layoutResponse.ok) throw new Error("Could not open the layout");
const layout = renderer.parse(await layoutResponse.text());
const before = renderer.render(layout, 76, 180);
const svg = await readBytes("./icon.svg");
const edited = renderer.appendImage(layout, svg, "icon.svg", before.width * 25.4 / 180 + 1, 1, 5);
const preview = renderer.render(edited, 76, 180);
const canvas = document.querySelector("canvas");
canvas.width = preview.width;
canvas.height = preview.height;
canvas.getContext("2d").putImageData(new ImageData(preview.rgba(), preview.width, preview.height), 0, 0);
preview.free();
before.free();
edited.free();
layout.free();
renderer.free();
```

The constructor's fallback array applies to label text and SVG text. Omit the
array for a single supplied font. `renderImage(svgBytes, heightInDots)` previews
one image, and `appendImage` places it at a physical position measured from the
design origin. The result is a layout you can render or serialize with `toPtl()`.
To build an inline viewer, pass the WASM bytes to `wasm_bindgen.initSync({module:
wasmBytes})` and reuse the same font and image calls.

For a module built with `wasm-assets`, `Renderer.fromBundledFont()` starts with
the compiled-in default. Use `Renderer.bundledAssets()` to read the JSON
catalog and `Renderer.bundledAsset(id)` to get an icon or font's bytes.
The same page can use compiled assets and files it supplies at runtime.
[Build manifest and asset API](../../crates/ptouch-render/WASM.md)

### Asset packs

A pack is UTF-8 JSON with `version: 1`, a `name`, `fonts` and `icons` arrays,
and a `credits` object. Use an empty array for a pack with one asset type.

| Entry | Fields |
|---|---|
| Font | `id`, `name`, `bytes` (standard base64-encoded TTF, OTF, or TTC), `credit` |
| Icon | `id`, `name`, `svg` (a standalone SVG with a `viewBox`), `keywords` (strings), `credit` |
| Credit | `name`, `author`, `license`, `source` (HTTPS), `provenance`, `notices`, `changes` (empty if unchanged) |

`credit` names a key in the `credits` object. Use stable, set-qualified asset
IDs such as `my-icons:lamp`. For icons, use local SVG geometry and fragment
references within the same SVG for masks or gradients. Open the generated
packs in a text editor for examples. The catalog builder checks the source
asset digests in [sources.json](assets/sources.json) and uses the pinned LaBLEr
font and keyword index to generate its Material SVGs.

## Publish the remote preview

Commit renderer fixes to `feat/wasm-renderer` and bring them into
`ephemeral/wasm-renderer-demo`. Commit the viewer sources before packaging.

```sh
python3 demo/wasm/release.py
```

The release output contains the standalone HTML, separate packs, reusable
module, and versioned GPL-3.0-or-later Corresponding Source archive. Build from
the extracted archive with `python3 demo/wasm/build.py --offline` once the Rust
target, matching wasm-bindgen CLI, and FontTools are available. The archive
records the build revision and Rust version and contains the locked Rust sources
and exact asset inputs. The script builds the published files from the extracted
archive. See **Source & licenses** in the viewer for the matching source link
and notices.

Copy the release's `standalone.html` here and the other release files to
`downloads/` on the ephemeral branch.
