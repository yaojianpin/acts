# acts-channel

gRPC client for an acts-server. Provides the high-level `ActsChannel` client —
typed action helpers, subscriptions with fault reporting — over the generated
bindings, which come from [`acts-proto`](../acts-proto) along with the service
definition and are re-exported here.

## Installation

```toml
[dependencies]
acts-channel = { path = "./crates/acts-channel" }
```

## Client Usage

Connect to an acts gRPC server and subscribe to workflow messages:

```rust,ignore
use acts_channel::{ActsChannel, ActsOptions};

let mut client = ActsChannel::connect("http://127.0.0.1:10080").await?;

let sub = client
    .subscribe(
        "my-client",
        move |msg| println!("{msg:?}"),
        // faults that do not end the feed: decode failures, failed auto-acks
        move |err| eprintln!("subscription fault: {err}"),
        &ActsOptions::default(),
    )
    .await?;

// the end of the feed: Ok(()) on a clean close, Err(status) on a failure
if let Err(err) = sub.wait().await {
    eprintln!("subscription closed: {err}");
}
```

The channel's tonic connection reconnects on the next request after a server
restart; an open `OnMessage` stream ends with the old server, so reconnect by
polling `ping()` and subscribing again with the same client id (the server
resumes the persisted channel's backlog):

```rust,ignore
loop {
    match client.ping().await {
        Ok(_) => {
            let sub = client
                .subscribe("my-client", handler, on_error, &ActsOptions::default())
                .await?;
            if let Err(err) = sub.wait().await {
                eprintln!("subscription ended ({err}); reconnecting");
            }
        }
        Err(err) => {
            eprintln!("server unavailable ({err}); retrying");
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    }
}
```

### Actions

```rust,ignore
// connect and log in with a user name and password
let mut client = ActsChannel::connect_with_password(
    "http://127.0.0.1:10080",
    "alice",
    "s3cret",
)
.await?;

// deploy a model
client.deploy(yml_str, Some("model-id")).await?;

// read a model's declared node graph (workflow/branch/step)
let graph = client.model_graph("model-id").await?.data;

// probe the server and its credential
let pong = client.ping().await?;

// start a process
client.submit("pid", "tid", vars).await?;

// ack a message
client.ack("msg-id").await?;

// send an arbitrary action
client.send::<()>("complete", options).await?;
```

## Server Usage

Implement `ActsService` (from `acts-proto`, re-exported here) to build a gRPC
server. See `acts-plugin-grpc` for a ready-to-use plugin.

## Proto

The protocol is defined in [`acts-proto`](../acts-proto), the crate both ends of
the wire depend on:

```protobuf
service ActsService {
  rpc Send(Message) returns (Message) {}
  rpc Ping(PingRequest) returns (PingResponse) {}
  rpc OnMessage(MessageOptions) returns (stream Message) {}
}
```
