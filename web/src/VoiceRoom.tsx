import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { RemoteTrack, Room } from "livekit-client";
import { ApiError, explain, voiceTicket } from "./api";

type Member = { id: string; name: string; speaking: boolean; mic: boolean };

// LiveKit снимает muted в startAudio(). Пока звук выключен, трек отсоединён.
function ParticipantAudio({ track }: { track: RemoteTrack }) {
  const ref = useRef<HTMLAudioElement>(null);
  useLayoutEffect(() => {
    const element = ref.current!;
    track.attach(element);
    return () => { track.detach(element); };
  }, [track]);
  return <audio ref={ref} autoPlay />;
}

export function VoiceRoom({ channelId }: { channelId: string }) {
  const current = useRef<Room | null>(null);
  const [tracks, setTracks] = useState<RemoteTrack[]>([]);
  const [status, setStatus] = useState<"idle" | "joining" | "connected" | "retrying">("idle");
  const [members, setMembers] = useState<Member[]>([]);
  const [canSpeak, setCanSpeak] = useState(false);
  const [busy, setBusy] = useState(false);
  const [deaf, setDeaf] = useState(false);
  const [blocked, setBlocked] = useState(false);
  const [error, setError] = useState("");
  const [joined, setJoined] = useState(false);

  useEffect(() => {
    if (!joined) return;
    let disposed = false;
    let room: Room | undefined;
    setStatus("joining");
    setError("");
    setDeaf(false);
    setBlocked(false);
    setBusy(false);

    async function connect() {
      const [ticket, { Room, RoomEvent }] = await Promise.all([
        voiceTicket(channelId), import("livekit-client"),
      ]);
      if (disposed) return;
      const client = new Room();
      room = current.current = client;
      setCanSpeak(ticket.can_speak);
      function refresh() {
        if (disposed) return;
        setMembers([client.localParticipant, ...client.remoteParticipants.values()].map(p => ({
          id: p.identity, name: p.name || p.identity,
          speaking: p.isSpeaking, mic: p.isMicrophoneEnabled,
        })));
      }
      client.on(RoomEvent.ParticipantConnected, refresh)
        .on(RoomEvent.ParticipantDisconnected, refresh)
        .on(RoomEvent.ActiveSpeakersChanged, refresh)
        .on(RoomEvent.TrackMuted, refresh)
        .on(RoomEvent.TrackUnmuted, refresh)
        .on(RoomEvent.TrackPublished, refresh)
        .on(RoomEvent.TrackUnpublished, refresh)
        .on(RoomEvent.LocalTrackPublished, refresh)
        .on(RoomEvent.LocalTrackUnpublished, refresh)
        .on(RoomEvent.TrackSubscribed, track => {
          if (disposed || track.kind !== "audio") return;
          setTracks(previous => previous.includes(track) ? previous : [...previous, track]);
        })
        .on(RoomEvent.TrackUnsubscribed, track => {
          if (!disposed) setTracks(previous => previous.filter(item => item !== track));
        })
        .on(RoomEvent.AudioPlaybackStatusChanged, () => setBlocked(!client.canPlaybackAudio))
        .on(RoomEvent.Reconnecting, () => setStatus("retrying"))
        .on(RoomEvent.Reconnected, () => { refresh(); setStatus("connected"); })
        .on(RoomEvent.Disconnected, () => {
          if (!disposed) {
            setError("Соединение прервано. Войдите снова.");
            setJoined(false);
          }
        });
      const turn = ticket.turn;
      const options: { rtcConfig: RTCConfiguration } | undefined = turn ? {
        rtcConfig: {
          iceServers: [{ urls: turn.urls, username: turn.username, credential: turn.credential }],
          iceTransportPolicy: turn.relay_only ? "relay" : "all",
        },
      } : undefined;
      await client.connect(ticket.url, ticket.token, options);
      if (disposed) { await client.disconnect(); return; }
      refresh();
      setBlocked(!client.canPlaybackAudio);
      setStatus("connected");
    }

    void connect().catch(cause => {
      if (disposed) return;
      setError(cause instanceof ApiError
        ? cause.status === 503 ? "Голосовой сервер не настроен." : explain(cause)
        : "Не удалось подключиться к голосовому серверу.");
      setJoined(false);
    });
    return () => {
      disposed = true;
      current.current = null;
      room?.removeAllListeners();
      // disconnect() может ждать сигналинг. Останавливаем захват сразу.
      room?.localParticipant.audioTrackPublications.forEach(p => p.track?.stop());
      void room?.disconnect();
      setTracks([]);
      setMembers([]);
      setStatus("idle");
    };
  }, [channelId, joined]);

  async function toggleMic() {
    const room = current.current;
    if (!room || busy) return;
    setBusy(true);
    setError("");
    try {
      await room.localParticipant.setMicrophoneEnabled(!room.localParticipant.isMicrophoneEnabled);
      if (room !== current.current) room.localParticipant.audioTrackPublications.forEach(p => p.track?.stop());
    } catch {
      if (room === current.current) setError("Проверьте доступ к микрофону.");
    } finally {
      if (room === current.current) setBusy(false);
    }
  }

  return <section className="voice">
    {joined && !deaf && tracks.map(track => <ParticipantAudio key={track.sid} track={track} />)}
    {!joined ? <>
      <p className="hint">При входе микрофон выключен. Смена канала завершит звонок.</p>
      <button className="submit" onClick={() => setJoined(true)}>Войти в голосовой канал</button>
    </> : <>
      <p role="status">{status === "connected" ? `В канале · ${members.length}`
        : status === "retrying" ? "Восстанавливаем связь…" : "Подключаемся…"}</p>
      {members.map((m, i) => <p key={m.id} className={m.speaking ? "speaking" : ""}>
        {m.name}{i === 0 && " (вы)"} · {m.speaking ? "говорит" : m.mic ? "слушает" : "микрофон выключен"}
      </p>)}
      <div className="voice-controls">
        {status === "connected" && <>
          {canSpeak ? <button disabled={busy} onClick={toggleMic}>
            {members[0]?.mic ? "Выключить микрофон" : "Включить микрофон"}
          </button> : <span>Только прослушивание</span>}
          <button onClick={() => setDeaf(value => !value)}>
            {deaf ? "Включить звук" : "Выключить звук"}
          </button>
          {blocked && !deaf && <button onClick={() => void current.current?.startAudio().catch(() =>
            setError("Браузер заблокировал звук."))}>Разрешить звук</button>}
        </>}
        <button onClick={() => setJoined(false)}>Выйти из звонка</button>
      </div>
    </>}
    {error && <p role="alert" className="error">{error}</p>}
  </section>;
}
