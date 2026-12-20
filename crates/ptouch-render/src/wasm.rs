// SPDX-License-Identifier: MIT

//! In-memory JavaScript bindings gated by the `wasm` feature.

use std::borrow::Cow;
use std::collections::BTreeMap;

use js_sys::{Array, Uint8Array};
use wasm_bindgen::{Clamped, prelude::*};

use crate::bitmap::LabelBitmap;
use crate::document::{
    ElementBounds, LabelDocument, LabelElement, LabelObject, ObjectContent, render_document,
};
use crate::image_loader::{ImageLoadOptions, load_layer_with_fonts};
use crate::layout::TextBox;
use crate::lbx::{LbxImportOptions, import_lbx_bytes_with_options};
use crate::raster::bitmap_to_raster_lines;
use crate::text::TextRenderer;
use crate::{RenderError, Result};

mod bundled {
    #[cfg(feature = "wasm-assets")]
    include!(concat!(env!("OUT_DIR"), "/wasm-assets.rs"));

    #[cfg(not(feature = "wasm-assets"))]
    pub(super) const DEFAULT_FONT: Option<&str> = None;
    #[cfg(not(feature = "wasm-assets"))]
    pub(super) const FONTS: &[(&str, &[u8])] = &[];
    #[cfg(not(feature = "wasm-assets"))]
    pub(super) const ICONS: &[(&str, &[u8])] = &[];
    #[cfg(not(feature = "wasm-assets"))]
    pub(super) const CATALOG: &str = r#"{"version":1,"name":"WASM assets","defaultFont":null,"fonts":[],"icons":[],"credits":{}}"#;
}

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

impl Renderer {
    fn from_font_bytes(font: Vec<u8>, fallbacks: &[&[u8]]) -> Result<Self> {
        Ok(Self {
            text: TextRenderer::with_font_fallbacks(font, fallbacks)?,
        })
    }
}

#[wasm_bindgen]
impl Renderer {
    /// Supply a primary font and optionally an array of fallback fonts,
    /// each as a Uint8Array. The same fonts are used in labels and SVG images.
    #[wasm_bindgen(constructor)]
    pub fn new(font: Vec<u8>, fallback_fonts: Option<Array>) -> Result<Renderer> {
        let mut bytes = Vec::new();
        if let Some(fonts) = fallback_fonts {
            if !Array::is_array(&fonts) {
                return Err(RenderError::Text("fallback fonts must be an array".into()));
            }
            for value in fonts.iter() {
                let font = value.dyn_into::<Uint8Array>().map_err(|_| {
                    RenderError::Text("each fallback font must be a Uint8Array".into())
                })?;
                bytes.push(font.to_vec());
            }
        }
        Self::from_font_bytes(font, &bytes.iter().map(Vec::as_slice).collect::<Vec<_>>())
    }

    /// Create a renderer using the default or named font compiled into WASM.
    /// The page can supply fallback fonts as Uint8Arrays.
    #[wasm_bindgen(js_name = fromBundledFont)]
    pub fn from_bundled_font(
        id: Option<String>,
        fallback_fonts: Option<Array>,
    ) -> Result<Renderer> {
        let id = id.as_deref().or(bundled::DEFAULT_FONT).ok_or_else(|| {
            RenderError::Text(
                "this build has no bundled font. Supply a primary font to Renderer".into(),
            )
        })?;
        let font = bundled::FONTS
            .iter()
            .find_map(|(key, bytes)| (*key == id).then_some(*bytes))
            .ok_or_else(|| RenderError::Text(format!("unknown bundled font {id}")))?;
        Self::new(font.to_vec(), fallback_fonts)
    }

    /// Version 1 JSON metadata for the assets compiled into WASM.
    #[wasm_bindgen(js_name = bundledAssets)]
    pub fn bundled_assets() -> String {
        bundled::CATALOG.into()
    }

    /// Return the bytes of a compiled-in font or SVG by its asset ID.
    #[wasm_bindgen(js_name = bundledAsset)]
    pub fn bundled_asset(id: &str) -> Option<Vec<u8>> {
        bundled::FONTS
            .iter()
            .chain(bundled::ICONS)
            .find_map(|(key, bytes)| (*key == id).then(|| bytes.to_vec()))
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

    /// Return a layout with an embedded image at a physical slot in design coordinates.
    /// The original layout and its template values remain available for reuse.
    #[wasm_bindgen(js_name = appendImage)]
    pub fn append_image(
        &self,
        layout: &Layout,
        bytes: Vec<u8>,
        name: String,
        x_mm: f64,
        y_mm: f64,
        height_mm: f64,
    ) -> Result<Layout> {
        if [x_mm, y_mm, height_mm]
            .into_iter()
            .any(|value| !value.is_finite() || value < 0.0)
            || height_mm == 0.0
        {
            return Err(RenderError::Layout(
                "image position must be finite and nonnegative, and height must be positive".into(),
            ));
        }
        let layer = load_layer_with_fonts(
            bytes.as_slice(),
            &ImageLoadOptions::default(),
            self.text.svg_fonts.as_ref(),
        )?;
        let width_mm = (f64::from(layer.ink.width()) / f64::from(layer.ink.height())) * height_mm;
        if width_mm <= 0.0 || !(x_mm + width_mm).is_finite() || !(y_mm + height_mm).is_finite() {
            return Err(RenderError::Layout(
                "image frame dimensions overflow".into(),
            ));
        }

        let mut document = layout.document.clone();
        let has_scene = crate::scene::has_scene(&document.elements);
        let element = LabelElement::Object(LabelObject {
            scene: None,
            sequence: None,
            frame: TextBox {
                width_mm,
                height_mm,
                x_mm,
                y_mm,
                ..Default::default()
            },
            layout: None,
            content_box: None,
            border: None,
            rotation: 0.0,
            flip_h: false,
            flip_v: false,
            content: ObjectContent::Image {
                path: Some(name.into()),
                image_data: bytes,
                bitmap: Some(layer.ink),
                preserve_alpha: true,
                coverage: layer.coverage.map(Box::new),
            },
        });
        document.version = document.version.max(element.minimum_version());
        document.elements.push(element);
        if has_scene {
            crate::scene::enable(&mut document.elements)?;
        }
        Ok(Layout {
            document,
            values: layout.values.clone(),
            warnings: layout.warnings.clone(),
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

    /// Read the credit recorded by the browser picker in each attached SVG.
    #[wasm_bindgen(getter, js_name = iconCredits)]
    pub fn icon_credits(&self) -> Vec<String> {
        self.document
            .elements
            .iter()
            .filter_map(|element| match element {
                LabelElement::Image { image_data, .. } => Some(image_data),
                LabelElement::Object(LabelObject {
                    content: ObjectContent::Image { image_data, .. },
                    ..
                }) => Some(image_data),
                _ => None,
            })
            .filter_map(|bytes| {
                let svg = std::str::from_utf8(bytes).ok()?;
                if !svg.contains("ptouch-icon-credit") {
                    return None;
                }
                let svg = roxmltree::Document::parse(svg).ok()?;
                let metadata = svg.root_element().children().find(|node| {
                    node.has_tag_name("metadata")
                        && node.attribute("id") == Some("ptouch-icon-credit")
                })?;
                metadata
                    .children()
                    .find(|node| node.has_tag_name("title"))?
                    .text()
                    .map(str::to_owned)
            })
            .collect()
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
    fn bundled_font_availability_matches_the_build_feature() {
        assert!(Renderer::bundled_asset("unknown-font").is_none());
        assert!(Renderer::from_bundled_font(Some("unknown-font".into()), None).is_err());
        if cfg!(feature = "wasm-assets") {
            let default = Renderer::bundled_asset("atkinson-hyperlegible").unwrap();
            assert_eq!(
                default,
                include_bytes!("../assets/fonts/AtkinsonHyperlegible-Regular.ttf")
            );
            let mut renderer = Renderer::from_bundled_font(None, None).unwrap();
            let mut layout = renderer.parse(TEMPLATE).unwrap();
            layout.set_value("port1".into(), "Primary font".into());
            let preview = renderer.render(&layout, 76, 180).unwrap();
            assert!(preview.bitmap.data().iter().any(|&byte| byte != 0));
        } else {
            assert!(Renderer::bundled_asset("atkinson-hyperlegible").is_none());
            assert!(Renderer::from_bundled_font(None, None).is_err());
        }
    }

    #[test]
    fn repeated_previews_preserve_the_template_and_match_rust_output() {
        let mut renderer = Renderer::new(FONT.to_vec(), None).unwrap();
        let mut layout = renderer.parse(TEMPLATE).unwrap();
        assert_eq!(layout.placeholders(), ["port1", "port2", "port3"]);
        let original = layout.to_ptl().unwrap();
        // Use CJK glyphs supplied by the primary font.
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
        let renderer = Renderer::new(FONT.to_vec(), None).unwrap();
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
    fn page_fonts_cover_labels_and_standalone_and_embedded_svgs() {
        use crate::font::{CJK_FALLBACK_FONT, EMOJI_FALLBACK_FONT};
        use base64::Engine;

        for (primary, fallback, text) in [
            (EMOJI_FALLBACK_FONT, CJK_FALLBACK_FONT, "中"),
            (CJK_FALLBACK_FONT, EMOJI_FALLBACK_FONT, "🦀"),
        ] {
            let mut renderer = Renderer::from_font_bytes(primary.to_vec(), &[fallback]).unwrap();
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
    }

    #[test]
    fn appending_an_image_preserves_template_values_and_round_trips_the_svg() {
        let mut renderer = Renderer::new(FONT.to_vec(), None).unwrap();
        let mut layout = renderer.parse(TEMPLATE).unwrap();
        layout.set_value("port1".into(), "中".into());
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 8">
            <metadata id="ptouch-icon-credit"><title>Icon credits</title></metadata>
            <path d="M2 1h12v6H2z"/></svg>"#;
        assert!(
            renderer
                .append_image(&layout, svg.to_vec(), "test.svg".into(), -1.0, 0.0, 4.0)
                .is_err()
        );
        assert!(
            renderer
                .append_image(&layout, vec![], "test.svg".into(), 45.0, 2.0, 4.0)
                .is_err()
        );
        let edited = renderer
            .append_image(&layout, svg.to_vec(), "test.svg".into(), 45.0, 2.0, 4.0)
            .unwrap();
        assert_eq!(edited.values, layout.values);
        assert_eq!(
            edited.document.elements.len(),
            layout.document.elements.len() + 1
        );

        let text = edited.to_ptl().unwrap();
        let mut reopened = renderer.parse(&text).unwrap();
        reopened.values = edited.values.clone();
        assert_eq!(reopened.icon_credits(), ["Icon credits"]);
        let object = reopened
            .document
            .elements
            .last()
            .unwrap()
            .as_object()
            .unwrap();
        assert_eq!(object.frame.width_mm, 8.0);
        assert!(
            matches!(&object.content, ObjectContent::Image { image_data, preserve_alpha: true, .. } if image_data == svg)
        );
        for (height, dpi) in [(76, 180), (150, 360)] {
            let before = renderer.render(&layout, height, dpi).unwrap();
            let after = renderer.render(&edited, height, dpi).unwrap();
            let round_trip = renderer.render(&reopened, height, dpi).unwrap();
            assert_eq!(after.rgba().0, round_trip.rgba().0);
            assert!(after.width() > before.width());
        }
    }

    #[test]
    fn invalid_input_returns_errors_and_the_renderer_can_be_reused() {
        assert!(Renderer::new(Vec::new(), None).is_err());
        let mut renderer = Renderer::new(FONT.to_vec(), None).unwrap();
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
