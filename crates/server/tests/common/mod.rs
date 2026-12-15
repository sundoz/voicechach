#![allow(dead_code)] // каждый тестовый файл использует свою часть хелперов

use std::sync::atomic::{AtomicU64, Ordering};

use axum::{
    Router,
    body::Body,
    http::{HeaderMap, Request, StatusCode, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use server::{app, config::Settings, state::AppState};
use sha1::Sha1;
use sqlx::PgPool;
use tower::ServiceExt;

static PREFIX: AtomicU64 = AtomicU64::new(1);

/// Свой префикс ключей, чтобы параллельные тесты не делили один канал Redis.
pub fn test_settings() -> Settings {
    let mut settings = Settings::load().expect("config");
    let n = PREFIX.fetch_add(1, Ordering::Relaxed);
    settings.redis.key_prefix = format!("t{}-{n}", std::process::id());
    settings
}

pub async fn app(pool: PgPool) -> Router {
    app_with(pool, test_settings()).await
}

pub async fn app_with(pool: PgPool, settings: Settings) -> Router {
    let state = AppState::with_pool(pool, &settings).await.expect("state");
    app::router(state, &settings.server)
}

pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

/// Временные TURN-данные нельзя отдавать из кэша.
pub fn assert_no_store(response: &Response) {
    assert_eq!(
        response
            .headers
            .get(header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-store"),
        "{:?}",
        response.headers
    );
}

/// Имя — `срок:id`, подпись — HMAC-SHA1 этого имени общим секретом.
pub fn assert_turn_credential(turn: &Value, user_id: &str, secret: &str) {
    assert!(turn.get("secret").is_none(), "{turn}");
    let username = turn["username"]
        .as_str()
        .unwrap_or_else(|| panic!("{turn}"));
    let (expiry, id) = username
        .split_once(':')
        .unwrap_or_else(|| panic!("{username}"));
    assert_eq!(id, user_id);
    let expiry: i64 = expiry.parse().unwrap_or_else(|_| panic!("{username}"));
    let skew = expiry - chrono::Utc::now().timestamp() - 3600;
    assert!(skew.abs() <= 30, "expiry offset {skew} for {username}");
    let signature = STANDARD
        .decode(
            turn["credential"]
                .as_str()
                .unwrap_or_else(|| panic!("{turn}")),
        )
        .unwrap_or_else(|_| panic!("{turn}"));
    let mut mac = Hmac::<Sha1>::new_from_slice(secret.as_bytes()).expect("hmac key");
    mac.update(username.as_bytes());
    mac.verify_slice(&signature)
        .unwrap_or_else(|_| panic!("credential does not match {username}"));
}

pub async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> Response {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let req = match body {
        Some(body) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();

    // Router — это Service; clone дешёвый, oneshot выполняет один запрос.
    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    Response {
        status,
        headers,
        body,
    }
}

pub async fn post(app: &Router, uri: &str, body: Value) -> Response {
    send(app, "POST", uri, Some(body), None).await
}

pub async fn register(app: &Router, username: &str) -> Response {
    let res = post(
        app,
        "/auth/register",
        json!({
            "username": username,
            "email": format!("{username}@example.com"),
            "password": "correct horse battery",
        }),
    )
    .await;
    assert_eq!(res.status, StatusCode::CREATED, "{}", res.body);
    res
}
