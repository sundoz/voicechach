//! Сокет: identify, подписка, рассылка сообщений, «печатает…», presence.

mod common;

use std::{net::SocketAddr, time::Duration};

use axum::{Router, http::StatusCode};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use common::{assert_no_store, assert_turn_credential, register, send};

#[sqlx::test(migrations = "../../migrations")]
async fn socket_fans_out_messages_typing_and_presence(pool: PgPool) {
    let app = common::app(pool).await;
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let carol = register(&app, "carol").await;
    let alice_token = token(&alice);
    let bob_token = token(&bob);
    let carol_token = token(&carol);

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

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn({
        let app = app.clone();
        async move {
            axum::serve(listener, app).await.unwrap();
        }
    });

    let mut alice_ws = dial(addr).await;
    push(
        &mut alice_ws,
        json!({ "op": "identify", "token": alice_token }),
    )
    .await;
    let ready = next_frame(&mut alice_ws).await;
    assert_eq!(ready["op"], "ready");
    assert_eq!(ready["user"]["username"], "alice");
    assert_eq!(ready["presences"].as_array().unwrap().len(), 1);

    let mut bob_ws = dial(addr).await;
    push(&mut bob_ws, json!({ "op": "identify", "token": bob_token })).await;
    let bob_ready = next_frame(&mut bob_ws).await;
    assert_eq!(bob_ready["presences"].as_array().unwrap().len(), 2);
    let alice_sees_bob = next_frame(&mut alice_ws).await;
    assert_eq!(alice_sees_bob["event"], "PRESENCE_UPDATE");
    assert_eq!(alice_sees_bob["data"]["username"], "bob");
    assert_eq!(alice_sees_bob["data"]["status"], "online");

    push(
        &mut alice_ws,
        json!({ "op": "subscribe", "channel_id": channel_id }),
    )
    .await;
    push(
        &mut bob_ws,
        json!({ "op": "subscribe", "channel_id": channel_id }),
    )
    .await;
    assert_eq!(next_frame(&mut alice_ws).await["op"], "subscribed");
    assert_eq!(next_frame(&mut bob_ws).await["op"], "subscribed");

    let posted = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "через сокет"})),
        &bob_token,
    )
    .await;
    assert_eq!(posted.status, StatusCode::CREATED, "{}", posted.body);
    let created = next_frame(&mut alice_ws).await;
    assert_eq!(created["event"], "MESSAGE_CREATE");
    assert_eq!(created["data"]["content"], "через сокет");
    assert_eq!(created["data"]["author_username"], "bob");
    assert_eq!(next_frame(&mut bob_ws).await["event"], "MESSAGE_CREATE");

    push(
        &mut alice_ws,
        json!({ "op": "typing", "channel_id": channel_id }),
    )
    .await;
    let typing = next_frame(&mut bob_ws).await;
    assert_eq!(typing["event"], "TYPING");
    assert_eq!(typing["data"]["username"], "alice");
    let echoed = timeout(Duration::from_millis(200), next_frame(&mut alice_ws)).await;
    assert!(echoed.is_err(), "автор не должен видеть своё «печатает»");

    push(&mut alice_ws, json!({ "op": "heartbeat" })).await;
    assert_eq!(next_frame(&mut alice_ws).await["op"], "heartbeat_ack");

    drop(bob_ws);
    let offline = next_frame(&mut alice_ws).await;
    assert_eq!(offline["data"]["username"], "bob");
    assert_eq!(offline["data"]["status"], "offline");

    let mut carol_ws = dial(addr).await;
    push(
        &mut carol_ws,
        json!({ "op": "identify", "token": carol_token }),
    )
    .await;
    let _carol_ready = next_frame(&mut carol_ws).await;
    let _alice_sees_carol = next_frame(&mut alice_ws).await;
    push(
        &mut carol_ws,
        json!({ "op": "subscribe", "channel_id": channel_id }),
    )
    .await;
    let hidden = next_frame(&mut carol_ws).await;
    assert_eq!(hidden["op"], "error");
    assert_eq!(hidden["code"], "not_found");

    server.abort();
}

#[sqlx::test(migrations = "../../migrations")]
async fn identify_rejects_a_bad_token(pool: PgPool) {
    let app = common::app(pool).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let mut socket = dial(addr).await;
    push(&mut socket, json!({ "op": "identify", "token": "nope" })).await;
    let frame = next_frame(&mut socket).await;
    assert_eq!(frame["op"], "error");
    assert_eq!(frame["code"], "unauthorized");

    server.abort();
}

/// Два процесса с одним Redis: сообщение и presence доходят не только туда,
/// где их породили. Второе соединение того же пользователя не шлёт повторный
/// online и не снимает его, пока жив первый сокет.
#[sqlx::test(migrations = "../../migrations")]
async fn events_cross_a_second_instance(pool: PgPool) {
    let settings = common::test_settings();
    let app_a = common::app_with(pool.clone(), settings.clone()).await;
    let app_b = common::app_with(pool, settings).await;

    let alice = register(&app_a, "alice").await;
    let bob = register(&app_a, "bob").await;
    let alice_token = token(&alice);
    let bob_token = token(&bob);
    let guild = authed(
        &app_a,
        "POST",
        "/guilds",
        Some(json!({"name": "Два"})),
        &alice_token,
    )
    .await;
    let guild_id = guild.body["id"].as_str().unwrap();
    let invite = guild.body["invite_code"].as_str().unwrap();
    authed(
        &app_a,
        "POST",
        "/guilds/join",
        Some(json!({"invite_code": invite})),
        &bob_token,
    )
    .await;
    let channel_id = authed(
        &app_a,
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

    let (addr_a, server_a) = spawn(app_a.clone()).await;
    let (addr_b, server_b) = spawn(app_b.clone()).await;

    let mut bob_ws = dial(addr_a).await;
    push(&mut bob_ws, json!({ "op": "identify", "token": bob_token })).await;
    assert_eq!(next_frame(&mut bob_ws).await["op"], "ready");

    let mut alice_a = dial(addr_a).await;
    push(
        &mut alice_a,
        json!({ "op": "identify", "token": alice_token }),
    )
    .await;
    assert_eq!(next_frame(&mut alice_a).await["op"], "ready");
    let online = next_frame(&mut bob_ws).await;
    assert_eq!(online["event"], "PRESENCE_UPDATE");
    assert_eq!(online["data"]["username"], "alice");
    assert_eq!(online["data"]["status"], "online");

    let mut alice_b = dial(addr_b).await;
    push(
        &mut alice_b,
        json!({ "op": "identify", "token": alice_token }),
    )
    .await;
    assert_eq!(next_frame(&mut alice_b).await["op"], "ready");
    let again = timeout(Duration::from_millis(400), bob_ws.next()).await;
    assert!(again.is_err(), "второе соединение не повторяет online");

    push(
        &mut bob_ws,
        json!({ "op": "subscribe", "channel_id": channel_id }),
    )
    .await;
    assert_eq!(next_frame(&mut bob_ws).await["op"], "subscribed");
    let posted = authed(
        &app_b,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "с другого инстанса"})),
        &alice_token,
    )
    .await;
    assert_eq!(posted.status, StatusCode::CREATED, "{}", posted.body);
    let created = next_frame(&mut bob_ws).await;
    assert_eq!(created["event"], "MESSAGE_CREATE");
    assert_eq!(created["data"]["content"], "с другого инстанса");

    // После отзыва доступа следующий кадр у Боба должен быть presence,
    // а не сообщение, опубликованное перед отключением Алисы.
    let roles = authed(
        &app_b,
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
        &app_b,
        "PATCH",
        &format!("/guilds/{guild_id}/roles/{everyone_id}"),
        Some(json!({"permissions": 0})),
        &alice_token,
    )
    .await;
    assert_eq!(muted.status, StatusCode::OK, "{}", muted.body);

    let hidden = authed(
        &app_b,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "после отзыва доступа"})),
        &alice_token,
    )
    .await;
    assert_eq!(hidden.status, StatusCode::CREATED, "{}", hidden.body);

    drop(alice_a);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut probe = dial(addr_b).await;
    push(&mut probe, json!({ "op": "identify", "token": bob_token })).await;
    let ready = next_frame(&mut probe).await;
    let still_online = ready["presences"]
        .as_array()
        .unwrap()
        .iter()
        .any(|presence| presence["username"] == "alice");
    assert!(still_online, "alice stays online: {ready}");
    drop(probe);
    drop(alice_b);
    let offline = next_frame(&mut bob_ws).await;
    assert_eq!(offline["data"]["username"], "alice");
    assert_eq!(offline["data"]["status"], "offline");

    server_a.abort();
    server_b.abort();
}

async fn spawn(app: Router) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (addr, handle)
}

fn token(res: &common::Response) -> String {
    res.body["access_token"].as_str().unwrap().to_owned()
}

async fn authed(
    app: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: &str,
) -> common::Response {
    send(app, method, uri, body, Some(token)).await
}

async fn dial(
    addr: SocketAddr,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let url = format!("ws://{addr}/ws");
    for _ in 0..20 {
        if let Ok((socket, _)) = connect_async(&url).await {
            return socket;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("websocket did not accept");
}

async fn push(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    value: Value,
) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

async fn next_frame(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Value {
    let message = timeout(Duration::from_secs(2), socket.next())
        .await
        .expect("timed out")
        .expect("closed")
        .expect("ws error");
    let Message::Text(text) = message else {
        panic!("expected text");
    };
    serde_json::from_str(&text).unwrap()
}

#[sqlx::test(migrations = "../../migrations")]
async fn voice_offer_checks_access_before_contacting_sfu(pool: PgPool) {
    let mut settings = common::test_settings();
    // The socket does not exist. Only an authorized offer should reach it.
    let turn_secret = uuid::Uuid::new_v4().to_string();
    settings.sfu_socket = Some(format!("/tmp/{}.sock", uuid::Uuid::new_v4()).into());
    settings.sfu_turn = Some(server::config::TurnSettings {
        urls: vec!["turn:localhost:3478".into()],
        secret: turn_secret.clone(),
        relay_only: true,
    });
    let mut disabled_settings = settings.clone();
    disabled_settings.sfu_socket = None;
    disabled_settings.sfu_turn = None;
    let disabled = common::app_with(pool.clone(), disabled_settings).await;
    let app = common::app_with(pool, settings).await;
    let alice = register(&app, "alice").await;
    let alice_id = alice.body["user"]["id"].as_str().unwrap().to_owned();
    let owner = token(&alice);
    let outsider = token(&register(&app, "bob").await);
    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name":"test"})),
        &owner,
    )
    .await;
    let path = format!("/guilds/{}/channels", guild.body["id"].as_str().unwrap());
    let text = authed(&app, "GET", &path, None, &owner).await.body[0]["id"].clone();
    let voice = authed(
        &app,
        "POST",
        &path,
        Some(json!({"kind":"voice","name":"call"})),
        &owner,
    )
    .await
    .body["id"]
        .clone();
    let ice = format!("/channels/{}/voice/ice", voice.as_str().unwrap());
    let text_ice = format!("/channels/{}/voice/ice", text.as_str().unwrap());
    assert_eq!(
        authed(&app, "POST", &text_ice, None, &owner).await.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        authed(&disabled, "POST", &ice, None, &owner).await.status,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        authed(&app, "POST", &ice, None, &outsider).await.status,
        StatusCode::NOT_FOUND
    );
    let config = authed(&app, "POST", &ice, None, &owner).await;
    assert_eq!(config.status, StatusCode::OK);
    assert_no_store(&config);
    assert_eq!(config.body["turn"]["relay_only"], true);
    assert_eq!(config.body["turn"]["urls"][0], "turn:localhost:3478");
    assert_turn_credential(&config.body["turn"], &alice_id, &turn_secret);
    assert!(config.body.get("token").is_none());
    let (addr, server) = spawn(app).await;
    for (token, channel, expected) in [
        (&outsider, voice.clone(), "forbidden"),
        (&owner, text, "bad_request"),
        (&owner, voice, "unavailable"),
    ] {
        let mut ws = dial(addr).await;
        push(&mut ws, json!({"op":"identify","token":token})).await;
        assert_eq!(next_frame(&mut ws).await["op"], "ready");
        let id = uuid::Uuid::new_v4();
        push(
            &mut ws,
            json!({"op":"voice_offer","id":id,"channel_id":channel,"sdp":"test"}),
        )
        .await;
        let response = loop {
            let frame = next_frame(&mut ws).await;
            if frame["op"] != "dispatch" {
                break frame;
            }
        };
        assert_eq!(
            response,
            json!({"op":"voice_error","code":expected,"id":id})
        );
    }
    server.abort();
}

#[sqlx::test(migrations = "../../migrations")]
async fn voice_revocation_closes_the_sfu_lease(pool: PgPool) {
    use server::chat::VIEW_CHANNEL;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::UnixListener,
    };
    use uuid::Uuid;

    let mut settings = common::test_settings();
    let path = std::env::temp_dir().join(format!("{}.sock", Uuid::new_v4()));
    let listener = UnixListener::bind(&path).unwrap();
    settings.sfu_socket = Some(path.clone());
    let app = common::app_with(pool, settings).await;
    let owner = token(&register(&app, "alice").await);
    let member = token(&register(&app, "bob").await);
    let guild = authed(
        &app,
        "POST",
        "/guilds",
        Some(json!({"name":"voice"})),
        &owner,
    )
    .await
    .body;
    let guild_id = guild["id"].as_str().unwrap();
    let joined = authed(
        &app,
        "POST",
        "/guilds/join",
        Some(json!({"invite_code":guild["invite_code"]})),
        &member,
    )
    .await;
    assert!(joined.status.is_success());
    let channel = authed(
        &app,
        "POST",
        &format!("/guilds/{guild_id}/channels"),
        Some(json!({"kind":"voice","name":"call"})),
        &owner,
    )
    .await
    .body["id"]
        .clone();
    let roles = authed(
        &app,
        "GET",
        &format!("/guilds/{guild_id}/roles"),
        None,
        &owner,
    )
    .await
    .body;
    let everyone = roles
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == "@everyone")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let role_path = format!("/guilds/{guild_id}/roles/{everyone}");
    let (addr, server) = spawn(app.clone()).await;
    let mut ws = dial(addr).await;
    push(&mut ws, json!({"op":"identify","token":member})).await;
    assert_eq!(next_frame(&mut ws).await["op"], "ready");

    // First revoke speaking, then let the listener rejoin and revoke viewing.
    for (speaking, permissions) in [(true, VIEW_CHANNEL), (false, 0)] {
        let id = Uuid::new_v4();
        push(
            &mut ws,
            json!({"op":"voice_offer","id":id,"channel_id":channel,"sdp":"offer"}),
        )
        .await;
        let (mut control, _) = timeout(Duration::from_secs(3), listener.accept())
            .await
            .unwrap()
            .unwrap();
        let mut buf = vec![0; control.read_u32().await.unwrap() as usize];
        control.read_exact(&mut buf).await.unwrap();
        let join: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(join["can_speak"], speaking);
        control.write_u32(6).await.unwrap();
        control.write_all(b"answer[]\n").await.unwrap();
        assert_eq!(next_frame(&mut ws).await["op"], "voice_answer");
        assert_eq!(next_frame(&mut ws).await["op"], "voice_members");
        let changed = authed(
            &app,
            "PATCH",
            &role_path,
            Some(json!({"permissions":permissions})),
            &owner,
        )
        .await;
        assert_eq!(changed.status, StatusCode::OK);
        let n = timeout(Duration::from_secs(5), control.read(&mut [0]))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(n, 0, "SFU must see EOF without client cooperation");
        assert_eq!(
            next_frame(&mut ws).await,
            json!({"op":"voice_ended","id":id})
        );
    }
    server.abort();
    std::fs::remove_file(path).unwrap();
}
