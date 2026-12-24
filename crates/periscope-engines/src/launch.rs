use std::path::Path;

#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    /// Directory that must be empty and exist before launch.
    pub profile_dir: Option<String>,
    /// Written to `user.js` in the profile after it is created (Firefox reads its proxy prefs there).
    pub user_js: Option<String>,
    pub env: Vec<(String, String)>,
}

/// Every browser connection goes to the exit proxy, loopback included. Chromium's implicit
/// bypass of loopback is subtracted with `<-loopback>`, Firefox needs `allow_hijacking_localhost`.
fn proxy_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

fn firefox_prefs(port: u16) -> String {
    let mut s = String::new();
    for (k, v) in [
        ("network.proxy.type", "1".to_string()),
        ("network.proxy.http", "\"127.0.0.1\"".into()),
        ("network.proxy.http_port", port.to_string()),
        ("network.proxy.ssl", "\"127.0.0.1\"".into()),
        ("network.proxy.ssl_port", port.to_string()),
        ("network.proxy.no_proxies_on", "\"\"".into()),
        ("network.proxy.allow_hijacking_localhost", "true".into()),
        ("network.proxy.failover_direct", "false".into()),
        // Everything below is traffic an HTTP proxy cannot carry or that resolves names outside it: UDP
        // (WebRTC, HTTP/3), DNS over HTTPS and speculative DNS.
        ("media.peerconnection.enabled", "false".into()),
        ("network.http.http3.enable", "false".into()),
        ("network.dns.disablePrefetch", "true".into()),
        ("network.trr.mode", "5".into()),
    ] {
        s.push_str(&format!("user_pref(\"{k}\", {v});\n"));
    }
    s
}

/// An inherited NO_PROXY would let a name skip the exit proxy, so every engine starts with it empty.
fn no_proxy_env() -> impl Iterator<Item = (String, String)> {
    ["NO_PROXY", "no_proxy"].into_iter().map(|k| (k.to_string(), String::new()))
}

/// The engines that take no flag get the conventional variables, which libcurl-style clients read.
fn proxy_env(port: u16) -> Vec<(String, String)> {
    let u = proxy_url(port);
    ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"]
        .into_iter()
        .map(|k| (k.to_string(), u.clone()))
        .chain(no_proxy_env())
        .collect()
}

/// No engine gets `--remote-allow-origins`: `proxy::refusal` rejects any request that carries an Origin, so
/// the engine never receives one, and without the flag the browser itself refuses a page's WebSocket.
pub fn launch(engine: &str, bin: Option<&str>, scratch: &Path, egress: Option<u16>, port: u16) -> Result<Launch, String> {
    let port = port.to_string();
    let profile = |name: &str| scratch.join(name).to_string_lossy().into_owned();
    Ok(match engine {
        "chromium" => {
            let dir = profile("chromium-profile");
            Launch {
                program: bin.unwrap_or("headless_shell").into(),
                args: vec![
                    format!("--remote-debugging-port={port}"),
                    "--remote-debugging-address=127.0.0.1".into(),
                    "--no-sandbox".into(),
                    "--disable-gpu".into(),
                    "--disable-dev-shm-usage".into(),
                    "--hide-scrollbars".into(),
                    format!("--user-data-dir={dir}"),
                ]
                .into_iter()
                .chain(egress.into_iter().flat_map(|p| {
                    [
                        format!("--proxy-server={}", proxy_url(p)),
                        "--proxy-bypass-list=<-loopback>".to_string(),
                        // UDP does not pass an HTTP proxy: no WebRTC sockets outside it, no QUIC.
                        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string(),
                        "--disable-quic".to_string(),
                        // The exit proxy resolves names. A lookup made by the browser itself (dns-prefetch) would
                        // carry data out in the name, past every rule. Only the address the proxies listen on is left: `127.*` would also be a name.
                        "--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1".to_string(),
                    ]
                }))
                .chain(["about:blank".to_string()])
                .collect(),
                profile_dir: Some(dir),
                user_js: None,
                env: egress.map(|_| no_proxy_env().collect()).unwrap_or_default(),
            }
        }
        "firefox" => {
            let dir = profile("firefox-profile");
            Launch {
                program: bin.unwrap_or("firefox").into(),
                args: vec![
                    "--headless".into(),
                    "--no-remote".into(),
                    "--profile".into(),
                    dir.clone(),
                    "--remote-debugging-port".into(),
                    port,
                    "--remote-allow-hosts".into(),
                    "localhost,127.0.0.1".into(),
                ],
                profile_dir: Some(dir),
                user_js: egress.map(firefox_prefs),
                env: egress.map(|_| no_proxy_env().collect()).unwrap_or_default(),
            }
        }
        "moli" => Launch {
            program: bin.unwrap_or("moli").into(),
            args: ["serve", "--layout", "--host", "127.0.0.1", "--port"]
                .map(String::from)
                .into_iter()
                .chain([port])
                .chain(egress.into_iter().flat_map(|p| ["--http-proxy".to_string(), proxy_url(p)]))
                .collect(),
            profile_dir: None,
            user_js: None,
            env: egress.map(proxy_env).unwrap_or_default(),
        },
        "lightpanda" => Launch {
            program: bin.unwrap_or("lightpanda").into(),
            args: ["serve", "--host", "127.0.0.1", "--port"]
                .map(String::from)
                .into_iter()
                .chain([port])
                .chain(egress.into_iter().flat_map(|p| ["--http-proxy".to_string(), proxy_url(p)]))
                .collect(),
            profile_dir: None,
            user_js: None,
            env: egress.map(proxy_env).unwrap_or_default(),
        },
        other => return Err(format!("unknown ENGINE {other:?} (chromium|firefox|moli|lightpanda)")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_given_port_is_the_one_the_engine_binds() {
        for (e, port) in [("chromium", 0), ("firefox", 4000), ("moli", 5000), ("lightpanda", 6000)] {
            let l = launch(e, None, Path::new("/s"), None, port).unwrap();
            let p = port.to_string();
            assert!(l.args.iter().any(|a| a.ends_with(&format!("={p}")) || *a == p), "{e}: {:?}", l.args);
        }
    }

    #[test]
    fn bin_override_and_profile() {
        let l = launch("chromium", Some("/opt/hs"), Path::new("/s"), None, 9224).unwrap();
        assert_eq!(l.program, "/opt/hs");
        assert_eq!(l.profile_dir.as_deref(), Some("/s/chromium-profile"));
        assert!(l.args.contains(&"--user-data-dir=/s/chromium-profile".to_string()));
        assert!(launch("lightpanda", None, Path::new("/s"), None, 9224).unwrap().args.starts_with(&["serve".into()]));
        assert!(launch("netscape", None, Path::new("/s"), None, 9224).is_err());
    }

    #[test]
    fn every_engine_is_pointed_at_the_exit_proxy_and_off_means_untouched() {
        let s = Path::new("/s");
        let c = launch("chromium", None, s, Some(9225), 9224).unwrap();
        assert!(c.args.contains(&"--proxy-server=http://127.0.0.1:9225".to_string()));
        assert!(c.args.contains(&"--proxy-bypass-list=<-loopback>".to_string()));
        assert_eq!(c.args.last().map(String::as_str), Some("about:blank"));
        let f = launch("firefox", None, s, Some(9225), 9224).unwrap().user_js.unwrap();
        for want in [
            "user_pref(\"network.proxy.type\", 1);",
            "user_pref(\"network.proxy.http_port\", 9225);",
            "user_pref(\"network.proxy.ssl_port\", 9225);",
            "user_pref(\"network.proxy.allow_hijacking_localhost\", true);",
            "user_pref(\"network.proxy.no_proxies_on\", \"\");",
        ] {
            assert!(f.contains(want), "{want}");
        }
        let l = launch("lightpanda", None, s, Some(9225), 9224).unwrap();
        assert!(l.args.windows(2).any(|w| w == ["--http-proxy", "http://127.0.0.1:9225"]));
        assert!(launch("moli", None, s, Some(9225), 9224).unwrap().env.contains(&("HTTPS_PROXY".into(), "http://127.0.0.1:9225".into())));
        for e in ["chromium", "firefox", "moli", "lightpanda"] {
            let l = launch(e, None, s, None, 9224).unwrap();
            assert!(l.user_js.is_none() && l.env.is_empty(), "{e}");
            assert!(!l.args.iter().any(|a| a.contains("proxy")), "{e}");
        }
    }

    #[test]
    fn udp_and_quic_are_closed_where_the_engine_has_a_switch() {
        let s = Path::new("/s");
        let c = launch("chromium", None, s, Some(9225), 9224).unwrap();
        assert!(c.args.contains(&"--host-resolver-rules=MAP * ~NOTFOUND , EXCLUDE 127.0.0.1".to_string()));
        assert!(c.args.contains(&"--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string()));
        assert!(c.args.contains(&"--disable-quic".to_string()));
        let f = launch("firefox", None, s, Some(9225), 9224).unwrap().user_js.unwrap();
        for want in [
            "user_pref(\"media.peerconnection.enabled\", false);",
            "user_pref(\"network.http.http3.enable\", false);",
            "user_pref(\"network.dns.disablePrefetch\", true);",
            "user_pref(\"network.trr.mode\", 5);",
        ] {
            assert!(f.contains(want), "{want}");
        }
    }

    #[test]
    fn no_engine_inherits_a_proxy_bypass() {
        for e in ["chromium", "firefox", "moli", "lightpanda"] {
            let l = launch(e, None, Path::new("/s"), Some(9225), 9224).unwrap();
            for k in ["NO_PROXY", "no_proxy"] {
                assert!(l.env.contains(&(k.to_string(), String::new())), "{e} {k}");
            }
        }
    }

    #[test]
    fn the_debugging_port_does_not_allow_any_origin() {
        for e in ["chromium", "firefox"] {
            let l = launch(e, None, Path::new("/s"), Some(9225), 9224).unwrap();
            assert!(!l.args.iter().any(|a| a.contains("remote-allow-origins")), "{e}");
        }
    }
}
