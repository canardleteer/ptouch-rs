// SPDX-License-Identifier: MIT
"use strict";

(() => {
  const $ = (id) => document.getElementById(id);
  const bundle = JSON.parse($("demo-data").textContent);
  const decode = (encoded) => typeof Uint8Array.fromBase64 === "function"
    ? Uint8Array.fromBase64(encoded) : Uint8Array.from(atob(encoded), (c) => c.charCodeAt(0));
  const defaultFont = decode(bundle.assets.fonts.find((font) => font.id === bundle.defaultFont).bytes);
  const fallbackFonts = bundle.fallbacks.map((font) => decode(font.bytes));
  const utf8 = new TextDecoder("utf-8", { fatal: true });
  const message = (error) => error.message || String(error);
  const equal = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  const state = {
    renderer: null, sample: null, kind: "ptl", source: "", image: null,
    name: "", values: {}, fieldNames: [], fontId: bundle.defaultFont,
    mode: "wasm", wasm: null, native: null, difference: null, timer: null,
  };
  let picker;
  let fileQueue = Promise.resolve();

  function unpack(reference) {
    if (reference.error) return null;
    const bits = decode(reference.bits);
    const stride = Math.ceil(reference.width / 8);
    const rgba = new Uint8ClampedArray(reference.width * reference.height * 4);
    for (let y = 0; y < reference.height; y++) {
      for (let x = 0; x < reference.width; x++) {
        const offset = (y * reference.width + x) * 4;
        const value = bits[y * stride + (x >> 3)] & (0x80 >> (x & 7)) ? 0 : 255;
        rgba.set([value, value, value, 255], offset);
      }
    }
    return { width: reference.width, height: reference.height, rgba,
      bounds: reference.bounds, diagnostics: reference.diagnostics };
  }

  function draw(canvas, image) {
    canvas.width = image.width;
    canvas.height = image.height;
    canvas.getContext("2d").putImageData(new ImageData(image.rgba, image.width, image.height), 0, 0);
  }

  function drawOutlines(canvas, image) {
    canvas.width = image.width;
    canvas.height = image.height;
    const context = canvas.getContext("2d");
    context.strokeStyle = "#16866dcc";
    context.lineWidth = 1;
    for (const bounds of image.bounds) {
      context.strokeRect(bounds.x + 0.5, bounds.y + 0.5,
        Math.max(0, bounds.width - 1), Math.max(0, bounds.height - 1));
    }
  }

  // Compare at the same origin, counting missing pixels as differences too.
  function difference(a, b) {
    const width = Math.max(a.width, b.width);
    const height = Math.max(a.height, b.height);
    const rgba = new Uint8ClampedArray(width * height * 4);
    let count = 0;
    for (let y = 0; y < height; y++) {
      for (let x = 0; x < width; x++) {
        const inA = x < a.width && y < a.height;
        const inB = x < b.width && y < b.height;
        const ai = (y * a.width + x) * 4;
        const bi = (y * b.width + x) * 4;
        const changed = inA !== inB || (inA && inB && (
          a.rgba[ai] !== b.rgba[bi] || a.rgba[ai + 1] !== b.rgba[bi + 1]
          || a.rgba[ai + 2] !== b.rgba[bi + 2] || a.rgba[ai + 3] !== b.rgba[bi + 3]));
        let color;
        if (changed) {
          count++;
          color = [218, 38, 110, 255];
        } else {
          const value = inA && a.rgba[ai] === 0 ? 191 : 255;
          color = [value, value, value, 255];
        }
        rgba.set(color, (y * width + x) * 4);
      }
    }
    return { width, height, rgba, count };
  }

  function fields(names) {
    if (equal(names, state.fieldNames)) return;
    state.fieldNames = names;
    const container = $("fields");
    container.replaceChildren();
    if (!names.length) {
      const hint = document.createElement("p");
      hint.className = "muted";
      hint.textContent = state.kind === "image" ? "Images have no template fields." : "This layout has no template fields. Edit its source below.";
      container.append(hint);
    }
    names.forEach((name, index) => {
      const label = document.createElement("label");
      const input = document.createElement("textarea");
      input.id = `field-${index}`;
      input.dataset.field = name;
      input.rows = 1;
      input.value = state.values[name] ?? "";
      label.htmlFor = input.id;
      label.textContent = name;
      input.addEventListener("input", () => {
        state.values[name] = input.value;
        schedule();
      });
      container.append(label, input);
    });
  }

  function referenceFor(height, dpi) {
    const sample = state.sample;
    const references = state.fontId === bundle.defaultFont
      ? sample?.references : sample?.fontReferences[state.fontId];
    const key = `${height}@${dpi}`;
    let reason;
    if (!sample || state.kind !== "ptl") reason = "custom file";
    else if (!references) reason = "font has no native references";
    else if (state.source !== sample.source) reason = "layout source edited";
    else if (state.fieldNames.some((name) => (state.values[name] ?? "") !== (sample.values[name] ?? ""))) reason = "template values edited";
    else if (!references[key]) reason = "custom height or DPI";
    if (reason) {
      $("reference-detail").textContent = `Native reference unavailable: ${reason}. References cover the original samples and values at the four output presets.`;
      return null;
    }
    $("reference-detail").textContent = "Matching native reference uses the same layout, template values, font bytes, printable height and DPI.";
    return references[key];
  }

  function comparison(status, text, count) {
    const result = $("comparison-result");
    result.dataset.state = status;
    result.textContent = text;
    if (count === undefined) delete result.dataset.differentPixels;
    else result.dataset.differentPixels = count;
  }

  function readDimensions() {
    const height = Number($("height").value);
    const dpi = Number($("dpi").value);
    if (!Number.isInteger(height) || height < 1 || height > 4096) throw new Error("Printable height must be an integer from 1 to 4096 dots.");
    if (!Number.isInteger(dpi) || dpi < 1 || dpi > 65535) throw new Error("DPI must be an integer from 1 to 65535.");
    $("preset").value = bundle.presets.some((p) => p.height === height && p.dpi === dpi) ? `${height}@${dpi}` : "custom";
    return { height, dpi };
  }

  function render() {
    clearTimeout(state.timer);
    state.wasm = state.native = state.difference = null;
    $("error").hidden = true;
    $("download").disabled = true;
    $("save-ptl").disabled = true;
    $("icon-credits").hidden = true;
    $("copy-status").textContent = "";
    $("pixels").textContent = $("physical").textContent = $("element-count").textContent = "—";
    $("diagnostics").replaceChildren();
    let layout;
    let preview;
    let reference;
    try {
      const { height, dpi } = readDimensions();
      if (state.kind === "ptl") {
        layout = state.renderer.parse(state.source);
        fields(layout.placeholders);
        state.fieldNames.forEach((name) => layout.setValue(name, state.values[name] ?? ""));
      } else fields([]);
      reference = referenceFor(height, dpi);
      preview = state.kind === "image"
        ? state.renderer.renderImage(state.image, height)
        : state.renderer.render(layout, height, dpi);
      const objects = preview.bounds;
      const bounds = objects.map((b) => ({ element_index: b.element_index,
        x: b.x, y: b.y, width: b.width, height: b.height }));
      objects.forEach((b) => b.free());
      state.wasm = { width: preview.width, height: preview.height, rgba: preview.rgba(),
        bounds, diagnostics: preview.diagnostics };
      draw($("wasm-canvas"), state.wasm);
      drawOutlines($("wasm-outlines"), state.wasm);
      $("pixels").textContent = `${preview.width.toLocaleString()} × ${preview.height.toLocaleString()} px`;
      $("physical").textContent = `${(preview.width * 25.4 / dpi).toFixed(2)} × ${(preview.height * 25.4 / dpi).toFixed(2)} mm`;
      $("element-count").textContent = bounds.length;
      $("download").disabled = false;
      if (layout) {
        $("save-ptl").disabled = false;
        const credits = [...new Set(layout.iconCredits)];
        $("credit-text").value = credits.join("\n");
        $("icon-credits").hidden = !credits.length;
      }
      const notes = state.wasm.diagnostics.length ? state.wasm.diagnostics : ["Rendered successfully. No clipping diagnostics."];
      for (const text of notes) {
        const item = document.createElement("li");
        item.textContent = text;
        $("diagnostics").append(item);
      }
      if (reference && !reference.error) {
        state.native = unpack(reference);
        state.difference = difference(state.wasm, state.native);
        draw($("native-canvas"), state.native);
        drawOutlines($("native-outlines"), state.native);
        draw($("difference-canvas"), state.difference);
        const metadataMatch = equal(bounds, reference.bounds) && equal(state.wasm.diagnostics, reference.diagnostics);
        const dimensionsMatch = state.wasm.width === state.native.width && state.wasm.height === state.native.height;
        const match = state.difference.count === 0 && metadataMatch && dimensionsMatch;
        const suffix = !dimensionsMatch ? " · dimensions differ" : metadataMatch ? " · bounds & notes match" : " · bounds or notes differ";
        const count = state.difference.count;
        comparison(match ? "match" : "mismatch", `${count.toLocaleString()} ${count === 1 ? "pixel differs" : "pixels differ"}${suffix}`, count);
      } else if (reference) comparison("mismatch", "Native expected an error; WASM rendered a bitmap");
      else comparison("unavailable", "Native reference unavailable");
    } catch (error) {
      const text = message(error);
      $("error").textContent = text;
      $("error").hidden = false;
      if (reference?.error) {
        const matches = reference.error === text;
        comparison(matches ? "match" : "mismatch", matches ? "Expected layout error · matches native" : "Layout error differs from native");
        if (!matches) $("reference-detail").textContent = `Native error: ${reference.error}`;
      } else if (reference) comparison("mismatch", "WASM failed; native reference rendered successfully");
      else {
        comparison("unavailable", "Preview unavailable");
        $("reference-detail").textContent = "Correct the input to render again. Native comparisons require an unchanged sample and a matching preset.";
      }
    } finally {
      preview?.free();
      layout?.free();
      display();
      $("stage").dataset.rendered = String(Number($("stage").dataset.rendered || 0) + 1);
    }
  }

  function display() {
    const hasNative = Boolean(state.native);
    const wasm = Boolean(state.wasm) && (state.mode !== "difference" || !hasNative);
    const native = hasNative && state.mode === "compare";
    const diff = hasNative && state.mode === "difference";
    $("wasm-row").hidden = !wasm;
    $("native-row").hidden = !native;
    $("difference-row").hidden = !diff;
    $("empty-state").hidden = Boolean(state.wasm) && (state.mode === "wasm" || hasNative);
    $("empty-state").textContent = !state.wasm ? "No preview. See rendering notes below." : "No matching native reference. Showing the live WASM preview.";
    document.querySelectorAll("[data-mode]").forEach((button) => button.setAttribute("aria-pressed", button.dataset.mode === state.mode));
    ["wasm", "native"].forEach((name) => { $(`${name}-outlines`).hidden = !$("outlines").checked; });
    const images = [wasm && state.wasm, native && state.native, diff && state.difference].filter(Boolean);
    if (!images.length) {
      $("zoom-value").textContent = "—";
      return;
    }
    const width = Math.max(...images.map((image) => image.width));
    const totalHeight = images.reduce((sum, image) => sum + image.height, 0);
    const fit = Math.min(8, Math.max(0.001, ($("stage").clientWidth - 64) / width),
      Math.max(0.001, ($("stage").clientHeight - 64 - images.length * 24) / totalHeight));
    const scale = $("zoom").value === "fit" ? fit : Number($("zoom").value);
    for (const [name, image] of [["wasm", state.wasm], ["native", state.native], ["difference", state.difference]]) {
      if (!image) continue;
      const row = $(`${name}-row`);
      row.style.width = `${width * scale}px`;
      for (const canvas of row.querySelectorAll("canvas")) {
        canvas.style.width = `${image.width * scale}px`;
        canvas.style.height = `${image.height * scale}px`;
      }
    }
    $("zoom-value").textContent = `${Math.round(scale * 100)}%`;
  }

  function schedule() {
    clearTimeout(state.timer);
    // The existing pixels no longer describe the edited input.
    $("download").disabled = true;
    $("save-ptl").disabled = true;
    comparison("pending", "Rendering…");
    state.timer = setTimeout(render, 160);
  }

  function loadSample(sample) {
    state.sample = sample;
    state.kind = "ptl";
    state.source = sample.source;
    state.values = { ...sample.values };
    state.fieldNames = null;
    state.name = sample.title;
    $("file-message").textContent = "";
    updateDocument();
  }

  function updateDocument() {
    $("layout-name").textContent = state.name;
    $("source-kind").textContent = state.kind === "image" ? "image" : ".ptl";
    $("source").value = state.source;
    $("source-details").hidden = state.kind === "image";
    $("reset").disabled = !state.sample;
    document.querySelectorAll(".sample").forEach((button) => button.setAttribute("aria-pressed", button.dataset.sample === state.sample?.id));
    $("stage").scrollLeft = 0;
    render();
  }

  function replaceFont(font) {
    const bytes = font.origin === "wasm" ? null :
      font.localBytes ?? (font.id === bundle.defaultFont ? defaultFont : decode(font.bytes));
    const next = font.origin === "wasm"
      ? wasm_bindgen.Renderer.fromBundledFont(font.id, fallbackFonts)
      : new wasm_bindgen.Renderer(bytes, fallbackFonts);
    const previous = state.renderer;
    state.renderer = next;
    previous.free();
    const isDefault = font.id === bundle.defaultFont || (bytes?.length === defaultFont.length &&
      bytes.every((value, i) => value === defaultFont[i]));
    state.fontId = isDefault ? bundle.defaultFont : font.id;
    $("font-name").textContent = font.name;
    $("reset-font").disabled = isDefault;
    render();
  }

  function appendIcon(icon, bytes) {
    if (state.kind !== "ptl") throw new Error("Open a label layout to add an icon.");
    const { height, dpi } = readDimensions();
    let layout, before, edited, after;
    try {
      layout = state.renderer.parse(state.source);
      for (const name of layout.placeholders) layout.setValue(name, state.values[name] ?? "");
      before = state.renderer.render(layout, height, dpi);
      const mmPerDot = 25.4 / dpi;
      const gap = Math.max(1, Math.round(1 / mmPerDot));
      const iconHeight = Math.max(1, Math.min(Math.round(6 / mmPerDot), Math.floor(height * 0.8)));
      edited = state.renderer.appendImage(layout, bytes, icon.id + ".svg",
        (before.width + gap) * mmPerDot, Math.floor((height - iconHeight) / 2) * mmPerDot,
        iconHeight * mmPerDot);
      after = state.renderer.render(edited, height, dpi);
      state.source = edited.toPtl();
      $("source").value = state.source;
      $("file-message").textContent = "Added " + icon.name.replace(/[-_]/g, " ") + ".";
    } finally {
      after?.free();
      edited?.free();
      before?.free();
      layout?.free();
    }
    render();
  }

  function previewIcon(canvas, bytes) {
    const preview = state.renderer.renderImage(bytes, 27);
    try {
      draw(canvas, { width: preview.width, height: preview.height, rgba: preview.rgba() });
    } finally { preview.free(); }
  }

  function queueFiles(files) {
    const batch = Array.from(files);
    if (batch.length) fileQueue = fileQueue.then(() => loadFiles(batch));
  }

  async function loadFiles(files) {
    // Apply fonts first when a font and a layout are dropped together.
    const ordered = Array.from(files).sort((a, b) => Number(!/\.(ttf|otf|ttc)$/i.test(a.name)) - Number(!/\.(ttf|otf|ttc)$/i.test(b.name)));
    const notices = [];
    for (const file of ordered) {
      let layout;
      try {
        const extension = file.name.split(".").pop().toLowerCase();
        if (extension === "json" && file.size > 32 * 1024 * 1024) {
          throw new Error("An asset pack must be 32 MiB or smaller.");
        }
        const bytes = new Uint8Array(await file.arrayBuffer());
        if (extension === "json") picker.addPack(JSON.parse(utf8.decode(bytes)));
        else if (["ttf", "otf", "ttc"].includes(extension)) picker.addLocalFont(bytes, file.name);
        else if (extension === "ptl" || extension === "lbx") {
          const text = extension === "ptl" ? utf8.decode(bytes) : "";
          layout = extension === "lbx" ? wasm_bindgen.Layout.fromLbx(bytes) : state.renderer.parse(text);
          const warnings = layout.warnings;
          const source = extension === "lbx" ? layout.toPtl() : text;
          state.sample = null;
          state.kind = "ptl";
          state.name = file.name;
          state.source = source;
          state.values = {};
          state.fieldNames = null;
          notices.push(...warnings);
        } else if (["png", "jpg", "jpeg", "gif", "bmp", "tif", "tiff", "webp", "svg", "avif", "ico"].includes(extension)) {
          // Validate before replacing the current document.
          const preview = state.renderer.renderImage(bytes, readDimensions().height);
          preview.free();
          state.sample = null;
          state.kind = "image";
          state.name = file.name;
          state.image = bytes;
          state.source = "";
          state.fieldNames = null;
        } else throw new Error("Choose a layout, image, TTF, OTF, TTC, or JSON asset pack.");
        notices.push(`Opened ${file.name}.`);
      } catch (error) { notices.push(`Could not open ${file.name}: ${message(error)}`); }
      finally { layout?.free(); }
    }
    updateDocument();
    $("file-message").textContent = notices.join("\n");
    $("asset-message").textContent = notices.join("\n");
    $("file-input").value = $("font-input").value = $("pack-input").value = "";
  }

  function downloadFile(blob, filename) {
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = filename;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }

  function downloadLink({ name, url }) {
    const link = document.createElement("a");
    link.textContent = name;
    link.href = url;
    link.download = url.split("/").pop();
    return link;
  }

  function setup() {
    wasm_bindgen.initSync({ module: decode(bundle.wasm) });
    state.renderer = new wasm_bindgen.Renderer(defaultFont, fallbackFonts);
    picker = createAssetPicker(bundle.assets, {
      selectFont: replaceFont, previewIcon, appendIcon, openPack: queueFiles,
      readBundledAsset: (id) => wasm_bindgen.Renderer.bundledAsset(id),
      showNotices: (notices) => {
        $("licenses").textContent = [bundle.licenses,
          ...bundle.fallbacks.map((font) => font.name + "\n\n" + font.notices),
          ...notices].join("\n\n");
      },
    });
    const compiled = JSON.parse(wasm_bindgen.Renderer.bundledAssets());
    if (compiled.fonts.length || compiled.icons.length) picker.addPack(compiled, "wasm");
    $("font-choice").value = bundle.defaultFont;
    $("pack-downloads").append(...bundle.downloads.packs.map(downloadLink));
    if (bundle.downloads.source) $("source-download").append(downloadLink(bundle.downloads.source));
    for (const sample of bundle.samples) {
      const button = document.createElement("button");
      button.className = "sample";
      button.dataset.sample = sample.id;
      button.setAttribute("aria-pressed", "false");
      const title = document.createElement("strong");
      title.textContent = sample.title;
      const description = document.createElement("small");
      description.textContent = sample.description;
      const canvas = document.createElement("canvas");
      canvas.setAttribute("aria-hidden", "true");
      const reference = unpack(sample.references["76@180"]);
      if (reference) draw(canvas, reference);
      button.append(title, description, canvas);
      button.addEventListener("click", () => loadSample(sample));
      $("samples").append(button);
    }
    for (const preset of bundle.presets) {
      $("preset").add(new Option(`${preset.height} dots · ${preset.dpi} DPI`, preset.key));
    }
    $("preset").add(new Option("Custom", "custom"));
    $("preset").value = "76@180";
    $("preset").addEventListener("change", () => {
      if ($("preset").value === "custom") return;
      const preset = bundle.presets.find((p) => p.key === $("preset").value);
      $("height").value = preset.height;
      $("dpi").value = preset.dpi;
      render();
    });
    ["height", "dpi"].forEach((id) => $(id).addEventListener("input", schedule));
    $("source").addEventListener("input", () => { state.source = $("source").value; schedule(); });
    $("reset").addEventListener("click", () => loadSample(state.sample));
    $("reset-font").addEventListener("click", () => picker.useFont(bundle.defaultFont));
    $("open-file").addEventListener("click", () => $("file-input").click());
    $("load-font").addEventListener("click", () => $("font-input").click());
    ["file-input", "font-input"].forEach((id) => $(id).addEventListener("change", () => queueFiles($(id).files)));
    document.querySelectorAll("[data-mode]").forEach((button) => button.addEventListener("click", () => { state.mode = button.dataset.mode; display(); }));
    $("zoom").addEventListener("change", display);
    $("outlines").addEventListener("change", display);
    new ResizeObserver(display).observe($("stage"));
    document.addEventListener("dragover", (event) => { event.preventDefault(); if (state.renderer) document.body.classList.add("dragging"); });
    document.addEventListener("dragleave", (event) => { if (!event.relatedTarget) document.body.classList.remove("dragging"); });
    document.addEventListener("drop", (event) => { event.preventDefault(); document.body.classList.remove("dragging"); if (state.renderer) queueFiles(event.dataTransfer.files); });
    const filenameStem = () => state.name.replace(/\.[^.]+$/, "").replace(/[^a-z0-9_-]+/gi, "-") || "label";
    $("download").addEventListener("click", () => {
      if (!state.wasm) return;
      const { width, height } = state.wasm;
      const filename = `${filenameStem()}-${width}x${height}.png`;
      $("wasm-canvas").toBlob((blob) => {
        if (blob) downloadFile(blob, filename);
      }, "image/png");
    });
    $("save-ptl").addEventListener("click", () => {
      downloadFile(new Blob([state.source], { type: "application/toml" }), filenameStem() + ".ptl");
    });
    $("copy-credits").addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText($("credit-text").value);
        $("copy-status").textContent = "Copied";
      } catch {
        $("icon-credits").open = true;
        $("credit-text").select();
        $("copy-status").textContent = document.execCommand("copy") ? "Copied" : "Credit text selected";
      }
    });
    document.querySelectorAll("input:disabled, select:disabled, textarea:disabled, button:disabled").forEach((element) => { element.disabled = false; });
    $("reset-font").disabled = true;
    loadSample(bundle.samples[0]);
    document.body.dataset.ready = "true";
  }

  try { setup(); }
  catch (error) {
    $("empty-state").textContent = "The embedded renderer could not start.";
    $("error").hidden = false;
    $("error").textContent = message(error);
    comparison("mismatch", "Renderer initialization failed");
    document.body.dataset.ready = "error";
  }
})();
