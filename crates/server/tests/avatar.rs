//! Картинка профиля: только свои изображения, ссылка в сообщениях — текущая.

mod common;

use axum::http::StatusCode;
use common::{register, send};
use serde_json::{Value, json};
use server::config::StorageSettings;
use sqlx::PgPool;

/// 1×1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63, 0xf8, 0xcf, 0xc0, 0x00,
    0x00, 0x00, 0x03, 0x00, 0x01, 0x00, 0x05, 0xfe, 0x02, 0xfe, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn object_path(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

fn token(res: &common::Response) -> String {
    res.body["access_token"].as_str().unwrap().to_owned()
}

async fn authed(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> common::Response {
    send(app, method, uri, body, Some(token)).await
}

fn garage_settings() -> server::config::Settings {
    let mut settings = common::test_settings();
    settings.storage = Some(StorageSettings {
        endpoint: "http://127.0.0.1:9000".into(),
        internal_endpoint: None,
        bucket: "voicechach".into(),
        region: "us-east-1".into(),
        access_key: "voicechach".into(),
        secret_key: "voicechachexample-secret-key-0123456789".into(), // example
    });
    settings
}

#[sqlx::test(migrations = "../../migrations")]
async fn avatar_is_rejected_without_storage_and_for_a_bad_file(pool: PgPool) {
    let app = common::app(pool).await;
    let alice = register(&app, "alice").await;
    assert!(alice.body["user"]["avatar_url"].is_null());
    let token = token(&alice);

    let missing = authed(
        &app,
        "POST",
        "/users/@me/avatar",
        Some(json!({"content_type": "image/png", "size_bytes": PNG.len()})),
        &token,
    )
    .await;
    assert_eq!(
        missing.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        missing.body
    );

    let cleared = authed(&app, "DELETE", "/users/@me/avatar", None, &token).await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
    assert!(cleared.body["avatar_url"].is_null());
}

#[sqlx::test(migrations = "../../migrations")]
async fn avatar_shows_on_messages_and_replaces_the_previous_object(pool: PgPool) {
    let app = common::app_with(pool, garage_settings()).await;
    let alice = register(&app, "alice").await;
    let bob_token = token(&register(&app, "bob").await);
    let alice_token = token(&alice);

    let text = authed(
        &app,
        "POST",
        "/users/@me/avatar",
        Some(json!({"content_type": "text/plain", "size_bytes": 4})),
        &alice_token,
    )
    .await;
    assert_eq!(text.status, StatusCode::BAD_REQUEST, "{}", text.body);

    let huge = authed(
        &app,
        "POST",
        "/users/@me/avatar",
        Some(json!({"content_type": "image/png", "size_bytes": 2 * 1024 * 1024 + 1})),
        &alice_token,
    )
    .await;
    assert_eq!(huge.status, StatusCode::BAD_REQUEST, "{}", huge.body);

    let first_url = upload_avatar(&app, &alice_token, PNG).await;
    assert!(first_url.contains("avatars/"), "{first_url}");
    assert!(first_url.contains("inline"), "{first_url}");
    let client = reqwest::Client::new();
    let image = client.get(&first_url).send().await.unwrap();
    assert_eq!(image.status(), StatusCode::OK);
    assert_eq!(
        image
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("image/png")
    );
    assert_eq!(image.bytes().await.unwrap().as_ref(), PNG);

    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Дом"})),
        &alice_token,
    )
    .await;
    let guild_id = guild.body["id"].as_str().unwrap();
    let channel_id = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/channels"),
        None,
        &alice_token,
    )
    .await
    .body[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    authed(
        &app,
        "POST",
        "/guilds/join",
        Some(json!({"invite_code": guild.body["invite_code"]})),
        &bob_token,
    )
    .await;
    let sent = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "с картинкой"})),
        &alice_token,
    )
    .await;
    assert_eq!(sent.status, StatusCode::CREATED, "{}", sent.body);
    assert_eq!(
        object_path(sent.body["author_avatar_url"].as_str().unwrap()),
        object_path(&first_url)
    );

    let seen = authed(
        &app,
        "GET",
        &format!("/channels/{channel_id}/messages"),
        None,
        &bob_token,
    )
    .await;
    assert_eq!(
        object_path(
            seen.body["messages"][0]["author_avatar_url"]
                .as_str()
                .unwrap()
        ),
        object_path(&first_url)
    );

    let second = upload_avatar(&app, &alice_token, PNG).await;
    assert_ne!(second, first_url);
    let gone = client.get(&first_url).send().await.unwrap();
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    let cleared = authed(&app, "DELETE", "/users/@me/avatar", None, &alice_token).await;
    assert_eq!(cleared.status, StatusCode::OK, "{}", cleared.body);
    assert!(cleared.body["avatar_url"].is_null());
    let history = authed(
        &app,
        "GET",
        &format!("/channels/{channel_id}/messages"),
        None,
        &bob_token,
    )
    .await;
    assert!(history.body["messages"][0]["author_avatar_url"].is_null());
    let removed = client.get(&second).send().await.unwrap();
    assert_eq!(removed.status(), StatusCode::NOT_FOUND);
}

async fn upload_avatar(app: &axum::Router, token: &str, bytes: &[u8]) -> String {
    let prepared = authed(
        app,
        "POST",
        "/users/@me/avatar",
        Some(json!({"content_type": "image/png", "size_bytes": bytes.len()})),
        token,
    )
    .await;
    assert_eq!(prepared.status, StatusCode::OK, "{}", prepared.body);
    let id = prepared.body["id"].as_str().unwrap();
    let upload_url = prepared.body["upload_url"].as_str().unwrap();
    assert!(upload_url.contains("staging/avatars/"), "{upload_url}");
    let put = reqwest::Client::new()
        .put(upload_url)
        .header("content-type", "image/png")
        .body(bytes.to_vec())
        .send()
        .await
        .unwrap();
    assert!(put.status().is_success(), "{}", put.status());
    let done = authed(
        app,
        "POST",
        "/users/@me/avatar/complete",
        Some(json!({"id": id, "content_type": "image/png", "size_bytes": bytes.len()})),
        token,
    )
    .await;
    assert_eq!(done.status, StatusCode::OK, "{}", done.body);
    done.body["avatar_url"].as_str().unwrap().to_owned()
}
