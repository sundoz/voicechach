//! Token bucket в Redis: всплеск кончается отказом, пополнение снова пускает.

mod common;

use std::time::Duration;

use axum::http::StatusCode;
use serde_json::json;
use sqlx::PgPool;

use common::{post, register, send};

#[sqlx::test(migrations = "../../migrations")]
async fn message_bucket_refills(pool: PgPool) {
    let mut settings = common::test_settings();
    settings.rate_limit.messages_burst = 1;
    settings.rate_limit.messages_per_minute = 60;
    let app = common::app_with(pool, settings).await;

    let alice = register(&app, "alice").await;
    let token = alice.body["access_token"].as_str().unwrap();
    let guild = send(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Лимит"})),
        Some(token),
    )
    .await;
    let guild_id = guild.body["id"].as_str().unwrap();
    let channel_id = send(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/channels"),
        None,
        Some(token),
    )
    .await
    .body[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let path = format!("/channels/{channel_id}/messages");

    let first = send(
        &app,
        "POST",
        &path,
        Some(json!({"content": "раз"})),
        Some(token),
    )
    .await;
    assert_eq!(first.status, StatusCode::CREATED, "{}", first.body);
    let blocked = send(
        &app,
        "POST",
        &path,
        Some(json!({"content": "два"})),
        Some(token),
    )
    .await;
    assert_eq!(
        blocked.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        blocked.body
    );
    assert_eq!(blocked.body["error"]["code"], "rate_limited");

    tokio::time::sleep(Duration::from_millis(1100)).await;
    let again = send(
        &app,
        "POST",
        &path,
        Some(json!({"content": "три"})),
        Some(token),
    )
    .await;
    assert_eq!(again.status, StatusCode::CREATED, "{}", again.body);
}

#[sqlx::test(migrations = "../../migrations")]
async fn auth_bucket_rejects_the_third_attempt(pool: PgPool) {
    let mut settings = common::test_settings();
    settings.rate_limit.auth_burst = 2;
    settings.rate_limit.auth_per_minute = 1;
    let app = common::app_with(pool, settings).await;

    register(&app, "alice").await;
    let login = json!({
        "login": "alice",
        "password": "correct horse battery", // example
    });
    let second = post(&app, "/auth/login", login.clone()).await;
    assert_eq!(second.status, StatusCode::OK, "{}", second.body);
    let third = post(&app, "/auth/login", login).await;
    assert_eq!(
        third.status,
        StatusCode::TOO_MANY_REQUESTS,
        "{}",
        third.body
    );
    assert_eq!(third.body["error"]["code"], "rate_limited");
}
