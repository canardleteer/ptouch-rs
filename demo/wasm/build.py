#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build one offline HTML file. Requires Python 3.11+, Cargo and rustup."""

import argparse
import base64
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib


HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
TARGET = ROOT / "target"
OUTPUT = TARGET / "wasm-demo"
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


def encode(data):
    return base64.b64encode(data).decode("ascii")


def json_for_html(value):
    # Embedded templates and tool output must never terminate a script element.
    return (json.dumps(value, ensure_ascii=False, separators=(",", ":"))
            .replace("&", "\\u0026").replace("<", "\\u003c")
            .replace("\u2028", "\\u2028").replace("\u2029", "\\u2029"))


def toolchain():
    for command in ("cargo", "rustup"):
        if not shutil.which(command):
            raise RuntimeError(f"{command} is required; install a Rust toolchain first")
    installed = subprocess.check_output(
        ["rustup", "target", "list", "--installed"], text=True,
    ).splitlines()
    if "wasm32-unknown-unknown" not in installed:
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
    run("cargo", "install", "wasm-bindgen-cli", "--version", version,
        "--locked", "--root", tools_root)
    return str(local), version


def find_font(explicit):
    if explicit:
        candidates = [explicit]
    else:
        candidates = [
            Path("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
            Path("/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf"),
            Path("/usr/local/share/fonts/DejaVuSans.ttf"),
            Path.home() / ".fonts/DejaVuSans.ttf",
            Path("/Library/Fonts/DejaVuSans.ttf"),
        ]
        if shutil.which("fc-match"):
            found = subprocess.check_output(
                ["fc-match", "-f", "%{file}", "DejaVu Sans"], text=True,
            ).strip()
            if found and Path(found).name == "DejaVuSans.ttf":
                candidates.append(Path(found))
    for candidate in candidates:
        if candidate.is_file():
            return candidate.resolve()
    raise RuntimeError("DejaVu Sans was not found; pass --font /path/to/DejaVuSans.ttf")


def native_references(samples, font):
    native = OUTPUT / "native"
    # JSON basic strings are also TOML basic strings (these values contain no nulls).
    quote = lambda value: json.dumps(str(value), ensure_ascii=False)
    lines = [f"font = {quote(font)}", f"output = {quote(native)}"]
    for sample in samples:
        for height, dpi in PRESETS:
            lines.extend([
                "\n[[cases]]", f"id = {quote(sample['id'])}",
                f"source = {quote(sample['source'])}",
                f"height = {height}", f"dpi = {dpi}", "[cases.values]",
            ])
            lines.extend(f"{quote(k)} = {quote(v)}" for k, v in sample["values"].items())
    request = OUTPUT / "request.toml"
    request.write_text("\n".join(lines) + "\n", encoding="utf-8")
    run("cargo", "run", "--release", "--locked", "-p", "ptouch-render",
        "--example", "wasm-demo-references", "--target-dir", TARGET, "--", request)
    manifest = tomllib.loads((native / "manifest.toml").read_text())
    by_id = {s["id"]: s for s in samples}
    for reference in manifest["references"]:
        if "bitmap" in reference:
            reference["bits"] = encode((native / reference.pop("bitmap")).read_bytes())
        by_id[reference.pop("id")]["references"][reference.pop("key")] = reference


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--font", type=Path, help="path to a local DejaVuSans.ttf")
    args = parser.parse_args()
    font = find_font(args.font)
    OUTPUT.mkdir(parents=True, exist_ok=True)
    bindgen, version = toolchain()
    run("cargo", "rustc", "-p", "ptouch-render", "--lib", "--release", "--locked",
        "--features", "wasm", "--target", "wasm32-unknown-unknown",
        "--target-dir", TARGET, "--crate-type", "cdylib")
    bindings = OUTPUT / "bindings"
    run(bindgen, "--target", "no-modules", "--no-typescript", "--out-name", "renderer",
        "--out-dir", bindings,
        TARGET / "wasm32-unknown-unknown/release/ptouch_render.wasm")
    samples = [{"id": key, "title": title, "description": description,
                "source": (ROOT / "examples" / f"{key}.ptl").read_text(),
                "values": values, "references": {}}
               for key, title, description, values in SAMPLES]
    font_checks = [{
        "id": "font-fallbacks", "source": samples[0]["source"],
        "values": {"port1": "中", "port2": "🦀", "port3": "A1"}, "references": {},
    }]
    native_references(samples + font_checks, font)
    bundle = {
        "bindgenVersion": version,
        "wasm": encode((bindings / "renderer_bg.wasm").read_bytes()),
        "font": {"name": font.name, "bytes": encode(font.read_bytes())},
        "samples": samples,
        "fontChecks": font_checks,
        "presets": [{"height": h, "dpi": d, "key": f"{h}@{d}"} for h, d in PRESETS],
        "licenses": "\n\n".join((ROOT / p).read_text() for p in [
            "LICENSE", "LICENSE-MIT", "demo/wasm/FONT-LICENSE.txt",
        ]),
    }
    replacements = {
        "@@STYLE@@": (HERE / "style.css").read_text(),
        "@@BUNDLE@@": json_for_html(bundle),
        "@@BINDINGS@@": (bindings / "renderer.js").read_text(),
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
    references = [r for s in samples for r in s["references"].values()]
    errors = sum("error" in r for r in references)
    print(f"Built {destination} ({destination.stat().st_size / 1024 / 1024:.1f} MiB)")
    print(f"Native references: {len(references) - errors} bitmaps, {errors} expected layout errors")
    print(f"Font fallback checks: {len(font_checks) * len(PRESETS)} mixed CJK/emoji/Latin references")
    print("Open this file directly in Firefox. The page needs no network connection.")


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, OSError, subprocess.CalledProcessError) as error:
        sys.exit(f"Build failed: {error}")
