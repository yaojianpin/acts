# 客户端 Channel

客户端 Channel 用于在应用服务连接工作流服务，用以订阅消息、执行工作流任务等工作。

## 安装

通过 `cargo` 命令安装客户端库：

```bash
cargo add acts-channel
```

## 支持的语言

| 语言 | 库 |
| ---- | ---- |
| Rust | [acts-channel](https://github.com/yaojianpin/acts-channel) |
| Python | [acts-channel-py](https://github.com/yaojianpin/acts-channel-py) |
| Go | [acts-channel-go](https://github.com/yaojianpin/acts-channel-go) |

## 基本用法

```rust
use acts_channel::{ActsChannel, ActsOptions, Vars};

// 连接并登录（或使用 ActsChannel::connect 匿名连接）
let mut client = ActsChannel::connect_with_password(
    "http://127.0.0.1:10080",
    "alice",
    "s3cret",
).await?;

// 订阅消息
let options = ActsOptions::default();
let subscription = client
    .subscribe("client1", |message| { /* handle */ }, |err| { /* handle */ }, &options)
    .await?;

// 部署模型
client.deploy(&model_str, Some("model_id")).await?;

// 启动工作流
let mut vars = Vars::new();
vars.set("input", 100);
client.start("model_id", vars).await?;
```

连接方式（匿名、token、会话复用、用户名密码）和 `connect_with_password` 的完整
说明与示例见[连接](./channel/connect.md)。
