import react from "@vitejs/plugin-react";
import { defineConfig } from "vitest/config";

export default defineConfig({
    root: "web",
    plugins: [react()],
    clearScreen: false,
    server: { port: 1420, strictPort: true },
    // 只在 Windows 的 WebView2 執行，不必轉成舊語法。
    build: { target: "chrome120", outDir: "dist", emptyOutDir: true },
    test: { environment: "jsdom", setupFiles: ["./src/test/setup.ts"] },
});
