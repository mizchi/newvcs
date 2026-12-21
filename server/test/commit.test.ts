import assert from "node:assert/strict";
import { test } from "node:test";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { conflicts, decode, encode, folded, refBeside, headerAsGitTakes, headerRefusal, hex, idOf, modulesLink, nameOk, pathOk, pathsConflict, restOk, type Commit } from "../src/commit.ts";
import { decodeTree } from "../src/tree.ts";

const text = (s: string) => new TextEncoder().encode(s);

// The commit of `the_id_of_a_commit_is_pinned_for_the_server` in src/commit.rs.
const pinned: Commit = {
  parents: [new Uint8Array(32).fill(0x11)],
  rest: text("author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\nmessage\n"),
  changes: [
    { path: text("dir/file.txt"), entry: { mode: 0o100644, id: new Uint8Array(32).fill(0x22) } },
    { path: text("gone"), entry: null },
  ],
};

test("a commit has the id the Rust side gives it", () => {
  assert.equal(hex(idOf(encode(pinned))), "22d0e51d694ac215a59f6b3aeaddcab4bf0b93a02f93d37d2c44d36d808093ae");
});

test("a commit survives encoding, and damaged bytes are refused", () => {
  const bytes = encode(pinned);
  assert.deepEqual(decode(bytes), pinned);
  assert.throws(() => decode(bytes.subarray(0, 20)));
  assert.throws(() => decode(Uint8Array.of(...bytes, 0)));
  assert.throws(() => decode(Uint8Array.of(0xff, 0xff, 0xff, 0xff)));
});

test("a commit that sets a file and something below it, or spells a change two ways, is refused", () => {
  // Twelfth round: `l` a link and `l/x` a file in one commit were taken and served.
  // Another repository's commit is its Git id and twelve zero bytes.
  const set = (path: string, mode: number) => ({ path: text(path), entry: { mode, id: new Uint8Array(32).fill(1, 0, mode === 0o160000 ? 20 : 32) } });
  const commit = (changes: Commit["changes"]): Commit => ({ parents: [], rest: text("author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\nm\n"), changes });
  for (const [first, mode] of [["l", 0o120000], ["a", 0o100644], ["s", 0o160000]] as const) {
    assert.throws(() => decode(encode(commit([set(first, mode), set(`${first}/x`, 0o100644)]))), /below/);
  }
  // Twenty-sixth round: a directory set whole is everything below it. `vend/A` and `vend/zz` set
  // and `vend` set whole in one commit were taken: the server's tree had `vend` alone and a
  // client's the files on top of it, and no removal the client made of what it saw was taken.
  for (const below of [set("d/A", 0o100644), set("d/e/f", 0o120000), { path: text("d/x"), entry: null }]) {
    for (const changes of [[set("d", 0o40000), below], [below, set("d", 0o40000)]]) {
      assert.throws(() => decode(encode(commit(changes))), /below/, hex(changes[0]!.path));
    }
  }
  assert.throws(() => decode(encode(commit([set("d", 0o40000), set("d/e", 0o40000)]))), /below/);
  assert.doesNotThrow(() => decode(encode(commit([set("d", 0o40000), set("dd/x", 0o100644), set("e", 0o40000)]))));
  assert.doesNotThrow(() => decode(encode(commit([set("a", 0o100644), { path: text("a/x"), entry: null }]))));
  assert.doesNotThrow(() => decode(encode(commit([{ path: text("a"), entry: null }, set("a/x", 0o100644)]))));
  assert.doesNotThrow(() => decode(encode(commit([set("a", 0o100644), set("ab/x", 0o100644)]))));
  const bytes = encode(commit([set("a", 0o100644)]));
  const kind = bytes.length - 32 - 4 - 1;
  assert.equal(bytes[kind], 1);
  bytes[kind] = 2;
  assert.throws(() => decode(bytes), /kind/);
});

test("names Windows takes for others are refused, or folded together", () => {
  // Twelfth round, the same as `manifest::tests::names_windows_takes_for_others_are_refused_or_folded`.
  for (const name of [".git::$INDEX_ALLOCATION", ".nv::$INDEX_ALLOCATION", ".git:x", "nv~1:x", ".GIT :stream", ".git\\config", ".nv\\x", "..\\..\\x", "\\abs", "a\\..", "..:x", ".. "]) {
    assert.ok(!pathOk(text(name)), name);
  }
  for (const name of ["a:b", "a\\b", "...", "x.git", "git"]) assert.ok(pathOk(text(name)), name);
  // A tree's entries as strictly as a commit's paths: a directory set whole is written where its names say.
  for (const name of [".git:x", ".nv::$INDEX_ALLOCATION", "..\\x"]) assert.ok(!nameOk(text(name)), name);
  for (const name of ["a:b", "a\\b"]) assert.ok(nameOk(text(name)), name);
  for (const [one, other] of [["a", "a::$DATA"], ["a", "a."], ["a", "a "], ["a", "A."], ["a", "a:b"], ["d/a", "d/a."]]) {
    assert.equal(folded(one!), folded(other!), `${one} and ${other}`);
  }
});

test("the check of .git folds as the check of two names does, and both leave out what HFS+ does", () => {
  // Round 15, the same as the end of `manifest::tests` on reserved names: `.gıt/hooks/x` was taken
  // where `d/git` and `d/gıt` were one name, and a link `x\u200c` was taken beside `x/f`.
  for (const name of [".g\u0131t", ".G\u0131T"]) assert.ok(!nameOk(text(name)), name);
  // Twenty-fifth round: `.git` was held to Unicode compatibility folding, and `..` was not: `．．`,
  // `․․` and `‥` are `..` to a program that folds them, also on the way to a file.
  for (const name of ["\uff0e\uff0e", "\u2024\u2024", "\u2025", "\uff0e", "\u2024", "a\\\u2025"]) assert.ok(!nameOk(text(name)), name);
  for (const name of ["\u2025x", "\uff0e\uff0e\uff0e", "x\uff0e"]) assert.ok(nameOk(text(name)), name);
  assert.ok(modulesLink(".g\u0131tmodules", 0o120000));
  for (const [one, other] of [["x", "x\u200c"], ["x", "\ufeffX"], ["git", "g\u0131t"], ["a\u202ab", "AB"], ["d/x", "d/x\u206a"]]) {
    assert.equal(folded(one!), folded(other!), `${one} and ${other}`);
  }  // As `manifest::fold_name` folds them: the dots and spaces NTFS drops are dropped first, and only
  // then what HFS+ leaves out. `a.\u200c` is `a.` to HFS+, and to NTFS a name with no dot at its
  // end, so neither takes it for `a` (a review of mizchi/newvcs#44: the server took it for `a`,
  // and refused a push of both that the client had committed).
  assert.equal(folded("a.\u200c"), "a.");
  assert.notEqual(folded("a.\u200c"), folded("a"));
  assert.equal(folded("d/a \u200c"), "d/a ");
  assert.equal(folded("a\u200c."), "a");
});

test("a commit may remove a name and set the one a case-folding file system takes for it", () => {
  // Round 15: a rename only in case in one commit was refused.
  const id = new Uint8Array(32).fill(5);
  const renamed = { ...pinned, changes: [{ path: text("README"), entry: null }, { path: text("readme"), entry: { mode: 0o100644, id } }] };
  assert.deepEqual(decode(encode(renamed)).changes.length, 2);
  const both = { ...pinned, changes: [{ path: text("README"), entry: { mode: 0o100644, id } }, { path: text("readme"), entry: { mode: 0o100644, id } }] };
  assert.throws(() => decode(encode(both)), /differ only in case/);
});

test("moving a commit to another parent changes its id and nothing else", () => {
  const moved = { ...pinned, parents: [new Uint8Array(32).fill(0x33)] };
  assert.notEqual(hex(idOf(encode(moved))), hex(idOf(encode(pinned))));
  assert.deepEqual(decode(encode(moved)).changes, pinned.changes);
});

test("paths conflict when equal or nested, not when merely alike", () => {
  assert.ok(pathsConflict("a/b", "a/b"));
  assert.ok(pathsConflict("a", "a/b") && pathsConflict("a/b/c", "a/b"));
  assert.ok(!pathsConflict("a/b", "a/bc") && !pathsConflict("a.b", "a/b"));
  const theirs = ["src/x.ts", "docs", "pkg/core/deep/file"];
  assert.deepEqual(conflicts(["src/x.ts", "src/y.ts", "docs/guide.md", "pkg/core", "pkg/corex", "do"], theirs), ["src/x.ts", "docs/guide.md", "pkg/core"]);
  // Agrees with the pairwise rule on every pair.
  const mine = ["a", "a/b", "a/b/c", "ab", "b/a", "a.b"];
  for (const t of mine) assert.deepEqual(conflicts(mine, [t]), mine.filter((m) => pathsConflict(m, t)), t);
});

test("the server and the client take the same headers", () => {
  // mizchi/newvcs#6: a header the server takes and a client refuses is a ref nobody can sync
  // again. `tests/header-cases.txt` is written by the Rust side's test of the same name, with
  // the Rust side's verdicts: each line a header in hex, then what `rest_ok` and
  // `header_as_git_takes` said of it.
  const lines = String(readFileSync(fileURLToPath(new URL("../../tests/header-cases.txt", import.meta.url).href))).split("\n").filter((line) => line !== "");
  assert.equal(lines.length, 3000);
  const differ: string[] = [];
  for (const line of lines) {
    const [bytes, rest, header] = line.split(" ");
    const given = Uint8Array.from(bytes!.match(/../g) ?? [], (pair: string) => parseInt(pair, 16));
    if (Number(restOk(given)) !== Number(rest) || Number(headerAsGitTakes(given)) !== Number(header)) {
      differ.push(`${JSON.stringify(new TextDecoder("latin1").decode(given))}: here ${Number(restOk(given))} ${Number(headerAsGitTakes(given))}, there ${rest} ${header}`);
    }
  }
  assert.deepEqual(differ.slice(0, 10), []);
});

test("a NUL in a commit's message is refused, as Git's fsck refuses it", () => {
  // Sixty-third round: the header was held to having none, the message was not, and a ref took a
  // commit that Git's commit would not make and its `fsck --strict` calls `nulInCommit`.
  const rest = (message: string) => new TextEncoder().encode(`author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n\n${message}`);
  assert.ok(headerAsGitTakes(rest("m\n")));
  for (const message of ["m\0x\n", "\0", "m\n\n\0\n"]) assert.ok(!headerAsGitTakes(rest(message)), JSON.stringify(message));
});

test("a header Git would not take is refused for what is wrong with it", () => {
  // Hundred and first round: a NUL in a message, an author with no name or no date, and a second
  // author were all refused with one sentence of "who made it and why", naming nothing.
  const rest = (header: string, message = "m\n") => new TextEncoder().encode(`${header}\n${message}`);
  const good = "author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n";
  assert.equal(headerRefusal(rest(good)), null);
  const cases: [Uint8Array, RegExp][] = [
    [rest(good, "m\0x\n"), /a NUL.*nulInCommit/],
    [rest("author <e@x> 1 +0000\ncommitter a <a@b> 1 +0000\n"), /author line.*name <email> date zone/],
    [rest("author t <t@e>\ncommitter a <a@b> 1 +0000\n"), /author line/],
    [rest("author a <a@b> 1 +0000\ncommitter a <a@b>\n"), /committer line/],
    [rest("author a <a@b> 1 +0000\n"), /committer line/],
    [rest(good + "author a <a@b> 1 +0000\n"), /says who made it twice/],
    [new TextEncoder().encode("author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000"), /not ended/],
    [rest("committer a <a@b> 1 +0000\nauthor a <a@b> 1 +0000\n"), /author line/],
    [rest(good + "parent 0000\n"), /tree.*parent/],
  ];
  for (const [given, reason] of cases) {
    const said = headerRefusal(given);
    assert.match(said ?? "", reason, new TextDecoder("latin1").decode(given));
    assert.equal(headerAsGitTakes(given), false);
  }
  const commit = encode({ parents: [], rest: rest(good, "m\0x\n"), changes: [] } as unknown as Commit);
  assert.throws(() => decode(commit), /NUL/);
});

test("a date is read as Git's fsck reads it", () => {
  // The same as `commit::tests::a_header_is_held_to_what_git_takes_where_a_server_hands_it_over`:
  // spaces and tabs before it, and no sign, other white space or zero first after them.
  const header = (date: string) => new TextEncoder().encode(`author a <a@b> ${date} +0000\ncommitter a <a@b> 1 +0000\n\nm\n`);
  for (const date of ["  1700000000", " \t1", "\t\t1", "  0"]) assert.ok(headerAsGitTakes(header(date)), date);
  for (const date of ["0123", "-1", "  ", "+", " -9223372036854775808", " 9223372036854775808", "1\t", "+5", "-0", "  -0", "-18446744073709551615", "  0123", "\t0123", "  00", "\v1", "\f1", "\r1", " \r1"]) assert.ok(!headerAsGitTakes(header(date)), date);
});

test("a link at .gitmodules is no entry of a commit or a tree", () => {
  // Twelfth round, the same as `manifest::tests::a_link_at_gitmodules_is_no_entry`: Git will not
  // add, check out or (checked) take one, since it reads the file from wherever a link leads.
  const names = [".gitmodules", ".GitModules", ".gitmodules ", ".gitmodules.", ".gitmodules::$DATA", "GITMOD~1", "gitmod~4", "gi7eb~12", "gi7eba~1", "GI7EBA~9", "sub\\.gitmodules", ".git\u200cmodules", ".\uff47itmodules"];
  for (const name of names) {
    assert.ok(modulesLink(name, 0o120000), name);
    assert.ok(!modulesLink(name, 0o100644), name);
  }
  for (const name of [".gitmodule", ".gitmodules2", "gitmodules", ".gitignore", "gitmod~5", "~1", "x.gitmodules", "gi7ebab~1", "gi7eba~0"]) assert.ok(!modulesLink(name, 0o120000), name);
  const id = new Uint8Array(32).fill(7);
  const u32 = (n: number) => new Uint8Array(new Uint32Array([n]).buffer);
  const tree = (name: string, mode: number) => Uint8Array.of(...u32(mode), ...u32(text(name).length), ...text(name), ...id);
  assert.throws(() => decodeTree(tree(".gitmodules", 0o120000)), /gitmodules/);
  assert.throws(() => decodeTree(tree(".GITMODULES", 0o120000)), /gitmodules/);
  // The decoding of a tree read back from the store (`fetch/trees`) as well as of one handed over.
  assert.throws(() => decodeTree(tree("gi7eba~1", 0o120000)), /gitmodules/);
  assert.throws(() => decodeTree(tree("GITMOD~1", 0o120000)), /gitmodules/);
  assert.doesNotThrow(() => decodeTree(tree(".gitmodules", 0o100644)));
  assert.doesNotThrow(() => decodeTree(tree(".gitattributes", 0o120000)));
  const commit = (path: string, mode: number): Commit => ({ parents: [], rest: text("author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\nm\n"), changes: [{ path: text(path), entry: { mode, id } }] });
  assert.throws(() => decode(encode(commit("sub/.gitmodules", 0o120000))), /gitmodules/);
  assert.throws(() => decode(encode(commit(".gitmodules", 0o120000))), /gitmodules/);
  assert.doesNotThrow(() => decode(encode(commit(".gitmodules", 0o100644))));
  // Nor something below it: `.gitmodules` would be a directory (round 20).
  assert.throws(() => decode(encode(commit(".gitmodules/x", 0o120000))), /gitmodules/);
});

test("a ref is taken beside another only where a file system folding case could hold both", () => {
  // The twelfth round's: a name that is a directory of the other's, and one differing in case.
  assert.match(refBeside("feat", "feat/x")!, /directory/);
  assert.match(refBeside("Main", "main")!, /case/);
  // The twentieth round's: the two together. `A/b` needs a directory `A` where the file `a` is,
  // and `FEAT/y` is written into `feat/` and listed back as `feat/y`.
  assert.match(refBeside("A/b", "a")!, /directory/);
  assert.match(refBeside("a", "A/b")!, /directory/);
  assert.match(refBeside("FEAT/y", "feat/x")!, /spelled/);
  assert.match(refBeside("x/Feat/y", "x/feat/z/w")!, /spelled/);
  for (const [one, other] of [["main", "dev"], ["feat/x", "feat/y"], ["a/b", "ab"], ["Feat/x", "Feature/x"], ["a/B", "a/c/d"]]) {
    assert.equal(refBeside(one!, other!), null, `${one} beside ${other}`);
  }
});

test("a commit of deep paths costs its bytes, not their prefixes over again", () => {
  // Twenty-second round: each directory on the way of each path was folded again from the root,
  // 22 ms for a path of 512 parts, and two minutes of the server's time for a megabyte.
  const t = new TextEncoder();
  const id = new Uint8Array(32);
  const rest = t.encode("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nm\n");
  const deep = (n: number, name: (i: number, j: number) => string) =>
    encode({
      parents: [],
      rest,
      changes: Array.from({ length: n }, (_, i) => {
        let path = "";
        for (let j = 0; path.length < 1010; j++) path += name(i, j) + "/";
        return { path: t.encode((path + i.toString(36)).slice(0, 1024)), entry: { mode: 0o100644, id } };
      }),
    });
  for (const [what, bytes] of [
    ["one name, over and over", deep(400, () => "a")],
    ["no name twice", deep(400, (i, j) => `${i.toString(36)}.${j.toString(36)}`)],
  ] as const) {
    const start = performance.now();
    assert.equal(decode(bytes).changes.length, 400);
    const ms = performance.now() - start;
    assert.ok(ms < 5000, `${what}: ${bytes.length} bytes took ${ms.toFixed(0)} ms`);
  }
  // And the folding still finds two spellings of one directory deep down.
  const twice = encode({
    parents: [],
    rest,
    changes: [
      { path: t.encode("a/".repeat(300) + "Dir/x"), entry: { mode: 0o100644, id } },
      { path: t.encode("a/".repeat(300) + "dir/y"), entry: { mode: 0o100644, id } },
    ],
  });
  assert.throws(() => decode(twice), /differ only in case/);
  const below = encode({
    parents: [],
    rest,
    changes: [
      { path: t.encode("a/".repeat(300) + "f"), entry: { mode: 0o100644, id } },
      { path: t.encode("a/".repeat(300) + "f/g"), entry: { mode: 0o100644, id } },
    ],
  });
  assert.throws(() => decode(below), /a path and something below it/);
});
