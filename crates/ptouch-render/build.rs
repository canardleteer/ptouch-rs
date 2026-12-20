// SPDX-License-Identifier: MIT

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    #[cfg(feature = "wasm-assets")]
    if let Err(error) = assets::generate() {
        eprintln!("Could not bundle WASM assets: {error}");
        std::process::exit(1);
    }
}

#[cfg(feature = "wasm-assets")]
mod assets {
    use std::collections::{BTreeMap, BTreeSet};
    use std::env;
    use std::error::Error;
    use std::fmt::Write as _;
    use std::fs;
    use std::path::{Path, PathBuf};

    use serde::Deserialize;
    use serde_json::{Value, json};

    const MANIFEST_VAR: &str = "PTOUCH_WASM_ASSETS";
    const DEFAULT_MANIFEST: &str = "assets/wasm-default.toml";

    type Result<T> = std::result::Result<T, Box<dyn Error>>;

    #[derive(Default, Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct Manifest {
        fonts: Vec<Asset>,
        icons: Vec<Asset>,
        credits: BTreeMap<String, Credit>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Asset {
        id: String,
        name: String,
        path: PathBuf,
        credit: Option<String>,
        #[serde(default)]
        keywords: Vec<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Credit {
        name: String,
        author: String,
        license: String,
        source: String,
        notice: PathBuf,
        #[serde(default)]
        changes: String,
    }

    fn read(path: &Path) -> Result<Vec<u8>> {
        let name = path
            .to_str()
            .filter(|name| !name.contains(['\n', '\r']))
            .ok_or("asset paths must be UTF-8 and on one line")?;
        println!("cargo:rerun-if-changed={name}");
        Ok(fs::read(path).map_err(|error| format!("{name}: {error}"))?)
    }

    fn manifest(path: &Path) -> Result<Manifest> {
        let bytes = read(path)?;
        let mut manifest: Manifest = toml::from_str(std::str::from_utf8(&bytes)?)
            .map_err(|error| format!("{}: {error}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new("."));
        for asset in manifest.fonts.iter_mut().chain(&mut manifest.icons) {
            asset.path = dir.join(&asset.path);
        }
        for credit in manifest.credits.values_mut() {
            credit.notice = dir.join(&credit.notice);
        }
        Ok(manifest)
    }

    fn credit_entries(credits: &BTreeMap<String, Credit>) -> Result<BTreeMap<&str, Value>> {
        let mut entries = BTreeMap::new();
        for (id, credit) in credits {
            let notice = String::from_utf8(read(&credit.notice)?)?;
            if !credit.source.starts_with("https://")
                || [&credit.name, &credit.author, &credit.license, &notice]
                    .iter()
                    .any(|value| value.trim().is_empty())
            {
                return Err(format!(
                    "credit {id} needs a name, author, license, HTTPS source and notice"
                )
                .into());
            }
            entries.insert(
                id.as_str(),
                json!({
                    "name": credit.name, "author": credit.author, "license": credit.license,
                    "source": credit.source, "provenance": credit.source,
                    "notices": notice, "changes": credit.changes,
                }),
            );
        }
        Ok(entries)
    }

    fn generate_table(
        out: &Path,
        table: &str,
        assets: &[Asset],
        credits: &BTreeMap<&str, Value>,
        used_ids: &mut BTreeSet<String>,
        rust: &mut String,
    ) -> Result<Vec<Value>> {
        writeln!(rust, "pub(super) static {table}: &[(&str, &[u8])] = &[")?;
        let mut entries = Vec::new();
        for (index, asset) in assets.iter().enumerate() {
            let valid_id = asset
                .id
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
                && asset
                    .id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b":_-".contains(&c));
            if !valid_id || asset.name.trim().is_empty() {
                return Err(
                    format!("invalid asset id or name for {}", asset.path.display()).into(),
                );
            }
            if !used_ids.insert(asset.id.clone()) {
                return Err(format!("duplicate asset id {}", asset.id).into());
            }
            if let Some(credit) = asset.credit.as_deref()
                && !credits.contains_key(credit)
            {
                return Err(format!("asset {} refers to missing credit {credit}", asset.id).into());
            }

            let bytes = read(&asset.path)?;
            let extension = asset
                .path
                .extension()
                .and_then(|part| part.to_str())
                .unwrap_or_default();
            let valid_file = if table == "FONTS" {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "ttf" | "otf" | "ttc"
                ) && [b"\x00\x01\x00\x00", b"OTTO", b"ttcf", b"true"]
                    .iter()
                    .any(|header| bytes.starts_with(*header))
            } else {
                extension.eq_ignore_ascii_case("svg")
                    && std::str::from_utf8(&bytes).is_ok_and(|svg| !svg.trim().is_empty())
            };
            if !valid_file {
                return Err(format!("unsupported asset file {}", asset.path.display()).into());
            }

            let file = format!("{table}-{index}.bin");
            fs::write(out.join(&file), bytes)?;
            writeln!(rust, "    ({:?}, include_bytes!({file:?})),", asset.id)?;
            entries.push(json!({
                "id": asset.id, "name": asset.name,
                "credit": asset.credit, "keywords": asset.keywords,
            }));
        }
        writeln!(rust, "];")?;
        Ok(entries)
    }

    pub fn generate() -> Result<()> {
        println!("cargo:rerun-if-env-changed={MANIFEST_VAR}");
        let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing Cargo OUT_DIR")?);
        let mut config = manifest(Path::new(DEFAULT_MANIFEST))?;
        let default = config
            .fonts
            .first()
            .ok_or("missing default font")?
            .id
            .clone();
        if let Some(path) = env::var_os(MANIFEST_VAR) {
            let extra = manifest(Path::new(&path))?;
            config.fonts.extend(extra.fonts);
            config.icons.extend(extra.icons);
            for (id, credit) in extra.credits {
                if config.credits.insert(id.clone(), credit).is_some() {
                    return Err(format!("duplicate credit id {id}").into());
                }
            }
        }

        let mut rust =
            format!("pub(super) const DEFAULT_FONT: Option<&str> = Some({default:?});\n");
        let mut ids = BTreeSet::new();
        let credits = credit_entries(&config.credits)?;
        let fonts = generate_table(&out, "FONTS", &config.fonts, &credits, &mut ids, &mut rust)?;
        let icons = generate_table(&out, "ICONS", &config.icons, &credits, &mut ids, &mut rust)?;
        let catalog = json!({
            "version": 1, "name": "WASM assets", "defaultFont": default,
            "fonts": fonts, "icons": icons, "credits": credits,
        });
        writeln!(
            rust,
            "pub(super) const CATALOG: &str = include_str!(\"wasm-assets.json\");"
        )?;
        fs::write(out.join("wasm-assets.json"), serde_json::to_vec(&catalog)?)?;
        fs::write(out.join("wasm-assets.rs"), rust)?;
        Ok(())
    }
}
