import { SfuRoom } from "./SfuRoom";
import { VoiceRoom } from "./VoiceRoom";
import { useEffect, useLayoutEffect, useRef, useState, type FormEvent } from "react";

import {
  createChannel,
  createGuild,
  deleteMessage,
  editMessage,
  explain,
  joinGuild,
  listChannels,
  listGuilds,
  listMessages,
  logout,
  sendMessage,
  type Channel,
  type ChatMessage,
  type Guild,
  type User,
} from "./api";
import { connectGateway, type Gateway, type Presence } from "./gateway";
import { Health } from "./Health";

type ScrollMode = "bottom" | "preserve" | "none";

export function ChatScreen({
  user,
  apiReady,
  onLogout,
}: {
  user: User;
  apiReady: boolean;
  onLogout: () => void;
}) {
  const [guilds, setGuilds] = useState<Guild[]>([]);
  const [channels, setChannels] = useState<Channel[]>([]);
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [guildId, setGuildId] = useState<string | null>(null);
  const [channelId, setChannelId] = useState<string | null>(null);
  const [nextBefore, setNextBefore] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [guildName, setGuildName] = useState("");
  const [inviteCode, setInviteCode] = useState("");
  const [channelName, setChannelName] = useState("");
  const [channelKind, setChannelKind] = useState("text");
  const [draft, setDraft] = useState("");
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState("");
  const [socket, setSocket] = useState<"connecting" | "live" | "offline">("connecting");
  const [online, setOnline] = useState<Record<string, string>>({});
  const [typing, setTyping] = useState<Record<string, string>>({});

  const busyRef = useRef(false);
  const ticket = useRef(0);
  const channelRef = useRef<string | null>(null);
  const gatewayRef = useRef<Gateway | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const scrollMode = useRef<ScrollMode>("bottom");
  const preserveHeight = useRef(0);

  const guild = guilds.find((item) => item.id === guildId) ?? null;
  const channel = channels.find((item) => item.id === channelId) ?? null;
  channelRef.current = channelId;

  function claim(): () => boolean {
    const mine = ++ticket.current;
    return () => ticket.current === mine;
  }

  async function run(action: () => Promise<void>): Promise<void> {
    if (busyRef.current) return;
    busyRef.current = true;
    setBusy(true);
    setError("");
    try {
      await action();
    } catch (cause) {
      setError(explain(cause));
    } finally {
      busyRef.current = false;
      setBusy(false);
    }
  }

  async function showChannel(id: string, kind: string, still: () => boolean): Promise<void> {
    if (kind !== "text") {
      if (!still()) return;
      setChannelId(id);
      setEditingId(null);
      setMessages([]);
      setNextBefore(null);
      return;
    }
    const page = await listMessages(id);
    if (!still()) return;
    setChannelId(id);
    setEditingId(null);
    scrollMode.current = "bottom";
    setMessages(page.messages.slice().reverse());
    setNextBefore(page.next_before);
  }

  async function showGuild(id: string, still: () => boolean): Promise<void> {
    const nextChannels = await listChannels(id);
    if (!still()) return;
    setGuildId(id);
    setChannels(nextChannels);
    const next = nextChannels.find((item) => item.kind === "text") ?? nextChannels[0];
    if (!next) {
      setChannelId(null);
      setMessages([]);
      setNextBefore(null);
      return;
    }
    await showChannel(next.id, next.kind, still);
  }

  useEffect(() => {
    let cancelled = false;
    const current = claim();
    const still = () => !cancelled && current();
    void (async () => {
      try {
        const list = await listGuilds();
        if (!still()) return;
        setGuilds(list);
        if (list[0]) await showGuild(list[0].id, still);
      } catch (cause) {
        if (still()) setError(explain(cause));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    const timers = new Set<number>();
    const gateway = connectGateway({
      onStatus: setSocket,
      onReady: (presences) => setOnline(presenceMap(presences)),
      onPresence: (presence) => {
        setOnline((current) => applyPresence(current, presence));
      },
      onTyping: (event) => {
        if (event.channel_id !== channelRef.current || event.user_id === user.id) return;
        setTyping((current) => ({ ...current, [event.user_id]: event.username }));
        const timer = window.setTimeout(() => {
          timers.delete(timer);
          setTyping((current) => {
            if (!(event.user_id in current)) return current;
            const next = { ...current };
            delete next[event.user_id];
            return next;
          });
        }, 5000);
        timers.add(timer);
      },
      onMessageCreate: (message) => {
        if (message.channel_id !== channelRef.current) return;
        const node = listRef.current;
        const stick = !node || node.scrollHeight - node.scrollTop - node.clientHeight < 80;
        if (stick) scrollMode.current = "bottom";
        setMessages((current) =>
          current.some((item) => item.id === message.id) ? current : [...current, message],
        );
      },
      onMessageUpdate: (message) => {
        if (message.channel_id !== channelRef.current) return;
        setMessages((current) => current.map((item) => (item.id === message.id ? message : item)));
      },
      onMessageDelete: (id, channelId) => {
        if (channelId !== channelRef.current) return;
        setMessages((current) => current.filter((item) => item.id !== id));
      },
      onLagged: (channelId) => {
        void listMessages(channelId)
          .then((page) => {
            if (channelRef.current !== channelId) return;
            scrollMode.current = "bottom";
            setMessages(page.messages.slice().reverse());
            setNextBefore(page.next_before);
          })
          .catch((cause: unknown) => setError(explain(cause)));
      },
    });
    gatewayRef.current = gateway;
    return () => {
      for (const timer of timers) window.clearTimeout(timer);
      gateway.close();
      gatewayRef.current = null;
    };
  }, [user.id]);

  useEffect(() => {
    setTyping({});
    const id = channel?.kind === "text" ? channel.id : null;
    gatewayRef.current?.subscribe(id);
  }, [user.id, channel?.id, channel?.kind]);

  useLayoutEffect(() => {
    const node = listRef.current;
    if (!node) return;
    if (scrollMode.current === "bottom") node.scrollTop = node.scrollHeight;
    if (scrollMode.current === "preserve") node.scrollTop += node.scrollHeight - preserveHeight.current;
    scrollMode.current = "none";
  }, [messages, channelId]);

  async function submitGuild(event: FormEvent): Promise<void> {
    event.preventDefault();
    const name = guildName;
    await run(async () => {
      const still = claim();
      const created = await createGuild(name);
      const list = await listGuilds();
      setGuilds(list);
      setGuildName("");
      if (!still()) return;
      await showGuild(created.id, still);
    });
  }

  async function submitJoin(event: FormEvent): Promise<void> {
    event.preventDefault();
    const code = inviteCode;
    await run(async () => {
      const still = claim();
      const joined = await joinGuild(code);
      const list = await listGuilds();
      setGuilds(list);
      setInviteCode("");
      if (!still()) return;
      await showGuild(joined.id, still);
    });
  }

  async function submitChannel(event: FormEvent): Promise<void> {
    event.preventDefault();
    if (!guildId) return;
    const name = channelName;
    const kind = channelKind;
    const target = guildId;
    await run(async () => {
      const still = claim();
      const created = await createChannel(target, name, kind);
      setChannelName("");
      setChannelKind("text");
      const next = await listChannels(target);
      if (!still()) return;
      setChannels(next);
      await showChannel(created.id, created.kind, still);
    });
  }

  async function submitMessage(event: FormEvent): Promise<void> {
    event.preventDefault();
    if (!channelId) return;
    const content = draft;
    const target = channelId;
    await run(async () => {
      const still = claim();
      const created = await sendMessage(target, content);
      if (!still() || channelRef.current !== target) return;
      scrollMode.current = "bottom";
      setMessages((current) =>
        current.some((item) => item.id === created.id) ? current : [...current, created],
      );
      setDraft("");
    });
  }

  async function saveEdit(messageId: string): Promise<void> {
    if (!channelId) return;
    const content = editDraft;
    const target = channelId;
    await run(async () => {
      const still = claim();
      const updated = await editMessage(target, messageId, content);
      if (!still() || channelRef.current !== target) return;
      setMessages((current) => current.map((item) => (item.id === updated.id ? updated : item)));
      setEditingId(null);
    });
  }

  async function removeMessage(messageId: string): Promise<void> {
    if (!channelId) return;
    const target = channelId;
    await run(async () => {
      const still = claim();
      await deleteMessage(target, messageId);
      if (!still() || channelRef.current !== target) return;
      setMessages((current) => current.filter((item) => item.id !== messageId));
    });
  }

  async function loadOlder(): Promise<void> {
    if (!channel || !nextBefore) return;
    const cursor = nextBefore;
    const target = channel.id;
    await run(async () => {
      const still = claim();
      const page = await listMessages(target, cursor);
      if (!still() || channelRef.current !== target) return;
      preserveHeight.current = listRef.current?.scrollHeight ?? 0;
      scrollMode.current = "preserve";
      setMessages((current) => [...page.messages.slice().reverse(), ...current]);
      setNextBefore(page.next_before);
    });
  }

  const typingNames = Object.entries(typing)
    .filter(([id]) => id !== user.id)
    .map(([, name]) => name);
  const onlineNames = Object.entries(online)
    .filter(([id]) => id !== user.id)
    .map(([, name]) => name);
  const liveLine = typingNames.length
    ? `${typingNames.join(", ")} печатает…`
    : onlineNames.length
      ? `в сети: ${onlineNames.join(", ")}`
      : socket === "offline"
        ? "нет связи с событиями"
        : "";

  return (
    <div className="chat-shell">
      <aside className="col">
        <div className="col-head">
          <p className="mark">
            voice<span>chach</span>
          </p>
          <Health apiReady={apiReady} />
        </div>
        <div className="col-scroll">
          {guilds.length === 0 ? (
            <p className="hint">Пока нет серверов. Создайте свой или войдите по коду.</p>
          ) : (
            guilds.map((item) => (
              <button
                key={item.id}
                type="button"
                className="nav"
                aria-current={item.id === guildId ? "true" : undefined}
                onClick={() => {
                  const still = claim();
                  void showGuild(item.id, still).catch((cause: unknown) => {
                    if (still()) setError(explain(cause));
                  });
                }}
              >
                {item.name}
              </button>
            ))
          )}
        </div>
        <div className="col-foot">
          <form
            className="stack"
            onSubmit={(event) => {
              void submitGuild(event);
            }}
          >
            <input
              maxLength={80}
              placeholder="новый сервер"
              aria-label="название сервера"
              autoComplete="off"
              required
              value={guildName}
              onChange={(event) => setGuildName(event.target.value)}
            />
            <button className="submit" type="submit" disabled={busy}>
              создать сервер
            </button>
          </form>
          <form
            className="stack"
            onSubmit={(event) => {
              void submitJoin(event);
            }}
          >
            <input
              maxLength={32}
              placeholder="код приглашения"
              aria-label="код приглашения"
              autoComplete="off"
              required
              value={inviteCode}
              onChange={(event) => setInviteCode(event.target.value)}
            />
            <button className="ghost" type="submit" disabled={busy}>
              войти по коду
            </button>
          </form>
          <div className="me-row">
            <p className="me">{user.username}</p>
            <button
              className="ghost"
              type="button"
              onClick={() => {
                // Завершаем звонок, даже если сервер не отвечает на отзыв токена.
                void logout();
                onLogout();
              }}
            >
              выйти
            </button>
          </div>
        </div>
      </aside>
      <aside className="col">
        <div className="col-head">
          <h1>{guild?.name ?? "Сервер"}</h1>
          <p className="invite">{guild ? `код ${guild.invite_code}` : ""}</p>
        </div>
        <div className="col-scroll">
          {!guild ? (
            <p className="hint">Сначала выберите сервер.</p>
          ) : channels.length === 0 ? (
            <p className="hint">В сервере ещё нет каналов.</p>
          ) : (
            channels.map((item) => (
              <button
                key={item.id}
                type="button"
                className="nav"
                aria-current={item.id === channelId ? "true" : undefined}
                onClick={() => {
                  const still = claim();
                  void showChannel(item.id, item.kind, still).catch((cause: unknown) => {
                    if (still()) setError(explain(cause));
                  });
                }}
              >
                {item.name}
                {item.kind === "voice" ? <span className="kind">голос</span> : null}
              </button>
            ))
          )}
        </div>
        {guild ? (
          <form
            className="stack foot-form"
            onSubmit={(event) => {
              void submitChannel(event);
            }}
          >
            <input
              maxLength={80}
              placeholder="новый канал"
              aria-label="название канала"
              autoComplete="off"
              required
              value={channelName}
              onChange={(event) => setChannelName(event.target.value)}
            />
            <select
              aria-label="тип канала"
              value={channelKind}
              onChange={(event) => setChannelKind(event.target.value)}
            >
              <option value="text">текст</option>
              <option value="voice">голос</option>
            </select>
            <button className="submit" type="submit" disabled={busy}>
              добавить
            </button>
          </form>
        ) : null}
      </aside>
      <section className="col thread">
        <div className="thread-head">
          <h1>
            {channel ? (channel.kind === "voice" ? `${channel.name} · голос` : channel.name) : "Канал"}
          </h1>
          {liveLine ? <p className="live-line">{liveLine}</p> : null}
        </div>
        {nextBefore ? (
          <button
            className="older"
            type="button"
            onClick={() => {
              void loadOlder();
            }}
          >
            раньше
          </button>
        ) : null}
        <div id="messages" className="col-scroll" ref={listRef}>
          {!channel ? (
            <p className="hint">Выберите канал.</p>
          ) : channel.kind === "voice" ? (
            import.meta.env.VITE_VOICE_BACKEND === "str0m" ? (
              <SfuRoom key={channel.id} channelId={channel.id} gateway={gatewayRef} />
            ) : <VoiceRoom key={channel.id} channelId={channel.id} />
          ) : channel.kind === "text" && messages.length === 0 ? (
            <p className="hint">В канале пока пусто. Напишите первое сообщение.</p>
          ) : (
            messages.map((message) => (
              <article key={message.id} className="msg">
                <div className="msg-meta">
                  <strong>{message.author_username}</strong>
                  <time dateTime={message.created_at}>{formatTime(message.created_at)}</time>
                  {message.edited_at ? <span>изменено</span> : null}
                </div>
                {editingId === message.id ? (
                  <form
                    className="stack"
                    onSubmit={(event) => {
                      event.preventDefault();
                      void saveEdit(message.id);
                    }}
                  >
                    <input
                      maxLength={2000}
                      aria-label="новый текст"
                      value={editDraft}
                      onChange={(event) => setEditDraft(event.target.value)}
                    />
                    <div className="msg-actions">
                      <button type="submit" disabled={busy}>
                        сохранить
                      </button>
                      <button type="button" onClick={() => setEditingId(null)}>
                        отмена
                      </button>
                    </div>
                  </form>
                ) : (
                  <p className="msg-body">{message.content}</p>
                )}
                {message.author_id === user.id && editingId !== message.id ? (
                  <div className="msg-actions">
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => {
                        setEditingId(message.id);
                        setEditDraft(message.content);
                      }}
                    >
                      править
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => {
                        void removeMessage(message.id);
                      }}
                    >
                      удалить
                    </button>
                  </div>
                ) : null}
              </article>
            ))
          )}
        </div>
        <p className="error">{error}</p>
        {channel?.kind === "text" ? (
          <form
            className="composer"
            onSubmit={(event) => {
              void submitMessage(event);
            }}
          >
            <input
              maxLength={2000}
              placeholder="сообщение"
              aria-label="сообщение"
              autoComplete="off"
              required
              value={draft}
              onChange={(event) => {
                setDraft(event.target.value);
                if (event.target.value.trim()) gatewayRef.current?.typing();
              }}
            />
            <button className="submit" type="submit" disabled={busy}>
              отправить
            </button>
          </form>
        ) : null}
      </section>
    </div>
  );
}

function presenceMap(presences: Presence[]): Record<string, string> {
  return Object.fromEntries(presences.map((item) => [item.user_id, item.username]));
}

function applyPresence(current: Record<string, string>, presence: Presence): Record<string, string> {
  const next = { ...current };
  if (presence.status === "online") next[presence.user_id] = presence.username;
  else delete next[presence.user_id];
  return next;
}

function formatTime(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("ru-RU");
}
