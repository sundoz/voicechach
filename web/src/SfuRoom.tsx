import { useEffect, useRef, useState, type RefObject } from "react";
import { sfuIce } from "./api";
import type { Gateway, VoiceMember } from "./gateway";

type Props = { channelId: string; gateway: RefObject<Gateway | null> };

export function SfuRoom({ channelId, gateway }: Props) {
  const sender = useRef<RTCRtpSender | null>(null);
  const output = useRef<HTMLDivElement>(null);
  const [members, setMembers] = useState<VoiceMember[]>([]);
  const [joined, setJoined] = useState(false);
  const [connected, setConnected] = useState(false);
  const [canSpeak, setCanSpeak] = useState(false);
  const [mic, setMic] = useState(false);
  const [busy, setBusy] = useState(false);
  const [deaf, setDeaf] = useState(false);
  const [blocked, setBlocked] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    if (!joined) return;
    const container = output.current!;
    let peer: RTCPeerConnection | undefined;
    let leave: (() => void) | undefined;
    let disposed = false;
    function fail() {
      if (disposed) return;
      setError("Не удалось сохранить соединение с голосовым сервером. Попробуйте войти снова.");
      setJoined(false);
    }
    const timer = window.setTimeout(fail, 20000);
    async function connect() {
      const config = await sfuIce(channelId);
      if (disposed) return;
      const pc = new RTCPeerConnection({ ...config, bundlePolicy: "max-bundle" });
      peer = pc;
      pc.onconnectionstatechange = () => {
        if (disposed) return;
        if (pc.connectionState === "failed" || pc.connectionState === "disconnected") fail();
        if (pc.connectionState === "connected") {
          clearTimeout(timer);
          setConnected(true);
        }
      };
      pc.ontrack = ({ track }) => {
        if (disposed) return;
        const audio = document.createElement("audio");
        audio.srcObject = new MediaStream([track]);
        audio.muted = container.dataset.deaf === "true";
        container.append(audio);
        void audio.play().catch(() => { if (!disposed) setBlocked(true); });
      };
      // One outgoing microphone and a fixed receiver for each other seat.
      sender.current = pc.addTransceiver("audio", { direction: "sendonly" }).sender;
      for (let i = 0; i < 3; i++) pc.addTransceiver("audio", { direction: "recvonly" });
      function submit() {
        if (disposed || leave || pc.iceGatheringState !== "complete") return;
        const sdp = pc.localDescription?.sdp;
        if (!sdp || !gateway.current) return fail();
        try {
          leave = gateway.current.offer(channelId, sdp, answer => {
            if (disposed) return;
            if (!answer) return fail();
            if ("members" in answer) {
              setMembers(answer.members);
              return;
            }
            setCanSpeak(answer.canSpeak);
            void pc.setRemoteDescription({ type: "answer", sdp: answer.sdp }).catch(fail);
          });
        } catch { fail(); }
      }
      pc.onicegatheringstatechange = submit;
      void pc.setLocalDescription().then(submit).catch(fail);
    }
    void connect().catch(fail);
    return () => {
      disposed = true;
      clearTimeout(timer);
      sender.current?.track?.stop();
      sender.current = null;
      peer?.close();
      setMembers([]);
      leave?.();
      for (const audio of container.querySelectorAll("audio")) audio.srcObject = null;
      container.replaceChildren();
      setConnected(false);
      setBusy(false);
      setBlocked(false);
      setMic(false);
    };
  }, [joined, channelId, gateway]);

  async function toggleMic() {
    const tx = sender.current;
    if (!tx || busy) return;
    setBusy(true);
    setError("");
    let track: MediaStreamTrack | undefined;
    try {
      if (tx.track) {
        tx.track.stop();
        setMic(false);
        await tx.replaceTrack(null);
      } else {
        [track] = (await navigator.mediaDevices.getUserMedia({ audio: true })).getAudioTracks();
        if (sender.current !== tx) return;
        await tx.replaceTrack(track);
        if (sender.current === tx) setMic(true);
      }
    } catch {
      track?.stop();
      if (sender.current === tx) setError("Проверьте доступ к микрофону.");
    } finally {
      if (sender.current !== tx) track?.stop();
      else setBusy(false);
    }
  }

  return <section className="voice">
    <div ref={output} data-deaf={deaf} />
    <p className="hint">{connected ? `В канале · ${members.length} из 4` : "Голосовой канал · до 4 участников"}</p>
    {members.map(member => (
      <p key={member.user_id} className={member.speaking ? "speaking" : ""}>
        {member.username}{member.speaking && " · говорит"}
      </p>
    ))}
    {!joined ? <button className="submit" onClick={() => {
      setError("");
      setJoined(true);
    }}>Войти в голосовой канал</button> : <div className="voice-controls">
      {!connected ? <span>Подключаемся…</span> : <>
        {canSpeak ? <button disabled={busy} onClick={toggleMic}>
          {mic ? "Выключить микрофон" : "Включить микрофон"}
        </button> : <span>Только прослушивание</span>}
        <button onClick={() => {
          output.current?.querySelectorAll("audio").forEach(el => { el.muted = !deaf; });
          setDeaf(!deaf);
        }}>{deaf ? "Включить звук" : "Выключить звук"}</button>
        {blocked && !deaf && <button onClick={() => void Promise.all(
          Array.from(output.current!.querySelectorAll("audio"), el => el.play()),
        )
          .then(() => setBlocked(false)).catch(() => setError("Браузер заблокировал звук."))}>
          Разрешить звук
        </button>}
      </>}
      <button onClick={() => setJoined(false)}>Выйти из звонка</button>
    </div>}
    {error && <p role="alert" className="error">{error}</p>}
  </section>;
}
