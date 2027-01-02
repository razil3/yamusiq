//! Minimal blocking HTTP client for api.music.yandex.net.

use std::time::Duration;

use url::Url;

use anyhow::{anyhow, Context, Result};
use serde_json::Value;

const BASE: &str = "https://api.music.yandex.net";
const ANDROID: &str = "YandexMusicAndroid/24023621";
// OAuth belongs only to the API origin. Legacy XML on storage.mds.yandex.net
// is retrieved anonymously, matching MarshalX/yandex-music-api's distinction
// between authenticated Request.get() and header-free Request.retrieve().
const AUTHORIZED_ABSOLUTE_HOSTS: &[&str] = &["api.music.yandex.net"];
pub const DESKTOP: &str = "YandexMusicDesktopAppWindows/5.13.2";

#[derive(Clone)]
pub struct Client {
    agent: ureq::Agent,
    token: String,
    #[cfg(test)]
    base: String,
    #[cfg(test)]
    allow_loopback_http: bool,
}

impl Client {
    pub fn new(token: &str) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(5))
            .timeout(Duration::from_secs(20))
            .user_agent(concat!("yamusiq/", env!("CARGO_PKG_VERSION")))
            .redirect_auth_headers(ureq::RedirectAuthHeaders::Never)
            .build();
        Self {
            agent,
            token: token.trim().to_string(),
            #[cfg(test)]
            base: BASE.to_string(),
            #[cfg(test)]
            allow_loopback_http: false,
        }
    }

    #[cfg(test)]
    pub(super) fn for_test(base: String) -> Self {
        Self { base, allow_loopback_http: true, ..Self::new("test-token") }
    }

    fn base(&self) -> &str {
        #[cfg(test)]
        { &self.base }
        #[cfg(not(test))]
        { BASE }
    }

    fn authed(&self, req: ureq::Request) -> ureq::Request {
        self.authed_as(req, ANDROID)
    }

    fn authed_as(&self, req: ureq::Request, client: &str) -> ureq::Request {
        req.set("Authorization", &format!("OAuth {}", self.token)).set("X-Yandex-Music-Client", client).set("Accept-Language", "ru")
    }

    /// GET `path` with query params and return the response's `result` field.
    pub fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value> {
        self.get_as(path, query, ANDROID)
    }

    /// Like [`get`](Self::get) but identifying as a specific client; some
    /// endpoints (e.g. `/get-file-info`) only answer the desktop app.
    pub fn get_as(&self, path: &str, query: &[(&str, &str)], client: &str) -> Result<Value> {
        let mut req = self.authed_as(self.agent.get(&format!("{}{path}", self.base())), client);
        for (k, v) in query {
            req = req.query(k, v);
        }
        result(req.call(), path)
    }

    /// POST a form to `path` and return the response's `result` field.
    pub fn post_form(&self, path: &str, form: &[(&str, &str)]) -> Result<Value> {
        let req = self.authed(self.agent.post(&format!("{}{path}", self.base())));
        result(req.send_form(form), path)
    }

    pub fn post_json(&self, path: &str, query: &[(&str, &str)], body: Value) -> Result<Value> {
        let mut req = self.authed(self.agent.post(&format!("{}{path}", self.base())));
        for (key, value) in query { req = req.query(key, value); }
        result(req.send_json(body), path)
    }

    fn auth_allowed(&self, url: &str) -> Result<bool> {
        #[cfg(test)]
        if self.allow_loopback_http && is_test_loopback_url(url) {
            return Ok(true);
        }
        validate_https_url(url)
    }

    /// Fetch an absolute URL (download-info, lyrics files) as text.
    pub fn get_text(&self, url: &str, auth: bool) -> Result<String> {
        let allowed = self.auth_allowed(url)?;
        let attach_auth = auth && allowed;
        let mut req = self.agent.get(url);
        if attach_auth {
            req = self.authed(req);
        }
        let resp = req.call().map_err(|e| http_error(e, url))?;
        resp.into_string().with_context(|| format!("reading {}", redact(url)))
    }
}

/// Accept only absolute HTTPS URLs with no embedded credentials or non-default
/// port. Return whether this exact host is allowed to receive the OAuth token.
fn validate_https_url(raw: &str) -> Result<bool> {
    let url = Url::parse(raw).map_err(|_| anyhow!("download URL is not a valid absolute URL"))?;
    anyhow::ensure!(url.scheme() == "https", "download URL must use HTTPS");
    anyhow::ensure!(url.username().is_empty() && url.password().is_none(), "download URL must not contain credentials");
    anyhow::ensure!(url.port().is_none(), "download URL must not specify a port");
    let host = url.host_str().ok_or_else(|| anyhow!("download URL has no host"))?;
    Ok(AUTHORIZED_ABSOLUTE_HOSTS.contains(&host))
}

#[cfg(test)]
fn is_test_loopback_url(raw: &str) -> bool {
    Url::parse(raw).is_ok_and(|url| {
        url.scheme() == "http"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_some()
            && match url.host() {
                Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
                Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
                _ => false,
            }
    })
}

fn result(resp: Result<ureq::Response, ureq::Error>, path: &str) -> Result<Value> {
    let resp = resp.map_err(|e| http_error(e, path))?;
    let mut body: Value = resp.into_json().with_context(|| format!("{path}: invalid JSON"))?;
    match body.get_mut("result") {
        Some(v) => Ok(v.take()),
        None => Err(anyhow!("{path}: response without `result`")),
    }
}

/// Turns HTTP errors into readable messages; API errors carry a JSON body
/// like `{"error": {"name": "...", "message": "..."}}`.
fn http_error(e: ureq::Error, what: &str) -> anyhow::Error {
    match e {
        ureq::Error::Status(code, resp) => {
            let detail = resp
                .into_json::<Value>()
                .ok()
                .and_then(|v| {
                    let err = v.get("error")?;
                    let name = err.get("name").and_then(Value::as_str).unwrap_or("");
                    let msg = err.get("message").and_then(Value::as_str).unwrap_or("");
                    Some(format!("{name} {msg}").trim().to_string())
                })
                .unwrap_or_default();
            let hint = if code == 401 || code == 403 { " — проверьте токен" } else { "" };
            anyhow!("HTTP {code} {}{hint}: {}", detail, redact(what))
        }
        ureq::Error::Transport(t) => anyhow!("сеть: {t}"),
    }
}

/// Strip query strings (signatures, timestamps) from URLs in messages.
fn redact(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

pub fn is_status(err: &anyhow::Error, code: u16) -> bool {
    err.to_string().starts_with(&format!("HTTP {code}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorized_url_requires_exact_https_origin_without_credentials_or_port() {
        assert!(validate_https_url("https://api.music.yandex.net/download-info?id=1").unwrap());
        assert!(!validate_https_url("https://storage.example.test/download-info").unwrap());
        assert!(!validate_https_url("https://storage.mds.yandex.net/download-info").unwrap());
        for bad in [
            "http://api.music.yandex.net/download-info",
            "https://api.music.yandex.net@evil.test/download-info",
            "https://user:pass@api.music.yandex.net/download-info",
            "https://api.music.yandex.net:444/download-info",
            "//api.music.yandex.net/download-info",
            "file:///tmp/download-info",
        ] {
            assert!(validate_https_url(bad).is_err(), "accepted {bad}");
        }
        for untrusted_https in [
            "https://api.music.yandex.net.evil.test/download-info",
            "https://evil-api.music.yandex.net/download-info",
            "https://storage.example.test/download-info",
            "https://127.0.0.1/download-info",
        ] {
            assert!(!validate_https_url(untrusted_https).unwrap(), "OAuth must not be attached to {untrusted_https}");
        }
        // URL parsing canonicalizes the default HTTPS port to the standard origin.
        assert!(validate_https_url("https://api.music.yandex.net:443/download-info").unwrap());
    }

    #[test]
    fn authenticated_redirect_never_forwards_authorization() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let destination = TcpListener::bind("127.0.0.1:0").unwrap();
        let destination_url = format!("http://{}/next", destination.local_addr().unwrap());
        let source = TcpListener::bind("127.0.0.1:0").unwrap();
        let source_url = format!("http://{}/start", source.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut first, _) = source.accept().unwrap();
            first.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut first_reader = BufReader::new(first.try_clone().unwrap());
            let mut line = String::new();
            first_reader.read_line(&mut line).unwrap();
            let mut saw_auth = false;
            loop {
                line.clear();
                first_reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() { break; }
                saw_auth |= line.to_ascii_lowercase().starts_with("authorization: oauth test-token");
            }
            assert!(saw_auth, "initial trusted test request carries auth");
            write!(first, "HTTP/1.1 302 Found\r\nLocation: {destination_url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();

            let (mut second, _) = destination.accept().unwrap();
            second.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(second.try_clone().unwrap());
            let mut auth_forwarded = false;
            loop {
                line.clear();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() { break; }
                auth_forwarded |= line.to_ascii_lowercase().starts_with("authorization:");
            }
            assert!(!auth_forwarded, "redirect must not receive Authorization");
            write!(second, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").unwrap();
        });
        let client = Client::for_test("http://127.0.0.1:1".into());
        assert_eq!(client.get_text(&source_url, true).unwrap(), "ok");
        server.join().unwrap();
    }

    #[test]
    fn test_http_exception_is_loopback_only_and_test_scoped() {
        assert!(is_test_loopback_url("http://127.0.0.1:1234/test"));
        assert!(!is_test_loopback_url("http://192.0.2.1:1234/test"));
        assert!(!is_test_loopback_url("http://localhost:1234/test"));
        assert!(!is_test_loopback_url("https://127.0.0.1:1234/test"));
        assert!(Client::new("token").get_text("http://127.0.0.1:1234/test", true).is_err());
        assert!(Client::new("token").get_text("http://127.0.0.1:1234/test", false).is_err());
        assert!(validate_https_url("https://storage.example.test/download-info").is_ok());
    }
}
