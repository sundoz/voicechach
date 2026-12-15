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

export function mountChat(
  root: HTMLElement,
  user: User,
  apiReady: boolean,
  onLogout: () => void,
): void {
  root.innerHTML = `
    <div class="chat-shell">
      <aside class="col">
        <div class="col-head">
          <p class="mark">voice<span>chach</span></p>
          <p class="health">${apiReady ? `<span class="dot ok"></span>API <strong>готов</strong>` : `<span class="dot"></span>API <strong>недоступен</strong>`}</p>
        </div>
        <div id="guild-list" class="col-scroll"></div>
        <div class="col-foot">
          <form id="create-guild" class="stack">
            <input name="name" maxlength="80" placeholder="новый сервер" aria-label="название сервера" autocomplete="off" required />
            <button class="submit" type="submit">создать сервер</button>
          </form>
          <form id="join-guild" class="stack">
            <input name="code" maxlength="32" placeholder="код приглашения" aria-label="код приглашения" autocomplete="off" required />
            <button class="ghost" type="submit">войти по коду</button>
          </form>
          <div class="me-row">
            <p class="me" id="me-name"></p>
            <button id="signout" class="ghost" type="button">выйти</button>
          </div>
        </div>
      </aside>
      <aside class="col">
        <div class="col-head">
          <h1 id="guild-title">Сервер</h1>
          <p class="invite" id="invite"></p>
        </div>
        <div id="channel-list" class="col-scroll"></div>
        <form id="create-channel" class="stack foot-form">
          <input name="name" maxlength="80" placeholder="новый канал" aria-label="название канала" autocomplete="off" required />
          <select name="kind" aria-label="тип канала">
            <option value="text">текст</option>
            <option value="voice">голос</option>
          </select>
          <button class="submit" type="submit">добавить</button>
        </form>
      </aside>
      <section class="col thread">
        <div class="thread-head">
          <h1 id="channel-title">Канал</h1>
        </div>
        <button id="older" class="older" type="button" hidden>раньше</button>
        <div id="messages" class="col-scroll"></div>
        <p class="error" id="chat-error"></p>
        <p class="voice-note" id="voice-note" hidden>Голосовые каналы пока только в списке: говорить в них можно будет на этапе голоса.</p>
        <form id="composer" class="composer">
          <input name="content" maxlength="2000" placeholder="сообщение" aria-label="сообщение" autocomplete="off" required />
          <button class="submit" type="submit">отправить</button>
        </form>
      </section>
    </div>
  `;

  const guildList = required<HTMLDivElement>("#guild-list");
  const channelList = required<HTMLDivElement>("#channel-list");
  const messageList = required<HTMLDivElement>("#messages");
  const guildTitle = required<HTMLHeadingElement>("#guild-title");
  const channelTitle = required<HTMLHeadingElement>("#channel-title");
  const invite = required<HTMLParagraphElement>("#invite");
  const errorNode = required<HTMLParagraphElement>("#chat-error");
  const older = required<HTMLButtonElement>("#older");
  const voiceNote = required<HTMLParagraphElement>("#voice-note");
  const composer = required<HTMLFormElement>("#composer");
  const createChannelForm = required<HTMLFormElement>("#create-channel");
  required<HTMLParagraphElement>("#me-name").textContent = user.username;

  let guilds: Guild[] = [];
  let channels: Channel[] = [];
  let messages: ChatMessage[] = [];
  let guildId: string | null = null;
  let channelId: string | null = null;
  let nextBefore: string | null = null;
  let busy = false;

  function currentGuild(): Guild | undefined {
    return guilds.find((guild) => guild.id === guildId);
  }

  function currentChannel(): Channel | undefined {
    return channels.find((channel) => channel.id === channelId);
  }

  function showError(error: unknown): void {
    errorNode.textContent = explain(error);
  }

  async function run(action: () => Promise<void>): Promise<void> {
    if (busy) return;
    busy = true;
    errorNode.textContent = "";
    try {
      await action();
    } catch (error) {
      showError(error);
    } finally {
      busy = false;
    }
  }

  function renderGuilds(): void {
    guildList.replaceChildren();
    if (guilds.length === 0) {
      guildList.append(hint("Пока нет серверов. Создайте свой или войдите по коду."));
      return;
    }
    for (const guild of guilds) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "nav";
      button.textContent = guild.name;
      button.setAttribute("aria-current", guild.id === guildId ? "true" : "false");
      button.onclick = () => {
        void run(() => selectGuild(guild.id));
      };
      guildList.append(button);
    }
  }

  function renderChannels(): void {
    channelList.replaceChildren();
    const guild = currentGuild();
    guildTitle.textContent = guild?.name ?? "Сервер";
    invite.textContent = guild ? `код ${guild.invite_code}` : "";
    createChannelForm.hidden = !guild;
    if (!guild) {
      channelList.append(hint("Сначала выберите сервер."));
      return;
    }
    if (channels.length === 0) {
      channelList.append(hint("В сервере ещё нет каналов."));
      return;
    }
    for (const channel of channels) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "nav";
      button.append(document.createTextNode(channel.name));
      if (channel.kind === "voice") {
        const kind = document.createElement("span");
        kind.className = "kind";
        kind.textContent = "голос";
        button.append(kind);
      }
      button.setAttribute("aria-current", channel.id === channelId ? "true" : "false");
      button.onclick = () => {
        void run(() => selectChannel(channel.id));
      };
      channelList.append(button);
    }
  }

  function renderMessages(): void {
    const channel = currentChannel();
    channelTitle.textContent = channel
      ? channel.kind === "voice"
        ? `${channel.name} · голос`
        : channel.name
      : "Канал";
    const text = channel?.kind === "text";
    composer.hidden = !text;
    voiceNote.hidden = channel?.kind !== "voice";
    older.hidden = !nextBefore;
    messageList.replaceChildren();
    if (!channel) {
      messageList.append(hint("Выберите канал."));
      return;
    }
    if (channel.kind === "voice") return;
    if (messages.length === 0) {
      messageList.append(hint("В канале пока пусто. Напишите первое сообщение."));
      return;
    }
    for (const message of messages) messageList.append(renderMessage(message));
  }

  function renderMessage(message: ChatMessage): HTMLElement {
    const article = document.createElement("article");
    article.className = "msg";
    const meta = document.createElement("div");
    meta.className = "msg-meta";
    const author = document.createElement("strong");
    author.textContent = message.author_username;
    const time = document.createElement("time");
    time.dateTime = message.created_at;
    time.textContent = formatTime(message.created_at);
    meta.append(author, time);
    if (message.edited_at) {
      const edited = document.createElement("span");
      edited.textContent = "изменено";
      meta.append(edited);
    }
    const body = document.createElement("p");
    body.className = "msg-body";
    body.textContent = message.content;
    article.append(meta, body);
    if (message.author_id === user.id) {
      const actions = document.createElement("div");
      actions.className = "msg-actions";
      const edit = document.createElement("button");
      edit.type = "button";
      edit.textContent = "править";
      edit.onclick = () => startEdit(message, body, actions);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.textContent = "удалить";
      remove.onclick = () => {
        void run(async () => {
          if (!channelId) return;
          await deleteMessage(channelId, message.id);
          messages = messages.filter((item) => item.id !== message.id);
          renderMessages();
        });
      };
      actions.append(edit, remove);
      article.append(actions);
    }
    return article;
  }

  function startEdit(message: ChatMessage, body: HTMLElement, actions: HTMLElement): void {
    const input = document.createElement("input");
    input.value = message.content;
    input.maxLength = 2000;
    input.ariaLabel = "новый текст";
    const save = document.createElement("button");
    save.type = "button";
    save.textContent = "сохранить";
    const cancel = document.createElement("button");
    cancel.type = "button";
    cancel.textContent = "отмена";
    save.onclick = () => {
      void run(async () => {
        if (!channelId) return;
        const updated = await editMessage(channelId, message.id, input.value);
        const index = messages.findIndex((item) => item.id === message.id);
        if (index >= 0) messages[index] = updated;
        renderMessages();
      });
    };
    cancel.onclick = () => {
      body.hidden = false;
      actions.hidden = false;
      input.remove();
      save.remove();
      cancel.remove();
    };
    body.hidden = true;
    actions.hidden = true;
    body.after(input, save, cancel);
    input.focus();
  }

  async function selectGuild(id: string): Promise<void> {
    guildId = id;
    channelId = null;
    messages = [];
    nextBefore = null;
    channels = await listChannels(id);
    channelId = channels.find((channel) => channel.kind === "text")?.id ?? channels[0]?.id ?? null;
    renderGuilds();
    renderChannels();
    await showChannel(true);
  }

  async function selectChannel(id: string): Promise<void> {
    channelId = id;
    renderChannels();
    await showChannel(true);
  }

  async function showChannel(scroll: boolean): Promise<void> {
    const channel = currentChannel();
    if (!channel || channel.kind !== "text") {
      messages = [];
      nextBefore = null;
      renderMessages();
      return;
    }
    const page = await listMessages(channel.id);
    messages = page.messages.slice().reverse();
    nextBefore = page.next_before;
    renderMessages();
    if (scroll) messageList.scrollTop = messageList.scrollHeight;
  }

  async function loadGuilds(prefer?: string): Promise<void> {
    guilds = await listGuilds();
    if (prefer && guilds.some((guild) => guild.id === prefer)) guildId = prefer;
    else if (!guildId || !guilds.some((guild) => guild.id === guildId)) {
      guildId = guilds[0]?.id ?? null;
    }
    renderGuilds();
    if (!guildId) {
      channels = [];
      channelId = null;
      messages = [];
      nextBefore = null;
      renderChannels();
      renderMessages();
      return;
    }
    channels = await listChannels(guildId);
    if (!channels.some((channel) => channel.id === channelId)) {
      channelId = channels.find((channel) => channel.kind === "text")?.id ?? channels[0]?.id ?? null;
    }
    renderChannels();
    await showChannel(true);
  }

  required<HTMLFormElement>("#create-guild").onsubmit = (event) => {
    event.preventDefault();
    const form = event.currentTarget as HTMLFormElement;
    const name = String(new FormData(form).get("name") ?? "");
    void run(async () => {
      const guild = await createGuild(name);
      form.reset();
      await loadGuilds(guild.id);
    });
  };

  required<HTMLFormElement>("#join-guild").onsubmit = (event) => {
    event.preventDefault();
    const form = event.currentTarget as HTMLFormElement;
    const code = String(new FormData(form).get("code") ?? "");
    void run(async () => {
      const guild = await joinGuild(code);
      form.reset();
      await loadGuilds(guild.id);
    });
  };

  createChannelForm.onsubmit = (event) => {
    event.preventDefault();
    const form = event.currentTarget as HTMLFormElement;
    const data = new FormData(form);
    void run(async () => {
      if (!guildId) return;
      const channel = await createChannel(
        guildId,
        String(data.get("name") ?? ""),
        String(data.get("kind") ?? "text"),
      );
      form.reset();
      channels = await listChannels(guildId);
      channelId = channel.id;
      renderChannels();
      await showChannel(true);
    });
  };

  composer.onsubmit = (event) => {
    event.preventDefault();
    const form = event.currentTarget as HTMLFormElement;
    const input = form.elements.namedItem("content");
    if (!(input instanceof HTMLInputElement) || !channelId) return;
    const content = input.value;
    const target = channelId;
    void run(async () => {
      const created = await sendMessage(target, content);
      messages.push(created);
      input.value = "";
      renderMessages();
      messageList.scrollTop = messageList.scrollHeight;
    });
  };

  older.onclick = () => {
    void run(async () => {
      const channel = currentChannel();
      if (!channel || !nextBefore) return;
      const page = await listMessages(channel.id, nextBefore);
      const height = messageList.scrollHeight;
      messages = [...page.messages.slice().reverse(), ...messages];
      nextBefore = page.next_before;
      renderMessages();
      messageList.scrollTop += messageList.scrollHeight - height;
    });
  };

  required<HTMLButtonElement>("#signout").onclick = () => {
    void run(async () => {
      await logout();
      onLogout();
    });
  };

  void run(() => loadGuilds());
}

function required<T extends Element>(selector: string): T {
  const node = document.querySelector<T>(selector);
  if (!node) throw new Error(`${selector} missing`);
  return node;
}

function hint(text: string): HTMLParagraphElement {
  const node = document.createElement("p");
  node.className = "hint";
  node.textContent = text;
  return node;
}

function formatTime(value: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return value;
  return date.toLocaleString("ru-RU");
}
