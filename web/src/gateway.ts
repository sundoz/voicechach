import { ensureAccess, type ChatMessage } from "./api";

export type Presence = {
  user_id: string;
  username: string;
  status: "online" | "offline";
};

type Handlers = {
  onStatus: (status: "connecting" | "live" | "offline") => void;
  onReady: (presences: Presence[]) => void;
  onPresence: (presence: Presence) => void;
  onTyping: (typing: { channel_id: string; user_id: string; username: string }) => void;
  onMessageCreate: (message: ChatMessage) => void;
  onMessageUpdate: (message: ChatMessage) => void;
  onMessageDelete: (id: string, channelId: string) => void;
  onLagged: (channelId: string) => void;
};

export type VoiceMember = { user_id: string; username: string; speaking: boolean };
type VoiceReply = { sdp: string; canSpeak: boolean } | { members: VoiceMember[] };
type VoiceHandler = (reply: VoiceReply | null) => void;

export type Gateway = {
  offer: (channelId: string, sdp: string, handler: VoiceHandler) => () => void;
  subscribe: (channelId: string | null) => void;
  typing: () => void;
  close: () => void;
};

const TYPING_GAP_MS = 3000;

export function connectGateway(handlers: Handlers): Gateway {
  let socket: WebSocket | null = null;
  let call: { id: string; handler: VoiceHandler } | null = null;
  let closed = false;
  let ready = false;
  let forceRefresh = false;
  let desired: string | null = null;
  let subscribed: string | null = null;
  let typingAt = 0;
  let attempt = 0;
  let retry: ReturnType<typeof setTimeout> | undefined;

  const send = (frame: unknown): void => {
    if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(frame));
  };

  const subscribeNow = (): void => {
    if (!ready) return;
    if (desired === subscribed) return;
    if (desired) send({ op: "subscribe", channel_id: desired });
    else if (subscribed) send({ op: "unsubscribe" });
  };

  const identify = (): void => {
    void ensureAccess(forceRefresh)
      .then((token) => {
        forceRefresh = false;
        send({ op: "identify", token });
      })
      .catch(() => {
        socket?.close();
      });
  };

  const open = (): void => {
    if (closed) return;
    handlers.onStatus("connecting");
    ready = false;
    subscribed = null;
    const url = `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/ws`;
    const ws = new WebSocket(url);
    socket = ws;
    ws.onopen = () => identify();
    ws.onmessage = (event) => {
      let frame: {
        op?: string;
        id?: string;
        sdp?: string;
        can_speak?: boolean;
        members?: VoiceMember[];
        code?: string;
        event?: string;
        data?: unknown;
        channel_id?: string;
        presences?: Presence[];
      };
      try {
        frame = JSON.parse(String(event.data)) as typeof frame;
      } catch {
        return;
      }
      if (call && frame.id === call.id) {
        if (frame.op === "voice_answer" && frame.sdp) {
          call.handler({ sdp: frame.sdp, canSpeak: frame.can_speak === true });
        } else if (frame.op === "voice_members" && frame.members) {
          call.handler({ members: frame.members });
        } else if (frame.op === "voice_ended" || frame.op === "voice_error") {
          call.handler(null);
          call = null;
        }
        return;
      }
      if (frame.op === "ready") {
        ready = true;
        attempt = 0;
        handlers.onStatus("live");
        handlers.onReady(frame.presences ?? []);
        subscribeNow();
        return;
      }
      if (frame.op === "subscribed") {
        subscribed = frame.channel_id ?? desired;
        return;
      }
      if (frame.op === "unsubscribed") {
        subscribed = null;
        return;
      }
      if (frame.op === "error" && frame.code === "unauthorized") {
        forceRefresh = true;
        return;
      }
      if (frame.op === "error" && frame.code === "lagged" && desired) {
        handlers.onLagged(desired);
        return;
      }
      if (frame.op !== "dispatch" || !frame.event) return;
      if (frame.event === "MESSAGE_CREATE") handlers.onMessageCreate(frame.data as ChatMessage);
      if (frame.event === "MESSAGE_UPDATE") handlers.onMessageUpdate(frame.data as ChatMessage);
      if (frame.event === "MESSAGE_DELETE") {
        const data = frame.data as { id: string; channel_id: string };
        handlers.onMessageDelete(data.id, data.channel_id);
      }
      if (frame.event === "TYPING") {
        handlers.onTyping(frame.data as { channel_id: string; user_id: string; username: string });
      }
      if (frame.event === "PRESENCE_UPDATE") handlers.onPresence(frame.data as Presence);
    };
    ws.onclose = () => {
      if (socket === ws) socket = null;
      ready = false;
      subscribed = null;
      call?.handler(null);
      call = null;
      if (closed) return;
      handlers.onStatus("offline");
      const delay = Math.min(1000 * 2 ** attempt, 10000);
      attempt += 1;
      retry = setTimeout(open, delay);
    };
  };

  open();
  const heartbeat = setInterval(() => send({ op: "heartbeat" }), 20000);

  return {
    offer(channelId, sdp, handler) {
      if (!ready || call || socket?.readyState !== WebSocket.OPEN) throw new Error("gateway busy");
      const id = crypto.randomUUID();
      call = { id, handler };
      send({ op: "voice_offer", channel_id: channelId, id, sdp });
      return () => {
        if (call?.id !== id) return;
        call = null;
        send({ op: "voice_leave", id });
      };
    },
    subscribe(channelId) {
      desired = channelId;
      subscribeNow();
    },
    typing() {
      if (!desired) return;
      const now = Date.now();
      if (now - typingAt < TYPING_GAP_MS) return;
      typingAt = now;
      send({ op: "typing", channel_id: desired });
    },
    close() {
      closed = true;
      clearInterval(heartbeat);
      clearTimeout(retry);
      socket?.close();
      socket = null;
    },
  };
}
