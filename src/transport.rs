//! WebSocket transport to AIVory backend.

use crate::capture::ExceptionCapture;
use crate::config::Config;
use crate::scrub;
use futures_util::{Sink, SinkExt, StreamExt};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_tungstenite::{connect_async, tungstenite::Message as WsMessage};

/// Messages that wait for the connection. The oldest goes first.
const MAX_PENDING: usize = 100;

/// Result of a single connection attempt.
enum ConnectResult {
    /// Server closed, network error, etc. - should reconnect. True if the backend accepted the agent.
    Disconnected(bool),
    /// Authentication failed or shutdown - should NOT reconnect.
    Stop,
}

#[derive(Default)]
struct Shared {
    /// Queued messages with a sequence number, oldest first.
    pending: Mutex<(u64, VecDeque<(u64, String)>)>,
    wake: Notify,
    stop: Notify,
    stopped: AtomicBool,
    connected: AtomicBool,
}

impl Shared {
    fn push(&self, json: String) {
        {
            let mut pending = self.pending.lock();
            pending.0 += 1;
            let seq = pending.0;
            if pending.1.len() >= MAX_PENDING {
                pending.1.pop_front();
            }
            pending.1.push_back((seq, json));
        }
        self.wake.notify_one();
    }

    fn halt(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.stop.notify_one();
    }

    /// Sends the queue. A message leaves the queue only after it was sent.
    async fn drain<S: Sink<WsMessage> + Unpin>(&self, write: &mut S) -> bool {
        loop {
            let next = self.pending.lock().1.front().cloned();
            let Some((seq, json)) = next else { return true };
            let sent = tokio::time::timeout(Duration::from_secs(10), write.send(WsMessage::Text(json))).await;
            if !matches!(sent, Ok(Ok(()))) {
                return false;
            }
            let mut pending = self.pending.lock();
            if pending.1.front().map(|m| m.0) == Some(seq) {
                pending.1.pop_front();
            }
        }
    }
}

/// WebSocket connection to the AIVory backend.
pub struct Connection {
    shared: Arc<Shared>,
}

#[derive(Serialize)]
struct OutgoingMessage<T: Serialize> {
    #[serde(rename = "type")]
    msg_type: String,
    payload: T,
    timestamp: i64,
}

#[derive(Deserialize)]
struct IncomingMessage {
    #[serde(rename = "type")]
    msg_type: String,
    #[serde(default)]
    payload: serde_json::Value,
}

fn envelope<T: Serialize>(msg_type: &str, payload: T) -> serde_json::Result<String> {
    serde_json::to_string(&OutgoingMessage {
        msg_type: msg_type.to_string(),
        payload,
        timestamp: chrono::Utc::now().timestamp_millis(),
    })
}

impl Connection {
    /// Creates a new connection.
    pub fn new() -> Self {
        Connection {
            shared: Arc::new(Shared::default()),
        }
    }

    /// Connects to the backend. The connection runs as a task of the current tokio runtime.
    pub async fn connect(&self, config: &Config) {
        let url = match url::Url::parse(&config.backend_url) {
            Ok(u) => u,
            Err(e) => {
                eprintln!("[AIVory Monitor] Invalid backend URL: {}", e);
                return;
            }
        };

        let config = config.clone();
        let shared = self.shared.clone();

        tokio::spawn(async move {
            let mut reconnect_attempts: u32 = 0;

            // No limit: an agent that gives up during an outage stays silent until the next restart.
            while !shared.stopped.load(Ordering::SeqCst) {
                let result = tokio::select! {
                    r = Self::connect_once(&url, &config, &shared) => r,
                    _ = shared.stop.notified() => break,
                };
                shared.connected.store(false, Ordering::SeqCst);

                match result {
                    Ok(ConnectResult::Stop) => {
                        shared.halt();
                        break;
                    }
                    Ok(ConnectResult::Disconnected(true)) => reconnect_attempts = 0,
                    Ok(ConnectResult::Disconnected(false)) => {}
                    Err(e) => {
                        if config.debug {
                            eprintln!("[AIVory Monitor] Connection error: {}", e);
                        }
                    }
                }

                reconnect_attempts = reconnect_attempts.saturating_add(1);
                let delay = Duration::from_secs((1u64 << (reconnect_attempts - 1).min(6)).min(60));
                if config.debug {
                    eprintln!(
                        "[AIVory Monitor] Reconnecting in {:?} (attempt {})",
                        delay, reconnect_attempts
                    );
                }
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = shared.stop.notified() => break,
                }
            }
        });
    }

    async fn connect_once(
        url: &url::Url,
        config: &Config,
        shared: &Shared,
    ) -> Result<ConnectResult, Box<dyn std::error::Error + Send + Sync>> {
        if config.debug {
            println!("[AIVory Monitor] Connecting to {}", url);
        }

        let (ws_stream, _) = connect_async(url.as_str()).await?;
        let (mut write, mut read) = ws_stream.split();

        if config.debug {
            println!("[AIVory Monitor] WebSocket connected");
        }

        // Send registration
        let register = envelope(
            "register",
            serde_json::json!({
                "api_key": config.api_key,
                "agent_id": config.agent_id,
                "hostname": config.hostname,
                "environment": config.environment,
                "agent_version": env!("CARGO_PKG_VERSION"),
                "runtime": "rust",
                "runtime_version": env!("CARGO_PKG_VERSION"),
                "platform": std::env::consts::OS,
                "arch": std::env::consts::ARCH,
            }),
        )?;
        write.send(WsMessage::Text(register)).await?;

        let debug = config.debug;
        let mut registered = false;
        let mut heartbeat = tokio::time::interval(Duration::from_secs(30));

        loop {
            tokio::select! {
                msg = read.next() => match msg {
                    Some(Ok(WsMessage::Text(text))) => {
                        let Ok(incoming) = serde_json::from_str::<IncomingMessage>(&text) else { continue };
                        if debug {
                            println!("[AIVory Monitor] Received: {}", incoming.msg_type);
                        }

                        match incoming.msg_type.as_str() {
                            "registered" => {
                                registered = true;
                                shared.connected.store(true, Ordering::SeqCst);
                                if debug {
                                    println!("[AIVory Monitor] Agent registered");
                                }
                                if !shared.drain(&mut write).await {
                                    break;
                                }
                            }
                            "heartbeat_ack" => {}
                            "error" => {
                                let code = incoming.payload.get("code")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("unknown");
                                let message = incoming.payload.get("message")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("Unknown error");
                                eprintln!("[AIVory Monitor] Backend error: {} - {}", code, message);

                                if code == "auth_error" || code == "invalid_api_key" {
                                    eprintln!("[AIVory Monitor] Authentication failed, stopping reconnect");
                                    return Ok(ConnectResult::Stop);
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None => break,
                    Some(Err(e)) => {
                        if debug {
                            eprintln!("[AIVory Monitor] WebSocket error: {}", e);
                        }
                        break;
                    }
                    Some(Ok(_)) => {}
                },
                _ = shared.wake.notified(), if registered => {
                    if !shared.drain(&mut write).await {
                        break;
                    }
                }
                _ = heartbeat.tick(), if registered => {
                    let beat = envelope("heartbeat", serde_json::json!({
                        "timestamp": chrono::Utc::now().timestamp_millis()
                    }))?;
                    if write.send(WsMessage::Text(beat)).await.is_err() {
                        break;
                    }
                }
            }
        }

        Ok(ConnectResult::Disconnected(registered))
    }

    /// Disconnects from the backend.
    pub async fn disconnect(&self) {
        self.shared.halt();
        self.shared.connected.store(false, Ordering::SeqCst);
    }

    /// Waits until each queued message is sent. Returns false when the time is over first.
    /// It blocks the calling thread, so the connection must run on another thread.
    pub fn flush(&self, timeout: Duration) -> bool {
        let end = Instant::now() + timeout;
        loop {
            if self.shared.pending.lock().1.is_empty() {
                return true;
            }
            if self.shared.stopped.load(Ordering::SeqCst) || Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.shared.stopped.load(Ordering::SeqCst)
    }

    /// Sends an exception capture. It waits in the queue while there is no connection.
    pub fn send_exception(&self, mut capture: ExceptionCapture) {
        scrub::scrub(&mut capture);
        if let Ok(json) = envelope("exception", capture) {
            self.shared.push(json);
        }
    }

    /// Sends a breakpoint hit event.
    pub fn send_breakpoint_hit(&self, breakpoint_id: &str, agent_id: &str, data: serde_json::Value) {
        let mut payload = match scrub::scrub_value(data) {
            serde_json::Value::Object(map) => map,
            _ => serde_json::Map::new(),
        };
        payload.insert("breakpoint_id".to_string(), serde_json::Value::String(breakpoint_id.to_string()));
        payload.insert("agent_id".to_string(), serde_json::Value::String(agent_id.to_string()));

        if let Ok(json) = envelope("breakpoint_hit", serde_json::Value::Object(payload)) {
            self.shared.push(json);
        }
    }

    /// Returns true if connected and registered.
    pub fn is_connected(&self) -> bool {
        self.shared.connected.load(Ordering::SeqCst)
    }
}

impl Default for Connection {
    fn default() -> Self {
        Self::new()
    }
}
