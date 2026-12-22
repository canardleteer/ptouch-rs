// SPDX-License-Identifier: GPL-3.0-or-later

use std::{collections::BTreeMap, io::Cursor};

use connectrpc::ConnectError;
use ptouch_render::{
    RenderError,
    bitmap::LabelBitmap,
    document::LabelDocument,
    image_loader::{self, BinarizeMode, ImageLoadOptions},
    layout, lbx, raster,
    text::{TextAlign, TextRenderer},
};

use crate::pb::{self, layout_label::Document, print_request::Content};

pub(crate) enum Label {
    AdHoc(Box<pb::AdHocLabel>),
    Layout(LabelDocument),
    PackedRaster(Box<pb::PackedRaster>),
}

#[derive(Clone, Copy)]
pub(crate) struct TapeProfile {
    pub dpi: u16,
    pub printable_width_px: u16,
    pub raster_width_px: u16,
}

impl Label {
    pub fn parse(content: Option<Content>) -> Result<Self, ConnectError> {
        match content {
            Some(Content::AdHoc(label)) => {
                if label.image.is_empty() && label.options.text_lines.is_empty() {
                    return Err(ConnectError::invalid_argument("provide text or an image"));
                }
                if label.options.text_lines.len() > 4 {
                    return Err(ConnectError::invalid_argument(
                        "ad hoc labels allow up to four text lines",
                    ));
                }
                if label
                    .options
                    .font_size_pt
                    .is_some_and(|size| !size.is_finite() || size <= 0.0)
                {
                    return Err(ConnectError::invalid_argument(
                        "font size must be positive and finite",
                    ));
                }
                Ok(Self::AdHoc(label))
            }
            Some(Content::Layout(label)) => {
                let mut document = match label.document {
                    Some(Document::Ptl(text)) => LabelDocument::from_toml_str(&text),
                    Some(Document::Lbx(data)) => {
                        lbx::import_lbx_bytes(&data).map(|result| result.document)
                    }
                    None => {
                        return Err(ConnectError::invalid_argument(
                            "provide a PTL or LBX document",
                        ));
                    }
                }
                .map_err(render_error)?;
                let template = label.template.into_option().unwrap_or_default();
                let values: BTreeMap<_, _> = template.values.into_iter().collect();
                if !template.allow_missing {
                    let missing: Vec<_> = document
                        .placeholders()
                        .into_iter()
                        .filter(|name| !values.contains_key(name))
                        .collect();
                    if !missing.is_empty() {
                        return Err(ConnectError::invalid_argument(format!(
                            "missing layout values: {}",
                            missing.join(", ")
                        )));
                    }
                }
                document.apply_values(&values);
                Ok(Self::Layout(document))
            }
            Some(Content::PackedRaster(raster)) => {
                if raster.profile.dpi == 0
                    || raster.profile.printable_width_px == 0
                    || raster.lines.is_empty()
                {
                    return Err(ConnectError::invalid_argument(
                        "packed raster requires DPI, printable width, and nonempty raster lines",
                    ));
                }
                Ok(Self::PackedRaster(raster))
            }
            None => Err(ConnectError::invalid_argument("provide print content")),
        }
    }

    pub fn nominal_tape_width(&self) -> Option<u8> {
        match self {
            Self::Layout(document) => Some(document.tape_width_mm),
            _ => None,
        }
    }

    pub fn rasterize(self, profile: TapeProfile) -> Result<Vec<Vec<u8>>, ConnectError> {
        let width = u32::from(profile.printable_width_px);
        let bitmap = match self {
            Self::AdHoc(label) => render_ad_hoc(*label, width)?,
            Self::Layout(document) => {
                layout::render_document(&document, width, profile.dpi, &mut TextRenderer::new())
                    .map_err(render_error)?
                    .bitmap
            }
            Self::PackedRaster(raster) => return validate_raster(*raster, profile),
        };
        let bitmap = bitmap
            .filter(|bitmap| bitmap.width() > 0 && bitmap.height() > 0)
            .ok_or_else(|| ConnectError::invalid_argument("label produced no output"))?;
        if bitmap.height() > width {
            return Err(ConnectError::invalid_argument(
                "rendered label is wider than the printable tape",
            ));
        }
        Ok(raster::bitmap_to_raster_lines(
            &bitmap,
            profile.raster_width_px,
        ))
    }
}

fn render_ad_hoc(label: pb::AdHocLabel, width: u32) -> Result<Option<LabelBitmap>, ConnectError> {
    let options = label.options.into_option().unwrap_or_default();
    let align = match options.alignment.as_known() {
        Some(pb::TextAlignment::Unspecified | pb::TextAlignment::Left) => TextAlign::Left,
        Some(pb::TextAlignment::Center) => TextAlign::Center,
        Some(pb::TextAlignment::Right) => TextAlign::Right,
        None => return Err(ConnectError::invalid_argument("unknown text alignment")),
    };
    let binarize = match options.binarization.as_known() {
        Some(pb::Binarization::Unspecified | pb::Binarization::Auto) => BinarizeMode::Auto,
        Some(pb::Binarization::Threshold) => BinarizeMode::Threshold,
        Some(pb::Binarization::Dither) => BinarizeMode::Dither,
        None => return Err(ConnectError::invalid_argument("unknown binarization")),
    };
    let mut bitmap = None;
    if !options.text_lines.is_empty() {
        let lines: Vec<_> = options.text_lines.iter().map(String::as_str).collect();
        let font = if options.font.is_empty() {
            "DejaVuSans"
        } else {
            &options.font
        };
        bitmap = Some(
            TextRenderer::new()
                .render_text(
                    &lines,
                    width,
                    font,
                    options.font_size_pt,
                    options.margin_px,
                    align,
                )
                .map_err(render_error)?,
        );
    }
    if !label.image.is_empty() {
        let image = image_loader::load_image_from_reader(
            Cursor::new(label.image),
            &ImageLoadOptions {
                binarize,
                target_height: Some(width),
                ..Default::default()
            },
        )
        .map_err(render_error)?;
        bitmap = Some(match bitmap {
            Some(text) => text.append(&image),
            None => image,
        });
    }
    Ok(bitmap)
}

fn validate_raster(
    raster: pb::PackedRaster,
    profile: TapeProfile,
) -> Result<Vec<Vec<u8>>, ConnectError> {
    if raster.profile.dpi != u32::from(profile.dpi)
        || raster.profile.printable_width_px != u32::from(profile.printable_width_px)
    {
        return Err(ConnectError::failed_precondition(
            "packed raster does not match the current tape width and DPI",
        ));
    }
    let head_dots = usize::from(profile.raster_width_px);
    let printable_dots = usize::from(profile.printable_width_px);
    let line_bytes = head_dots.div_ceil(8);
    if line_bytes == 0 || !raster.lines.len().is_multiple_of(line_bytes) {
        return Err(ConnectError::invalid_argument(format!(
            "packed raster requires complete {line_bytes}-byte lines"
        )));
    }

    // Use the same centering and bit order as bitmap_to_raster_lines.
    let mut allowed = vec![0u8; line_bytes];
    let start = head_dots / 2 - printable_dots / 2;
    for dot in start..start + printable_dots {
        allowed[line_bytes - 1 - dot / 8] |= 1 << (dot % 8);
    }
    let lines = raster.lines.chunks_exact(line_bytes);
    if lines.clone().any(|line| {
        line.iter()
            .zip(&allowed)
            .any(|(data, mask)| data & !mask != 0)
    }) {
        return Err(ConnectError::invalid_argument(
            "packed raster marks dots outside the printable tape",
        ));
    }
    Ok(lines.map(<[u8]>::to_vec).collect())
}

fn render_error(error: RenderError) -> ConnectError {
    ConnectError::invalid_argument(error.to_string())
}
