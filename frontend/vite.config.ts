import { defineConfig, loadEnv } from "vite";
import react from "@vitejs/plugin-react";
import { readFileSync } from "node:fs";
import { Agent } from "node:https";
import { rootCertificates } from "node:tls";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";

export default defineConfig(({ command, mode }) => {
  if (command !== "serve") return { plugins: [react()] };
  // Browser tests intercept every API request; this isolated fixture server
  // never connects to Bucket or Mailcow. The application has no HTTP mode.
  if (process.env.BUCKET_E2E_FIXTURES === "1")
    return { plugins: [react()], server: { host: "127.0.0.1" } };
  const root = fileURLToPath(new URL("../", import.meta.url));
  const env = loadEnv(mode, root, "BUCKET_");
  const cert = readFileSync(
    resolve(root, env.BUCKET_TLS_CERT ?? "certs/fullchain.pem"),
  );
  const key = readFileSync(
    resolve(root, env.BUCKET_TLS_KEY ?? "certs/privkey.pem"),
  );
  const api = new URL(env.BUCKET_PUBLIC_URL ?? "https://localhost:5173");
  if (api.protocol !== "https:")
    throw new Error("BUCKET_PUBLIC_URL must use HTTPS");
  api.port = env.BUCKET_BIND?.match(/:(\d+)$/)?.[1] ?? "8080";
  return {
    plugins: [react()],
    server: {
      host: "localhost",
      https: { cert, key },
      proxy: {
        "/api": {
          target: api.origin,
          agent: new Agent({
            ca: [...rootCertificates, cert],
            allowPartialTrustChain: true,
          }),
        },
      },
    },
  };
});
