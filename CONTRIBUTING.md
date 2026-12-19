# Contributing

How to build nv, run its tests and work on it. What nv is for, and what
every change has to keep, is in [`AGENTS.md`](AGENTS.md): read it before
changing anything, and again before adding a dependency.

## What you need

| Tool | For | Notes |
| --- | --- | --- |
| Rust, stable | the `nv` binary and its tests | the crate is edition 2024 (Rust 1.85 or later); developed on 1.97 |
| Git | the tests and the compatibility cases | the tests build Git repositories with `git`, so it has to be on the path; Linux numbers are from Git 2.43 |
| Node.js and pnpm | the server (`server/`) and the secret scan | Node runs the server's TypeScript tests directly, so it has to strip types by itself (22.18 or later) |
| [pkfire](https://github.com/mizchi/pkfire) (`pkf`) | `pkf run ci` and the other tasks in `Taskfile.pkl` | optional: each task is a plain command, listed below |
| `wasm32-unknown-unknown` and `wasm-opt` | rebuilding the server's WebAssembly | only when changing `server/hasher`, `server/merger` or `server/unpacker`; the built `.wasm` files are checked in |

nv is developed on macOS (APFS, where a checkout is a `clonefile`) and
Linux (ext4). Both are measured in [Performance](docs/performance.md).

## Building

```bash
cargo build --release
```

The binary is `target/release/nv`. The release profile is built with fat
LTO and one codegen unit, so a change to one file takes about a minute to
rebuild. While working on nv, use the `fast` profile:

```bash
cargo build --profile fast
```

It is optimized but not linked whole, and rebuilds in seconds
(`target/fast/nv`). The tests pass on it as on release. Numbers written in
`README.md` and `docs/` are measured with release builds only.

## Testing

```mermaid
flowchart LR
  ci["pkf run ci"] --> lint["lint:<br/>cargo fmt --check<br/>cargo clippy -D warnings"]
  ci --> test["test:<br/>cargo test --release"]
  test --> unit["unit tests<br/>(src/)"]
  test --> e2e["end-to-end tests<br/>(tests/*.rs)"]
  e2e --> compat["git-compat:<br/>the same scripts under<br/>Git and under nv git"]
  e2e -. "with NV_SERVER" .-> server["tests against a<br/>local server"]
```

Everything a change has to pass:

```bash
pkf run ci
```

Without pkfire, the same is:

```bash
cargo fmt --check && cargo clippy --release --all-targets -- -D warnings && cargo test --release
```

While working, `cargo test --profile fast` runs the same tests on the
faster build. One suite or one test:

```bash
cargo test --profile fast --test colocated a_hook_that
```

### Run the tests as a user other than root

Some tests make files unreadable with `chmod 000`, which does not stop
root. As root, build the tests and run the binaries as another user, for
example:

```bash
cargo test --profile fast --no-run
```

```bash
setpriv --reuid=65534 --regid=65534 --clear-groups env HOME=/tmp target/fast/deps/colocated-<hash>
```

The second command runs one suite as `nobody`. The suite's binary is named in
the output of the first command. The directory the tests write in
(`target/tmp`, Cargo's `CARGO_TARGET_TMPDIR`) has to be writable by that
user.

On Linux, with the tests run as an unprivileged user and against a local
server, everything passes except the check that a hook's process is gone
after it was stopped. The process can still be seen for a moment, until it
is reaped. In a container whose first process reaps nothing, it stays for
ever: the hook's `sleep` is killed and stays a zombie of it.

### The suites

| Suite | What it covers |
| --- | --- |
| unit tests (`src/`) | the store, the index, trees, the encodings, merging, line endings |
| `tests/roundtrip.rs` | end to end against a Git repository built for the test: import, checkout, export, Git's ids |
| `tests/agent.rs` | recording as a writer works: snapshots, the hook, the watcher, restore, kills |
| `tests/checks.rs` | checkpoints and the conditions in `nv.toml` |
| `tests/colocated.rs` | a workspace that shares its directory with a Git repository (`nv adopt`) |
| `tests/links.rs` | directories linked from another repository |
| `tests/git_compat.rs` | runs `tests/git-compat` (below) |
| `tests/remote.rs` | push, sync, clone and keys against a server; skipped without `NV_SERVER` |
| `tests/lying_server.rs` | a server that answers what a real one never would; needs `NV_SERVER` |

Every command a test starts goes through `tests/common`, which stops it
after five minutes. A test starts no command it cannot stop.

### Git compatibility

```bash
tools/git-compat.sh target/release/nv
```

This runs every script in `tests/git-compat/cases` under real Git and
under `nv git`, and compares the output and the exit code (commit ids
included). A script runs by default only once it is listed in
`tools/git-compat-allowlist.txt`. Name cases to run only those:

```bash
tools/git-compat.sh target/fast/nv 106-a-link-the-attributes-call-binary
```

- Where Git's output changed between versions, nv prints the newest
  Git's, and a case that holds it to that starts with `# needs Git
  <major>.<minor>`; where the Git here is older, the harness passes over
  it and says so (`skipped`). macOS CI's Git runs it.
- `tests/git-compat/reads` has Git build a history that nv then reads.
- `tools/git-compat-unsupported.txt` lists command lines that nv must
  refuse (exit 125, "not supported").
- A new option of `nv git` goes into `SPOKEN` in `src/gitcli.rs`,
  together with a case that fails first. Capture what Git prints before
  writing the code.

## The server

The server is a Cloudflare Worker with one Durable Object per repository
and a bucket of contents ([The server](docs/server.md)). It runs locally;
it is never deployed by an agent.

```bash
cd server && pnpm install
```

```bash
pnpm test        # encodings, hashing, merging, unpacking: no server needed
```

```bash
pnpm typecheck
```

```bash
pnpm dev -- --port 8799
```

`pnpm dev` gives the local server a key of its own in `server/.dev.vars`
(`NV_ADMIN=local-dev-key-not-a-secret`), which the tests bear. A
deployment would be given its own key, with the secret `NV_ADMIN`. With
the local server running, from `server/`:

```bash
NV_SERVER=http://localhost:8799 pnpm test:e2e
```

```bash
NV_SERVER=http://localhost:8799 node test/keys.ts
```

```bash
NV_SERVER=http://localhost:8799 node test/packed.ts
```

```bash
NV_SERVER=http://localhost:8799 node test/hostile.ts
```

`tools/check-server.sh`, from the top of the repository, runs those
scripted checks (not `test:e2e`) and a round trip through `nv` with keys
of a repository, against the server `NV_SERVER` names with its own key in
`NV_TOKEN`: the same script a deployer runs against a deployment
([Checking a deployment](docs/server.md#checking-a-deployment)).

```bash
NV_SERVER=http://localhost:8799 NV_TOKEN=local-dev-key-not-a-secret tools/check-server.sh
```

And from the top of the repository, the client's tests against it:

```bash
NV_SERVER=http://localhost:8799 NV_TOKEN=local-dev-key-not-a-secret cargo test --profile fast --test remote --test lying_server
```

Where workerd is not at hand, the same server runs on node 22 in its
place, from `server/`, with each repository's Durable Object on node's
SQLite and the bucket in memory (`test/durable.ts`):

```bash
NV_ADMIN=local-dev-key-not-a-secret PORT=8799 node test/node-server.ts
```

It holds a row to 2 MB and a value between the object and the Worker to
32 MiB, as a Durable Object does. It is not workerd: CPU and memory
limits, isolates, and how calls to an object queue are not there, so a
change to the server is tried against workerd too before it is called
done. `test/repo.test.ts` runs the repository's object on the same
stand-in, without a server.

The WebAssembly the server runs is built from Rust beside it, with
`pnpm build:hasher`, `pnpm build:merger` and `pnpm build:unpacker`.

## Before a push

`pkf run pre-push` runs [secretlint](https://github.com/secretlint/secretlint)
over the files that differ from what the branch last pushed. Install it
once at the top of the repository with `pnpm install`.

## Working rules

The full list is in [`AGENTS.md`](AGENTS.md#working-rules). In short:

- **Tests first.** The test or the compatibility case fails, and then
  the code makes it pass. A difference from Git that someone finds
  becomes a line of a case before it is fixed.
- **`pkf run ci` passes** before work is called done.
- **Numbers are measured.** A number in the documentation was measured,
  on the machine and inputs it names. Change the code that produced it,
  and measure it again or mark it as older than the change. A change
  that moves a number in AGENTS.md's "Cost" table the wrong way by more
  than 5% is not done until `docs/` explains it.
- **Benchmark data stays outside the repository**, in a scratch
  directory removed as soon as its numbers are written down.
- **Limits are written down** in [Not done](docs/limitations.md), or
  beside the feature, when they are found.
- **Borrowing from gitoxide** follows the steps in
  [`AGENTS.md`](AGENTS.md#borrowing-from-gitoxide), measurement included.
- **Documentation and commit messages are in English.**

## Where things are

| Path | What is there |
| --- | --- |
| `src/` | the `nv` binary and library ([Architecture](docs/architecture.md#the-code) maps the modules) |
| `server/` | the Worker, its Durable Object and the WebAssembly it runs |
| `tests/` | the end-to-end suites and the Git compatibility cases |
| `tools/` | the compatibility runner, the crash explorer ([`tools/crash-states.md`](tools/crash-states.md)) and random testers |
| `formal/` | the TLA+ models, each with its README |
| `eval/` | benchmarks of agents using nv |
| `reports/` | dated reports of pieces of work |
| `docs/` | the documentation ([index](docs/README.md)) |
