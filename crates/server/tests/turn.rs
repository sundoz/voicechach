//! Плохой TURN не должен поднять процесс: иначе клиент получит конфигурацию,
//! которую RTCPeerConnection отвергнет целиком, или секрет совпадёт с другим ключом.

mod common;

use server::{
    config::{TurnSettings, VoiceSettings},
    state::AppState,
};
use sqlx::PgPool;

fn turn(urls: &[&str], secret: &str) -> TurnSettings {
    TurnSettings {
        urls: urls.iter().map(|url| url.to_string()).collect(),
        secret: secret.to_string(),
        relay_only: false,
    }
}

fn voice(turn: Option<TurnSettings>, api_secret: &str) -> VoiceSettings {
    VoiceSettings {
        control_url: None,
        url: "wss://voice.example/livekit".into(),
        api_key: "testkey".into(),
        api_secret: api_secret.to_string(),
        turn,
    }
}

#[sqlx::test(migrations = "../../migrations")]
async fn rejected_turn_configuration_never_starts(pool: PgPool) {
    let base = common::test_settings();
    let livekit = "test-only-livekit-secret-0123456789";
    let ok_secret = "test-only-turn-secret-0123456789abcdef";
    let mut cases = Vec::new();

    let mut bad_url = base.clone();
    bad_url.voice = Some(voice(Some(turn(&["turn://host"], ok_secret)), livekit));
    cases.push(("TURN configuration requires TURN URIs", bad_url));

    let mut empty = base.clone();
    empty.voice = Some(voice(Some(turn(&[], ok_secret)), livekit));
    cases.push(("TURN configuration requires TURN URIs", empty));

    let mut short = base.clone();
    short.voice = Some(voice(
        Some(turn(&["turn:localhost:3478"], "too-short")),
        livekit,
    ));
    cases.push(("TURN requires a distinct secret", short));

    let mut same_jwt = base.clone();
    same_jwt.voice = Some(voice(
        Some(turn(&["turn:localhost:3478"], &base.auth.jwt_secret)),
        livekit,
    ));
    cases.push(("TURN requires a distinct secret", same_jwt));

    let mut same_livekit = base.clone();
    same_livekit.voice = Some(voice(
        Some(turn(&["turn:localhost:3478"], livekit)),
        livekit,
    ));
    cases.push(("TURN requires a distinct secret", same_livekit));

    let mut no_socket = base.clone();
    no_socket.sfu_turn = Some(turn(&["turns:example.org:5349?transport=tcp"], ok_secret));
    cases.push(("sfu_turn requires sfu_socket", no_socket));

    let mut sfu_bad_url = base.clone();
    sfu_bad_url.sfu_socket = Some("/tmp/voicechach-turn-test.sock".into());
    sfu_bad_url.sfu_turn = Some(turn(&["turns:host?transport=udp"], ok_secret));
    cases.push(("TURN configuration requires TURN URIs", sfu_bad_url));

    let mut sfu_reuses_livekit = base.clone();
    sfu_reuses_livekit.sfu_socket = Some("/tmp/voicechach-turn-test.sock".into());
    sfu_reuses_livekit.voice = Some(voice(None, livekit));
    sfu_reuses_livekit.sfu_turn = Some(turn(&["turn:localhost"], livekit));
    cases.push(("TURN requires a distinct secret", sfu_reuses_livekit));

    for (needle, settings) in cases {
        match AppState::with_pool(pool.clone(), &settings).await {
            Ok(_) => panic!("server started despite {needle}"),
            Err(error) => assert!(
                error.to_string().contains(needle),
                "{error} should mention {needle}"
            ),
        }
    }
}
