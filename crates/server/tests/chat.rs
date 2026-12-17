//! Текстовый чат: гильдия, права, история. Каждому тесту — своя база.

mod common;

use axum::http::StatusCode;
use common::{assert_no_store, assert_turn_credential, register, send};
use serde_json::{Value, json};
use server::chat::{
    EVERYONE_PERMISSIONS, MANAGE_CHANNELS, MANAGE_GUILD, MANAGE_ROLES, MENTION_EVERYONE,
    VIEW_CHANNEL,
};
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

#[sqlx::test(migrations = "../../migrations")]
async fn messages_are_paged_edited_and_soft_deleted(pool: PgPool) {
    let app = common::app(pool).await;
    let alice = register(&app, "alice").await;
    let token = token(&alice);

    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "  Домашний "})),
        &token,
    )
    .await;
    assert_eq!(guild.status, StatusCode::CREATED, "{}", guild.body);
    assert_eq!(guild.body["name"], "Домашний");
    let guild_id = guild.body["id"].as_str().unwrap();

    let channels = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/channels"),
        None,
        &token,
    )
    .await;
    assert_eq!(channels.status, StatusCode::OK, "{}", channels.body);
    assert_eq!(channels.body[0]["name"], "общий");
    assert_eq!(channels.body[0]["kind"], "text");
    let channel_id = channels.body[0]["id"].as_str().unwrap();

    for content in ["one", "two", "three"] {
        let created = authed(
            &app,
            "POST",
            &format!("/channels/{channel_id}/messages"),
            Some(json!({"content": content})),
            &token,
        )
        .await;
        assert_eq!(created.status, StatusCode::CREATED, "{}", created.body);
        assert_eq!(created.body["author_username"], "alice");
    }

    let page = authed(
        &app,
        "GET",
        &format!("/channels/{channel_id}/messages?limit=2"),
        None,
        &token,
    )
    .await;
    assert_eq!(page.status, StatusCode::OK, "{}", page.body);
    assert_eq!(page.body["messages"][0]["content"], "three");
    assert_eq!(page.body["messages"][1]["content"], "two");
    let cursor = page.body["next_before"].as_str().unwrap();

    let older = authed(
        &app,
        "GET",
        &format!("/channels/{channel_id}/messages?limit=2&before={cursor}"),
        None,
        &token,
    )
    .await;
    assert_eq!(
        older.body["messages"].as_array().unwrap().len(),
        1,
        "{}",
        older.body
    );
    assert_eq!(older.body["messages"][0]["content"], "one");
    assert!(older.body["next_before"].is_null());

    let message_id = page.body["messages"][0]["id"].as_str().unwrap();
    let edited = authed(
        &app,
        "PATCH",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        Some(json!({"content": "  three!  "})),
        &token,
    )
    .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert_eq!(edited.body["content"], "three!");
    assert!(edited.body["edited_at"].is_string());

    let blank = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "   "})),
        &token,
    )
    .await;
    assert_eq!(blank.status, StatusCode::BAD_REQUEST, "{}", blank.body);

    let voice = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/channels"),
        Some(json!({"name": "комната", "kind": "voice"})),
        &token,
    )
    .await;
    assert_eq!(voice.status, StatusCode::CREATED, "{}", voice.body);
    let voice_id = voice.body["id"].as_str().unwrap();
    let rejected = authed(
        &app,
        "POST",
        &format!("/channels/{voice_id}/messages"),
        Some(json!({"content": "алло"})),
        &token,
    )
    .await;
    assert_eq!(
        rejected.status,
        StatusCode::BAD_REQUEST,
        "{}",
        rejected.body
    );

    let removed = authed(
        &app,
        "DELETE",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        None,
        &token,
    )
    .await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);

    let left = authed(
        &app,
        "GET",
        &format!("/channels/{channel_id}/messages"),
        None,
        &token,
    )
    .await;
    let contents: Vec<_> = left.body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|message| message["content"].as_str().unwrap())
        .collect();
    assert_eq!(contents, ["two", "one"]);
}

#[sqlx::test(migrations = "../../migrations")]
async fn permissions_follow_roles_and_invites(pool: PgPool) {
    let app = common::app(pool).await;
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let alice_token = token(&alice);
    let bob_token = token(&bob);
    let bob_id = user_id(&bob);

    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Круг"})),
        &alice_token,
    )
    .await;
    let guild_id = guild.body["id"].as_str().unwrap();
    let invite = guild.body["invite_code"].as_str().unwrap();

    let hidden = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}"),
        None,
        &bob_token,
    )
    .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND, "{}", hidden.body);

    let joined = authed(
        &app,
        "POST",
        "/guilds/join",
        Some(json!({"invite_code": invite})),
        &bob_token,
    )
    .await;
    assert_eq!(joined.status, StatusCode::OK, "{}", joined.body);
    assert_eq!(joined.body["id"], guild_id);

    let denied = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/channels"),
        Some(json!({"name": "тайная", "kind": "text"})),
        &bob_token,
    )
    .await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);

    let role = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/roles"),
        Some(json!({"name": "моды", "permissions": MANAGE_CHANNELS})),
        &alice_token,
    )
    .await;
    assert_eq!(role.status, StatusCode::CREATED, "{}", role.body);
    let role_id = role.body["id"].as_str().unwrap();

    let assigned = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/members/{bob_id}/roles"),
        Some(json!({"role_id": role_id})),
        &alice_token,
    )
    .await;
    assert_eq!(assigned.status, StatusCode::NO_CONTENT, "{}", assigned.body);

    let allowed = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/channels"),
        Some(json!({"name": "тайная", "kind": "text"})),
        &bob_token,
    )
    .await;
    assert_eq!(allowed.status, StatusCode::CREATED, "{}", allowed.body);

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
    let everyone_id = everyone["id"].as_str().unwrap();

    let muted = authed(
        &app,
        "PATCH",
        &format!("/guilds/{guild_id}/roles/{everyone_id}"),
        Some(json!({"permissions": VIEW_CHANNEL})),
        &alice_token,
    )
    .await;
    assert_eq!(muted.status, StatusCode::OK, "{}", muted.body);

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

    let bob_message = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "я тут"})),
        &bob_token,
    )
    .await;
    assert_eq!(
        bob_message.status,
        StatusCode::FORBIDDEN,
        "{}",
        bob_message.body
    );

    let alice_message = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "слышу"})),
        &alice_token,
    )
    .await;
    assert_eq!(
        alice_message.status,
        StatusCode::CREATED,
        "{}",
        alice_message.body
    );
    let message_id = alice_message.body["id"].as_str().unwrap();

    let restored = authed(
        &app,
        "PATCH",
        &format!("/guilds/{guild_id}/roles/{everyone_id}"),
        Some(json!({"permissions": EVERYONE_PERMISSIONS})),
        &alice_token,
    )
    .await;
    assert_eq!(restored.status, StatusCode::OK, "{}", restored.body);

    let bob_edit = authed(
        &app,
        "PATCH",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        Some(json!({"content": "не моё"})),
        &bob_token,
    )
    .await;
    assert_eq!(bob_edit.status, StatusCode::FORBIDDEN, "{}", bob_edit.body);

    let bob_delete = authed(
        &app,
        "DELETE",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        None,
        &bob_token,
    )
    .await;
    assert_eq!(
        bob_delete.status,
        StatusCode::FORBIDDEN,
        "{}",
        bob_delete.body
    );

    let alice_delete = authed(
        &app,
        "DELETE",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        None,
        &alice_token,
    )
    .await;
    assert_eq!(
        alice_delete.status,
        StatusCode::NO_CONTENT,
        "{}",
        alice_delete.body
    );

    let anonymous = send(&app, "POST", "/guilds", Some(json!({"name": "нет"})), None).await;
    assert_eq!(
        anonymous.status,
        StatusCode::UNAUTHORIZED,
        "{}",
        anonymous.body
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn moderator_cannot_strip_a_stronger_role(pool: PgPool) {
    let app = common::app(pool.clone()).await;
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let alice_token = token(&alice);
    let bob_token = token(&bob);
    let bob_id = user_id(&bob);

    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Круг"})),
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

    let admin = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/roles"),
        Some(json!({"name": "админы", "permissions": MANAGE_GUILD})),
        &alice_token,
    )
    .await;
    assert_eq!(admin.status, StatusCode::CREATED, "{}", admin.body);
    let admin_id = admin.body["id"].as_str().unwrap();

    let mods = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/roles"),
        Some(json!({"name": "моды", "permissions": MANAGE_ROLES})),
        &alice_token,
    )
    .await;
    let mods_id = mods.body["id"].as_str().unwrap();
    let assigned = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/members/{bob_id}/roles"),
        Some(json!({"role_id": mods_id})),
        &alice_token,
    )
    .await;
    assert_eq!(assigned.status, StatusCode::NO_CONTENT, "{}", assigned.body);

    let stripped = authed(
        &app,
        "PATCH",
        &format!("/guilds/{guild_id}/roles/{admin_id}"),
        Some(json!({"permissions": 0})),
        &bob_token,
    )
    .await;
    assert_eq!(stripped.status, StatusCode::FORBIDDEN, "{}", stripped.body);

    let narrowed = authed(
        &app,
        "PATCH",
        &format!("/guilds/{guild_id}/roles/{admin_id}"),
        Some(json!({"permissions": MANAGE_ROLES})),
        &bob_token,
    )
    .await;
    assert_eq!(narrowed.status, StatusCode::FORBIDDEN, "{}", narrowed.body);

    let owner = authed(
        &app,
        "PATCH",
        &format!("/guilds/{guild_id}/roles/{admin_id}"),
        Some(json!({"permissions": 0})),
        &alice_token,
    )
    .await;
    assert_eq!(owner.status, StatusCode::OK, "{}", owner.body);
    assert_eq!(owner.body["permissions"], 0);

    // Владелец усиливает роль, пока модератор пытается её назначить.
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("SELECT id FROM guilds WHERE id = $1 FOR NO KEY UPDATE")
        .bind(guild_id.parse::<uuid::Uuid>().unwrap())
        .fetch_one(&mut *tx)
        .await
        .unwrap();
    sqlx::query("UPDATE roles SET permissions = $1 WHERE id = $2")
        .bind(MANAGE_GUILD)
        .bind(admin_id.parse::<uuid::Uuid>().unwrap())
        .execute(&mut *tx)
        .await
        .unwrap();

    let path = format!("/guilds/{guild_id}/members/{bob_id}/roles");
    let assign = authed(
        &app,
        "POST",
        &path,
        Some(json!({"role_id": admin_id})),
        &bob_token,
    );
    tokio::pin!(assign);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut assign)
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
    let denied = assign.await;
    assert_eq!(denied.status, StatusCode::FORBIDDEN, "{}", denied.body);
}

#[sqlx::test(migrations = "../../migrations")]
async fn openapi_lists_the_chat(pool: PgPool) {
    let app = common::app(pool).await;
    let res = send(&app, "GET", "/openapi.json", None, None).await;
    assert_eq!(res.status, StatusCode::OK, "{}", res.body);
    assert!(res.body["openapi"].as_str().unwrap().starts_with("3."));
    let paths = res.body["paths"].as_object().unwrap();
    for path in [
        "/guilds",
        "/guilds/join",
        "/guilds/{guild_id}",
        "/guilds/{guild_id}/channels",
        "/guilds/{guild_id}/roles/{role_id}",
        "/channels/{channel_id}/messages",
        "/channels/{channel_id}/messages/{message_id}",
    ] {
        assert!(paths.contains_key(path), "missing {path}");
    }
    assert!(res.body["components"]["securitySchemes"]["bearer"].is_object());
}

#[sqlx::test(migrations = "../../migrations")]
async fn voice_ticket_is_scoped_to_channel_and_member(pool: PgPool) {
    use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode};
    let mut settings = common::test_settings();
    settings.voice = None;
    let disabled = common::app_with(pool.clone(), settings.clone()).await;
    let secret = "test-only-livekit-secret-0123456789";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let control_url = format!("http://{}", listener.local_addr().unwrap());
    let (deleted, mut deletions) = tokio::sync::mpsc::unbounded_channel();
    let fail_room = std::sync::Arc::new(std::sync::Mutex::new(Value::Null));
    let failure = fail_room.clone();
    let routes = axum::Router::new()
        .route(
            "/twirp/livekit.RoomService/CreateRoom",
            axum::routing::post(
                |axum::Json(body): axum::Json<Value>| async move { axum::Json(body) },
            ),
        )
        .route(
            "/twirp/livekit.RoomService/DeleteRoom",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let status = if body["room"] == *failure.lock().unwrap() {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::OK
                };
                deleted.send(body["room"].clone()).unwrap();
                async move { (status, axum::Json(json!({}))) }
            }),
        );
    let control = tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    settings.voice = Some(server::config::VoiceSettings {
        control_url: Some(control_url),
        url: "ws://localhost:7880".into(),
        turn: None,
        api_key: "testkey".into(),
        api_secret: secret.into(),
    });
    let app = common::app_with(pool.clone(), settings.clone()).await;
    settings.voice.as_mut().unwrap().turn = Some(server::config::TurnSettings {
        urls: vec!["turn:localhost:3478".into()],
        secret: "test-only-turn-secret-0123456789abcdef".into(),
        relay_only: true,
    });
    let relay = common::app_with(pool.clone(), settings).await;
    let alice = register(&app, "alice").await;
    let owner = token(&alice);
    let bob_account = register(&app, "bob").await;
    let bob = token(&bob_account);
    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name":"room"})),
        &owner,
    )
    .await;
    let id = guild.body["id"].as_str().unwrap();
    let path = format!("/guilds/{id}/channels");
    let channels = authed(&app, "GET", &path, None, &owner).await;
    let text = channels.body[0]["id"].as_str().unwrap();
    let wrong = authed(
        &app,
        "POST",
        &format!("/channels/{text}/voice"),
        None,
        &owner,
    )
    .await;
    assert_eq!(wrong.status, StatusCode::BAD_REQUEST);
    let voice = authed(
        &app,
        "POST",
        &path,
        Some(json!({"name":"call","kind":"voice"})),
        &owner,
    )
    .await;
    let room = voice.body["id"].as_str().unwrap();
    let endpoint = format!("/channels/{room}/voice");
    assert_eq!(
        authed(&disabled, "POST", &endpoint, None, &owner)
            .await
            .status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        authed(&app, "POST", &endpoint, None, &bob).await.status,
        StatusCode::NOT_FOUND
    );
    let claims = |res: common::Response| {
        assert_eq!(res.status, StatusCode::OK, "{}", res.body);
        decode::<Value>(
            res.body["token"].as_str().unwrap(),
            &DecodingKey::from_secret(secret.as_bytes()),
            &Validation::new(Algorithm::HS256),
        )
        .unwrap()
        .claims
    };
    let response = authed(&app, "POST", &endpoint, None, &owner).await;
    assert_no_store(&response);
    assert!(response.body.get("turn").is_none());
    let ticket = claims(response);
    assert_eq!(ticket["iss"], "testkey");
    assert_eq!(ticket["sub"], user_id(&alice));
    assert_eq!(
        ticket["exp"].as_i64().unwrap() - ticket["iat"].as_i64().unwrap(),
        120
    );
    assert_ne!(ticket["video"]["room"], room);
    assert!(uuid::Uuid::parse_str(ticket["video"]["room"].as_str().unwrap()).is_ok());
    assert_eq!(ticket["video"]["canPublishSources"], json!(["microphone"]));
    let join = authed(
        &app,
        "POST",
        "/guilds/join",
        Some(json!({"invite_code":guild.body["invite_code"]})),
        &bob,
    )
    .await;
    assert!(join.status.is_success());
    let roles = authed(&app, "GET", &format!("/guilds/{id}/roles"), None, &owner).await;
    let role = roles.body[0]["id"].as_str().unwrap();
    let path = format!("/guilds/{id}/roles/{role}");
    let downgrade = authed(
        &app,
        "PATCH",
        &path,
        Some(json!({"permissions":VIEW_CHANNEL})),
        &owner,
    )
    .await;
    assert_eq!(downgrade.status, StatusCode::OK);
    assert_eq!(deletions.try_recv().unwrap(), ticket["video"]["room"]);
    let response = authed(&relay, "POST", &endpoint, None, &bob).await;
    assert_no_store(&response);
    let turn = &response.body["turn"];
    assert_eq!(turn["relay_only"], true);
    assert_eq!(turn["urls"], json!(["turn:localhost:3478"]));
    assert_turn_credential(
        turn,
        &user_id(&bob_account),
        "test-only-turn-secret-0123456789abcdef",
    );
    let listener = claims(response);
    assert_ne!(listener["sub"], ticket["sub"]);
    assert_eq!(listener["video"]["canPublish"], false);
    assert_eq!(listener["video"]["canPublishSources"], json!([]));
    assert_ne!(listener["video"]["room"], ticket["video"]["room"]);
    let same = claims(authed(&app, "POST", &endpoint, None, &owner).await);
    assert_eq!(same["video"]["room"], listener["video"]["room"]);
    let extra = authed(
        &app,
        "POST",
        &format!("/guilds/{id}/channels"),
        Some(json!({"name":"extra","kind":"voice"})),
        &owner,
    )
    .await;
    let extra_path = format!("/channels/{}/voice", extra.body["id"].as_str().unwrap());
    let extra_ticket = claims(authed(&app, "POST", &extra_path, None, &owner).await);
    let blocked = extra_ticket["video"]["room"].clone();
    *fail_room.lock().unwrap() = blocked.clone();
    let failed = authed(&app, "PATCH", &path, Some(json!({"permissions":0})), &owner).await;
    assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
    let roles = authed(&app, "GET", &format!("/guilds/{id}/roles"), None, &owner).await;
    assert_eq!(roles.body[0]["permissions"], VIEW_CHANNEL);
    assert_eq!(deletions.len(), 2);
    while deletions.try_recv().is_ok() {}
    *fail_room.lock().unwrap() = Value::Null;
    let retry = authed(&app, "PATCH", &path, Some(json!({"permissions":0})), &owner).await;
    assert_eq!(retry.status, StatusCode::OK);
    assert_eq!(deletions.try_recv().unwrap(), blocked);
    assert!(deletions.try_recv().is_err());
    control.abort();
    let _ = control.await;
    assert_eq!(
        authed(&app, "POST", &endpoint, None, &owner).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(listener["video"]["canSubscribe"], true);
}

#[sqlx::test(migrations = "../../migrations")]
async fn everyone_mention_needs_the_bit_and_stays_out_of_direct_messages(pool: PgPool) {
    let app = common::app(pool).await;
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let alice_token = token(&alice);
    let bob_token = token(&bob);
    let bob_id = user_id(&bob);

    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name": "Площадь"})),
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

    let owner = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "внимание @everyone"})),
        &alice_token,
    )
    .await;
    assert_eq!(owner.status, StatusCode::CREATED, "{}", owner.body);
    assert_eq!(owner.body["mentions_everyone"], true);

    let member = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "и я @everyone"})),
        &bob_token,
    )
    .await;
    assert_eq!(member.status, StatusCode::CREATED, "{}", member.body);
    assert_eq!(member.body["mentions_everyone"], false);

    let role = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/roles"),
        Some(json!({"name": "глашатай", "permissions": MENTION_EVERYONE})),
        &alice_token,
    )
    .await;
    assert_eq!(role.status, StatusCode::CREATED, "{}", role.body);
    authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/members/{bob_id}/roles"),
        Some(json!({"role_id": role.body["id"]})),
        &alice_token,
    )
    .await;
    let allowed = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "теперь @Everyone"})),
        &bob_token,
    )
    .await;
    assert_eq!(allowed.body["mentions_everyone"], true);
    let edited = authed(
        &app,
        "PATCH",
        &format!(
            "/channels/{channel_id}/messages/{}",
            allowed.body["id"].as_str().unwrap()
        ),
        Some(json!({"content": "без пинга"})),
        &bob_token,
    )
    .await;
    assert_eq!(edited.status, StatusCode::OK, "{}", edited.body);
    assert_eq!(edited.body["mentions_everyone"], false);

    let dm = authed(
        &app,
        "POST",
        "/dms",
        Some(json!({"username": "bob"})),
        &alice_token,
    )
    .await;
    let dm_id = dm.body["id"].as_str().unwrap();
    let private = authed(
        &app,
        "POST",
        &format!("/channels/{dm_id}/messages"),
        Some(json!({"content": "@everyone"})),
        &alice_token,
    )
    .await;
    assert_eq!(private.status, StatusCode::CREATED, "{}", private.body);
    assert_eq!(private.body["mentions_everyone"], false);
}
