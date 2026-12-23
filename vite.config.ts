import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
    root: "web",
    plugins: [react()],
    clearScreen: false,
    server: { port: 1420, strictPort: true },
    // Runs only in WebView2 on Windows, so there is no need to compile to older syntax.
    build: { target: "chrome120", outDir: "dist", emptyOutDir: true },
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
