//! Endpoint parsing, DNS pinning and the one HTTP GET we need (`/json/version`).
//! Chromium refuses a Host header that is not an IP or localhost, so we resolve names ourselves.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::engine::Protocol;
use crate::error::{Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Endpoint {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
}

pub(crate) fn parse_endpoint(s: &str) -> Result<Endpoint> {
    let (scheme, rest) = s.split_once("://").ok_or_else(|| Error::Connect(format!("endpoint without scheme: {s}")))?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let default_port = match scheme {
        "http" | "ws" => 80,
        "https" | "wss" => 443,
        other => return Err(Error::Connect(format!("unsupported scheme {other}"))),
    };
    let (host, port) = if let Some(stripped) = authority.strip_prefix('[') {
        let end = stripped.find(']').ok_or_else(|| Error::Connect("bad IPv6 literal".into()))?;
        let port = stripped[end + 1..].strip_prefix(':').map(str::parse).transpose().map_err(|_| Error::Connect("bad port".into()))?;
        (stripped[..end].to_string(), port.unwrap_or(default_port))
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().map_err(|_| Error::Connect(format!("bad port in {s}")))?),
            None => (authority.to_string(), default_port),
        }
    };
    if host.is_empty() {
        return Err(Error::Connect(format!("no host in {s}")));
    }
    Ok(Endpoint { scheme: scheme.to_string(), host, port, path: path.to_string() })
}

impl Endpoint {
    #[allow(dead_code)]
    pub fn host_port(&self) -> String {
        if self.host.contains(':') { format!("[{}]:{}", self.host, self.port) } else { format!("{}:{}", self.host, self.port) }
    }

    pub async fn resolve(&self) -> Result<IpAddr> {
        if let Ok(ip) = self.host.parse::<IpAddr>() {
            return Ok(ip);
        }
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((self.host.as_str(), self.port))
            .await
            .map_err(|e| Error::Connect(format!("resolve {}: {e}", self.host)))?
            .collect();
        addrs.iter().find(|a| a.is_ipv4()).or(addrs.first()).map(|a| a.ip()).ok_or_else(|| Error::Connect(format!("no address for {}", self.host)))
    }

    pub fn ws_url(&self, ip: IpAddr, path: &str) -> String {
        let scheme = if self.scheme == "https" || self.scheme == "wss" { "wss" } else { "ws" };
        match ip {
            IpAddr::V6(a) => format!("{scheme}://[{a}]:{}{path}", self.port),
            IpAddr::V4(a) => format!("{scheme}://{a}:{}{path}", self.port),
        }
    }
}

pub(crate) async fn http_get(ep: &Endpoint, ip: IpAddr, path: &str, timeout: Duration, token: Option<&str>) -> Result<(u16, String)> {
    let fut = async {
        let mut s = TcpStream::connect(SocketAddr::new(ip, ep.port)).await?;
        let host = if ip.is_ipv6() { format!("[{ip}]:{}", ep.port) } else { format!("{ip}:{}", ep.port) };
        let auth = token.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        let req = format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nAccept: application/json\r\n{auth}Connection: close\r\n\r\n");
        s.write_all(req.as_bytes()).await?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).await?;
        Ok::<_, std::io::Error>(buf)
    };
    let raw = tokio::time::timeout(timeout, fut)
        .await
        .map_err(|_| Error::Connect(format!("GET {path} timed out")))?
        .map_err(|e| Error::Connect(format!("GET {path}: {e}")))?;
    parse_http_response(&raw)
}

fn parse_http_response(raw: &[u8]) -> Result<(u16, String)> {
    let bad = || Error::Connect("malformed HTTP response".into());
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or_else(bad)?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let body = &raw[split + 4..];
    let status = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).and_then(|c| c.parse().ok()).ok_or_else(bad)?;
    let chunked = head.lines().any(|l| l.to_ascii_lowercase().starts_with("transfer-encoding:") && l.to_ascii_lowercase().contains("chunked"));
    let body = if chunked { dechunk(body).ok_or_else(bad)? } else { body.to_vec() };
    Ok((status, String::from_utf8_lossy(&body).to_string()))
}

fn dechunk(mut b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = b.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&b[..eol]).ok()?.split(';').next()?.trim(), 16).ok()?;
        b = &b[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        if b.len() < size {
            return None;
        }
        out.extend_from_slice(&b[..size]);
        b = b.get(size + 2..)?;
    }
}

/// Final WebSocket URL for the endpoint, with the host pinned to an IP.
pub(crate) async fn discover(endpoint: &str, protocol: Protocol, timeout: Duration, token: Option<&str>) -> Result<(String, String)> {
    let ep = parse_endpoint(endpoint)?;
    let ip = ep.resolve().await?;
    let is_ws = ep.scheme == "ws" || ep.scheme == "wss";
    match protocol {
        Protocol::Bidi => {
            let path = if ep.path == "/" || ep.path.is_empty() { "/session" } else { ep.path.as_str() };
            Ok((ep.ws_url(ip, path), String::new()))
        }
        Protocol::Cdp => {
            if is_ws {
                return Ok((ep.ws_url(ip, &ep.path), String::new()));
            }
            match http_get(&ep, ip, "/json/version", timeout, token).await {
                Ok((200, body)) => {
                    let v: Value = serde_json::from_str(&body).map_err(|e| Error::Connect(format!("/json/version: {e}")))?;
                    let ws = v.get("webSocketDebuggerUrl").and_then(Value::as_str).ok_or_else(|| Error::Connect("/json/version has no webSocketDebuggerUrl".into()))?;
                    let path = parse_endpoint(ws).map(|e| e.path).unwrap_or_else(|_| "/".into());
                    let product = v.get("Browser").and_then(Value::as_str).unwrap_or("").to_string();
                    Ok((ep.ws_url(ip, &path), product))
                }
                // Some light engines serve only the root WebSocket.
                Ok((404, _)) => Ok((ep.ws_url(ip, "/"), String::new())),
                Ok((code, _)) => Err(Error::Connect(format!("/json/version answered {code}"))),
                Err(e) => Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_endpoints() {
        let e = parse_endpoint("http://box:9222").unwrap();
        assert_eq!((e.host.as_str(), e.port, e.path.as_str()), ("box", 9222, "/"));
        let e = parse_endpoint("ws://[::1]:9222/session").unwrap();
        assert_eq!((e.host.as_str(), e.port, e.path.as_str()), ("::1", 9222, "/session"));
        assert!(parse_endpoint("box:9222").is_err());
    }

    #[test]
    fn dechunks() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n3\r\n wo\r\n0\r\n\r\n";
        assert_eq!(parse_http_response(raw).unwrap(), (200, "hello wo".to_string()));
    }
}
