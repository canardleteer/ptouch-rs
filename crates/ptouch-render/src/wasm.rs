// SPDX-License-Identifier: MIT

//! In-memory JavaScript bindings gated by the `wasm` feature.

use std::borrow::Cow;
use std::collections::BTreeMap;

use wasm_bindgen::{Clamped, prelude::*};

use crate::bitmap::LabelBitmap;
use crate::document::{ElementBounds, LabelDocument, render_document};
use crate::image_loader::{ImageLoadOptions, load_layer_with_fonts};
use crate::lbx::{LbxImportOptions, import_lbx_bytes_with_options};
use crate::raster::bitmap_to_raster_lines;
use crate::text::TextRenderer;
use crate::{RenderError, Result};

impl From<RenderError> for JsValue {
    fn from(error: RenderError) -> Self {
        JsError::from(error).into()
    }
}

/// A reusable font and glyph cache for browser previews.
#[wasm_bindgen]
pub struct Renderer {
    text: TextRenderer,
}

#[wasm_bindgen]
impl Renderer {
    /// Supply a primary font file as a Uint8Array. Bundled CJK and emoji fonts
    /// remain available as fallbacks, including for text in SVG images.
    #[wasm_bindgen(constructor)]
    pub fn new(font: Vec<u8>) -> Result<Renderer> {
        Ok(Self {
            text: TextRenderer::with_bundled_fallbacks(font)?,
        })
    }

    /// Readable copyright notices and licenses for both embedded fallback fonts.
    #[wasm_bindgen(js_name = bundledFontLicenses)]
    pub fn bundled_font_licenses() -> String {
        crate::font::BUNDLED_FONT_LICENSES.into()
    }

    /// Parse a .ptl string and decode embedded images with this renderer's font.
    pub fn parse(&self, source: &str) -> Result<Layout> {
        Ok(Layout {
            document: LabelDocument::from_toml_str_with_renderer(source, &self.text)?,
            values: BTreeMap::new(),
            warnings: Vec::new(),
        })
    }

    /// Render a layout at the printable height in dots and the output DPI.
    pub fn render(&mut self, layout: &Layout, height: u32, dpi: u16) -> Result<Preview> {
        let mut document = Cow::Borrowed(&layout.document);
        if !layout.values.is_empty() {
            document.to_mut().apply_values(&layout.values);
        }
        let result = render_document(&document, height, dpi, &mut self.text)?;
        Ok(Preview {
            bitmap: result
                .bitmap
                .ok_or_else(|| RenderError::Layout("empty layout".into()))?,
            bounds: result.bounds,
            diagnostics: result.diagnostics,
        })
    }

    /// Scale an encoded image to the requested height, treating transparency as white.
    #[wasm_bindgen(js_name = renderImage)]
    pub fn render_image(&self, bytes: &[u8], height: u32) -> Result<Preview> {
        if height == 0 {
            return Err(RenderError::DimensionMismatch(
                "image height must be positive".into(),
            ));
        }
        let options = ImageLoadOptions {
            target_height: Some(height),
            ..Default::default()
        };
        let layer = load_layer_with_fonts(bytes, &options, self.text.svg_fonts.as_ref())?;
        Ok(Preview {
            bitmap: layer.ink,
            bounds: Vec::new(),
            diagnostics: Vec::new(),
        })
    }
}

/// A parsed layout with editable placeholder values.
#[wasm_bindgen]
pub struct Layout {
    document: LabelDocument,
    values: BTreeMap<String, String>,
    warnings: Vec<String>,
}

#[wasm_bindgen]
impl Layout {
    /// Import a Brother .lbx archive, optionally selecting a sheet by name.
    #[wasm_bindgen(js_name = fromLbx)]
    pub fn from_lbx(bytes: &[u8], sheet: Option<String>) -> Result<Layout> {
        let options = LbxImportOptions {
            sheet,
            ..Default::default()
        };
        let imported = import_lbx_bytes_with_options(bytes, &options)?;
        Ok(Self {
            document: imported.document,
            values: BTreeMap::new(),
            warnings: imported.warnings,
        })
    }

    /// Non-fatal import warnings.
    #[wasm_bindgen(getter)]
    pub fn warnings(&self) -> Vec<String> {
        self.warnings.clone()
    }

    /// Serialize the original template, before value substitution.
    #[wasm_bindgen(js_name = toPtl)]
    pub fn to_ptl(&self) -> Result<String> {
        self.document.to_toml_string()
    }

    /// Sorted, unique template field names.
    #[wasm_bindgen(getter)]
    pub fn placeholders(&self) -> Vec<String> {
        self.document.placeholders()
    }

    /// Set a template field for subsequent renders. Unset fields become empty.
    #[wasm_bindgen(js_name = setValue)]
    pub fn set_value(&mut self, name: String, value: String) {
        self.values.insert(name, value);
    }

    /// Restore the literal placeholders in previews.
    #[wasm_bindgen(js_name = clearValues)]
    pub fn clear_values(&mut self) {
        self.values.clear();
    }
}

/// A rendered bitmap and the layout information needed by an editor.
#[wasm_bindgen]
pub struct Preview {
    bitmap: LabelBitmap,
    bounds: Vec<ElementBounds>,
    diagnostics: Vec<String>,
}

#[wasm_bindgen]
impl Preview {
    #[wasm_bindgen(getter)]
    pub fn width(&self) -> u32 {
        self.bitmap.width()
    }

    #[wasm_bindgen(getter)]
    pub fn height(&self) -> u32 {
        self.bitmap.height()
    }

    /// Element rectangles in output pixels.
    #[wasm_bindgen(getter)]
    pub fn bounds(&self) -> Vec<ElementBounds> {
        self.bounds.clone()
    }

    /// Non-fatal rendering messages, including clipped elements.
    #[wasm_bindgen(getter)]
    pub fn diagnostics(&self) -> Vec<String> {
        self.diagnostics.clone()
    }

    /// Return a Uint8ClampedArray suitable for the ImageData constructor.
    pub fn rgba(&self) -> Clamped<Vec<u8>> {
        Clamped(self.bitmap.to_rgba_image().into_raw())
    }

    /// Pack one column at a time, centered on the full print head.
    pub fn raster(&self, head_dots: u16) -> Result<Vec<u8>> {
        if !head_dots.is_multiple_of(8) || !(self.height()..=4096).contains(&u32::from(head_dots)) {
            return Err(RenderError::DimensionMismatch(
                "head size must be a multiple of 8 between the preview height and 4096 dots".into(),
            ));
        }
        Ok(bitmap_to_raster_lines(&self.bitmap, head_dots)
            .into_iter()
            .flatten()
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FONT: &[u8] = crate::font::CJK_FALLBACK_FONT;
    const TEMPLATE: &str = include_str!("../../../examples/patch-panel.ptl");

    #[test]
    fn repeated_previews_preserve_the_template_and_match_rust_output() {
        let mut renderer = Renderer::new(FONT.to_vec()).unwrap();
        let mut layout = renderer.parse(TEMPLATE).unwrap();
        assert_eq!(layout.placeholders(), ["port1", "port2", "port3"]);
        let original = layout.to_ptl().unwrap();
        // Use CJK glyphs supplied by the bundled Droid Sans Fallback font.
        layout.set_value("port2".into(), "中".into());
        layout.set_value("port3".into(), "右".into());
        for (height, label) in [(70, "甲"), (76, "乙")] {
            layout.set_value("port1".into(), label.into());
            let preview = renderer.render(&layout, height, 180).unwrap();
            let mut doc = LabelDocument::from_toml_str(TEMPLATE).unwrap();
            doc.apply_values(&BTreeMap::from([
                ("port1".into(), label.into()),
                ("port2".into(), "中".into()),
                ("port3".into(), "右".into()),
            ]));
            let native =
                render_document(&doc, height, 180, &mut TextRenderer::with_test_font()).unwrap();
            let bitmap = native.bitmap.unwrap();
            assert_eq!((preview.width(), preview.height()), (291, height));
            assert_eq!(preview.bounds(), native.bounds);
            assert_eq!(preview.diagnostics(), native.diagnostics);
            assert_eq!(preview.rgba().0, bitmap.to_rgba_image().into_raw());
            assert_eq!(
                preview.raster(128).unwrap(),
                bitmap_to_raster_lines(&bitmap, 128).concat()
            );
        }
        assert_eq!(layout.to_ptl().unwrap(), original);
        layout.clear_values();
        assert!(layout.values.is_empty());
    }

    #[test]
    fn image_preview_uses_font_bytes_and_checks_head_dimensions() {
        let renderer = Renderer::new(FONT.to_vec()).unwrap();
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">
            <text x="4" y="32" font-size="28">中</text></svg>"#;
        let preview = renderer.render_image(svg.as_bytes(), 64).unwrap();
        assert_eq!((preview.width(), preview.height()), (64, 64));
        assert!(preview.raster(64).unwrap().iter().any(|&byte| byte != 0));
        for head in [0, 56, 65, 4104] {
            assert!(preview.raster(head).is_err());
        }
    }

    #[test]
    fn bundled_fonts_cover_labels_and_standalone_and_embedded_svgs() {
        use crate::font::{CJK_FALLBACK_FONT, EMOJI_FALLBACK_FONT};
        use base64::Engine;

        for (primary, fallback, text) in [
            (EMOJI_FALLBACK_FONT, CJK_FALLBACK_FONT, "中"),
            (CJK_FALLBACK_FONT, EMOJI_FALLBACK_FONT, "🦀"),
        ] {
            let mut renderer = Renderer::new(primary.to_vec()).unwrap();
            let mut native = TextRenderer::with_font_bytes(fallback.to_vec()).unwrap();
            let mut layout = renderer.parse(TEMPLATE).unwrap();
            for name in layout.placeholders() {
                layout.set_value(name, text.into());
            }
            let preview = renderer.render(&layout, 76, 180).unwrap();
            let mut document = LabelDocument::from_toml_str(TEMPLATE).unwrap();
            document.apply_values(&BTreeMap::from([
                ("port1".into(), text.into()),
                ("port2".into(), text.into()),
                ("port3".into(), text.into()),
            ]));
            let expected = render_document(&document, 76, 180, &mut native)
                .unwrap()
                .bitmap
                .unwrap();
            assert!(
                preview.rgba().0 == expected.to_rgba_image().into_raw(),
                "label fallback for {text} must match the font that supplies the glyph"
            );

            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64">
                    <text x="4" y="48" font-size="36" font-family="Unavailable family">{text}</text></svg>"#
            );
            let standalone = renderer.render_image(svg.as_bytes(), 64).unwrap();
            let expected = load_layer_with_fonts(
                svg.as_bytes(),
                &ImageLoadOptions {
                    target_height: Some(64),
                    ..Default::default()
                },
                native.svg_fonts.as_ref(),
            )
            .unwrap();
            assert!(expected.ink.data().iter().any(|&byte| byte != 0));
            assert!(
                standalone.rgba().0 == expected.ink.to_rgba_image().into_raw(),
                "SVG fallback for {text} must match the font that supplies the glyph"
            );

            let image_data = base64::prelude::BASE64_STANDARD.encode(svg);
            let source = format!(
                "version = 1\ntape_width_mm = 12\nfont_name = \"\"\nfont_margin = 0\n\
                 [[elements]]\ntype = \"image\"\nrotation = 0.0\ntarget_height = 64\nimage_data = \"{image_data}\"\n"
            );
            let embedded = renderer.parse(&source).unwrap();
            let preview = renderer.render(&embedded, 64, 180).unwrap();
            // Embedded legacy images use a different binarization path from
            // renderImage, so compare against the native document path too.
            let document = LabelDocument::from_toml_str_with_renderer(&source, &native).unwrap();
            let expected = render_document(&document, 64, 180, &mut native)
                .unwrap()
                .bitmap
                .unwrap();
            assert!(expected.data().iter().any(|&byte| byte != 0));
            assert!(
                preview.rgba().0 == expected.to_rgba_image().into_raw(),
                "embedded SVG fallback for {text} must match native document rendering"
            );
        }
        let licenses = Renderer::bundled_font_licenses();
        assert!(licenses.contains("Apache License"));
        assert!(licenses.contains("SIL OPEN FONT LICENSE"));
    }

    #[test]
    fn invalid_input_returns_errors_and_the_renderer_can_be_reused() {
        assert!(Renderer::new(Vec::new()).is_err());
        let mut renderer = Renderer::new(FONT.to_vec()).unwrap();
        assert!(renderer.parse("bad layout").is_err());
        assert!(Layout::from_lbx(&[], None).is_err());
        assert!(renderer.render_image(&[], 64).is_err());
        assert!(renderer.render_image(&[], 0).is_err());
        let mut layout = renderer.parse(TEMPLATE).unwrap();
        for name in layout.placeholders() {
            layout.set_value(name, "中".into());
        }
        assert!(renderer.render(&layout, 0, 180).is_err());
        assert!(renderer.render(&layout, 76, 0).is_err());
        assert!(renderer.render(&layout, 76, 180).is_ok());
    }
}
