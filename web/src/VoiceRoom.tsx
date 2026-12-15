import { useEffect, useRef, useState } from "react";
import type { Room } from "livekit-client";
import { ApiError, explain, voiceTicket } from "./api";

type Member = { id: string; name: string; speaking: boolean; mic: boolean };

export function VoiceRoom({ channelId }: { channelId: string }) {
  const current = useRef<Room | null>(null);
  const audio = useRef<HTMLDivElement>(null);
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
    const container = audio.current!;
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
          const element = track.attach();
          element.muted = container.dataset.deaf === "true";
          container.append(element);
        })
        .on(RoomEvent.TrackUnsubscribed, track => track.detach().forEach(el => el.remove()))
        .on(RoomEvent.AudioPlaybackStatusChanged, () => setBlocked(!client.canPlaybackAudio))
        .on(RoomEvent.Reconnecting, () => setStatus("retrying"))
        .on(RoomEvent.Reconnected, () => { refresh(); setStatus("connected"); })
        .on(RoomEvent.Disconnected, () => {
          if (!disposed) {
            setError("Соединение прервано. Войдите снова.");
            setJoined(false);
          }
        });
      await client.connect(ticket.url, ticket.token);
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
      void room?.disconnect();
      container.replaceChildren();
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
    <div ref={audio} data-deaf={deaf} />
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
          <button onClick={() => {
            audio.current?.querySelectorAll("audio").forEach(el => { el.muted = !deaf; });
            setDeaf(!deaf);
          }}>{deaf ? "Включить звук" : "Выключить звук"}</button>
          {blocked && <button onClick={() => void current.current?.startAudio().catch(() =>
            setError("Браузер заблокировал звук."))}>Разрешить звук</button>}
        </>}
        <button onClick={() => setJoined(false)}>Выйти из звонка</button>
      </div>
    </>}
    {error && <p role="alert" className="error">{error}</p>}
  </section>;
}
