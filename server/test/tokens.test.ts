// Tokens for Git's readers (`docs/artifacts.md`, "A ref has one writer"): a key that may read a
// mirrored repository is handed a `read` token of its Artifacts repository, and the token is
// revoked when the key is taken back, when its label is given another key, and when the mirror is
// taken back or set elsewhere, before that is answered. Against the stand-in (`./standin.ts`),
// which refuses a token as Artifacts would once it is revoked.
import assert from "node:assert/strict";
import { test } from "node:test";
import { binding, harness, type Minted, tokens } from "./standin.ts";

const mirror = await import("../src/mirror.ts");

const minted: Minted[] = [];
const kept = tokens();
const { ask, bare, standIn, nvPush, object } = harness({ ARTIFACTS: binding(minted, kept) });
const real = standIn([], () => {}, kept);
mirror.transport.fetch = real;

type Handed = { remote: string; token: string; expires: string };
const key = async (name: string, label: string, may = "read") => {
  const r = await ask(`/o/${name}/keys/${label}?may=${may}`, { method: "POST" });
  assert.equal(r.status, 200, await r.clone().text());
  return (await r.json()) as { key: string; hash: string };
};
const asking = (name: string, bearer: string) => ask(`/o/${name}/token/read`, { method: "POST", headers: { authorization: `Bearer ${bearer}` } });
const token = async (name: string, bearer: string) => {
  const r = await asking(name, bearer);
  assert.equal(r.status, 200, await r.clone().text());
  return (await r.json()) as Handed;
};
/// The first request of a fetch, `info/refs` of `upload-pack`, with the token as Git sends it.
const fetchWith = (handed: Handed, basic = false) =>
  real(
    new Request(`${handed.remote}/info/refs?service=git-upload-pack`, {
      headers: { authorization: basic ? `Basic ${btoa(`x:${handed.token}`)}` : `Bearer ${handed.token}` },
    }),
  );
const mirrored = async (name: string) => {
  bare(name);
  await nvPush(name, "main", [[["a.txt", "a\n"]]]);
  assert.equal((await ask(`/o/${name}/mirror/all?to=${name}`, { method: "PUT" })).status, 200);
};
const sqlOf = (name: string) => (object(name) as unknown as { ctx: { storage: { alarm: number | null; sql: { exec(q: string, ...a: unknown[]): { toArray(): Record<string, unknown>[] } } } } }).ctx.storage;
/// Everything the repository's object keeps, as text.
const everything = (name: string) => {
  const sql = sqlOf(name).sql;
  return sql
    .exec("SELECT name FROM sqlite_master WHERE type = 'table'")
    .toArray()
    .map((t) => JSON.stringify(sql.exec(`SELECT * FROM "${String(t.name)}"`).toArray()))
    .join("\n");
};
/// The alarm going off: at the time a revoke is to be tried again, if one is, and before the time the
/// mirror waits for if that is later.
const alarm = (name: string) => {
  sqlOf(name).alarm = null;
  sqlOf(name).sql.exec("UPDATE mirror_tokens SET retry = ? WHERE retry > ?", Date.now(), Date.now());
  return (object(name) as unknown as { alarm(): Promise<void> }).alarm();
};

test("a key that may read is handed a read token of the Artifacts repository for an hour, and Git fetches with it", async () => {
  await mirrored("hand");
  const { key: reader } = await key("hand", "reader");
  const r = await asking("hand", reader);
  assert.equal(r.status, 200);
  assert.equal(r.headers.get("cache-control"), "no-store");
  const handed = (await r.json()) as Handed;
  assert.equal(handed.remote, "https://artifacts.example/git/hand.git");
  assert.deepEqual(minted.at(-1), { name: "hand", scope: "read", ttl: mirror.READ_TOKEN_TTL_S });
  const left = Date.parse(handed.expires) - Date.now();
  assert.ok(left > 3590_000 && left <= 3600_000, `${left}`);
  assert.equal((await fetchWith(handed)).status, 200);
  assert.equal((await fetchWith(handed, true)).status, 200);
  // Its id is kept, to be revoked; the token itself nowhere.
  assert.ok(!everything("hand").includes(handed.token));
  assert.ok(everything("hand").includes(kept.live.find((t) => t.plaintext === handed.token)!.id));
});

test("a token is handed out for a mirrored repository, to a key of it, and nothing else", async () => {
  bare("none");
  await nvPush("none", "main", [[["a.txt", "a\n"]]]);
  const { key: reader } = await key("none", "reader");
  assert.equal((await asking("none", reader)).status, 404);
  await mirrored("other");
  // A key of another repository, or none.
  assert.equal((await asking("other", reader)).status, 403);
  assert.equal((await ask(`/o/other/token/read`, { method: "POST", headers: { authorization: "" } })).status, 401);
  // A write token is the mirror's own.
  const { key: writer } = await key("other", "writer", "write");
  assert.equal((await ask(`/o/other/token/write`, { method: "POST", headers: { authorization: `Bearer ${writer}` } })).status, 404);
  assert.equal((await ask(`/o/other/token/read`, { method: "GET", headers: { authorization: `Bearer ${writer}` } })).status, 405);
});

test("a key taken back takes its tokens with it: the next fetch with one is refused", async () => {
  await mirrored("back");
  const { key: reader } = await key("back", "reader");
  const { key: stays } = await key("back", "stays");
  const handed = await token("back", reader);
  const other = await token("back", stays);
  assert.equal((await ask(`/o/back/keys/reader`, { method: "DELETE" })).status, 204);
  assert.equal((await fetchWith(handed)).status, 401);
  assert.equal((await fetchWith(other)).status, 200);
  assert.ok(!everything("back").includes(kept.revoked.at(-1)!));
});

test("a label given another key revokes the tokens of the key it had, and a key granted again as itself keeps them", async () => {
  await mirrored("again");
  const first = await key("again", "reader");
  const handed = await token("again", first.key);
  // The same key, another kind of key: it still reads, and its token stays.
  assert.equal((await ask(`/o/again/keys/reader?may=write&hash=${first.hash}`, { method: "POST" })).status, 200);
  assert.equal((await fetchWith(handed)).status, 200);
  // Another key under the label.
  const second = await key("again", "reader");
  assert.notEqual(second.hash, first.hash);
  assert.equal((await fetchWith(handed)).status, 401);
  assert.equal((await fetchWith(await token("again", second.key))).status, 200);
});

test("a mirror taken back or set elsewhere takes the tokens of its repository with it", async () => {
  await mirrored("moved");
  bare("moved2");
  const { key: reader } = await key("moved", "reader");
  const before = await token("moved", reader);
  assert.equal((await ask(`/o/moved/mirror/all?to=moved2`, { method: "PUT" })).status, 200);
  assert.equal((await fetchWith(before)).status, 401);
  const after = await token("moved", reader);
  assert.equal(after.remote, "https://artifacts.example/git/moved2.git");
  assert.equal((await ask(`/o/moved/mirror/all`, { method: "DELETE" })).status, 204);
  assert.equal((await fetchWith(after)).status, 401);
});

test("a revoke Artifacts does not confirm is said, its id kept, and tried again on the alarm", async () => {
  await mirrored("unsure");
  const { key: reader } = await key("unsure", "reader");
  const handed = await token("unsure", reader);
  kept.revoking = async () => {
    throw new Error("UPSTREAM_UNAVAILABLE");
  };
  const r = await ask(`/o/unsure/keys/reader`, { method: "DELETE" });
  assert.equal(r.status, 200);
  assert.deepEqual(await r.json(), { revoked: "reader", tokens: { unconfirmed: 1 } });
  assert.equal((await fetchWith(handed)).status, 200);
  assert.ok(sqlOf("unsure").alarm !== null);
  // Not confirmed again: still kept, and asked again later.
  await alarm("unsure");
  assert.ok(sqlOf("unsure").alarm! > Date.now());
  kept.revoking = undefined;
  await alarm("unsure");
  assert.equal((await fetchWith(handed)).status, 401);
  assert.equal(sqlOf("unsure").alarm, null);
});

test("a key taken back while its token is minted is refused the token, and the token is revoked", async () => {
  await mirrored("race");
  const { key: reader } = await key("race", "reader");
  let plaintext = "";
  kept.minting = async (t) => {
    kept.minting = undefined;
    plaintext = t.plaintext;
    assert.equal((await ask(`/o/race/keys/reader`, { method: "DELETE" })).status, 204);
  };
  const r = await asking("race", reader);
  assert.equal(r.status, 403, await r.clone().text());
  assert.ok(!(await r.clone().text()).includes(plaintext));
  assert.equal(kept.live.some((t) => t.plaintext === plaintext), false);
});

test("a revoke retried on the alarm does not run the mirror before the time it waits for", async () => {
  await mirrored("early");
  // Busy: the mirror waits 30 s.
  mirror.transport.fetch = async () => new Response("busy", { status: 503, headers: { "retry-after": "30" } });
  await alarm("early");
  const waiting = sqlOf("early").alarm!;
  assert.ok(waiting >= Date.now() + 29_000);
  mirror.transport.fetch = real;
  const { key: reader } = await key("early", "reader");
  const handed = await token("early", reader);
  kept.revoking = async () => false;
  await ask(`/o/early/keys/reader`, { method: "DELETE" });
  // The alarm goes off for the revoke, before the mirror's time.
  assert.ok(sqlOf("early").alarm! < waiting);
  kept.revoking = undefined;
  const asked: string[] = [];
  mirror.transport.fetch = (request) => (asked.push(request.url), real(request));
  await alarm("early");
  mirror.transport.fetch = real;
  assert.deepEqual(asked, []);
  assert.equal((await fetchWith(handed)).status, 401);
  assert.equal(sqlOf("early").alarm, waiting);
});

test("a token past its time is let go of without a revoke", async () => {
  await mirrored("old");
  const { key: reader } = await key("old", "reader");
  const handed = await token("old", reader);
  const id = kept.live.find((t) => t.plaintext === handed.token)!.id;
  sqlOf("old").sql.exec("UPDATE mirror_tokens SET expires = ?", Date.now() - 1);
  const revokedBefore = kept.revoked.length;
  await ask(`/o/old/keys/reader`, { method: "DELETE" });
  assert.equal(kept.revoked.length, revokedBefore);
  assert.ok(!everything("old").includes(id));
});

/// The object called as the route calls it, and the request killed there: nothing after it runs.
const direct = (name: string) => object(name) as unknown as { revoke(label: string): boolean; mirrorUnset(): boolean; mirrorSet(name: string): void };
const alarmAt = (name: string) => sqlOf(name).alarm;

test("a key taken back by a request killed before its tokens were revoked: the alarm revokes them", async () => {
  await mirrored("cut");
  const { key: reader } = await key("cut", "reader");
  const handed = await token("cut", reader);
  sqlOf("cut").alarm = null;
  assert.equal(direct("cut").revoke("reader"), true);
  await Promise.resolve();
  assert.notEqual(alarmAt("cut"), null);
  await alarm("cut");
  assert.equal((await fetchWith(handed)).status, 401);
});

test("a mirror taken back by a request killed before its tokens were revoked: the alarm revokes them", async () => {
  await mirrored("cutm");
  const { key: reader } = await key("cutm", "reader");
  const handed = await token("cutm", reader);
  sqlOf("cutm").alarm = null;
  assert.equal(direct("cutm").mirrorUnset(), true);
  await Promise.resolve();
  assert.notEqual(alarmAt("cutm"), null);
  await alarm("cutm");
  assert.equal((await fetchWith(handed)).status, 401);
});

test("a revoke said to be unconfirmed is made, though the mirror is set to the same repository again before it", async () => {
  await mirrored("again");
  const { key: reader } = await key("again", "reader");
  const handed = await token("again", reader);
  kept.revoking = async () => false;
  try {
    const r = await ask(`/o/again/mirror/all`, { method: "DELETE" });
    assert.equal(r.status, 200);
    assert.equal(((await r.json()) as { tokens: { unconfirmed: number } }).tokens.unconfirmed, 1);
    assert.equal((await ask(`/o/again/mirror/all?to=again`, { method: "PUT" })).status, 200);
  } finally {
    kept.revoking = undefined;
  }
  await alarm("again");
  assert.equal((await fetchWith(handed)).status, 401);
});

test("a revoke said to be unconfirmed is made, though the key is granted again as itself before it, and the alarm is not set again for it", async () => {
  bare("same");
  await nvPush("same", "main", [[["a.txt", "a\n"]]]);
  const { key: reader, hash } = await key("same", "reader");
  // Not mirrored but for the token: the alarm is the revoke's alone.
  assert.equal((await ask(`/o/same/mirror/all?to=same`, { method: "PUT" })).status, 200);
  const handed = await token("same", reader);
  kept.revoking = async () => false;
  try {
    const r = await ask(`/o/same/keys/reader`, { method: "DELETE" });
    assert.equal(r.status, 200);
    assert.equal((await ask(`/o/same/keys/reader?may=read&hash=${hash}`, { method: "POST" })).status, 200);
  } finally {
    kept.revoking = undefined;
  }
  sqlOf("same").sql.exec("UPDATE mirror SET alarm = NULL");
  await alarm("same");
  assert.equal((await fetchWith(handed)).status, 401);
  assert.equal(sqlOf("same").sql.exec("SELECT count(*) AS n FROM mirror_tokens").toArray()[0]!.n, 0);
});

test("a token handed out lets go of those past their time", async () => {
  await mirrored("prune");
  const { key: reader } = await key("prune", "reader");
  await token("prune", reader);
  sqlOf("prune").sql.exec("UPDATE mirror_tokens SET expires = ?", Date.now() - 1);
  await token("prune", reader);
  assert.equal(sqlOf("prune").sql.exec("SELECT count(*) AS n FROM mirror_tokens").toArray()[0]!.n, 1);
});
