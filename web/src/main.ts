import { explain, health, login, logout, me, register, restore, type User } from "./api";

const app = document.querySelector<HTMLDivElement>("#app");
if (!app) throw new Error("#app missing");

type Mode = "login" | "register";

let mode: Mode = "login";
let user: User | null = null;
let busy = false;
let errorText = "";
let apiReady = false;

app.innerHTML = `
  <div class="shell">
    <aside class="rail">
      <p class="mark">voice<span>chach</span></p>
      <p class="health" id="health"><span class="dot"></span>сервер не проверен</p>
      <ol class="next">
        <li class="now">Сейчас — вход и профиль</li>
        <li>Дальше — текстовые каналы</li>
        <li>Потом — события по WebSocket</li>
        <li>Затем — голос</li>
      </ol>
    </aside>
    <section class="stage" id="stage"></section>
  </div>
`;

const healthNode = document.querySelector<HTMLParagraphElement>("#health");
const stage = document.querySelector<HTMLElement>("#stage");
if (!healthNode || !stage) throw new Error("shell missing");

function paintHealth(): void {
  healthNode!.innerHTML = apiReady
    ? `<span class="dot ok"></span>API <strong>готов</strong>`
    : `<span class="dot"></span>API <strong>недоступен</strong>`;
}

function field(name: string, label: string, type: string, autocomplete: string): string {
  return `<label>${label}<input name="${name}" type="${type}" autocomplete="${autocomplete}" required /></label>`;
}

function paint(): void {
  if (!stage) return;
  if (user) {
    const created = new Date(user.created_at);
    const createdText = Number.isNaN(created.getTime())
      ? user.created_at
      : created.toLocaleString("ru-RU");
    stage.innerHTML = `
      <h1>Вы вошли</h1>
      <p class="lede">Текстовых каналов ещё нет: сервер пока умеет только учётную запись. Следующий шаг — этап 2 в плане.</p>
      <div class="card">
        <dl>
          <dt>имя</dt><dd id="username"></dd>
          <dt>почта</dt><dd id="email"></dd>
          <dt>id</dt><dd id="userid"></dd>
          <dt>создан</dt><dd id="created"></dd>
        </dl>
        <div class="actions">
          <button class="ghost" id="refresh" type="button">обновить профиль</button>
          <button class="ghost" id="signout" type="button">выйти</button>
        </div>
      </div>
    `;
    document.querySelector("#username")!.textContent = user.username;
    document.querySelector("#email")!.textContent = user.email;
    document.querySelector("#userid")!.textContent = user.id;
    document.querySelector("#created")!.textContent = createdText;
    document.querySelector<HTMLButtonElement>("#refresh")!.onclick = () => {
      void run(async () => {
        user = await me();
      });
    };
    document.querySelector<HTMLButtonElement>("#signout")!.onclick = () => {
      void run(async () => {
        await logout();
        user = null;
        mode = "login";
        errorText = "";
      });
    };
    return;
  }

  const registerFields =
    mode === "register"
      ? field("username", "имя", "text", "username") + field("email", "почта", "email", "email")
      : field("login", "имя или почта", "text", "username");

  stage.innerHTML = `
    <h1>${mode === "login" ? "Вход" : "Регистрация"}</h1>
    <p class="lede">Клиент говорит с API на этом же адресе. Сервер слушает порт 8080, страница — 5173.</p>
    <div class="tabs">
      <button type="button" id="tab-login" aria-selected="${mode === "login"}">вход</button>
      <button type="button" id="tab-register" aria-selected="${mode === "register"}">регистрация</button>
    </div>
    <form id="auth">
      ${registerFields}
      ${field("password", "пароль", "password", mode === "login" ? "current-password" : "new-password")}
      <p class="error" id="error"></p>
      <button class="submit" type="submit" ${busy ? "disabled" : ""}>${mode === "login" ? "войти" : "создать учётную запись"}</button>
    </form>
  `;
  document.querySelector<HTMLParagraphElement>("#error")!.textContent = errorText;
  document.querySelector<HTMLButtonElement>("#tab-login")!.onclick = () => {
    mode = "login";
    errorText = "";
    paint();
  };
  document.querySelector<HTMLButtonElement>("#tab-register")!.onclick = () => {
    mode = "register";
    errorText = "";
    paint();
  };
  document.querySelector<HTMLFormElement>("#auth")!.onsubmit = (event) => {
    event.preventDefault();
    const data = new FormData(event.currentTarget as HTMLFormElement);
    const password = String(data.get("password") ?? "");
    void run(async () => {
      if (mode === "register") {
        user = await register({
          username: String(data.get("username") ?? ""),
          email: String(data.get("email") ?? ""),
          password,
        });
      } else {
        user = await login(String(data.get("login") ?? ""), password);
      }
      errorText = "";
    });
  };
}

async function run(action: () => Promise<void>): Promise<void> {
  busy = true;
  errorText = "";
  const errorNode = document.querySelector<HTMLParagraphElement>("#error");
  if (errorNode) errorNode.textContent = "";
  const submit = document.querySelector<HTMLButtonElement>(".submit");
  if (submit) submit.disabled = true;
  try {
    await action();
    busy = false;
    paint();
  } catch (error) {
    errorText = explain(error);
    busy = false;
    const currentError = document.querySelector<HTMLParagraphElement>("#error");
    if (currentError) {
      currentError.textContent = errorText;
      const button = document.querySelector<HTMLButtonElement>(".submit");
      if (button) button.disabled = false;
    } else {
      paint();
    }
  }
}

async function boot(): Promise<void> {
  const status = await health();
  apiReady = status.live && status.ready;
  paintHealth();
  user = await restore();
  paint();
}

void boot();
