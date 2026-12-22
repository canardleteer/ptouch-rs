// SPDX-License-Identifier: GPL-3.0-or-later

use std::{env, path::Path};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let proto_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../protos");
    println!("cargo:rerun-if-changed={}", proto_dir.display());
    env::set_current_dir(proto_dir)?;
    connectrpc_build::Config::new()
        .files(&["ptouch/v1alpha1/printer.proto"])
        .use_buf()
        .emit_rerun_directives(false)
        .generate_json(true)
        .include_file("_connectrpc.rs")
        .compile()?;
    Ok(())
}
