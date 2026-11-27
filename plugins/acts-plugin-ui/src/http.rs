//! The data-source egress contract: who a source may call, how big and how
//! long an answer may be, and the shape it must have. One posture, mirrored
//! from the http package's (`packages/acts-package-http`): an allowlist
//! over hosts, private addresses refused unless explicitly allowed,
//! redirects off by default (a redirect target bypasses the host check),
//! every answer bounded and JSON-only.

use acts::ActError;
use serde_json::Value as JsonValue;
use std::net::IpAddr;
use std::time::Duration;

const DEFAULT_TIMEOUT_MS: u64 = 5_000;
const MAX_TIMEOUT_MS: u64 = 30_000;
const DEFAULT_MAX_BYTES: u64 = 1024 * 1024;
const MAX_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// The egress and fetch contract of the a2ui data sources.
#[derive(Clone, Debug)]
pub struct UiConfig {
    /// Hosts a data source may call. Empty means any public host; entries
    /// match exactly or as a `*.suffix` wildcard (case-insensitive).
    pub allowed_hosts: Vec<String>,
    /// Allow data-source hosts that resolve to private/loopback addresses.
    pub allow_private_addresses: bool,
    /// Redirect hops a data source may follow; `0` (the default) refuses
    /// redirects — a redirect target bypasses the host check, so raising
    /// this is an explicit deployment choice.
    pub max_redirects: u32,
    /// The fetch timeout when a source declares none (per-source
    /// `timeoutMs` clamps to `[1, 30_000]`).
    pub timeout_ms: u64,
    /// The body cap when a source declares none (per-source `maxBytes`
    /// clamps to `[1, 8 MiB]`).
    pub max_bytes: u64,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            allowed_hosts: Vec::new(),
            allow_private_addresses: false,
            max_redirects: 0,
            timeout_ms: DEFAULT_TIMEOUT_MS,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

impl UiConfig {
    /// The shape tests and local demos use: loopback data sources allowed.
    pub fn dev() -> Self {
        Self {
            allow_private_addresses: true,
            ..Self::default()
        }
    }
}

/// Fetch one resolved data source (`url` + optional `method`/`headers`/
/// `timeoutMs`/`maxBytes`) under `config`'s contract.
pub(crate) async fn fetch(
    config: &UiConfig,
    name: &str,
    url: &str,
    spec: &JsonValue,
) -> acts::Result<JsonValue> {
    let parsed = reqwest::Url::parse(url).map_err(|error| {
        ActError::Action(format!("the data source '{name}' url is invalid: {error}"))
    })?;
    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(ActError::Action(format!(
                "the data source '{name}' url must be http(s), got '{other}'"
            )));
        }
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ActError::Action(format!("the data source '{name}' url names no host")))?
        .to_string();
    check_host(config, &host, name)?;
    let port = parsed.port_or_known_default().unwrap_or(80);
    if !config.allow_private_addresses {
        let addrs: Vec<_> = tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|error| {
                ActError::Action(format!(
                    "the data source '{name}' host '{host}' does not resolve: {error}"
                ))
            })?
            .collect();
        if addrs.is_empty() {
            return Err(ActError::Action(format!(
                "the data source '{name}' host '{host}' does not resolve"
            )));
        }
        for addr in addrs {
            if is_private_ip(addr.ip()) {
                return Err(ActError::Action(format!(
                    "the data source '{name}' host '{host}' resolves to the private \
                     address {addr}; allow it explicitly if you mean it"
                )));
            }
        }
    }

    let method = spec
        .get("method")
        .and_then(JsonValue::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let timeout = Duration::from_millis(
        spec.get("timeoutMs")
            .and_then(JsonValue::as_u64)
            .unwrap_or(config.timeout_ms)
            .clamp(1, MAX_TIMEOUT_MS),
    );
    let max_bytes = spec
        .get("maxBytes")
        .and_then(JsonValue::as_u64)
        .unwrap_or(config.max_bytes)
        .clamp(1, MAX_MAX_BYTES) as usize;

    let redirects = config.max_redirects;
    let client = reqwest::Client::builder()
        .redirect(if redirects == 0 {
            reqwest::redirect::Policy::none()
        } else {
            reqwest::redirect::Policy::limited(redirects as usize)
        })
        .build()
        .map_err(|error| {
            ActError::Runtime(format!("the ui http client failed to build: {error}"))
        })?;
    let mut request = match method.as_str() {
        "GET" => client.get(parsed.clone()),
        "POST" => client.post(parsed.clone()),
        other => {
            return Err(ActError::Action(format!(
                "the data source '{name}' method must be GET or POST, got '{other}'"
            )));
        }
    };
    if let Some(headers) = spec.get("headers").and_then(JsonValue::as_object) {
        for (key, value) in headers {
            let Some(text) = value.as_str() else {
                return Err(ActError::Action(format!(
                    "the data source '{name}' header '{key}' must be a string"
                )));
            };
            let header_name =
                reqwest::header::HeaderName::from_lowercase(key.as_bytes()).map_err(|_| {
                    ActError::Action(format!(
                        "the data source '{name}' header '{key}' is not a valid header name"
                    ))
                })?;
            let header_value = reqwest::header::HeaderValue::from_str(text).map_err(|_| {
                ActError::Action(format!(
                    "the data source '{name}' header '{key}' is not a valid header value"
                ))
            })?;
            request = request.header(header_name, header_value);
        }
    }
    let response = request.timeout(timeout).send().await.map_err(|error| {
        ActError::Action(format!("the data source '{name}' request failed: {error}"))
    })?;
    let content_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !content_type.contains("json") {
        return Err(ActError::Action(format!(
            "the data source '{name}' answered '{content_type}', not json"
        )));
    }
    let body = response.bytes().await.map_err(|error| {
        ActError::Action(format!("the data source '{name}' body failed: {error}"))
    })?;
    if body.len() > max_bytes {
        return Err(ActError::Action(format!(
            "the data source '{name}' answered {} bytes; the cap is {max_bytes}",
            body.len()
        )));
    }
    serde_json::from_slice(&body).map_err(|error| {
        ActError::Action(format!(
            "the data source '{name}' answered invalid json: {error}"
        ))
    })
}

/// The host allowlist: exact or `*.suffix` wildcard, case-insensitive, the
/// trailing dot ignored. An empty allowlist allows every public host.
pub(crate) fn check_host(config: &UiConfig, host: &str, name: &str) -> acts::Result<()> {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    if config.allowed_hosts.is_empty() {
        return Ok(());
    }
    let allowed = config.allowed_hosts.iter().any(|pattern| {
        let pattern = pattern.trim().trim_end_matches('.').to_ascii_lowercase();
        pattern == host || (pattern.starts_with("*.") && host.ends_with(&pattern[1..]))
    });
    if allowed {
        Ok(())
    } else {
        Err(ActError::Action(format!(
            "the data source '{name}' host '{host}' is not in the ui allowlist"
        )))
    }
}

fn is_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_documentation()
        }
        IpAddr::V6(ip) => {
            ip.is_loopback()
                || ip.is_unspecified()
                // unique local fc00::/7
                || (ip.segments()[0] & 0xfe00) == 0xfc00
                // link local fe80::/10
                || (ip.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn private_addresses_are_recognized() {
        for text in [
            "127.0.0.1",
            "10.1.2.3",
            "192.168.0.9",
            "172.16.0.1",
            "169.254.0.1",
            "0.0.0.0",
            "::1",
            "fe80::1",
            "fd00::1",
        ] {
            assert!(is_private_ip(text.parse().unwrap()), "{text}");
        }
        for text in ["8.8.8.8", "2606:4700::1111"] {
            assert!(!is_private_ip(text.parse().unwrap()), "{text}");
        }
    }

    #[test]
    fn the_allowlist_matches_exact_and_wildcard_hosts() {
        let config = UiConfig {
            allowed_hosts: vec!["api.example.com".into(), "*.corp.example".into()],
            ..UiConfig::dev()
        };
        check_host(&config, "api.example.com", "s").unwrap();
        check_host(&config, "API.example.com.", "s").unwrap();
        check_host(&config, "a.corp.example", "s").unwrap();
        let error = check_host(&config, "evil.example.com", "s").unwrap_err();
        assert!(error.to_string().contains("allowlist"), "{error:?}");

        let open = UiConfig::dev();
        check_host(&open, "anything.test", "s").unwrap();
    }

    #[test]
    fn the_config_defaults_to_the_conservative_posture() {
        let config = UiConfig::default();
        assert!(!config.allow_private_addresses);
        assert_eq!(config.max_redirects, 0);
        assert_eq!(config.timeout_ms, DEFAULT_TIMEOUT_MS);
        assert_eq!(config.max_bytes, DEFAULT_MAX_BYTES);
        let dev = UiConfig::dev();
        assert!(dev.allow_private_addresses);
    }

    /// A loopback server that promises more body bytes than it writes and
    /// hangs up mid-body: the body read must surface as a caller error, not
    /// a panic.
    #[tokio::test]
    async fn a_dropped_connection_is_a_body_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                use std::io::{Read, Write};
                let mut stream = stream;
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                // promise 100 bytes, deliver 7, hang up
                let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{\"a\":";
                let _ = stream.write_all(head.as_bytes());
                drop(stream);
            }
        });
        let url = format!("http://{addr}/items");
        let error = fetch(&UiConfig::dev(), "items", &url, &json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("body failed"), "{error:?}");
    }

    #[tokio::test]
    async fn an_unresolvable_host_is_a_caller_error() {
        let error = fetch(
            &UiConfig::dev(),
            "items",
            "http://no-such-host.invalid.example/items",
            &json!({}),
        )
        .await
        .unwrap_err();
        let text = error.to_string();
        // resolver differences: the pre-check refuses empty answers, reqwest
        // refuses lookups it cannot answer — both are caller errors
        assert!(
            text.contains("does not resolve") || text.contains("request failed"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn an_invalid_header_value_is_refused() {
        let url = serve_once(json!(1).to_string(), "application/json", 0);
        let spec = json!({ "url": url, "headers": { "x-token": "one\ntwo" } });
        let error = fetch(
            &UiConfig::dev(),
            "items",
            spec["url"].as_str().unwrap(),
            &spec,
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("valid header value"),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn a_raised_redirect_budget_still_serves_direct_answers() {
        let url = serve_once(json!({"ok": true}).to_string(), "application/json", 0);
        let config = UiConfig {
            max_redirects: 3,
            ..UiConfig::dev()
        };
        let spec = json!({ "url": url, "method": "POST" });
        let value = fetch(&config, "items", spec["url"].as_str().unwrap(), &spec)
            .await
            .unwrap();
        assert_eq!(value["ok"], json!(true));
    }

    fn serve_once(body: String, content_type: &'static str, delay_ms: u64) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let body = body.clone();
                std::thread::spawn(move || {
                    use std::io::{Read, Write};
                    let mut stream = stream;
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf);
                    if delay_ms > 0 {
                        std::thread::sleep(Duration::from_millis(delay_ms));
                    }
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(response.as_bytes());
                });
            }
        });
        format!("http://{addr}")
    }
}
