import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
    root: "web",
    plugins: [react()],
    clearScreen: false,
    server: { port: 1420, strictPort: true },
    // Runs only in WebView2 on Windows, so there is no need to compile to older syntax.
    build: { target: "chrome120", outDir: "dist", emptyOutDir: true },
    test: { environment: "jsdom", setupFiles: ["./src/test/setup.ts"] },
});
