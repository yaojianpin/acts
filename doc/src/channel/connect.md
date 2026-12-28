# 连接

应用服务通过 `ActsChannel` 连接到 acts-server。地址形如
`http://127.0.0.1:10080` 或 `https://acts.example.com`。

```bash
cargo add acts-channel
```

## 连接方式

| 方法 | 凭证 | 说明 |
| ---- | ---- | ---- |
| `ActsChannel::connect(url)` | 无 | 匿名连接，只能调用登录、刷新、登出、`acl:whoami` 和 `ping` |
| `ActsChannel::connect_with_token(url, Some(token))` | access token | 复用已有的 access token |
| `ActsChannel::connect_with_session(url, session)` | `SessionTokens` | 复用保存的会话（access token + refresh token）；access token 过期时自动刷新并重试一次 |
| `ActsChannel::connect_with_password(url, user, password)` | 用户名、密码 | 连接后立刻调用 `acl:login`，成功后后续请求自动携带会话 token |

登录后，channel 只在内存里保留 `SessionTokens`（`token`、`refresh_token`、
`expires_at`、`refresh_expires_at`），**不保留明文密码**；`connect_with_password`
只把凭据交给服务端的 `acl:login`，后续请求只发送 Bearer token。登录失败时它返回
服务端的错误（例如 `invalid user or password`），不会区分“用户不存在”和“密码错误”。

相关方法：

- `client.session() -> Option<SessionTokens>`：当前会话，可持久化后交给
  `connect_with_session`；
- `client.token() -> Option<String>`：当前请求携带的 access token；
- `client.login(user, password)`：在已有 channel 上登录（或切换用户）；
- `client.refresh()`：用 refresh token 轮换会话；
- `client.logout()`：注销会话并清除本地凭证；
- `client.ping()`：存活探测，见下文。

## 使用用户名和密码连接

```rust
use acts_channel::{ActsChannel, Vars};
use serde_json::Value;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("ACTS_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:10080".to_string());
    let user = std::env::var("ACTS_USER")?;
    let password = std::env::var("ACTS_PASSWORD")?;

    // 连接并登录；成功后每个请求都带 authorization: Bearer <token>
    let mut client = ActsChannel::connect_with_password(&url, &user, &password).await?;

    let session = client.session().expect("connect_with_password logs in");
    println!(
        "logged in, access token expires at {} (refresh until {})",
        session.expires_at, session.refresh_expires_at
    );

    let whoami: Value = client
        .send("acl:whoami", Vars::new())
        .await?
        .data
        .unwrap();
    println!("current principal: {whoami}");

    Ok(())
}
```

> 不要把密码硬编码在源码里。示例从环境变量或密钥管理系统读取；
> `connect_with_password` 的错误可能包含服务端返回的认证消息，记录日志时注意脱敏。

## 持久化并复用会话

`connect_with_password` 返回的会话可以保存到安全存储，进程重启后用
`connect_with_session` 恢复，避免每次重新提交密码。access token 过期后，channel
会在下一次请求收到 `Unauthenticated` 时用 refresh token 自动刷新并重试。

```rust
use acts_channel::{ActsChannel, SessionTokens};

// 第一次登录
let mut client = ActsChannel::connect_with_password(&url, &user, &password).await?;
let saved: SessionTokens = client.session().expect("a login answers a session");
let text = serde_json::to_string(&saved)?; // 保存到安全存储

// 之后复用
let session: SessionTokens = serde_json::from_str(&text)?;
if session.is_refresh_expired() {
    client = ActsChannel::connect_with_password(&url, &user, &password).await?;
} else {
    client = ActsChannel::connect_with_session(&url, session).await?;
}
```

`connect_with_password` 和 `connect` + `login` 等价；需要先匿名探测或动态切换账号时，
可以分两步写：

```rust
let mut client = ActsChannel::connect(&url).await?;
let session = client.login(&user, &password).await?;
```

## 定时探测与断线恢复

`ActsChannel::ping()` 调用 gRPC `Ping`，返回：

```rust
pub struct PingResponse {
    pub pong: bool,
    pub version: String,   // 服务端 acts 引擎版本
    pub timestamp: i64,    // 服务端时钟（Unix 毫秒）
}
```

`ping` 不需要授权（匿名也可用），但会经过传输层认证：无效凭证返回
`Unauthenticated`；如果 channel 持有会话且 access token 过期，`ping()` 会自动刷新
一次会话再重试。

服务端重启后：

- tonic 的连接会在下一次请求时重新建立，因此同一个 `ActsChannel` 不需要重建；
- 服务端关闭期间，已有 `OnMessage` 订阅流会结束（`Subscription::wait()` 返回错误或
  `Ok(())`），**需要重新订阅**；订阅时保持同一个 `client_id`，启用
  `delivery` 特性的服务端会按持久化的 subscription 恢复未确认的消息。

一个典型的定时探测与恢复循环：

```rust
use std::time::Duration;
use acts_channel::{ActsChannel, ActsOptions};

let mut client = ActsChannel::connect_with_password(&url, &user, &password).await?;

loop {
    match client.ping().await {
        Ok(pong) => {
            println!("acts-server {} is alive at {}", pong.version, pong.timestamp);
            let options = ActsOptions::default();
            let subscription = client
                .subscribe(
                    "my-business-client", // 保持稳定，服务端按它恢复持久订阅
                    |message| {
                        println!("message {} {} {}", message.r#type, message.id, message.state);
                    },
                    |error| eprintln!("subscription error: {error}"),
                    &options,
                )
                .await?;

            // 阻塞等待订阅结束；服务端重启或连接断开时返回 Err
            if let Err(status) = subscription.wait().await {
                eprintln!("subscription ended: {status}; reconnecting");
            }
        }
        Err(status) => {
            eprintln!("acts-server unavailable: {status}; retry in 1s");
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
}
```

生产代码建议给循环加上退避（backoff）与最大重试次数，并在收到 `Unauthenticated`
且刷新也失败时重新登录或停止重试。
