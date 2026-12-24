import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Everything is bundled; the app must work fully offline (no CDN).
// Served from here, the UI talks to gantry-dev-server on ws://<host>:8095/ws, or to the
// in-browser mock with ?mock in the URL. Inside Tauri it uses invoke()/listen().
export default defineConfig({
  plugins: [react()],
  base: "./",
  clearScreen: false,
  build: { outDir: "dist", chunkSizeWarningLimit: 1500, target: "es2021" },
  server: { port: 5173, strictPort: false },
});
