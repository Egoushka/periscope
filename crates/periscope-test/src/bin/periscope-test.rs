//! `periscope-test` command line: `serve` exposes the library as JSON-line RPC over stdio; `run`, `bench`
//! and `trace` are the test runner (see `../runner_cli.rs`).

#[path = "../runner_cli.rs"]
mod runner;

use std::sync::Arc;

use periscope_test::procgroup;
use periscope_test::rpc::Server;
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc::unbounded_channel;

async fn serve() -> i32 {
    let server = Arc::new(Server::new());
    let mut events = server.take_events().expect("a fresh server has an event stream");
    let (tx, mut rx) = unbounded_channel::<Value>();

    {
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(ev) = events.recv().await {
                if tx.send(ev).is_err() {
                    break;
                }
            }
        });
    }

    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut out = tokio::io::stdout();
    let termination = procgroup::wait_for_termination();
    tokio::pin!(termination);
    loop {
        tokio::select! {
            code = &mut termination => {
                // The worker's process group receives SIGTERM first: close the browser before the
                // runner escalates to SIGKILL for whatever remains.
                server.shutdown().await;
                return code;
            }
            line = lines.next_line() => match line {
                Ok(Some(text)) => {
                    let text = text.trim().to_string();
                    if text.is_empty() {
                        continue;
                    }
                    let server = server.clone();
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        let reply = match serde_json::from_str::<Value>(&text) {
                            Ok(req) => server.handle(req).await,
                            Err(e) => serde_json::json!({"id": Value::Null, "error": {"kind": "invalid", "message": format!("bad message: {e}")}}),
                        };
                        let _ = tx.send(reply);
                    });
                }
                Ok(None) => {
                    server.shutdown().await;
                    return 0;
                }
                Err(_) => {
                    server.shutdown().await;
                    return 1;
                }
            },
            msg = rx.recv() => match msg {
                Some(msg) => {
                    let mut line = msg.to_string();
                    line.push('\n');
                    if out.write_all(line.as_bytes()).await.is_err() {
                        server.shutdown().await;
                        return 0;
                    }
                    let _ = out.flush().await;
                }
                None => {
                    server.shutdown().await;
                    return 0;
                }
            }
        }
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let code = match args.first().map(String::as_str) {
        Some("serve") => serve().await,
        _ => runner::main(args).await,
    };
    std::process::exit(code);
}
