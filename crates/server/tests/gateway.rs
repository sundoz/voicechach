//! Сокет: identify, подписка, рассылка сообщений, «печатает…», presence.

mod common;

use std::{net::SocketAddr, time::Duration};

use axum::{Router, http::StatusCode};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use common::{register, send};

#[sqlx::test(migrations = "../../migrations")]
async fn socket_fans_out_messages_typing_and_presence(pool: PgPool) {
    let app = common::app(pool);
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
    let app = common::app(pool);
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
