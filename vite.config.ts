import { defineConfig } from "vite";
import vue from "@vitejs/plugin-vue";

export default defineConfig({
  cacheDir: "/tmp/msmanager-vite-cache",
  plugins: [vue()],
  server: {
    host: "127.0.0.1",
    port: 1420,
    strictPort: true,
    watch: {
      usePolling: true,
      interval: 700,
      binaryInterval: 1200,
      ignored: [
        "**/.cargo-target/**",
        "**/.cargo-home/**",
        "**/.npm-cache/**",
        "**/.pw-browsers/**",
        "**/src-tauri/target/**",
        "**/node_modules/**"
      ]
    }
  },
  clearScreen: false
});
