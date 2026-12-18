//! Rust HTTP server (helper A). Contract: `serve` runs until `shutdown` resolves, then drains.
use crate::config::ServerConfig;
use crate::php::PhpBackend;
use std::future::Future;
use std::io;
use std::sync::Arc;

pub async fn serve(
    _config: ServerConfig,
    _php: Arc<dyn PhpBackend>,
    _shutdown: impl Future<Output = ()> + Send,
) -> io::Result<()> {
    unimplemented!("P1.1")
}
