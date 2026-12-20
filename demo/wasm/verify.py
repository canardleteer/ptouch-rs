#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise the built viewer in offline Firefox using WebDriver."""

import argparse
import base64
from contextlib import contextmanager
import json
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import tempfile
import time
import tomllib
import urllib.error
import urllib.request
import zipfile
import zlib

from build import OUTPUT, ROOT, json_for_html


class Browser:
    def __init__(self, address):
        self.address = address
        self.session = ""

    def call(self, method, path, data=None):
        payload = None if data is None else json.dumps(data).encode()
        request = urllib.request.Request(self.address + self.session + path,
                                         data=payload, method=method,
                                         headers={"Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(request, timeout=90) as response:
                return json.load(response)["value"]
        except urllib.error.HTTPError as error:
            raise RuntimeError(error.read().decode()) from error

    def script(self, source, *args):
        return self.call("POST", "/execute/sync", {"script": source, "args": args})

    def until(self, predicate, description, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            result = predicate()
            if result:
                return result
            time.sleep(0.05)
        raise AssertionError(f"Timed out: {description}")

    def open(self, page):
        self.call("POST", "/url", {"url": page.resolve().as_uri()})
        self.until(lambda: self.script("return document.body?.dataset.ready"), "page initialization")
        assert self.script("return document.body.dataset.ready") == "true", self.snapshot()
        assert self.script("return !navigator.onLine"), "Firefox must stay offline"

    def click(self, selector):
        self.script("document.querySelector(arguments[0]).click()", selector)

    def change(self, selector, value, event="input"):
        revision = self.script("return document.getElementById('stage').dataset.rendered")
        self.script("const e=document.querySelector(arguments[0]); e.value=arguments[1]; e.dispatchEvent(new Event(arguments[2], {bubbles:true}));",
                    selector, value, event)
        self.until(lambda: self.script("return document.getElementById('stage').dataset.rendered") != revision,
                   f"render after changing {selector}")

    def file(self, selector, path):
        element = self.call("POST", "/element", {"using": "css selector", "value": selector})
        identifier = element["element-6066-11e4-a52e-4f735466cecf"]
        revision = self.script("return document.getElementById('stage').dataset.rendered")
        self.call("POST", f"/element/{identifier}/value", {"text": str(path.resolve())})
        self.until(lambda: self.script("return document.getElementById('stage').dataset.rendered") != revision,
                   f"load {path.name}")

    def snapshot(self):
        return self.script("return {ready:document.body.dataset.ready, result:document.getElementById('comparison-result').textContent, state:document.getElementById('comparison-result').dataset.state, error:document.getElementById('error').textContent, files:document.getElementById('file-message').textContent}")

    def match(self):
        assert self.snapshot()["state"] == "match", self.snapshot()

    def screenshot(self, name):
        path = OUTPUT / name
        path.write_bytes(base64.b64decode(self.call("GET", "/screenshot")))
        print(f"Screenshot: {path}", flush=True)


@contextmanager
def firefox(geckodriver, temporary):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    log = OUTPUT / "firefox.log"
    with log.open("w") as stream:
        process = subprocess.Popen([
            geckodriver, "--allow-system-access", "--host", "127.0.0.1", "--port", str(port),
            "--profile-root", str(temporary),
        ], stdout=stream, stderr=subprocess.STDOUT)
        browser = Browser(f"http://127.0.0.1:{port}")
        try:
            def available():
                if process.poll() is not None:
                    raise RuntimeError(f"geckodriver exited; see {log}")
                try:
                    return browser.call("GET", "/status")["ready"]
                except urllib.error.URLError:
                    return False
            browser.until(available, "WebDriver startup")
            session = browser.call("POST", "/session", {"capabilities": {"alwaysMatch": {
                "browserName": "firefox",
                "moz:firefoxOptions": {
                    "args": ["-headless"],
                    "prefs": {
                        "browser.download.folderList": 2,
                        "browser.download.dir": str(temporary),
                        "browser.download.useDownloadDir": True,
                        "browser.helperApps.neverAsk.saveToDisk": "image/png,application/toml,application/octet-stream",
                        "browser.download.alwaysOpenPanel": False,
                        "network.proxy.type": 1,
                        "network.proxy.http": "127.0.0.1",
                        "network.proxy.http_port": 9,
                        "network.proxy.ssl": "127.0.0.1",
                        "network.proxy.ssl_port": 9,
                        "network.proxy.no_proxies_on": "",
                    },
                },
            }}})
            browser.session = f"/session/{session['sessionId']}"
            browser.call("POST", "/moz/context", {"context": "chrome"})
            browser.script("Services.io.manageOfflineStatus=false; Services.io.offline=true;")
            browser.call("POST", "/moz/context", {"context": "content"})
            print(f"Firefox {session['capabilities']['browserVersion']} · network offline", flush=True)
            yield browser
        finally:
            if browser.session:
                try:
                    browser.call("DELETE", "")
                except (RuntimeError, urllib.error.URLError):
                    pass
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()


def png_bytes():
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 2, 2, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(b"\0\0\0\0\xff\xff\xff\0\xff\xff\xff\0\0\0"))
            + chunk(b"IEND", b""))


def file_fixtures(temporary):
    image = temporary / "checker.png"
    image.write_bytes(png_bytes())
    invalid = temporary / "invalid.ptl"
    invalid.write_text("not a layout")
    bad_font = temporary / "invalid.ttf"
    bad_font.write_bytes(b"not a font")
    lbx = temporary / "import.lbx"
    xml = '''<pt:document xmlns:pt="http://schemas.brother.info/ptouch/2007/lbx/main"
        xmlns:style="http://schemas.brother.info/ptouch/2007/lbx/style"
        xmlns:text="http://schemas.brother.info/ptouch/2007/lbx/text">
      <pt:body currentSheet="Sheet 1"><style:sheet name="Sheet 1">
        <style:paper width="34pt" height="170pt" orientation="landscape" autoLength="true"/>
        <style:backGround x="0pt" y="0pt" width="160pt" height="28pt"/>
        <pt:objects><text:text>
          <pt:objectStyle x="2pt" y="2pt" width="30pt" height="10pt"/>
          <pt:data>Imported</pt:data>
        </text:text></pt:objects>
      </style:sheet></pt:body></pt:document>'''
    with zipfile.ZipFile(lbx, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        archive.writestr("label.xml", xml)
    return image, invalid, bad_font, lbx


def read_bundle(page):
    match = re.search(r'<script id="demo-data" type="application/json">(.*?)</script>',
                      page.read_text(), re.DOTALL)
    return json.loads(match[1])


def check_font_pixels(browser, preset, fallback_boxes_only=False, font_id=None):
    reference = browser.script("""
        const bundle = window.verificationBundle ??=
            JSON.parse(document.getElementById('demo-data').textContent);
        const check = arguments[1] ? bundle.fontChecks.find(f => f.fontId === arguments[1])
            : bundle.fontChecks[0];
        return check.references[arguments[0]];
    """, preset, font_id)
    check_canvas(browser, reference, fallback_boxes_only)


def check_canvas(browser, reference, fallback_boxes_only=False):
    differences = browser.script("""
        const reference=arguments[0];
        const canvas=document.getElementById('wasm-canvas');
        if(canvas.width!==reference.width || canvas.height!==reference.height) return -1;
        const actual=canvas.getContext('2d').getImageData(0,0,canvas.width,canvas.height).data;
        const bits=Uint8Array.from(atob(reference.bits),c=>c.charCodeAt(0));
        const stride=Math.ceil(reference.width/8);
        const boxes=arguments[1] ? reference.bounds.slice(0,2)
            : [{x:0,y:0,width:reference.width,height:reference.height}];
        let count=0;
        for(const box of boxes) for(let y=box.y;y<box.y+box.height;y++)
            for(let x=box.x;x<box.x+box.width;x++) {
                const value=bits[y*stride+(x>>3)]&(0x80>>(x&7)) ? 0 : 255;
                const offset=(y*canvas.width+x)*4;
                if(actual[offset]!==value || actual[offset+1]!==value
                    || actual[offset+2]!==value || actual[offset+3]!==255) count++;
            }
        return count;
    """, reference, fallback_boxes_only)
    assert differences == 0, f"Canvas differs from native at {reference['key']}: {differences} pixels"


def check_assets(browser, page, temporary):
    bundle = read_bundle(page)
    # WebDriver's script realm cannot access the page's lexical WASM binding.
    compiled = browser.script("""
        const probe = document.createElement('script');
        probe.textContent = 'document.body.dataset.compiledAssets = wasm_bindgen.Renderer.bundledAssets()';
        document.head.append(probe);
        const catalog = JSON.parse(document.body.dataset.compiledAssets);
        delete document.body.dataset.compiledAssets;
        probe.remove();
        return catalog;
    """)
    if bundle["wasmAssets"]:
        assert compiled["defaultFont"] == "atkinson-hyperlegible"
        assert all(font["id"] != compiled["defaultFont"] for font in bundle["assets"]["fonts"])
        assert browser.script("""
            const option = document.querySelector('#font-choice option[value="atkinson-hyperlegible"]');
            return option.textContent.endsWith('WASM');
        """)
    else:
        assert compiled["defaultFont"] is None and not compiled["fonts"] and not compiled["icons"]
    packs = [page.parent / item["url"].rsplit("/", 1)[-1] for item in bundle["downloads"]["packs"]]
    packs = [path if path.is_file() else path.parent / "downloads" / path.name for path in packs]
    browser.click("#assets-open")
    if bundle["wasmAssets"]:
        browser.screenshot("asset-origins.png")
    browser.file("#pack-input", packs[0])
    assert "Opened " in browser.snapshot()["files"], browser.snapshot()
    browser.file("#pack-input", packs[1])
    assert "Opened " in browser.snapshot()["files"], browser.snapshot()
    browser.click(".asset-close")
    browser.until(lambda: not browser.script("return document.getElementById('asset-dialog').open"),
                  "close picker")

    cases = bundle["fontChecks"]
    for case in cases:
        browser.change("#font-choice", case["fontId"], "change")
        browser.click('[data-sample="patch-panel"]')
        for preset in bundle["presets"]:
            browser.change("#preset", preset["key"], "change")
            browser.match()
        for name, text in case["values"].items():
            browser.change(f'[data-field="{name}"]', text)
        for preset in bundle["presets"]:
            browser.change("#preset", preset["key"], "change")
            check_font_pixels(browser, preset["key"], font_id=case["fontId"])
    print(f"Verified native parity for {len(cases)} faces at all four presets, including CJK, emoji and a Nerd glyph", flush=True)

    browser.click("#reset-font")
    browser.click('[data-sample="patch-panel"]')
    browser.change("#preset", "76@180", "change")
    icon_examples = [
        ("fa7-solid", "terminal", "terminal"),
        ("octicon", "tag-24", "tag"),
        ("devicons", "rust", "rust"),
        # The exact LaBLEr keyword finds an icon outside the starter gallery.
        ("material-icons", "10k", "milestone"),
    ]
    if any(icon["id"] == "demo:label-tape" for icon in compiled["icons"]):
        icon_examples.insert(0, ("ptouch-demo", "label-tape", "cartridge"))
    for group, name, query in icon_examples:
        browser.click("#assets-open")
        browser.click('[data-assets-tab="icons"]')
        browser.script("""
            const group = document.getElementById('icon-group');
            group.value = arguments[0];
            group.dispatchEvent(new Event('change'));
            const input = document.getElementById('icon-search');
            input.value = arguments[1];
            input.dispatchEvent(new Event('input'));
        """, group, query)
        if group == "material-icons":
            browser.screenshot("asset-picker.png")
        icon_id = "demo:label-tape" if group == "ptouch-demo" else f"{group}:{name}"
        selector = f'[data-icon="{icon_id}"]'
        assert browser.script("const button = document.querySelector(arguments[0]); return button && !button.disabled", selector)
        if group == "ptouch-demo":
            assert browser.script("return document.querySelector(arguments[0]).textContent.endsWith('WASM')", selector)
        browser.click(selector)
        assert not browser.script("return document.getElementById('asset-dialog').open"), browser.snapshot()
    assert "Google LLC" in browser.script("return document.getElementById('credit-text').value")
    source = browser.script("return document.getElementById('source').value")
    bad_pack = temporary / "invalid-pack.json"
    bad_pack.write_text('{"version":1,"fonts":[],"icons":[{"id":"missing-credit"}],"name":"Invalid"}')
    browser.file("#pack-input", bad_pack)
    assert "Could not open invalid-pack.json" in browser.snapshot()["files"], browser.snapshot()
    assert source == browser.script("return document.getElementById('source').value")

    previous = set(temporary.glob("*.ptl"))
    browser.click("#save-ptl")
    exported = browser.until(lambda: next(iter(set(temporary.glob("*.ptl")) - previous), None),
                             "PTL download")
    browser.until(lambda: exported.read_text() == source, "PTL download completion")
    values = bundle["samples"][0]["values"]
    native_dir = temporary / "native-icon-checks"
    request = temporary / "icons.toml"
    default = ROOT / "demo/wasm/assets/fonts/DejaVuSans.ttf"
    lines = [f"font = {json.dumps(str(default))}", f"output = {json.dumps(str(native_dir))}"]
    icon_presets = ((76, 180), (150, 360))
    for height, dpi in icon_presets:
        lines += ["[[cases]]", 'id = "icons"', f"source = {json.dumps(source, ensure_ascii=False)}",
                  f"height = {height}", f"dpi = {dpi}", "[cases.values]"]
        lines += [f"{name} = {json.dumps(value)}" for name, value in values.items()]
    request.write_text("\n".join(lines) + "\n", encoding="utf-8")
    subprocess.run(["cargo", "run", "--release", "--offline", "--locked", "-p", "ptouch-render",
                    "--example", "wasm-demo-references", "--", request], cwd=ROOT, check=True)
    references = tomllib.loads((native_dir / "manifest.toml").read_text())["references"]
    browser.open(page)
    browser.file("#file-input", exported)
    assert "Google LLC" in browser.script("return document.getElementById('credit-text').value")
    for name, value in values.items():
        browser.change(f'[data-field="{name}"]', value)
    for ref in references:
        browser.change("#preset", ref["key"], "change")
        ref["bits"] = base64.b64encode((native_dir / ref["bitmap"]).read_bytes()).decode()
        check_canvas(browser, ref)
    print(f"Verified icon search, {len(icon_examples)} embedded icons, portable PTL and credits, and native parity at 180/360 DPI", flush=True)


def verify(browser, page, temporary, replacement_font):
    browser.call("POST", "/window/rect", {"width": 1440, "height": 1100})
    browser.open(page)
    browser.match()
    assert browser.script("return performance.getEntriesByType('resource').length") == 0
    samples = browser.script("return Array.from(document.querySelectorAll('.sample'), e=>e.dataset.sample)")
    presets = browser.script("return Array.from(document.getElementById('preset').options, e=>e.value).filter(v=>v!=='custom')")
    expected_errors = 0
    for sample in samples:
        browser.click(f'[data-sample="{sample}"]')
        for preset in presets:
            browser.change("#preset", preset, "change")
            browser.match()
            expected_errors += browser.script("return !document.getElementById('error').hidden")
    print(f"Verified {len(samples) * len(presets)} native comparisons ({expected_errors} expected errors)", flush=True)
    font_values = browser.script("return JSON.parse(document.getElementById('demo-data').textContent).fontChecks[0].values")
    browser.click('[data-sample="patch-panel"]')
    for name, value in font_values.items():
        browser.change(f'[data-field="{name}"]', value)
    for preset in presets:
        browser.change("#preset", preset, "change")
        check_font_pixels(browser, preset)
    browser.change("#preset", "76@180", "change")
    browser.screenshot("fonts.png")
    assert browser.script("const text=document.getElementById('licenses').textContent; return text.includes('Apache License') && text.includes('SIL OPEN FONT LICENSE')")
    print("Verified mixed CJK, emoji and Latin against four native font references", flush=True)
    browser.click('[data-sample="patch-panel"]')
    browser.change("#preset", "76@180", "change")
    browser.change('[data-field="port1"]', "SERVER A")
    assert browser.snapshot()["state"] == "unavailable", browser.snapshot()
    assert browser.script("return document.getElementById('error').hidden")
    browser.click("#reset")
    browser.match()
    browser.change("#source", "invalid layout")
    assert browser.script("return !document.getElementById('error').hidden && document.getElementById('download').disabled")
    browser.click("#reset")
    browser.match()
    source = browser.script("return document.getElementById('source').value")
    browser.change("#source", source.replace("x_mm = 5.0", "x_mm = 6.0", 1))
    assert browser.snapshot()["state"] == "unavailable", browser.snapshot()
    browser.click("#reset")
    for selector, bad_value in [("#height", "0"), ("#dpi", "0"), ("#height", "1.5")]:
        browser.change(selector, bad_value)
        assert browser.script("return !document.getElementById('error').hidden && document.getElementById('download').disabled")
        browser.change("#preset", "76@180", "change")
        browser.match()
    browser.change("#height", "90")
    assert browser.snapshot()["state"] == "unavailable"
    browser.change("#preset", "76@180", "change")
    browser.click('[data-mode="compare"]')
    assert browser.script("return !document.getElementById('native-row').hidden && !document.getElementById('wasm-row').hidden")
    assert browser.script("return document.getElementById('native-canvas').style.width===document.getElementById('wasm-canvas').style.width")
    browser.click("#outlines")
    assert browser.script("return !document.getElementById('wasm-outlines').hidden")
    browser.screenshot("desktop.png")
    browser.click('[data-mode="difference"]')
    assert browser.script("return !document.getElementById('difference-row').hidden && document.getElementById('comparison-result').dataset.differentPixels==='0'")
    browser.click('[data-sample="patch-panel-24-ports"]')
    browser.script("document.getElementById('zoom').value='2'; document.getElementById('zoom').dispatchEvent(new Event('change'))")
    assert browser.script("return document.getElementById('stage').scrollWidth>document.getElementById('stage').clientWidth")
    browser.script("document.getElementById('stage').scrollLeft=100")
    assert browser.script("return document.getElementById('stage').scrollLeft>0")
    browser.click('[data-sample="patch-panel"]')
    browser.script("document.getElementById('zoom').value='1'; document.getElementById('zoom').dispatchEvent(new Event('change'))")
    assert browser.script("const c=document.getElementById('wasm-canvas'); return parseFloat(c.style.width)===c.width")
    browser.script("document.getElementById('zoom').value='fit'; document.getElementById('zoom').dispatchEvent(new Event('change'))")
    browser.click("#download")
    exported = browser.until(lambda: next(temporary.glob("*.png"), None), "PNG download")
    # No fixture PNG has been written yet, so this is the actual browser download.
    browser.until(lambda: exported.stat().st_size > 24, "PNG download completion")
    data = exported.read_bytes()
    assert data[:8] == b"\x89PNG\r\n\x1a\n"
    expected_size = browser.script("const c=document.getElementById('wasm-canvas'); return [c.width,c.height]")
    assert list(struct.unpack(">II", data[16:24])) == expected_size
    print(f"Verified PNG download: {exported.name}", flush=True)
    image, invalid, bad_font, lbx = file_fixtures(temporary)
    browser.file("#file-input", ROOT / "examples/patch-panel.ptl")
    assert browser.snapshot()["state"] == "unavailable"
    assert browser.script("return document.getElementById('layout-name').textContent==='patch-panel.ptl'")
    browser.file("#file-input", invalid)
    assert "Could not open invalid.ptl" in browser.snapshot()["files"]
    assert browser.script("return document.getElementById('error').hidden")
    browser.file("#file-input", image)
    assert browser.script("return document.getElementById('wasm-canvas').width===76 && document.getElementById('wasm-canvas').height===76")
    browser.file("#file-input", lbx)
    assert "Opened import.lbx" in browser.snapshot()["files"], browser.snapshot()
    assert browser.script("return document.getElementById('error').hidden && !document.getElementById('download').disabled"), browser.snapshot()
    browser.click('[data-sample="patch-panel"]')
    for name, value in font_values.items():
        browser.change(f'[data-field="{name}"]', value)
    browser.file("#font-input", replacement_font)
    assert browser.snapshot()["state"] == "unavailable"
    assert browser.script("return !document.getElementById('reset-font').disabled")
    check_font_pixels(browser, "76@180", fallback_boxes_only=True)
    browser.file("#font-input", bad_font)
    assert "Could not open invalid.ttf" in browser.snapshot()["files"]
    assert browser.script("return document.getElementById('error').hidden")
    check_font_pixels(browser, "76@180", fallback_boxes_only=True)
    browser.click("#reset-font")
    browser.click('[data-sample="patch-panel"]')
    browser.match()
    # Exercise the drop handler with real File/DataTransfer objects.
    revision = browser.script("return document.getElementById('stage').dataset.rendered")
    browser.script("const dt=new DataTransfer(); dt.items.add(new File([arguments[0]], 'dropped.ptl')); document.dispatchEvent(new DragEvent('drop', {dataTransfer:dt,bubbles:true,cancelable:true}));", source)
    browser.until(lambda: browser.script("return document.getElementById('stage').dataset.rendered") != revision, "file drop")
    assert "Opened dropped.ptl" in browser.snapshot()["files"]
    assert browser.snapshot()["state"] == "unavailable"
    browser.click('[data-sample="patch-panel"]')
    browser.click('[data-mode="compare"]')
    browser.call("POST", "/window/rect", {"width": 500, "height": 1000})
    browser.until(lambda: browser.script("const stage=document.getElementById('stage'); return stage.scrollWidth<=stage.clientWidth && stage.scrollHeight<=stage.clientHeight"),
                  "fit-to-window after the narrow viewport resize")
    browser.script("window.scrollTo(0,0)")
    browser.screenshot("narrow.png")
    assert browser.script("return window.innerWidth<=500 && document.documentElement.scrollWidth<=window.innerWidth"), "Page overflows the narrow viewport"
    browser.match()
    print("Verified editing, input recovery, file selection/drop, fonts, zoom and narrow layout", flush=True)
    # A corrupted reference tests the positive difference path independently of WASM.
    html = page.read_text()
    pattern = r'(<script id="demo-data" type="application/json">)(.*?)(</script>)'
    match = re.search(pattern, html, re.DOTALL)
    bundle = json.loads(match[2])
    reference = bundle["samples"][0]["references"]["76@180"]
    bits = bytearray(base64.b64decode(reference["bits"]))
    bits[0] ^= 0x80
    reference["bits"] = base64.b64encode(bits).decode()
    fixture = temporary / "one-pixel-difference.html"
    fixture.write_text(html[:match.start(2)] + json_for_html(bundle) + html[match.end(2):])
    browser.open(fixture)
    assert browser.snapshot()["state"] == "mismatch", browser.snapshot()
    assert browser.script("return document.getElementById('comparison-result').dataset.differentPixels==='1'")
    browser.click('[data-mode="difference"]')
    assert browser.script("return Array.from(document.getElementById('difference-canvas').getContext('2d').getImageData(0,0,1,1).data).join(',')==='218,38,110,255'")
    browser.screenshot("difference.png")
    print("Verified one differing pixel and its highlight", flush=True)
    bits[0] ^= 0x80
    reference["bits"] = base64.b64encode(bits).decode()
    original_width, original_height = reference["width"], reference["height"]
    # This sample's packed row stride is unchanged by adding one column.
    assert (original_width + 7) // 8 == (original_width + 8) // 8
    reference["width"] += 1
    reference["height"] -= 1
    dimensions_fixture = temporary / "dimension-difference.html"
    dimensions_fixture.write_text(html[:match.start(2)] + json_for_html(bundle) + html[match.end(2):])
    browser.open(dimensions_fixture)
    assert browser.snapshot()["state"] == "mismatch"
    count = browser.script("return Number(document.getElementById('comparison-result').dataset.differentPixels)")
    assert count == original_width + original_height - 1, count
    reference["width"], reference["height"] = original_width, original_height
    reference["bounds"][0]["x"] += 1
    metadata_fixture = temporary / "bounds-difference.html"
    metadata_fixture.write_text(html[:match.start(2)] + json_for_html(bundle) + html[match.end(2):])
    browser.open(metadata_fixture)
    assert browser.snapshot()["state"] == "mismatch"
    assert browser.script("return document.getElementById('comparison-result').dataset.differentPixels==='0'")
    print("Verified dimension and bounds mismatches", flush=True)
    browser.open(page)
    browser.match()
    assert browser.script("return performance.getEntriesByType('resource').length") == 0


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--geckodriver", default=shutil.which("geckodriver"))
    parser.add_argument("--replacement-font", type=Path,
                        default=Path("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf"))
    parser.add_argument("--page", type=Path, default=OUTPUT / "index.html")
    args = parser.parse_args()
    if not args.geckodriver:
        parser.error("geckodriver is required for verification")
    if not args.replacement_font.is_file():
        parser.error("pass --replacement-font with a local font different from DejaVu Sans")
    page = args.page
    if not page.is_file():
        parser.error("run python3 demo/wasm/build.py first")
    with tempfile.TemporaryDirectory(prefix="firefox-", dir=OUTPUT) as directory:
        with firefox(args.geckodriver, Path(directory)) as browser:
            try:
                verify(browser, page, Path(directory), args.replacement_font)
                check_assets(browser, page, Path(directory))
            except Exception:
                browser.screenshot("failure.png")
                print(browser.snapshot(), flush=True)
                raise
    print("All offline Firefox checks passed.")


if __name__ == "__main__":
    main()
