import { useState, type FormEvent } from "react";

import { explain, login, register, type User } from "./api";
import { Health } from "./Health";

type Mode = "login" | "register";

export function AuthScreen({
  apiReady,
  onUser,
}: {
  apiReady: boolean;
  onUser: (user: User) => void;
}) {
  const [mode, setMode] = useState<Mode>("login");
  const [loginName, setLoginName] = useState("");
  const [username, setUsername] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  function switchMode(next: Mode): void {
    setMode(next);
    setError("");
  }

  async function submit(event: FormEvent<HTMLFormElement>): Promise<void> {
    event.preventDefault();
    setBusy(true);
    setError("");
    try {
      const user =
        mode === "register"
          ? await register({ username, email, password })
          : await login(loginName, password);
      onUser(user);
    } catch (cause) {
      setError(explain(cause));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="shell">
      <aside className="rail">
        <p className="mark">
          voice<span>chach</span>
        </p>
        <Health apiReady={apiReady} />
        <ol className="next">
          <li>Вход и профиль</li>
          <li>Текстовые каналы</li>
          <li className="now">Сейчас — события по WebSocket</li>
          <li>Потом — Redis и несколько инстансов</li>
          <li>Затем — голос</li>
        </ol>
      </aside>
      <section className="stage">
        <h1>{mode === "login" ? "Вход" : "Регистрация"}</h1>
        <p className="lede">
          После входа откроются серверы, каналы и сообщения. Страница на порту 5173, API — на 8080.
        </p>
        <div className="tabs">
          <button type="button" aria-selected={mode === "login"} onClick={() => switchMode("login")}>
            вход
          </button>
          <button
            type="button"
            aria-selected={mode === "register"}
            onClick={() => switchMode("register")}
          >
            регистрация
          </button>
        </div>
        <form
          onSubmit={(event) => {
            void submit(event);
          }}
        >
          {mode === "register" ? (
            <>
              <label>
                имя
                <input
                  name="username"
                  type="text"
                  autoComplete="username"
                  required
                  value={username}
                  onChange={(event) => setUsername(event.target.value)}
                />
              </label>
              <label>
                почта
                <input
                  name="email"
                  type="email"
                  autoComplete="email"
                  required
                  value={email}
                  onChange={(event) => setEmail(event.target.value)}
                />
              </label>
            </>
          ) : (
            <label>
              имя или почта
              <input
                name="login"
                type="text"
                autoComplete="username"
                required
                value={loginName}
                onChange={(event) => setLoginName(event.target.value)}
              />
            </label>
          )}
          <label>
            пароль
            <input
              name="password"
              type="password"
              autoComplete={mode === "login" ? "current-password" : "new-password"}
              required
              value={password}
              onChange={(event) => setPassword(event.target.value)}
            />
          </label>
          <p className="error">{error}</p>
          <button className="submit" type="submit" disabled={busy}>
            {mode === "login" ? "войти" : "создать учётную запись"}
          </button>
        </form>
      </section>
    </div>
  );
}
