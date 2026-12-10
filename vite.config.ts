import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, ".", ["VITE_SOLAR_MOBILE", "TAURI_DEV_HOST"]);
  const mobileDevHost = env.VITE_SOLAR_MOBILE === "1" ? env.TAURI_DEV_HOST : undefined;
  return {
    plugins: [react()],
    clearScreen: false,
    server: {
      host: mobileDevHost || "127.0.0.1",
      port: 1420,
      strictPort: true,
    },
    build: { target: "es2022", sourcemap: true },
  };
});
