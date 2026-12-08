// A request's body is read within bounds: no more bytes than the server takes for that kind of
// request, said up front or not, and no body that stops coming holds the server (seventeenth
// round: a 10 GB claim was taken, and a body sent half-way was held open without end).
import assert from "node:assert/strict";
import { test } from "node:test";
import { BodyRefused, guarded, readBody, type Bounds } from "../src/body.ts";

const quick: Bounds = { max: 1000, idleMs: 50, baseMs: 200, bytesPerSecond: 1 << 20 };

/// A stream that gives `parts`, one each `gapMs`, and then ends, or stops for good.
function trickle(parts: Uint8Array[], gapMs: number, ends = true): ReadableStream<Uint8Array> {
  let i = 0;
  return new ReadableStream({
    async pull(controller) {
      if (i > 0) await new Promise((done) => setTimeout(done, gapMs));
      if (i < parts.length) controller.enqueue(parts[i++]!);
      else if (ends) controller.close();
      else await new Promise(() => {});
    },
  });
}

const request = (body: ReadableStream<Uint8Array> | Uint8Array, length?: number) =>
  new Request("http://x/", { method: "POST", body, headers: length === undefined ? {} : { "content-length": String(length) }, duplex: "half" } as RequestInit);

const refusal = async (promise: Promise<unknown>) => {
  try {
    await promise;
  } catch (error) {
    assert.ok(error instanceof BodyRefused, String(error));
    return error;
  }
  assert.fail("the body was taken");
};

test("a body within bounds is read whole", async () => {
  const bytes = new Uint8Array(900).fill(7);
  assert.deepEqual(await readBody(request(bytes, 900), quick), bytes);
  assert.deepEqual(await readBody(request(trickle([bytes.subarray(0, 400), bytes.subarray(400)], 10)), quick), bytes);
  assert.deepEqual(await readBody(new Request("http://x/"), quick), new Uint8Array());
});

test("a length said up front past the bound is refused before anything is read", async () => {
  const asked = request(new ReadableStream<Uint8Array>({ pull: () => new Promise(() => {}) }), 10 * 1024 ** 3);
  const started = Date.now();
  const why = await refusal(readBody(asked, quick));
  assert.equal(why.status, 413);
  assert.match(why.message, /1,000 bytes/);
  assert.ok(Date.now() - started < 40, "it waited for the body");
  assert.equal(asked.bodyUsed, false);
  assert.equal(asked.body!.locked, false);
});

test("a body that runs past the bound, said or not, is refused when it does", async () => {
  const parts = Array.from({ length: 5 }, () => new Uint8Array(300));
  assert.equal((await refusal(readBody(request(trickle(parts, 1)), quick))).status, 413);
});

test("a body that stops coming is given up on", async () => {
  const started = Date.now();
  const why = await refusal(readBody(request(trickle([new Uint8Array(10)], 1, false)), quick));
  assert.equal(why.status, 408);
  assert.ok(Date.now() - started < 150, `${Date.now() - started} ms`);
});

test("a body that keeps coming too slowly is given up on as a whole", async () => {
  const parts = Array.from({ length: 20 }, () => new Uint8Array(1));
  const started = Date.now();
  const why = await refusal(readBody(request(trickle(parts, 30)), quick));
  assert.equal(why.status, 408);
  assert.ok(Date.now() - started < 300, `${Date.now() - started} ms`);
});

test("a body that does not say its length is given time for what has come, not for the most it may be", async () => {
  // Twentieth round: a chunked push sending a byte every 5 s was given 158 s, the time of 32 MiB.
  const roomy: Bounds = { max: 1 << 20, idleMs: 50, baseMs: 100, bytesPerSecond: 1 << 20 };
  const parts = Array.from({ length: 60 }, () => new Uint8Array(1));
  const started = Date.now();
  const why = await refusal(readBody(request(trickle(parts, 30)), roomy));
  assert.equal(why.status, 408);
  assert.ok(Date.now() - started < 400, `${Date.now() - started} ms`);
  const passed = await refusal(new Response(guarded(trickle(parts, 30), roomy)).arrayBuffer());
  assert.equal(passed.status, 408);
  // One that comes fast is taken, however long it is.
  const big = Array.from({ length: 8 }, () => new Uint8Array(100_000));
  assert.equal((await readBody(request(trickle(big, 1)), roomy)).length, 800_000);
});

test("a body whose key was taken back while it came is refused once it has come", async () => {
  // Twentieth round: a push begun with a key, the key taken back, the rest of the body sent, and
  // the push landed after the taking back was confirmed.
  let may = true;
  const parts = [new Uint8Array(10), new Uint8Array(10)];
  const coming = readBody(request(trickle(parts, 30)), quick, async () => may);
  may = false;
  const why = await refusal(coming);
  assert.equal(why.status, 403);
  assert.deepEqual(await readBody(request(new Uint8Array(3), 3), quick, async () => true), new Uint8Array(3));
});

test("a stream passed on is cut by the same bounds", async () => {
  const drain = async (stream: ReadableStream<Uint8Array>) => {
    let n = 0;
    for await (const chunk of stream) n += chunk.length;
    return n;
  };
  assert.equal(await drain(guarded(trickle([new Uint8Array(400), new Uint8Array(500)], 5), quick)), 900);
  assert.equal((await refusal(drain(guarded(trickle([new Uint8Array(10)], 1, false), quick)))).status, 408);
  assert.equal((await refusal(drain(guarded(trickle([new Uint8Array(600), new Uint8Array(600)], 1), quick)))).status, 413);
});

test("a body that said its length and stops coming is given up on in the time it was given", async () => {
  const started = Date.now();
  const why = await refusal(readBody(request(trickle([new Uint8Array(10)], 1, false), 500), quick));
  assert.equal(why.status, 408);
  // 200 ms, and a second for each megabyte it said it would be.
  const took = Date.now() - started;
  assert.ok(took >= 190 && took < 400, `${took} ms`);
});
