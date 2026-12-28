use super::{serve_on_port, start_server};
use crate::{
    ActsChannel, Vars,
    model::{ModelInfo, Package, PageData},
    tests::{free_port, server_addr},
};
use std::time::Duration;
use tokio::sync::oneshot;

#[tokio::test]
async fn workflow_deploy() {
    let (tx, rx) = oneshot::channel();
    let port = start_server(rx).await;
    let url = format!("http://{}:{port}", server_addr());

    let mut client = ActsChannel::connect(&url).await.unwrap();
    let yml = r"
    id: test
    name: test
    ver: '1.0'
    steps:
    - name: act1
    ";
    let ret = client.deploy(yml, Some("1")).await.unwrap();

    assert!(ret.data.unwrap());
    tx.send(()).unwrap();
}

#[tokio::test]
async fn workflow_publish() {
    let (tx, rx) = oneshot::channel();
    let port = start_server(rx).await;
    let url = format!("http://{}:{port}", server_addr());

    let mut client = ActsChannel::connect(&url).await.unwrap();
    let yml = r#"
    id: test_package
    name: test package
    desc: test package description
    icon: test-icon
    doc: test doc
    version: "0.1.0"
    schema: '{}'
    options: '{}'
    run_as: func
    resources: []
    catalog: app
    "#;

    let package = serde_yaml::from_str::<Package>(yml).unwrap();
    let ret = client.publish(&package).await.unwrap();

    assert!(ret.data.unwrap());
    tx.send(()).unwrap();
}

#[tokio::test]
async fn workflow_start() {
    let (tx, rx) = oneshot::channel();
    let port = start_server(rx).await;
    let url = format!("http://{}:{port}", server_addr());

    let mut client = ActsChannel::connect(&url).await.unwrap();
    let model = r#"
    id: test
    name: test
    ver: '1.0'
    steps:
    - name: act1
    "#;
    client.deploy(model, Some("1")).await.unwrap();

    let resp = client
        .start("1", Vars::new().with("pid", "123"))
        .await
        .unwrap();
    assert_eq!(resp.data.unwrap(), "123");
    tx.send(()).unwrap();
}

#[tokio::test]
async fn workflow_models() {
    let (tx, rx) = oneshot::channel();
    let port = start_server(rx).await;
    let url = format!("http://{}:{port}", server_addr());

    let mut client = ActsChannel::connect(&url).await.unwrap();
    let model = r#"
    id: test
    name: test
    ver: '1.0'
    steps:
    - name: act1
    "#;
    client.deploy(model, Some("1")).await.unwrap();

    let ret = client
        .send::<PageData<ModelInfo>>("model:ls", Vars::new())
        .await
        .unwrap();
    assert!(ret.data.is_some());
    tx.send(()).unwrap();
}

/// `model:graph` answers a deployed model's declared nodes, including branches.
#[tokio::test]
async fn workflow_model_graph() {
    let (tx, rx) = oneshot::channel();
    let port = start_server(rx).await;
    let url = format!("http://{}:{port}", server_addr());

    let mut client = ActsChannel::connect(&url).await.unwrap();
    let yml = r"
    id: graph-model
    name: Graph Model
    ver: '1.0'
    steps:
    - id: s1
      branches:
      - id: b1
        if: 'true'
        steps:
        - id: nested
    ";
    client.deploy(yml, Some("graph-model")).await.unwrap();
    let graph = client
        .model_graph("graph-model")
        .await
        .unwrap()
        .data
        .unwrap();
    assert_eq!(graph.id, "graph-model");
    assert!(
        graph
            .nodes
            .iter()
            .any(|node| node.nid == "b1" && node.kind == "branch")
    );
    assert!(
        graph
            .nodes
            .iter()
            .any(|node| node.nid == "nested" && node.parent.as_deref() == Some("b1"))
    );
    tx.send(()).unwrap();
}

/// `ping` answers pong/version/timestamp over the Ping RPC.
#[tokio::test]
async fn workflow_ping() {
    let (tx, rx) = oneshot::channel();
    let port = start_server(rx).await;
    let url = format!("http://{}:{port}", server_addr());

    let mut client = ActsChannel::connect(&url).await.unwrap();
    let pong = client.ping().await.unwrap();
    assert!(pong.pong);
    assert_eq!(pong.version, acts::VERSION);
    assert!(pong.timestamp > 0);
    tx.send(()).unwrap();
}

/// After the server stops and a new one comes up on the same address, the
/// already-open channel reconnects on its next call: `ping` fails while the
/// server is down, then succeeds again without rebuilding the client, and the
/// recovered channel runs actions normally.
#[tokio::test(flavor = "multi_thread")]
async fn client_ping_recovers_after_server_restart() {
    let port = free_port();
    let url = format!("http://{}:{port}", server_addr());

    let (tx1, rx1) = oneshot::channel();
    let (engine1, _) = serve_on_port(rx1, true, port).await;
    let mut client = ActsChannel::connect(&url).await.unwrap();
    let first = client.ping().await.unwrap();
    assert!(first.pong);

    engine1.close().await;
    tx1.send(()).unwrap();
    let down = tokio::time::timeout(Duration::from_secs(10), client.ping())
        .await
        .expect("a stopped server must answer the probe with an error");
    assert!(down.is_err(), "ping must fail while the server is down");

    let (tx2, rx2) = oneshot::channel();
    let (_engine2, _) = serve_on_port(rx2, true, port).await;
    let mut recovered = None;
    for _ in 0..200 {
        match client.ping().await {
            Ok(pong) => {
                recovered = Some(pong);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    let pong = recovered.expect("the same client reconnects after the server restarts");
    assert!(pong.pong);

    // The recovered channel can use the restarted server again: deploy a
    // model and read its graph through the same client.
    let yml = "id: after-restart\nver: 0.1.0\nsteps:\n  - id: s1\n";
    client.deploy(yml, Some("after-restart")).await.unwrap();
    let graph = client
        .model_graph("after-restart")
        .await
        .unwrap()
        .data
        .unwrap();
    assert_eq!(graph.id, "after-restart");

    // Let the helper close the restarted engine; an open subscription would
    // outlive the client handle and keep the gRPC connection draining.
    tx2.send(()).unwrap();
}

/// Deploy without pinning a model id: the server assigns one, and the model is
/// still listed.
#[tokio::test]
async fn workflow_deploy_without_mid() {
    let (tx, rx) = oneshot::channel();
    let port = start_server(rx).await;
    let url = format!("http://{}:{port}", server_addr());

    let mut client = ActsChannel::connect(&url).await.unwrap();
    let yml = r"
    id: test_auto_mid
    name: test
    ver: '1.0'
    steps:
    - name: act1
    ";
    let ret = client.deploy(yml, None).await.unwrap();
    assert!(ret.data.unwrap());

    let page = client
        .send::<PageData<ModelInfo>>("model:ls", Vars::new())
        .await
        .unwrap()
        .data
        .unwrap();
    assert!(
        page.rows.iter().any(|model| model.name == "test"),
        "the deployed model is listed"
    );
    tx.send(()).unwrap();
}
