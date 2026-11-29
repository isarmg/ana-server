import { fileURLToPath } from "node:url";
import { preview } from "vite";

export const adminFixtureHost = "admin.ana.invalid";

export async function previewAdmin() {
  const server = await preview({
    root: fileURLToPath(new URL("../", import.meta.url)),
    preview: { host: "127.0.0.1", port: 0, strictPort: true, allowedHosts: [adminFixtureHost] },
  });
  const address = server.httpServer.address();
  if (!address || typeof address !== "object") {
    await server.close();
    throw new Error("Vite preview did not bind a TCP port");
  }
  return { origin: `http://127.0.0.1:${address.port}`, close: () => server.close() };
}
