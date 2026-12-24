//! A session's lease on its engine container: an exit proxy that holds this session's host rules, and a download
//! folder. The engine side lives in `periscope-engined`; it ends the lease when this connection ends.
use std::path::PathBuf;
use std::time::Duration;

use periscope_driver::{Context, Error};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::driver_seam::DriverResult;
use crate::netpolicy::NetPolicy;

const ANSWER: Duration = Duration::from_secs(10);

pub struct Lease {
    pub proxy: String,
    pub quarantine: PathBuf,
    /// Bytes the downloads of all sessions on this engine may take; none from an engine that does not say.
    pub quarantine_limit: u64,
    probe: String,
    key: String,
    base: String,
    token: Option<String>,
    http: reqwest::Client,
    proved: watch::Receiver<bool>,
    /// Holds the connection open; aborting it ends the lease.
    held: tokio::task::JoinHandle<()>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.held.abort();
    }
}

fn refused(why: impl Into<String>) -> Error {
    Error::Connect(why.into())
}

async fn in_time<T, E: std::fmt::Display>(
    f: impl std::future::Future<Output = Result<T, E>>,
) -> DriverResult<T> {
    match tokio::time::timeout(ANSWER, f).await {
        Ok(r) => r.map_err(|e| refused(e.to_string())),
        Err(_) => Err(refused("the engine's exit proxy did not answer")),
    }
}

impl Lease {
    pub async fn open(
        http: &reqwest::Client,
        base: Option<&str>,
        token: Option<&str>,
        net: &NetPolicy,
    ) -> DriverResult<Lease> {
        let base = base
            .ok_or_else(|| refused("the engine has no control address"))?
            .trim_end_matches('/')
            .to_string();
        let mut req = http.post(format!("{base}/session")).body(net.rule_lines());
        if let Some(t) = token {
            req = req.bearer_auth(t);
        }
        let mut res = in_time(async { req.send().await?.error_for_status() }).await?;
        let mut first = Vec::new();
        while !first.contains(&b'\n') {
            match in_time(res.chunk()).await? {
                Some(c) if first.len() < 4096 => first.extend_from_slice(&c),
                _ => return Err(refused("the engine's exit proxy gave no address")),
            }
        }
        // The answer may arrive in any pieces, so what follows the first line belongs to the next one.
        let end = first.iter().position(|b| *b == b'\n').unwrap_or(first.len());
        let mut line = first.split_off(end);
        let v: serde_json::Value = serde_json::from_slice(&first)
            .map_err(|_| refused("the engine's exit proxy gave no address"))?;
        let field = |k: &str| {
            v[k].as_str()
                .map(String::from)
                .ok_or_else(|| refused("the engine's exit proxy gave no address"))
        };
        let (proxy, probe, key) = (field("proxy")?, field("probe")?, field("key")?);
        let quarantine = PathBuf::from(field("quarantine")?);
        let quarantine_limit = v["quarantineLimit"].as_u64().unwrap_or(0);
        let (tx, proved) = watch::channel(false);
        let held = tokio::spawn(async move {
            loop {
                while let Some(end) = line.iter().position(|b| *b == b'\n') {
                    if line.drain(..=end).as_slice() == b"proved\n" {
                        let _ = tx.send(true);
                    }
                }
                match res.chunk().await {
                    Ok(Some(c)) if line.len() < 4096 => line.extend_from_slice(&c),
                    _ => break,
                }
            }
        });
        Ok(Lease {
            proxy,
            quarantine,
            quarantine_limit,
            probe,
            key,
            base,
            token: token.map(String::from),
            http: http.clone(),
            proved,
            held,
        })
    }

    /// Loads a name only this lease knows in a throwaway page of `ctx`, and requires that the session's proxy saw it.
    /// An engine that ignored the proxy setting would otherwise run with the rules silently off.
    pub async fn prove(&self, ctx: &Context) -> DriverResult<()> {
        let page = ctx.new_page().await?;
        // How the page load ends is of no interest, only whether it arrived.
        let _ = tokio::time::timeout(ANSWER, page.goto(&self.probe)).await;
        let mut seen = self.proved.clone();
        let arrived = tokio::time::timeout(Duration::from_secs(2), seen.wait_for(|p| *p))
            .await
            .is_ok_and(|r| r.is_ok());
        page.close().await?;
        if arrived {
            return Ok(());
        }
        Err(Error::Unsupported(
            "this engine does not send the session through its own exit proxy, so the domain policy cannot be enforced; use chromium"
                .into(),
        ))
    }

    pub async fn fetch(&self, guid: &str) -> DriverResult<reqwest::Response> {
        let mut req = self
            .http
            .get(format!("{}/quarantine/{}/{guid}", self.base, self.key));
        if let Some(t) = &self.token {
            req = req.bearer_auth(t);
        }
        in_time(async { req.send().await?.error_for_status() }).await
    }

    pub async fn hash(&self, guid: &str) -> DriverResult<(u64, String)> {
        let mut res = self.fetch(guid).await?;
        let (mut size, mut sha) = (0u64, Sha256::new());
        while let Some(c) = in_time(res.chunk()).await? {
            size += c.len() as u64;
            sha.update(&c);
        }
        let hex = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Ok((size, hex))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn answers(head: &'static str) -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut b = [0u8; 2048];
                let _ = s.read(&mut b).await;
                let _ = s.write_all(head.as_bytes()).await;
            }
        });
        base
    }

    /// Everything an engine without this feature could answer must end as an error, never as a lease.
    #[tokio::test]
    async fn no_lease_without_a_readable_answer() {
        let http = reqwest::Client::new();
        let net = NetPolicy::new(&["bank.test".into()], &[]).unwrap();
        assert!(Lease::open(&http, None, None, &net).await.is_err());
        for head in [
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n{}\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nhi\n",
        ] {
            let base = answers(head).await;
            assert!(
                Lease::open(&http, Some(&base), None, &net).await.is_err(),
                "{head}"
            );
        }
    }
}
