//! Личные диалоги: одна пара — один канал, чужой его не видит.

mod common;

use std::{net::SocketAddr, time::Duration};

use axum::http::StatusCode;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{net::TcpListener, time::timeout};
use tokio_tungstenite::{connect_async, tungstenite::Message};

use common::{register, send};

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

#[sqlx::test(migrations = "../../migrations")]
async fn direct_messages_are_private_and_idempotent(pool: PgPool) {
    let app = common::app(pool).await;
    let alice = register(&app, "alice").await;
    let bob = register(&app, "bob").await;
    let carol = register(&app, "carol").await;
    let alice_token = token(&alice);
    let bob_token = token(&bob);
    let carol_token = token(&carol);

    let missing = authed(
        &app,
        "POST",
        "/dms",
        Some(json!({"username": "nobody"})),
        &alice_token,
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{}", missing.body);

    let myself = authed(
        &app,
        "POST",
        "/dms",
        Some(json!({"username": "alice"})),
        &alice_token,
    )
    .await;
    assert_eq!(myself.status, StatusCode::BAD_REQUEST, "{}", myself.body);

    let opened = authed(
        &app,
        "POST",
        "/dms",
        Some(json!({"username": "Bob"})),
        &alice_token,
    )
    .await;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
    assert_eq!(opened.body["peer"]["username"], "bob");
    assert_eq!(opened.body["unread"], 0);
    let channel_id = opened.body["id"].as_str().unwrap();

    let again = authed(
        &app,
        "POST",
        "/dms",
        Some(json!({"username": "bob"})),
        &alice_token,
    )
    .await;
    assert_eq!(again.status, StatusCode::OK, "{}", again.body);
    assert_eq!(again.body["id"], channel_id);

    let hidden = authed(
        &app,
        "GET",
        &format!("/channels/{channel_id}/messages"),
        None,
        &carol_token,
    )
    .await;
    assert_eq!(hidden.status, StatusCode::NOT_FOUND, "{}", hidden.body);

    let sent = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "привет @bob и @carol"})),
        &alice_token,
    )
    .await;
    assert_eq!(sent.status, StatusCode::CREATED, "{}", sent.body);
    let mentions = sent.body["mentions"].as_array().unwrap();
    assert_eq!(mentions.len(), 1);
    assert_eq!(mentions[0]["username"], "bob");
    let message_id = sent.body["id"].as_str().unwrap();

    let bob_list = authed(&app, "GET", "/dms", None, &bob_token).await;
    assert_eq!(bob_list.status, StatusCode::OK, "{}", bob_list.body);
    assert_eq!(bob_list.body[0]["id"], channel_id);
    assert_eq!(bob_list.body[0]["peer"]["username"], "alice");
    assert_eq!(bob_list.body[0]["unread"], 1);

    let history = authed(
        &app,
        "GET",
        &format!("/channels/{channel_id}/messages"),
        None,
        &bob_token,
    )
    .await;
    assert_eq!(history.status, StatusCode::OK, "{}", history.body);
    assert_eq!(
        history.body["messages"][0]["content"],
        "привет @bob и @carol"
    );

    let forbidden = authed(
        &app,
        "DELETE",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        None,
        &bob_token,
    )
    .await;
    assert_eq!(
        forbidden.status,
        StatusCode::FORBIDDEN,
        "{}",
        forbidden.body
    );

    let read = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/read"),
        Some(json!({"message_id": message_id})),
        &bob_token,
    )
    .await;
    assert_eq!(read.status, StatusCode::NO_CONTENT, "{}", read.body);
    let after = authed(&app, "GET", "/dms", None, &bob_token).await;
    assert_eq!(after.body[0]["unread"], 0);

    let removed = authed(
        &app,
        "DELETE",
        &format!("/channels/{channel_id}/messages/{message_id}"),
        None,
        &alice_token,
    )
    .await;
    assert_eq!(removed.status, StatusCode::NO_CONTENT, "{}", removed.body);
}

#[sqlx::test(migrations = "../../migrations")]
async fn a_new_direct_channel_reaches_the_peer(pool: PgPool) {
    let app = common::app(pool).await;
    let alice_token = token(&register(&app, "alice").await);
    let bob_token = token(&register(&app, "bob").await);
    let carol_token = token(&register(&app, "carol").await);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn({
        let app = app.clone();
        async move {
            axum::serve(listener, app).await.unwrap();
        }
    });

    let mut bob_ws = dial(addr).await;
    push(&mut bob_ws, json!({ "op": "identify", "token": bob_token })).await;
    assert_eq!(next_frame(&mut bob_ws).await["op"], "ready");

    let mut carol_ws = dial(addr).await;
    push(
        &mut carol_ws,
        json!({ "op": "identify", "token": carol_token }),
    )
    .await;
    assert_eq!(next_frame(&mut carol_ws).await["op"], "ready");
    // Кэрол появилась в сети — Боб получает presence и больше ничего постороннего.
    assert_eq!(next_frame(&mut bob_ws).await["event"], "PRESENCE_UPDATE");

    let opened = authed(
        &app,
        "POST",
        "/dms",
        Some(json!({"username": "bob"})),
        &alice_token,
    )
    .await;
    assert_eq!(opened.status, StatusCode::OK, "{}", opened.body);
    let channel_id = opened.body["id"].as_str().unwrap();

    let opened_event = next_frame(&mut bob_ws).await;
    assert_eq!(opened_event["event"], "DIRECT_OPEN");
    assert_eq!(opened_event["data"]["channel_id"], channel_id);
    assert!(
        timeout(Duration::from_millis(200), carol_ws.next())
            .await
            .is_err(),
        "carol must not see the conversation"
    );

    push(
        &mut bob_ws,
        json!({ "op": "subscribe", "channel_id": channel_id }),
    )
    .await;
    assert_eq!(next_frame(&mut bob_ws).await["op"], "subscribed");

    let sent = authed(
        &app,
        "POST",
        &format!("/channels/{channel_id}/messages"),
        Some(json!({"content": "на связи"})),
        &alice_token,
    )
    .await;
    assert_eq!(sent.status, StatusCode::CREATED, "{}", sent.body);
    let created = next_frame(&mut bob_ws).await;
    assert_eq!(created["event"], "MESSAGE_CREATE");
    assert_eq!(created["data"]["content"], "на связи");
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
