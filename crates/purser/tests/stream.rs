#![cfg(unix)]

mod common;

use std::{sync::Arc, time::Duration};

use bytes::Bytes;
use common::*;
use http::{Request, Response, StatusCode, Version};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use purser_types::{Binding, Form};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::timeout,
};

const PATIENCE: Duration = Duration::from_secs(5);

async fn bound(lab: &Lab, upstream: &Upstream) {
    lab.client("harness", vec![terminate(&upstream.authority())]).await;
    lab.credential("token", &upstream.authority(), Form::Bearer, "real-token").await;
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");
}

/// Sends GET / over whichever protocol the client's TLS negotiated, and
/// returns that protocol and the upstream's echo.
async fn get(lab: &Lab, upstream: &Upstream, offer: &[&[u8]]) -> (Option<Vec<u8>>, serde_json::Value) {
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", offer).await;
    let alpn = tls.get_ref().1.alpn_protocol().map(<[u8]>::to_vec);
    let response = if alpn.as_deref() == Some(b"h2") {
        let request = Request::get(format!("https://{}/", upstream.authority())).body(full("")).expect("request");
        http2(tls).await.send_request(request).await.expect("response")
    } else {
        let request = Request::get("/").header("host", upstream.authority()).body(full("")).expect("request");
        http1(tls).await.send_request(request).await.expect("response")
    };
    assert_eq!(response.status(), StatusCode::OK);
    (alpn, json(response).await)
}

#[tokio::test]
async fn http2_is_kept_on_each_side_where_alpn_offers_it() {
    let lab = Lab::start().await;
    let h2 = lab.upstream(&[b"h2", b"http/1.1"], echo_headers()).await;
    let h1 = lab.upstream(&[b"http/1.1"], echo_headers()).await;
    lab.client("harness", vec![terminate(&h2.authority()), terminate(&h1.authority())]).await;
    lab.credential("token", &h2.authority(), Form::Bearer, "real-token").await;
    lab.control.put_binding("b", &Binding { client: "harness".into(), credential: "token".into() }).await.expect("binding");

    let (both, both_echo) = get(&lab, &h2, &[b"h2", b"http/1.1"]).await;
    let (client_h1, client_h1_echo) = get(&lab, &h2, &[b"http/1.1"]).await;
    let (upstream_h1, upstream_h1_echo) = get(&lab, &h1, &[b"h2", b"http/1.1"]).await;

    assert_eq!(both.as_deref(), Some(&b"h2"[..]));
    assert_eq!(both_echo["version"], "HTTP/2.0");
    assert_eq!(header_values(&both_echo, "authorization"), ["Bearer real-token"]);
    assert_eq!(client_h1.as_deref(), Some(&b"http/1.1"[..]));
    assert_eq!(client_h1_echo["version"], "HTTP/2.0");
    assert_eq!(upstream_h1.as_deref(), Some(&b"http/1.1"[..]));
    assert_eq!(upstream_h1_echo["version"], "HTTP/1.1");
}

/// Answers with the request's own body, frame by frame as it arrives.
fn echo_body() -> Handler {
    Arc::new(|request: Request<Incoming>| Box::pin(async move { Response::new(request.into_body().boxed()) }))
}

#[tokio::test]
async fn bodies_stream_both_ways_without_waiting_for_their_end() {
    for offer in [&b"http/1.1"[..], b"h2"] {
        let lab = Lab::start().await;
        let upstream = lab.upstream(&[b"h2", b"http/1.1"], echo_body()).await;
        bound(&lab, &upstream).await;
        let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[offer]).await;
        let (chunks, body) = channel_body();
        chunks.send(Bytes::from_static(b"first")).await.expect("first chunk");
        let response = if offer == b"h2" {
            let request = Request::post(format!("https://{}/upload", upstream.authority())).body(body).expect("request");
            http2(tls).await.send_request(request).await.expect("response head")
        } else {
            let request = Request::post("/upload").header("host", upstream.authority()).body(body).expect("request");
            http1(tls).await.send_request(request).await.expect("response head")
        };
        let mut echoed = response.into_body();

        // The first chunk comes back while the request body is still open.
        let first = timeout(PATIENCE, echoed.frame()).await.expect("first chunk echoed before the end").expect("frame").expect("data");
        chunks.send(Bytes::from_static(b"second")).await.expect("second chunk");
        let second = timeout(PATIENCE, echoed.frame()).await.expect("second chunk").expect("frame").expect("data");
        drop(chunks);
        let rest = timeout(PATIENCE, echoed.collect()).await.expect("end").expect("body").to_bytes();

        assert_eq!(first.into_data().expect("data"), "first", "{offer:?}");
        assert_eq!(second.into_data().expect("data"), "second", "{offer:?}");
        assert!(rest.is_empty());
    }
}

/// Switches any upgrade request to a byte echo, naming the authorization it got.
fn upgrade_echo() -> Handler {
    Arc::new(|mut request: Request<Incoming>| {
        Box::pin(async move {
            let authorization = request.headers().get("authorization").cloned();
            let upgraded = hyper::upgrade::on(&mut request);
            tokio::spawn(async move {
                let mut io = TokioIo::new(upgraded.await.expect("upstream upgrade"));
                let mut message = [0; 5];
                io.read_exact(&mut message).await.expect("read");
                io.write_all(&message).await.expect("write");
            });
            let mut response =
                Response::builder().status(StatusCode::SWITCHING_PROTOCOLS).header("upgrade", "websocket").header("connection", "upgrade");
            if let Some(authorization) = authorization {
                response = response.header("x-saw-authorization", authorization);
            }
            response.body(full("")).expect("response")
        })
    })
}

#[tokio::test]
async fn an_upgrade_is_spliced_as_bytes_once_both_sides_switch() {
    let lab = Lab::start().await;
    let upstream = lab.upstream(&[b"h2", b"http/1.1"], upgrade_echo()).await;
    bound(&lab, &upstream).await;
    let tls = lab.tls(&upstream.authority(), "harness", "localhost", &[b"http/1.1"]).await;
    let request = Request::get("/socket")
        .header("host", upstream.authority())
        .header("connection", "upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-version", "13")
        .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("authorization", "Bearer placeholder")
        .body(full(""))
        .expect("request");

    let mut response = http1(tls).await.send_request(request).await.expect("response");
    assert_eq!(response.status(), StatusCode::SWITCHING_PROTOCOLS);
    assert_eq!(response.version(), Version::HTTP_11);
    let saw = response.headers()["x-saw-authorization"].clone();
    let mut io = TokioIo::new(hyper::upgrade::on(&mut response).await.expect("client upgrade"));
    io.write_all(b"hello").await.expect("write");
    let mut echo = [0; 5];
    timeout(PATIENCE, io.read_exact(&mut echo)).await.expect("echo in time").expect("echo");

    assert_eq!(saw, "Bearer real-token");
    assert_eq!(&echo, b"hello");
}
