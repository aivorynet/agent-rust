use aivory_monitor::{capture, transport::Connection, Config};
use futures_util::{SinkExt, StreamExt};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};

/// An address where nothing listens.
async fn free_address() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().to_string()
}

fn event(message: &str, config: &Config) -> aivory_monitor::ExceptionCapture {
    let error = std::io::Error::new(std::io::ErrorKind::Other, message.to_string());
    capture::capture_error(&error, config)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn event_from_an_outage_arrives_later_without_secrets() {
    let address = free_address().await;
    let config = Config::new("key").backend_url(format!("ws://{address}"));
    let connection = Connection::new();
    connection.connect(&config).await;

    let mut exc = event("login failed: password=hunter2", &config);
    exc.context.insert("apiKey".to_string(), serde_json::json!("hunter2"));
    exc.context.insert("db".to_string(), serde_json::json!({"url": "postgres://u:hunter2@host/db"}));
    connection.send_exception(exc);
    tokio::time::sleep(Duration::from_millis(300)).await;

    let listener = TcpListener::bind(&address).await.unwrap();
    let received = tokio::time::timeout(Duration::from_secs(20), async {
        let mut ws = accept_async(listener.accept().await.unwrap().0).await.unwrap();
        ws.next().await.unwrap().unwrap(); // register
        ws.send(Message::Text(r#"{"type":"registered","payload":{}}"#.to_string())).await.unwrap();
        ws.next().await.unwrap().unwrap().into_text().unwrap()
    })
    .await
    .expect("no event after the outage");

    assert!(received.contains("login failed"), "{received}");
    assert!(received.contains("[hidden]"), "{received}");
    assert!(!received.contains("hunter2"), "{received}");
    assert!(connection.flush(Duration::from_secs(1)));
    connection.disconnect().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flush_with_a_dead_backend_returns_false_in_time() {
    let config = Config::new("key").backend_url(format!("ws://{}", free_address().await));
    let connection = Connection::new();
    connection.connect(&config).await;
    connection.send_exception(event("lost", &config));

    let start = Instant::now();
    assert!(!connection.flush(Duration::from_millis(500)));
    assert!(start.elapsed() < Duration::from_secs(2));
    connection.disconnect().await;
}
