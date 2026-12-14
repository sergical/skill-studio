// Reuse the desktop build and replace only its entry point with an in-memory session.
import { fileURLToPath } from "node:url";
import desktopConfig from "../../../apps/desktop/vite.config.ts";

export default (env) =>
  desktopConfig(env).then((config) => ({
    ...config,
    base: "./",
    publicDir: false,
    build: {
      ...config.build,
      sourcemap: false,
      outDir: fileURLToPath(new URL("../public/demo", import.meta.url)),
      emptyOutDir: true,
    },
    plugins: [
      {
        name: "skill-studio-demo",
        enforce: "pre",
        resolveId(id, importer) {
          if (id === "/src/main.tsx" && importer?.endsWith("/index.html")) {
            return fileURLToPath(new URL("./desktop.js", import.meta.url));
          }
        },
      },
      ...config.plugins.filter((plugin) => plugin.name !== "skill-studio:webview-bundle"),
    ],
  }));
