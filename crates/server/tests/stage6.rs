//! Вложения, реакции, упоминания, непрочитанные и поиск.

mod common;

use axum::http::StatusCode;
use common::{register, send};
use serde_json::{Value, json};
use server::{config::StorageSettings, state::AppState};
use sqlx::PgPool;

fn token(res: &common::Response) -> String {
    res.body["access_token"].as_str().unwrap().to_owned()
}

fn user_id(res: &common::Response) -> String {
    res.body["user"]["id"].as_str().unwrap().to_owned()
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

async fn put_object(
    client: &reqwest::Client,
    url: &str,
    content_type: &str,
    body: &[u8],
) -> reqwest::Response {
    client
        .put(url)
        .header("content-type", content_type)
        .body(body.to_vec())
        .send()
        .await
        .unwrap()
}

fn encode_path(value: &str) -> String {
    value.bytes().fold(String::new(), |mut out, byte| {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
        out
    })
}

#[sqlx::test(migrations = "../../migrations")]
async fn rejected_storage_configuration_never_starts(pool: PgPool) {
    let base = common::test_settings();
    let mut cases = Vec::new();

    let mut ftp = base.clone();
    ftp.storage = Some(StorageSettings {
        endpoint: "ftp://files.example".into(),
        internal_endpoint: None,
        bucket: "voicechach".into(),
        region: "us-east-1".into(),
        access_key: "voicechach".into(),
        secret_key: "voicechachexample-secret-key-0123456789".into(), // example
    });
    cases.push(("storage requires an http(s) endpoint", ftp));

    let mut bucket = base.clone();
    bucket.storage = Some(StorageSettings {
        endpoint: "http://127.0.0.1:9000".into(),
        internal_endpoint: None,
        bucket: "Bad".into(),
        region: "us-east-1".into(),
        access_key: "voicechach".into(),
        secret_key: "voicechachexample-secret-key-0123456789".into(), // example
    });
    cases.push(("storage requires a bucket name", bucket));

    let mut secret = base.clone();
    secret.storage = Some(StorageSettings {
        endpoint: "http://127.0.0.1:9000".into(),
        internal_endpoint: None,
        bucket: "voicechach".into(),
        region: "us-east-1".into(),
        access_key: "voicechach".into(),
        secret_key: "short".into(),
    });
    cases.push(("storage requires a secret of at least 8 bytes", secret));

    for (needle, settings) in cases {
        match AppState::with_pool(pool.clone(), &settings).await {
            Ok(_) => panic!("started despite {needle}"),
            Err(error) => assert!(
                error.to_string().contains(needle),
                "{needle} not in {error}"
            ),
        }
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn uploads_are_disabled_without_storage(pool: PgPool) {
    let app = common::app(pool).await;
    let alice = register(&app, "alice").await;
    let token = token(&alice);
    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Тихий"})),
        &token,
    )
    .await;
    let guild_id = guild.body["id"].as_str().unwrap();
    let channel_id = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/channels"),
        None,
        &token,
    )
    .await
    .body[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let prepared = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/attachments"),
        Some(json!({
            "filename": "note.txt",
            "content_type": "text/plain",
            "size_bytes": 4,
        })),
        &token,
    )
    .await;
    assert_eq!(
        prepared.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        prepared.body
    );
    assert!(
        prepared.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("file storage is disabled"),
        "{}",
        prepared.body
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn attachment_must_be_uploaded_by_its_owner(pool: PgPool) {
    let app = common::app_with(pool, garage_settings()).await;
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let alice_token = token(&alice);
    let bob_token = token(&bob);
    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Файлы"})),
        &alice_token,
    )
    .await;
    let guild_id = guild.body["id"].as_str().unwrap();
    let invite = guild.body["invite_code"].as_str().unwrap();
    authed(
        &app,
        "POST",
        "/guilds/join",
        Some(json!({"invite_code": invite})),
        &bob_token,
    )
    .await;
    let channels = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/channels"),
        None,
        &alice_token,
    )
    .await;
    let channel_id = channels.body[0]["id"].as_str().unwrap().to_owned();
    let other = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/channels"),
        Some(json!({"name": "второй", "kind": "text"})),
        &alice_token,
    )
    .await;
    let other_id = other.body["id"].as_str().unwrap();

    let huge = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/attachments"),
        Some(json!({
            "filename": "big.bin",
            "content_type": "text/plain",
            "size_bytes": 8 * 1024 * 1024 + 1,
        })),
        &alice_token,
    )
    .await;
    assert_eq!(huge.status, StatusCode::BAD_REQUEST, "{}", huge.body);

    let weird = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/attachments"),
        Some(json!({
            "filename": "../secret.txt",
            "content_type": "text/plain",
            "size_bytes": 4,
        })),
        &alice_token,
    )
    .await;
    assert_eq!(weird.status, StatusCode::BAD_REQUEST, "{}", weird.body);

    let bytes = b"note";
    let prepared = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/attachments"),
        Some(json!({
            "filename": "note.txt",
            "content_type": "text/plain",
            "size_bytes": bytes.len(),
        })),
        &alice_token,
    )
    .await;
    assert_eq!(prepared.status, StatusCode::CREATED, "{}", prepared.body);
    let attachment_id = prepared.body["id"].as_str().unwrap().to_owned();
    let upload_url = prepared.body["upload_url"].as_str().unwrap();
    assert!(upload_url.contains("127.0.0.1:9000"), "{upload_url}");
    assert!(upload_url.contains("staging/"), "{upload_url}");

    let missing = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "", "attachment_ids": [attachment_id]})),
        &alice_token,
    )
    .await;
    assert_eq!(missing.status, StatusCode::BAD_REQUEST, "{}", missing.body);
    assert!(
        missing.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("attachment was not uploaded"),
        "{}",
        missing.body
    );

    let client = reqwest::Client::new();
    // Длина и тип входят в подпись: чужое тело S3 не примет.
    let short = put_object(&client, upload_url, "text/plain", b"no").await;
    assert!(
        !short.status().is_success(),
        "короткое тело не должно пройти подпись: {}",
        short.status()
    );
    let mismatch = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "", "attachment_ids": [attachment_id]})),
        &alice_token,
    )
    .await;
    assert_eq!(
        mismatch.status,
        StatusCode::BAD_REQUEST,
        "{}",
        mismatch.body
    );

    let wrong_type = put_object(&client, upload_url, "text/html", bytes).await;
    assert!(
        !wrong_type.status().is_success(),
        "тип вне подписи не должен пройти: {}",
        wrong_type.status()
    );

    let put = put_object(&client, upload_url, "text/plain", bytes).await;
    assert!(put.status().is_success(), "{}", put.status());

    let stolen = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "чужое", "attachment_ids": [attachment_id]})),
        &bob_token,
    )
    .await;
    assert_eq!(stolen.status, StatusCode::BAD_REQUEST, "{}", stolen.body);

    let crossed = authed(
        &app,
        "POST",
        &format!("/channels/{other_id}/messages"),
        Some(json!({"content": "", "attachment_ids": [attachment_id]})),
        &alice_token,
    )
    .await;
    assert_eq!(crossed.status, StatusCode::BAD_REQUEST, "{}", crossed.body);

    let created = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "", "attachment_ids": [attachment_id]})),
        &alice_token,
    )
    .await;
    assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
    assert_eq!(created.body["content"], "");
    assert_eq!(created.body["attachments"][0]["filename"], "note.txt");
    assert_eq!(created.body["attachments"][0]["content_type"], "text/plain");
    assert_eq!(created.body["attachments"][0]["size_bytes"], bytes.len());
    let download = created.body["attachments"][0]["url"].as_str().unwrap();
    assert!(
        download.contains("response-content-disposition=attachment"),
        "{download}"
    );
    let got = client.get(download).send().await.unwrap();
    assert!(got.status().is_success(), "{}", got.status());
    assert_eq!(
        got.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/plain")
    );
    assert_eq!(
        got.headers()
            .get(reqwest::header::CONTENT_DISPOSITION)
            .and_then(|value| value.to_str().ok()),
        Some("attachment; filename=\"note.txt\"")
    );
    assert_eq!(got.bytes().await.unwrap().as_ref(), bytes);

    // Ссылка загрузки указывает на черновик. Повторный PUT его меняет,
    // но скачивание идёт с копии и остаётся прежним.
    let _replaced = put_object(&client, upload_url, "text/plain", b"hack").await;
    let still = client.get(download).send().await.unwrap();
    assert_eq!(still.bytes().await.unwrap().as_ref(), bytes);
    assert!(
        download.contains("attachments/") && !download.contains("staging/"),
        "{download}"
    );

    let again = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "ещё", "attachment_ids": [attachment_id]})),
        &alice_token,
    )
    .await;
    assert_eq!(again.status, StatusCode::BAD_REQUEST, "{}", again.body);

    for n in 0..8 {
        let extra = authed(
            &app,
            "POST",
            &format!("/channels/{channel_id}/attachments"),
            Some(json!({
                "filename": format!("extra-{n}.txt"),
                "content_type": "text/plain",
                "size_bytes": 1,
            })),
            &alice_token,
        )
        .await;
        assert_eq!(extra.status, StatusCode::CREATED, "{n} {}", extra.body);
    }
    let overflow = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/attachments"),
        Some(json!({
            "filename": "ninth.txt",
            "content_type": "text/plain",
            "size_bytes": 1,
        })),
        &alice_token,
    )
    .await;
    assert_eq!(
        overflow.status,
        StatusCode::BAD_REQUEST,
        "{}",
        overflow.body
    );
    assert!(
        overflow.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("too many unfinished uploads"),
        "{}",
        overflow.body
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn reactions_mentions_unreads_and_search(pool: PgPool) {
    let app = common::app(pool).await;
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let alice_token = token(&alice);
    let bob_token = token(&bob);
    let alice_id = user_id(&alice);
    let bob_id = user_id(&bob);
    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Лента"})),
        &alice_token,
    )
    .await;
    let guild_id = guild.body["id"].as_str().unwrap();
    let invite = guild.body["invite_code"].as_str().unwrap();
    authed(
        &app,
        "POST",
        "/guilds/join",
        Some(json!({"invite_code": invite})),
        &bob_token,
    )
    .await;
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

    let mentioned = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "привет @BoB и @ghost, письмо a@bob.com"})),
        &alice_token,
    )
    .await;
    assert_eq!(mentioned.status, StatusCode::CREATED, "{}", mentioned.body);
    let mentions = mentioned.body["mentions"].as_array().unwrap();
    assert_eq!(mentions.len(), 1, "{}", mentioned.body);
    assert_eq!(mentions[0]["user_id"], bob_id);
    assert_eq!(mentions[0]["username"], "bob");
    let message_id = mentioned.body["id"].as_str().unwrap().to_owned();

    let edited = authed(
        &app,
        "PATCH",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        Some(json!({"content": "без упоминания"})),
        &alice_token,
    )
    .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert!(edited.body["mentions"].as_array().unwrap().is_empty());

    let first = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "раз"})),
        &bob_token,
    )
    .await;
    let second = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "два уникальная-фраза-100%"})),
        &bob_token,
    )
    .await;
    assert_eq!(second.status, StatusCode::CREATED, "{}", second.body);
    let first_id = first.body["id"].as_str().unwrap();
    let second_id = second.body["id"].as_str().unwrap();

    let unread = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/unreads"),
        None,
        &alice_token,
    )
    .await;
    assert_eq!(unread.status, StatusCode::OK, "{}", unread.body);
    assert_eq!(unread.body[0]["channel_id"], channel_id);
    assert_eq!(unread.body[0]["count"], 2);

    let own = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/unreads"),
        None,
        &bob_token,
    )
    .await;
    assert_eq!(
        own.body[0]["count"], 1,
        "у bob только чужое сообщение, не его два: {}",
        own.body
    );

    let partial = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/read"),
        Some(json!({"message_id": first_id})),
        &alice_token,
    )
    .await;
    assert_eq!(partial.status, StatusCode::NO_CONTENT, "{}", partial.body);
    let left = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/unreads"),
        None,
        &alice_token,
    )
    .await;
    assert_eq!(left.body[0]["count"], 1, "{}", left.body);

    authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/read"),
        Some(json!({"message_id": second_id})),
        &alice_token,
    )
    .await;
    let clear = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/unreads"),
        None,
        &alice_token,
    )
    .await;
    assert!(clear.body.as_array().unwrap().is_empty(), "{}", clear.body);
    authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/read"),
        Some(json!({"message_id": first_id})),
        &alice_token,
    )
    .await;
    let stayed = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/unreads"),
        None,
        &alice_token,
    )
    .await;
    assert!(
        stayed.body.as_array().unwrap().is_empty(),
        "курсор не едет назад: {}",
        stayed.body
    );

    let thumb = "👍";
    let added = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages/{second_id}/reactions"),
        Some(json!({"emoji": thumb})),
        &alice_token,
    )
    .await;
    assert_eq!(added.status, StatusCode::OK, "{}", added.body);
    let again = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages/{second_id}/reactions"),
        Some(json!({"emoji": thumb})),
        &alice_token,
    )
    .await;
    let reaction = &again.body["reactions"][0];
    assert!(reaction.get("me").is_none(), "{reaction}");
    assert_eq!(reaction["users"].as_array().unwrap().len(), 1);
    let both = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages/{second_id}/reactions"),
        Some(json!({"emoji": thumb})),
        &bob_token,
    )
    .await;
    let users = both.body["reactions"][0]["users"].as_array().unwrap();
    assert!(users.iter().any(|id| id == &alice_id), "{users:?}");
    assert!(users.iter().any(|id| id == &bob_id), "{users:?}");
    let removed = authed(
        &app,
        "DELETE",
        &format!(
            "/channels/{channel_id}/messages/{second_id}/reactions/{}",
            encode_path(thumb)
        ),
        None,
        &alice_token,
    )
    .await;
    assert_eq!(removed.status, StatusCode::OK, "{}", removed.body);
    let left_users = removed.body["reactions"][0]["users"].as_array().unwrap();
    assert_eq!(left_users.len(), 1, "{left_users:?}");
    assert_eq!(left_users[0], bob_id);

    authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "axb не то"})),
        &alice_token,
    )
    .await;
    authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "a_b_token"})),
        &alice_token,
    )
    .await;
    let found = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/search?q={}", encode_path("100%")),
        None,
        &alice_token,
    )
    .await;
    assert_eq!(found.status, StatusCode::OK, "{}", found.body);
    assert_eq!(found.body.as_array().unwrap().len(), 1, "{}", found.body);
    assert!(
        found.body[0]["content"]
            .as_str()
            .unwrap()
            .contains("уникальная-фраза"),
        "{}",
        found.body
    );
    let literal = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/search?q={}", encode_path("a_b")),
        None,
        &alice_token,
    )
    .await;
    assert_eq!(
        literal.body.as_array().unwrap().len(),
        1,
        "{}",
        literal.body
    );
    assert_eq!(literal.body[0]["content"], "a_b_token");

    let other = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Другая"})),
        &bob_token,
    )
    .await;
    let other_id = other.body["id"].as_str().unwrap();
    let other_channel = authed(
        &app,
        "GET",
        &format!("/guilds/{other_id}/channels"),
        None,
        &bob_token,
    )
    .await
    .body[0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    authed(
        &app,
        "POST",
        &format!("/channels/{other_channel}/messages"),
        Some(json!({"content": "уникальная-фраза-100% снаружи"})),
        &bob_token,
    )
    .await;
    let isolated = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/search?q={}", encode_path("снаружи")),
        None,
        &alice_token,
    )
    .await;
    assert!(
        isolated.body.as_array().unwrap().is_empty(),
        "{}",
        isolated.body
    );
    let short = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/search?q=a"),
        None,
        &alice_token,
    )
    .await;
    assert_eq!(short.status, StatusCode::BAD_REQUEST, "{}", short.body);

    let roles = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/roles"),
        None,
        &alice_token,
    )
    .await;
    let everyone = roles
        .body
        .as_array()
        .unwrap()
        .iter()
        .find(|role| role["name"] == "@everyone")
        .unwrap();
    let role_id = everyone["id"].as_str().unwrap();
    authed(
        &app,
        "PATCH",
        &format!("/guilds/{guild_id}/roles/{role_id}"),
        Some(json!({"permissions": 1})),
        &alice_token,
    )
    .await;
    let forbidden = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages/{second_id}/reactions"),
        Some(json!({"emoji": "😂"})),
        &bob_token,
    )
    .await;
    assert_eq!(
        forbidden.status,
        StatusCode::FORBIDDEN,
        "{}",
        forbidden.body
    );
}
