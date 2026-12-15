import { useEffect, useState } from "react";

import { health, onSessionLost, restore, type User } from "./api";
import { AuthScreen } from "./AuthScreen";
import { ChatScreen } from "./ChatScreen";

export function App() {
  const [user, setUser] = useState<User | null>(null);
  const [apiReady, setApiReady] = useState(false);
  const [booted, setBooted] = useState(false);

  useEffect(() => onSessionLost(() => setUser(null)), []);

  useEffect(() => {
    let cancelled = false;
    void (async () => {
      const status = await health();
      if (cancelled) return;
      setApiReady(status.live && status.ready);
      setUser(await restore());
      setBooted(true);
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  if (!booted) {
    return (
      <div className="shell">
        <aside className="rail">
          <p className="mark">
            voice<span>chach</span>
          </p>
          <p className="health">
            <span className="dot" />
            сервер не проверен
          </p>
        </aside>
      </div>
    );
  }

  if (!user) {
    return <AuthScreen apiReady={apiReady} onUser={setUser} />;
  }

  return (
    <ChatScreen
      user={user}
      apiReady={apiReady}
      onLogout={() => {
        setUser(null);
      }}
    />
  );
}
