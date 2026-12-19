// The scripted checks send some requests through node's own http client, to send a body slowly or
// say a length it does not have. Run against a deployment (`tools/check-server.sh`), those
// requests bear the server's own key: they go over https where the address says https, never in
// the clear.

import { test } from "node:test";
import assert from "node:assert/strict";
import { createServer, type Socket } from "node:net";
import { rawRequest } from "./raw.ts";

/// The first bytes a client sends to a listener on this machine, for an address of the given scheme.
async function firstBytes(scheme: "http" | "https"): Promise<Buffer> {
  let socket: Socket | undefined;
  const listener = createServer();
  const got = new Promise<Buffer>((done) =>
    listener.on("connection", (s) => {
      socket = s;
      s.once("data", done);
    }),
  );
  await new Promise<void>((done) => listener.listen(0, "127.0.0.1", done));
  const { port } = listener.address() as { port: number };
  const asked = rawRequest(new URL(`${scheme}://127.0.0.1:${port}/o/r/push/main?after=0`), { method: "POST", headers: { authorization: "Bearer not-a-real-key" } }, () => {});
  asked.on("error", () => {});
  asked.write("x");
  const bytes = await got;
  asked.destroy();
  socket?.destroy();
  listener.close();
  return bytes;
}

test("a request to an https address opens with TLS, and the key is not in what is sent", async () => {
  const bytes = await firstBytes("https");
  assert.equal(bytes[0], 0x16, "a TLS handshake record");
  assert.ok(!bytes.includes("not-a-real-key"), "the key went in the clear");
});

test("a request to an http address on this machine is plain http, to the path asked", async () => {
  const bytes = String(await firstBytes("http"));
  assert.match(bytes, /^POST \/o\/r\/push\/main\?after=0 HTTP\/1\.1\r\n/);
});
