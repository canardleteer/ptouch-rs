// SPDX-License-Identifier: GPL-3.0-or-later

use std::{collections::HashSet, fs, net::IpAddr, net::SocketAddr, path::PathBuf};

use clap::Parser;
use ptouch_core::transport::UsbLocation;
use serde::{Deserialize, Deserializer, de};

use crate::pb::{Printer, PrinterTransport};

#[derive(Parser)]
#[command(version, about)]
pub(crate) struct Cli {
    /// TOML file listing the printers served by this process.
    #[arg(long, env = "PTOUCH_SERVER_CONFIG")]
    pub config: PathBuf,

    /// HTTP address. Bind outside loopback on a trusted network or behind a proxy.
    #[arg(long, env = "PTOUCH_SERVER_LISTEN", default_value = "127.0.0.1:50051")]
    pub listen: SocketAddr,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Config {
    #[serde(default)]
    pub printers: Vec<PrinterConfig>,
}

impl Config {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let data =
            fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
        Self::parse(&data).map_err(|error| format!("{}: {error}", path.display()))
    }

    pub fn parse(data: &str) -> Result<Self, String> {
        let mut config: Self = toml::from_str(data).map_err(|error| error.to_string())?;
        let mut ids = HashSet::new();
        let mut selectors = HashSet::new();
        for printer in &mut config.printers {
            if printer.id.trim().is_empty() || printer.id.trim() != printer.id {
                return Err(
                    "printer IDs must be nonempty and have no surrounding whitespace".into(),
                );
            }
            if !ids.insert(printer.id.clone()) {
                return Err(format!("duplicate printer ID {:?}", printer.id));
            }
            let selector = printer
                .connection
                .validate()
                .map_err(|error| format!("printer {:?}: {error}", printer.id))?;
            if !selectors.insert(selector) {
                return Err(format!(
                    "printer {:?} repeats a connection selector",
                    printer.id
                ));
            }
        }
        Ok(config)
    }
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrinterConfig {
    pub id: String,
    pub name: Option<String>,
    pub connection: Connection,
}

impl PrinterConfig {
    pub fn descriptor(&self) -> Printer {
        Printer {
            id: self.id.clone(),
            name: self.name.clone().unwrap_or_else(|| self.id.clone()),
            transport: self.connection.transport().into(),
            ..Default::default()
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Connection {
    Usb {
        #[serde(deserialize_with = "usb_location")]
        location: UsbLocation,
        vid: u16,
        pid: u16,
        #[serde(default, deserialize_with = "media_width")]
        fallback_media_width_mm: Option<u8>,
    },
    Usbprint {
        instance_id: String,
    },
    Bluetooth {
        address: String,
    },
    Network {
        ip: IpAddr,
    },
}

impl Connection {
    pub fn transport(&self) -> PrinterTransport {
        match self {
            Self::Usb { .. } => PrinterTransport::Usb,
            Self::Usbprint { .. } => PrinterTransport::Usbprint,
            Self::Bluetooth { .. } => PrinterTransport::Bluetooth,
            Self::Network { .. } => PrinterTransport::Network,
        }
    }

    fn validate(&mut self) -> Result<(PrinterTransport, String), &'static str> {
        let selector = match self {
            Self::Usb {
                location, vid, pid, ..
            } => {
                if ptouch_core::device::find_device(*vid, *pid).is_none() {
                    return Err("USB vid and pid must identify a supported model");
                }
                location.to_string()
            }
            Self::Usbprint { instance_id } => {
                if !cfg!(windows) {
                    return Err("USBPRINT requires Windows");
                }
                if instance_id.trim().is_empty() {
                    return Err("USBPRINT requires an instance ID from ptouch doctor");
                }
                instance_id.to_ascii_uppercase()
            }
            Self::Bluetooth { address } => {
                if !cfg!(any(target_os = "linux", target_os = "macos")) {
                    return Err("Bluetooth requires Linux or macOS");
                }
                if address.len() != 17
                    || !address.split(':').all(|part| {
                        part.len() == 2 && part.bytes().all(|digit| digit.is_ascii_hexdigit())
                    })
                {
                    return Err("Bluetooth requires a colon-separated address");
                }
                address.make_ascii_uppercase();
                address.clone()
            }
            Self::Network { ip } => {
                if ip.is_unspecified()
                    || ip.is_multicast()
                    || matches!(ip, IpAddr::V4(v4) if v4.is_broadcast())
                {
                    return Err("network printers require a unicast IP address");
                }
                ip.to_string()
            }
        };
        Ok((self.transport(), selector))
    }
}

fn usb_location<'de, D: Deserializer<'de>>(d: D) -> Result<UsbLocation, D::Error> {
    String::deserialize(d)?.parse().map_err(de::Error::custom)
}

fn media_width<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u8>, D::Error> {
    match f64::deserialize(d)? {
        3.5 | 4.0 => Ok(Some(4)),
        width @ (6.0 | 9.0 | 12.0 | 18.0 | 24.0) => Ok(Some(width as u8)),
        _ => Err(de::Error::custom(
            "select a TZe width of 3.5, 6, 9, 12, 18 or 24 mm",
        )),
    }
}
