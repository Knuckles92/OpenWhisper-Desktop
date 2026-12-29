import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  build: {
    rollupOptions: {
      output: {
        // Keep shared IPC out of the page chunks so floating windows can load independently.
        onlyExplicitManualChunks: true,
        manualChunks(id) {
          if (id.includes("node_modules")) {
            if (id.includes("react-dom") || id.includes("react/")) {
              return "vendor-react";
            }
            if (id.includes("lucide-react")) {
              return "vendor-icons";
            }
            if (id.includes("@tauri-apps")) {
              return "vendor-tauri";
            }
            return "vendor";
          }
          // Keep shared helpers independent of the first panel that imports them.
          const path = id.replaceAll("\\", "/");
          if (path.endsWith("/src/lib/format.ts")) return "format";
          if (path.includes("/src/overlays/")) return "overlays";
          if (path.includes("/src/pages/SettingsDialog") || path.includes("/src/pages/settings/")) {
            return "page-settings";
          }
          if (path.includes("/src/pages/SetupWizard")) return "page-setup";
          return undefined;
        },
      },
    },
  },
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
  },
});
