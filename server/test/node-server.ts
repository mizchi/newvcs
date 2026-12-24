// The server on node, for the client's tests where workerd is not at hand (`test/durable.ts`
// says what it stands in for, and what it does not). Each repository's object lives as long as
// this process, in memory.
//
//   NV_ADMIN=<key> PORT=8799 node test/node-server.ts
//
// It prints `listening on <port>` once it takes requests.
import { createServer } from "node:http";
import { Readable } from "node:stream";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const worker = (await import("../src/index.ts")).default;

const objects = new Map<string, object>();
const env = {
  NV_ADMIN: process.env.NV_ADMIN ?? "",
  OBJECTS: bucket(),
  REPO: {
    idFromName: (name: string) => name,
    get(name: string) {
      let held = objects.get(name);
      if (!held) {
        const ctx = { storage: storage() };
        held = stub(new Repo(ctx as never, {} as never));
        objects.set(name, held);
      }
      return held;
    },
  },
};

const server = createServer(async (req, res) => {
  try {
    const headers = new Headers();
    for (const [key, value] of Object.entries(req.headers)) {
      if (value === undefined || ["connection", "keep-alive", "transfer-encoding", "host"].includes(key)) continue;
      for (const v of Array.isArray(value) ? value : [value]) headers.append(key, v);
    }
    // A request that says neither how long its body is nor that it comes in chunks has none (RFC
    // 9112, 6.3), as workerd gives it to the Worker.
    const bodied = req.headers["content-length"] !== undefined || req.headers["transfer-encoding"] !== undefined;
    const body = req.method === "GET" || req.method === "HEAD" || !bodied ? undefined : (Readable.toWeb(req) as unknown as ReadableStream<Uint8Array>);
    const request = new Request(`http://${req.headers.host ?? "localhost"}${req.url}`, { method: req.method, headers, body, duplex: "half" } as RequestInit);
    const response = await worker.fetch(request as never, env as never);
    res.writeHead(response.status, Object.fromEntries(response.headers));
    if (response.body) for await (const chunk of response.body as unknown as AsyncIterable<Uint8Array>) res.write(chunk);
    res.end();
  } catch (error) {
    // What workerd answers for an exception a Worker did not catch.
    if (!res.headersSent) res.writeHead(500, { "content-type": "text/plain" });
    res.end(String(error instanceof Error ? error.stack : error));
  }
});
server.keepAliveTimeout = 5000;
const port = Number(process.env.PORT ?? 8799);
server.listen(port, "127.0.0.1", () => console.log(`listening on ${port}`));
