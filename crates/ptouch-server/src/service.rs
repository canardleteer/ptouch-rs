// SPDX-License-Identifier: GPL-3.0-or-later

use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Seek},
    sync::Arc,
};

use connectrpc::{
    ConnectError, InboundStream, RequestContext, Response, ServiceRequest, ServiceResult,
};
use futures_util::StreamExt;
use tokio::{io::AsyncWriteExt, sync::Semaphore};

use crate::{
    config::{Config, PrinterConfig},
    pb::{
        self, PrinterService, layout_label::Document, print_stream_header::Content,
        print_stream_request::Part,
    },
    printer::Backend,
};

struct ConfiguredPrinter {
    config: PrinterConfig,
    operation: Arc<Semaphore>,
}

pub(crate) struct Service<B> {
    printers: BTreeMap<String, Arc<ConfiguredPrinter>>,
    backend: Arc<B>,
}

impl<B: Backend> Service<B> {
    pub fn new(config: Config, backend: B) -> Self {
        let printers = config
            .printers
            .into_iter()
            .map(|config| {
                (
                    config.id.clone(),
                    Arc::new(ConfiguredPrinter {
                        config,
                        operation: Arc::new(Semaphore::new(1)),
                    }),
                )
            })
            .collect();
        Self {
            printers,
            backend: Arc::new(backend),
        }
    }

    fn printer(&self, id: &str) -> Result<Arc<ConfiguredPrinter>, ConnectError> {
        if id.is_empty() {
            return Err(ConnectError::invalid_argument("printer_id is required"));
        }
        self.printers
            .get(id)
            .cloned()
            .ok_or_else(|| ConnectError::not_found(format!("unknown printer {id:?}")))
    }

    async fn run<T: Send + 'static>(
        &self,
        printer: Arc<ConfiguredPrinter>,
        run: impl FnOnce(&B, &PrinterConfig) -> Result<T, ConnectError> + Send + 'static,
    ) -> Result<T, ConnectError> {
        let permit = printer.operation.clone().try_acquire_owned().map_err(|_| {
            ConnectError::resource_exhausted("printer already has an active operation")
        })?;
        let backend = self.backend.clone();
        tokio::task::spawn_blocking(move || {
            // A disconnected client can drop its future while a device write is
            // still running. The blocking task retains exclusive access.
            let _permit = permit;
            run(&backend, &printer.config)
        })
        .await
        .map_err(|error| {
            log::error!("Printer worker failed: {error}");
            ConnectError::internal("printer worker failed")
        })?
    }
}

// The generated trait also accepts borrowed output. All replies here are owned.
#[allow(refining_impl_trait)]
impl<B: Backend> PrinterService for Service<B> {
    async fn list_printers(
        &self,
        _: RequestContext,
        _: ServiceRequest<'_, pb::ListPrintersRequest>,
    ) -> ServiceResult<pb::ListPrintersResponse> {
        Ok(Response::new(pb::ListPrintersResponse {
            printers: self
                .printers
                .values()
                .map(|printer| printer.config.descriptor())
                .collect(),
            ..Default::default()
        }))
    }

    async fn get_printer_status(
        &self,
        _: RequestContext,
        request: ServiceRequest<'_, pb::GetPrinterStatusRequest>,
    ) -> ServiceResult<pb::GetPrinterStatusResponse> {
        let printer = self.printer(request.view().printer_id)?;
        let response = self
            .run(printer, |backend, config| {
                let mut status = backend.status(&config.connection)?;
                status.printer = config.descriptor().into();
                Ok(status)
            })
            .await?;
        Ok(Response::new(response))
    }

    async fn print(
        &self,
        _: RequestContext,
        request: ServiceRequest<'_, pb::PrintRequest>,
    ) -> ServiceResult<pb::PrintResponse> {
        let printer = self.printer(request.view().printer_id)?;
        let request = request.to_owned_message();
        let result = self
            .run(printer, |backend, config| {
                backend.print(&config.connection, request)
            })
            .await?;
        Ok(Response::new(pb::PrintResponse {
            result: result.into(),
            ..Default::default()
        }))
    }

    async fn print_stream(
        &self,
        _: RequestContext,
        mut requests: InboundStream<pb::PrintStreamRequest>,
    ) -> ServiceResult<pb::PrintStreamResponse> {
        let first = requests.next().await.transpose()?.ok_or_else(|| {
            ConnectError::invalid_argument("first stream message must be a header")
        })?;
        let Some(Part::Header(mut header)) = first.to_owned_message().part else {
            return Err(ConnectError::invalid_argument(
                "first stream message must be a header",
            ));
        };
        let printer = self.printer(&header.printer_id)?;
        let content = header.content.take().ok_or_else(|| {
            ConnectError::invalid_argument("stream header must select a content format")
        })?;
        let file = receive_upload(requests, header.payload_size).await?;
        let result = self
            .run(printer, move |backend, config| {
                let request = uploaded_request(*header, content, file)?;
                backend.print(&config.connection, request)
            })
            .await?;
        Ok(Response::new(pb::PrintStreamResponse {
            result: result.into(),
            ..Default::default()
        }))
    }
}

async fn receive_upload(
    mut requests: InboundStream<pb::PrintStreamRequest>,
    payload_size: u64,
) -> Result<File, ConnectError> {
    if payload_size == 0 {
        return Err(ConnectError::invalid_argument(
            "stream header must declare a positive payload_size",
        ));
    }
    let file = tokio::task::spawn_blocking(tempfile::tempfile)
        .await
        .map_err(|_| ConnectError::internal("upload worker failed"))?
        .map_err(upload_io)?;
    let mut file = tokio::fs::File::from_std(file);
    let mut remaining = payload_size;
    while let Some(message) = requests.next().await {
        let Some(Part::Chunk(chunk)) = message?.to_owned_message().part else {
            return Err(ConnectError::invalid_argument(
                "only chunks may follow the stream header",
            ));
        };
        if chunk.is_empty() || chunk.len() as u64 > remaining {
            return Err(ConnectError::invalid_argument(
                "stream chunks must be nonempty and fit the declared payload_size",
            ));
        }
        remaining -= chunk.len() as u64;
        file.write_all(&chunk).await.map_err(upload_io)?;
    }
    if remaining != 0 {
        return Err(ConnectError::invalid_argument(
            "stream ended before the declared payload_size",
        ));
    }
    file.flush().await.map_err(upload_io)?;
    Ok(file.into_std().await)
}

fn uploaded_request(
    header: pb::PrintStreamHeader,
    content: Content,
    mut file: File,
) -> Result<pb::PrintRequest, ConnectError> {
    let mut payload = Vec::new();
    file.rewind().map_err(upload_io)?;
    file.read_to_end(&mut payload).map_err(upload_io)?;
    let content = match content {
        Content::Image(options) => pb::AdHocLabel {
            options: (*options).into(),
            image: payload,
            ..Default::default()
        }
        .into(),
        Content::Ptl(template) => pb::LayoutLabel {
            template: (*template).into(),
            document: Some(Document::Ptl(String::from_utf8(payload).map_err(|_| {
                ConnectError::invalid_argument("PTL uploads must be UTF-8")
            })?)),
            ..Default::default()
        }
        .into(),
        Content::Lbx(template) => pb::LayoutLabel {
            template: (*template).into(),
            document: Some(Document::Lbx(payload)),
            ..Default::default()
        }
        .into(),
        Content::PackedRaster(profile) => pb::PackedRaster {
            profile: (*profile).into(),
            lines: payload,
            ..Default::default()
        }
        .into(),
    };
    Ok(pb::PrintRequest {
        printer_id: header.printer_id,
        options: header.options,
        content,
        ..Default::default()
    })
}

fn upload_io(error: std::io::Error) -> ConnectError {
    log::error!("Print upload I/O failed: {error}");
    ConnectError::internal("could not spool print upload")
}
