//! Local ICE-lite SFU. Only the API may open the private control socket.
//! Each socket owns one peer. EOF immediately removes it from the room.
use std::{
    collections::HashMap,
    net::IpAddr,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output, RtcConfig,
    change::SdpOffer,
    media::{Direction, MediaData, Mid},
    net::{Protocol, Receive},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UdpSocket, UnixListener, UnixStream},
    sync::mpsc,
    time::timeout,
};
use uuid::Uuid;

#[derive(Deserialize)]
struct Join {
    channel_id: Uuid,
    user_id: Uuid,
    username: String,
    can_speak: bool,
    sdp: String,
}

const CAPACITY: usize = 4;
type Packet = (usize, Arc<MediaData>);
struct Peer {
    user: Uuid,
    username: String,
    connected: bool,
    last_voice: Option<Instant>,
    tx: mpsc::Sender<Packet>,
}

#[derive(Clone, PartialEq, Serialize)]
struct Member {
    user_id: Uuid,
    username: String,
    speaking: bool,
}

// RFC 6464 levels are negative dBov. Hold briefly across syllables and silence.
const SPEECH_LEVEL: i8 = -45;
const HOLD: Duration = Duration::from_millis(400);
type Slots = [Option<Peer>; CAPACITY];
type Rooms = Arc<Mutex<HashMap<Uuid, Slots>>>;

struct Seat {
    rooms: Rooms,
    room: Uuid,
    index: usize,
}

impl Seat {
    fn enter(
        rooms: Rooms,
        room: Uuid,
        user: Uuid,
        username: String,
    ) -> Result<(Self, mpsc::Receiver<Packet>)> {
        let (tx, rx) = mpsc::channel(32);
        let index = {
            let mut map = rooms.lock().unwrap();
            let slots = map.entry(room).or_default();
            ensure!(
                !slots.iter().flatten().any(|peer| peer.user == user),
                "duplicate user"
            );
            let i = slots
                .iter()
                .position(Option::is_none)
                .ok_or_else(|| anyhow::anyhow!("room full"))?;
            slots[i] = Some(Peer {
                user,
                username,
                tx,
                connected: false,
                last_voice: None,
            });
            i
        };
        Ok((Self { rooms, room, index }, rx))
    }

    fn members(&self, now: Instant) -> Vec<Member> {
        let map = self.rooms.lock().unwrap();
        map[&self.room]
            .iter()
            .flatten()
            .filter(|p| p.connected)
            .map(|p| Member {
                user_id: p.user,
                username: p.username.clone(),
                speaking: p
                    .last_voice
                    .is_some_and(|t| now.saturating_duration_since(t) < HOLD),
            })
            .collect()
    }

    fn update(&self, change: impl FnOnce(&mut Peer)) {
        let mut map = self.rooms.lock().unwrap();
        change(
            map.get_mut(&self.room).unwrap()[self.index]
                .as_mut()
                .unwrap(),
        );
    }

    fn forward(&self, data: MediaData) {
        let data = Arc::new(data);
        let mut map = self.rooms.lock().unwrap();
        if data
            .ext_vals
            .audio_level
            .is_some_and(|level| level >= SPEECH_LEVEL)
        {
            map.get_mut(&self.room).unwrap()[self.index]
                .as_mut()
                .unwrap()
                .last_voice = Some(Instant::now());
        }
        for (i, slot) in map[&self.room].iter().enumerate() {
            if let Some(peer) = slot
                && peer.connected
                && i != self.index
            {
                // Each receiver reserves three m-lines, omitting its own seat.
                let output = self.index - usize::from(self.index > i);
                let _ = peer.tx.try_send((output, data.clone()));
            }
        }
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut map = self.rooms.lock().unwrap();
        let slots = map.get_mut(&self.room).unwrap();
        slots[self.index] = None;
        if slots.iter().all(Option::is_none) {
            map.remove(&self.room);
        }
    }
}

async fn read_join(stream: &mut UnixStream) -> Result<Join> {
    let len = stream.read_u32().await? as usize;
    ensure!(len <= 65536, "oversized control message");
    let mut buf = vec![0; len];
    stream.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

async fn peer(mut control: UnixStream, rooms: Rooms, ip: IpAddr) -> Result<()> {
    let join = timeout(Duration::from_secs(5), read_join(&mut control)).await??;
    let media: Vec<_> = join.sdp.lines().filter(|s| s.starts_with("m=")).collect();
    ensure!(
        media.len() == CAPACITY && media.iter().all(|s| s.starts_with("m=audio ")),
        "expected four audio tracks"
    );
    let offer = SdpOffer::from_sdp_string(&join.sdp)?;

    let socket = UdpSocket::bind((ip, 0)).await?;
    let addr = socket.local_addr()?;
    let start = Instant::now();
    let mut rtc = RtcConfig::new()
        .clear_codecs()
        .enable_opus(true, false)
        .set_ice_lite(true)
        .build(start);
    rtc.add_local_candidate(Candidate::host(addr, "udp")?);
    let answer = rtc.sdp_api().accept_offer(offer)?.to_sdp_string();
    let input = Mid::from("0");
    let outputs = ["1", "2", "3"].map(Mid::from);
    ensure!(
        rtc.media(input)
            .is_some_and(|m| m.direction() == Direction::RecvOnly)
            && outputs.iter().all(|&mid| rtc
                .media(mid)
                .is_some_and(|m| m.direction() == Direction::SendOnly)),
        "unexpected directions"
    );
    let (seat, mut incoming) = Seat::enter(rooms, join.channel_id, join.user_id, join.username)?;
    control.write_u32(answer.len() as u32).await?;
    control.write_all(answer.as_bytes()).await?;

    let mut roster = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(150));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut buf = [0u8; 2048];
    while rtc.is_alive() {
        let deadline = match rtc.poll_output()? {
            Output::Transmit(t) => {
                socket.send_to(&t.contents, t.destination).await?;
                continue;
            }
            Output::Event(Event::Connected) => {
                seat.update(|peer| peer.connected = true);
                continue;
            }
            Output::Event(Event::IceConnectionStateChange(IceConnectionState::Disconnected)) => {
                break;
            }
            Output::Event(event) => {
                if let Event::MediaData(data) = event
                    && join.can_speak
                    && data.mid == input
                {
                    seat.forward(data);
                }
                continue;
            }
            Output::Timeout(t) => t,
        };
        let deadline = if rtc.is_connected() {
            deadline
        } else {
            ensure!(start.elapsed() < Duration::from_secs(20), "ICE timed out");
            deadline.min(start + Duration::from_secs(20))
        };
        tokio::select! {
            _ = control.read_u8() => break,
            _ = tick.tick(), if rtc.is_connected() => {
                let next = seat.members(Instant::now());
                if next != roster {
                    let mut line = serde_json::to_vec(&next)?;
                    line.push(b'\n');
                    timeout(Duration::from_secs(1), control.write_all(&line)).await??;
                    roster = next;
                }
            }
            _ = tokio::time::sleep_until(deadline.into()) => rtc.handle_input(Input::Timeout(Instant::now()))?,
            result = socket.recv_from(&mut buf) => {
                let (n, source) = result?;
                let Ok(contents) = buf[..n].try_into() else { continue };
                let packet = Input::Receive(Instant::now(), Receive {
                    proto: Protocol::Udp, source, destination: addr, contents,
                });
                if rtc.accepts(&packet) { rtc.handle_input(packet)?; }
            }
            Some((slot, data)) = incoming.recv(), if rtc.is_connected() => {
                if let Some(writer) = rtc.writer(outputs[slot])
                    && let Some(pt) = writer.match_params(data.params) {
                    writer.write(pt, data.network_time, data.time, data.data.clone())?;
                }
            }
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    str0m::crypto::from_feature_flags().install_process_default();
    let path = PathBuf::from(std::env::var("APP__SFU_SOCKET")?);
    let ip: IpAddr = std::env::var("VOICE_IP")
        .unwrap_or_else(|_| "127.0.0.1".into())
        .parse()?;
    ensure!(
        !ip.is_unspecified(),
        "VOICE_IP must be a concrete interface address"
    );
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let rooms = Rooms::default();
    let mut peers = tokio::task::JoinSet::new();
    eprintln!("voice ready on {}", path.display());
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            _ = terminate.recv() => break,
            Some(result) = peers.join_next(), if !peers.is_empty() => {
                if let Err(error) = result {
                    eprintln!("voice task failed: {error}");
                }
            }
            result = listener.accept() => {
                let (stream, _) = result?;
                let rooms = rooms.clone();
                peers.spawn(async move {
                    if peer(stream, rooms, ip).await.is_err() {
                        eprintln!("voice session failed");
                    }
                });
            }
        }
    }
    drop(listener);
    peers.shutdown().await;
    std::fs::remove_file(path)?;
    Ok(())
}

#[test]
fn capacity_and_membership_are_scoped_to_a_room() {
    let rooms = Rooms::default();
    let room = Uuid::new_v4();
    let user = Uuid::new_v4();
    let mut seats = vec![Seat::enter(rooms.clone(), room, user, "alice".into()).unwrap()];
    assert!(Seat::enter(rooms.clone(), room, user, "alice".into()).is_err());
    for _ in 1..CAPACITY {
        seats.push(Seat::enter(rooms.clone(), room, Uuid::new_v4(), "other".into()).unwrap());
    }
    assert!(Seat::enter(rooms.clone(), room, Uuid::new_v4(), "other".into()).is_err());
    assert!(Seat::enter(rooms.clone(), Uuid::new_v4(), user, "alice".into()).is_ok());
    seats.clear();
    assert!(rooms.lock().unwrap().is_empty());
}

#[test]
fn roster_excludes_pending_peers_expires_speech_and_removes_departures() {
    let rooms = Rooms::default();
    let room = Uuid::new_v4();
    let (a, _rx) = Seat::enter(rooms.clone(), room, Uuid::new_v4(), "alice".into()).unwrap();
    let (b, _rx) = Seat::enter(rooms, room, Uuid::new_v4(), "bob".into()).unwrap();
    let now = Instant::now();
    a.update(|p| {
        p.connected = true;
        p.last_voice = Some(now);
    });
    assert_eq!(b.members(now).len(), 1);
    assert!(b.members(now)[0].speaking);
    assert!(!b.members(now + HOLD)[0].speaking);
    drop(a);
    assert!(b.members(now).is_empty());
}
