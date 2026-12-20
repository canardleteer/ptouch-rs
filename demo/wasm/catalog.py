# SPDX-License-Identifier: MIT
"""Convert pinned upstream assets to the viewer's version 1 asset pack."""

import base64
from collections import defaultdict
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
from xml.sax.saxutils import quoteattr
from zipfile import ZipFile

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.ttLib import TTFont


ROOT = Path(__file__).resolve().parents[2]
ASSETS = ROOT / "demo/wasm/assets"
FALLBACKS = ROOT / "crates/ptouch-render/assets/fonts"
DEFAULT_FONT = "dejavu-sans"
LABLER = "https://github.com/toolicious/labler/tree/68d8110fdfcf47c1fa98475eed4931cdece8ea36"
FONT_ENTRIES = (
    (DEFAULT_FONT, "DejaVu Sans", "fonts/DejaVuSans.ttf", "dejavu"),
    ("atkinson-hyperlegible", "Atkinson Hyperlegible", "fonts/AtkinsonHyperlegible-Regular.ttf", "atkinsonhyperlegible"),
    ("ibm-plex-mono", "IBM Plex Mono", "fonts/IBMPlexMono-Regular.ttf", "ibmplexmono"),
    ("bree-serif", "Bree Serif", "fonts/BreeSerif-Regular.ttf", "breeserif"),
    ("firacode-nerd-font-mono", "FiraCode Nerd Font Mono", "fonts/FiraCodeNerdFontMono-Regular.ttf", "firacode"),
)
LABLER_FONTS = (
    ("caveat", "Caveat"),
    ("comfortaa", "Comfortaa"),
    ("oswald", "Oswald"),
    ("pacifico", "Pacifico"),
    ("zilla_slab", "Zilla Slab"),
)
STARTERS = {
    "fa7-solid": ("bolt", "flask", "plug", "terminal", "wrench"),
    "octicon": ("flame-24", "package-24", "tag-24", "tools-24"),
    "devicons": ("docker", "python", "rust", "typescript"),
    "material-icons": ("bolt", "inventory_2", "label", "science", "warning"),
}


def encode(data):
    return base64.b64encode(data).decode("ascii")


def json_text(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def standalone_svg(width, height, body, left=0, top=0):
    # Iconify uses a CSS default foreground. Give the standalone SVG its own.
    return (f'<svg xmlns="http://www.w3.org/2000/svg" '
            f'viewBox="{left} {top} {width} {height}" color="#000">{body}</svg>')


def icon_entry(group, name, svg, keywords=()):
    return {"id": f"{group}:{name}", "name": name, "svg": svg,
            "keywords": list(keywords), "credit": group}


def iconify_entries(group, data):
    """Use the original viewports and index exact-shape aliases as keywords."""
    aliases = defaultdict(list)
    for name, alias in data.get("aliases", {}).items():
        if set(alias) == {"parent"}:
            aliases[alias["parent"]].append(name)
    for name, icon in data["icons"].items():
        w = icon.get("width", data.get("width", 16))
        h = icon.get("height", data.get("height", 16))
        left = icon.get("left", data.get("left", 0))
        top = icon.get("top", data.get("top", 0))
        if any(icon.get(key) or data.get(key) for key in ("hFlip", "vFlip", "rotate")):
            raise ValueError(f"{group}:{name} has an unhandled Iconify transform")
        yield icon_entry(group, name, standalone_svg(w, h, icon["body"], left, top),
                         sorted(aliases[name]))


def devicon_entries(zip_bytes):
    with ZipFile(BytesIO(zip_bytes)) as packed:
        for file in sorted(packed.namelist()):
            if file.endswith(".svg"):
                yield icon_entry("devicons", Path(file).stem, packed.read(file).decode("utf-8"))


def material_entries(font_bytes, index):
    """Use the exact LaBLEr index and the corresponding Google glyph outlines."""
    with TTFont(BytesIO(font_bytes)) as font:
        cmap = font.getBestCmap()
        glyphs = font.getGlyphSet()
        em = font["head"].unitsPerEm
        ascent = font["hhea"].ascent
        seen = set()
        for line in index.splitlines():
            name, codepoint, keywords = line.split("\t")
            if name in seen or int(codepoint, 16) not in cmap:
                raise ValueError(f"Invalid LaBLEr Material Icons entry {name}")
            seen.add(name)
            glyph = glyphs[cmap[int(codepoint, 16)]]
            path = SVGPathPen(glyphs)
            glyph.draw(path)
            outline = path.getCommands()
            if not outline:
                raise ValueError(f"LaBLEr Material Icons entry {name} has no outline")
            body = (f'<path d={quoteattr(outline)} '
                    f'transform="translate(0 {ascent}) scale(1 -1)"/>')
            yield icon_entry("material-icons", name, standalone_svg(em, em, body),
                             keywords.split(","))


def pack(name, fonts, icons, credits):
    used = {entry["credit"] for entry in fonts + icons}
    return {"version": 1, "name": name, "fonts": fonts, "icons": icons,
            "credits": {key: credits[key] for key in sorted(used)}}


def build_catalog():
    sources = json.loads((ASSETS / "sources.json").read_text(encoding="utf-8"))

    def asset_path(file):
        location = sources[file].get("path")
        return ROOT / location if location else ASSETS / file

    def checked(file):
        content = asset_path(file).read_bytes()
        if sha256(content).hexdigest() != sources[file]["sha256"]:
            raise ValueError(f"Asset digest mismatch for {file}")
        return content

    def note(id):
        return checked(f"notices/{id}.txt").decode("utf-8")

    def credit(name, author, license, source, input_file, notices, changes=""):
        return {"name": name, "author": author, "license": license, "source": source,
                "provenance": sources[input_file]["url"], "notices": notices, "changes": changes}

    credits = {
        "dejavu": credit("DejaVu Sans", "Bitstream, DejaVu contributors, and Tavmjong Bah",
                         "Bitstream Vera and Arev font licenses", "https://dejavu-fonts.github.io/",
                         "fonts/DejaVuSans.ttf", note("dejavu")),
        "firacode": credit("FiraCode Nerd Font Mono", "Fira Code and Nerd Fonts contributors",
                           "OFL-1.1 with glyph notices", "https://github.com/ryanoasis/nerd-fonts/releases/tag/v3.5.1",
                           "fonts/FiraCodeNerdFontMono-Regular.ttf",
                           note("firacode") + "\n\n" + "\n\n".join(
                               checked(file).decode("utf-8") for file in sorted(sources)
                               if file.startswith("notices/nerd-"))),
        "labler-fonts": credit("LaBLEr text fonts", "Caveat, Comfortaa, Oswald, Pacifico, and Zilla Slab authors",
                               "OFL-1.1", LABLER, "labler/caveat.ttf", note("labler-fonts")),
        "fa7-solid": credit("Font Awesome Free Solid", "Fonticons, Inc.", "CC-BY-4.0",
                            "https://fontawesome.com/license/free", "iconify/fa7-solid.json", note("fa7-solid"),
                            "Packaged as a standalone SVG from Iconify data."),
        "octicon": credit("Octicons", "GitHub, Inc.", "MIT", "https://github.com/primer/octicons#license",
                         "iconify/octicon.json", note("octicon") + "\nGitHub logo terms: https://github.com/logos\n",
                         "Packaged as a standalone SVG from Iconify data."),
        "devicons": credit("Devicons", "Devicons contributors", "MIT", "https://github.com/vorillaz/devicons",
                          "devicons/monochrome.zip", note("devicons")),
        "material-icons": credit("Material Icons", "Google LLC", "Apache-2.0",
                                "https://github.com/google/material-design-icons",
                                "material/material_icons.ttf", note("material-icons"),
                                "Converted from the LaBLEr v1.4.0 Material Icons font to SVG."),
    }
    for id, author, file in (
        ("atkinsonhyperlegible", "Braille Institute of America, Inc.", FONT_ENTRIES[1][2]),
        ("ibmplexmono", "IBM", FONT_ENTRIES[2][2]),
        ("breeserif", "TypeTogether", FONT_ENTRIES[3][2]),
    ):
        credits[id] = credit(next(name for _, name, _, key in FONT_ENTRIES if key == id),
                             author, "OFL-1.1", f"https://github.com/google/fonts/tree/main/ofl/{id}",
                             file, note(id))

    font_paths = {}
    def font_entry(id, name, file, group):
        font_paths[id] = asset_path(file)
        content = checked(file)
        return {"id": id, "name": name, "bytes": encode(content), "credit": group,
                "sha256": sources[file]["sha256"]}

    fonts = [font_entry(*entry) for entry in FONT_ENTRIES]
    labler_fonts = [font_entry("labler:" + id.replace("_", "-"), name, f"labler/{id}.ttf", "labler-fonts")
                    for id, name in LABLER_FONTS]
    common_icons = []
    for group in ("fa7-solid", "octicon"):
        common_icons.extend(iconify_entries(group, json.loads(checked(f"iconify/{group}.json"))))
    common_icons.extend(devicon_entries(checked("devicons/monochrome.zip")))
    material_icons = list(material_entries(checked("material/material_icons.ttf"),
                                           checked("material/material_icons.txt").decode("utf-8")))
    if len(material_icons) != 2122:
        raise ValueError("The LaBLEr v1.4.0 icon pack must include all 2,122 indexed glyphs")
    icons_by_id = {icon["id"]: icon for icon in common_icons + material_icons}
    starter = [icons_by_id[f"{group}:{id}"] for group, ids in STARTERS.items() for id in ids]
    return (
        pack("Built-in assets", fonts, starter, credits),
        pack("Font Awesome, Octicons, and Devicons", [], common_icons, credits),
        pack("LaBLEr v1.4.0", labler_fonts, material_icons, credits),
        font_paths,
    )


def fallback_assets():
    fonts = [
        ("Droid Sans Fallback", "DroidSansFallback.ttf", "DroidSansFallback-Apache2.0.txt"),
        ("Noto Emoji", "NotoEmoji.ttf", "NotoEmoji-OFL.txt"),
    ]
    return [{"name": name, "bytes": encode((FALLBACKS / file).read_bytes()),
             "notices": (FALLBACKS / notice).read_text(encoding="utf-8")}
            for name, file, notice in fonts]
