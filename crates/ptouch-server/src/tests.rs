// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use clap::CommandFactory;
use connectrpc::{
    ConnectError, ErrorCode, Server,
    client::{ClientConfig, HttpClient},
    stream_iter,
};
use futures_util::{StreamExt, stream};
use tokio::sync::oneshot;

use crate::{
    config::{Cli, Config, Connection},
    label::{Label, TapeProfile},
    pb::{
        self, PrinterServiceExt, layout_label::Document, print_stream_header::Content,
        print_stream_request::Part,
    },
    printer::Backend,
    service::Service,
};

const CONFIG: &str = r#"
[[printers]]
id = "offline"
connection = { type = "network", ip = "192.0.2.3" }

[[printers]]
id = "bench"
name = "Workbench"
connection = { type = "network", ip = "192.0.2.1" }

[[printers]]
id = "office"
connection = { type = "network", ip = "192.0.2.2" }
"#;

const LAYOUT: &str = r#"
version = 1
tape_width_mm = 12
dpi = 180
font_name = "DejaVu Sans"
font_margin = 0

[[elements]]
type = "text"
content = "{{room}}"
align = "left"
rotation = 0.0
"#;

#[test]
fn validates_config_and_clap() {
    Cli::command().debug_assert();
    let config = Config::parse(CONFIG).unwrap();
    assert_eq!(config.printers.len(), 3);
    assert!(Config::parse(&CONFIG.replace("id = \"office\"", "id = \"bench\"")).is_err());
    assert!(Config::parse(&CONFIG.replace("192.0.2.2", "192.0.2.1")).is_err());
    assert!(Config::parse(&CONFIG.replace("192.0.2.2", "224.0.0.1")).is_err());
    let usb = Config::parse(r#"
[[printers]]
id = "usb"
connection = { type = "usb", location = "1:3", vid = 0x04f9, pid = 0x20af, fallback_media_width_mm = 12 }
"#).unwrap();
    assert!(matches!(
        usb.printers[0].connection,
        Connection::Usb {
            fallback_media_width_mm: Some(12),
            ..
        }
    ));
}

#[test]
fn embedded_svg_does_not_resolve_host_files() {
    use ptouch_render::image_loader::{ImageLoadOptions, load_image, load_image_from_reader};

    let dir = tempfile::tempdir().unwrap();
    let picture = dir.path().join("picture.svg");
    std::fs::write(&picture, r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="4" height="4"/></svg>"#).unwrap();
    let svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="8" height="8"><image width="8" height="8" xlink:href="{}"/></svg>"#,
        picture.display()
    );
    let document = dir.path().join("document.svg");
    std::fs::write(&document, &svg).unwrap();

    let options = ImageLoadOptions {
        auto_invert: false,
        ..Default::default()
    };
    assert!(load_image(&document, &options).unwrap().get_pixel(1, 1));
    assert!(
        !load_image_from_reader(svg.as_bytes(), &options)
            .unwrap()
            .get_pixel(1, 1)
    );
}

#[derive(Clone, Default)]
struct Fake {
    printed: Arc<Mutex<Vec<String>>>,
    gate: Option<Arc<Gate>>,
}

struct Gate {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl Backend for Fake {
    fn status(&self, target: &Connection) -> Result<pb::GetPrinterStatusResponse, ConnectError> {
        if target_ip(target) == "192.0.2.3" {
            return Err(ConnectError::unavailable("fake printer is offline"));
        }
        Ok(pb::GetPrinterStatusResponse {
            model: "Fake P-Touch".into(),
            state: pb::PrinterState::Ready.into(),
            dpi: 180,
            raster_width_px: 128,
            printable_width_px: Some(70),
            ..Default::default()
        })
    }

    fn print(
        &self,
        target: &Connection,
        request: pb::PrintRequest,
    ) -> Result<pb::PrintResult, ConnectError> {
        let ip = target_ip(target);
        if let Some(gate) = &self.gate
            && ip == "192.0.2.1"
            && let Some(entered) = gate.entered.lock().unwrap().take()
        {
            entered.send(()).unwrap();
            gate.release
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        }
        let raster = Label::parse(request.content)?.rasterize(TapeProfile {
            dpi: 180,
            printable_width_px: 70,
            raster_width_px: 128,
        })?;
        assert!(!raster.is_empty());
        self.printed.lock().unwrap().push(ip);
        Ok(pb::PrintResult {
            outcome: pb::PrintOutcome::Completed.into(),
            confirmed_copies: request.options.copies.unwrap_or(1),
            ..Default::default()
        })
    }
}

fn target_ip(target: &Connection) -> String {
    let Connection::Network { ip } = target else {
        panic!("expected a network fixture")
    };
    ip.to_string()
}

struct TestServer {
    address: std::net::SocketAddr,
    _shutdown: oneshot::Sender<()>,
}

impl TestServer {
    async fn start(backend: Fake) -> Self {
        let server = Server::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let router = Arc::new(Service::new(Config::parse(CONFIG).unwrap(), backend))
            .register(connectrpc::Router::new());
        let (shutdown, signal) = oneshot::channel();
        tokio::spawn(async move {
            server
                .serve_with_graceful_shutdown(router, async {
                    let _ = signal.await;
                })
                .await
                .unwrap();
        });
        Self {
            address,
            _shutdown: shutdown,
        }
    }

    fn client(&self, json: bool) -> pb::PrinterServiceClient<HttpClient> {
        let config = ClientConfig::new(format!("http://{}", self.address).parse().unwrap());
        let config = if json { config.json() } else { config.proto() };
        pb::PrinterServiceClient::new(HttpClient::plaintext_http2_only(), config)
    }
}

fn status(printer_id: &str) -> pb::GetPrinterStatusRequest {
    pb::GetPrinterStatusRequest {
        printer_id: printer_id.into(),
        ..Default::default()
    }
}

fn raw_label(printer_id: &str, lines: Vec<u8>) -> pb::PrintRequest {
    pb::PrintRequest {
        printer_id: printer_id.into(),
        content: pb::PackedRaster {
            profile: pb::RasterProfile {
                dpi: 180,
                printable_width_px: 70,
                ..Default::default()
            }
            .into(),
            lines,
            ..Default::default()
        }
        .into(),
        ..Default::default()
    }
}

fn template() -> pb::TemplateOptions {
    pb::TemplateOptions {
        values: [("room".into(), "Office".into())].into_iter().collect(),
        ..Default::default()
    }
}

#[tokio::test]
async fn lists_checks_and_prints_each_payload() {
    let fake = Fake::default();
    let server = TestServer::start(fake.clone()).await;
    let client = server.client(true);
    let list = client
        .list_printers(pb::ListPrintersRequest::default())
        .await
        .unwrap()
        .into_owned();
    assert_eq!(
        list.printers
            .iter()
            .map(|p| p.id.as_str())
            .collect::<Vec<_>>(),
        ["bench", "office", "offline"]
    );
    assert_eq!(list.printers[0].name, "Workbench");
    assert_eq!(
        client
            .get_printer_status(status("offline"))
            .await
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    assert_eq!(
        client
            .get_printer_status(status("wrong"))
            .await
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    );
    assert_eq!(
        client
            .get_printer_status(status(""))
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let printer = client
        .get_printer_status(status("office"))
        .await
        .unwrap()
        .into_owned();
    assert_eq!(printer.printer.id, "office");
    assert_eq!(printer.printable_width_px, Some(70));

    let ad_hoc = pb::AdHocLabel {
        options: pb::AdHocOptions { text_lines: vec!["Hello".into()], ..Default::default() }.into(),
        image: br#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="3" height="4"/></svg>"#.to_vec(),
        ..Default::default()
    };
    let layout = pb::LayoutLabel {
        template: template().into(),
        document: Some(Document::Ptl(LAYOUT.into())),
        ..Default::default()
    };
    for content in [ad_hoc.into(), layout.into()] {
        let response = client
            .print(pb::PrintRequest {
                printer_id: "bench".into(),
                content,
                ..Default::default()
            })
            .await
            .unwrap()
            .into_owned();
        assert_eq!(
            response.result.outcome.as_known(),
            Some(pb::PrintOutcome::Completed)
        );
    }
    let response = server
        .client(false)
        .print(raw_label("office", vec![0; 16]))
        .await
        .unwrap()
        .into_owned();
    assert_eq!(response.result.confirmed_copies, 1);
    assert_eq!(
        *fake.printed.lock().unwrap(),
        ["192.0.2.1", "192.0.2.1", "192.0.2.2"]
    );

    assert_eq!(
        client
            .print(raw_label("office", vec![0; 15]))
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    assert_eq!(
        client
            .print(raw_label("office", vec![255; 16]))
            .await
            .unwrap_err()
            .code,
        ErrorCode::InvalidArgument
    );
    let mut changed_tape = raw_label("office", vec![0; 16]);
    let Some(pb::print_request::Content::PackedRaster(raster)) = &mut changed_tape.content else {
        unreachable!()
    };
    raster.profile.as_option_mut().unwrap().printable_width_px = 76;
    assert_eq!(
        client.print(changed_tape).await.unwrap_err().code,
        ErrorCode::FailedPrecondition
    );
    assert_eq!(fake.printed.lock().unwrap().len(), 3);
}

fn header(size: usize) -> pb::PrintStreamRequest {
    pb::PrintStreamRequest {
        part: pb::PrintStreamHeader {
            printer_id: "bench".into(),
            payload_size: size as u64,
            content: Some(Content::Ptl(Box::new(template()))),
            ..Default::default()
        }
        .into(),
        ..Default::default()
    }
}

fn chunk(data: &[u8]) -> pb::PrintStreamRequest {
    pb::PrintStreamRequest {
        part: Some(Part::Chunk(data.to_vec())),
        ..Default::default()
    }
}

#[tokio::test]
async fn streams_large_job_only_after_complete_upload() {
    let fake = Fake::default();
    let server = TestServer::start(fake.clone()).await;
    let client = server.client(false);
    for frames in [
        vec![chunk(b"first")],
        vec![header(5), chunk(b"short"), chunk(b"extra")],
        vec![header(6), chunk(b"short")],
        vec![header(5), header(5), chunk(b"extra")],
    ] {
        let error = client.print_stream(stream_iter(frames)).await.unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }

    // Cancel after sending a header and a prefix while the body is still open.
    let (sent, prefix_polled) = oneshot::channel();
    let frames = stream::iter([header(10), chunk(b"prefix")]).chain(stream::once(async {
        let _ = sent.send(());
        std::future::pending::<pb::PrintStreamRequest>().await
    }));
    let cancel_client = server.client(false);
    let call = tokio::spawn(async move { cancel_client.print_stream(frames).await });
    tokio::time::timeout(Duration::from_secs(5), prefix_polled)
        .await
        .unwrap()
        .unwrap();
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
    assert!(fake.printed.lock().unwrap().is_empty());

    let mut data = LAYOUT.as_bytes().to_vec();
    data.extend(b"\n#".iter().copied());
    data.resize(5 * 1024 * 1024, b' ');
    let frames = std::iter::once(header(data.len()))
        .chain(data.chunks(1024 * 1024).map(chunk))
        .collect::<Vec<_>>();
    let result = client
        .print_stream(stream_iter(frames))
        .await
        .unwrap()
        .into_owned();
    assert_eq!(
        result.result.outcome.as_known(),
        Some(pb::PrintOutcome::Completed)
    );
    assert_eq!(*fake.printed.lock().unwrap(), ["192.0.2.1"]);
}

#[tokio::test]
async fn isolates_concurrent_printers_and_holds_permit_after_cancellation() {
    let (entered, printing) = oneshot::channel();
    let (release, released) = mpsc::channel();
    let fake = Fake {
        gate: Some(Arc::new(Gate {
            entered: Mutex::new(Some(entered)),
            release: Mutex::new(released),
        })),
        ..Default::default()
    };
    let server = TestServer::start(fake.clone()).await;
    let first = server.client(false);
    let call = tokio::spawn(async move { first.print(raw_label("bench", vec![0; 16])).await });
    tokio::time::timeout(Duration::from_secs(5), printing)
        .await
        .unwrap()
        .unwrap();
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
    let second = server.client(false);
    assert_eq!(
        second
            .get_printer_status(status("bench"))
            .await
            .unwrap_err()
            .code,
        ErrorCode::ResourceExhausted
    );
    assert_eq!(
        second
            .print(raw_label("office", vec![0; 16]))
            .await
            .unwrap()
            .into_owned()
            .result
            .confirmed_copies,
        1
    );
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while second.get_printer_status(status("bench")).await.is_err() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(*fake.printed.lock().unwrap(), ["192.0.2.2", "192.0.2.1"]);
}
