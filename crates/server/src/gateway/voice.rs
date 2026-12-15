//! A live control stream is the lease for one SFU peer.
use std::time::Duration;

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Lines},
    net::UnixStream,
    time::timeout,
};
use uuid::Uuid;

use crate::{chat, error::AppError, state::AppState, users::User};

#[derive(Default)]
pub(super) struct Call(Option<(Uuid, Lines<BufReader<UnixStream>>)>);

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
        self.0 = Some((id, BufReader::new(stream).lines()));
        Ok((answer, access.allows(chat::SEND_MESSAGES)))
    }

    pub fn leave(&mut self, id: Uuid) {
        if self.0.as_ref().is_some_and(|(active, _)| *active == id) {
            self.0 = None;
        }
    }

    // next_line retains partial frames when another select! branch wins.
    pub async fn next_event(&mut self) -> Value {
        let Some((id, stream)) = &mut self.0 else {
            return std::future::pending().await;
        };
        let id = *id;
        if let Ok(Some(line)) = stream.next_line().await
            && let Ok(members) = serde_json::from_str::<Vec<Value>>(&line)
        {
            return json!({"op":"voice_members","id":id,"members":members});
        }
        self.0 = None;
        json!({"op":"voice_ended","id":id})
    }
}
