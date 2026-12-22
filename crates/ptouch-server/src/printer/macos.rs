// SPDX-License-Identifier: GPL-3.0-or-later

//! IOBluetooth owns a main-thread run loop. Run the complete status query or
//! print job in a child so independent printers can retain separate sessions.

use std::{
    io::{self, Read, Seek, Write},
    process::{Command, Stdio},
};

use buffa::Message;
use connectrpc::ConnectError;
use serde::de::DeserializeOwned;

use crate::{config::Connection, pb};

const HELPER_ARG: &str = "--bluetooth-helper";

pub(super) fn status(address: &str) -> Result<pb::GetPrinterStatusResponse, ConnectError> {
    let output = command(address, "status")?.output().map_err(helper_io)?;
    if !output.status.success() {
        return Err(helper_io(output.status));
    }
    reply(&output.stdout).map_err(helper_io)?
}

pub(super) fn print(
    address: &str,
    request: pb::PrintRequest,
) -> Result<pb::PrintResult, ConnectError> {
    let mut input = tempfile::tempfile().map_err(helper_io)?;
    input
        .write_all(&request.encode_to_vec())
        .map_err(helper_io)?;
    input.rewind().map_err(helper_io)?;
    let child = command(address, "print")?
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(helper_io)?;
    // Once the child is running, an interrupted reply can follow a real print.
    let outcome = child.wait_with_output().ok().and_then(|output| {
        output
            .status
            .success()
            .then(|| reply::<pb::PrintResult>(&output.stdout).ok())
            .flatten()
    });
    outcome.unwrap_or_else(|| {
        Ok(super::print_result(
            pb::PrintOutcome::Interrupted,
            0,
            "Bluetooth printer helper stopped. Check print output before submitting again.",
        ))
    })
}

fn command(address: &str, operation: &str) -> Result<Command, ConnectError> {
    let mut child = Command::new(std::env::current_exe().map_err(helper_io)?);
    child
        .args([HELPER_ARG, operation, address])
        .stdin(Stdio::null());
    Ok(child)
}

fn reply<T: DeserializeOwned>(bytes: &[u8]) -> Result<Result<T, ConnectError>, serde_json::Error> {
    serde_json::from_slice(bytes)
}

fn helper_io(error: impl std::fmt::Display) -> ConnectError {
    ConnectError::unavailable(format!("Bluetooth printer helper failed: {error}"))
}

pub(crate) fn run_if_helper() -> Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let mut args = std::env::args();
    if args.nth(1).as_deref() != Some(HELPER_ARG) {
        return Ok(false);
    }
    let operation = args.next().ok_or("missing Bluetooth helper operation")?;
    let address = args.next().ok_or("missing Bluetooth printer address")?;
    let target = Connection::Bluetooth { address };
    let stdout = io::stdout().lock();
    match operation.as_str() {
        "status" => serde_json::to_writer(stdout, &super::status_native(&target))?,
        "print" => {
            let mut input = Vec::new();
            io::stdin().read_to_end(&mut input)?;
            let request = pb::PrintRequest::decode_from_slice(&input)?;
            serde_json::to_writer(stdout, &super::print_native(&target, request))?;
        }
        _ => return Err("invalid Bluetooth helper operation".into()),
    }
    Ok(true)
}
