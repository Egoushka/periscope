//! Alone in its file: the proxy is set for the whole process.
use std::io::{Read, Write};
use std::sync::mpsc;
use std::time::Duration;

use periscope_mac::device::DeviceKey;
use periscope_mac::api::HubError;
use periscope_mac::hub::Hub;
use periscope_mac::route::{Route, SystemRoutes};

struct Plain;

impl SystemRoutes for Plain {
    fn routes(&self, _: String) -> Vec<Route> {
        vec![Route::Direct]
    }
}

/// The request fails before anything is signed.
struct NoKey;

impl DeviceKey for NoKey {
    fn public_key(&self) -> Vec<u8> {
        Vec::new()
    }
    fn sign(&self, _: Vec<u8>) -> Option<Vec<u8>> {
        None
    }
}

/// A proxy set for the Mac's shell would get the sign-in of a hub on this Mac in the clear.
#[test]
fn a_hub_on_this_mac_is_asked_without_the_proxy() {
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let to = format!("http://{}", proxy.local_addr().unwrap());
    let (tx, asked) = mpsc::channel();
    std::thread::spawn(move || {
        for s in proxy.incoming() {
            let mut s = s.unwrap();
            let mut buf = [0; 2048];
            let n = s.read(&mut buf).unwrap_or(0);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\n{\"tier\":\"owner\"}");
            tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).unwrap();
        }
    });
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        // SAFETY: no other thread of this process reads the environment yet.
        unsafe { std::env::set_var(name, &to) };
    }
    for name in ["NO_PROXY", "no_proxy", "REQUEST_METHOD"] {
        // SAFETY: as above.
        unsafe { std::env::remove_var(name) };
    }
    // A port nobody listens on: only a proxy could answer.
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let hub = Hub::new(format!("http://{free}"), "dev1".into(), std::sync::Arc::new(NoKey), std::sync::Arc::new(Plain)).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    assert!(matches!(rt.block_on(hub.sign_in()), Err(HubError::Unreachable(_))));
    assert!(asked.recv_timeout(Duration::from_millis(300)).is_err(), "the proxy was asked");
}
