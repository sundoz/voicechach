//! A live control stream is the lease for one SFU peer.
use std::time::Duration;

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
    sync::mpsc,
    time::{interval, timeout},
};
use uuid::Uuid;

use crate::{chat, error::AppError, state::AppState, users::User};

#[derive(Default)]
pub(super) struct Call(Option<ActiveCall>);

struct ActiveCall {
    id: Uuid,
    events: mpsc::Receiver<Vec<Value>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for ActiveCall {
    fn drop(&mut self) {
        self.task.abort();
    }
}

// The control stream must close on revocation even if WebSocket writes stall.
async fn monitor(
    stream: UnixStream,
    db: sqlx::PgPool,
    user: Uuid,
    channel: Uuid,
    can_speak: bool,
    events: mpsc::Sender<Vec<Value>>,
) {
    let mut lines = BufReader::new(stream).lines();
    // The first tick rechecks permissions after SDP negotiation.
    let mut checks = interval(Duration::from_secs(2));
    checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = checks.tick() => {
                let check = chat::readable_channel(&db, user, channel);
                match timeout(Duration::from_secs(1), check).await {
                    Ok(Ok((room, access))) if room.kind == "voice"
                        && (!can_speak || access.allows(chat::SEND_MESSAGES)) => {}
                    Ok(Ok(_)) | Ok(Err(AppError::Forbidden | AppError::NotFound)) => break,
                    _ => {
                        tracing::warn!(%channel, "SFU access check failed");
                        break;
                    }
                }
            }
            line = lines.next_line() => {
                let Ok(Some(line)) = line else { break };
                let Ok(members) = serde_json::from_str(&line) else { break };
                if events.try_send(members).is_err() {
                    break;
                }
            }
        }
    }
}

impl Call {
    pub async fn offer(
        &mut self,
        state: &AppState,
        user: &User,
        channel: Uuid,
        id: Uuid,
        sdp: String,
    ) -> Value {
        match self.connect(state, user, channel, id, sdp).await {
            Ok((answer, can_speak)) => json!({
                "op":"voice_answer","id":id,"sdp":answer,"can_speak":can_speak
            }),
            Err(err) => {
                let code = match err {
                    AppError::Forbidden | AppError::NotFound => "forbidden",
                    AppError::BadRequest(_) => "bad_request",
                    _ => "unavailable",
                };
                json!({"op":"voice_error","id":id,"code":code})
            }
        }
    }

    async fn connect(
        &mut self,
        state: &AppState,
        user: &User,
        channel: Uuid,
        id: Uuid,
        sdp: String,
    ) -> Result<(String, bool), AppError> {
        let path = state
            .sfu_socket
            .as_ref()
            .ok_or_else(|| AppError::Unavailable("SFU disabled".into()))?;
        if self.0.is_some() || sdp.len() > 24 * 1024 {
            return Err(AppError::BadRequest("invalid offer".into()));
        }
        let (channel, access) = chat::readable_channel(&state.db, user.id, channel).await?;
        if channel.kind != "voice" {
            return Err(AppError::BadRequest("voice channel required".into()));
        }
        let request = json!({
            "channel_id":channel.id, "user_id":user.id,"username":user.username,
            "can_speak":access.allows(chat::SEND_MESSAGES), "sdp":sdp
        })
        .to_string();
        let exchange = async {
            let mut stream = UnixStream::connect(path).await?;
            stream.write_u32(request.len() as u32).await?;
            stream.write_all(request.as_bytes()).await?;
            let size = stream.read_u32().await? as usize;
            anyhow::ensure!(size <= 32768, "oversized SDP answer");
            let mut bytes = vec![0; size];
            stream.read_exact(&mut bytes).await?;
            Ok::<_, anyhow::Error>((stream, String::from_utf8(bytes)?))
        };
        let (stream, answer) = timeout(Duration::from_secs(4), exchange)
            .await
            .map_err(|_| AppError::Unavailable("SFU timeout".into()))??;
        let can_speak = access.allows(chat::SEND_MESSAGES);
        let (tx, events) = mpsc::channel(16);
        let task = tokio::spawn(monitor(
            stream,
            state.db.clone(),
            user.id,
            channel.id,
            can_speak,
            tx,
        ));
        self.0 = Some(ActiveCall { id, events, task });
        Ok((answer, can_speak))
    }

    pub fn leave(&mut self, id: Uuid) {
        if self.0.as_ref().is_some_and(|active| active.id == id) {
            self.0 = None;
        }
    }

    pub async fn next_event(&mut self) -> Value {
        let Some(active) = &mut self.0 else {
            return std::future::pending().await;
        };
        let id = active.id;
        if let Some(members) = active.events.recv().await {
            return json!({"op":"voice_members","id":id,"members":members});
        }
        self.0 = None;
        json!({"op":"voice_ended","id":id})
    }
}
