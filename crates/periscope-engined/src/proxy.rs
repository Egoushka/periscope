use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::header::{HeaderValue, CONTENT_LENGTH, HOST, UPGRADE};
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

type Body = Full<Bytes>;

/// Chromium rejects non-IP, non-localhost Host headers on /json, and puts the Host it
/// saw into the URLs it returns; point those URLs back at the Host the client used.
pub fn rewrite_urls(body: &str, upstream: &str, client_host: &str) -> String {
    let ip = upstream.replace("localhost", "127.0.0.1");
    body.replace(upstream, client_host).replace(&ip, client_host)
}

fn is_discovery(path: &str) -> bool {
    path == "/json" || path.starts_with("/json/")
}

fn is_upgrade(h: &hyper::HeaderMap) -> bool {
    h.get(UPGRADE).is_some()
}

fn status(code: StatusCode, msg: &str) -> Response<Body> {
    let mut r = Response::new(Full::new(Bytes::from(msg.to_string())));
    *r.status_mut() = code;
    r
}

pub async fn handle(mut req: Request<Incoming>, upstream_port: u16) -> Result<Response<Body>, hyper::Error> {
    let client_host = req
        .headers()
        .get(HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("localhost")
        .to_string();
    let upstream_host = format!("localhost:{upstream_port}");
    let stream = match TcpStream::connect(("127.0.0.1", upstream_port)).await {
        Ok(s) => s,
        Err(e) => return Ok(status(StatusCode::BAD_GATEWAY, &format!("engine not reachable: {e}"))),
    };
    let (mut sender, conn) = match hyper::client::conn::http1::handshake(TokioIo::new(stream)).await {
        Ok(x) => x,
        Err(e) => return Ok(status(StatusCode::BAD_GATEWAY, &e.to_string())),
    };
    tokio::spawn(async move {
        let _ = conn.with_upgrades().await;
    });

    let upgrade = is_upgrade(req.headers());
    let discovery = is_discovery(req.uri().path());
    let client_upgrade = upgrade.then(|| hyper::upgrade::on(&mut req));

    let (mut parts, body) = req.into_parts();
    parts.headers.insert(HOST, HeaderValue::from_str(&upstream_host).unwrap());
    if discovery {
        parts.headers.remove(hyper::header::ACCEPT_ENCODING);
    }
    let mut out = match sender.send_request(Request::from_parts(parts, body)).await {
        Ok(r) => r,
        Err(e) => return Ok(status(StatusCode::BAD_GATEWAY, &e.to_string())),
    };

    if upgrade && out.status() == StatusCode::SWITCHING_PROTOCOLS {
        let engine_upgrade = hyper::upgrade::on(&mut out);
        let (parts, _) = out.into_parts();
        tokio::spawn(async move {
            if let (Ok(c), Ok(e)) = (client_upgrade.unwrap().await, engine_upgrade.await) {
                let (mut c, mut e) = (TokioIo::new(c), TokioIo::new(e));
                let _ = tokio::io::copy_bidirectional(&mut c, &mut e).await;
            }
        });
        let mut resp = Response::from_parts(parts, Full::new(Bytes::new()));
        resp.headers_mut().remove(CONTENT_LENGTH);
        return Ok(resp);
    }

    let (mut parts, body) = out.into_parts();
    let bytes = body.collect().await?.to_bytes();
    let bytes = match (discovery, std::str::from_utf8(&bytes)) {
        (true, Ok(text)) => Bytes::from(rewrite_urls(text, &upstream_host, &client_host)),
        _ => bytes,
    };
    parts.headers.remove(CONTENT_LENGTH);
    Ok(Response::from_parts(parts, Full::new(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_both_spellings() {
        let body = r#"{"webSocketDebuggerUrl":"ws://localhost:9224/devtools/browser/x","u":"ws://127.0.0.1:9224/y","f":"/devtools/inspector.html?ws=localhost:9224/devtools/page/1"}"#;
        let out = rewrite_urls(body, "localhost:9224", "chromium:9222");
        assert!(out.contains("ws://chromium:9222/devtools/browser/x"));
        assert!(out.contains("ws://chromium:9222/y"));
        assert!(out.contains("ws=chromium:9222/devtools/page/1"));
        assert!(!out.contains("9224"));
    }

    #[test]
    fn discovery_paths() {
        assert!(is_discovery("/json"));
        assert!(is_discovery("/json/version"));
        assert!(!is_discovery("/jsonp"));
        assert!(!is_discovery("/devtools/browser/x"));
    }
}
