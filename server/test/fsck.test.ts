// The files Git reads from a tree, held to what Git's fsck holds them to: the same verdicts as
// `src/fsck.rs` of nv, which checks them against Git's own fsck.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { decode, encode, type Commit } from "../src/commit.ts";
import { contentSaid, dotfile, entrySaid, pathSaid } from "../src/fsck.ts";
import { decodeTree } from "../src/tree.ts";

const text = (s: string) => new TextEncoder().encode(s);

test("the server refuses of .gitmodules and .gitattributes what a client refuses, and Git's fsck", () => {
  // Round 20: a submodule url that is an option, a path that is one, and an attributes line Git
  // ignores were all taken. `tests/dotfile-cases.txt` is written by the Rust side's test with
  // Git's verdicts, which the Rust side agrees with.
  const lines = String(readFileSync(fileURLToPath(new URL("../../tests/dotfile-cases.txt", import.meta.url).href))).split("\n").filter((line) => line !== "");
  assert.ok(lines.length > 2000);
  const differ: string[] = [];
  for (const line of lines) {
    const [kind, hexed, verdict] = line.split(" ");
    const bytes = Uint8Array.from(hexed!.match(/../g) ?? [], (pair: string) => parseInt(pair, 16));
    const name = kind === "m" ? ".gitmodules" : ".gitattributes";
    const refused = contentSaid(name, kind === "m" ? "modules" : "attributes", bytes) !== null;
    if (Number(refused) !== Number(verdict)) differ.push(`${JSON.stringify(new TextDecoder("latin1").decode(bytes))}: here ${refused}, Git ${verdict}`);
  }
  assert.deepEqual(differ.slice(0, 10), []);
});

test("nothing but a file is where Git reads .gitmodules or .gitattributes", () => {
  for (const name of [".gitmodules", ".GITMODULES", "GITMOD~1", "gi7eba~1", ".gitattributes", ".GitAttributes ", "GITATT~2", "gi7d29~3", ".gitattributes::$DATA"]) {
    assert.notEqual(dotfile(name), null, name);
    assert.notEqual(entrySaid(name, name, 0o40000), null, name);
    assert.notEqual(entrySaid(name, name, 0o160000), null, name);
    assert.equal(entrySaid(name, name, 0o100644), null, name);
  }
  // A link at `.gitattributes` Git's fsck only notes; at `.gitmodules` it refuses one.
  assert.equal(entrySaid(".gitattributes", ".gitattributes", 0o120000), null);
  assert.notEqual(entrySaid(".gitmodules", ".gitmodules", 0o120000), null);
  for (const name of [".gitattribute", "gitattributes", "GITATT~5", ".gitignore"]) assert.equal(dotfile(name), null, name);
  assert.notEqual(pathSaid(".gitmodules/x"), null);
  assert.notEqual(pathSaid("a/.GITATTRIBUTES/b/c"), null);
  assert.equal(pathSaid("a/.gitattributes"), null);
  const id = new Uint8Array(32).fill(7);
  const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
  const tree = (name: string, mode: number) => Uint8Array.of(...u32(mode), ...u32(text(name).length), ...text(name), ...id);
  assert.throws(() => decodeTree(tree(".gitattributes", 0o40000)), /gitattributes/);
  assert.throws(() => decodeTree(tree(".gitmodules", 0o40000)), /gitmodules/);
  const commit = (path: string, mode: number): Commit => ({ parents: [], rest: text("author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\nm\n"), changes: [{ path: text(path), entry: { mode, id } }] });
  assert.throws(() => decode(encode(commit(".gitattributes/x", 0o100644))), /gitattributes/);
  assert.throws(() => decode(encode(commit("sub/.gitmodules", 0o40000))), /gitmodules/);
  assert.doesNotThrow(() => decode(encode(commit("sub/.gitattributes", 0o100644))));
});
