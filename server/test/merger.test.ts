// The compiled merge is nv's own: the answers its unit tests in `src/union.rs` expect.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { MERGE_PUSH_LINES, mergeBytes, mergeLines, merging } from "../src/merger.ts";

const Module = WebAssembly.Module as unknown as new (bytes: Uint8Array) => WebAssembly.Module;
const merger = merging(new Module(readFileSync(join(import.meta.dirname, "../src/merger.wasm"))));
const text = (s: string) => new TextEncoder().encode(s);

test("a union keeps both sides, ours first", () => {
  assert.equal(new TextDecoder().decode(merger.mergeUnion(text("start\n"), text("start\nbob\n"), text("start\nann\n"))), "start\nbob\nann\n");
  // Large enough to grow the memory more than once.
  const big = Array.from({ length: 200_000 }, (_, i) => `line ${i}\n`).join("");
  const merged = merger.mergeUnion(text(big), text(big + "ours\n"), text(big + "theirs\n"));
  assert.equal(new TextDecoder().decode(merged.subarray(merged.length - 12)), "ours\ntheirs\n");
});

test("a union is the bytes git merge-file --union gives", () => {
  // The same as `union::tests::a_merge_is_the_bytes_git_merge_file_gives`: two conflicts with a
  // line between them are one, and a side that ends without a line end.
  const decode = (b: Uint8Array) => new TextDecoder().decode(b);
  assert.equal(decode(merger.mergeUnion(text("l0\nl2\nl5\n"), text("ar921\nl2\na906\n"), text("br387\nl2\nbr790\nb944\n"))), "ar921\nl2\na906\nbr387\nl2\nbr790\nb944\n");
  assert.equal(decode(merger.mergeUnion(text("l3\nl3\nl1\nl2\nl0\n"), text("l3\nl3\nl1\nl0\na288\n"), text("l3\nl3\nl2\nl0\nb85"))), "l3\nl3\nl1\nl0\na288\nl2\nl0\nb85");
});

test("the nearest rule that speaks of merge decides", () => {
  const files = new Map([
    ["", text("*.txt merge=union\nlist merge=union\n")],
    ["sub", text("a.txt -merge\nb.txt text\n")],
  ]);
  assert.equal(merger.isUnion("list", files), true);
  assert.equal(merger.isUnion("x.txt", files), true);
  assert.equal(merger.isUnion("sub/a.txt", files), false);
  assert.equal(merger.isUnion("sub/b.txt", files), true);
  assert.equal(merger.isUnion("plain", files), false);
});

test("a macro on a line that ends in CRLF is one, and one below the top is none", () => {
  // Thirteenth round, the same as `union::tests::a_macro_on_a_crlf_line_is_one_and_one_below_the_top_is_none`.
  const files = new Map([
    ["", text("[attr]u merge=union\r\n*.txt u\r\n*.md merge=union\r\n")],
    ["sub", text("[attr]u -merge\n[attr]v merge=union\n*.log v\n*.dat u\n")],
  ]);
  for (const path of ["f.txt", "f.md", "sub/x.txt", "sub/x.dat"]) assert.equal(merger.isUnion(path, files), true, path);
  assert.equal(merger.isUnion("sub/x.log", files), false);
});

test("a push the server would merge by union is bounded by its lines, not only its bytes", () => {
  // Twenty-third round: four files of 131,000 short lines, under the bounds in bytes, took 10 s.
  const lines = (n: number) => text("x\n".repeat(n));
  const contents = new Map([["big", lines(131_000)], ["small", lines(100)], ["base", lines(99)]]);
  const of = (id: string) => contents.get(id)!;
  const path = (id: string, commits = 1) => ({ base: "base", theirs: "small", chain: Array(commits).fill(id) as string[] });
  assert.ok(mergeLines([path("big")], of) > MERGE_PUSH_LINES);
  assert.ok(mergeLines([path("small")], of) <= MERGE_PUSH_LINES);
  // Each commit of the chain that changes a path merges it once more.
  assert.equal(mergeLines([path("small", 3)], of), 3 * 101);
  // A side the path is not on counts nothing; the largest side counts.
  assert.equal(mergeLines([{ base: null, theirs: "big", chain: ["small"] }], of), 131_001);
});

test("a commit of the chain that does not change a path merges it no more", () => {
  // Round 28 (a review of mizchi/newvcs#49): a path of 400 lines changed in one of 90 commits was
  // counted 90 times, and a push the server merges in a moment was left to its writer.
  const contents = new Map([["log", text("x\n".repeat(400))], ["base", text("x\n".repeat(399))]]);
  const of = (id: string) => contents.get(id)!;
  const chain = [...Array(89).fill(null), "log"] as (string | null)[];
  const path = { base: "base", theirs: "log", chain };
  assert.equal(mergeLines([path], of), 401);
  const size = new Map([["log", 800], ["base", 798]]);
  assert.equal(mergeBytes([path], size), 800);
  // Each commit that does change it counts, as before.
  assert.equal(mergeBytes([{ ...path, chain: ["log", null, "log"] }], size), 1600);
});

test("the line diff is the one nv git diff prints: Git's lines, Git's hunks", () => {
  const decode = (b: Uint8Array) => new TextDecoder().decode(b);
  const a = Array.from({ length: 12 }, (_, i) => `line ${i + 1}\n`).join("");
  const b = a.replace("line 2\n", "two\n").replace("line 12\n", "twelve");
  assert.equal(
    decode(merger.hunks(text(a), text(b))),
    "@@ -1,5 +1,5 @@\n line 1\n-line 2\n+two\n line 3\n line 4\n line 5\n@@ -9,4 +9,4 @@ line 8\n line 9\n line 10\n line 11\n-line 12\n+twelve\n\\ No newline at end of file\n",
  );
  assert.equal(decode(merger.hunks(text(""), text("x\ny\n"))), "@@ -0,0 +1,2 @@\n+x\n+y\n");
  assert.equal(decode(merger.hunks(text("same\n"), text("same\n"))), "");
});
