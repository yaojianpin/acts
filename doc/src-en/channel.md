# Channel Client

The client channel is used by application services to connect to the workflow service, subscribe to messages, and execute workflow tasks.

## Installation

Install the client library via `cargo`:

```bash
cargo add acts-channel
```

## Supported Languages

| Language | Library |
| ---- | ---- |
| Rust | [acts-channel](https://github.com/yaojianpin/acts-channel) |
| Python | [acts-channel-py](https://github.com/yaojianpin/acts-channel-py) |
| Go | [acts-channel-go](https://github.com/yaojianpin/acts-channel-go) |

## Basic Usage

```rust
use acts_channel::{ActsChannel, ActsOptions, Vars};

// Connect and log in (or use ActsChannel::connect for an anonymous channel)
let mut client = ActsChannel::connect_with_password(
    "http://127.0.0.1:10080",
    "alice",
    "s3cret",
).await?;

// Subscribe to messages
let options = ActsOptions::default();
let subscription = client
    .subscribe("client1", |message| { /* handle */ }, |err| { /* handle */ }, &options)
    .await?;

// Deploy a model
client.deploy(&model_str, Some("model_id")).await?;

// Start a workflow
let mut vars = Vars::new();
vars.set("input", 100);
client.start("model_id", vars).await?;
```

See [Connect](./channel/connect.md) for the connection forms (anonymous, token,
session reuse, user name and password), `connect_with_password` and examples.
