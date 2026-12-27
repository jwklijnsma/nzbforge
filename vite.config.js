import { rmSync, writeFileSync } from "node:fs";
import { defineConfig } from "vite";

// While `vite` runs, public/hot tells Laravel to load the assets from it.
const hotFile = {
  name: "laravel-hot-file",
  configureServer(server) {
    server.httpServer?.once("listening", () => writeFileSync("public/hot", "http://localhost:5173"));
    server.httpServer?.once("close", () => rmSync("public/hot", { force: true }));
    process.once("SIGINT", () => { rmSync("public/hot", { force: true }); process.exit(); });
  },
};

export default defineConfig(({ command }) => ({
  plugins: [hotFile],
  // Preact instead of React: the same components at a fraction of the size.
  oxc: { jsx: { runtime: "automatic", importSource: "preact" } },
  publicDir: false,
  base: command === "build" ? "/build/" : "/",
  server: { port: 5173, strictPort: true, cors: true },
  build: {
    outDir: "public/build",
    emptyOutDir: true,
    manifest: "manifest.json",
    rollupOptions: { input: "resources/js/app.jsx" },
  },
}));
