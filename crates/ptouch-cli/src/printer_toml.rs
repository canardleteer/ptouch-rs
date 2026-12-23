// SPDX-License-Identifier: MIT

use ptouch_core::{
    device::{self, DeviceFlags},
    diagnostics,
    transport::UsbLocation,
};
use serde::Serialize;

#[derive(Serialize)]
struct Config {
    printers: Vec<Printer>,
}

#[derive(Serialize)]
struct Printer {
    id: String,
    name: String,
    connection: Selector,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Selector {
    Usb {
        location: String,
        vid: u16,
        pid: u16,
    },
    Usbprint {
        instance_id: String,
    },
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    Bluetooth {
        address: String,
    },
}

/// Discover printer selectors and serialize them in the server's config format.
pub(crate) fn discover() -> Result<String, toml::ser::Error> {
    let report = diagnostics::doctor(false);
    for error in report.errors {
        eprintln!("Discovery error: {error}");
    }

    let mut printers: Vec<_> = report
        .devices
        .into_iter()
        .filter(|device| device.configuration_error.is_none())
        .filter_map(|device| usb_printer(device.location, &device.vid, &device.pid))
        .collect();

    let mut native = report.usbprint_devices;
    native.sort_by_cached_key(|device| device.instance_id.to_ascii_uppercase());
    native.dedup_by(|left, right| left.instance_id.eq_ignore_ascii_case(&right.instance_id));
    printers.extend(
        native
            .into_iter()
            .enumerate()
            .map(|(index, device)| Printer {
                id: format!("usbprint-{}", index + 1),
                name: device.model.into(),
                connection: Selector::Usbprint {
                    instance_id: device.instance_id,
                },
            }),
    );

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    match ptouch_core::BluetoothDevice::paired_printers() {
        Ok(mut paired) => {
            paired.sort_by(|left, right| left.address.cmp(&right.address));
            paired.dedup_by(|left, right| left.address == right.address);
            printers.extend(paired.into_iter().map(|device| Printer {
                id: format!(
                    "bluetooth-{}",
                    device.address.to_ascii_lowercase().replace(':', "")
                ),
                name: device.name,
                connection: Selector::Bluetooth {
                    address: device.address,
                },
            }));
        }
        Err(error) => eprintln!("Bluetooth discovery error: {error}"),
    }

    printers.sort_by(|left, right| left.id.cmp(&right.id));
    toml::to_string_pretty(&Config { printers })
}

fn usb_printer(location: UsbLocation, vid: &str, pid: &str) -> Option<Printer> {
    let vid = u16::from_str_radix(vid, 16).ok()?;
    let pid = u16::from_str_radix(pid, 16).ok()?;
    let model = device::find_device(vid, pid)?;
    if model
        .flags
        .intersects(DeviceFlags::PLITE | DeviceFlags::UNSUP_RASTER)
    {
        return None;
    }
    Some(Printer {
        id: format!("usb-{}-{}", location.bus, location.address),
        name: model.name.into(),
        connection: Selector::Usb {
            location: location.to_string(),
            vid,
            pid,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_raster_capable_usb_devices_with_integer_ids() {
        let location = UsbLocation { bus: 1, address: 3 };
        let printer = usb_printer(location, "04f9", "20af").unwrap();
        assert!(usb_printer(location, "04f9", "2031").is_none());
        assert!(usb_printer(location, "04f9", "ffff").is_none());
        let output = toml::to_string_pretty(&Config {
            printers: vec![printer],
        })
        .unwrap();
        let config: toml::Table = toml::from_str(&output).unwrap();
        let printer = &config["printers"].as_array().unwrap()[0];
        let selector = &printer["connection"];
        assert_eq!(printer["id"].as_str(), Some("usb-1-3"));
        assert_eq!(printer["name"].as_str(), Some("PT-P710BT"));
        assert_eq!(selector["type"].as_str(), Some("usb"));
        assert_eq!(selector["location"].as_str(), Some("1:3"));
        assert_eq!(selector["vid"].as_integer(), Some(0x04f9));
        assert_eq!(selector["pid"].as_integer(), Some(0x20af));
    }
}
