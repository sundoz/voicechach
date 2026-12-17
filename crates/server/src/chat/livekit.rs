//! LiveKit room names are disposable. The guild lock serializes provisioning
//! and revocation. LiveKit must have room.auto_create disabled.
use std::time::Duration;

use futures_util::{StreamExt, stream};
use serde_json::json;
use sqlx::PgConnection;
use uuid::Uuid;

use crate::{
    config::VoiceSettings,
    error::{AppError, AppResult},
};

fn unavailable() -> AppError {
    AppError::Unavailable("LiveKit room service unavailable".into())
}

async fn room_rpc(voice: &VoiceSettings, room: Uuid, create: bool) -> AppResult<()> {
    let base = voice
        .control_url
        .clone()
        .unwrap_or_else(|| voice.url.replacen("ws", "http", 1));
    let (method, body) = if create {
        ("CreateRoom", json!({"name":room}))
    } else {
        ("DeleteRoom", json!({"room":room}))
    };
    let now = chrono::Utc::now().timestamp();
    let token = jsonwebtoken::encode(
        &jsonwebtoken::Header::default(),
        &json!({"iss":voice.api_key, "iat":now, "exp":now+30, "video":{"roomCreate":true}}),
        &jsonwebtoken::EncodingKey::from_secret(voice.api_secret.as_bytes()),
    )
    .map_err(anyhow::Error::from)?;
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(anyhow::Error::from)?
        .post(format!(
            "{}/twirp/livekit.RoomService/{method}",
            base.trim_end_matches('/')
        ))
        .bearer_auth(token)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| unavailable())?;
    let status = response.status();
    let bytes = response.bytes().await.map_err(|_| unavailable())?;
    let reply: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
    if status.is_success() && (!create || reply["name"] == room.to_string())
        || (!create && status == reqwest::StatusCode::NOT_FOUND && reply["code"] == "not_found")
    {
        return Ok(());
    }
    tracing::warn!(%status, method, "LiveKit room operation failed");
    Err(unavailable())
}

pub(super) async fn provision(
    db: &mut PgConnection,
    voice: &VoiceSettings,
    channel: Uuid,
) -> AppResult<Uuid> {
    let room = sqlx::query_scalar::<_, Uuid>(
        "UPDATE channels SET livekit_room = COALESCE(livekit_room, $2)
         WHERE id = $1 RETURNING livekit_room",
    )
    .bind(channel)
    .bind(Uuid::new_v4())
    .fetch_one(db)
    .await?;
    room_rpc(voice, room, true).await?;
    Ok(room)
}

pub(super) async fn revoke(
    db: &mut PgConnection,
    voice: Option<&VoiceSettings>,
    guild: Uuid,
    role: Uuid,
    removed: i64,
) -> AppResult<()> {
    // Roles are additive. Do not interrupt calls if another role still
    // supplies every removed bit, or the edited role has no members.
    let affected = sqlx::query_scalar::<_, bool>(
        r#"SELECT EXISTS (
            SELECT 1 FROM member_roles mr
            JOIN roles r ON r.id = mr.role_id
            JOIN guilds g ON g.id = mr.guild_id
            WHERE mr.guild_id = $1 AND mr.user_id <> g.owner_id
            GROUP BY mr.user_id
            HAVING bool_or(mr.role_id = $2)
               AND (bit_or(CASE WHEN mr.role_id = $2 THEN 0 ELSE r.permissions END) & $3) <> $3
        )"#,
    )
    .bind(guild)
    .bind(role)
    .bind(removed)
    .fetch_one(&mut *db)
    .await?;
    if !affected {
        return Ok(());
    }
    let rooms = sqlx::query_scalar::<_, Uuid>(
        "SELECT livekit_room FROM channels WHERE guild_id = $1 AND livekit_room IS NOT NULL",
    )
    .bind(guild)
    .fetch_all(&mut *db)
    .await?;
    if rooms.is_empty() {
        return Ok(());
    }
    let voice = voice.ok_or_else(unavailable)?;
    // Save the names already retired even when a different RPC fails.
    // A retry then only contacts rooms that still have a mapping.
    let count = rooms.len();
    let mut closed = Vec::with_capacity(count);
    let mut pending = stream::iter(rooms)
        .map(|room| async move { room_rpc(voice, room, false).await.map(|_| room) })
        .buffer_unordered(4);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while let Ok(Some(result)) = tokio::time::timeout_at(deadline, pending.next()).await {
        if let Ok(room) = result {
            closed.push(room);
        }
    }
    sqlx::query(
        "UPDATE channels SET livekit_room = NULL WHERE guild_id = $1 AND livekit_room = ANY($2)",
    )
    .bind(guild)
    .bind(&closed)
    .execute(db)
    .await?;
    if closed.len() != count {
        return Err(unavailable());
    }
    Ok(())
}
