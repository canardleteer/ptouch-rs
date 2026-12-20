# Build the WASM renderer with your assets

The renderer supports the same font and image APIs in each build.

| Cargo feature | Asset inputs |
| --- | --- |
| `wasm` | The page passes its font and image bytes. |
| `wasm-assets` | The module ships one 53 KiB Atkinson Hyperlegible font. The page can supply additional assets, and the build can take an optional asset manifest. |

Install the `wasm32-unknown-unknown` Rust target and the `wasm-bindgen-cli` version
listed for `wasm-bindgen` in `Cargo.lock`.

```sh
cargo rustc --release --locked -p ptouch-render --lib \
  --target wasm32-unknown-unknown --features wasm-assets --crate-type cdylib
wasm-bindgen --target web --out-dir dist \
  target/wasm32-unknown-unknown/release/ptouch_render.wasm
```

## Choose what ships in the module

Put a TOML manifest next to the files you want the renderer's `build.rs` to
compile in. Paths in the manifest are relative to the manifest file.

```toml
[[fonts]]
id = "site:my-font"
name = "My Font"
path = "fonts/MyFont.ttf"

[[icons]]
id = "site:warning"
name = "Warning"
path = "icons/warning.svg"
keywords = ["alert", "caution"]
credit = "site-icons"

[credits.site-icons]
name = "Site icons"
author = "Your Name"
license = "CC-BY-4.0"
source = "https://example.com/icons"
notice = "icons/LICENSE.txt"
```

Supply either list or both. Use a unique ID made of ASCII letters, digits,
hyphens, underscores, or colons, starting with a letter or digit.
Fonts may be TTF, OTF, or TTC. Use standalone UTF-8 SVGs for icons. For the
demo picker, give each SVG a `viewBox` and use local geometry. The optional
`credit` points to an entry in `credits`. Include notices for assets you
redistribute and use `changes` to record modifications when applicable.

Set the manifest path for the Cargo invocation.

```sh
PTOUCH_WASM_ASSETS="$PWD/wasm-assets.toml" cargo rustc --release --locked \
  -p ptouch-render --lib --target wasm32-unknown-unknown \
  --features wasm-assets --crate-type cdylib
```

Cargo can also set the absolute manifest path from a project's
`.cargo/config.toml`. This example places the manifest in the project root.
[Cargo environment configuration](https://doc.rust-lang.org/cargo/reference/config.html#env)

```toml
[env]
PTOUCH_WASM_ASSETS = { value = "wasm-assets.toml", relative = true }
```

The build script watches the manifest and its asset and notice files. Rerun
wasm-bindgen after building a new module.

## Use the build from a page

Initialize the bindings, then read the available assets when building a picker.

```js
import init, { Renderer } from "./dist/ptouch_render.js";

await init();
const assets = JSON.parse(Renderer.bundledAssets());
const renderer = Renderer.fromBundledFont();
const icon = Renderer.bundledAsset("site:warning");
if (icon) {
  const preview = renderer.renderImage(icon, 32);
  // Draw preview.rgba() as ImageData at preview.width × preview.height.
  preview.free();
}
renderer.free();
```

- `bundledAssets()` returns version 1 JSON with `defaultFont`, `fonts`, `icons`,
  and `credits`. Font and icon records have `id`, `name`, `keywords`, and an
  optional credit reference. `bundledAsset(id)` returns that asset's
  `Uint8Array` when present.
- `Renderer.fromBundledFont()` selects Atkinson Hyperlegible.
  `Renderer.fromBundledFont(id, fallbacks)` selects a compiled-in font by ID
  and accepts fallback font bytes from the page.
- `new Renderer(primaryBytes, fallbacks)` uses a page-supplied font.
  Both constructors accept the same optional array of `Uint8Array` fallback
  fonts for text in labels and SVGs.
- Use `renderImage(bytes, heightInDots)` for a preview of an SVG from any
  source. Pass its bytes to `appendImage` to include the artwork in an editable
  layout. `toPtl()` serializes the image with the label.

The `no-modules` wasm-bindgen target exposes the same methods through
`wasm_bindgen.Renderer` for standalone HTML.
