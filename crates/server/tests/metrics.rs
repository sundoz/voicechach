//! `/metrics`: счётчик HTTP, гистограмма, пул и живые сокеты.

use std::{
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

use axum::{body::Body, http::Request};
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use server::{app, config::Settings, state::AppState};
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use tower::ServiceExt;

static PREFIX: AtomicU64 = AtomicU64::new(1);

fn counter(body: &str, method: &str, route: &str, status: &str) -> f64 {
    body.lines()
        .find(|line| {
            line.starts_with("http_requests_total{")
                && line.contains(&format!("method=\"{method}\""))
                && line.contains(&format!("route=\"{route}\""))
                && line.contains(&format!("status=\"{status}\""))
        })
        .and_then(|line| line.split_whitespace().last())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.0)
}

fn gauge(body: &str, name: &str) -> f64 {
    body.lines()
        .find(|line| line.starts_with(name) && !line.starts_with('#') && !line.contains('{'))
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.0)
}

#[tokio::test]
async fn metrics_track_http_and_sockets() {
    let mut settings = Settings::load().expect("config");
    let n = PREFIX.fetch_add(1, Ordering::Relaxed);
    settings.redis.key_prefix = format!("m{}-{n}", std::process::id());
    settings.database.url = "postgres://user:pass@127.0.0.1:1/none".to_owned();
    let state = AppState::new(&settings).await.expect("state");
    let app = app::router(state, &settings.server);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn({
        let app = app.clone();
        async move {
            axum::serve(listener, app).await.unwrap();
        }
    });

    let client = reqwest::Client::new();
    let live = client
        .get(format!("http://{addr}/health/live"))
        .send()
        .await
        .unwrap();
    assert!(live.status().is_success());
    assert!(live.headers().get("x-request-id").is_some());

    let missing = client
        .get(format!("http://{addr}/no-such-metrics-route"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), reqwest::StatusCode::NOT_FOUND);

    let body = client
        .get(format!("http://{addr}/metrics"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.contains("# TYPE http_requests_total counter"),
        "{body}"
    );
    // Проверки здоровья и сам скрейп в пользовательские метрики не входят.
    assert_eq!(counter(&body, "GET", "/health/live", "200"), 0.0, "{body}");
    assert!(
        !body.contains("route=\"/health/") && !body.contains("route=\"/metrics\""),
        "{body}"
    );
    assert!(
        body.contains("http_request_duration_seconds_bucket"),
        "{body}"
    );
    assert!(
        body.lines().any(|line| {
            line.starts_with("http_requests_total{")
                && line.contains("status=\"404\"")
                && line.contains("route=\"unmatched\"")
                && !line.contains("no-such-metrics-route")
        }),
        "{body}"
    );
    assert!(body.contains("db_pool_connections"), "{body}");
    assert!(body.contains("db_pool_idle_connections"), "{body}");
    let sockets_before = gauge(&body, "websocket_connections");

    let (mut socket, _) = timeout(
        Duration::from_secs(2),
        connect_async(format!("ws://{addr}/ws")),
    )
    .await
    .expect("dial timed out")
    .expect("dial");
    let mut open = String::new();
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        open = client
            .get(format!("http://{addr}/metrics"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        if gauge(&open, "websocket_connections") >= sockets_before + 1.0 {
            break;
        }
    }
    assert!(
        gauge(&open, "websocket_connections") >= sockets_before + 1.0,
        "{open}"
    );

    socket.send(Message::Close(None)).await.unwrap();
    let _ = socket.next().await;
    drop(socket);

    let mut closed = String::new();
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        closed = client
            .get(format!("http://{addr}/metrics"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        if gauge(&closed, "websocket_connections") <= sockets_before {
            break;
        }
    }
    assert!(
        gauge(&closed, "websocket_connections") <= sockets_before,
        "{closed}"
    );

    // Ответ не кэшируется: каждый скрейп должен видеть свежие значения.
    let headers = client
        .get(format!("http://{addr}/metrics"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        headers
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );

    // Роутер через oneshot тоже отдаёт текст, а не JSON.
    let res = app
        .oneshot(Request::get("/metrics").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(res.status().is_success());
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    assert!(bytes.windows(6).any(|w| w == b"# TYPE"));

    server.abort();
}
