#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build a distributable viewer from an archive of its exact corresponding source."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
from zipfile import ZIP_DEFLATED, ZipFile

from build import HERE, OUTPUT, ROOT


DEFAULT_DOWNLOADS = ("https://raw.githubusercontent.com/canardleteer/ptouch-rs/refs/heads/"
                     "ephemeral/wasm-renderer-demo/demo/wasm/downloads/")


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


def package_versions(path):
    return {(p["name"], p["version"], p.get("source"), p.get("checksum"))
            for p in tomllib.loads(path.read_text())["package"]}


def export_source(revision, destination):
    viewer = git("ls-tree", "-r", "--name-only", revision, "--", "demo/wasm").splitlines()
    viewer = [path for path in viewer if not path.startswith("demo/wasm/downloads/")
              and path != "demo/wasm/standalone.html"]
    paths = ["Cargo.toml", "Cargo.lock", "LICENSE", "LICENSE-MIT", "README.md",
             "crates/ptouch-render", "crates/ptouch-tape", "examples", *viewer]
    with tempfile.TemporaryFile() as archive:
        subprocess.run(["git", "archive", revision, *paths], stdout=archive, cwd=ROOT, check=True)
        archive.seek(0)
        with tarfile.open(fileobj=archive, mode="r:") as source:
            source.extractall(destination, filter="data")

    # The demo builds only these two members. Keep their original manifests and
    # resolved crate versions without pulling in the GUI or its dependencies.
    workspace = destination / "Cargo.toml"
    manifest, replaced = re.subn(r"^members = \[[^\]]*\]", 'members = ["crates/ptouch-tape", "crates/ptouch-render"]',
                                 workspace.read_text(), count=1, flags=re.MULTILINE)
    if replaced != 1:
        raise RuntimeError("could not identify workspace members in the source revision")
    workspace.write_text(manifest, encoding="utf-8")


def vendor_crates(source, offline):
    options = ["--offline"] if offline else []
    lockfile = source / "Cargo.lock"
    original = package_versions(lockfile)
    subprocess.run(["cargo", "metadata", "--format-version", "1", *options],
                   stdout=subprocess.DEVNULL, cwd=source, check=True)
    if not package_versions(lockfile) <= original:
        raise RuntimeError("trimming the workspace changed a locked dependency version")
    config = subprocess.check_output(
        ["cargo", "vendor", "--quiet", "--locked", "--versioned-dirs", *options, "vendor"],
        cwd=source, text=True,
    )
    (source / ".cargo").mkdir()
    (source / ".cargo/config.toml").write_text(config, encoding="utf-8")


def module_zip(build, output, source, source_url):
    with ZipFile(output, "w", compression=ZIP_DEFLATED) as archive:
        for name in ("renderer.js", "renderer.d.ts", "renderer_bg.wasm", "renderer_bg.wasm.d.ts",
                     "ASSET-LICENSES.txt"):
            archive.write(build / "bindings" / name, name)
        for name in ("LICENSE", "LICENSE-MIT"):
            archive.write(source / name, name)
        archive.write(source / "crates/ptouch-render/WASM.md", "WASM.md")
        archive.writestr("SOURCE.txt", "GPL-3.0-or-later Corresponding Source\n" + source_url + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", default="HEAD", help="commit to archive and build")
    parser.add_argument("--download-base", default=DEFAULT_DOWNLOADS, help="URL of the published downloads directory")
    parser.add_argument("--offline", action="store_true", help="vendor from a complete local Cargo cache")
    args = parser.parse_args()
    commit = git("rev-parse", args.revision + "^{commit}")
    revision = commit[:12]
    archive_name = f"ptouch-wasm-source-{revision}"
    output = OUTPUT / "release"
    output.mkdir(parents=True, exist_ok=True)
    base_url = args.download_base.rstrip("/") + "/"
    source_url = base_url + archive_name + ".tar.gz"

    with tempfile.TemporaryDirectory(prefix="wasm-release-", dir=OUTPUT) as temporary:
        stage = Path(temporary) / archive_name
        export_source(commit, stage)
        vendor_crates(stage, args.offline)
        metadata = {"revision": commit, "downloadBase": base_url,
                    "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip()}
        (stage / "demo/wasm/release.json").write_text(json.dumps(metadata, indent=2) + "\n", encoding="utf-8")
        archive_path = output / (archive_name + ".tar.gz")
        with tarfile.open(archive_path, "w:gz", compresslevel=6) as archive:
            archive.add(stage, arcname=archive_name)
        print(f"Archived {archive_path}", flush=True)

        # Build from the archived inputs, with Cargo using only the vendor directory.
        shutil.rmtree(stage)
        with tarfile.open(archive_path, "r:gz") as archive:
            archive.extractall(temporary, filter="data")
        env = os.environ.copy()
        env["PATH"] = str(OUTPUT / "tools/bin") + os.pathsep + env["PATH"]
        env["CARGO_TARGET_DIR"] = str(ROOT / "target" / "wasm-release")
        subprocess.run([sys.executable, stage / "demo/wasm/build.py", "--offline"], cwd=stage, env=env, check=True)
        build = stage / "target/wasm-demo"
        shutil.copyfile(build / "index.html", output / "standalone.html")
        packs = [f"ptouch-icons-{revision}.json", f"ptouch-labler-v1.4.0-{revision}.json"]
        for name in packs:
            shutil.copyfile(build / name, output / name)
        module = f"ptouch-wasm-{revision}.zip"
        module_zip(build, output / module, stage, source_url)
    (output / "README.md").write_text(
        f"# WASM viewer downloads\n\nBuilt from commit {commit}.\n\n"
        f"- [Corresponding source archive]({archive_name}.tar.gz)\n"
        f"- [WASM and JavaScript bindings]({module})\n"
        f"- [Font Awesome, Octicons, and Devicons]({packs[0]})\n"
        f"- [LaBLEr v1.4.0 fonts and Material Icons]({packs[1]})\n",
        encoding="utf-8",
    )
    print(f"Viewer and downloads are in {output}", flush=True)


if __name__ == "__main__":
    main()
