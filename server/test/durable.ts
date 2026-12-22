// What the server takes from the Workers runtime, on node: a Durable Object's storage on node's
// SQLite, a bucket in memory, `.wasm` imports compiled, and the stream the runtime adds. Held to
// a Durable Object's limits where they bear on what the server does: a row of 2 MB at most
// (SQLITE_TOOBIG), and a value of 32 MiB at most handed between the object and the Worker.
//
// It stands in for workerd where workerd is not at hand. It is not workerd: what the runtime
// does differently (CPU limits, memory, isolates, how calls to an object queue) is not here.
import { register } from "node:module";
import { DatabaseSync } from "node:sqlite";
import { serialize } from "node:v8";

/// Imports of the runtime's own: `cloudflare:workers` (all the server takes from it is the base
/// class of a Durable Object), and `.wasm` modules, compiled as the runtime compiles them.
export function registerWorkerd(): void {
  register(
    "data:text/javascript," +
      encodeURIComponent(`
        export async function resolve(specifier, context, next) {
          if (specifier === "cloudflare:workers") return { url: "data:text/javascript,export class DurableObject { constructor(ctx, env) { this.ctx = ctx; this.env = env; } }", shortCircuit: true };
          return next(specifier, context);
        }
        export async function load(url, context, next) {
          if (url.endsWith(".wasm")) {
            return { format: "module", shortCircuit: true, source: "import { readFileSync } from 'node:fs'; export default new WebAssembly.Module(readFileSync(new URL(" + JSON.stringify(url) + ")));" };
          }
          return next(url, context);
        }`),
  );
  // A stream that passes on exactly as many bytes as it was told, which the bucket needs to
  // take a body whose length it is not given otherwise.
  (globalThis as { FixedLengthStream?: unknown }).FixedLengthStream = class extends TransformStream<Uint8Array, Uint8Array> {
    constructor(length: number) {
      let seen = 0;
      super({
        transform(chunk, controller) {
          seen += chunk.length;
          if (seen > length) throw new Error("the stream ran past the length it was given");
          controller.enqueue(chunk);
        },
        flush() {
          if (seen !== length) throw new Error("the stream stopped short of the length it was given");
        },
      });
    }
  };
}

/// The most a row may hold in a Durable Object's SQLite.
export const DO_ROW = 2 * 1000 * 1000;
/// The most a value handed between a Durable Object and a Worker may be.
export const RPC_LIMIT = 32 * 1024 * 1024;

/// A Durable Object's `storage`: `sql.exec` and `transactionSync`, on node's SQLite.
export function storage() {
  const db = new DatabaseSync(":memory:");
  const arg = (v: unknown) => (v instanceof ArrayBuffer ? new Uint8Array(v) : v);
  const size = (v: unknown) => (v instanceof Uint8Array ? v.length : typeof v === "string" ? new TextEncoder().encode(v).length : 8);
  const sql = {
    exec<T>(query: string, ...args: unknown[]) {
      const values = args.map(arg);
      if (values.reduce<number>((n, v) => n + size(v), 0) > DO_ROW) throw new Error("string or blob too big: SQLITE_TOOBIG");
      if (values.length === 0 && query.includes(";")) {
        db.exec(query);
        return { toArray: () => [] as T[], rowsWritten: 0 };
      }
      const rows = db.prepare(query).all(...(values as never[])) as Record<string, unknown>[];
      const written = Number((db.prepare("SELECT changes() AS n").get() as { n: number }).n);
      // A Durable Object hands a blob over as an ArrayBuffer.
      for (const row of rows) for (const k in row) if (row[k] instanceof Uint8Array) row[k] = (row[k] as Uint8Array).slice().buffer;
      return { toArray: () => rows as T[], rowsWritten: written };
    },
  };
  let depth = 0;
  return {
    db,
    sql,
    /// When the object's alarm goes off, or null: set and taken back as the runtime's is. The
    /// tests call `alarm()` themselves.
    alarm: null as number | null,
    async getAlarm(): Promise<number | null> {
      return this.alarm;
    },
    async setAlarm(at: number | Date): Promise<void> {
      this.alarm = typeof at === "number" ? at : at.getTime();
    },
    async deleteAlarm(): Promise<void> {
      this.alarm = null;
    },
    transactionSync<T>(fn: () => T): T {
      const name = `t${depth++}`;
      db.exec(`SAVEPOINT ${name}`);
      try {
        const out = fn();
        db.exec(`RELEASE ${name}`);
        return out;
      } catch (e) {
        db.exec(`ROLLBACK TO ${name}`);
        db.exec(`RELEASE ${name}`);
        throw e;
      } finally {
        depth--;
      }
    },
  };
}

/// How large a value is as it crosses from the object to the Worker, near enough.
export function crossing(value: unknown): number {
  if (value instanceof Uint8Array) return value.length;
  if (value instanceof ArrayBuffer) return value.byteLength;
  if (typeof value === "string") return value.length;
  if (value instanceof Map) return [...value.entries()].reduce<number>((n, e) => n + crossing(e), 0);
  if (value instanceof Set) return [...value].reduce<number>((n, v) => n + crossing(v), 0);
  if (Array.isArray(value)) return value.reduce<number>((n, v) => n + crossing(v), 0);
  if (value && typeof value === "object") return Object.values(value).reduce<number>((n, v) => n + crossing(v), 0);
  return 8;
}

/// How large a value is serialized, as it crosses: V8's serializer, which workerd's calls between
/// a Worker and an object use too. An object or a small array of bytes costs more than its bytes
/// (round 29: directories handed to the object as objects of their entries were 1.5 to 3 times
/// their bytes, and 20 MiB of them were refused by workerd). Worked out only where it may matter.
export function serialized(value: unknown): number {
  const near = crossing(value);
  return near < 1 << 20 ? near : serialize(value).length;
}

/// What the Worker holds of an object: each call answered as a call to another object is, a
/// copy of what it returned, after it returned, and never more than may cross.
export function stub<T extends object>(inner: T): T {
  return new Proxy(inner, {
    get(target, key) {
      if (key === "inner") return target;
      const value = Reflect.get(target, key);
      if (typeof value !== "function") return value;
      return async (...args: unknown[]) => {
        const sent = serialized(args);
        if (sent > RPC_LIMIT) throw new Error(`Serialized RPC arguments or return values are limited to 32MiB, but the size of this value was: ${sent} bytes`);
        const out = await value.apply(target, structuredClone(args));
        const size = serialized(out);
        if (size > RPC_LIMIT) throw new Error(`Serialized RPC arguments or return values are limited to 32MiB, but the size of this value was: ${size} bytes`);
        return structuredClone(out);
      };
    },
  });
}

type Body = Uint8Array | ArrayBuffer | string | ReadableStream<Uint8Array> | null;

/// A bucket in memory, with the calls of R2's the server makes.
export function bucket() {
  const objects = new Map<string, Uint8Array>();
  const object = (bytes: Uint8Array) => ({
    size: bytes.length,
    body: new Blob([bytes]).stream(),
    arrayBuffer: async () => bytes.slice().buffer,
    text: async () => new TextDecoder().decode(bytes),
  });
  return {
    objects,
    async get(key: string, options: { range?: { offset?: number; length?: number } } = {}) {
      const bytes = objects.get(key);
      if (!bytes) return null;
      const from = options.range?.offset ?? 0;
      const to = options.range?.length === undefined ? bytes.length : from + options.range.length;
      if (from > bytes.length || to > bytes.length) throw new Error("get: the range is not within the object");
      return object(bytes.slice(from, to));
    },
    async head(key: string) {
      const bytes = objects.get(key);
      return bytes ? { size: bytes.length } : null;
    },
    async put(key: string, value: Body) {
      let bytes: Uint8Array;
      if (value === null) bytes = new Uint8Array();
      else if (typeof value === "string") bytes = new TextEncoder().encode(value);
      else if (value instanceof Uint8Array) bytes = value.slice();
      else if (value instanceof ArrayBuffer) bytes = new Uint8Array(value.slice(0));
      else bytes = new Uint8Array(await new Response(value).arrayBuffer());
      objects.set(key, bytes);
      return { size: bytes.length };
    },
    async delete(key: string) {
      objects.delete(key);
    },
  };
}
