// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::Arc;

use clap::Parser;

mod config;
mod label;
mod printer;
mod service;

connectrpc::include_generated!();
pub(crate) use ptouch::v1alpha1 as pb;

use pb::PrinterServiceExt;

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    #[cfg(windows)]
    if let Some(code) = ptouch_core::usbprint::run_worker_from_args() {
        std::process::exit(code);
    }

    #[cfg(target_os = "macos")]
    if printer::macos::run_if_helper()? {
        return Ok(());
    }

    let cli = config::Cli::parse();
    #[cfg(windows)]
    ptouch_core::usbprint::configure_worker(std::env::current_exe()?)?;
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let config = config::Config::load(&cli.config)?;
    let count = config.printers.len();
    let router = Arc::new(service::Service::new(config, printer::Hardware))
        .register(connectrpc::Router::new());
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let server = connectrpc::Server::bind(cli.listen).await?;
            log::info!(
                "Listening on {} with {count} configured printer(s)",
                server.local_addr()?
            );
            server
                .serve_with_graceful_shutdown(router, shutdown())
                .await
        })
}

async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut terminate) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = terminate.recv() => {},
            result = tokio::signal::ctrl_c() => {
                if let Err(error) = result { log::error!("Could not wait for Ctrl-C: {error}"); }
            },
        }
        return;
    }
    if let Err(error) = tokio::signal::ctrl_c().await {
        log::error!("Could not wait for Ctrl-C: {error}");
    }
}

#[cfg(test)]
mod tests;
