// SPDX-License-Identifier: MIT
"use strict";

function createAssetPicker(initial, { selectFont, previewIcon, appendIcon, openPack, readBundledAsset, showNotices }) {
  const $ = (id) => document.getElementById(id);
  const fonts = new Map();
  const icons = new Map();
  const groups = new Map();
  const origins = { page: "HTML", wasm: "WASM", pack: "Asset pack", file: "Local file" };
  const svgNamespace = "http://www.w3.org/2000/svg";
  const svgElements = new Set(["svg", "g", "path", "rect", "circle", "ellipse", "line",
    "polyline", "polygon", "defs", "linearGradient", "radialGradient", "stop",
    "clipPath", "mask", "title", "desc", "metadata"]);
  const parser = new DOMParser();
  const pageSize = 24;
  let page = 0;
  let activeFont;
  let localCount = 0;

  function iconDocument(svg) {
    const document = parser.parseFromString(svg, "image/svg+xml");
    const root = document.documentElement;
    if (document.doctype || root.namespaceURI !== svgNamespace || root.localName !== "svg") {
      throw new Error("Each icon must be a standalone SVG.");
    }
    const viewport = (root.getAttribute("viewBox") ?? "").trim().split(/[\s,]+/).map(Number);
    if (viewport.length !== 4 || !viewport.every(Number.isFinite) ||
        viewport[2] <= 0 || viewport[3] <= 0) {
      throw new Error("An icon has an invalid SVG viewBox.");
    }
    for (const node of document.querySelectorAll("*")) {
      if (node.namespaceURI !== svgNamespace || !svgElements.has(node.localName)) {
        throw new Error("The SVG uses an unsupported element.");
      }
      for (const attribute of node.attributes) {
        const name = attribute.localName.toLowerCase();
        // A pack consists of offline artwork. Gradients and masks may reference
        // IDs in the same SVG.
        const value = attribute.value.replace(/url\(\s*['"]?#[A-Za-z0-9_.:-]+['"]?\s*\)/gi, "");
        if (name.startsWith("on") || name === "href" ||
            (name === "style" && /[@\\]/.test(value)) || /url\s*\(/i.test(value)) {
          throw new Error("The SVG references active content or an external resource.");
        }
      }
    }
    return root;
  }

  function encodeIcon(icon) {
    if (!icon.attribution) return new TextEncoder().encode(icon.svg);
    const root = iconDocument(icon.svg);
    const doc = root.ownerDocument;
    const metadata = doc.createElementNS(svgNamespace, "metadata");
    metadata.setAttribute("id", "ptouch-icon-credit");
    const title = doc.createElementNS(svgNamespace, "title");
    const { name, author, license, source, changes, notices } = icon.attribution;
    title.textContent = [icon.name, name, author, license, source, changes].filter(Boolean).join(" · ");
    const notice = doc.createElementNS(svgNamespace, "desc");
    notice.textContent = notices;
    metadata.append(title, notice);
    root.prepend(metadata);
    return new TextEncoder().encode(new XMLSerializer().serializeToString(root));
  }

  function validCredit(credit) {
    return credit && ["name", "author", "license", "source", "provenance", "notices", "changes"]
      .every((key) => typeof credit[key] === "string") &&
      credit.name && credit.author && credit.license && /^https:\/\//.test(credit.source) && credit.notices;
  }

  function addPack(pack, origin = "pack") {
    if (pack?.version !== 1 || typeof pack.name !== "string" || !pack.name.trim() ||
        !Array.isArray(pack.fonts) || !Array.isArray(pack.icons) || !pack.credits ||
        !(pack.fonts.length || pack.icons.length)) {
      throw new Error("Choose a version 1 font or icon pack.");
    }
    const pending = [];
    for (const [entries, known] of [[pack.fonts, fonts], [pack.icons, icons]]) {
      const ids = new Set();
      for (const entry of entries) {
        if (!entry || typeof entry.id !== "string" || !/^[a-z0-9][a-z0-9:_-]*$/i.test(entry.id) ||
            typeof entry.name !== "string" || !entry.name.trim() || ids.has(entry.id)) {
          throw new Error("The pack contains an invalid asset or missing credit.");
        }
        const attribution = Object.hasOwn(pack.credits, entry.credit) ? pack.credits[entry.credit] : null;
        if (!(origin === "wasm" && entry.credit == null) && !validCredit(attribution)) {
          throw new Error("The pack contains an invalid asset or missing credit.");
        }
        ids.add(entry.id);
        const asset = { ...entry, attribution, origin };
        if (origin === "wasm" && known === icons) {
          asset.svg = new TextDecoder("utf-8", { fatal: true }).decode(readBundledAsset(entry.id));
        }
        const previous = known.get(entry.id);
        if (previous) {
          if (JSON.stringify(previous) !== JSON.stringify({ ...asset, origin: previous.origin })) {
            throw new Error("The asset " + entry.id + " is already loaded with different data.");
          }
          continue;
        }
        if (known === icons) {
          if (typeof asset.svg !== "string" || !Array.isArray(entry.keywords) ||
              !entry.keywords.every((keyword) => typeof keyword === "string")) {
            throw new Error("The pack contains invalid icon data.");
          }
          iconDocument(asset.svg);
        } else if (origin !== "wasm" && (typeof entry.bytes !== "string" || !entry.bytes ||
                   entry.bytes.length % 4 || !/^[A-Za-z0-9+/]+={0,2}$/.test(entry.bytes))) {
          throw new Error("The pack contains invalid font bytes.");
        }
        pending.push([known, asset]);
      }
    }

    for (const [known, asset] of pending) {
      known.set(asset.id, asset);
      if (known === icons) groups.set(asset.credit ?? "wasm", asset.attribution?.name ?? "WASM assets");
    }
    refreshChoices();
    showNotices([...new Set([...fonts.values(), ...icons.values()].map((asset) => asset.attribution)
      .filter(Boolean).map((c) => c.name + "\n" + c.source + "\n\n" + c.notices))]);
  }

  function refreshChoices() {
    const currentGroup = $("icon-group").value;
    $("font-choice").replaceChildren(...Array.from(fonts.values(), (font) =>
      new Option(font.name + " · " + origins[font.origin], font.id)));
    if (activeFont) $("font-choice").value = activeFont;
    $("icon-group").replaceChildren(new Option("All sets", ""),
      ...Array.from(groups, ([id, name]) => new Option(name, id)));
    $("icon-group").value = currentGroup;
    if ($("asset-dialog").open && !$("icons-panel").hidden) showIconPage();
    describeFont();
  }

  function describeFont() {
    const credit = fonts.get($("font-choice").value)?.attribution;
    $("font-credit").textContent = credit ? [credit.author, credit.license].join(" · ") : "";
  }

  function addLocalFont(bytes, name) {
    const id = "local:" + localCount;
    const font = { id, name, localBytes: bytes, origin: "file" };
    selectFont(font);
    localCount++;
    fonts.set(id, font);
    activeFont = id;
    refreshChoices();
  }

  function useFont(id) {
    const font = fonts.get(id);
    if (!font) throw new Error("Choose a font.");
    selectFont(font);
    activeFont = id;
    $("font-choice").value = id;
    describeFont();
  }

  function normalize(text) {
    return text.toLowerCase().replace(/[-_]+/g, " ");
  }

  function showIconPage() {
    const query = normalize($("icon-search").value).trim().split(/\s+/).filter(Boolean);
    const group = $("icon-group").value;
    const results = [...icons.values()].filter((icon) => {
      if (group && (icon.credit ?? "wasm") !== group) return false;
      const search = normalize([icon.name, icon.attribution?.name, ...icon.keywords].join(" "));
      return query.every((term) => search.includes(term));
    });
    const lastPage = Math.max(0, Math.ceil(results.length / pageSize) - 1);
    page = Math.min(page, lastPage);
    const tiles = results.slice(page * pageSize, (page + 1) * pageSize).map((icon) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "icon-tile";
      button.dataset.icon = icon.id;
      button.title = [icon.attribution?.name, icon.attribution?.license, origins[icon.origin]]
        .filter(Boolean).join(" · ");
      const canvas = document.createElement("canvas");
      canvas.setAttribute("aria-hidden", "true");
      const title = document.createElement("span");
      title.textContent = normalize(icon.name) + (icon.origin === "wasm" ? " · WASM" : "");
      title.className = "icon-title";
      try {
        previewIcon(canvas, new TextEncoder().encode(icon.svg));
      } catch (error) {
        button.disabled = true;
        button.title = String(error);
      }
      button.append(canvas, title);
      button.addEventListener("click", () => {
        try {
          appendIcon(icon, encodeIcon(icon));
          $("asset-dialog").close();
        } catch (error) {
          $("asset-message").textContent = error.message || String(error);
        }
      });
      return button;
    });
    $("icon-results").replaceChildren(...tiles);
    $("icon-count").textContent = results.length
      ? "Page " + (page + 1) + " of " + (lastPage + 1) + " · " + results.length + " icons"
      : "No matching icons";
    $("icon-back").disabled = page === 0;
    $("icon-next").disabled = page === lastPage;
  }

  $("icon-back").addEventListener("click", () => { page--; showIconPage(); });
  $("icon-next").addEventListener("click", () => { page++; showIconPage(); });
  for (const [id, event] of [["icon-search", "input"], ["icon-group", "change"]]) {
    $(id).addEventListener(event, () => { page = 0; showIconPage(); });
  }
  for (const tab of document.querySelectorAll("[data-assets-tab]")) {
    tab.addEventListener("click", () => {
      const icons = tab.dataset.assetsTab === "icons";
      $("fonts-panel").hidden = icons;
      $("icons-panel").hidden = !icons;
      document.querySelectorAll("[data-assets-tab]").forEach((button) => {
        button.setAttribute("aria-pressed", button === tab);
      });
      if (icons) showIconPage();
    });
  }

  $("font-choice").addEventListener("change", () => {
    try {
      useFont($("font-choice").value);
      $("asset-message").textContent = "";
    } catch (error) {
      $("font-choice").value = activeFont;
      $("asset-message").textContent = error.message || String(error);
    }
  });
  $("open-pack").addEventListener("click", () => $("pack-input").click());
  $("pack-input").addEventListener("change", () => openPack($("pack-input").files));
  $("assets-open").addEventListener("click", () => {
    $("asset-message").textContent = "";
    $("asset-dialog").showModal();
    if (!$("icons-panel").hidden) showIconPage();
  });

  addPack(initial, "page");
  activeFont = $("font-choice").value;
  return { addPack, addLocalFont, useFont };
}
