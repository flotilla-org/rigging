#![cfg(unix)]

mod common;

use std::time::Duration;

use common::*;
use purser_types::Client;
use tokio::time::sleep;

/// A client under `controller` with a one-second lease, which may tunnel to `authority`.
fn leased(controller: &str, authority: &str) -> Client {
    let mut leased = client(vec![destination(authority, purser_types::Action::Tunnel)], vec![authority.into()]);
    leased.controller = controller.into();
    leased.lease_seconds = Some(1);
    leased
}

async fn status(lab: &Lab, client: &str, authority: &str) -> u16 {
    lab.connect(authority, Some((client, SECRET))).await.0.status
}

async fn listener() -> (String, tokio::task::JoinHandle<()>) {
    let (address, task) = tcp_server(|stream| async move { drop(stream) }).await;
    (format!("localhost:{}", address.port()), task)
}

#[tokio::test]
async fn a_client_outlives_its_lease_while_its_controllers_stream_is_open() {
    let lab = Lab::start().await;
    let (authority, _server) = listener().await;
    lab.control.put_client("harness", &leased(CONTROLLER, &authority)).await.expect("client");

    sleep(Duration::from_millis(1500)).await;

    assert_eq!(status(&lab, "harness", &authority).await, 200);
}

#[tokio::test]
async fn reconnecting_within_the_lease_cancels_it() {
    let mut lab = Lab::start().await;
    let (authority, _server) = listener().await;
    lab.control.put_client("harness", &leased(CONTROLLER, &authority)).await.expect("client");

    drop(lab.held.take());
    let (_, again) = lab.control.events(CONTROLLER).await.expect("reconnected");
    sleep(Duration::from_millis(1500)).await;
    let admitted = status(&lab, "harness", &authority).await;
    drop(again);

    assert_eq!(admitted, 200);
}

#[tokio::test]
async fn a_full_set_put_deletes_the_controllers_other_clients_only() {
    let lab = Lab::start().await;
    let (authority, _server) = listener().await;
    let (_, _other) = lab.control.events("other").await.expect("second controller");
    lab.control.put_client("kept", &leased(CONTROLLER, &authority)).await.expect("client");
    lab.control.put_client("dropped", &leased(CONTROLLER, &authority)).await.expect("client");
    lab.control.put_client("elsewhere", &leased("other", &authority)).await.expect("client");

    lab.control.put_controller_clients(CONTROLLER, &["kept".into()]).await.expect("full set");

    assert_eq!(status(&lab, "kept", &authority).await, 200);
    assert_eq!(status(&lab, "dropped", &authority).await, 407);
    assert_eq!(status(&lab, "elsewhere", &authority).await, 200);
}

#[tokio::test]
async fn the_streams_first_event_carries_the_boot_id() {
    let lab = Lab::start().await;

    let (connected, _events) = lab.control.events("another").await.expect("stream");

    assert_eq!(connected.boot_id, lab.proxy.boot_id());
}

#[tokio::test]
async fn a_client_put_is_refused_while_its_controller_has_no_stream_open() {
    let lab = Lab::start().await;
    let (authority, _server) = listener().await;

    let refused = lab.control.put_client("harness", &leased("absent", &authority)).await.expect_err("refused");

    assert_eq!(refused.status(), Some(409));
}

#[tokio::test]
async fn the_status_carries_the_ca_certificate_harnesses_trust() {
    let lab = Lab::start().await;

    let status = lab.control.status().await.expect("status");

    assert_eq!(status.ca_pem, std::fs::read_to_string(lab.proxy_ca()).expect("CA"));
}
