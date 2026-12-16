import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";

// Порт 5173 совпадает с cors_origins в config/default.toml.
// Прокси нужен, чтобы браузер ходил на тот же origin, что и страница.
export default defineConfig({
  plugins: [react()],
  server: {
    host: "0.0.0.0",
    port: 5173,
    proxy: {
      "/auth": "http://127.0.0.1:8080",
      "/users": "http://127.0.0.1:8080",
      "/health": "http://127.0.0.1:8080",
      "/guilds": "http://127.0.0.1:8080",
      "/channels": "http://127.0.0.1:8080",
      "/dms": "http://127.0.0.1:8080",
      "/openapi.json": "http://127.0.0.1:8080",
      "/ws": { target: "http://127.0.0.1:8080", ws: true },
      // Подписанная ссылка указывает на этот origin, чтобы PUT не упирался в CORS.
      // Host остаётся адресом страницы: он входит в подпись.
      "/voicechach": { target: "http://127.0.0.1:9000", changeOrigin: false },
    },
  },
});
