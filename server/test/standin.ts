// A stand-in for Cloudflare Artifacts made of real Git (`docs/artifacts.md`, "Checking a
// deployment"): bare repositories answered by `git http-backend`, as Artifacts answers
// `receive-pack` version 1, and a binding that hands out their addresses and tokens. And the nv
// server beside it, on node, as the other tests have it. Git is the oracle: what it keeps of a
// push is read back with Git.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after } from "node:test";
import { blobIdOf, encode, type Commit, idOf } from "../src/commit.ts";
import { bucket, registerWorkerd, storage, stub } from "./durable.ts";

registerWorkerd();
const { Repo } = await import("../src/repo.ts");
const index = await import("../src/index.ts");
const worker = index.default;

export const GIT_ENV = {
  ...process.env,
  GIT_CONFIG_GLOBAL: "/dev/null",
  GIT_CONFIG_SYSTEM: "/dev/null",
  GIT_TERMINAL_PROMPT: "0",
  GIT_AUTHOR_NAME: "t",
  GIT_AUTHOR_EMAIL: "t@example.com",
  GIT_AUTHOR_DATE: "@1 +0000",
  GIT_COMMITTER_NAME: "t",
  GIT_COMMITTER_EMAIL: "t@example.com",
  GIT_COMMITTER_DATE: "@1 +0000",
};

export const text = (s: string) => new TextEncoder().encode(s);
const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
export const cat = (...parts: Uint8Array[]) => {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
  return out;
};
export const frame = (...parts: Uint8Array[]) => cat(...parts.flatMap((p) => [u32(p.length), p]));
export type Change = [string, string | null];
export const commit = (parent: Uint8Array | null, changes: Change[], message: string) =>
  encode({
    parents: parent ? [parent] : [],
    rest: text(`author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n${message}\n`),
    changes: changes.map(([path, content]) => ({ path: text(path), entry: content === null ? null : { mode: 0o100644, id: blobIdOf(text(content)) } })),
  } satisfies Commit);

export type Asked = { method: string; url: string; authorization: string | null };

/// Minted tokens, as the stand-in binding was asked for them.
export type Minted = { name: string; scope: string; ttl: number };

/// A token the stand-in holds, as Artifacts would: until it is revoked or expires.
export type Token = { id: string; plaintext: string; name: string; scope: "read" | "write"; expires: number };
/// The tokens of a stand-in, shared by its binding and its Git server (`standIn`), and what a
/// test has the binding do as it mints or revokes one.
export type Tokens = {
  live: Token[];
  revoked: string[];
  minting?: (token: Token) => Promise<void>;
  /// Answered in place of the revoke: false or a throw is a revoke not confirmed.
  revoking?: (id: string) => Promise<boolean>;
};
export const tokens = (): Tokens => ({ live: [], revoked: [] });

/// The Artifacts binding of the stand-in: a repository's address, and the tokens minted for it.
export function binding(minted: Minted[], kept: Tokens = tokens()) {
  return {
    async get(name: string) {
      return {
        async info() {
          return { name, remote: `https://artifacts.example/git/${name}.git` };
        },
        async createToken(scope: "read" | "write" = "write", ttl = 86400) {
          minted.push({ name, scope, ttl });
          const token: Token = { id: `tok-${minted.length}`, plaintext: `art_v2_${name}_${minted.length}`, name, scope, expires: Date.now() + ttl * 1000 };
          kept.live.push(token);
          await kept.minting?.(token);
          return { id: token.id, plaintext: token.plaintext, scope, expiresAt: new Date(token.expires).toISOString() };
        },
        async revokeToken(tokenOrId: string) {
          if (kept.revoking && !(await kept.revoking(tokenOrId))) return false;
          const at = kept.live.findIndex((t) => t.name === name && (t.id === tokenOrId || t.plaintext === tokenOrId));
          if (at < 0) return false;
          kept.revoked.push(kept.live[at]!.id);
          kept.live.splice(at, 1);
          return true;
        },
        [Symbol.dispose]() {},
      };
    },
  };
}

/// A directory of bare repositories, removed when the tests end; the nv server on node, its
/// objects made with `repoEnv` (the bucket of the server is added to it).
export function harness(repoEnv: Record<string, unknown> = {}) {
  const ADMIN = "a-key-of-the-tests-own-not-a-secret";
  const objects = new Map<string, object>();
  const held = new Map<string, InstanceType<typeof Repo>>();
  const OBJECTS = bucket();
  const env = {
    NV_ADMIN: ADMIN,
    OBJECTS,
    REPO: {
      idFromName: (name: string) => name,
      get(name: string) {
        let s = objects.get(name);
        if (!s) {
          const repo = new Repo({ storage: storage() } as never, { OBJECTS, ...repoEnv } as never);
          held.set(name, repo);
          objects.set(name, (s = stub(repo)));
        }
        return s;
      },
    },
  };
  const ask = (path: string, init: RequestInit = {}) =>
    worker.fetch(new Request(`http://server${path}`, { ...init, headers: { authorization: `Bearer ${ADMIN}`, ...(init.headers ?? {}) } }) as never, env as never) as Promise<Response>;

  const dir = mkdtempSync(join(tmpdir(), "nv-standin-"));
  after(() => rmSync(dir, { recursive: true, force: true }));
  const git = (args: string[], cwd = dir) => execFileSync("git", args, { cwd, env: GIT_ENV, encoding: "utf8", timeout: 60_000 }).trim();

  /// A bare repository that takes pushes over HTTP, as Artifacts does.
  function bare(name: string): string {
    const path = join(dir, `${name}.git`);
    git(["init", "-q", "--bare", path]);
    git(["config", "http.receivepack", "true"], path);
    return path;
  }

  /// `git http-backend` answering requests for the repositories under `dir`, as a `fetch` the push
  /// client is handed. `before` runs before each request is answered, and may change what Git holds.
  /// Given `kept`, it takes only a token that is live, of that repository, and of the scope
  /// asked: a write token to push, either to fetch.
  function standIn(asked: Asked[], before: (request: Request) => void = () => {}, kept?: Tokens) {
    return async (request: Request): Promise<Response> => {
      const url = new URL(request.url);
      asked.push({ method: request.method, url: url.pathname + url.search, authorization: request.headers.get("authorization") });
      before(request);
      if (kept) {
        const sent = request.headers.get("authorization") ?? "";
        const bearer = /^Bearer (.+)$/.exec(sent)?.[1];
        const basic = /^Basic (.+)$/.exec(sent)?.[1];
        const plaintext = bearer ?? (basic ? atob(basic).slice(atob(basic).indexOf(":") + 1) : null);
        const name = /^\/git\/([^/]+)\.git\//.exec(url.pathname)?.[1];
        const token = kept.live.find((t) => t.plaintext === plaintext && t.name === name && t.expires > Date.now());
        if (!token) return new Response("unauthorized", { status: 401 });
        const pushing = url.pathname.endsWith("/git-receive-pack") || url.searchParams.get("service") === "git-receive-pack";
        if (pushing && token.scope !== "write") return new Response("forbidden", { status: 403 });
      }
      const body = request.body ? new Uint8Array(await request.arrayBuffer()) : new Uint8Array();
      const child = spawn("git", ["http-backend"], {
        env: {
          ...GIT_ENV,
          GIT_PROJECT_ROOT: dir,
          GIT_HTTP_EXPORT_ALL: "1",
          PATH_INFO: url.pathname.replace(/^\/git/, ""),
          QUERY_STRING: url.search.slice(1),
          REQUEST_METHOD: request.method,
          CONTENT_TYPE: request.headers.get("content-type") ?? "",
          CONTENT_LENGTH: String(body.length),
          REMOTE_USER: "t",
          REMOTE_ADDR: "127.0.0.1",
        },
      });
      const out: Buffer[] = [];
      child.stdout.on("data", (b: Buffer) => out.push(b));
      // `http-backend` answers a GET without reading what it is sent, and may be gone before the
      // empty body is written: what it answers is what counts.
      child.stdin.on("error", () => {});
      child.stdin.end(body);
      await new Promise((done) => child.on("close", done));
      const all = Buffer.concat(out);
      const split = all.indexOf("\r\n\r\n");
      const headers = new Headers();
      let status = 200;
      for (const header of all.subarray(0, split).toString().split("\r\n")) {
        const [key, ...rest] = header.split(": ");
        if (key!.toLowerCase() === "status") status = parseInt(rest.join(": "), 10);
        else headers.append(key!, rest.join(": "));
      }
      return new Response(all.subarray(split + 4), { status, headers });
    };
  }

  /// Commits pushed to the nv server, each on the one before: their ids, oldest first.
  async function nvPush(repo: string, ref: string, steps: Change[][], on: { id: Uint8Array | null; seq: number } = { id: null, seq: 0 }) {
    let parent = on.id;
    const commits: Uint8Array[] = [];
    const contents = new Map<string, Uint8Array>();
    for (const [i, changes] of steps.entries()) {
      const c = commit(parent, changes, `commit ${on.seq + i + 1}`);
      commits.push(c);
      parent = idOf(c);
      for (const [, content] of changes) if (content !== null) contents.set(content, text(content));
    }
    const r = await ask(`/o/${repo}/push/${ref}?after=${on.seq}&commits=${commits.length}`, { method: "POST", body: frame(...commits, ...contents.values()) });
    assert.equal(r.status, 200, await r.clone().text());
    return { ids: commits.map(idOf), at: { id: parent!, seq: on.seq + commits.length }, answer: (await r.json()) as Record<string, unknown> };
  }

  /// The object of a repository itself, not what the Worker holds of it.
  const object = (name: string) => (env.REPO.get(`o/${name}`), held.get(`o/${name}`)!);
  const reading = (name: string) => index.readingOf(env as never, env.REPO.get(`o/${name}`) as never);

  return { env, ask, dir, git, bare, standIn, nvPush, object, reading };
}
