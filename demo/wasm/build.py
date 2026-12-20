#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the offline viewer, its asset packs, and native comparison fixtures."""

import argparse
import base64
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

from catalog import ASSETS, DEFAULT_FONT, ROOT, build_catalog, encode, fallback_assets, json_text


HERE = Path(__file__).resolve().parent
TARGET = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
OUTPUT = ROOT / "target/wasm-demo"
PRESETS = [(70, 180), (76, 180), (128, 180), (150, 360)]
SAMPLES = [
    ("patch-panel", "Patch panel", "Three editable port names", {
        "port1": "PORT 01", "port2": "PORT 02", "port3": "UPLINK",
    }),
    ("patch-panel-separators", "Separators", "Text boxes and cutting marks", {}),
    ("patch-panel-24-ports", "24 ports", "Long label with dotted guides", {}),
    ("shapes-overlays", "Shapes & overlays", "Anchors, outlines and an SVG", {}),
]


def run(*args):
    print("+", " ".join(map(str, args)), flush=True)
    subprocess.run(list(map(str, args)), cwd=ROOT, check=True)


def build_wasm(args, cargo_options, bindings, bindgen, assets, font_paths):
    env = os.environ.copy()
    features = "wasm"
    embedded = []
    notices = []
    if args.page_assets_only:
        env.pop("PTOUCH_WASM_ASSETS", None)
    else:
        features = "wasm-assets"
        manifest = args.asset_manifest.resolve()
        env["PTOUCH_WASM_ASSETS"] = str(manifest)
        default_manifest = ROOT / "crates/ptouch-render/assets/wasm-default.toml"
        for path in (default_manifest, manifest):
            spec = tomllib.loads(path.read_text(encoding="utf-8"))
            for font in spec.get("fonts", []):
                source = path.parent / font["path"]
                font_paths[font["id"]] = source
                embedded.append(source.read_bytes())
            for icon in spec.get("icons", []):
                embedded.append((path.parent / icon["path"]).read_bytes())
            for credit in spec.get("credits", {}).values():
                notices.append(credit["name"] + "\n\n" +
                               (path.parent / credit["notice"]).read_text(encoding="utf-8"))

        # This face is available through Renderer.fromBundledFont in this build.
        assets["fonts"] = [font for font in assets["fonts"] if font["id"] != "atkinson-hyperlegible"]
        assets["credits"].pop("atkinsonhyperlegible")

    command = ["cargo", "rustc", "-p", "ptouch-render", "--lib", "--release", *cargo_options,
               "--features", features, "--target", "wasm32-unknown-unknown",
               "--target-dir", str(TARGET), "--crate-type", "cdylib"]
    print("+", " ".join(command), flush=True)
    subprocess.run(command, cwd=ROOT, env=env, check=True)
    run(bindgen, "--target", "no-modules", "--out-name", "renderer", "--out-dir", bindings,
        TARGET / "wasm32-unknown-unknown/release/ptouch_render.wasm")
    (bindings / "ASSET-LICENSES.txt").write_text("\n\n".join(notices) + "\n", encoding="utf-8")
    return (bindings / "renderer_bg.wasm").read_bytes(), embedded


def json_for_html(value):
    # Embedded templates and tool output must never terminate a script element.
    return (json_text(value).replace("&", "\\u0026").replace("<", "\\u003c")
            .replace("\u2028", "\\u2028").replace("\u2029", "\\u2029"))


def toolchain(offline):
    for command in ("cargo", "rustup"):
        if not shutil.which(command):
            raise RuntimeError(f"{command} is required; install a Rust toolchain first")
    installed = subprocess.check_output(
        ["rustup", "target", "list", "--installed"], text=True,
    ).splitlines()
    if "wasm32-unknown-unknown" not in installed:
        if offline:
            raise RuntimeError("Install the wasm32-unknown-unknown Rust target for the offline build")
        run("rustup", "target", "add", "wasm32-unknown-unknown")
    packages = tomllib.loads((ROOT / "Cargo.lock").read_text())["package"]
    version, = {p["version"] for p in packages if p["name"] == "wasm-bindgen"}
    tools_root = OUTPUT / "tools"
    executable = "wasm-bindgen.exe" if sys.platform == "win32" else "wasm-bindgen"
    local = tools_root / "bin" / executable
    for candidate in (str(local), shutil.which("wasm-bindgen")):
        if candidate and Path(candidate).is_file():
            actual = subprocess.check_output([candidate, "--version"], text=True).strip()
            if actual == f"wasm-bindgen {version}":
                return candidate, version
    if offline:
        raise RuntimeError(f"Put wasm-bindgen {version} on PATH for the offline build")
    run("cargo", "install", "wasm-bindgen-cli", "--version", version,
        "--locked", "--root", tools_root)
    return str(local), version


def native_references(samples, font_checks, font_paths, cargo_options):
    native = OUTPUT / "native"
    # JSON basic strings are also TOML basic strings (these values contain no nulls).
    def quote(value):
        return json.dumps(str(value), ensure_ascii=False)

    lines = [f"font = {quote(font_paths[DEFAULT_FONT])}", f"output = {quote(native)}"]
    by_id = {}

    def add(case_id, sample, font, references):
        by_id[case_id] = references
        for height, dpi in PRESETS:
            lines.extend([
                "\n[[cases]]", f"id = {quote(case_id)}",
                f"font = {quote(font_paths[font])}",
                f"source = {quote(sample['source'])}",
                f"height = {height}", f"dpi = {dpi}", "[cases.values]",
            ])
            lines.extend(f"{quote(k)} = {quote(v)}" for k, v in sample["values"].items())

    for sample in samples:
        for font in font_paths:
            if font == DEFAULT_FONT:
                ref = sample["references"]
            else:
                ref = sample["fontReferences"].setdefault(font, {})
            add(f"{sample['id']}--{font.replace(':', '-')}", sample, font, ref)
    for case in font_checks:
        add(case["id"], case, case["fontId"], case["references"])

    request = OUTPUT / "request.toml"
    request.write_text("\n".join(lines) + "\n", encoding="utf-8")
    run("cargo", "run", "--release", *cargo_options, "-p", "ptouch-render",
        "--example", "wasm-demo-references", "--target-dir", TARGET, "--", request)
    manifest = tomllib.loads((native / "manifest.toml").read_text())
    for reference in manifest["references"]:
        if "bitmap" in reference:
            reference["bits"] = encode((native / reference.pop("bitmap")).read_bytes())
        by_id[reference.pop("id")][reference.pop("key")] = reference
    return len(manifest["references"])


def write_packs(common, labler):
    release = HERE / "release.json"
    info = json.loads(release.read_text(encoding="utf-8")) if release.is_file() else {}
    prefix = info.get("downloadBase", "")
    revision = info.get("revision", "")[:12]
    suffix = f"-{revision}" if revision else ""
    outputs = (
        (f"ptouch-icons{suffix}.json", "Download icon collections", common),
        (f"ptouch-labler-v1.4.0{suffix}.json", "Download LaBLEr assets", labler),
    )
    downloads = {"packs": []}
    for name, label, payload in outputs:
        (OUTPUT / name).write_text(json_text(payload) + "\n", encoding="utf-8")
        downloads["packs"].append({"name": label, "url": prefix + name})
    if revision:
        downloads["source"] = {"name": f"Corresponding source ({revision})",
                               "url": prefix + f"ptouch-wasm-source-{revision}.tar.gz"}
    return downloads


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="use local build tools and Cargo sources")
    assets_mode = parser.add_mutually_exclusive_group()
    assets_mode.add_argument("--page-assets-only", action="store_true",
                             help="supply all viewer assets from the HTML page and packs")
    assets_mode.add_argument("--asset-manifest", type=Path, default=HERE / "embedded-assets.toml",
                             help="choose additional assets to compile into WASM")
    args = parser.parse_args()
    cargo_options = ["--locked"] + (["--offline"] if args.offline else [])
    assets, common, labler, font_paths = build_catalog()
    fallbacks = fallback_assets()
    OUTPUT.mkdir(parents=True, exist_ok=True)
    bindgen, version = toolchain(args.offline)
    bindings = OUTPUT / "bindings"
    wasm, embedded = build_wasm(args, cargo_options, bindings, bindgen, assets, font_paths)
    sources = [path.read_bytes() for path in font_paths.values()]
    sources += [base64.b64decode(font["bytes"]) for font in fallbacks]
    sources.append((ASSETS / "material/material_icons.ttf").read_bytes())
    sources.extend(icon["svg"].encode("utf-8") for icon in assets["icons"])
    if any(source not in wasm for source in embedded):
        raise RuntimeError("A configured asset is missing from the WASM artifact")
    if any(source in wasm for source in sources if source not in embedded):
        raise RuntimeError("An extra asset is embedded in the WASM artifact")

    samples = [{"id": key, "title": title, "description": description,
                "source": (ROOT / "examples" / f"{key}.ptl").read_text(),
                "values": values, "references": {}, "fontReferences": {}}
               for key, title, description, values in SAMPLES]
    font_checks = [{
        "id": f"font-fallbacks-{font.replace(':', '-')}", "fontId": font,
        "source": samples[0]["source"], "references": {},
        "values": {"port1": "中", "port2": "🦀",
                   "port3": "A1 \uf120" if font == "firacode-nerd-font-mono" else "A1"},
    } for font in font_paths]
    references = native_references(samples, font_checks, font_paths, cargo_options)
    bundle = {
        "bindgenVersion": version,
        "wasm": encode(wasm),
        "wasmAssets": not args.page_assets_only,
        "assets": assets,
        "fallbacks": fallbacks,
        "defaultFont": DEFAULT_FONT,
        "samples": samples,
        "fontChecks": font_checks,
        "presets": [{"height": h, "dpi": d, "key": f"{h}@{d}"} for h, d in PRESETS],
        "licenses": "\n\n".join((ROOT / p).read_text() for p in ("LICENSE", "LICENSE-MIT")),
        "downloads": write_packs(common, labler),
    }
    replacements = {
        "@@STYLE@@": (HERE / "style.css").read_text(),
        "@@BUNDLE@@": json_for_html(bundle),
        "@@BINDINGS@@": (bindings / "renderer.js").read_text(),
        "@@PICKER@@": (HERE / "asset-picker.js").read_text(),
        "@@APP@@": (HERE / "app.js").read_text(),
    }
    page = (HERE / "index.html").read_text()
    for token, value in replacements.items():
        if page.count(token) != 1:
            raise RuntimeError(f"expected exactly one {token} in the page template")
        page = page.replace(token, value)
    temporary = OUTPUT / "index.html.tmp"
    temporary.write_text(page, encoding="utf-8")
    destination = OUTPUT / "index.html"
    temporary.replace(destination)
    print(f"Built {destination} ({destination.stat().st_size / 1024 / 1024:.1f} MiB)")
    print(f"WASM: {len(wasm) / 1024 / 1024:.1f} MiB. Native references: {references}.")
    print("Open the HTML directly in Firefox to use the picker offline.")


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Build failed: {error}")
