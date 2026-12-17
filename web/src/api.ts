export type User = {
  id: string;
  username: string;
  email: string;
  display_name: string | null;
  created_at: string;
  avatar_url: string | null;
};

export type Tokens = {
  access_token: string;
  refresh_token: string;
  token_type: string;
  expires_in: number;
};

type AuthResponse = { user: User } & Tokens;

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly details: unknown;

  constructor(status: number, code: string, message: string, details?: unknown) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.details = details;
  }
}

const REFRESH_KEY = "voicechach.refresh";
// Поколение меняется при входе, но сохраняется при ротации токена.
const SESSION_KEY = "voicechach.session";
let sessionId = localStorage.getItem(SESSION_KEY);

function checkSession(expected: string | null): void {
  if (expected !== sessionId || expected !== localStorage.getItem(SESSION_KEY)) {
    throw new ApiError(401, "unauthorized", "session changed");
  }
}

const REFRESH_LOCK = "voicechach.refresh";

let accessToken: string | null = null;
let refreshToken: string | null = readStoredRefresh();
let refreshFlight: Promise<Tokens> | null = null;
let sessionLost: (() => void) | null = null;

function readStoredRefresh(): string | null {
  const shared = localStorage.getItem(REFRESH_KEY);
  if (shared) return shared;
  const legacy = sessionStorage.getItem(REFRESH_KEY);
  if (!legacy) return null;
  localStorage.setItem(REFRESH_KEY, legacy);
  sessionStorage.removeItem(REFRESH_KEY);
  return legacy;
}

/** Другая вкладка обновила или стёрла общий refresh-токен. */
window.addEventListener("storage", (event) => {
  if (event.key !== REFRESH_KEY && event.key !== SESSION_KEY && event.key !== null) return;
  const current = localStorage.getItem(SESSION_KEY);
  refreshToken = localStorage.getItem(REFRESH_KEY);
  if (current !== sessionId || !refreshToken) {
    sessionId = current;
    refreshFlight = null;
    accessToken = null;
    sessionLost?.();
  }
});

export function onSessionLost(handler: () => void): () => void {
  sessionLost = handler;
  return () => {
    if (sessionLost === handler) sessionLost = null;
  };
}

export function hasRefreshToken(): boolean {
  return Boolean(refreshToken);
}

function remember(tokens: Tokens): void {
  accessToken = tokens.access_token;
  refreshToken = tokens.refresh_token;
  localStorage.setItem(REFRESH_KEY, tokens.refresh_token);
  sessionStorage.removeItem(REFRESH_KEY);
}

export function clearSession(): void {
  accessToken = null;
  refreshToken = null;
  refreshFlight = null;
  if (localStorage.getItem(SESSION_KEY) === sessionId) {
    localStorage.removeItem(REFRESH_KEY);
    localStorage.removeItem(SESSION_KEY);
  }
  sessionId = null;
  sessionStorage.removeItem(REFRESH_KEY);
}

function abandonSession(): void {
  clearSession();
  sessionLost?.();
}

/// Один refresh на все вкладки. Иначе дубль вкладки предъявляет уже
/// повёрнутый токен, и сервер отзывает всё семейство.
async function withRefreshLock<T>(body: () => Promise<T>): Promise<T> {
  if (navigator.locks) return navigator.locks.request(REFRESH_LOCK, body);
  return body();
}

type RequestOptions = {
  method?: string;
  body?: unknown;
  auth?: boolean;
};

async function parseError(response: Response): Promise<ApiError> {
  let code = "http";
  let message = response.statusText || "request failed";
  let details: unknown;
  try {
    const payload = (await response.json()) as {
      error?: { code?: string; message?: string; details?: unknown };
    };
    if (payload.error?.code) code = payload.error.code;
    if (payload.error?.message) message = payload.error.message;
    details = payload.error?.details;
  } catch {
    // Тело пустое или не JSON.
  }
  return new ApiError(response.status, code, message, details);
}

async function raw(path: string, options: RequestOptions, token: string | null): Promise<Response> {
  const headers = new Headers();
  if (options.body !== undefined) headers.set("content-type", "application/json");
  if (token) headers.set("authorization", `Bearer ${token}`);
  return fetch(path, {
    method: options.method ?? (options.body === undefined ? "GET" : "POST"),
    headers,
    body: options.body === undefined ? undefined : JSON.stringify(options.body),
  });
}

async function refresh(): Promise<Tokens> {
  const expected = sessionId;
  if (!refreshFlight) {
    const flight = withRefreshLock(async () => {
      checkSession(expected);
      const token = localStorage.getItem(REFRESH_KEY);
      if (!token) throw new ApiError(401, "unauthorized", "session expired");
      refreshToken = token;
      const response = await raw("/auth/refresh", { body: { refresh_token: token } }, null);
      if (!response.ok) {
        // Соседняя вкладка могла уже записать новый токен, пока мы ждали ответ.
        if (localStorage.getItem(REFRESH_KEY) === token) abandonSession();
        throw new ApiError(401, "unauthorized", "session expired");
      }
      const tokens = (await response.json()) as Tokens;
      checkSession(expected);
      // Пока сервер отвечал, пользователь мог выйти или сменить аккаунт.
      if (localStorage.getItem(REFRESH_KEY) !== token) {
        throw new ApiError(401, "unauthorized", "session changed");
      }
      remember(tokens);
      return tokens;
    }).finally(() => {
      if (refreshFlight === flight) refreshFlight = null;
    });
    refreshFlight = flight;
  }
  return refreshFlight;
}

export async function ensureAccess(force = false): Promise<string> {
  if (!force && accessToken) return accessToken;
  accessToken = null;
  const tokens = await refresh();
  return tokens.access_token;
}

async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const useAuth = options.auth !== false && path !== "/auth/refresh";
  const expected = sessionId;
  let response = await raw(path, options, useAuth ? accessToken : null);
  if (response.status === 401 && useAuth && refreshToken) {
    checkSession(expected);
    await refresh();
    checkSession(expected);
    response = await raw(path, options, accessToken);
  }

  if (!response.ok) throw await parseError(response);
  const result = response.status !== 204 && response.headers.get("content-type")?.includes("application/json")
    ? await response.json()
    : undefined;
  if (useAuth) checkSession(expected);
  return result as T;
}

function keep(result: AuthResponse): User {
  refreshFlight = null;
  sessionId = crypto.getRandomValues(new Uint32Array(4)).join("-");
  localStorage.setItem(SESSION_KEY, sessionId);
  remember(result);
  return result.user;
}

export async function register(input: {
  username: string;
  email: string;
  password: string;
}): Promise<User> {
  return keep(await request<AuthResponse>("/auth/register", { body: input, auth: false }));
}

export async function login(loginName: string, password: string): Promise<User> {
  return keep(
    await request<AuthResponse>("/auth/login", {
      body: { login: loginName, password },
      auth: false,
    }),
  );
}

export async function logout(): Promise<void> {
  const token = refreshToken;
  clearSession();
  if (!token) return;
  try {
    await request<void>("/auth/logout", { body: { refresh_token: token }, auth: false });
  } catch {
    // Локальная сессия уже сброшена. Повторный logout с мёртвым токеном не меняет исход.
  }
}

export async function me(): Promise<User> {
  return request<User>("/users/@me");
}

export async function uploadAvatar(file: File): Promise<User> {
  const contentType = contentTypeOf(file).trim().toLowerCase();
  const ticket = await request<{ id: string; upload_url: string }>("/users/@me/avatar", {
    body: { content_type: contentType, size_bytes: file.size },
  });
  const put = await fetch(ticket.upload_url, {
    method: "PUT",
    headers: { "Content-Type": contentType },
    body: new Blob([await file.arrayBuffer()]),
  });
  if (!put.ok) throw new ApiError(put.status, "upload", "не удалось загрузить файл");
  return request<User>("/users/@me/avatar/complete", {
    body: { id: ticket.id, content_type: contentType, size_bytes: file.size },
  });
}

export function clearAvatar(): Promise<User> {
  return request<User>("/users/@me/avatar", { method: "DELETE" });
}

export async function restore(): Promise<User | null> {
  if (!refreshToken) return null;
  try {
    await refresh();
    return await me();
  } catch {
    return null;
  }
}

export type DirectUser = {
  id: string;
  username: string;
  avatar_url?: string | null;
};

export type DirectChannel = {
  id: string;
  peer: DirectUser;
  unread: number;
};

export type Guild = {
  id: string;
  name: string;
  owner_id: string;
  invite_code: string;
  created_at: string;
};

export type Channel = {
  id: string;
  guild_id: string | null;
  kind: string;
  name: string;
  position: number;
};

export type Attachment = {
  id: string;
  filename: string;
  content_type: string;
  size_bytes: number;
  url: string;
};

export type Reaction = {
  emoji: string;
  users: string[];
};

export type Mention = {
  user_id: string;
  username: string;
};

export type ChatMessage = {
  id: string;
  channel_id: string;
  author_id: string;
  author_username: string;
  content: string;
  reply_to: string | null;
  created_at: string;
  edited_at: string | null;
  attachments?: Attachment[];
  reactions?: Reaction[];
  mentions?: Mention[];
  mentions_everyone?: boolean;
  author_avatar_url?: string | null;
};

export type Unread = {
  channel_id: string;
  count: number;
};

export type MessagePage = {
  messages: ChatMessage[];
  next_before: string | null;
};

export function listGuilds(): Promise<Guild[]> {
  return request<Guild[]>("/guilds");
}

export function listDms(): Promise<DirectChannel[]> {
  return request<DirectChannel[]>("/dms");
}

export function openDm(username: string): Promise<DirectChannel> {
  return request<DirectChannel>("/dms", { body: { username } });
}

export function createGuild(name: string): Promise<Guild> {
  return request<Guild>("/guilds", { body: { name } });
}

export function joinGuild(inviteCode: string): Promise<Guild> {
  return request<Guild>("/guilds/join", { body: { invite_code: inviteCode } });
}

export function listChannels(guildId: string): Promise<Channel[]> {
  return request<Channel[]>(`/guilds/${guildId}/channels`);
}

export function createChannel(guildId: string, name: string, kind: string): Promise<Channel> {
  return request<Channel>(`/guilds/${guildId}/channels`, { body: { name, kind } });
}

export function listMessages(channelId: string, before?: string): Promise<MessagePage> {
  const query = new URLSearchParams({ limit: "50" });
  if (before) query.set("before", before);
  return request<MessagePage>(`/channels/${channelId}/messages?${query}`);
}

export function sendMessage(
  channelId: string,
  content: string,
  attachmentIds: string[] = [],
): Promise<ChatMessage> {
  return request<ChatMessage>(`/channels/${channelId}/messages`, {
    body: { content, attachment_ids: attachmentIds },
  });
}

export async function uploadAttachment(
  channelId: string,
  file: File,
): Promise<{ id: string; name: string }> {
  const contentType = contentTypeOf(file).trim().toLowerCase();
  const ticket = await request<{ id: string; upload_url: string }>(
    `/channels/${channelId}/attachments`,
    {
      body: {
        filename: file.name,
        content_type: contentType,
        size_bytes: file.size,
      },
    },
  );
  // Тип входит в подпись. Content-Length браузер ставит сам, по длине тела.
  const put = await fetch(ticket.upload_url, {
    method: "PUT",
    headers: { "Content-Type": contentType },
    body: new Blob([await file.arrayBuffer()]),
  });
  if (!put.ok) throw new ApiError(put.status, "upload", "не удалось загрузить файл");
  return { id: ticket.id, name: file.name };
}

function contentTypeOf(file: File): string {
  if (file.type) return file.type;
  const name = file.name.toLowerCase();
  if (name.endsWith(".png")) return "image/png";
  if (name.endsWith(".jpg") || name.endsWith(".jpeg")) return "image/jpeg";
  if (name.endsWith(".gif")) return "image/gif";
  if (name.endsWith(".webp")) return "image/webp";
  if (name.endsWith(".pdf")) return "application/pdf";
  if (name.endsWith(".txt")) return "text/plain";
  return "application/octet-stream";
}

export function addReaction(
  channelId: string,
  messageId: string,
  emoji: string,
): Promise<ChatMessage> {
  return request<ChatMessage>(`/channels/${channelId}/messages/${messageId}/reactions`, {
    body: { emoji },
  });
}

export function removeReaction(
  channelId: string,
  messageId: string,
  emoji: string,
): Promise<ChatMessage> {
  return request<ChatMessage>(
    `/channels/${channelId}/messages/${messageId}/reactions/${encodeURIComponent(emoji)}`,
    { method: "DELETE" },
  );
}

export function listUnreads(guildId: string): Promise<Unread[]> {
  return request<Unread[]>(`/guilds/${guildId}/unreads`);
}

export function ackRead(channelId: string, messageId: string): Promise<void> {
  return request<void>(`/channels/${channelId}/read`, { body: { message_id: messageId } });
}

export function searchMessages(guildId: string, query: string): Promise<ChatMessage[]> {
  const params = new URLSearchParams({ q: query });
  return request<ChatMessage[]>(`/guilds/${guildId}/search?${params}`);
}

export function editMessage(
  channelId: string,
  messageId: string,
  content: string,
): Promise<ChatMessage> {
  return request<ChatMessage>(`/channels/${channelId}/messages/${messageId}`, {
    method: "PATCH",
    body: { content },
  });
}

export function deleteMessage(channelId: string, messageId: string): Promise<void> {
  return request<void>(`/channels/${channelId}/messages/${messageId}`, { method: "DELETE" });
}

export type Health = { status: string; version?: string };

export async function health(): Promise<{ live: boolean; ready: boolean }> {
  const probe = async (path: string): Promise<boolean> => {
    try {
      const response = await fetch(path);
      return response.ok;
    } catch {
      return false;
    }
  };
  const [live, ready] = await Promise.all([probe("/health/live"), probe("/health/ready")]);
  return { live, ready };
}

export function explain(error: unknown): string {
  if (!(error instanceof ApiError)) {
    return error instanceof Error ? error.message : "не удалось связаться с сервером";
  }
  const known: Record<string, string> = {
    "username is already taken": "это имя уже занято",
    "email is already registered": "эта почта уже зарегистрирована",
    unauthorized: "неверный логин или пароль",
    "session expired": "сессия истекла",
    forbidden: "недостаточно прав",
    "too many requests": "слишком часто, подождите",
    "not found": "не найдено",
    "cannot message yourself": "себе написать нельзя",
    "validation failed": "проверьте поля формы",
    "content must be 1..=2000 characters": "сообщение: от 1 до 2000 символов",
    "service unavailable: file storage is disabled": "хранилище файлов не настроено",
    "attachment was not uploaded": "файл не загрузился",
    "unknown attachment": "файл не найден в этом канале",
    "attachment is already used": "файл уже прикреплён",
    "duplicate attachment": "файл указан дважды",
    "too many attachments": "не больше четырёх файлов",
    "too many unfinished uploads": "слишком много незавершённых загрузок",
    "unsupported content type": "такой тип файла не принимается",
    "file is too large": "файл больше допустимого размера",
    "avatar was not uploaded": "аватар не загрузился",
    "filename is invalid": "имя файла не подходит",
    "emoji is invalid": "такая реакция не подходит",
    "query must be 2..=80 characters": "запрос: от 2 до 80 символов",
    "не удалось загрузить файл": "не удалось загрузить файл",
    "name must be 1..=80 characters": "название: от 1 до 80 символов",
    "kind must be text or voice": "тип канала: текст или голос",
    "this channel does not accept messages": "в этот канал пока нельзя писать",
    "role name is already taken": "такая роль уже есть",
    "role name is reserved": "это имя роли занято системой",
    "unknown permission bits": "неизвестные права",
    "invite code is empty": "нужен код приглашения",
    "reply_to does not exist": "нет такого сообщения для ответа",
  };
  const headline = known[error.message] ?? error.message;
  if (!error.details || typeof error.details !== "object") return headline;
  const lines = Object.entries(error.details as Record<string, unknown>).map(([field, problems]) => {
    const code = Array.isArray(problems)
      ? problems
          .map((item) =>
            item && typeof item === "object" && "code" in item && typeof item.code === "string"
              ? item.code
              : "",
          )
          .find(Boolean)
      : "";
    return `${fieldLabel(field)}: ${ruleLabel(field, code ?? "")}`;
  });
  return [headline, ...lines].join("\n");
}

function fieldLabel(field: string): string {
  switch (field) {
    case "username":
      return "имя";
    case "email":
      return "почта";
    case "password":
      return "пароль";
    case "login":
      return "логин";
    case "name":
      return "название";
    case "content":
      return "сообщение";
    case "invite_code":
      return "код";
    case "kind":
      return "тип канала";
    default:
      return field;
  }
}

function ruleLabel(field: string, code: string): string {
  if (field === "email") return "нужен адрес почты";
  if (field === "username" && code === "username_chars") return "только латиница, цифры, _ и .";
  if (field === "username") return "от 3 до 32 символов";
  if (field === "password") return "от 8 до 128 символов";
  return code || "некорректное значение";
}

type TurnAccess = { urls: string[]; username: string; credential: string; relay_only: boolean };

export async function sfuIce(channelId: string): Promise<RTCConfiguration> {
  const { turn } = await request<{ turn?: TurnAccess }>(
    `/channels/${channelId}/voice/ice`, { method: "POST" },
  );
  if (!turn) return {};
  return {
    iceTransportPolicy: turn.relay_only ? "relay" : "all",
    iceServers: [{ urls: turn.urls, username: turn.username, credential: turn.credential }],
  };
}

export function voiceTicket(channelId: string) {
  return request<{
    url: string;
    token: string;
    can_speak: boolean;
    turn?: TurnAccess;
  }>(
    `/channels/${channelId}/voice`, { method: "POST" },
  );
}
