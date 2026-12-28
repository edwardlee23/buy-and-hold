import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
    root: "web",
    plugins: [react()],
    clearScreen: false,
    server: { port: 1420, strictPort: true },
    // The page runs in three engines: WebView2 on Windows (Chromium, updated by itself), WKWebView
    // on macOS and WebKitGTK on Linux. The oldest WKWebView is that of macOS 14, Safari 17
    // (minimumSystemVersion in tauri.macos.conf.json). WebKitGTK has no target of its own: the
    // AppImage brings the one that Ubuntu 22.04 has when a release is built (2.50 in 2026, about
    // Safari 26), so safari17 covers it.
    build: { target: ["chrome120", "safari17"], outDir: "dist", emptyOutDir: true },
    // A busy machine (a build alongside) slows every key typed in a test by several times: the
    // limits are for tests that hang, not for slow ones.
    test: {
        environment: "jsdom",
        setupFiles: ["./src/test/setup.ts"],
        testTimeout: 20_000,
        // Without this a test that reads style.css gets an empty text.
        css: true,
    },
});
