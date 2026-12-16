//! Картинка профиля: только свои изображения, ссылка в сообщениях — текущая.

mod common;

use axum::http::StatusCode;
use common::{register, send};
use futures_util::StreamExt;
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

fn id_of(url: &str) -> &str {
    object_path(url).rsplit('/').next().unwrap()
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
    let app = common::app_with(pool.clone(), garage_settings()).await;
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
    assert_ne!(object_path(&second), object_path(&first_url));
    // Старая ссылка жива, пока не истечёт час. Объект не стирается в тот же запрос.
    let still = client.get(&first_url).send().await.unwrap();
    assert_eq!(still.status(), StatusCode::OK);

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
    let kept = client.get(&second).send().await.unwrap();
    assert_eq!(kept.status(), StatusCode::OK);

    // Повтор complete после снятия не возвращает уже снятый ключ.
    let again = authed(
        &app,
        "POST",
        "/users/@me/avatar/complete",
        Some(json!({
            "id": id_of(&second),
            "content_type": "image/png",
            "size_bytes": PNG.len(),
        })),
        &alice_token,
    )
    .await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert!(again.body["avatar_url"].is_null());

    sqlx::query("UPDATE retired_avatars SET delete_after = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    let _ = authed(
        &app,
        "POST",
        "/users/@me/avatar",
        Some(json!({"content_type": "image/png", "size_bytes": PNG.len()})),
        &alice_token,
    )
    .await;
    let purged = client.get(&first_url).send().await.unwrap();
    assert_eq!(purged.status(), StatusCode::NOT_FOUND);
    let purged_second = client.get(&second).send().await.unwrap();
    assert_eq!(purged_second.status(), StatusCode::NOT_FOUND);
}

#[sqlx::test(migrations = "../../migrations")]
async fn the_newer_avatar_wins_and_the_ninth_upload_is_rejected(pool: PgPool) {
    let app = common::app_with(pool, garage_settings()).await;
    let token = token(&register(&app, "nina").await);
    let (older_id, older_url) = prepare_avatar_async(&app, &token).await;
    put_png(&older_url).await;
    let (newer_id, newer_url) = prepare_avatar_async(&app, &token).await;
    put_png(&newer_url).await;
    assert!(newer_id > older_id, "{older_id} {newer_id}");

    let (first, second) = tokio::join!(
        complete_avatar(&app, &token, &older_id),
        complete_avatar(&app, &token, &newer_id),
    );
    assert_eq!(first.status, StatusCode::OK, "{}", first.body);
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
    let me = authed(&app, "GET", "/users/@me", None, &token).await;
    let profile = me.body["avatar_url"].as_str().unwrap();
    assert!(profile.contains(&newer_id), "{profile}");

    for _ in 0..8 {
        let prepared = authed(
            &app,
            "POST",
            "/users/@me/avatar",
            Some(json!({"content_type": "image/png", "size_bytes": PNG.len()})),
            &token,
        )
        .await;
        assert_eq!(prepared.status, StatusCode::OK, "{}", prepared.body);
    }
    let extra = authed(
        &app,
        "POST",
        "/users/@me/avatar",
        Some(json!({"content_type": "image/png", "size_bytes": PNG.len()})),
        &token,
    )
    .await;
    assert_eq!(extra.status, StatusCode::BAD_REQUEST, "{}", extra.body);
    assert_eq!(
        extra.body["error"]["message"],
        "too many unfinished uploads"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn an_avatar_change_reaches_another_socket(pool: PgPool) {
    use std::time::Duration;

    use futures_util::SinkExt;
    use tokio::net::TcpListener;

    let app = common::app_with(pool, garage_settings()).await;
    let alice_token = token(&register(&app, "alice").await);
    let bob_token = token(&register(&app, "bob").await);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn({
        let app = app.clone();
        async move {
            axum::serve(listener, app).await.unwrap();
        }
    });
    let url = format!("ws://{addr}/ws");
    let (mut bob, _) = tokio_tungstenite::connect_async(&url).await.unwrap();
    bob.send(tokio_tungstenite::tungstenite::Message::Text(
        json!({"op":"identify","token":bob_token})
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let ready = next_text(&mut bob).await;
    assert_eq!(ready["op"], "ready");

    let avatar = upload_avatar(&app, &alice_token, PNG).await;
    let frame = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let frame = next_text(&mut bob).await;
            if frame["event"] == "AVATAR_UPDATE" {
                return frame;
            }
        }
    })
    .await
    .expect("avatar event");
    assert_eq!(frame["op"], "dispatch");
    assert_eq!(
        object_path(frame["data"]["avatar_url"].as_str().unwrap()),
        object_path(&avatar)
    );
    server.abort();
}

async fn next_text(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> serde_json::Value {
    let message = socket.next().await.unwrap().unwrap();
    let tokio_tungstenite::tungstenite::Message::Text(text) = message else {
        panic!("expected text");
    };
    serde_json::from_str(&text).unwrap()
}

async fn prepare_avatar_async(app: &axum::Router, token: &str) -> (String, String) {
    let prepared = authed(
        app,
        "POST",
        "/users/@me/avatar",
        Some(json!({"content_type": "image/png", "size_bytes": PNG.len()})),
        token,
    )
    .await;
    assert_eq!(prepared.status, StatusCode::OK, "{}", prepared.body);
    (
        prepared.body["id"].as_str().unwrap().to_owned(),
        prepared.body["upload_url"].as_str().unwrap().to_owned(),
    )
}

async fn put_png(upload_url: &str) {
    let put = reqwest::Client::new()
        .put(upload_url)
        .header("content-type", "image/png")
        .body(PNG.to_vec())
        .send()
        .await
        .unwrap();
    assert!(put.status().is_success(), "{}", put.status());
}

async fn complete_avatar(app: &axum::Router, token: &str, id: &str) -> common::Response {
    authed(
        app,
        "POST",
        "/users/@me/avatar/complete",
        Some(json!({"id": id, "content_type": "image/png", "size_bytes": PNG.len()})),
        token,
    )
    .await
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
