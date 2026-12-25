//! HTTP client for the Moot server, with retries on network failures.

use std::thread::sleep;
use std::time::Duration;

use anyhow::Result;
use reqwest::blocking::Client;
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug)]
pub struct ApiErr {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for ApiErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}
impl std::error::Error for ApiErr {}

/// Network error after all retries are used up.
#[derive(Debug)]
pub struct NetErr(pub String);
impl std::fmt::Display for NetErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "no connection to the Moot server: {}", self.0)
    }
}
impl std::error::Error for NetErr {}

pub struct Api {
    pub base: String,
    token: Option<String>,
    http: Client,
}

#[derive(Clone, Copy)]
pub enum Retry {
    /// Retries on any network failure and on 502/503/504 (idempotent operation).
    Safe,
    /// Retries only when the connection was never established.
    ConnectOnly,
}

impl Api {
    pub fn new(base: &str, token: Option<&str>) -> Self {
        let http = Client::builder()
            .user_agent(concat!("moot-cli/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .expect("http client");
        Self { base: base.trim_end_matches('/').to_string(), token: token.map(String::from), http }
    }

    pub fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.exec(Method::GET, path, None, Duration::from_secs(30), Retry::Safe)
    }

    pub fn get_wait<T: DeserializeOwned>(&self, path: &str, wait_secs: u64) -> Result<T> {
        // Single attempt: the caller (wait/watch) already loops with backoff.
        self.exec_once(Method::GET, path, None, Duration::from_secs(wait_secs + 20))
            .map(|v| serde_json::from_value(v).map_err(anyhow::Error::from))?
    }

    /// Single attempt with a short timeout (session-start hooks must not block the agent).
    pub fn get_quick<T: DeserializeOwned>(&self, path: &str, timeout: Duration) -> Result<T> {
        Ok(serde_json::from_value(self.exec_once(Method::GET, path, None, timeout)?)?)
    }

    pub fn post<T: DeserializeOwned, B: Serialize>(&self, path: &str, body: &B, retry: Retry) -> Result<T> {
        self.exec(Method::POST, path, Some(serde_json::to_value(body)?), Duration::from_secs(30), retry)
    }

    /// Single attempt with a short timeout for best-effort reports.
    pub fn post_quick<B: Serialize>(&self, path: &str, body: &B, timeout: Duration) -> Result<()> {
        self.exec_once(Method::POST, path, Some(serde_json::to_value(body)?), timeout)?;
        Ok(())
    }

    pub fn put<T: DeserializeOwned, B: Serialize>(&self, path: &str, body: &B) -> Result<T> {
        self.exec(Method::PUT, path, Some(serde_json::to_value(body)?), Duration::from_secs(30), Retry::Safe)
    }

    pub fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.exec(Method::DELETE, path, None, Duration::from_secs(30), Retry::Safe)
    }

    fn exec<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<Value>, timeout: Duration, retry: Retry) -> Result<T> {
        let delays = [0u64, 1, 2, 4, 8];
        let mut last = String::new();
        for (i, d) in delays.iter().enumerate() {
            if *d > 0 {
                sleep(Duration::from_secs(*d));
            }
            match self.exec_once(method.clone(), path, body.clone(), timeout) {
                Ok(v) => return Ok(serde_json::from_value(v)?),
                Err(e) => {
                    let retryable = match e.downcast_ref::<Transient>() {
                        Some(Transient::Connect(_)) => true,
                        Some(Transient::Other(_)) => matches!(retry, Retry::Safe),
                        None => false,
                    };
                    if !retryable {
                        return Err(match e.downcast::<Transient>() {
                            Ok(t) => NetErr(t.to_string()).into(),
                            Err(e) => e,
                        });
                    }
                    last = e.to_string();
                    if i + 1 < delays.len() {
                        eprintln!("moot: network failure ({last}); retrying...");
                    }
                }
            }
        }
        Err(NetErr(last).into())
    }

    fn exec_once(&self, method: Method, path: &str, body: Option<Value>, timeout: Duration) -> Result<Value> {
        let url = format!("{}{}", self.base, path);
        let mut req = self.http.request(method, &url).timeout(timeout);
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let res = req.send().map_err(|e| {
            if e.is_connect() {
                Transient::Connect(e.to_string())
            } else {
                Transient::Other(e.to_string())
            }
        })?;
        let status = res.status().as_u16();
        let text = res.text().map_err(|e| Transient::Other(e.to_string()))?;
        if (200..300).contains(&status) {
            return Ok(if text.is_empty() { Value::Null } else { serde_json::from_str(&text)? });
        }
        if matches!(status, 502..=504) {
            return Err(Transient::Other(format!("HTTP {status}")).into());
        }
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        let code = parsed.as_ref().and_then(|v| v["error"]["code"].as_str()).unwrap_or("http_error").to_string();
        let message = parsed
            .as_ref()
            .and_then(|v| v["error"]["message"].as_str())
            .map(String::from)
            .unwrap_or_else(|| format!("HTTP {status}: {}", text.chars().take(200).collect::<String>()));
        Err(ApiErr { status, code, message }.into())
    }

    /// PUT of bytes to an absolute URL (presigned upload).
    pub fn put_bytes(&self, url: &str, data: Vec<u8>) -> Result<()> {
        let res = self.http.put(url).timeout(Duration::from_secs(600)).body(data).send()?;
        if !res.status().is_success() {
            anyhow::bail!("upload rejected by storage: HTTP {}", res.status());
        }
        Ok(())
    }

    /// Attachment through the Moot server itself (same encrypted bytes), for networks that do not reach the storage.
    pub fn get_bytes_via_server(&self, path: &str) -> Result<Vec<u8>> {
        let mut req = self.http.get(format!("{}{}", self.base, path)).timeout(Duration::from_secs(600));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        let res = req.send()?;
        if !res.status().is_success() {
            anyhow::bail!("download through the server failed: HTTP {}", res.status());
        }
        Ok(res.bytes()?.to_vec())
    }

    pub fn get_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let res = self.http.get(url).timeout(Duration::from_secs(600)).send()?;
        if !res.status().is_success() {
            anyhow::bail!("download rejected by storage: HTTP {}", res.status());
        }
        Ok(res.bytes()?.to_vec())
    }
}

#[derive(Debug)]
enum Transient {
    Connect(String),
    Other(String),
}
impl std::fmt::Display for Transient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Transient::Connect(s) | Transient::Other(s) => f.write_str(s),
        }
    }
}
impl std::error::Error for Transient {}

pub fn is_transient(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Transient>().is_some() || e.downcast_ref::<NetErr>().is_some() || e.downcast_ref::<reqwest::Error>().is_some()
}

pub fn api_err(e: &anyhow::Error) -> Option<&ApiErr> {
    e.downcast_ref::<ApiErr>()
}
