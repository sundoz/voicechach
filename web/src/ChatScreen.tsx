import { SfuRoom } from "./SfuRoom";
import { VoiceRoom } from "./VoiceRoom";
import { useEffect, useLayoutEffect, useRef, useState, type FormEvent } from "react";

import {
  ackRead,
  addReaction,
  clearAvatar,
  createChannel,
  createGuild,
  deleteMessage,
  editMessage,
  explain,
  joinGuild,
  listChannels,
  listDms,
  listGuilds,
  listMessages,
  listUnreads,
  openDm,
  logout,
  removeReaction,
  searchMessages,
  sendMessage,
  uploadAvatar,
  uploadAttachment,
  type Channel,
  type ChatMessage,
  type DirectChannel,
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
  const [dms, setDms] = useState<DirectChannel[]>([]);
  const [channels, setChannels] = useState<Channel[]>([]);
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [guildId, setGuildId] = useState<string | null>(null);
  const [channelId, setChannelId] = useState<string | null>(null);
  const [nextBefore, setNextBefore] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [guildName, setGuildName] = useState("");
  const [inviteCode, setInviteCode] = useState("");
  const [peerName, setPeerName] = useState("");
  const [channelName, setChannelName] = useState("");
  const [channelKind, setChannelKind] = useState("text");
  const [drafts, setDrafts] = useState<Record<string, string>>({});
  const draft = channelId ? drafts[channelId] ?? "" : "";
  const [loadingHistory, setLoadingHistory] = useState(false);
  const historyRequest = useRef<{
    channel: string;
    changes: Map<string, ChatMessage | null>;
    created: Set<string>;
  } | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState("");
  const [socket, setSocket] = useState<"connecting" | "live" | "offline">("connecting");
  const [online, setOnline] = useState<Record<string, string>>({});
  const [typing, setTyping] = useState<Record<string, string>>({});
  const [unreads, setUnreads] = useState<Record<string, number>>({});
  const [pending, setPending] = useState<{ id: string; name: string }[]>([]);
  const [uploading, setUploading] = useState(false);
  const [avatarUrl, setAvatarUrl] = useState<string | null>(user.avatar_url);
  const knownAvatars = useRef(new Map<string, string | null>());
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<ChatMessage[] | null>(null);

  const busyRef = useRef(false);
  const ticket = useRef(0);
  const channelRef = useRef<string | null>(null);
  const gatewayRef = useRef<Gateway | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const messagesRef = useRef<ChatMessage[]>([]);
  const guildRef = useRef<string | null>(null);
  const watchedRef = useRef<Set<string>>(new Set());
  const scrollMode = useRef<ScrollMode>("bottom");
  const preserveHeight = useRef(0);

  const guild = guilds.find((item) => item.id === guildId) ?? null;
  const dm = dms.find((item) => item.id === channelId) ?? null;
  const channel =
    channels.find((item) => item.id === channelId) ??
    (dm
      ? { id: dm.id, guild_id: null, kind: "dm", name: dm.peer.username, position: 0 }
      : null);
  channelRef.current = channelId;
  guildRef.current = guildId;
  messagesRef.current = messages;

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

  function rememberDms(list: DirectChannel[]): void {
    setDms(list.map(paintDm));
    setUnreads((current) => {
      const next = { ...current };
      for (const item of list) next[item.id] = item.unread;
      return next;
    });
  }

  // Events may arrive between the server snapshot and the HTTP response.
  function recordChange(channel: string, id: string, message: ChatMessage | null, created = false): void {
    const request = historyRequest.current;
    if (request?.channel !== channel) return;
    if (created) {
      request.created.add(id);
      if (request.changes.has(id)) return;
    }
    request.changes.set(id, message);
  }

  async function refreshHistory(id: string, markRead: boolean): Promise<void> {
    const request = {
      channel: id,
      changes: new Map<string, ChatMessage | null>(),
      created: new Set<string>(),
    };
    historyRequest.current = request;
    try {
      const page = await listMessages(id);
      if (historyRequest.current !== request) return;
      const rows = new Map(page.messages.slice().reverse().map((item) => [item.id, item]));
      for (const [key, value] of request.changes) {
        if (!value) rows.delete(key);
        else if (rows.has(key) || request.created.has(key)) rows.set(key, value);
      }
      const next = Array.from(rows.values(), paintAvatar);
      scrollMode.current = "bottom";
      setMessages(next);
      setNextBefore(page.next_before);
      const newest = next.at(-1);
      if (markRead && newest) {
        await ackRead(id, newest.id);
        if (historyRequest.current !== request) return;
        setUnreads((current) => ({ ...current, [id]: 0 }));
      }
    } catch (cause) {
      if (historyRequest.current === request) setError(explain(cause));
    } finally {
      if (historyRequest.current === request) {
        historyRequest.current = null;
        setLoadingHistory(false);
      }
    }
  }

  async function showChannel(id: string, kind: string, still: () => boolean): Promise<void> {
    if (!still()) return;
    historyRequest.current = null;
    setError("");
    setChannelId(id);
    setEditingId(null);
    if (channelRef.current !== id) setPending([]);
    setMessages([]);
    setNextBefore(null);
    setLoadingHistory(canTalk(kind));
    if (canTalk(kind)) await refreshHistory(id, true);
  }

  async function showGuild(id: string, still: () => boolean): Promise<void> {
    const [nextChannels, counts] = await Promise.all([listChannels(id), listUnreads(id)]);
    if (!still()) return;
    setGuildId(id);
    setHits(null);
    setChannels(nextChannels);
    setUnreads((current) => {
      const next = { ...current };
      for (const item of nextChannels) next[item.id] = 0;
      for (const item of counts) next[item.channel_id] = item.count;
      return next;
    });
    const next = nextChannels.find((item) => item.kind === "text") ?? nextChannels[0];
    if (!next) {
      historyRequest.current = null;
      setLoadingHistory(false);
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
        const [list, directs] = await Promise.all([listGuilds(), listDms()]);
        if (!still()) return;
        setGuilds(list);
        rememberDms(directs);
        if (list[0]) await showGuild(list[0].id, still);
      } catch (cause) {
        if (still()) setError(explain(cause));
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  function paintAvatar(message: ChatMessage): ChatMessage {
    if (!knownAvatars.current.has(message.author_id)) return message;
    const url = knownAvatars.current.get(message.author_id) ?? null;
    return message.author_avatar_url === url ? message : { ...message, author_avatar_url: url };
  }

  function paintDm(item: DirectChannel): DirectChannel {
    if (!knownAvatars.current.has(item.peer.id)) return item;
    const url = knownAvatars.current.get(item.peer.id) ?? null;
    return item.peer.avatar_url === url
      ? item
      : { ...item, peer: { ...item.peer, avatar_url: url } };
  }

  function rememberAvatar(personId: string, url: string | null): void {
    knownAvatars.current.set(personId, url);
    if (personId === user.id) setAvatarUrl(url);
    setMessages((current) => current.map((item) => paintAvatar(item)));
    setDms((current) =>
      current.map((item) =>
        item.peer.id === personId ? { ...item, peer: { ...item.peer, avatar_url: url } } : item,
      ),
    );
  }

  useEffect(() => {
    const timers = new Set<number>();
    let sawOffline = false;
    const refreshBadges = (guildIdNow: string | null): void => {
      void (async () => {
        const [directs, counts] = await Promise.all([
          listDms(),
          guildIdNow ? listUnreads(guildIdNow) : Promise.resolve(null),
        ]);
        if (guildIdNow && guildRef.current !== guildIdNow) return;
        setDms(directs.map(paintDm));
        setUnreads((current) => {
          const next = { ...current };
          for (const item of directs) next[item.id] = item.unread;
          if (counts) {
            for (const item of counts) next[item.channel_id] = item.count;
          }
          return next;
        });
      })().catch(() => undefined);
    };
    const gateway = connectGateway({
      onStatus: (status) => {
        setSocket(status);
        if (status === "offline") sawOffline = true;
        if (status !== "live" || !sawOffline) return;
        sawOffline = false;
        const guildIdNow = guildRef.current;
        const channelIdNow = channelRef.current;
        const stick = nearBottom(listRef.current);
        const text = channelIdNow !== null && watchedRef.current.has(channelIdNow);
        if (text && channelIdNow && stick) {
          void refreshHistory(channelIdNow, true).then(() => refreshBadges(guildIdNow));
          return;
        }
        refreshBadges(guildIdNow);
      },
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
        recordChange(message.channel_id, message.id, message, true);
        const open = message.channel_id === channelRef.current;
        const stick = open && nearBottom(listRef.current);
        if (message.author_id !== user.id) {
          if (open || watchedRef.current.has(message.channel_id)) {
            setUnreads((current) => ({
              ...current,
              [message.channel_id]: (current[message.channel_id] ?? 0) + 1,
            }));
          }
          if (stick) {
            void ackRead(message.channel_id, message.id)
              .then(() => {
                if (channelRef.current === message.channel_id && messagesRef.current.at(-1)?.id === message.id) {
                  setUnreads((current) => ({ ...current, [message.channel_id]: 0 }));
                }
              })
              .catch(() => undefined);
          }
        }
        if (!open) return;
        if (stick) scrollMode.current = "bottom";
        const painted = paintAvatar(message);
        setMessages((current) =>
          current.some((item) => item.id === painted.id) ? current : [...current, painted],
        );
      },
      onMessageUpdate: (message) => {
        recordChange(message.channel_id, message.id, message);
        if (message.channel_id !== channelRef.current) return;
        const painted = paintAvatar(message);
        setMessages((current) =>
          current.map((item) => (item.id === painted.id ? painted : item)),
        );
      },
      onMessageDelete: (id, channelId) => {
        recordChange(channelId, id, null);
        if (channelId !== channelRef.current) return;
        setMessages((current) => current.filter((item) => item.id !== id));
      },
      onAvatar: (update) => {
        rememberAvatar(update.user_id, update.avatar_url);
      },
      onDirectOpen: (opened) => {
        const peer = opened.users.find((item) => item.id !== user.id);
        if (!peer) return;
        setDms((current) =>
          current.some((item) => item.id === opened.channel_id)
            ? current
            : [{ id: opened.channel_id, peer, unread: 0 }, ...current],
        );
        refreshBadges(guildRef.current);
      },
      onLagged: (channelId) => {
        refreshBadges(guildRef.current);
        if (channelRef.current === channelId) void refreshHistory(channelId, false);
      },
    });
    gatewayRef.current = gateway;
    return () => {
      for (const timer of timers) window.clearTimeout(timer);
      historyRequest.current = null;
      gateway.close();
      gatewayRef.current = null;
    };
  }, [user.id]);

  useEffect(() => {
    setTyping({});
    const id = channel && canTalk(channel.kind) ? channel.id : null;
    gatewayRef.current?.subscribe(id);
  }, [user.id, channel?.id, channel?.kind]);

  useEffect(() => {
    const ids = [
      ...channels.filter((item) => item.kind === "text").map((item) => item.id),
      ...dms.map((item) => item.id),
    ];
    watchedRef.current = new Set(ids);
    gatewayRef.current?.watch(ids);
  }, [channels, dms]);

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

  async function submitDm(event: FormEvent): Promise<void> {
    event.preventDefault();
    const username = peerName.trim();
    if (!username) return;
    await run(async () => {
      const still = claim();
      const opened = await openDm(username);
      if (!still()) return;
      setPeerName("");
      setDms((current) => [opened, ...current.filter((item) => item.id !== opened.id)]);
      setGuildId(null);
      setChannels([]);
      setHits(null);
      if (!still()) return;
      await showChannel(opened.id, "dm", still);
    });
  }

  function applyOwnAvatar(url: string | null): void {
    rememberAvatar(user.id, url);
  }

  async function pickAvatar(file: File | undefined): Promise<void> {
    if (!file) return;
    await run(async () => {
      const updated = await uploadAvatar(file);
      applyOwnAvatar(updated.avatar_url);
    });
  }

  async function removeAvatar(): Promise<void> {
    await run(async () => {
      const updated = await clearAvatar();
      applyOwnAvatar(updated.avatar_url);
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
    const files = pending;
    const target = channelId;
    if (!content.trim() && files.length === 0) return;
    await run(async () => {
      const still = claim();
      const created = await sendMessage(
        target,
        content,
        files.map((file) => file.id),
      );
      recordChange(target, created.id, created, true);
      setDrafts((current) =>
        current[target] === content ? { ...current, [target]: "" } : current,
      );
      if (!still() || channelRef.current !== target) return;
      scrollMode.current = "bottom";
      const painted = paintAvatar(created);
      setMessages((current) =>
        current.some((item) => item.id === painted.id) ? current : [...current, painted],
      );
      setPending([]);
    });
  }

  async function saveEdit(messageId: string): Promise<void> {
    if (!channelId) return;
    const content = editDraft;
    const target = channelId;
    await run(async () => {
      const still = claim();
      const updated = await editMessage(target, messageId, content);
      recordChange(target, updated.id, updated);
      if (!still() || channelRef.current !== target) return;
      setMessages((current) =>
        current.map((item) => (item.id === updated.id ? paintAvatar(updated) : item)),
      );
      setEditingId(null);
    });
  }

  async function removeMessage(messageId: string): Promise<void> {
    if (!channelId) return;
    const target = channelId;
    await run(async () => {
      const still = claim();
      await deleteMessage(target, messageId);
      recordChange(target, messageId, null);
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
      setMessages((current) => [...page.messages.slice().reverse().map(paintAvatar), ...current]);
      setNextBefore(page.next_before);
    });
  }

  async function submitSearch(event: FormEvent): Promise<void> {
    event.preventDefault();
    if (!guildId) return;
    const q = query.trim();
    const target = guildId;
    await run(async () => {
      const found = await searchMessages(target, q);
      if (guildRef.current !== target) return;
      setHits(found);
    });
  }

  async function pickFile(file: File | undefined): Promise<void> {
    if (!file || !channelId || pending.length >= 4) return;
    const target = channelId;
    setUploading(true);
    setError("");
    try {
      const uploaded = await uploadAttachment(target, file);
      if (channelRef.current !== target) return;
      setPending((current) => (current.length >= 4 ? current : [...current, uploaded]));
    } catch (cause) {
      setError(explain(cause));
    } finally {
      setUploading(false);
    }
  }

  async function toggleReaction(message: ChatMessage, emoji: string): Promise<void> {
    if (!channelId) return;
    const mine = message.reactions?.some(
      (item) => item.emoji === emoji && item.users.includes(user.id),
    );
    const target = channelId;
    await run(async () => {
      const still = claim();
      const updated = mine
        ? await removeReaction(target, message.id, emoji)
        : await addReaction(target, message.id, emoji);
      recordChange(target, updated.id, updated);
      if (!still() || channelRef.current !== target) return;
      setMessages((current) =>
        current.map((item) => (item.id === updated.id ? paintAvatar(updated) : item)),
      );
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
          <p className="section">личные</p>
          <form
            className="stack"
            onSubmit={(event) => {
              void submitDm(event);
            }}
          >
            <input
              maxLength={32}
              placeholder="имя"
              aria-label="имя собеседника"
              autoComplete="off"
              value={peerName}
              onChange={(event) => setPeerName(event.target.value)}
            />
            <button className="submit" type="submit" disabled={busy || peerName.trim().length < 3}>
              написать
            </button>
          </form>
          {dms.map((item) => (
            <button
              key={item.id}
              type="button"
              className="nav"
              aria-current={item.id === channelId && guildId === null ? "true" : undefined}
              onClick={() => {
                const still = claim();
                setGuildId(null);
                setChannels([]);
                setHits(null);
                void showChannel(item.id, "dm", still).catch((cause: unknown) => {
                  if (still()) setError(explain(cause));
                });
              }}
            >
              <span className="who">
                <Avatar name={item.peer.username} url={item.peer.avatar_url} />
                {item.peer.username}
              </span>
              {(unreads[item.id] ?? 0) > 0 ? (
                <span className="unread">{unreads[item.id]}</span>
              ) : null}
            </button>
          ))}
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
            <label className="who avatar-pick">
              <Avatar name={user.username} url={avatarUrl} />
              <input
                type="file"
                accept="image/png,image/jpeg,image/gif,image/webp,.png,.jpg,.jpeg,.gif,.webp"
                aria-label="аватар"
                disabled={busy}
                onChange={(event) => {
                  const file = event.target.files?.[0];
                  event.target.value = "";
                  void pickAvatar(file);
                }}
              />
              <span className="me">{user.username}</span>
            </label>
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
          {avatarUrl ? (
            <button
              className="ghost"
              type="button"
              disabled={busy}
              onClick={() => {
                void removeAvatar();
              }}
            >
              убрать аватар
            </button>
          ) : null}
        </div>
      </aside>
      <aside className="col">
        <div className="col-head">
          <h1>{guild?.name ?? (dm ? "Личные" : "Сервер")}</h1>
          <p className="invite">{guild ? `код ${guild.invite_code}` : dm ? "диалог" : ""}</p>
        </div>
        <div className="col-scroll">
          {!guild && dm ? (
            <button className="nav" type="button" aria-current="true">
              <span className="who">
                <Avatar name={dm.peer.username} url={dm.peer.avatar_url} />
                {dm.peer.username}
              </span>
            </button>
          ) : !guild ? (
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
                {item.kind === "voice" ? (
                  <span className="kind">голос</span>
                ) : (unreads[item.id] ?? 0) > 0 ? (
                  <span className="unread">{unreads[item.id]}</span>
                ) : null}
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
          <div className="thread-title">
            <h1>
              {channel ? (channel.kind === "voice" ? `${channel.name} · голос` : channel.name) : "Канал"}
            </h1>
            {liveLine ? <p className="live-line">{liveLine}</p> : null}
          </div>
          {guild && channel?.kind === "text" ? (
            <form
              className="search"
              onSubmit={(event) => {
                void submitSearch(event);
              }}
            >
              <input
                value={query}
                maxLength={80}
                placeholder="поиск"
                aria-label="поиск"
                autoComplete="off"
                onChange={(event) => setQuery(event.target.value)}
              />
              <button type="submit" disabled={busy || query.trim().length < 2}>
                найти
              </button>
            </form>
          ) : null}
        </div>
        {hits ? (
          <div className="hits">
            <div className="hits-head">
              <p>{hits.length === 0 ? "Ничего не нашлось." : `Найдено: ${hits.length}`}</p>
              <button type="button" onClick={() => setHits(null)}>
                закрыть
              </button>
            </div>
            {hits.map((hit) => (
              <button
                key={hit.id}
                type="button"
                className="hit"
                onClick={() => {
                  const next = channels.find((item) => item.id === hit.channel_id);
                  if (!next) return;
                  const still = claim();
                  void showChannel(next.id, next.kind, still).catch((cause: unknown) => {
                    if (still()) setError(explain(cause));
                  });
                }}
              >
                <strong>{hit.author_username}</strong>
                <span>{hit.content || hit.attachments?.[0]?.filename || "вложение"}</span>
              </button>
            ))}
          </div>
        ) : null}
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
        <div
          id="messages"
          className="col-scroll"
          ref={listRef}
          onScroll={() => {
            const channelNow = channelRef.current;
            const latest = messagesRef.current.at(-1);
            if (!channelNow || !latest || !nearBottom(listRef.current)) return;
            if ((unreads[channelNow] ?? 0) === 0) return;
            void ackRead(channelNow, latest.id)
              .then(() => {
                setUnreads((current) => ({ ...current, [channelNow]: 0 }));
              })
              .catch(() => undefined);
          }}
        >
          {!channel ? (
            <p className="hint">Выберите канал.</p>
          ) : channel.kind === "voice" ? (
            import.meta.env.VITE_VOICE_BACKEND === "str0m" ? (
              <SfuRoom key={channel.id} channelId={channel.id} gateway={gatewayRef} />
            ) : <VoiceRoom key={channel.id} channelId={channel.id} />
          ) : loadingHistory && messages.length === 0 ? (
            <p className="hint" role="status">Загружаем сообщения…</p>
          ) : canTalk(channel.kind) && messages.length === 0 ? (
            <p className="hint">В канале пока пусто. Напишите первое сообщение.</p>
          ) : (
            messages.map((message) => (
              <article key={message.id} className="msg">
                <Avatar name={message.author_username} url={message.author_avatar_url} />
                <div>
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
                  <MessageBody message={message} />
                )}
                {editingId === message.id ? null : (
                  <div className="reactions">
                    {REACTION_CHOICES.map((emoji) => {
                      const count =
                        message.reactions?.find((item) => item.emoji === emoji)?.users.length ?? 0;
                      const mine = message.reactions?.some(
                        (item) => item.emoji === emoji && item.users.includes(user.id),
                      );
                      return (
                        <button
                          key={emoji}
                          type="button"
                          className={mine ? "on" : undefined}
                          aria-label={`реакция ${emoji}`}
                          aria-pressed={mine === true}
                          disabled={busy}
                          onClick={() => {
                            void toggleReaction(message, emoji);
                          }}
                        >
                          {emoji}
                          {count > 0 ? <span>{count}</span> : null}
                        </button>
                      );
                    })}
                  </div>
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
                </div>
              </article>
            ))
          )}
        </div>
        <p className="error">{error}</p>
        {channel && canTalk(channel.kind) ? (
          <form
            className="composer"
            onSubmit={(event) => {
              void submitMessage(event);
            }}
          >
            <label className="file">
              файл
              <input
                type="file"
                aria-label="файл"
                accept="image/png,image/jpeg,image/gif,image/webp,text/plain,application/pdf,.txt,.pdf"
                disabled={busy || uploading || pending.length >= 4}
                onChange={(event) => {
                  const file = event.target.files?.[0];
                  event.target.value = "";
                  void pickFile(file);
                }}
              />
            </label>
            <input
              maxLength={2000}
              placeholder="сообщение"
              aria-label="сообщение"
              autoComplete="off"
              value={draft}
              onChange={(event) => {
                const value = event.target.value;
                setDrafts((current) => ({ ...current, [channel.id]: value }));
                if (event.target.value.trim()) gatewayRef.current?.typing();
              }}
            />
            <button
              className="submit"
              type="submit"
              disabled={busy || uploading || (!draft.trim() && pending.length === 0)}
            >
              отправить
            </button>
          </form>
        ) : null}
        {channel && canTalk(channel.kind) && (pending.length > 0 || uploading) ? (
          <ul className="pending">
            {uploading ? <li>загрузка…</li> : null}
            {pending.map((file) => (
              <li key={file.id}>
                {file.name}
                <button
                  type="button"
                  aria-label={`убрать ${file.name}`}
                  onClick={() => setPending((current) => current.filter((item) => item.id !== file.id))}
                >
                  ×
                </button>
              </li>
            ))}
          </ul>
        ) : null}
      </section>
    </div>
  );
}

function Avatar({ name, url }: { name: string; url?: string | null }) {
  if (url) return <img className="avatar" src={url} alt="" />;
  return (
    <span className="avatar avatar-fallback" aria-hidden="true">
      {name.slice(0, 1).toUpperCase()}
    </span>
  );
}

function canTalk(kind: string | undefined): boolean {
  return kind === "text" || kind === "dm";
}

function nearBottom(node: HTMLElement | null): boolean {
  if (!node) return true;
  return node.scrollHeight - node.scrollTop - node.clientHeight < 80;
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

const REACTION_CHOICES = ["👍", "❤️", "😂"];

function MessageBody({ message }: { message: ChatMessage }) {
  const names = new Set((message.mentions ?? []).map((item) => item.username.toLowerCase()));
  const everyone = message.mentions_everyone === true;
  const parts = message.content.split(/(@[A-Za-z0-9_.]{3,32})/g);
  return (
    <>
      {message.content ? (
        <p className="msg-body">
          {parts.map((part, index) =>
            part.startsWith("@") &&
            (names.has(part.slice(1).toLowerCase()) ||
              (everyone && part.slice(1).toLowerCase() === "everyone")) ? (
              <mark key={index} className="mention">
                {part}
              </mark>
            ) : (
              <span key={index}>{part}</span>
            ),
          )}
        </p>
      ) : null}
      {(message.attachments ?? []).map((file) =>
        file.content_type.startsWith("image/") && file.url ? (
          <a key={file.id} className="attach" href={file.url} target="_blank" rel="noreferrer">
            <img alt={file.filename} src={file.url} />
          </a>
        ) : (
          <a key={file.id} className="attach" href={file.url || undefined} target="_blank" rel="noreferrer">
            {file.filename}
          </a>
        ),
      )}
    </>
  );
}
