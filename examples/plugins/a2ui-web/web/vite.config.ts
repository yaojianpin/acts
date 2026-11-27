import path from "node:path";
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";

// The static build lands in ../web/dist; `a2ui-web` (the customer web server,
// src/web.rs) serves that directory as-is. In `bun run dev` the API and the
// SSE stream proxy to the server on 9900 so the page works un-bundled too.
export default defineConfig({
  plugins: [react(), tailwindcss()],
  resolve: {
    alias: { "@": path.resolve(__dirname, "./src") },
  },
  server: {
    proxy: {
      "/api": "http://127.0.0.1:9900",
      "/events": { target: "http://127.0.0.1:9900", ws: false },
    },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
});
