# Connect RPC server

[Project home](../README.md) · [Build from source](building.md)

`ptouch-server` gives clients access to the printers attached to a host. The
`ptouch.v1alpha1.PrinterService` schema lives in `protos/ptouch/v1alpha1/`.
Clients can use Connect with binary Protobuf or ProtoJSON.

## Configure printers

Discover connected USB printers and supported paired Bluetooth printers and
write a starter configuration.

```sh
ptouch doctor --toml > printers.toml
```

The command writes TOML to stdout and discovery errors to stderr. Keep one
entry per physical printer if it appears under multiple connection types. Pick
stable client-facing IDs and update USB locations when addresses change on
reconnect. Add Wi-Fi printers by IP as shown below.

```toml
[[printers]]
id = "bench"
name = "Workbench label printer"
connection = { type = "usb", location = "1:3", vid = 0x04f9, pid = 0x20af }

[[printers]]
id = "office"
name = "Office PT-P900W"
connection = { type = "network", ip = "192.0.2.20" }
```

The other selectors are `connection = { type = "bluetooth", address = "AA:BB:CC:DD:EE:FF" }`
for a paired printer on [Linux or macOS](bluetooth.md), and
`connection = { type = "usbprint", instance_id = "…" }` for the printer instance
ID reported by `ptouch doctor` on [Windows](windows.md). For USB PT-E550W units
that stay silent during a status query, set `fallback_media_width_mm` in the USB
connection to the installed TZe tape width.

```sh
nix run .#ptouch-server -- --config printers.toml
cargo run -p ptouch-server --locked -- --config printers.toml
```

Set `PTOUCH_SERVER_CONFIG` to supply the configuration path, or `PTOUCH_SERVER_LISTEN`
to set the bind address. The default is `127.0.0.1:50051`. Flags take precedence over
environment variables. Use a trusted network or a reverse proxy with access controls
for a non-loopback listener.

## Call the service

Run these examples from the repository root. `ListPrinters` returns all configured
printers, including disconnected ones. Use `GetPrinterStatus` to check readiness,
media, supported print options, and the raster dimensions for a selected printer.

```sh
rpc=http://127.0.0.1:50051/ptouch.v1alpha1.PrinterService

buf curl --schema protos --reflect=false "$rpc/ListPrinters"
buf curl --schema protos --reflect=false \
  --data '{"printerId":"bench"}' "$rpc/GetPrinterStatus"
buf curl --schema protos --reflect=false \
  --data '{"printerId":"bench","adHoc":{"options":{"textLines":["Hello"]}}}' \
  "$rpc/Print"
```

`Print` takes one content variant. Ad hoc labels accept text and/or image bytes.
Layouts accept `.ptl` text or `.lbx` bytes and a `template.values` map. Supply values
for the layout's placeholders, or set `template.allowMissing` to leave them blank.
Use self-contained assets in uploads. For packed raster, supply the DPI and printable
width from `GetPrinterStatus` and concatenate one full print-head raster line per
column in print order. Use the bit order and centering of `bitmap_to_raster_lines`
in `ptouch-render`. `options.copies` defaults to one.

`PrintStream` accepts a header followed by bytes in order and returns one print
result. Use HTTP/2 and keep each encoded message comfortably below 4 MiB, allowing
for the base64 expansion of bytes in ProtoJSON. This example streams a saved PTL job.

```sh
python3 - label.ptl <<'PY' | buf curl --http2-prior-knowledge \
  --schema protos --reflect=false --data @- "$rpc/PrintStream"
import base64
import json
from pathlib import Path
import sys

with Path(sys.argv[1]).open("rb") as label:
    label.seek(0, 2)
    size = label.tell()
    label.seek(0)
    print(json.dumps({"header": {"printerId": "bench", "payloadSize": str(size), "ptl": {}}}))
    while chunk := label.read(1024 * 1024):
        print(json.dumps({"chunk": base64.b64encode(chunk).decode("ascii")}))
PY
```

Check the returned print outcome before resubmitting a job. A successful Wi-Fi
transfer returns `PRINT_OUTCOME_SUBMITTED_UNCONFIRMED` because the network backend
cannot confirm physical output. `confirmedCopies` counts only copies confirmed by
the printer before the result.
