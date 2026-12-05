import { configDefaults, defineConfig } from "vitest/config";
import react, { reactCompilerPreset } from "@vitejs/plugin-react";
import babel from "@rolldown/plugin-babel";
import tailwindcss from "@tailwindcss/vite";
import { webviewBundle } from "./webview-bundle";

// @ts-expect-error process is a nodejs global
const host = process.env.TAURI_DEV_HOST;
// @ts-expect-error process is a nodejs global
const uploadSourceMaps = process.env.SKILL_STUDIO_WEBVIEW_SOURCE_MAPS === "1";
const REPO_ROOT = new URL("../../", import.meta.url).href;

/** Source map entries become repo paths (`apps/desktop/src/main.tsx`), which
 * the release's declared Sentry code mapping links to GitHub. */
function repoPath(source: string, sourcemapPath: string): string {
  const file = new URL(source, `file://${sourcemapPath}`).href;
  return file.startsWith(REPO_ROOT) ? decodeURIComponent(file.slice(REPO_ROOT.length)) : source;
}

// https://vite.dev/config/
export default defineConfig(async () => ({
  // babel() must come after react() so the compiler pass runs on already
  // JSX-transformed output, per @vitejs/plugin-react's documented ordering.
  plugins: [react(), babel({ presets: [reactCompilerPreset()] }), tailwindcss(), webviewBundle()],

  // The React component stack in a WebView error event (see
  // webview-telemetry.ts) is made of function names; the default Oxc minifier
  // mangles those to single letters (e.g. `Kc`), which would make the tag
  // useless in the packaged app. `mangle.keepNames` preserves only function
  // and class declaration names - everything else (locals, params) is still
  // mangled - so this costs far less bundle size than turning mangling off.
  // The compressor has its own `keepNames`: without it a named function
  // expression (`forwardRef(function Name ..)`) loses its name before the
  // mangler ever sees it.
  build: {
    sourcemap: uploadSourceMaps ? "hidden" : false,
    rolldownOptions: {
      output: {
        sourcemapPathTransform: repoPath,
        minify: {
          compress: { keepNames: { function: true, class: true } },
          mangle: { keepNames: { function: true, class: true } },
        },
      },
    },
  },

  // `*.browser.test.tsx` needs a real browser for layout; `pnpm run test:browser` runs it
  // through vitest.browser.config.ts.
  test: { exclude: [...configDefaults.exclude, "**/*.browser.test.tsx"] },

  // Vite options tailored for Tauri development and only applied in `tauri dev` or `tauri build`
  //
  // 1. prevent Vite from obscuring rust errors
  clearScreen: false,
  // 2. tauri expects a fixed port, fail if that port is not available
  server: {
    port: 1420,
    strictPort: true,
    host: host || false,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      // 3. tell Vite to ignore watching `src-tauri`
      ignored: ["**/src-tauri/**"],
    },
  },
}));
