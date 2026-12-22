// The changes of a Git commit worked out in the Worker from its tree and its first parent's
// (`docs/artifacts.md`, "Following Git's writes"), held to what `git diff-tree -r --raw --no-renames`
// says of the same commits, and reading only the directories whose ids differ.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, unlinkSync, writeFileSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { reading } from "../src/packread.ts";
import { type RawChange, treeChanges } from "../src/treediff.ts";

const Module = WebAssembly.Module as unknown as new (bytes: Uint8Array) => WebAssembly.Module;
const readPack = reading(new Module(readFileSync(join(import.meta.dirname, "../src/packreader.wasm"))));

const scratch = mkdtempSync(join(tmpdir(), "treediff-"));
after(() => rmSync(scratch, { recursive: true, force: true }));
const env = { ...process.env, GIT_AUTHOR_NAME: "a", GIT_AUTHOR_EMAIL: "a@a", GIT_COMMITTER_NAME: "a", GIT_COMMITTER_EMAIL: "a@a" };
const git = (dir: string, args: string[], input?: string) => execFileSync("git", ["-C", dir, ...args], { input, env, maxBuffer: 1 << 30, timeout: 60_000 });

const repo = mkdtempSync(join(scratch, "repo-"));
git(repo, ["init", "-q", "-b", "main"]);
const write = (path: string, text: string) => {
  mkdirSync(join(repo, path, ".."), { recursive: true });
  writeFileSync(join(repo, path), text);
};
const commit = (message: string) => {
  git(repo, ["add", "-A"]);
  git(repo, ["commit", "-q", "--allow-empty", "-m", message]);
};

// A tree with much in it that the commits after leave alone.
for (let i = 0; i < 40; i++) write(`untouched/d${i}/f.txt`, `${i}\n`);
write("deep/a/b/c/file.txt", "deep\n");
write("run.sh", "#!/bin/sh\n");
write("a", "a file named a\n");
write("a.txt", "beside it\n");
write("a-b", "and this\n");
write("dir/x.txt", "x\n");
write("dir/y/z.txt", "z\n");
write("gone/one.txt", "1\n");
write("gone/two/three.txt", "3\n");
write("with space and é.txt", "named oddly\n");
write("to-link", "a file that becomes a link\n");
commit("root");
write("deep/a/b/c/file.txt", "deep, edited\n");
commit("an edit deep down");
chmodSync(join(repo, "run.sh"), 0o755);
commit("made executable");
unlinkSync(join(repo, "to-link"));
symlinkSync("a.txt", join(repo, "to-link"));
commit("a file becomes a link");
unlinkSync(join(repo, "a"));
write("a/inside.txt", "a is a directory now\n");
commit("a file becomes a directory");
rmSync(join(repo, "dir"), { recursive: true });
write("dir", "dir is a file now\n");
commit("a directory becomes a file");
rmSync(join(repo, "gone"), { recursive: true });
commit("a directory removed whole");
const head = git(repo, ["rev-parse", "HEAD"]).toString().trim();
git(repo, ["update-index", "--add", "--cacheinfo", `160000,${head},module`]);
git(repo, ["commit", "-q", "-m", "a submodule"]);
git(repo, ["update-index", "--cacheinfo", `160000,${git(repo, ["rev-parse", "HEAD~2"]).toString().trim()},module`]);
git(repo, ["commit", "-q", "-m", "the submodule moved"]);
git(repo, ["rm", "-q", "--cached", "module"]);
write("module", "the submodule is a file now\n");
commit("a submodule becomes a file");
write("untouched/d7/f.txt", "touched after all\n");
write("with space and é.txt", "edited\n");
commit("two edits");
commit("nothing changed");

/// Every object of the history, as the pack Git sends has it.
const objects = new Map([...readPack(new Uint8Array(git(repo, ["pack-objects", "--stdout", "--revs", "-q", "--all"], "")))].map((o) => [o.id, o]));
const read: string[] = [];
const treeOf = async (id: string) => {
  read.push(id);
  const o = objects.get(id);
  if (!o || o.kind !== "tree") throw new Error(`no tree ${id}`);
  return o.bytes;
};

/// A commit's tree and its first parent's, from its bytes.
const treesOf = (commit: string): [string | null, string] => {
  const text = new TextDecoder().decode(objects.get(commit)!.bytes);
  const tree = /^tree ([0-9a-f]{40})$/m.exec(text)![1]!;
  const parent = /^parent ([0-9a-f]{40})$/m.exec(text)?.[1];
  return [parent ? /^tree ([0-9a-f]{40})$/m.exec(new TextDecoder().decode(objects.get(parent)!.bytes))![1]! : null, tree];
};

/// What `git diff-tree` says of a commit, one line of its raw form for each change, path as bytes.
function gitSays(commit: string): string[] {
  const out = git(repo, ["diff-tree", "-r", "--root", "--raw", "--no-renames", "--no-abbrev", "-z", "--no-commit-id", commit]);
  const parts = out.toString("latin1").split("\0");
  const lines: string[] = [];
  for (let i = 0; i + 1 < parts.length; i += 2) lines.push(`${parts[i]}\t${parts[i + 1]}`);
  return lines;
}
const EMPTY_TREE = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const asLine = (c: RawChange) => `:${c.oldMode} ${c.newMode} ${c.oldId} ${c.newId} ${c.status}\t${c.path}`;

const commits = git(repo, ["rev-list", "--reverse", "main"]).toString().trim().split("\n");

test("each commit's changes are what git diff-tree says, in its order", async () => {
  assert.equal(commits.length, 12);
  for (const c of commits) {
    const [from, to] = treesOf(c);
    const changes = await treeChanges(treeOf, from, to);
    assert.deepEqual(changes.map(asLine), gitSays(c), git(repo, ["log", "-1", "--format=%s", c]).toString());
  }
});

test("only the directories whose ids differ are read", async () => {
  const edit = commits.at(-2)!;
  const [from, to] = treesOf(edit);
  read.length = 0;
  const changes = await treeChanges(treeOf, from, to);
  assert.equal(changes.length, 2);
  // The two roots, `untouched` on both sides, and `untouched/d7` on both sides: not the other 39.
  assert.equal(read.length, 6, read.join(" "));
  read.length = 0;
  const [same, again] = treesOf(commits.at(-1)!);
  assert.deepEqual(await treeChanges(treeOf, same, again), []);
  assert.equal(read.length, 0);
});

test("a path a tree may not have is refused, not walked", async () => {
  const entry = (mode: string, name: string, id: string) => {
    const head = new TextEncoder().encode(`${mode} ${name}\0`);
    const out = new Uint8Array(head.length + 20);
    out.set(head);
    out.set(Buffer.from(id, "hex"), head.length);
    return out;
  };
  const blob = commits.length > 0 ? [...objects.values()].find((o) => o.kind === "blob")!.id : "";
  for (const name of ["..", ".", "a/b", ""]) {
    const bad = entry("100644", name, blob);
    const trees = new Map([["bad", bad]]);
    await assert.rejects(treeChanges(async (id) => trees.get(id)!, null, "bad"), /name/, JSON.stringify(name));
  }
});

test("a file of mode 100664 is a file of 100644, as Git reads a tree", async () => {
  const blob = git(repo, ["hash-object", "-w", "--stdin"], "one\n").toString().trim();
  const other = git(repo, ["hash-object", "-w", "--stdin"], "two\n").toString().trim();
  const tree = (...entries: [string, string, string][]) => {
    const parts = entries.map(([mode, name, id]) => Buffer.concat([Buffer.from(`${mode} ${name}\0`), Buffer.from(id, "hex")]));
    const bytes = Buffer.concat(parts);
    const id = execFileSync("git", ["-C", repo, "hash-object", "-w", "-t", "tree", "--literally", "--stdin"], { input: bytes, timeout: 60_000 }).toString().trim();
    return [id, new Uint8Array(bytes)] as const;
  };
  const trees = new Map<string, Uint8Array>();
  const made = (...entries: [string, string, string][]) => {
    const [id, bytes] = tree(...entries);
    trees.set(id, bytes);
    return id;
  };
  const a = made(["100664", "f", blob], ["100644", "g", blob]);
  const b = made(["100644", "f", blob], ["100664", "g", other]);
  const c = made(["100755", "f", blob], ["100664", "g", other]);
  for (const [from, to] of [[null, a], [a, b], [b, c], [c, a]] as const) {
    const said = git(repo, ["diff-tree", "-r", "--raw", "--no-renames", "--no-abbrev", "-z", from ?? EMPTY_TREE, to]);
    const parts = said.toString("latin1").split("\0");
    const lines: string[] = [];
    for (let i = 0; i + 1 < parts.length; i += 2) lines.push(`${parts[i]}\t${parts[i + 1]}`);
    assert.deepEqual((await treeChanges(async (id) => trees.get(id)!, from, to)).map(asLine), lines, `${from} ${to}`);
  }
});
