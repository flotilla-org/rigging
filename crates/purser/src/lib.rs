//! Purser: an HTTP `CONNECT` proxy that ends TLS for the destinations a
//! client's policy names and writes bound credentials onto their requests, so
//! a harness never holds the secrets it uses.
#![cfg(unix)]

pub mod authority;
pub mod config;
mod connector;
mod control;
pub mod drive;
mod proxy;
mod registry;
mod terminate;

use std::{io, net::SocketAddr, sync::Arc};

use rigging_http_serve::{Caller, UnixServer};
use rustls::{
    ClientConfig, RootCertStore,
    crypto::{CryptoProvider, ring},
    pki_types::CertificateDer,
    pki_types::pem::PemObject,
};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};
use uuid::Uuid;

use crate::{authority::Authority, config::Config, registry::Registry};

/// What every connection shares.
pub(crate) struct Shared {
    pub boot_id: String,
    pub registry: Registry,
    pub authority: Authority,
    /// Offers HTTP/2 and HTTP/1.1.
    pub upstream_tls: Arc<ClientConfig>,
    /// Offers HTTP/1.1 alone, for upgrades.
    pub upstream_h1: Arc<ClientConfig>,
    pub allow_loopback: bool,
}

impl Shared {
    pub fn rules(&self, admission: &registry::Admission) -> connector::Rules {
        connector::Rules { private: admission.private, loopback: self.allow_loopback }
    }
}

/// A running proxy. Dropping it leaves its tasks running until the runtime
/// stops; [`Running::stop`] ends them.
pub struct Running {
    address: SocketAddr,
    boot_id: String,
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<io::Result<()>>>,
}

impl Running {
    pub async fn start(config: &Config) -> io::Result<Self> {
        let provider = Arc::new(ring::default_provider());
        let authority = Authority::load(&config.ca_certificate, &config.ca_key, provider.clone())?;
        let upstream = upstream_tls(config, provider)?;
        let upstream_tls = alpn(&upstream, &[b"h2", b"http/1.1"]);
        let upstream_h1 = alpn(&upstream, &[b"http/1.1"]);
        let boot_id = Uuid::new_v4().to_string();
        let shared = Arc::new(Shared {
            boot_id: boot_id.clone(),
            registry: Registry::new(config.lease()),
            authority,
            upstream_tls,
            upstream_h1,
            allow_loopback: config.allow_loopback,
        });
        let listener = TcpListener::bind(config.listen).await?;
        let address = listener.local_addr()?;
        let control = UnixServer::bind(&config.control_socket, 0o600).await?;
        let (stop, stopped) = watch::channel(false);
        let router = control::router(shared.clone());
        let mut control_stopped = stopped.clone();
        let tasks = vec![
            tokio::spawn(control.serve(router, Caller::<()>::Unix, async move {
                let _ = control_stopped.wait_for(|stop| *stop).await;
            })),
            tokio::spawn(proxy::serve(listener, shared, stopped)),
        ];
        Ok(Self { address, boot_id, stop, tasks })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn boot_id(&self) -> &str {
        &self.boot_id
    }

    /// Stops accepting, and ends the control API and every connection.
    pub async fn stop(self) -> io::Result<()> {
        let _ = self.stop.send(true);
        for task in self.tasks {
            task.await.map_err(io::Error::other)??;
        }
        Ok(())
    }
}

fn upstream_tls(config: &Config, provider: Arc<CryptoProvider>) -> io::Result<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = &config.upstream_roots {
        for certificate in CertificateDer::pem_file_iter(path).map_err(io::Error::other)? {
            roots.add(certificate.map_err(io::Error::other)?).map_err(io::Error::other)?;
        }
    }
    let tls = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(tls)
}

fn alpn(tls: &ClientConfig, protocols: &[&[u8]]) -> Arc<ClientConfig> {
    let mut tls = tls.clone();
    tls.alpn_protocols = protocols.iter().map(|protocol| protocol.to_vec()).collect();
    Arc::new(tls)
}
