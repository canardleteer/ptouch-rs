// SPDX-License-Identifier: MIT

//! Independent native fixtures for the offline demo, using only the public API.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::error::Error;
use std::fs;
use std::path::PathBuf;

use ptouch_render::document::{ElementBounds, LabelDocument, render_document};
use ptouch_render::text::TextRenderer;
use ptouch_render::{RenderError, Result};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
struct Request {
    font: PathBuf,
    output: PathBuf,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    font: Option<PathBuf>,
    source: String,
    height: u32,
    dpi: u16,
    #[serde(default)]
    values: BTreeMap<String, String>,
}

#[derive(Serialize)]
struct Bounds {
    element_index: usize,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl From<ElementBounds> for Bounds {
    fn from(bounds: ElementBounds) -> Self {
        Self {
            element_index: bounds.element_index,
            x: bounds.x,
            y: bounds.y,
            width: bounds.width,
            height: bounds.height,
        }
    }
}

#[derive(Serialize)]
struct Reference {
    id: String,
    key: String,
    width: u32,
    height: u32,
    bitmap: Option<String>,
    error: Option<String>,
    diagnostics: Vec<String>,
    bounds: Vec<Bounds>,
}

#[derive(Serialize)]
struct Manifest {
    references: Vec<Reference>,
}

fn generate(request: Request) -> std::result::Result<(), Box<dyn Error>> {
    let mut renderers = BTreeMap::new();
    fs::create_dir_all(&request.output)?;
    let mut references = Vec::new();
    for case in request.cases {
        // An invalid build font is a build failure, never an expected layout error.
        let font = case.font.unwrap_or_else(|| request.font.clone());
        let renderer = match renderers.entry(font) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let font = fs::read(entry.key())?;
                entry.insert(TextRenderer::with_bundled_fallbacks(font)?)
            }
        };
        let mut reference = Reference {
            id: case.id,
            key: format!("{}@{}", case.height, case.dpi),
            width: 0,
            height: case.height,
            bitmap: None,
            error: None,
            diagnostics: Vec::new(),
            bounds: Vec::new(),
        };
        let rendered = (|| -> Result<_> {
            let mut document = LabelDocument::from_toml_str_with_renderer(&case.source, renderer)?;
            if !case.values.is_empty() {
                document.apply_values(&case.values);
            }
            render_document(&document, case.height, case.dpi, renderer)
        })();
        match rendered {
            Ok(rendered) => {
                let bitmap = rendered
                    .bitmap
                    .ok_or_else(|| RenderError::Layout("empty layout".into()))?;
                let stem = format!("{}-{}-{}", reference.id, case.height, case.dpi);
                bitmap.save_png(&request.output.join(format!("{stem}.png")))?;
                let filename = format!("{stem}.bits");
                fs::write(request.output.join(&filename), bitmap.data())?;
                reference.width = bitmap.width();
                reference.height = bitmap.height();
                reference.bitmap = Some(filename);
                reference.diagnostics = rendered.diagnostics;
                reference.bounds = rendered.bounds.into_iter().map(Bounds::from).collect();
            }
            Err(error) => reference.error = Some(error.to_string()),
        }
        references.push(reference);
    }
    fs::write(
        request.output.join("manifest.toml"),
        toml::to_string(&Manifest { references })?,
    )?;
    Ok(())
}

fn main() -> std::result::Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args
        .next()
        .ok_or("usage: wasm-demo-references REQUEST.toml")?;
    if args.next().is_some() {
        return Err("usage: wasm-demo-references REQUEST.toml".into());
    }
    let request = toml::from_str(&fs::read_to_string(path)?)?;
    generate(request)
}
