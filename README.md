# newvcs

> [!WARNING]
> **This is a prototype, not something to use.** newvcs is a proof of
> concept, written to find out whether its direction holds up: a store
> that keeps Git's object ids without Git's storage, recording that costs
> what was written, and many agents writing to one branch at once. It is
> not meant for real work, and it is not safe for it.
>
> - Fifteen rounds of independent review have each found ways to lose data
>   that the tests had not ([What reviewers found](docs/review-history.md)). Each was fixed;
>   there is no reason to think the sixteenth will find none.
> - The on-disk format, the commands and the server protocol will change
>   without notice or migration.
> - The server has never been deployed. It takes requests only with a key
>   (["Who may read and who may write"](docs/server.md#who-may-read-and-who-may-write)), and nobody outside has tried to
>   get past that yet.
> - Beside a Git repository (`nv adopt`) it can still leave Git's state
>   other than you would expect.
>
> Do not point it at a repository whose history or working tree you
> cannot afford to lose. Use a throwaway clone.

An experiment: a version-control store that keeps Git's object ids but not
Git's storage, shaped for many writers (agents) snapshotting continuously.

Git's wire protocol and object model are not going away, so whatever comes
next has to map onto them exactly. Its on-disk format and its working-copy
model are another matter. This repository tests how far those two can change
while every commit still comes back out with the id Git gave it.

Status: a prototype that has been tried hard and not yet used by anyone
but its author. Workspaces and stores are local; any number of processes
and workspaces may use one store at once. The server (`server/`) has only
run on a local Durable Object and bucket: it has not been deployed.
[Not done](docs/limitations.md) lists what is missing.

## What it does

```
nv adopt <dir> [--undo]                    make a Git repository's directory an nv workspace too
nv import <git-repo> <store> [rev] [max]   import history, checking each commit maps back to its Git id
nv verify <store>                          recompute every Git commit id from the store alone
nv mirror <store> <dir>                    keep a second copy of the store: append what it appended since
nv recover <store> <dir>                   put back from that copy what was cut from the store
nv checkout <store> <rev> <dir> [prefix…]  a workspace of the given path prefixes (all, if none)
nv fork <dir> <new-dir>                    clone a workspace copy-on-write, build output included

nv status <dir>
nv snapshot <dir> [--recorded | --tracked] record what is on disk as a commit nobody else sees
nv record <dir> <path>…                    say that these paths were written
nv hook claude                             the same, from a Claude Code hook
nv watch <dir> [--start | --stop | --status]  the same, from the operating system's file events
nv mark <dir> <name>                       record, and name the state
nv since <dir> <state>                     what differs from a recorded state
nv restore <dir> <state>                   go back to one, keeping what was on disk
nv commit <dir> <message>                  publish the snapshots since the last commit as one commit
nv log <dir>                               the workspace's operations

nv checkpoint <dir>                        record, and run the conditions nv.toml declares on that state
nv pending <dir> [--wait]                  the commits made here and not pushed; wait until nothing more is coming
nv note <dir> <line>                       say what was just done: the next passing commit is made under it
nv rebuild <dir> <commit> <message>…       make the commits not pushed again, as fewer
nv publish <dir> [--message <line>]        one commit at each note, pushed, catching up where the ref moved
nv tell <dir> <line>, nv inbox <dir>       leave a line for a workspace's writer; read the lines left

nv remote <dir> <url-of-repository> <ref>  point the workspace at a server: http://host/<owner>/<repo>
nv clone <url-of-repository> <ref> [<dir>] a new workspace of a ref, taken from the server
nv key <url> [--forget]                    keep the key a server gave, read from standard input
nv grant <url-of-repository> <label> read|write [<url-of-another-repository>]
                                           with the server's own key: make a key, print it once
nv revoke <url-of-repository> <label>      take a key back
nv keys <url-of-repository>                the labels of a repository's keys
nv push <dir> [--flatten]                  send the commits the ref has not seen, then catch up
nv sync <dir>                              bring the workspace to the ref's tip, its own work merged on top
nv fetch <dir> [--quiet]                   bring the ref's commits into the store; no file changes
nv export <dir> <git-repo> <ref>           write the workspace's commit into a Git repository

nv name <store> /<owner>/<repo> <rev>      name a repository in the store
nv names <store>                           every repository in the store, and one hash of them all
nv link <dir> <path> /<owner>/<repo> [dir] put a directory of another repository there, by its id
nv links <dir> [--update]                  how each link stands; follow the ones that moved
nv unlink <dir> <path>                     stop following one

nv check <dir>                             how the workspace stands with Git and with its watcher
nv reconcile <dir>                         take in where Git went, now
nv shell-init                              a shell function that sends `git` to `nv git` in a workspace
nv git <command>                           Git's command line (docs/git.md); toward the ref a
                                           workspace pushes to, `push` is nv push,
                                           `fetch` nv fetch, `pull --rebase` nv sync, and where it stopped
                                           `rebase --continue` and `--abort` finish or undo it
nv help [command | all], nv --version     the everyday commands; one command; all of them
```

A state is a name given with `nv mark`, `base` (the last commit), `pushed`
(the ref's tip when the workspace last looked), `before-sync` (where the
workspace stood before its last `nv sync`), `~N` (N recorded states ago)
or the start of an id. An option a command does not take is an error,
not something ignored: `--recoded` for `--recorded` would otherwise quietly
do the slow thing.

## Documentation

| Document | What is in it |
| --- | --- |
| [Git](docs/git.md) | what `nv git` speaks, and sharing a directory with a Git repository (`nv adopt`) |
| [Writers that change files all day](docs/agents.md) | recording as an agent writes: the hook, the watcher, checkpoints |
| [Architecture](docs/architecture.md) | the model (commits as changes, trees per directory, the store, workspaces), one namespace and linked directories, why these choices |
| [Performance](docs/performance.md) | what was measured against Git and Jujutsu, on which machines, and the tuning on Linux |
| [The server](docs/server.md) | pushing at once, who may read and write, where contents are kept |
| [Kills, crashes and waits](docs/safety.md) | how long nv waits, what a machine that goes down keeps, the models checked against nv |
| [Not done](docs/limitations.md) | what is missing or known to differ |
| [What reviewers found](docs/review-history.md) | every round of independent review, and what was fixed |

Elsewhere: [`AGENTS.md`](AGENTS.md) (what must hold, and the costs nv must keep), [`TODO.md`](TODO.md)
(what is found and not fixed), [`formal/`](formal) (the TLA+ models, each with its README),
[`tools/crash-states.md`](tools/crash-states.md) (the crash explorer), [`reports/`](reports) (dated
reports of pieces of work), [`eval/`](eval) (benchmarks of agents using nv).

## Building and testing

```
cargo test
cargo build --release   # target/release/nv
pkf run ci              # fmt, clippy, tests
cargo test --profile fast   # while working on nv
```

The release profile is built with fat LTO and one codegen unit, and a change
to one file takes a minute to rebuild. The `fast` profile is optimized but
not linked whole, and rebuilds in seconds; the tests pass on it as on
release. Numbers in this README and in `docs/` are measured with release builds only.

The end-to-end tests build a Git repository with `git`, so `git` has to be on
the path. Some tests make files unreadable with `chmod 000`, which does not
stop root: run them as another user.

On Linux (ext4, Git 2.43, the tests run as an unprivileged user and against
a local server) everything passes but the check that a hook's
process is gone after it was stopped: it can still be seen there for a
moment until it is reaped, and for ever in a container whose first process
reaps nothing (the hook's `sleep` is killed, and stays a zombie of it).

The server:

```
cd server && pnpm install
pnpm test                # the commit encoding, against an id pinned on the Rust side
pnpm typecheck
pnpm dev -- --port 8799  # then: NV_SERVER=http://localhost:8799 pnpm test:e2e
                         # and:  NV_SERVER=http://localhost:8799 node test/keys.ts
                         # and:  NV_SERVER=http://localhost:8799 node test/packed.ts
                         # and:  NV_SERVER=http://localhost:8799 NV_TOKEN=local-dev-key-not-a-secret cargo test --test remote
```

`pnpm dev` gives the local server a key of its own (`.dev.vars`), which
the tests bear; a deployment is given its own with the secret `NV_ADMIN`.

## License

MIT
