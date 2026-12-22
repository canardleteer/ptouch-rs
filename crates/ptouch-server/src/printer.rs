// SPDX-License-Identifier: GPL-3.0-or-later

use std::time::Duration;

use connectrpc::ConnectError;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use ptouch_core::BluetoothDevice;
use ptouch_core::{
    DeviceFlags, PrintQuality, PrinterInfo, PtouchDevice, PtouchError,
    network::{NetworkJob, NetworkPrinter},
};

use crate::{
    config::Connection,
    label::{Label, TapeProfile},
    pb,
};

#[cfg(target_os = "macos")]
pub(crate) mod macos;

const NETWORK_STATUS_TIMEOUT: Duration = Duration::from_secs(3);

pub(crate) trait Backend: Send + Sync + 'static {
    fn status(&self, target: &Connection) -> Result<pb::GetPrinterStatusResponse, ConnectError>;
    fn print(
        &self,
        target: &Connection,
        request: pb::PrintRequest,
    ) -> Result<pb::PrintResult, ConnectError>;
}

pub(crate) struct Hardware;

impl Backend for Hardware {
    fn status(&self, target: &Connection) -> Result<pb::GetPrinterStatusResponse, ConnectError> {
        #[cfg(target_os = "macos")]
        if let Connection::Bluetooth { address } = target {
            return macos::status(address);
        }
        status_native(target)
    }

    fn print(
        &self,
        target: &Connection,
        request: pb::PrintRequest,
    ) -> Result<pb::PrintResult, ConnectError> {
        #[cfg(target_os = "macos")]
        if let Connection::Bluetooth { address } = target {
            return macos::print(address, request);
        }
        print_native(target, request)
    }
}

fn status_native(target: &Connection) -> Result<pb::GetPrinterStatusResponse, ConnectError> {
    let mut device = Device::open(target)?;
    let result = device.info().map(|info| status_message(target, info));
    device.close();
    result
}

fn print_native(
    target: &Connection,
    request: pb::PrintRequest,
) -> Result<pb::PrintResult, ConnectError> {
    let options = JobOptions::parse(request.options.as_option())?;
    let label = Label::parse(request.content)?;
    let mut device = Device::open(target)?;
    let result = print_label(&mut device, target, label, options);
    device.close();
    result
}

fn print_label(
    device: &mut Device,
    target: &Connection,
    label: Label,
    options: JobOptions,
) -> Result<pb::PrintResult, ConnectError> {
    let info = device.info()?;
    let capabilities = capabilities(target, &info);
    options.validate(&capabilities)?;

    let (state, detail) = readiness(&info);
    if !matches!(
        state,
        pb::PrinterState::Ready | pb::PrinterState::StatusUnavailable
    ) {
        return Err(ConnectError::failed_precondition(detail));
    }
    let fallback_width = match target {
        Connection::Usb {
            fallback_media_width_mm,
            ..
        } => fallback_media_width_mm.or_else(|| label.nominal_tape_width()),
        _ => None,
    };
    let profile = device.prepare(&info, fallback_width)?;
    let lines = label.rasterize(profile)?;
    if let Connection::Network { ip } = target {
        return print_network(*ip, &info, &lines, options);
    }
    print_copies(options.copies, capabilities.chain, options.chain, |chain| {
        device.submit(&lines, chain, options)
    })
}

fn print_network(
    ip: std::net::IpAddr,
    initial: &PrinterInfo,
    lines: &[Vec<u8>],
    options: JobOptions,
) -> Result<pb::PrintResult, ConnectError> {
    let printer = NetworkPrinter::probe(ip, NETWORK_STATUS_TIMEOUT).map_err(printer_error)?;
    printer
        .check_ready()
        .map_err(|error| ConnectError::failed_precondition(error.to_string()))?;
    let cassette = |info: &PrinterInfo| {
        info.status.as_ref().map(|status| {
            (
                status.media_width,
                status.media_type,
                status.tape_color,
                status.text_color,
            )
        })
    };
    if cassette(initial) != cassette(printer.info()) {
        return Err(ConnectError::failed_precondition(
            "the cassette changed while preparing the print",
        ));
    }
    let job = NetworkJob {
        copies: options.copies,
        half_cut: options.half_cut,
        chain: options.chain,
    };
    let timeout = Duration::from_secs((20 * u64::from(job.copies)).min(600));
    match printer.send_job(lines, job, timeout) {
        Ok(()) => Ok(print_result(
            pb::PrintOutcome::SubmittedUnconfirmed,
            0,
            "Check the printer to confirm output.",
        )),
        Err(error @ PtouchError::NetworkTransferInterrupted) => Ok(print_result(
            pb::PrintOutcome::Interrupted,
            0,
            error.to_string(),
        )),
        Err(error) => Err(printer_error(error)),
    }
}

fn print_copies(
    copies: u32,
    supports_chain: bool,
    chain: bool,
    mut submit: impl FnMut(bool) -> ptouch_core::Result<()>,
) -> Result<pb::PrintResult, ConnectError> {
    for confirmed in 0..copies {
        let defer_cut = supports_chain && (chain || confirmed + 1 < copies);
        match submit(defer_cut) {
            Ok(()) => (),
            Err(error @ PtouchError::CompletionUnknown) => {
                return Ok(print_result(
                    pb::PrintOutcome::SubmittedUnconfirmed,
                    confirmed,
                    error.to_string(),
                ));
            }
            Err(
                error @ (PtouchError::UnsupportedOperation(_)
                | PtouchError::UnsupportedQuality(_)
                | PtouchError::ImageTooLarge { .. }
                | PtouchError::NotInitialized),
            ) if confirmed == 0 => {
                return Err(printer_error(error));
            }
            Err(error) => {
                return Ok(print_result(
                    pb::PrintOutcome::Interrupted,
                    confirmed,
                    format!("{error}. Check the printer before submitting again."),
                ));
            }
        }
    }
    Ok(print_result(pb::PrintOutcome::Completed, copies, ""))
}

fn print_result(
    outcome: pb::PrintOutcome,
    confirmed_copies: u32,
    detail: impl Into<String>,
) -> pb::PrintResult {
    pb::PrintResult {
        outcome: outcome.into(),
        confirmed_copies,
        detail: detail.into(),
        ..Default::default()
    }
}

fn status_message(target: &Connection, info: PrinterInfo) -> pb::GetPrinterStatusResponse {
    let (state, detail) = readiness(&info);
    let media = info
        .status
        .as_ref()
        .filter(|status| status.media_width != 0 && status.media_type != 0)
        .map(|status| pb::Media {
            width_mm: if status.media_width == 4 {
                3.5
            } else {
                f64::from(status.media_width)
            },
            r#type: status.media_type_name().into(),
            tape_color: status.tape_color_name().into(),
            text_color: status.text_color_name().into(),
            ..Default::default()
        });
    pb::GetPrinterStatusResponse {
        model: info.model_name.into(),
        state: state.into(),
        detail,
        dpi: info.dpi.into(),
        raster_width_px: info.raster_width_px.into(),
        printable_width_px: info.tape_width_px.map(u32::from),
        media: media.into(),
        capabilities: capabilities(target, &info).into(),
        ..Default::default()
    }
}

fn capabilities(target: &Connection, info: &PrinterInfo) -> pb::PrinterCapabilities {
    pb::PrinterCapabilities {
        chain: info.supports_chain,
        precut: info.supports_precut
            || matches!(target, Connection::Usb { .. } | Connection::Usbprint { .. }),
        half_cut: matches!(target, Connection::Network { .. }),
        quality_modes: info.flags.contains(DeviceFlags::LEGACY_HIRES),
        ..Default::default()
    }
}

fn readiness(info: &PrinterInfo) -> (pb::PrinterState, String) {
    use pb::PrinterState;
    match &info.status {
        None => (
            PrinterState::StatusUnavailable,
            "The printer did not report its status.".into(),
        ),
        Some(status) if status.has_error() => (PrinterState::NotReady, status.error_description()),
        Some(status) if status.status_type == 4 => {
            (PrinterState::NotReady, "The printer is powered off.".into())
        }
        Some(status)
            if status.phase_type != 0
                || status.phase_number() != 0
                || matches!(status.status_type, 1 | 6) =>
        {
            (PrinterState::Busy, "The printer is busy.".into())
        }
        Some(status) if status.status_type != 0 => {
            (PrinterState::NotReady, status.status_type_name().into())
        }
        Some(_) if info.tape_width_px.is_none() => {
            (PrinterState::NotReady, "Load a supported cassette.".into())
        }
        Some(_) => (PrinterState::Ready, String::new()),
    }
}

#[derive(Clone, Copy)]
struct JobOptions {
    copies: u32,
    chain: bool,
    precut: bool,
    half_cut: bool,
    quality: PrintQuality,
}

impl JobOptions {
    fn parse(options: Option<&pb::PrintOptions>) -> Result<Self, ConnectError> {
        let defaults = pb::PrintOptions::default();
        let options = options.unwrap_or(&defaults);
        let copies = options.copies.unwrap_or(1);
        if copies == 0 {
            return Err(ConnectError::invalid_argument("copies must be positive"));
        }
        let quality = match options.quality.as_known() {
            Some(pb::PrintQuality::Unspecified | pb::PrintQuality::Standard) => {
                PrintQuality::Standard
            }
            Some(pb::PrintQuality::High) => PrintQuality::HighRes,
            Some(pb::PrintQuality::Draft) => PrintQuality::Draft,
            None => return Err(ConnectError::invalid_argument("unknown print quality")),
        };
        Ok(Self {
            copies,
            chain: options.chain,
            precut: options.precut,
            half_cut: options.half_cut,
            quality,
        })
    }

    fn validate(self, capabilities: &pb::PrinterCapabilities) -> Result<(), ConnectError> {
        if self.chain && !capabilities.chain {
            return Err(ConnectError::failed_precondition(
                "printer does not support chain printing",
            ));
        }
        if self.precut && !capabilities.precut {
            return Err(ConnectError::failed_precondition(
                "printer does not support precut",
            ));
        }
        if self.half_cut && !capabilities.half_cut {
            return Err(ConnectError::failed_precondition(
                "printer does not support half-cut",
            ));
        }
        if self.quality != PrintQuality::Standard && !capabilities.quality_modes {
            return Err(ConnectError::failed_precondition(
                "printer does not support the requested quality",
            ));
        }
        if capabilities.half_cut && self.copies > NetworkJob::MAX_COPIES {
            return Err(ConnectError::invalid_argument(format!(
                "Wi-Fi jobs allow at most {} copies",
                NetworkJob::MAX_COPIES
            )));
        }
        Ok(())
    }
}

enum Device {
    Usb(PtouchDevice),
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Bluetooth(BluetoothDevice),
    Network(NetworkPrinter),
}

impl Device {
    fn open(target: &Connection) -> Result<Self, ConnectError> {
        match target {
            Connection::Usb {
                location, vid, pid, ..
            } => {
                let device = PtouchDevice::open_at(*location).map_err(printer_error)?;
                let info = device.device_info();
                if (info.vid, info.pid) != (*vid, *pid) {
                    return Err(ConnectError::failed_precondition(
                        "USB device at the configured location does not match the configured VID/PID",
                    ));
                }
                Ok(Self::Usb(device))
            }
            #[cfg(windows)]
            Connection::Usbprint { instance_id } => PtouchDevice::open_usbprint(instance_id)
                .map(Self::Usb)
                .map_err(printer_error),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Connection::Bluetooth { address } => BluetoothDevice::open(address)
                .map(Self::Bluetooth)
                .map_err(printer_error),
            Connection::Network { ip } => NetworkPrinter::probe(*ip, NETWORK_STATUS_TIMEOUT)
                .map(Self::Network)
                .map_err(printer_error),
            #[cfg(not(windows))]
            Connection::Usbprint { .. } => Err(ConnectError::failed_precondition(
                "USBPRINT requires Windows",
            )),
            #[cfg(not(any(target_os = "linux", target_os = "macos")))]
            Connection::Bluetooth { .. } => Err(ConnectError::failed_precondition(
                "Bluetooth requires Linux or macOS",
            )),
        }
    }

    fn info(&mut self) -> Result<PrinterInfo, ConnectError> {
        match self {
            Self::Usb(device) => device.query_info().map_err(printer_error),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Bluetooth(device) => device.query_info().map_err(printer_error),
            Self::Network(device) => Ok(device.info().clone()),
        }
    }

    fn prepare(
        &mut self,
        info: &PrinterInfo,
        fallback_width: Option<u8>,
    ) -> Result<TapeProfile, ConnectError> {
        let width = match self {
            Self::Usb(device) => {
                device
                    .prepare_print(fallback_width)
                    .map_err(printer_error)?;
                device.tape_width_px()
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Bluetooth(device) => {
                device.init().map_err(printer_error)?;
                device.tape_width_px()
            }
            Self::Network(device) => {
                device
                    .check_ready()
                    .map_err(|error| ConnectError::failed_precondition(error.to_string()))?;
                info.tape_width_px
            }
        };
        let printable_width_px = width
            .filter(|width| *width > 0 && *width <= info.raster_width_px)
            .ok_or_else(|| {
                ConnectError::failed_precondition("printer did not report a usable tape width")
            })?;
        Ok(TapeProfile {
            dpi: info.dpi,
            printable_width_px,
            raster_width_px: info.raster_width_px,
        })
    }

    fn submit(
        &mut self,
        lines: &[Vec<u8>],
        chain: bool,
        options: JobOptions,
    ) -> ptouch_core::Result<()> {
        match self {
            Self::Usb(device) if options.precut => {
                device.print_raster_with_precut(lines, chain, options.quality)
            }
            Self::Usb(device) => device.print_raster(lines, chain, false, options.quality),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Bluetooth(device) => {
                device.print_raster_with_options(lines, chain, options.precut, options.quality)
            }
            Self::Network(_) => Err(PtouchError::UnsupportedOperation(
                "Wi-Fi copies must be submitted as one job",
            )),
        }
    }

    fn close(self) {
        let result = match self {
            Self::Usb(device) => device.close(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Bluetooth(device) => device.close(),
            Self::Network(_) => Ok(()),
        };
        if let Err(error) = result {
            log::warn!("Printer close failed: {error}");
        }
    }
}

fn printer_error(error: PtouchError) -> ConnectError {
    let message = error.to_string();
    match error {
        PtouchError::Timeout => ConnectError::deadline_exceeded(message),
        PtouchError::StatusError(_)
        | PtouchError::UnsupportedOperation(_)
        | PtouchError::UnsupportedQuality(_)
        | PtouchError::UnknownTapeWidth(_)
        | PtouchError::AmbiguousDevice
        | PtouchError::NotInitialized
        | PtouchError::PLiteMode(_)
        | PtouchError::UnsupportedRaster(_)
        | PtouchError::InvalidUsbInterface => ConnectError::failed_precondition(message),
        PtouchError::ImageTooLarge { .. } => ConnectError::invalid_argument(message),
        _ => ConnectError::unavailable(message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stops_copies_after_unconfirmed_or_interrupted_submission() {
        for error in [PtouchError::CompletionUnknown, PtouchError::Timeout] {
            let expected_outcome = if matches!(error, PtouchError::CompletionUnknown) {
                pb::PrintOutcome::SubmittedUnconfirmed
            } else {
                pb::PrintOutcome::Interrupted
            };
            let mut calls = Vec::new();
            let mut error = Some(error);
            let result = print_copies(3, true, false, |chain| {
                calls.push(chain);
                if calls.len() == 1 {
                    Ok(())
                } else {
                    Err(error.take().unwrap())
                }
            })
            .unwrap();
            assert_eq!(calls, [true, true]);
            assert_eq!(result.confirmed_copies, 1);
            assert_eq!(result.outcome.as_known(), Some(expected_outcome));
        }
    }

    #[test]
    fn finishes_only_the_last_copy_when_chaining_is_supported() {
        let mut calls = Vec::new();
        let result = print_copies(3, true, false, |chain| {
            calls.push(chain);
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, [true, true, false]);
        assert_eq!(result.confirmed_copies, 3);
    }
}
