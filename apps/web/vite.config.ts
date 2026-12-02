import { createHash } from "node:crypto";
import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { defineConfig, loadEnv, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

function offlineShell(): Plugin {
  return {
    name: "openmirasim-offline-shell",
    apply: "build",
    enforce: "post",
    async writeBundle({ dir }, bundle) {
      if (!dir) this.error("Missing the workbench output directory");
      // Vite rewrites preload dependencies after user generateBundle hooks.
      // Hash the bytes served by the deployment, including lazy chunks.
      const assets = Object.keys(bundle).filter(path => path.startsWith("assets/") && !path.endsWith(".map")).sort();
      const files: Record<string, string> = {};
      for (const path of ["index.html", ...assets, "manifest.webmanifest", "icons/icon.svg"]) {
        const bytes = await readFile(join(dir, path));
        const url = path === "index.html" ? "/" : "/" + path;
        files[url] = "sha256-" + createHash("sha256").update(bytes).digest("base64");
      }
      const revision = createHash("sha256").update(JSON.stringify(files)).digest("hex").slice(0, 16);
      const worker = await readFile(new URL("./public/sw.js", import.meta.url), "utf8");
      await writeFile(join(dir, "sw.js"), `self.OPENMIRASIM_SHELL = ${JSON.stringify({ revision, files })};\n${worker}`);
    },
  };
}

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, ".", "");
  const apiTarget = env.OM_SERVER_URL || "http://127.0.0.1:4939";

  return {
    plugins: [react(), offlineShell()],
    server: {
      host: "127.0.0.1",
      port: 5173,
      proxy: {
        "/api": {
          target: apiTarget,
          changeOrigin: true,
        },
        "/ws": {
          target: apiTarget.replace(/^http/, "ws"),
          ws: true,
          changeOrigin: true,
        },
      },
    },
    build: {
      outDir: "dist",
      sourcemap: false,
    },
  };
});
