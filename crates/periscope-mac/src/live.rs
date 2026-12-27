use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use periscope_core::wire::{InputEvent, LiveMessage};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

use crate::api::{HubError, check};
use crate::hub::{Address, Drive, Hub, Signin};
use crate::route::Conn;
use crate::runtime;

const CONNECT: Duration = Duration::from_secs(10);
const PING_EVERY: Duration = Duration::from_secs(2);
/// No answer to a ping this long means the link is dead, even when the system still holds the socket.
const PONG_WITHIN: Duration = Duration::from_secs(10);
const RETRY_FIRST: Duration = Duration::from_millis(500);
/// derive: the hub and the app each time the sign-in from their own side of one request
const CLOCK_SLACK: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(10);
/// derive: a renewal is two requests and a dial, well inside this on a good link; only a slow one dims the window
const RENEW_QUIET: Duration = Duration::from_secs(1);
/// A frame is one JPEG of a viewport.
const MESSAGE_MAX: usize = 32 << 20;
/// Input waiting for the socket. When it is full the newest is dropped: late clicks land on another page.
const INPUT_QUEUE: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Enum)]
pub enum LiveInput {
    /// A press and release at a point of the frame, in the frame's own pixels.
    Click { x: f64, y: f64 },
    Move { x: f64, y: f64 },
    Down { x: f64, y: f64 },
    Up { x: f64, y: f64 },
    Scroll { x: f64, y: f64, dx: f64, dy: f64 },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum Link {
    Connecting,
    Live,
    /// The connection broke; another try follows.
    Lost,
    /// No further try: the tab closed, or the hub refused.
    Ended { why: String },
}

/// The link's quality as measured, not guessed.
#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct Health {
    pub round_trip_ms: u32,
    /// From the last click, key or text sent to the next frame that arrived, whatever that frame shows.
    pub input_to_frame_ms: Option<u32>,
    /// Frames that arrived in the last whole second. A page that does not move sends none.
    pub frames_per_second: u32,
}

/// Called on a background thread.
#[uniffi::export(with_foreign)]
pub trait LiveObserver: Send + Sync {
    /// One JPEG.
    fn frame(&self, jpeg: Vec<u8>);
    fn link(&self, link: Link);
    fn drive(&self, state: Drive);
    /// The page is somewhere else now. All parts are empty when the hub could not tell where.
    fn moved(&self, address: Address);
    fn health(&self, health: Health);
    /// The hub did not deliver an input event.
    fn refused(&self, reason: String);
}

#[derive(uniffi::Object)]
pub struct LiveTab {
    /// Present only while the socket is up, so nothing typed into a broken link is delivered later.
    input: Arc<Mutex<Option<mpsc::Sender<InputEvent>>>>,
    task: AbortHandle,
}

impl LiveTab {
    pub(crate) fn open(hub: Arc<Hub>, id: String, observer: Arc<dyn LiveObserver>) -> Arc<Self> {
        let input = Arc::new(Mutex::new(None));
        let task = runtime()
            .spawn(run(hub, id, observer, input.clone()))
            .abort_handle();
        Arc::new(LiveTab { input, task })
    }

    fn put(&self, ev: InputEvent) -> bool {
        self.input
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|tx| tx.try_send(ev).is_ok())
    }
}

#[uniffi::export]
impl Hub {
    /// Opens the live view of a tab. It reconnects on its own until `close` or the tab is gone.
    pub fn watch(self: Arc<Self>, id: String, observer: Arc<dyn LiveObserver>) -> Arc<LiveTab> {
        LiveTab::open(self, id, observer)
    }
}

#[uniffi::export]
impl LiveTab {
    /// False when the event was not queued because the link is down or behind.
    pub fn pointer(&self, input: LiveInput) -> bool {
        self.put(match input {
            LiveInput::Click { x, y } => InputEvent::pointer("click", x, y),
            LiveInput::Move { x, y } => InputEvent::pointer("move", x, y),
            LiveInput::Down { x, y } => InputEvent::pointer("down", x, y),
            LiveInput::Up { x, y } => InputEvent::pointer("up", x, y),
            LiveInput::Scroll { x, y, dx, dy } => InputEvent::scroll(x, y, dx, dy),
        })
    }

    /// A key or a chord by name: `Enter`, `Control+a`.
    pub fn key(&self, name: String) -> bool {
        self.put(InputEvent::key(&name))
    }

    /// Text as the Mac composed it.
    pub fn text(&self, text: String) -> bool {
        self.put(InputEvent::text(&text))
    }

    pub fn close(&self) {
        self.task.abort();
        *self.input.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl Drop for LiveTab {
    fn drop(&mut self) {
        self.task.abort();
    }
}

type InputSlot = Arc<Mutex<Option<mpsc::Sender<InputEvent>>>>;
type Socket = WebSocketStream<Conn>;

async fn run(hub: Arc<Hub>, id: String, seen: Arc<dyn LiveObserver>, slot: InputSlot) {
    let mut wait = RETRY_FIRST;
    // Set after a planned renewal, which the window is told about only when it takes long.
    let mut renewing = false;
    loop {
        let quiet = std::mem::take(&mut renewing);
        if !quiet {
            seen.link(Link::Connecting);
        }
        let up = Instant::now();
        let end = connect(&hub, &id, &*seen, &slot, quiet).await;
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = None;
        match end {
            End::Stop(why) => {
                seen.link(Link::Ended { why });
                return;
            }
            // A hub that ends sign-ins as they are made gets the same wait as a broken one.
            End::Renew if up.elapsed() > RETRY_FIRST => renewing = true,
            End::Renew | End::Lost => {
                seen.link(Link::Lost);
                if up.elapsed() > RETRY_MAX {
                    wait = RETRY_FIRST;
                }
                tokio::time::sleep(wait).await;
                wait = (wait * 2).min(RETRY_MAX);
            }
        }
    }
}

/// Why a connection is over.
enum End {
    /// Trying again cannot help.
    Stop(String),
    /// The hub closed it because its sign-in ran out; sign in again at once.
    Renew,
    Lost,
}

/// A signed-in socket to the tab's live view, or why there is none.
async fn dial(hub: &Hub, id: &str) -> Result<(Socket, Signin), End> {
    let signin = match hub.signin().await {
        Ok(s) => s,
        Err(HubError::Unreachable(_) | HubError::Failed(_) | HubError::Busy) => return Err(End::Lost),
        Err(e) => return Err(End::Stop(e.to_string())),
    };
    let mut url = hub.url(&["sessions", id, "live"]);
    let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
    url.set_scheme(scheme).expect("http and ws are both special schemes");
    let Ok(mut req) = url.as_str().into_client_request() else {
        return Err(End::Lost);
    };
    let Ok(mut bearer) = HeaderValue::from_str(&format!("Bearer {}", signin.token)) else {
        return Err(End::Lost);
    };
    bearer.set_sensitive(true);
    req.headers_mut().insert(header::AUTHORIZATION, bearer);
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MESSAGE_MAX))
        .max_frame_size(Some(MESSAGE_MAX));
    let Ok(conn) = hub.net.dial().await else {
        return Err(End::Lost);
    };
    let upgrade = client_async_with_config(req, conn, Some(limits));
    match tokio::time::timeout(CONNECT, upgrade).await {
        Ok(Ok((ws, _))) => Ok((ws, signin)),
        Ok(Err(WsError::Http(r))) => {
            Err(match check(r.status().as_u16()) {
                // The next sign-in says whether the key is still good.
                Err(HubError::Unreachable(_) | HubError::Failed(_) | HubError::Refused) | Ok(()) => End::Lost,
                Err(e) => End::Stop(e.to_string()),
            })
        }
        _ => Err(End::Lost),
    }
}

/// One connection, until it ends.
async fn connect(
    hub: &Hub,
    id: &str,
    seen: &dyn LiveObserver,
    slot: &InputSlot,
    renewing: bool,
) -> End {
    let setup = dial(hub, id);
    tokio::pin!(setup);
    let set = tokio::select! {
        r = &mut setup => r,
        // The old picture is still on the screen: it is not called live while a renewal drags.
        _ = tokio::time::sleep(RENEW_QUIET), if renewing => {
            seen.link(Link::Connecting);
            setup.await
        }
    };
    let (mut ws, signin) = match set {
        Ok(up) => up,
        Err(end) => return end,
    };
    let (tx, mut input) = mpsc::channel(INPUT_QUEUE);
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    seen.link(Link::Live);

    let mut tick = tokio::time::interval(PING_EVERY);
    let mut pinged: Option<Instant> = None;
    let mut acted: Option<Instant> = None;
    let mut input_to_frame_ms = None;
    let mut frames = Rate::new(Instant::now());
    loop {
        tokio::select! {
            m = ws.next() => match m {
                Some(Ok(Message::Binary(jpeg))) => {
                    if let Some(t) = acted.take() {
                        input_to_frame_ms = Some(millis(t));
                    }
                    frames.add(Instant::now());
                    seen.frame(jpeg.to_vec());
                }
                Some(Ok(Message::Text(t))) => match LiveMessage::parse(&t) {
                    LiveMessage::State { state, .. } => {
                        let state = Drive::from(state);
                        seen.drive(state);
                        if state == Drive::Closed {
                            return End::Stop("This tab was closed.".into());
                        }
                    }
                    LiveMessage::Rejected(why) => seen.refused(why),
                    LiveMessage::Url(url) => seen.moved(Address::of(&url)),
                    LiveMessage::Other => {}
                },
                Some(Ok(Message::Pong(_))) => if let Some(t) = pinged.take() {
                    seen.health(Health {
                        round_trip_ms: millis(t),
                        input_to_frame_ms,
                        frames_per_second: frames.last_second(Instant::now()),
                    });
                },
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return closed(signin.until),
                Some(Ok(_)) => {}
            },
            ev = input.recv() => {
                let Some(ev) = ev else { return End::Lost };
                let Ok(text) = serde_json::to_string(&ev) else { return End::Lost };
                // A move or a scroll comes many times a second and would hide how long a click takes.
                if !matches!(ev.kind.as_str(), "move" | "scroll") {
                    acted = Some(Instant::now());
                }
                if ws.send(Message::text(text)).await.is_err() {
                    return closed(signin.until);
                }
            }
            _ = tick.tick() => match pinged {
                Some(t) if t.elapsed() > PONG_WITHIN => return End::Lost,
                Some(_) => {}
                None => {
                    pinged = Some(Instant::now());
                    if ws.send(Message::Ping(Default::default())).await.is_err() {
                        return closed(signin.until);
                    }
                }
            },
        }
    }
}

/// What a socket the hub closed means: its sign-in ran out, or the link broke.
fn closed(until: tokio::time::Instant) -> End {
    if tokio::time::Instant::now() + CLOCK_SLACK >= until {
        End::Renew
    } else {
        End::Lost
    }
}

/// Frames of the current second and of the one before it.
struct Rate {
    from: Instant,
    now: u32,
    before: u32,
}

impl Rate {
    fn new(at: Instant) -> Self {
        Rate { from: at, now: 0, before: 0 }
    }

    fn turn(&mut self, at: Instant) {
        let past = at.duration_since(self.from).as_secs();
        if past > 0 {
            self.before = if past == 1 { self.now } else { 0 };
            self.now = 0;
            self.from += Duration::from_secs(past);
        }
    }

    fn add(&mut self, at: Instant) {
        self.turn(at);
        self.now += 1;
    }

    fn last_second(&mut self, at: Instant) -> u32 {
        self.turn(at);
        self.before
    }
}

fn millis(since: Instant) -> u32 {
    since.elapsed().as_millis().try_into().unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_counted_by_the_whole_second() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut r = Rate::new(start);
        for ms in [0, 300, 999, 1000, 1500] {
            r.add(at(ms));
        }
        assert_eq!(r.last_second(at(1900)), 3);
        assert_eq!(r.last_second(at(2100)), 2);
        assert_eq!(r.last_second(at(9000)), 0, "a page that stands still");
    }
}
