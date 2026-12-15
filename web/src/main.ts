import { explain, health, login, register, restore, type User } from "./api";
import { mountChat } from "./chat";

const root = document.querySelector<HTMLDivElement>("#app");
if (!root) throw new Error("#app missing");
const app: HTMLDivElement = root;

type Mode = "login" | "register";

let mode: Mode = "login";
let user: User | null = null;
let busy = false;
let errorText = "";
let apiReady = false;

function field(name: string, label: string, type: string, autocomplete: string): string {
  return `<label>${label}<input name="${name}" type="${type}" autocomplete="${autocomplete}" required /></label>`;
}

function paint(): void {
  if (user) {
    mountChat(app, user, apiReady, () => {
      user = null;
      mode = "login";
      errorText = "";
      paint();
    });
    return;
  }

  const registerFields =
    mode === "register"
      ? field("username", "имя", "text", "username") + field("email", "почта", "email", "email")
      : field("login", "имя или почта", "text", "username");

  app.innerHTML = `
    <div class="shell">
      <aside class="rail">
        <p class="mark">voice<span>chach</span></p>
        <p class="health" id="health">${
          apiReady
            ? `<span class="dot ok"></span>API <strong>готов</strong>`
            : `<span class="dot"></span>API <strong>недоступен</strong>`
        }</p>
        <ol class="next">
          <li>Вход и профиль</li>
          <li class="now">Сейчас — текстовые каналы</li>
          <li>Потом — события по WebSocket</li>
          <li>Затем — голос</li>
        </ol>
      </aside>
      <section class="stage">
        <h1>${mode === "login" ? "Вход" : "Регистрация"}</h1>
        <p class="lede">После входа откроются серверы, каналы и сообщения. Страница на порту 5173, API — на 8080.</p>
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
      </section>
    </div>
  `;
  const errorNode = app.querySelector<HTMLParagraphElement>("#error");
  if (errorNode) errorNode.textContent = errorText;
  app.querySelector<HTMLButtonElement>("#tab-login")!.onclick = () => {
    mode = "login";
    errorText = "";
    paint();
  };
  app.querySelector<HTMLButtonElement>("#tab-register")!.onclick = () => {
    mode = "register";
    errorText = "";
    paint();
  };
  app.querySelector<HTMLFormElement>("#auth")!.onsubmit = (event) => {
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
  const errorNode = app.querySelector<HTMLParagraphElement>("#error");
  if (errorNode) errorNode.textContent = "";
  const submit = app.querySelector<HTMLButtonElement>(".submit");
  if (submit) submit.disabled = true;
  try {
    await action();
    busy = false;
    paint();
  } catch (error) {
    errorText = explain(error);
    busy = false;
    const currentError = app.querySelector<HTMLParagraphElement>("#error");
    if (currentError) {
      currentError.textContent = errorText;
      const button = app.querySelector<HTMLButtonElement>(".submit");
      if (button) button.disabled = false;
    } else {
      paint();
    }
  }
}

async function boot(): Promise<void> {
  paint();
  const status = await health();
  apiReady = status.live && status.ready;
  user = await restore();
  paint();
}

void boot();
