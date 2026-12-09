// A request's body, read within bounds (seventeenth round: a 10 GB claim was taken up front, and a
// body sent half-way was held open as long as the platform held it).
//
// Each kind of request has a most it takes: a length said up front past it is refused before a
// byte is read, and a body that runs past it, said or not, is refused when it does. A body that
// stops coming for `idleMs` is given up on, and so is one that has not come whole by `baseMs` and
// a second for each `bytesPerSecond` it said it would be (or the most it may be, where it said
// nothing): a writer that sends a byte now and then holds the server no longer than one that
// sends nothing. A body that said its length is given its time in all, not a clock for each part.

export type Bounds = { max: number; idleMs: number; baseMs: number; bytesPerSecond: number };

/// Why a body was not taken, and the status that says so: 413 for too large, 408 for too slow,
/// 403 for a key taken back while it came.
export class BodyRefused extends Error {
  readonly status: 400 | 403 | 408 | 413;
  constructor(status: 400 | 403 | 408 | 413, message: string) {
    super(message);
    this.status = status;
  }
}

const count = (n: number) => n.toLocaleString("en-US");
const tooLarge = (bounds: Bounds) => new BodyRefused(413, `a body of this request is ${count(bounds.max)} bytes at most`);

/// How long a body of `bytes` may take to come whole.
const allowed = (bounds: Bounds, bytes: number) => bounds.baseMs + (bytes / bounds.bytesPerSecond) * 1000;

/// The length a request says its body is, refused where it is past the bound.
function declared(request: Request, bounds: Bounds): number | null {
  const header = request.headers.get("content-length");
  if (header === null) return null;
  const said = Number(header);
  if (!Number.isSafeInteger(said) || said < 0) throw new BodyRefused(413, "a body says how long it is as a whole number of bytes");
  if (said > bounds.max) throw tooLarge(bounds);
  return said;
}

/// A clock for one body: it rejects with a 408 when the body has been quiet too long (where `idle`
/// is watched), or has taken too long in all. `heard` is called as each part comes, with how many
/// bytes have come. A body that did not say its length is given the time of what has come so far
/// (twentieth round: it was given the time of the most it might be, 158 s for a byte now and then).
function clock(bounds: Bounds, said: number | null, idle = true) {
  let reject: (error: BodyRefused) => void = () => {};
  const stopped = new Promise<never>((_, no) => (reject = no));
  // Nobody may be waiting on it when it fires: that is not an error of its own.
  stopped.catch(() => {});
  const started = Date.now();
  const late = () => reject(new BodyRefused(408, "the body of this request did not come whole in the time it is given"));
  let whole = setTimeout(late, allowed(bounds, said ?? 0));
  let quiet: ReturnType<typeof setTimeout> | undefined;
  const heard = (come = 0) => {
    clearTimeout(quiet);
    if (said === null && come > 0) {
      clearTimeout(whole);
      whole = setTimeout(late, Math.max(0, started + allowed(bounds, come) - Date.now()));
    }
    if (!idle) return;
    quiet = setTimeout(() => reject(new BodyRefused(408, `the body of this request stopped coming for ${bounds.idleMs / 1000} s`)), bounds.idleMs);
  };
  heard();
  const done = () => {
    clearTimeout(whole);
    clearTimeout(quiet);
  };
  return { stopped, heard, done };
}

/// The whole body, within `bounds`; a `BodyRefused` where it is not.
/// `still`, where it is given, is asked once the body has come whether the key that sent it may
/// still do what it asked: a key taken back while the body came is refused then, before anything
/// is made of the body (twentieth round: a push begun before its key was taken back landed after).
export async function readBody(request: Request, bounds: Bounds, still?: () => Promise<boolean>): Promise<Uint8Array> {
  const bytes = await readWhole(request, bounds);
  if (still && !(await still())) throw takenBack();
  return bytes;
}

/// What a request whose key was taken back while its body came is told.
export const TAKEN_BACK = "the key this request bears was taken back while its body came";
export const takenBack = () => new BodyRefused(403, TAKEN_BACK);

async function readWhole(request: Request, bounds: Bounds): Promise<Uint8Array> {
  const said = declared(request, bounds);
  if (!request.body) return new Uint8Array();
  // A body that said how long it is, within the bound, is read whole by the runtime: what bounds
  // how long it holds the server is the time it is given in all (a thousand small contents were
  // a fifth slower read a part at a time, each part setting a clock).
  if (said !== null) {
    const time = clock(bounds, said, false);
    try {
      const bytes = new Uint8Array(await Promise.race([request.arrayBuffer(), time.stopped]));
      if (bytes.length > bounds.max) throw tooLarge(bounds);
      return bytes;
    } finally {
      time.done();
    }
  }
  const reader = request.body.getReader();
  const time = clock(bounds, said);
  const parts: Uint8Array[] = [];
  let length = 0;
  try {
    for (;;) {
      const { done, value } = await Promise.race([reader.read(), time.stopped]);
      if (done) break;
      length += value.length;
      time.heard(length);
      if (length > bounds.max) throw tooLarge(bounds);
      parts.push(value);
    }
  } catch (error) {
    // What is left of it is not read: a sender still sending is told so by the answer.
    reader.cancel().catch(() => {});
    throw error;
  } finally {
    time.done();
  }
  if (parts.length === 1) return parts[0]!;
  const out = new Uint8Array(length);
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
}

/// The length a request says its body is, within `bounds`: for a body passed on as it comes.
export const saidLength = (request: Request, bounds: Bounds) => declared(request, bounds);

/// `stream` passed on as it comes, cut with a `BodyRefused` where it is past `bounds`.
/// Why it was cut, where it was, is `refused`: whoever it is passed on to may say only that it failed.
export function guarded(stream: ReadableStream<Uint8Array>, bounds: Bounds, said: number | null = null): ReadableStream<Uint8Array> & { refused: BodyRefused | null } {
  const reader = stream.getReader();
  const time = clock(bounds, said);
  let length = 0;
  const out: ReadableStream<Uint8Array> & { refused: BodyRefused | null } = Object.assign(new ReadableStream<Uint8Array>({
    async pull(controller) {
      try {
        const { done, value } = await Promise.race([reader.read(), time.stopped]);
        if (done) {
          time.done();
          controller.close();
          return;
        }
        length += value.length;
        time.heard(length);
        if (length > bounds.max) throw tooLarge(bounds);
        controller.enqueue(value);
      } catch (error) {
        time.done();
        if (error instanceof BodyRefused) out.refused = error;
        reader.cancel().catch(() => {});
        controller.error(error);
      }
    },
    cancel(reason) {
      time.done();
      return reader.cancel(reason);
    },
  }), { refused: null as BodyRefused | null });
  return out;
}
