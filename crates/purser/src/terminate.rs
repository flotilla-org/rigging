//! A terminated destination: TLS ended under a minted leaf, each request
//! forwarded over the proxy's own TLS connection to the destination with the
//! client's bound credentials written on.

use std::{
    convert::Infallible,
    io,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use http::{HeaderMap, HeaderName, Request, Response, header};
use http_body_util::BodyExt;
use hyper::{
    body::Incoming, client::conn::http1 as client_http1, server::conn::http1 as server_http1, service::service_fn, upgrade::Upgraded,
};
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::{TlsConnector, client::TlsStream};
use tracing::{Instrument, field::Empty, info, info_span, warn};

use crate::{
    Shared, authority,
    proxy::{Body, Refusal},
    registry::{Admission, Target},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

pub type Upstream = TlsStream<TcpStream>;

/// Connects to the destination and completes TLS with it, checking its
/// certificate against the destination's name.
pub async fn connect(shared: &Shared, target: &Target) -> Result<Upstream, Refusal> {
    let host = bare(&target.0);
    let tcp = match timeout(CONNECT_TIMEOUT, TcpStream::connect((host, target.1))).await {
        Ok(Ok(tcp)) => tcp,
        Ok(Err(error)) => return Err(Refusal::Upstream(connect_error(&error))),
        Err(_) => return Err(Refusal::Upstream("connection_timeout")),
    };
    let name = ServerName::try_from(host.to_owned()).map_err(|_| Refusal::BadAuthority)?;
    match timeout(CONNECT_TIMEOUT, TlsConnector::from(shared.upstream_tls.clone()).connect(name, tcp)).await {
        Ok(Ok(tls)) => Ok(tls),
        Ok(Err(error)) => Err(Refusal::Upstream(tls_error(&error))),
        Err(_) => Err(Refusal::Upstream("connection_timeout")),
    }
}

/// An IPv6 literal without its brackets.
pub fn bare(host: &str) -> &str {
    host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host)
}

fn connect_error(error: &io::Error) -> &'static str {
    match error.kind() {
        io::ErrorKind::ConnectionRefused => "connection_refused",
        io::ErrorKind::TimedOut => "connection_timeout",
        _ if error.to_string().contains("lookup") => "dns_error",
        _ => "destination_unavailable",
    }
}

fn tls_error(error: &io::Error) -> &'static str {
    match error.get_ref().and_then(|inner| inner.downcast_ref::<rustls::Error>()) {
        Some(rustls::Error::InvalidCertificate(_)) => "tls_certificate_error",
        Some(rustls::Error::AlertReceived(_)) => "tls_alert_received",
        _ => "tls_protocol_error",
    }
}

struct Connection {
    shared: Arc<Shared>,
    admission: Admission,
    target: Target,
    destination: String,
    pool: Arc<Pool>,
}

/// Ends the client's TLS and serves its requests until either side closes.
pub async fn serve(shared: Arc<Shared>, admission: Admission, target: Target, upgraded: Upgraded, upstream: Upstream) {
    let host = target.0.clone();
    let accepted = authority::accept(TokioIo::new(upgraded), |hello| {
        let name = hello.server_name().map(str::to_ascii_lowercase).unwrap_or(host);
        shared.authority.server_config(&name, vec![b"http/1.1".to_vec()])
    })
    .await;
    let tls = match accepted {
        Ok(tls) => tls,
        Err(error) => {
            info!(%error, "client TLS handshake failed");
            return;
        }
    };
    let pool = Arc::new(Pool::default());
    match handshake(upstream).await {
        Ok(sender) => pool.release(sender),
        Err(refusal) => warn!(?refusal, "upstream HTTP handshake failed"),
    }
    let destination = format!("{}:{}", target.0, target.1);
    let connection = Arc::new(Connection { shared, admission, target, destination, pool });
    let service = service_fn(move |request| forward(connection.clone(), request));
    if let Err(error) = server_http1::Builder::new().serve_connection(TokioIo::new(tls), service).with_upgrades().await {
        info!(%error, "terminated connection ended");
    }
}

async fn forward(connection: Arc<Connection>, request: Request<Incoming>) -> Result<Response<Body>, Infallible> {
    let admission = &connection.admission;
    let span = info_span!(
        "request",
        client = admission.client.as_str(),
        group = admission.group.as_deref(),
        destination = connection.destination.as_str(),
        action = "terminate",
        status = Empty,
    );
    let response = send(&connection, request).instrument(span.clone()).await.unwrap_or_else(Refusal::respond);
    span.record("status", response.status().as_u16());
    span.in_scope(|| info!("request answered"));
    Ok(response)
}

async fn send(connection: &Connection, mut request: Request<Incoming>) -> Result<Response<Body>, Refusal> {
    strip_hop_by_hop(request.headers_mut());
    for (name, value) in connection.shared.registry.injections(&connection.admission.client, &connection.target) {
        // `insert` replaces every value the client sent under that name.
        request.headers_mut().insert(name, value);
    }
    let mut sender = connection.pool.take(connection).await?;
    let response = sender.send_request(request).await.map_err(|_| Refusal::Upstream("connection_terminated"))?;
    connection.pool.release(sender);
    let mut response = response.map(|body| body.boxed());
    strip_hop_by_hop(response.headers_mut());
    Ok(response)
}

async fn handshake(upstream: Upstream) -> Result<client_http1::SendRequest<Incoming>, Refusal> {
    let (sender, driver) = client_http1::handshake(TokioIo::new(upstream)).await.map_err(|_| Refusal::Upstream("http_protocol_error"))?;
    tokio::spawn(async move {
        if let Err(error) = driver.with_upgrades().await {
            info!(%error, "upstream connection ended");
        }
    });
    Ok(sender)
}

/// Idle HTTP/1.1 connections to the destination.
#[derive(Default)]
struct Pool {
    idle: Mutex<Vec<client_http1::SendRequest<Incoming>>>,
}

impl Pool {
    async fn take(&self, connection: &Connection) -> Result<client_http1::SendRequest<Incoming>, Refusal> {
        while let Some(sender) = self.idle.lock().expect("pool").pop() {
            if sender.is_ready() {
                return Ok(sender);
            }
        }
        handshake(connect(&connection.shared, &connection.target).await?).await
    }

    /// Returns the connection once its response has been read to the end.
    fn release(self: &Arc<Self>, mut sender: client_http1::SendRequest<Incoming>) {
        let pool: Weak<Self> = Arc::downgrade(self);
        tokio::spawn(async move {
            if sender.ready().await.is_ok()
                && let Some(pool) = pool.upgrade()
            {
                pool.idle.lock().expect("pool").push(sender);
            }
        });
    }
}

/// Removes the headers that describe one hop, not the message.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let listed: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in listed {
        headers.remove(name);
    }
    for name in [
        header::CONNECTION,
        header::PROXY_AUTHORIZATION,
        header::PROXY_AUTHENTICATE,
        header::TE,
        header::TRAILER,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
    ] {
        headers.remove(name);
    }
    for name in ["keep-alive", "proxy-connection"] {
        headers.remove(name);
    }
}
