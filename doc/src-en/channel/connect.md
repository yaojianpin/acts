# Connect

Application services connect to acts-server through `ActsChannel`. The address
looks like `http://127.0.0.1:10080` or `https://acts.example.com`.

```bash
cargo add acts-channel
```

## Connection forms

| Method | Credential | Description |
| ---- | ---- | ---- |
| `ActsChannel::connect(url)` | none | Anonymous connection; it can call login, refresh, logout, `acl:whoami` and `ping` only |
| `ActsChannel::connect_with_token(url, Some(token))` | access token | Reuse an existing access token |
| `ActsChannel::connect_with_session(url, session)` | `SessionTokens` | Reuse a saved session (access token + refresh token); an expired access token is refreshed and the request retried once |
| `ActsChannel::connect_with_password(url, user, password)` | user, password | Connect and immediately call `acl:login`; every following request carries the session token |

After login the channel keeps only `SessionTokens` (`token`, `refresh_token`,
`expires_at`, `refresh_expires_at`) in memory; **it keeps no plaintext
password**. `connect_with_password` hands the credentials to the server's
`acl:login` and only sends the Bearer token afterwards. A failed login returns
the server's error (for example `invalid user or password`), without telling an
unknown user apart from a wrong password.

Related methods:

- `client.session() -> Option<SessionTokens>`: the current session, which can
  be persisted and passed to `connect_with_session`;
- `client.token() -> Option<String>`: the access token presented on the next
  request;
- `client.login(user, password)`: log in (or switch user) on an existing
  channel;
- `client.refresh()`: rotate the session with its refresh token;
- `client.logout()`: revoke the session and clear the local credential;
- `client.ping()`: the liveness probe described below.

## Connect with a user name and password

```rust
use acts_channel::{ActsChannel, Vars};
use serde_json::Value;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("ACTS_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:10080".to_string());
    let user = std::env::var("ACTS_USER")?;
    let password = std::env::var("ACTS_PASSWORD")?;

    // Connect and log in; every following request sends
    // `authorization: Bearer <token>`.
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

> Do not hard-code passwords in source code. Read them from the environment or
> a secret manager. The error from `connect_with_password` can carry the
> server's authentication message, so redact it when logging.

## Persist and reuse a session

The session returned by `connect_with_password` can be stored in a secure
store and restored after a process restart with `connect_with_session`, so the
password does not need to be submitted again. When the access token expires,
the channel refreshes it with the refresh token and retries the next request
after an `Unauthenticated` answer.

```rust
use acts_channel::{ActsChannel, SessionTokens};

// First login
let mut client = ActsChannel::connect_with_password(&url, &user, &password).await?;
let saved: SessionTokens = client.session().expect("a login answers a session");
let text = serde_json::to_string(&saved)?; // store in a secure place

// Later: reuse it
let session: SessionTokens = serde_json::from_str(&text)?;
if session.is_refresh_expired() {
    client = ActsChannel::connect_with_password(&url, &user, &password).await?;
} else {
    client = ActsChannel::connect_with_session(&url, session).await?;
}
```

`connect_with_password` is equivalent to `connect` followed by `login`; write
the two steps when the application needs an anonymous probe first or switches
accounts dynamically:

```rust
let mut client = ActsChannel::connect(&url).await?;
let session = client.login(&user, &password).await?;
```

## Periodic probe and reconnect

`ActsChannel::ping()` calls the gRPC `Ping` RPC and answers:

```rust
pub struct PingResponse {
    pub pong: bool,
    pub version: String,   // server-side acts engine version
    pub timestamp: i64,    // server clock (unix milliseconds)
}
```

`ping` needs no grant (the anonymous caller is answered too), but it goes
through transport authentication: an invalid credential answers
`Unauthenticated`; when the channel holds a session whose access token expired,
`ping()` refreshes the session and retries once.

After a server restart:

- the tonic connection is re-established on the next request, so the same
  `ActsChannel` does not need to be rebuilt;
- an open `OnMessage` stream ends while the server is down
  (`Subscription::wait()` returns an error or `Ok(())`), so **re-subscribe**;
  keep the same `client_id` — a server built with the `delivery` feature resumes
  the persisted subscription and its unacknowledged messages.

A typical periodic probe and recovery loop:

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
                    "my-business-client", // stable id: the server resumes by it
                    |message| {
                        println!("message {} {} {}", message.r#type, message.id, message.state);
                    },
                    |error| eprintln!("subscription error: {error}"),
                    &options,
                )
                .await?;

            // Block until the stream ends; a server restart/connection loss
            // answers Err.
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

Production code should add backoff and a retry bound, and re-login or stop when
an `Unauthenticated` answer survives a refresh.
