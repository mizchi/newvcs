# newvcs

> [!WARNING]
> **This is a prototype, not something to use.** newvcs is a proof of
> concept, written to find out whether its direction holds up: a store
> that keeps Git's object ids without Git's storage, recording that costs
> what was written, and many agents writing to one branch at once. It is
> not meant for real work, and it is not safe for it.
>
> - Ten rounds of independent review have each found ways to lose data
>   that the tests had not ("What reviewers found" below). Each was fixed;
>   there is no reason to think the eleventh will find none.
> - The on-disk format, the commands and the server protocol will change
>   without notice or migration.
> - The server has never been deployed. It takes requests only with a key
>   ("Who may read and who may write"), and nobody outside has tried to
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
`## Not done` lists what is missing.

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
nv link <dir> <path> /<owner>/<repo> [dir] put a directory of another repository there, by its id
nv links <dir> [--update]                  how each link stands; follow the ones that moved
nv unlink <dir> <path>                     stop following one

nv check <dir>                             how the workspace stands with Git and with its watcher
nv git <command>                           Git's command line (see below); toward the ref a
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

## Speaking Git

There are two cases, and they are different on purpose.

**In a directory that is a Git repository, `nv git` is Git.** It runs the
real `git` with the arguments it was given: every command, Git's index,
configuration, hooks and remotes. Nothing is approximated because nothing
is reimplemented. See "Sharing a directory with Git".

**In a workspace with no Git repository** (made by `nv git init`,
`nv git clone` or `nv checkout`) there is no Git to run, and `nv git`
answers the everyday commands itself, on the nv store, printing what Git
would print and making commits with the ids Git would give them. The rest
of this section is about that. `tools/git-shim/bin/git` is the same under
the name `git`: put it first on `PATH` and a script written for Git runs
against nv.

What is spoken is one table in `src/gitcli.rs`, each command with the
options it takes (`nv git --spoken` prints it). An invocation is checked
against the table before any of it runs; short options run together
(`-qa`, `-qaF <file>`, `-m<text>`) are taken apart first, as Git's parser
takes them, and a cluster with a letter the table does not have is
refused as it was written:

| Command | Options |
| --- | --- |
| `init` | `-q` `-b <branch>` |
| `remote` | the list, `-v`, `get-url origin`: the server `nv remote` set, or the Git repository it was cloned from |
| `clone`, `fetch`, `pull`, `push` | `-q`; `pull --ff-only`, `--no-rebase`; `push` (`--no-verify`) of the branch one is on, to the branch of its name on `origin`. A Git repository on this machine only |
| `add` | `-A`, paths, patterns (`*.rs`, `src/?.c`, `[ab]*`: matched as Git matches a path without magic) |
| `rm`, `mv` | `rm -r -q -f --cached` (the file stays on disk, where Git then does not track it) |
| `restore` | `--staged`, paths |
| `reset` | `--soft` `--mixed` `--hard` `-q`, a revision or paths |
| `commit` | `-m` (more than once, a paragraph each) `-F <file>` (`-` for standard input) `-a` `-q` `--allow-empty` `--amend` `--no-edit` `--no-verify` (`-n`) |
| `status` | the long form, `--porcelain`, `--short`, `-b` (`-sb`) |
| `log` | `--oneline` `--format=` `--pretty=format:` `--pretty=tformat:` `-n`, a revision; the default format. Placeholders: `%H %h %T %t %P %p %s %b %B %an %ae %at %cn %ce %ct %n %%` |
| `show` | the same formats, `--name-status` `--name-only` `--stat`, a revision, an annotated tag, or `<rev>:<path>`; a commit kept to paths after `--` |
| `diff` | patches, `--name-status`, `--name-only`, `--stat`, `--diff-filter=`: two revisions, one revision against the files (or with `--cached` against the index), the working tree against the index, `--cached`; each kept to paths after `--`, or named without it where Git would take them for paths |
| `rev-parse` | a revision, `<rev>^{tree}`, `<rev>:<path>`, `--short`, `--abbrev-ref HEAD`, `--show-toplevel` |
| `cat-file` | `-t` `-p` `-e` for commits, trees, blobs and tags, by revision or `<rev>:<path>` |
| `ls-tree` | `-r` `--name-only`, a revision or `<rev>:<path>`, one path (`dir/` lists what is in it) |
| `branch` | list, create (from `origin/<branch>` it follows that branch), `--show-current`, `-d`, `-D` |
| `tag` | list, create, `-a` / `-m` for an annotated one, `-d` |
| `checkout`, `switch` | a branch (one only `origin` has is made, following it; `<branch> --` where the name is a path too), `-b` / `-c` with a start point (one of origin's branches is followed), `checkout [--] <paths>` |
| `merge` | `-q` `--no-ff` `--ff-only` `--no-verify` `-m`, one branch; `--abort`. It stops for lines that met and for a file that is not merged by lines (binary, or `-merge` in `.gitattributes`), which keeps ours |
| `config` | `user.name`, `user.email`, `alias.<name>`, `core.hooksPath`, a merge driver's `name` and `driver` |
| `fsck` | `--full` `--strict` `--no-dangling` |

Revisions are `HEAD` (or `@`), a branch (also as `refs/heads/<name>`), a
tag, `origin/<branch>`, a full id or the
start of one (four characters or more, if only one object's begins so),
with `^`, `~N` and `^{commit}`. `--version` and `help` are answered by the
real Git, if there is one. A word that is no command of Git's is looked
up as an alias (`alias.<name>`, the workspace's or the user's) and stands
for what it is set to.

The test is the design of [bit](https://github.com/bit-vcs/bit)'s harness,
turned around. bit puts a shim named `git` in front of Git's own test suite
and routes chosen commands to its implementation, the rest to the real Git.
nv keeps its data elsewhere, so nothing can be passed through; instead
`tools/git-compat.sh` runs scripts under both and compares what they print
and how they exit, with the same author, committer and clock. Since nv
reproduces Git's ids, the commit ids in that output have to agree too.

```
$ tools/git-compat.sh target/release/nv
ok       01-init-commit.sh (15 lines)
ok       02-status.sh (19 lines)
ok       03-add-paths.sh (18 lines)
ok       04-history.sh (46 lines)
ok       05-branches.sh (22 lines)
ok       06-modes-and-names.sh (30 lines)
ok       07-refusals.sh (12 lines)
ok       08-status-long.sh (81 lines)
ok       09-diff-and-show.sh (221 lines)
ok       10-rm-mv-restore-reset.sh (41 lines)
ok       11-tags-and-config.sh (23 lines)
ok       12-merge.sh (33 lines)
ok       13-amend.sh (18 lines)
ok       14-fsck.sh (2 lines)
ok       15-index.sh (144 lines)
ok       16-what-commands-say.sh (76 lines)
ok       17-merge-within-a-file.sh (50 lines)
ok       18-annotated-tags.sh (54 lines)
ok       19-ignore.sh (33 lines)
ok       20-line-endings.sh (32 lines)
ok       21-merge-conflict.sh (85 lines)
ok       22-everyday-odds.sh (71 lines)
ok       23-smaller-odds.sh (20 lines)
ok       24-from-below-and-by-path.sh (26 lines)
ok       25-a-third-round.sh (31 lines)
ok       reads/01-history-made-by-git.sh (150 lines)
ok       reads/02-work-on-both-sides.sh (57 lines)
ok       reads/03-tags-ignores-and-merges-made-by-git.sh (38 lines)
refused  79 commands nv does not speak
all compatible
```

Three things are checked:

- **What nv writes, Git would have written** (`tests/git-compat/cases`). The
  same script under Git and under the shim, each in a repository of its own.
- **What Git writes, nv reads** (`tests/git-compat/reads`). Git builds a
  history upstream, with things nv does not make itself: a merge within one
  file, a rename with edits, an octopus merge, a binary file, an annotated
  tag. A clone made and pulled by Git and one made and pulled by nv then
  answer the same questions. In the second case the clone also commits,
  pulls into a merge and pushes, and the real Git reads back what arrived
  and runs its own `fsck` over it.
- **What is not spoken is refused, never approximated**
  (`tools/git-compat-unsupported.txt`, seventy-nine command lines): commands that
  are not in the table, options that are not in a command's row, and
  arguments a command does not take. Each must exit non-zero saying "not
  supported", must be something Git itself accepts, and must leave the
  repository as it was.

`fsck` is nv's own check behind Git's name: every object is read and hashed
against its name, and from every ref each commit's parents, trees and files
must be there. Like Git's it prints nothing when nothing is wrong; a test
flips single bytes of the store and expects it to say so.

The index is real: `git add` takes the content as it is then, a commit
records that and nothing else, and `status` and `diff` tell the last commit,
the index and the working tree apart. It is kept as the paths where it
differs from `HEAD` (`.nv/git-staged`), so an untouched index is an empty
file whatever the size of the tree.

Opening a store never changes it. Bytes after the last whole record of the
segment (a record cut short by a crash, or damage that hides what follows)
stay where they are until a command has to append; `fsck` reports them.

Where Git's rules are only Git's, the code is gitoxide's rather than a
second writing of it: `.gitignore` is matched by `gix-ignore`, and
`.gitattributes` is parsed by `gix-attributes` and matched by `gix-glob`.
Each was measured before and after on oxc (14,716 files, 2,499
directories, 11 `.gitignore` files, 49 rules at the root):

| | before | after |
| --- | ---: | ---: |
| `status`, clean tree (40 ms since: see "Looking over the tree") | 62.4 ms | 63.8 ms |
| `status`, 10,000 untracked files and 10,000 ignored ones | 306 ms | 189 ms |
| first checkout | 1243 ms | 1215 ms |
| repeated checkout | 272 ms | 263 ms |
| files that differ from Git's checkout | 14 | 0 |

The first attempt cost 4 ms on the clean tree, none of it in matching: it
kept every directory entry to look for a `.gitignore` among them. Keeping
the names alone, and asking the rules about a directory that holds known
files only when a file that is not known turns up, left 1.4 ms. With
untracked files it is faster than before because ignored files are no
longer read.

The merge within a file is gitoxide's too (`gix-merge`). It replaced one
written here, after both were run on the same inputs and gave the same
bytes every time:

| three-way merge of one file | written here | `gix-merge` |
| --- | ---: | ---: |
| 2,319 lines, two changes a side | 0.25 ms | 0.34 ms |
| 2,319 lines, a change every 40 lines a side | 0.75 ms | 0.30 ms |
| 57,975 lines, two changes a side | 3.6 ms | 2.8 ms |
| 57,975 lines, a change every 40 lines a side | 151 ms | 4.7 ms |

It also writes Git's conflict markers, which the one here could not. So a
merge whose changes meet stops as Git's does: the file holds both sides'
lines, `status` shows it as `UU`, `git add` marks it settled, `git commit`
concludes the merge with both parents, and `git merge --abort` puts
everything back. The price is in the build: 19.1 s to 21.9 s from clean,
66 KB more in the stripped binary, and a dependency tree of 364 lines
where it was 168. (The table is older than the move to 0.24 below.)

Version 0.23 of it was not Git's merge in every case. Of 1,000 random
three-way merges of short files (each side making one to three edits of
the base), it gave other bytes than `git merge-file` 2.43 in 57, union
and markers alike: Git takes two conflicts with three lines or fewer
between them for one, and a side that ends without a line end came out
otherwise. So a list the server merged by union, and the markers a sync
left, were not what Git makes of the same three files. Version 0.24,
rewritten after Git's own merge, gave Git's bytes on 5,000 random merges
of each kind, and nv and the server's WebAssembly use it now (with
`gix-ignore` 0.25, `gix-glob` 0.30 and `gix-attributes` 0.38, which come
with it). Before and after, on a 4-core Linux VM, the same inputs for
both (lines of 50 bytes, all different; medians of 41, in one process):

| three-way merge of one file | 0.23 | 0.24 |
| --- | ---: | ---: |
| 2,319 lines, two changes a side | 0.22 ms | 0.20 ms |
| 2,319 lines, a change every 40 lines a side | 0.25 ms | 0.24 ms |
| 57,975 lines, two changes a side | 9.8 ms | 9.8 ms |
| 57,975 lines, a change every 40 lines a side | 14.9 ms | 13.4 ms |

`nv status` and `nv git status` of 20,000 files in 2,000 directories,
each with a `.gitignore`, on tmpfs (medians of 40, two rounds): 53.0 and
50.8 ms before, 49.7 and 50.0 after; 36.2 and 36.1 before, 36.5 and 33.9
after, the two binaries listing the same files. A build from clean
(`cargo build --release`, crates already downloaded, one each) took 134.0
s where it took 130.4; the stripped binary is 6,537,864 bytes where it was
6,549,288; `cargo tree` has 429 lines where it had 421; the server's
`merger.wasm` is 149,357 bytes where it was 156,120.

Cases 22 to 25 are there because reviewers who were asked to find
differences found them: an empty commit message, names Git refuses for a
branch or a tag, names with `/` missing from listings, paths told from the
wrong directory when a command is run below the top, a subject of several
lines, a path with a space in a patch, the message Git prepares for a
merge that stopped, a tree listed from below the top, an object named as
`<rev>:<path>`, removing the last file of the directory one stands in.
Each was a difference then and is compared now.

Where it is not Git even inside those commands:

- A file that became a link, or the reverse, shows as modified (`M`), not
  as a change of type (`T`), and its patch is one change, not a removal and
  an addition.
- On a file system that does not tell `File.txt` from `file.txt`, renaming
  one to the other shows as a removal and a new file.
- `show --stat` of a merge prints no statistics, and the words of some
  errors (`mv`, `rm`, `switch` during a merge) are not Git's.
- A directory with a Git repository of its own inside is left alone: Git
  would record it as a submodule.
- A tag of a tag, `show` of a merge that settled a conflict (Git shows
  both sides), and a merge where one side renamed a file the other edited
  are refused or stop, where Git goes on. A branch does not remember which
  branch of `origin` it follows: the lines Git prints about being ahead or
  behind are not printed.
- Short ids are as long as Git makes them from the number of objects
  (seven, and more in a large repository), counted in nv's store, which
  can differ from Git's count near a boundary.
- `status` during a merge with conflicts ends with a different last line;
  `commit --amend` of a commit that changes nothing is made, where Git says
  "No changes"; `init` says it made an nv repository, in `.nv/`; a few
  exit codes differ where a command fails (`switch` during a merge, a
  rejected `push`).
- `clone` of a repository of 20,876 commits and 578 tags takes 25 s where
  `git clone --local` takes 2: the history is converted, not copied. (It
  took 465 s when every tag asked Git for the whole history again.)

What is not spoken at all is a long list, and an ordinary day runs into
it: `diff HEAD`, `diff <path>`, `log -p`, `log -- <path>`, `stash`,
`rebase`, `cherry-pick`, `blame`, `switch -`, a detached `HEAD`. A
workspace with no Git beside it is for a writer that records and
publishes, and for scripts that stay within the table. Someone who wants
all of Git has it by keeping Git in the directory.

- A merge stops for someone only where lines of text met. Where one side
  deleted a file the other changed, both added one of the same name, or the
  file is binary, it refuses and touches nothing. So it does where one side
  moved a file and the other removed it or moved it elsewhere (Git's
  rename/delete and rename/rename, which leave the path in the index in
  ways nv's index does not keep): the moves are looked for, as Git looks
  for them, only where both sides removed the same file.
- Paths after `--` are names of files and directories, from where the
  command is run. Git's patterns and magic (`'*.txt'`, `:(exclude)...`,
  `:/`) are refused, as are paths given to `show` of a merge or a tag. As
  in Git, `show` of a commit that changes nothing under them prints
  nothing, and a move with one end outside them is the other end alone.
- `diff` while a merge has conflicts is refused: Git shows both sides
  against the result, which is not spoken.
- `.gitattributes` is read for line endings (`text`, `text=auto`,
  `eol`, `-text`, `binary`), and for `merge=union`, which `git merge` and
  `nv sync` both honour: where both sides changed the same lines of such a
  path, both sides' lines are kept, ours first, and the path is merged.
  `merge=<name>` is merged by the command `merge.<name>.driver` gives, as
  in Git (`%O %A %B %L %P %S %X %Y`, the result left in `%A`, exit 0 where
  it is clean), wherever the workspace's configuration (`nv git config
  merge.<name>.driver <command>`) or Git's defines it, never the
  repository's files; a name nobody defined is the text merge. Git's
  configuration is read where Git reads it and in its order: the
  environment (`GIT_CONFIG_COUNT` with its keys and values), the
  repository's `.git/config` beside Git or what `nv git config` set where
  there is none, then the user's files, then the system's
  (`GIT_CONFIG_SYSTEM`, or `/etc/gitconfig` as a distribution's Git has
  it, and not at all under `GIT_CONFIG_NOSYSTEM`), and with each the files it
  includes (`include.path`, and `includeIf` where the repository is at a
  place `gitdir:` or `gitdir/i:` names, on a branch `onbranch:` names, or
  has a remote whose address `hasconfig:remote.*.url:` names: with no Git
  beside, the origin `nv git remote` reports counts as one), read where
  they are named. Where a file included under `hasconfig:` sets a remote's
  address itself, Git stops with an error and nv takes the address. The attribute is
  looked for in `.git/info/attributes` beside Git, then in the
  `.gitattributes` on disk from the file's directory up, then in the
  user's own file (`core.attributesFile`, or `git/attributes` under
  `$XDG_CONFIG_HOME` or `~/.config`), then in the system's
  (`/etc/gitattributes`, not under `GIT_ATTR_NOSYSTEM`). Only the tree's
  `.gitattributes` decide what the server merges: it cannot read the
  others, and a push states none of them. A Git built with a prefix of its own keeps
  its system files under that prefix, where nv does not look: there only
  `GIT_CONFIG_SYSTEM` tells nv where the configuration is, and nothing
  where the attributes are. Reading the system's configuration costs a
  command that finds a key in no other file one more file read, about
  10 µs (seven system calls more for `snapshot --recorded` on 20,000
  files beside Git, 2.5–2.7 ms either way). Line endings (`text`, `eol`) are asked of the same three places
  where Git shares the directory: there Git wrote the files by those
  rules and stores them by those rules, and nv reading the tree's files
  alone called such a file changed for as long as it stayed. With no Git
  beside it, a workspace's files are clones of a tree written by the
  tree's `.gitattributes` alone, and they are read by those alone: the
  user's attributes file does not change line endings there. `nv sync`
  runs a driver as `git merge` does, but there is no index to hold a path
  unmerged, and a file is unsettled for as long as it holds markers: a
  driver that says it could not merge and leaves no `<<<<<<< yours` line
  is not believed to have left something to settle by, and the file is
  merged as text instead. The server runs no driver: a push that the ref
  clashes with on such a path is refused, and the sync runs it.
  `tools/merge-cst` is one such driver, optional and outside nv: it merges
  Python and Markdown by their syntax trees (tree-sitter), unit by unit
  (top-level statements, sections, list items), and merges as text, with
  markers, whatever it cannot decide. It assumes what it merged is tested
  afterwards, as the conditions behind writes test what a sync made.
  Line endings are read as Git does with `core.autocrlf` unset on a
  system whose line ending is LF. Filters, `ident` and
  `working-tree-encoding` are not applied. A file under `text=auto` that
  was committed with CRLF and is then edited is stored with LF, where Git
  would keep its CRLF.
- A file that was added and then became ignored is not looked at again.
- `fsck` does not report dangling objects.
- Commit dates are taken from `GIT_AUTHOR_DATE` / `GIT_COMMITTER_DATE` only
  as `<seconds> <+hhmm>`.
- Patches come from a plain shortest-edit diff. Where Git's heuristics pick
  among equally short ones, the lines shown can differ.

## For a writer that changes files all day

An agent knows which files it wrote, changes them hundreds of times between
commits, and most wants to get back to the last state that worked. The
commands for that are few, and most are not typed by anyone:

| When | What runs | Who runs it |
| --- | --- | --- |
| A task starts | `nv fork <workspace> <task>` | the agent |
| A tool wrote a file | `nv hook claude` (records that file, snapshots) | a hook |
| A shell command ran | `nv hook claude` (walks the tree, snapshots) | a hook |
| Anything wrote anything | `nv watch <dir> --start`, once (the system reports writes, the watcher snapshots) | a watcher, left running |
| The tests pass | `nv mark <dir> green` | the agent |
| What changed since they passed | `nv since <dir> green` | the agent |
| Something broke | `nv restore <dir> green`, or `~3`, or an id | the agent |
| Someone says commit | `nv commit <dir> "<message>"` | the agent, when told |
| Someone wants to look | `nv git status`, `diff`, `log` | a person |

`nv agent-init claude` prints the two `PostToolUse` entries for
`.claude/settings.json`. The hook reads the event on stdin, finds the
workspace the file is in, and never fails the tool: outside a workspace, or
handed something it cannot read, it does nothing.

A snapshot is private. It is not in `nv git log`, and where a Git
repository shares the directory it never reaches Git: to Git, the work
recorded since the last commit is uncommitted changes, which is what it is
to anyone but the workspace. `nv commit` publishes it as one commit. Beside
a Git repository that commit is made by Git, from the files.

`restore` records what is on disk before it overwrites anything, and says
under which id, so going back can itself be gone back on. It touches the
files that differ between the two states and no others, and it does not
publish: the next commit holds whatever lies between the last commit and
the files. Build output and anything else nv does not track stays put.

A `<dir>` may be the top of a workspace or any directory inside it, and
paths given to `nv record` are told from that directory. Only paths inside
the workspace are taken: not `../x`, not an absolute path elsewhere, not a
path through a directory that is a symbolic link.

On a file system that does not tell `A.txt` from `a.txt`, or a letter with
an accent from the letter followed by the accent (macOS, by default), a
file found under one spelling is the file known under the other, as it is
to Git there. A new file's name is recorded with its characters composed,
which is how Git records it.

Whether a file changed is asked of the file system first: its size, the
time it was last written, and the time the file system itself says it
last changed in any way, which nobody can set. A file given back its size
and its time after an edit is still seen as edited. (It was not, until a
reviewer did exactly that and then watched `nv restore` write over the
edit; Git, which looks at the same three things, had seen it.) A fork,
or a copy made behind nv's back, has every file new to the file system.
What nv knows there is when the copy was made: a file that changed later
was changed in the copy, and is read. In a fork no file is read for
having been copied; in a copy made with `cp`, the files copied after
nv's own directory are read once.

What is in the tree and is neither a file nor a link (a pipe, a socket)
is not looked at. A file that may not be read is named in a warning and
left out; the others are recorded.

Every object read from the store is hashed and compared with its name
before it is used. A bit that changed on disk is a refusal that names the
object, not a file restored with other bytes in it; `nv verify` checks
every object this way before it compares ids with Git's.

`nv status` lists what no snapshot has yet. It also says, without listing,
how many paths are recorded and not yet published (`nv since <dir> base`
lists those), and whether Git has moved since nv last looked.

There are three ways to look for what changed, and a command says which:

- **Nothing said**: the tree is walked, on several threads. Everything is
  found, new files included.
- **`--tracked`**: only the files already known are looked at, as
  `git commit -a` does. New files are not found.
- **`--recorded`**: only the paths that were reported (`nv record`, the
  hook, the watcher). The cost is those paths, in a tree of any size.

On oxc (14,716 files), in a directory shared with Git, medians of 12 to 15
runs with `hyperfine`:

| | walking the tree | `--tracked` | writes reported (`--recorded`) |
| --- | ---: | ---: | ---: |
| Hook after a file edit | | | 4.8 ms |
| `nv record` and `nv snapshot`, two processes | 38 ms | 15.5 ms | 7.0 ms |
| `nv mark` | | | 4.4 ms |
| `nv since` | | | 4.1 ms |
| `nv restore` (two files differ) | | | 5.3 ms |
| `nv commit`, the commit made by Git (older than the eleventh round's fixes: see "Not done") | 108 ms | 81 ms | 74 ms |
| `git commit -a`, for scale | | 30 ms | |

Recording is what happens hundreds of times, and it is four to six times
quicker than Git's quickest commit. Publishing happens once a task and is
slower than `git commit`, by design: it is `git add` of the changed paths,
`git commit` of exactly those, and nv taking the new commit in. When nv
made the commit itself and handed Git the objects this row read 39 ms, and
the commit ignored the user's identity, excludes, filters and hooks.

With `--recorded`, `restore` also looks at each file it is about to
overwrite, so an unreported change to one of those is still kept. An
unreported change to a file the two states agree on stays on disk as it
is, and is in no snapshot until something reports it or walks the tree:
that is the bargain of `--recorded`, and the reason for the watcher.

### A hook, a watcher, or both

Both were run against a real Claude Code session (`claude -p`, asked to use
Edit, Write and one shell command that wrote two files), and both recorded
every write: a walk of the tree afterwards found nothing left over.

| | hook (`nv hook claude`) | watcher (`nv watch`) |
| --- | --- | --- |
| Needs | two entries in `.claude/settings.json` | a process left running per workspace |
| Sees | what the agent's tools did | every write, whoever made it: an editor, a formatter, a build, a person |
| A tool that names its file | 5.6 ms, one file looked at | recorded about 40 ms after the write |
| A shell command | 65 ms on oxc: the tree is walked, because nothing says what was written | the same 40 ms, and no walk |
| Snapshots | one per tool call | one per burst of writes (25 ms of quiet ends a burst) |
| When it is not there | nothing is recorded, silently | started again by the next hook or `--recorded` command, and looks at every file once |

So the hook is exact and immediate for the agent's own tools and pays a
walk for every shell command; the watcher pays nothing per tool and makes
`--recorded` true for everything, at the price of a process and a short
lag. They compose: with both, the hook records an edit at once and never
needs the walk.

The lag would be a hole: a command that trusts reported writes, run in the
40 ms after a write, would not see it. So such a command first asks a
running watcher whether it has caught up (a file in `.nv` that the watcher
removes once every event before it has been recorded) and waits for the
answer. With a watcher on oxc, a shell write followed at once by
`nv mark --recorded` takes 48 ms (measured before publishing went through
Git; the wait for the watcher is the same).

The watcher under load, on oxc:

- Idle, it uses no CPU.
- 208 tracked files appended to by one loop: one snapshot, nothing left for
  a walk.
- 5,000 files written into an ignored directory: no snapshot, 0.12 s of CPU
  to find out that none of them matter.
- A directory of 112 files renamed: one snapshot holding the 112 removals
  and 112 additions. The system reports the rename as two paths and says
  nothing of the files, so the watcher lists them itself.
- Memory: 83 MB resident, most of it the store mapped for each snapshot.

A hook, a watcher and a person's command can arrive at once, and each
reads the workspace's state, changes it and writes it back. There was
nothing to stop two of them from doing so together. There is now one lock
per workspace (`.nv/lock`), held by every command for as long as it runs
and by the watcher for each snapshot.

A watcher that has stopped would be the worst kind of failure here: nothing
recorded, nothing said, and every `--recorded` command trusting reports
that are not being made. So a workspace remembers that it is meant to be
watched (`nv watch <dir> --start` says so, `--stop` unsays it), and whether
a watcher lives is a lock the watcher holds, not a process id that could
have passed to another process. A hook, and any command with `--recorded`,
starts a missing watcher before doing anything else; a watcher starting
looks at every file once, so what was written while nobody watched is
found. `nv check` says how the workspace is watched and exits non-zero
when it should be and is not.

On oxc: `nv watch --start` returns in 71 ms, most of it that one look;
`--status` takes 4.7 ms; a hook with a watcher running, 6.7 ms; and
`nv since --recorded` right after the watcher was killed, 114 ms, with the
file written while it was down in the answer.

The watcher uses the `notify` crate: 26.8 s to build from clean where it
was 21.9 s, 218 KB more in the stripped binary.

Not done: nothing searches the snapshots for the one that broke a test,
`~N` counts states in the workspace's own log (not across forks), a
watcher does not come back after a restart of the machine until something
asks for it, and it has only been run on macOS.

### Checkpoints: what the tests passed on

The point of recording every write is that a writer should not have to
think about version control at all. What it is asked for instead is what
it is asked for anyway: that the tests pass. A repository declares, in
`nv.toml` at its top, the conditions a state is accepted on, and the
stages of a pipeline that come after them:

```toml
auto = true                 # run them behind every write a hook records

[checks.unit]
run = "cargo test --lib"    # passes when it exits 0
timeout = 600               # seconds; past it, it fails, with all it started

[checks.compat]
run = "tools/git-compat.sh"
after = ["unit"]            # run only on a state `unit` passed

[message]
run = "claude -p 'Write a one-paragraph commit message for this diff'"
timeout = 120               # the change on stdin, as `git diff` writes it
```

`nv checkpoint <dir>` records what is on disk and runs the conditions on
it, each after those it waits for. The state becomes `checkpoint-unit`,
`checkpoint-compat`, as far as it got: names `nv restore` and `nv since`
take like any mark. A condition whose wait did not pass is not run. When
every condition passes, the `[message]` hook drafts a commit message from
the change since the last commit, and keeps it with that state.

With `auto = true`, `nv hook claude` starts the same run behind the tool
call and returns at once. There is one runner to a workspace; it goes
round again while the files change under it, and gives up after twenty
rounds. `nv checkpoint` and `nv commit` asked for while it runs wait for
it (as long as a lock is waited for and one round of the conditions may
take), and do not run the conditions beside it: what it found is not
found again.

A key `nv.toml` does not have (`afetr`, `[commit] eahc`), an empty
`run`, `auto = "yes"` or a timeout that is not a whole number of seconds
is refused, naming it, by every command that reads the file.

`nv commit <dir>` with no message then publishes that state under the
drafted message. A message given is used instead. Either way, where
conditions are declared, the state must pass them first: a state they
passed on before is not run again; a new one is run, and refused with
exit 1 when it fails (`--no-checks` commits it all the same).

What a run finds is about the state it began on only if the files were
that state all the while it ran. The conditions run in the workspace
itself, not a copy, so a writer that went on writing during the run makes
it prove nothing, even where it put the files back before the end. That
is known from what the file system says of each tracked file (size,
inode, both times), and from every state a hook or the watcher recorded
meanwhile. Then nothing is named and nothing is kept, and the runner goes
again. The workspace is held only to record and to name, never while a
condition runs. Two limits follow: a condition that rewrites a tracked
file, even with the same bytes, makes every run of it prove nothing (the
runner gives up after its twenty rounds); and a file that was not tracked,
made and removed again during a run with nothing reporting either, is not
seen.

With `auto = true` a watcher starts the runs too, after each snapshot that
recorded something: a writer that only writes files needs neither a hook
nor a command.

#### A commit at every state that passes, made again before it is pushed

```toml
[commit]
each = true                 # commit every state all the conditions pass on
```

With `each`, a state every condition passed on is committed there and
then, under the drafted message or a provisional one (`checkpoint: unit
passed`), signed as any commit made here is (the environment, the
workspace's `user.name` and `user.email`, then Git's configuration; with
none, the state is not committed and `nv checkpoint` says why). The writer
may have gone on writing while the conditions ran;
the commit is of the state they passed on, and what was written since stays
recorded on top of it, uncommitted. Where the commits below were made
again meanwhile (`nv rebuild`), which records the same files on the new
ones, the files that passed are committed as they are recorded there. These commits are meant to be made
again before anyone else sees them:

- `nv pending <dir>` lists the commits not pushed, oldest first: number,
  Git id and nv's, message, the conditions the files passed, and each path
  as `A`, `M` or `D`. `--wait` first waits until nothing more is coming
  (the watcher has recorded every write, no run is under way, and what is
  recorded stood still while the conditions ran) and says whether what is
  on disk is committed or did not pass. While writes keep coming it does
  not say that: it gives up a little before `NV_TIMEOUT` and says why.
- `nv rebuild <dir> <commit> <message> [<commit> <message>...]` makes them
  again as fewer commits: each new one ends at a `<commit>` (its number, or
  the start of either id) and holds everything since the one before,
  under the author of the first commit it is made of, as a squash in Git
  keeps it; the committer is whoever ran it.
  Where each `<commit>` passed, each new commit did, as results are kept by
  the files' tree as well as by the state. The files are not touched. It
  refuses where there is no end to what is not pushed (no ref and no commit
  the workspace was made at), and while a push is unheard.
- `nv note <dir> <line>` says what the next step was: the next commit the
  conditions pass on is made under that line, and where the runner has
  committed those files already under a message of its own, that commit
  is renamed. A writer that notes each step it finishes has said where
  commits end without ever committing. A note waits for a commit however
  the work goes meanwhile (a state that fails, commits below it made
  again); notes that wait together, because the conditions passed on
  none of the states in between, are one commit, under their lines
  joined by `; `, as is a line given for files committed under a note
  already, or a second line given before the files changed. Only a state the conditions passed on is a commit's end.
- `nv publish <dir> [--message <line>]` waits as `nv pending --wait` does,
  makes the commits again with one ending at each note (what came after
  the last, under `--message`), and pushes. A `[body]` hook
  (`run = "..."`, the change on stdin, the summary line in `NV_SUBJECT`)
  is asked for each commit's body. Where the push is refused over files
  the ref changed meanwhile, it catches up, writes every body again of
  the change as it now lands, and pushes again; where catching up leaves
  a file with both versions, it stops with exit 1 and says so, and the
  note of a commit the files held is kept for when they are settled.
  Where the ref and the commits changed a path in ways that are not text
  to merge (a file removed here and edited there), the sync touches
  nothing and the publish stops with exit 1 as well, the commits kept,
  and names a way on for a writer whose commits the conditions make:
  `nv fetch <dir>`, the path made what the ref has
  (`nv git show origin/<ref>:<path> > <path>`), `nv checkpoint <dir>`,
  `nv publish` again (which then has nothing of that path to send), and
  the change made again on top. It used to leave as a command that
  failed, exit 2, with the sync's advice to commit.

A file a sync left with both versions is held out of the commit of the
workspace's own that changed it, and its settling completes that commit:
committed by the runner behind writes, or by `nv commit <dir>` given no
message, which keeps the message of the commit it completes, as
`git rebase --continue` does, and puts those after it on top again.
Given a message, `nv commit` makes the settling a commit of its own, and
the commits below it are on the ref without it.

`nv fetch <dir>` (and `nv git fetch` toward the ref) brings the ref's
commits since the workspace last looked into the store, with the
contents of the files they changed that are in view, and writes no file:
what the workspace stands on stays where it was, and only `nv sync` moves
it. In `nv git`, `origin/<ref>` (and `origin`) is the ref's tip as the
workspace last saw it, from a sync, a push or a fetch, whichever came
furthest along the ref; `log`, `show`, `diff` and `status` compare with
it, as Git's do after `git fetch`. `git rebase origin/<ref>` is not
spoken: nv puts work on the ref's tip as it is now (`pull --rebase`), not
on a tip fetched earlier.

A `git pull --rebase` that left files with both versions says what comes
next in Git's verbs: `git add` them and `git rebase --continue`, or
`git commit -m <message>`, which completes the commit the settling goes
into under that message, wherever it is among the commits not pushed, as
Git's `commit` at a rebase stopped at that commit does. Either commits
what was added, as Git's index has it: the settled files and whatever
else was added, not files that are only on disk. Until that commit is
made, no sync or push goes ahead, whether the markers are still in the
files or were edited out and not committed (`git rebase --abort`, which is
`nv restore <dir> before-sync`, undoes the pull, its staging included).
A change not committed to a file Git tracks, staged with `git add` or
not, makes `git pull --rebase` refuse, as Git's does, with Git's words
and exit 128, before anything is fetched; what is not tracked does not.
`nv sync` goes ahead over edits not committed and puts them back on top,
still uncommitted, and refuses only where the
ref changed a staged path, whose staged copy would not have what the ref
brings; a push that landed and caught up unstages such a path and says
so.

A file a sync left with both versions is settled by whoever settles it,
and the commit that holds the settling says so, as a Git trailer: which
file, and the commits of others' it was settled against, as
`Settled: README.md with 1a2b3c4 (Add a)`. Remade by `nv rebuild` or
`nv publish`, a commit keeps the trailers of those it is made of. Nothing
else in a history says that two writers' work met there, and a reader of
it could not tell (`eval/commit-agents`, "Readers").

A writer that runs no version control can still be told things by
whoever supervises it: `nv tell <dir> <line>` leaves a line in that
workspace, which the writer is given once, the next time nv speaks to it
there (`nv inbox <dir>`, the answer to `nv note`, or the hook behind a
Claude Code session's tool calls, as context for its next turn).

A commit's message is written of what was there when it was made. When a
sync or a push puts it on top of other writers' commits that change the
same files, `nv sync`, `nv push` and `nv pending` name those commits and
say that what the message says of what was there may not hold, until
`nv rebuild` (or `nv publish`, which rebuilds) writes it again.

`eval/commit-agents` runs this the way it is meant for: in each of several
forks, a developer agent that never runs a version control command, and
beside it a committer agent that waits for the work, remakes the commits
and pushes, all to one ref. `rounds.md` there has what each round found.

A write recorded after a runner's last look and before it lets go of its
lock finds a runner there and starts none; the runner, once it has let
go, looks at what is recorded again and runs on it (or leaves it to a
runner that took the lock meanwhile).

Not done: a sync's own commit on the ref's tip leaves out
a file the sync left with both versions. Its settling, when the
conditions pass on it and it changes nothing but those files, goes into
that commit as long as it is the last made here and not pushed: the
commit is whole again under its own message (a checkpoint's settling;
`nv commit` of it is a commit of its own). Where the workspace had no
commit of its own, the settling is one, on the ref's tip, never a change
to another writer's. Conditions do not run in a copy, so a slow test
suite and a busy writer may never agree on a state. Nothing is shared
with other workspaces yet: taking another writer's checkpoint in early,
and running one's own conditions on the two together, is the next step.

## Sharing a directory with Git

`nv adopt <dir>` makes a Git repository's directory an nv workspace as
well: the history of the commit Git is on is imported, the files are left
alone, and one line (`.nv/`) is added to `.git/info/exclude`. Nothing else
of Git's is touched, and `nv adopt <dir> --undo` takes nv out again.

There Git is Git:

- **`nv git <anything>` runs the real `git`.** Stash, rebase, worktrees,
  remotes, `-c`, `--no-pager`: whatever Git speaks. One index, Git's. The
  shell function from `nv shell-init` therefore changes nothing here; it
  matters in workspaces that have no Git.
- **Raw `git` is free to do anything**, with or without nv knowing. There
  are no hooks. An earlier version installed two that stopped Git from
  moving a branch, and a reviewer showed what that does: the hook that
  runs when a ref changes runs after `git reset --hard` has rewritten the
  files, so stopping it left the files reset and the branch not. Letting
  Git move and following it loses nothing; stopping it half-way does.
- **nv follows.** It writes down where the two last agreed
  (`.nv/git-synced`). A command of nv's that builds on where the workspace
  stands (`commit`, `restore`, `mark`, `since`, `push`, `sync`, `links`)
  first compares that with Git's `HEAD`, which is two small files read,
  and if Git has moved takes the new commits in with their ids. On oxc,
  after a raw `git commit`, that costs 15 ms once. `nv check <dir>` says
  how the two stand without changing anything.
- **`nv commit` is a commit by Git.** The paths that differ between the
  last commit and the recorded state are staged with `git add` and
  committed with `git commit`, from the files. So what
  `.git/info/exclude`, `core.excludesFile`, a clean filter or
  `core.autocrlf` keeps out or changes is kept out or changed; the author
  is Git's; a `pre-commit` hook runs, may change what is committed, and
  its refusal is a refusal. nv's own look at the files reads the same
  exclude files and `core.autocrlf`, and asks Git which files are as
  committed where a filter is configured.
- **What the user staged is the user's.** If the user has staged nothing,
  the commit is the plain one of the whole index. If they have, it is a
  commit of nv's paths only (`--only`), and their staging is left. The
  commit is built in an index of nv's own, a copy of Git's; Git's index
  is touched only once a commit exists, to be brought up to it. So if no
  commit comes of it (a hook said no, Git would not add a path, nv was
  killed), Git's index was never changed. A file staged in part is
  refused by name: which of its lines go in is the user's to say. A
  removal or a rename made with `git rm` or `git mv` is published like
  any other change. (Staging in Git's own index first, as an earlier
  version did, left nv's staging behind whenever nv was killed, and the
  Git it had started went on staging after it; nothing could then tell
  that staging from the user's.)
- **nv keeps out of what Git is in the middle of.** During a merge, a
  rebase, a cherry-pick or a revert that stopped, `nv commit` refuses
  before touching anything, and says to conclude or abort it with Git. A
  commit made around a stopped merge would lose what the index says is
  settled; a reviewer showed the merge then concluding without the other
  side's files. Recording (`snapshot`, `mark`, `restore`) goes on working.
- **What nv recorded survives whatever Git does.** After
  `git reset --hard`, `nv restore <dir> '~0'` brings back the state
  recorded before it; a mark made before a rebase still names its state.

The one way nv moves first is `nv sync`, which brings commits from a
server; Git's branch, and its index for the paths that changed, are then
brought along in the same command.

Killing `nv commit` at a random moment a hundred times, in a test, leaves
Git's history and `fsck` clean every time, and the next `nv commit`
publishes what was left. The content is staged before it is committed for
that reason: Git's partial commit brings the real index up to date last,
and a process killed before that would leave the index behind the commit.
What a kill between the two does leave is the changed paths staged and not
committed, which is what `git add` followed by nothing leaves.

On oxc: `nv adopt` takes 20 s, nearly all of it importing 20,876 commits,
and adds a 252 MB store beside a 283 MB `.git`. That is the price of
admission and it is paid once; `--undo` takes 10 ms.

Not done here: a Git worktree or submodule (`.git` as a file) is not
recognised. A file marked `skip-worktree` that was edited stops
`nv commit` (Git will not add it); files a sparse checkout keeps out of
the tree are not taken for files removed. An adoption that was cut short
is finished by running `nv adopt` again, and Git is told to ignore `.nv/`
before anything is imported. `nv status` does not
take Git's moves in, because looking changes nothing; it says when Git
has moved, and what it then lists is against the commit nv knows. Only the history behind the commit Git is on is imported, and
more when Git goes elsewhere. A file stored through a filter is known to
be as committed only until it is touched; after that nv, which compares
bytes, calls it changed where Git would run the filter and call it the
same. Of Git's configuration the system's file, `include.path`, every
kind of `includeIf` Git 2.43 has and `GIT_CONFIG_COUNT` are read.

## The model

- **A commit is a list of changes** (`src/commit.rs`): its parents, the paths
  it changed against its first parent, and the bytes of the Git commit after
  the `tree` and `parent` lines, verbatim. Git names a commit by the hash of
  its whole tree, so nobody can commit without knowing every directory at
  least by hash. Here the tree is derived afterwards and cached.
- **A tree is one object per directory** (`src/manifest.rs`). A change
  rewrites the directories on its path. A directory's id says everything
  about what is below it, so a subtree can be checked out without the rest.
- **Files are stored whole, compressed as bounded delta chains**
  (`src/store.rs`): zstd with the previous version of the same path as a raw
  dictionary, at most 32 links before a full copy. Directories are stored
  the same way against the directory they replace.
- **Git ids are a derived map**, not the identity. Objects are named by
  BLAKE3. Git's id for each is recorded on import and computed on demand for
  anything made here.
- **The workspace's index is changed by appending** (`src/index.rs`): every
  entry sorted by path in a file that is searched in place, and a log of the
  entries set since. Nothing a command does to it is proportional to the
  workspace.
- **A workspace is a set of path prefixes** (`src/workspace.rs`), not the
  whole tree. Each blob is materialised once in the store and cloned
  copy-on-write (APFS `clonefile`) into every workspace that needs it.
- **A workspace of everything is cloned whole.** Cloning files one at a
  time takes turns inside the kernel, about 75 microseconds each, on any
  number of threads; cloning a directory is one call. So the store keeps
  the two most recent whole trees it was asked for, and a full checkout is
  a clone of one, or of the nearer one with the difference applied.
- **Recording is not publishing.** A snapshot is a commit on top of the last
  one, taken after every step of work and seen by nobody else. A commit
  folds the snapshots since the last published commit into one. What changed
  is found from an index of sizes and times, or from the writer saying so,
  never by reading the tree.
- **Only the ref is agreed on** (`server/`). One Durable Object per
  repository serialises pushes. A push is a chain of commits that lands
  whole or not at all. If nobody else touched its paths since its base, the
  server puts it on the tip; if somebody did, it is refused, and the writer
  syncs, which merges the two as text, and pushes again.
- **Catching up fetches changes, not trees** (`src/remote.rs`). A commit is
  a few hundred bytes of changed paths; the tree is derived locally. File
  contents are fetched only for paths inside the workspace's view, so what
  others do elsewhere in the repository costs a narrow workspace nothing.

## What was measured

Every commit of four repositories, imported and written back:

| Repository | Commits | Git ids reproduced | Import | Verify from the store | `.git` packs | Store |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| helix-editor/helix | 7,373 | 7,373 | 2.3 s | 1.3 s | 85 MB | 23 MB |
| microsoft/playwright | 17,182 | 17,182 | 11.7 s | 8.4 s | 236 MB | 215 MB |
| moonbitlang/core | 4,318 | 4,318 | 1.4 s | 0.3 s | 35 MB | 15 MB |
| google/flatbuffers | 3,338 | 3,338 | 1.9 s | 0.8 s | 23 MB | 17 MB |

"Reproduced" means the Git tree built from the derived manifest and the Git
commit built from it have the SHA-1 the original has, for every commit,
merges included. `verify` does it again from the store with no Git repository
at hand. The `.git` sizes are the clones as they happened to be packed.

Where the bytes of the playwright store go: 132 MB in 7,108 files stored
whole (mostly binary assets), 38 MB in 70,697 file versions stored as deltas
(2.8 GB raw), 19 MB in 102,489 directories, 17 MB in commits. Storing
directories as deltas took them from 127 MB to 19 MB.

On the playwright store (3,205 files at HEAD), on an M5 laptop, next to Git
on a clone of the same repository. Best of 12 to 15 runs with `hyperfine`,
while the machine was busy with other work, so compare within a row:

| Operation | Git | nv |
| --- | ---: | ---: |
| A new working copy of everything | 371 ms (`worktree add`) | 289 ms the first time, 37 ms after (`checkout`), 41 ms (`fork`) |
| A new working copy 200 commits back | 335 ms | 205 ms the first time, 65 ms after |
| A new working copy of one directory (51 files) | 72 ms (worktree + cone sparse-checkout) | 41 ms |
| `status`, nothing changed | 25 ms | 15 ms |
| `status` after one edit | 26 ms | 15 ms |
| Record one edited file | 42 ms (`commit -am`) | 21 ms (`snapshot`), 3 ms (`snapshot --recorded`) |
| Disk for ten working copies | 728 MB | 18 MB (`checkout`), 12 MB (`fork`) |

A fork also carries untracked build output: forking a workspace of 6,659
files with `node_modules` took 118 ms where a plain copy took 1.9 s.
Publishing 52 snapshots as one commit took 59 ms, and the 52 snapshots of one
growing file added 0.1 MB to the store. Exporting a commit to Git (8 objects)
took 139 ms.

Every command opens the store. That was 58 ms of the 80 ms a snapshot first
took, spent reading the 206 MB segment to find its objects. With the objects
sorted by id in a memory-mapped index it is 5 ms.

The exported commit sits on top of the original HEAD in Git, `git diff`
shows exactly the two paths, and `git fsck` passes.

## Looking over the tree

`status`, a snapshot nobody reported writes for, and `nv git status` all
have to find out what changed with nothing to go on. That used to be one
thread listing every directory and asking about every file: 62 ms on oxc,
the same as Git, which was the stated goal ("level with `git status`").

Timing the two halves showed where it went: 39 ms listing 2,499
directories, 22 ms asking about 14,716 files. Both are now done on up to
eight threads. The top two levels of the tree are listed first and the
directories found there are walked at the same time; the files to compare
are then compared at the same time. Commands that have no use for the
whole tree no longer look at it: `git add <path>` looks at that path,
`git diff` and `git commit -a` at the files Git tracks.

On oxc, a workspace with no Git beside it against a Git clone of the same
commit, medians of 15 to 20 runs:

| | before | now | Git |
| --- | ---: | ---: | ---: |
| `status` | 62.3 ms | 40.4 ms | 58.3 ms |
| `nv snapshot`, one file changed, nothing reported | 66.1 ms | 42.2 ms | |
| `git add <one file>` | 68.6 ms | 8.1 ms | 11.2 ms |
| `git commit -a`, one file changed | 67.5 ms | 18.9 ms | 30.3 ms |
| `git diff`, one file changed | 66.3 ms | 18.1 ms | 16.6 ms |
| `git commit`, one file staged | 8.3 ms | 7.1 ms | 29.5 ms |

Both builds were checked to look at the same 14,716 files. The threads cost
processor time: 205 ms of it for the 40 ms `status`, where one thread used
62. Git's `status` here is with its defaults; with its untracked cache
turned on a reviewer measured it at 21.5 ms, which nv does not match and
has no equivalent of. `git diff` is level, not ahead.

`git diff <rev>`, a commit against the files, looks at what `git diff`
does and at the paths that differ between that commit and the last one.
On oxc of 17,002 files on a Linux VM of four threads, one file edited,
means of 20 runs: `diff HEAD` 20.4 ms, Git 16.3; `diff --stat HEAD~5`
22.3 ms, Git 16.7; kept to `-- crates/oxc_parser`, 7.6 ms, Git 7.5. On
that machine plain `git diff` is 23.2 ms against Git's 16.2: the gap is
that of `git diff`, which the table above measured on another.

## Pushing at once

`server/test/e2e.ts`, against the Durable Object under `cf dev` on the same
laptop. Every writer commits on top of its own last accepted commit and never
fetches, as an agent in its own workspace would.

| Writers | Pushes | Accepted without a retry | Kept aside as conflicts | Pushes/s | p50 | p99 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 400 | 400 | 0 | 212 | 4.0 ms | 14.4 ms |
| 16, disjoint paths | 1,600 | 1,600 | 0 | 419 | 35.0 ms | 74.0 ms |
| 64, disjoint paths | 3,200 | 3,200 | 0 | 524 | 117.6 ms | 167 ms |
| 16, every 10th push on one shared file | 1,600 | 1,450 | 150 | 479 | 31.1 ms | 60.5 ms |

Each push here carries the contents it names, and the server checks that
every content a commit names is there before it takes the commit. Before
that check existed the test named contents it never sent, and the same
table read 723 to 774 pushes a second: those were pushes no workspace
could have checked out.

A refused push is its writer's to merge and send again. The server keeps
it aside for whoever wants to see what was refused (`divergent/<ref>`),
and a ref keeps the newest 64 of them: the older ones leave, with those
of their commits that no push still kept holds and no ref took. Before
(#30) each stayed for ever, a row and its commits, which on the last line
of the table is 150 rows for 1,600 pushes. The contents that came with a
refused push stay: see "Not done".

How the cost of one push grows (`server/test/bench.ts`, medians):

| | 1 | 10 | 100 | 1,000 | 10,000 |
| --- | ---: | ---: | ---: | ---: | ---: |
| Commits the writer's base is behind the tip | 5.6 ms | 5.3 ms | 4.6 ms | 4.1 ms | 3.9 ms |
| Paths changed by the commit, a content each | 4.3 ms | 4.7 ms | 11.3 ms | 74.3 ms | 328 ms |

Since the server merges `merge=union` paths, it also keeps every change to
every path (`path_index`, a row beside the one it had), to check what a push
says a path was at its base. Measured on a 4-core Linux VM, the code before and
after run back to back, twice each (the VM is far slower than the machine of
the table above, for both): a push of 1,000 paths 653 to 732 ms before and 722
to 724 after, of 10,000 paths 35.5 to 38.8 s before and 35.9 to 38.8 s after;
64 writers on one repository 126 to 128 pushes a second before and 107 to 111
after, which is the row. On 8 and 64 repositories, 124 to 128 before and 110 to
128 after.

How far behind a writer is does not matter: the server keeps, for each path,
the position at which it last changed, and looks up the pushed paths. What a
push costs is its own paths, each a row written and a content hashed.
Spreading 64 writers over 1, 8 or 64 repositories gave the same 515 to 557
pushes a second, because the local
runtime is one process; whether separate Durable Objects scale apart in
production has not been measured.

Through `nv` on the playwright store a push takes 13 to 27 ms: one request
carrying the commit and the contents it names, answered with what the ref
went through meanwhile. A sync with nothing to do takes 10 ms, and a
workspace's first contact with a ref 23 to 52 ms (it asks the server where it
stands instead of walking the history).

After each run the ref's history is one line (each commit's parent is the
commit before it), every commit's id is the hash of its bytes, and accepted
plus kept-aside equals pushed. These are local numbers: there is no network
and no replication in them. In production a Durable Object confirms each
write with three of five followers before answering.

`tests/remote.rs` runs three workspaces, each with its own store and its own
import of one Git history, against that server: one holding everything, one
holding a single directory, one arriving late. They push in turn and at
cross purposes, one of them is refused over a file both changed, and the
commit they end on is exported to Git and passes `git fsck`.

What a push and a sync promise, each with a test in `tests/remote.rs` or
`server/test/e2e.ts`, and each there because a reviewer broke the version
before:

- **A push of several commits is one request and lands whole or not at
  all.** Its paths, all of them together, are checked against everything
  the ref took since the chain's base. Sent a commit at a time, the second
  commit's parent was by then the tip, nothing was checked, and it wrote
  over a change it had never seen.
- **A push that is sent again gets the answer it got.** The server keeps,
  for the last commit of each push that landed, where it landed. A writer
  that was killed before it heard back repeats the push and goes on.
- **A ref started by a workspace holds every commit made since the
  workspace was**, not only the newest; the workspace remembers the commit
  it was made at.
- **A push that is refused has a way out, and it is `nv sync`.** Files both
  sides changed are merged as text, by the code `git merge` uses
  (`gix-merge`). Where the two changed different lines the result is the
  workspace's change on top of theirs, and the push then goes through.
  Where they changed the same lines the file is left holding both versions
  between Git's markers, as a change not yet recorded, unless
  `.gitattributes` gives it `merge=union` (below); the sync exits 1,
  as `git pull` does, and `nv commit` refuses while a file from that sync
  still holds the markers. A file that has both a line `<<<<<<< yours` and
  a line `>>>>>>> theirs` is taken for one whoever wrote them: text that
  shows a sync's markers at the start of lines (documentation of nv) is
  not committed or pushed as it is. The way out is Git's, for its own
  markers: the attribute `conflict-marker-size`. The markers of a path are
  as long as it says (`doc.md conflict-marker-size=32` in
  `.gitattributes`), for a sync and for `nv git merge`, a driver is told
  that length (`%L`), and a file is taken for unsettled by markers of that
  length only: lines of seven are text there. The refusals say so. The
  attribute is read from the files on disk, as `merge` is, when a command
  writes or looks for markers, and a marker is 255 long at most (the
  merge borrowed from gitoxide counts in a byte; Git has no limit). What cannot be merged as text (a file one side
  removed, a binary file, a file `.gitattributes` says is not merged)
  stops the sync with nothing touched. The way on
  from there is `nv restore <dir> pushed`: the workspace goes to the ref
  as it last saw it, and what it had beyond that (commits not pushed,
  snapshots, the files) is set aside under an id it prints, to be read
  with `nv since` or written out beside the workspace with `nv checkout`.
- **A list every writer adds to need not be a conflict.** A file of
  entries, one to a line (imports, a changelog, names exported), meets
  the same lines changed by every writer after the first, though no two
  disagree. Given `merge=union` in `.gitattributes`, as Git users give a
  changelog, a sync keeps both sides' lines and goes on. Union is only
  right where each entry is a line of its own and order does not matter:
  two writers who each wrote `__all__ = ["theirs"]` on one line get both
  lines, and the second assignment wins. Where the conditions run behind
  writes (`auto`), they are run on what a sync or a push made, so that
  `nv pending` says whether the merged commit passes; a union that went
  wrong is caught there, when the conditions look at it. A sync that put
  a commit of the workspace's own on a newer tip says so, and where to hear
  how they end; without `auto`, it says they have not run on it.
- **The server merges such a list itself, and the push lands.** A push
  refused only over paths `merge=union` gives would cost its writer a sync
  and a second push, every writer after the first, every time. So a push
  says, of each such path it changes, what the path was at its base and
  what the `.gitattributes` above it said there, and sends those contents
  with it. Where the ref clashes only on such paths, the server merges each
  one, commit by commit, on what the ref has, with the code a sync uses
  (`src/union.rs`, compiled to WebAssembly in `server/merger`, so that the
  bytes are the same), and the push lands with the merged contents. `nv
  push` names the paths; the workspace is brought to what landed, and a
  later sync knows the commits for its own though their contents differ.
  What the pusher says is checked against the ref's own history wherever
  it has one: what a path was at the base, the rules at the base. Where the
  ref has none (the path is as it was before the ref began), it is taken
  on the pusher's word. That gives a writer nothing it could not have by
  syncing and pushing whatever it liked on top, and a union never drops a
  line of anyone's. Not merged, and refused as before: rules that changed
  on the ref since the base or change in the push, a path removed, a mode
  changed, a binary file, a content the repository was not sent, a
  directory moving above or below the path, and a ref that began before
  the server indexed every change to every path (one row per path a commit
  changes, beside the row it had). A merged push writes the bucket twice:
  the contents it brought, then the merged ones. A file over 256 KiB is
  not merged here: the push is refused and its writer's sync merges it, so
  that no push holds the server for longer than a moment. Where pushes
  arrive at once, a merge made on a tip that moved is made again, up to
  sixteen times. Macros of `.gitattributes` (`[attr]m merge=union`) are
  read as Git reads them, here and in a sync: set, a macro says what its
  attributes say; defined anywhere but the top file, it is not one. A
  file new on both sides, which the ref's history says was not there at
  the base, is merged on nothing, as Git and a sync merge it.
- **What a workspace pushed is its own work, not a change of someone
  else's.** A file committed, edited again and then pushed stays as
  edited, the edit an unpublished change on the commit; a file committed
  and then removed stays removed. The first version compared the pushed
  commit with the files as if another writer had made it: a conflict with
  oneself, a deletion undone, a push of bytes reported refused that had
  landed.
- **A workspace moved back catches up; it does not take back.** After a
  reset to an older commit the workspace asks the server where that
  commit stands, and a sync brings what the ref has since. Before, the
  difference was read as the workspace having removed those files, and
  its next push removed them for everyone.
- **A sync can be undone, and undone means undone.**
  `nv restore <dir> before-sync` puts back the files as they were, a file
  that was never recorded among them, and what the workspace believed of
  the ref, so that a push is refused again as it was. Going back to a
  state from before the last sync any other way is refused: the first
  version printed that state's id and invited a plain `restore` to it,
  which put the old files on top of the new commits, and the next commit
  and push then removed the other writer's work for everyone without a
  word. A reviewer followed the invitation and found that. The price is
  that a mark made before a sync is no longer somewhere to go back to;
  and once the workspace has pushed, there is no sync left to undo.
- **Nothing moves while a file is unsettled.** Until the files a sync left
  with both versions are edited and committed, `nv sync` and `nv push`
  refuse, as `git pull` does. A second sync used to forget which files
  those were, and the next commit and push published the markers.
- **A merge keeps what each side did to a file's mode** as well as to its
  text: one side making a file executable and the other editing it gives
  an executable file with the edit.
- **A sync that is killed is finished by the next one.** Before it writes
  the first file it notes which tip it is arriving at (`.nv/arriving`);
  whoever finds the note completes that arrival from what is recorded,
  rather than taking half-written files for the workspace's own work. Forty
  pushes killed at a random moment each, with another writer moving the
  ref in between, all recover by `nv push || (nv sync && nv push)`.
- **`nv export` after a sync fetches what it lacks.** A sync brings the
  contents of the tip, not of every commit on the way; writing that
  history into Git needs Git's id of each version, so the missing ones are
  fetched then.

The server still compares paths, not lines: two writers who change
different functions of one file do not both land without a retry. The
second is refused, syncs (which merges) and pushes again. That is one
round trip more than Git's `pull --rebase`, and it is the writer's client
that does the merging, where the files are.

## One namespace, and directories shared across it

Every repository in a store has a name, `/<owner>/<repo>`, which is a ref
to its latest commit (`nv name`, `nv names`). A directory's id says
everything below it, so a directory of one repository can stand in another
by being there with the same id:

```
$ nv link work vendor/lib /mizchi/lib src
$ cat work/nv.links
vendor/lib	/mizchi/lib	9f3c…	src
```

- Nothing is stored twice, and the commit does not list the files. A link
  is one change, "this path is that directory", so linking all of oxc
  (14,716 files, 119 MB) into another repository added 464 bytes to the
  store, and publishing it 530 more. When the change was the list of
  14,716 paths it was 601 KB.
- To Git it is an ordinary directory, not a submodule: after
  `nv export`, `git rev-parse main:vendor/lib` in the one repository is
  `git rev-parse main:src` in the other, and `git fsck` passes.
- Where it came from is not in the tree but in `nv.links`, a tracked file,
  as a lock file names versions. `nv links` says for each whether it is as
  linked and whether its repository has moved on; `nv links --update`
  follows, writing only the files that differ, and refuses where the
  directory was changed here.

`nv names` also prints one hash over every name and its commit. It is
derived from the names and stored nowhere: a hash of everything that a
write had to update would put every writer to every repository in one
queue, which is the thing the per-repository ref exists to avoid.

A change that sets a whole directory is the one kind of change that is not
a file. Only a link makes one. Publishing keeps it as one change for as
long as the directory is still exactly the one that was linked; once a
file below it is changed, the commit that does so lists that file, as any
other would. Whoever has to touch files (a checkout, `nv sync`, `nv links
--update`) opens the directory against what stood there and gets the
files that differ.

On a server the directory changes hands without its files being sent
(`tests/remote.rs`, `server/test/links.ts`). The writer sends the tree
objects from the directory down in one request and names the repository
it linked from. The server reads them, finds the files below that the
receiving repository lacks, and copies the rows for those that the named
repository has from that repository's table into this one's; no content
moves. It answers with the ids neither has, and the writer sends those
with the push. Someone who syncs gets the commit, asks once for the
directories it names, and fetches the files in its view like any others.

Against a local `cf dev`, with all of oxc pushed once as a repository of
its own (14,716 contents, 1.1 s) and then linked into another:

| | |
| --- | ---: |
| `nv link` of the 14,716 files, most of it writing them | 2.8 s |
| Stored by the link, and by publishing it | 464 + 530 bytes |
| `nv push` of the link | 833 ms (measured before the server walked a directory set whole for its links as well, in the thirteenth round's fourth pass) |
| File contents sent in that push | 1 (`nv.links`) |
| Contents the other repository's table was asked for and gave | 13,693 |
| `nv sync` into a store that had never seen oxc | 3.8 s, 14,717 files |
| A later push and sync of one file changed inside the directory | 83 ms, 79 ms |

What this does not do yet: the request that hands a directory over
carries every tree object below it each time, so it grows with the number
of directories and names, though not with the bytes of the files. Taking
contents over from another repository asked no permission then (it needs
a key that may read that repository now). And the first `nv commit` after linking oxc took 1.3 s
where later ones took 70 ms; where that time goes has not been looked
into.

## Who may read and who may write

The server took anything from anyone who could reach it
(mizchi/newvcs#29). Every request bears a key now
(`Authorization: Bearer <key>`), and the server looks at it before it
reads anything else of the request.

- **The server's own key** is a secret of the deployment, `NV_ADMIN`, of
  twenty characters or more. Whoever bears it may do anything in every
  repository, and it alone makes keys. A server given no such secret
  answers every request with 503: a deployment that forgot it is closed,
  not open. (`pnpm dev` writes one into `.dev.vars` for the local server,
  `local-dev-key-not-a-secret`, which is what the tests bear.)
- **A key of a repository** may read it, or read it and write to it.
  `nv grant <url> <label> read|write` asks the server to make one: 32
  random bytes, said once in the answer and kept on the server only as
  their SHA-256, under the label. `nv keys <url>` lists labels and what
  each may do; `nv revoke <url> <label>` takes one back, and the next
  request with it is refused; granting a label again replaces its key.
  A key opens nothing in a repository it was not given.
- **The same key for a second repository**: `nv grant <url> <label>
  read|write <url-of-the-other>` gives the key that has the label there
  the label here too, by its hash. That is how one person has one key
  on a server, and how `adopt/trees?from=` is allowed: taking contents
  over from another repository by naming their ids needs a key that may
  write to the one and read the other. It asked no permission before.
  A `from` that is not `/<owner>/<repo>` is refused (400): spelled any
  other way it was taken for no source at all and went past the check,
  which a reviewer given two keys and the server's address found. It
  took nothing over, so nothing was read; it is refused so that it
  never can be.
- **Reading** is everything that changes nothing (`since`, `refs`, `log`,
  `locate`, `fetch`, a GET of an object); **writing** is `push`, `adopt`
  and the upload of a large file. A key that may only read gets 403 on a
  push before its body is read, so nothing of it reaches the bucket.

Whoever has no key cannot make the server keep anything. Asking whether
a key opens a repository stores nothing: a repository's tables are made
when someone with a key first needs them, where before any request for
any name made them (74 KB each on the local server; an empty 4 KB file
now, which is the local server's own doing).

On the client a key is kept outside every workspace, because a workspace
is cloned, forked and handed around: `nv key <url>` reads it from
standard input (so that it is in no shell history and no list of
processes) and keeps it in `~/.config/nv/keys` (`NV_KEYS` names another
file), which is created for its owner alone and is not used at all while
others may read it. A request bears the key kept for the longest address
it is under: a repository, an owner, or a whole server. `NV_TOKEN` gives
one to a single command. A key is never sent over plain http to another
machine: the command refuses before it sends anything.

```
printf '%s\n' "$NV_ADMIN" | nv key https://nv.example.com     # the deployer, once
nv grant https://nv.example.com/me/project ann write > ann.key  # and hands ann.key to Ann
nv key https://nv.example.com/me/project < ann.key              # Ann, once
nv clone https://nv.example.com/me/project main
```

What it costs: the server asks the repository's object whom a key
belongs to before it does anything, one more round trip to it. With
`server/test/bench.ts` cut down to its second row (31 pushes each, three
runs, the local server on a 4-core Linux VM, far slower than the machine
of the table in "Pushing at once"): a push of one path took 24.9, 28.2
and 29.7 ms before; 24.3, 29.7 and 31.1 ms with the server's own key,
which is compared without asking the repository; 30.8, 33.6 and 34.4 ms
with a key of the repository. About 4 ms a request here, the same for a
push of 1,000 paths (539 to 634 ms before, 575 to 606 after). Keeping
the answer in the worker for some seconds would take it away, and a key
taken back would open the repository for those seconds: not done.

Speaking https at all was missing from the client: `ureq` was built
without TLS, so a deployed server could not have been reached. It is
built with `rustls` and the system's certificates now (`SSL_CERT_FILE`
too), and each request goes through the proxy `HTTPS_PROXY`,
`HTTP_PROXY` or `ALL_PROXY` names for it, except to this machine and to
hosts `NO_PROXY` names. Tried against three public https hosts through a
proxy that re-signs with a CA of its own: each answered 404, and `nv
clone` said the ref is not there. The price: 127.9 s to 141.6 s to
build from clean (the same VM), 4.87 MB to 6.19 MB stripped, and a
dependency tree of 464 lines where it was 393.

A reviewer who did not write it was given the server's address, a key
that reads one repository and one that writes to it, and told to read or
write another repository, to write with the reading key, to reach
`keys/` without the server's own key, and to make the server store
anything with no key or a made-up one. About 85 requests: odd spellings
of the path, every method, headers that proxies honour, two
`Authorization` headers, uploads of 2 MB with no key. None got through,
and a repository that exists answered as one that does not. The one
thing found is the `from` above. (A `HEAD` that took six seconds was
`curl -X HEAD` waiting for a body: `curl -I` is answered in 60 ms.)

Not done: a key that expires; a key for one ref, or for reading some
paths and not others; a limit on how much or how often a key may write;
a record of which key pushed which commit; a key anyone may read a
public repository with.

## Where the server keeps contents

The server kept each file's content as an object of its own in the bucket,
under the repository's name, and every byte went through the worker. It
now keeps two kinds of object, both named by what is in them and so
written once:

- `packs/<hash>`: the contents that came with one push, end to end. Where
  each is in the pack is a row in the repository's own table.
- `objects/<id>`: one content by itself, for what a writer sends outside a
  push because it is large (a megabyte or more). It is streamed into the
  bucket and hashed on the way, and never held whole.

Names are not per repository, so the same content is stored once for all
of them. What a repository may read is what its table says it was given:
another repository asking for the same id gets a 404 until it has sent the
bytes itself. Knowing a hash is not having the content.

Against a local `cf dev`, the same requests before and after:

| | one object per file | packs | packs, compiled hash |
| --- | ---: | ---: | ---: |
| Push of 200 small files: writes to the bucket | 200 | 1 | 1 |
| Push of 200 small files (335 KB) | 99 ms | 46 ms | 21 ms |
| Fetch of those 200 | 54 ms | 15 ms | 14 ms |
| Push of 2,000 small files (3.5 MB) | 1,195 ms | 392 ms | 157 ms |
| Fetch of those 2,000 | 1,584 ms | 103 ms | 100 ms |
| 8 MB by itself | 597 ms | 362 ms | 106 ms |
| 256 MB by itself | 9.9 s | 11.4 s | 3.0 s |

The times are of a simulation on one machine, where a write to the bucket
costs no network; the count of writes is what carries over, since the real
bucket is billed and rate-limited per operation. Locally nothing stops a
worker from holding 256 MB, so the old server passes the last row where a
deployed one would not; after the same requests its `workerd` held 1.6 GB
against 0.9 GB for the new one, which is suggestive and no more.

The last column is the same server with its hashing changed. The first two
hash in JavaScript, which the local runtime does at about 25 MB a second,
and that was most of a push and nearly all of a large upload. The server
now hashes with the `blake3` crate nv itself uses, compiled to WebAssembly
with SIMD (`server/hasher`, 28 KB as `server/src/blake3.wasm`, rebuilt by
`pnpm run build:hasher`): 2.2 GB a second in node against 98 MB a second
for the JavaScript one there. With the hash left out altogether the 256 MB
upload still takes 2.75 s, so what is left is the stream and the local
bucket. The compiled side allocates nothing and holds one hasher; a
content being hashed while another arrives has its 1.9 KB of state kept on
the JavaScript side, so an upload that is abandoned leaves nothing behind.
A test hashes the same bytes with both, at sizes around every boundary and
in pieces of any size.

`nv push` sends a file of a megabyte or more by itself ahead of the push
that names it, and `nv sync` fetches such files one by one; a test pushes
fifty small files and one of 3 MB and finds one pack and one object in the
bucket.

### Compressed, one content at a time (#30)

The server kept every content as it is. For the last 300 commits of oxc
that is 207.5 MB, where Git's pack of the same commits is 16.9 MiB. A
client now sends each content of a push as a zstd frame where the frame
is the smaller (`?z=1`: a byte that says how, and for a frame how many
bytes it holds), the server keeps the frame as it came, and hands it back
as a frame to a client that asks for frames. The server never compresses.
It reads a frame for three things: to work out the name of what is in it,
which is still never taken on anyone's word; to merge a `merge=union`
path; and to answer a client that does not take frames.

A ref started from nothing, given oxc's last 300 commits with a push
each and then cloned three times (a 4-core Linux VM, the local `cf dev`,
both binaries against the same server):

| | as it is | frames |
| --- | ---: | ---: |
| What the bucket holds of 18,754 contents | 207.5 MB | 35.2 MB |
| The first push, the whole tree (17,535 files, 87 MB) | 9.7 s | 7.9 s |
| The other 299 pushes together | 33.1 s | 28.9 s |
| A clone | 6.1–6.5 s | 4.9–5.1 s |

Nothing is slower for it: there is less to send, to hash on the way in
and to write. A push of contents sent as they are, which the server's own
tests still make, costs what it did (`bench.ts`, one path: 24–31 ms
before, 23–27 ms now; a thousand paths: 538–582 ms before, 476–486 ms
now, on the same VM, where the numbers of the table further up are from
a faster machine).

What a frame may be is decided before it is read. It says how large its
content is and how much memory reading it takes; a frame that holds more
or less than was said of it, that has bytes after it, that needs a
dictionary, or that asks for a window of more than 16 MB is refused, and
a content sent compressed is 16 MB at most. A frame of 2 KB that unpacks
to 64 MB is refused after the megabyte it was said to be, not after 64.
The client holds a server's answer to the same: `tests/lying_server.rs`
has a server say a byte more, a byte less, eight megabytes of nothing
and no frame at all, and nothing is written. The decoder is `ruzstd`
0.8.3 compiled to WebAssembly (`server/unpacker`, 64 KB as
`server/src/unpacker.wasm`, rebuilt by `pnpm run build:unpacker`): 261 MB
a second in node, checked against Node's own zstd at three levels.

Large is now what is large as it is sent. A snapshot of 1.7 MB is a frame
of some tens of kilobytes and goes with the push; before, each version of
it went to the bucket by itself, whole (21 of the 300 commits' contents,
30 MB of the 207). A file whose frame is a megabyte or more still goes by
itself and is kept as it is.

Not done: one content is compressed by itself, so two versions of a file
share nothing, which is where Git's pack is half the size; a large file
sent by itself is not compressed; contents the server took before this
stay as they are. A server from before this takes each frame for a
content and refuses every push of a new client ("names contents this
repository was not sent"), and the client says so; a new server takes
both.

### What a ref may hold, and what a push looks like

What the fifteenth round's server reviewer asked to have written down:

- **Names.** Two names are one on a ref, and the second is refused, when
  a file system that folds them takes them for one: case folded in full
  (`ß` and `SS`, `ı` and `I`), composed and decomposed characters (APFS,
  HFS+), the characters HFS+ leaves out of a name (U+200C to U+200F,
  U+202A to U+202E, U+206A to U+206F, U+FEFF), and what NTFS drops or
  stops at (dots and spaces at the end, a `:` and what follows). The check
  of `.git`, `.nv` and a link at `.gitmodules` folds further, through
  Unicode compatibility (`ｇｉｔ`) and NTFS's short names (`GIT~1`),
  since a name that is any of those to some program is refused whether or
  not a file system takes it so; two names of one ref are compared only
  as file systems compare them. A backslash, a `:` stream, and NTFS's
  reserved names (`CON`, `NUL`, `COM1`) are taken: nv does not run on
  Windows, and Git takes them.
- **A file where a directory is to be.** A change at `x/y` where the ref
  has a file `x` replaces the file: `x` is gone from the tree that
  follows, as when Git writes a directory where a file was.
- **A rename only in case** (`README` to `readme`) in one commit is a
  removal and an addition, and is pushed as one; two commits that each
  hold one of the spellings, the first never removed, are refused.
- **A push** is `POST /<owner>/<repo>/push/<ref>?after=N&commits=M`,
  its body frames (a little-endian u32 of the length, then the bytes):
  the `M` commits, oldest first, each on the one before; with
  `stated=1`, one frame of JSON saying, for the paths the commits change
  that `.gitattributes` merges by union, what each was at the chain's
  base and the rules above it, so that the server can merge them; then
  the contents the commits name. With `z=1` each content's frame (its
  u32 counts what follows) starts with a byte: 0, and the bytes as they
  are; or 1, a little-endian u32 of how many bytes the content holds
  unpacked (not the length of what follows it), and the zstd frame, to
  the frame's end. A zstd frame is one with nothing after it, no
  dictionary, no checksum, a window of 16 MB at most, and exactly the
  bytes it said it holds; anything else is refused (`server/unpacker`).
  A client takes a frame the server hands it when it unpacks to exactly
  the bytes it was said to hold, 16 MB at most, and those hash to the
  content's name; what the server took, a client can read.
- **A key is taken back** by `DELETE /<owner>/<repo>/keys/<label>` with
  the server's own key, which `nv revoke <url> <label>` sends: 204, or 404
  where no key has that label.

## Against Git, with writers in each other's way

Sixteen working copies of playwright, each committing to its own file and
pushing to one branch, ten times each. The Git writers do what Git asks of
them: push, and when rejected, `pull --rebase` and push again. The remote is
a local bare repository; the nv server is the local Durable Object.

| Writers | Git | nv |
| --- | ---: | ---: |
| 1 | 6.0 pushes/s, 1 rejected | 19.4 pushes/s |
| 4 | 5.9 pushes/s, 45 rejected | 50.0 pushes/s |
| 16 | 2.7 pushes/s, 919 rejected | 50.1 pushes/s |

All 160 commits land either way. With Git each of them was rejected nearly
six times on average first, and adding writers made the branch slower. With
nv no push was refused, because none touched another's paths.

## How far it goes

Larger repositories, with Git and Jujutsu 0.36 beside it (best of 8):

| | oxc (14,716 files, 20,876 commits) | lean4 (13,539 files, 41,201 commits) | synthetic (100,000 files) |
| --- | ---: | ---: | ---: |
| Import, Git ids reproduced | 20.5 s, all | 484 s, all (94.6 GB raw) | 1.7 s |
| Store / Git packs | 219 MB / 271 MB | 2.8 GB / 6.4 GB | |
| New working copy: Git / nv / nv fork | 989 / 1,273 / 200 ms | 3,038 / 1,147 / 156 ms | 4,890 / 1,729 / 1,032 ms |
| One directory: Git / nv | 144 / 100 ms | 111 / 73 ms | 117 / 12.5 ms |
| `status`: Git / jj / nv | 64 / 52 / 66 ms | 39 / 53 / 44 ms | 179 / – / 229 ms |
| Record an edit: Git / jj / nv | 41 / 158 / 70 ms | 37 / 149 / 49 ms | 113 / – / 236 ms |
| Record an edit the writer reported: nv | 6.9 ms | 7.1 ms | 1.9 ms |

Four more, cloned to see what would break (`first / again` is a whole
checkout the first time the store is asked for that tree, and after):

| | Commits | Files | Git ids reproduced | Import | Store / Git packs | Checkout: first / again / Git |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| vuejs/core | 7,303 | 704 | all | 2.8 s | 34 / 53 MB | 73 / 12 / 76 ms |
| astral-sh/ruff | 18,268 | 11,338 | all | 18.6 s | 189 / 247 MB | 983 / 210 / 838 ms |
| git/git | 83,079 | 4,876 | all | 52.9 s | 316 / 323 MB | 439 / 101 / 360 ms |
| golang/go | 68,874 | 16,366 | all | 50.7 s | 482 / 482 MB | 1,509 / 244 / 1,162 ms |

git/git did break it: 98 of its commits came back with another id. They are
from Git's first weeks, April 2005, when trees recorded files as mode
`100664`. `git log --raw` and `git ls-tree` both print that as `100644`, and
the import believed them. It now reads the tree objects themselves whenever
a tree's id does not come out right. Octopus merges (37), several roots (7),
a submodule, symlinks and signed commits (16,767 in ruff) all went through.

Where the files of a checkout differ from Git's, it is `.gitattributes`: 13
files in ruff and 3 in git are marked `eol=crlf`, and Git writes them with
CRLF where nv writes the bytes it stores. Every one of them equals its blob.

What this says:

- **Git ids hold at every size tried**: 271,812 commits across ten
  repositories, none different (see below for the one bug that took).
- **Checking out everything is one clone of a tree the store keeps.** At
  100,000 files that is 1.7 s where `git worktree add` takes 4.9 s, and on
  playwright 37 ms against 371. A commit near one already checked out is
  that tree with the difference applied (3.1 s at 100,000 files for the
  commit before; 205 ms for 200 commits back on playwright). Only the
  store's very first tree is written file by file, and that is the one case
  slower than Git: 6.1 s against 4.9. The oxc and lean4 columns predate
  this and are the old file-by-file figures.
- **Looking over the whole tree was not faster than Git** when these tables
  were made: `status` and an unreported snapshot asked about every file on
  one thread, and at 100,000 files Git was ahead, 179 ms to 229. It is now
  done on several (see "Looking over the tree": 40 ms against Git's 58 on
  oxc); the 100,000-file figure has not been taken again.
- **What does not grow with the repository is where it wins**: a workspace
  of one directory (9x at 100,000 files), a fork (5x), a snapshot of
  reported writes, and pushing when others are pushing.
- **A snapshot of reported writes costs the same at any size**: 1.9 ms in a
  workspace of 100,000 files, where `git commit` takes 113 ms. The
  workspace's index is a sorted file searched in place plus a log of what
  changed since, so recording one file appends one record (`src/index.rs`).
  The two larger real repositories were measured before that change, when
  the index was rewritten whole.

Limits that are arithmetic rather than measurement, from Cloudflare's
published numbers: a push that changes one path writes five rows (the ref,
the history and its index, the commit, the path), which is about $5 per
million pushes at $1 per million rows; a Durable Object holds 10 GB, room
for something like twenty million commits at half a kilobyte each; and one
object is expected to serve about a thousand requests a second, which is the
ceiling for one repository whatever the number of writers.

## What reviewers found

Before anything here was called finished, reviewers who had not written it
were given the binary, this file and one use case each, and told that a
reproduction of a failure was worth more than a confirmation. They ran Git
beside it, on oxc and on repositories of their own making. Three use
cases: an agent recording its work; Git and nv in one directory, and nv's
own Git commands; many writers, partial workspaces, forks and links. What
follows is what they measured and what they broke, not what the tests
here say.

**The first round** found that nothing lost by the tests was the same as
nothing lost:

- `kill -9` during a snapshot could leave the workspace's own file empty,
  after which a commit replaced Git's branch with a parentless one. Git
  under the same 1,500 kills lost nothing.
- Ten forks committing at once corrupted the store they share.
- A push of two commits could silently overwrite a change it had never
  seen; a ref started by two commits held one; a push that was repeated
  conflicted with itself; a sync killed half-way left a workspace that
  could neither push nor sync.
- The hooks that kept Git from moving stopped `git reset --hard` after it
  had rewritten the files. Commits made for Git ignored its excludes,
  filters and identity.
- A dozen outputs of `nv git` were wrong without being refused.

Each of those is now a test that failed first. Git's directory is no
longer guarded but followed, and its commits are made by Git.

**The second round**, by other reviewers on the build after those fixes,
confirmed every one of them fixed (about 1,750 kills of recording
commands, 102 of a push, 76 of a commit: no damage; 16 forks committing
and pushing at once: no corruption), and found a new set:

- Following the `restore` hint that a sync printed, then committing and
  pushing, removed the other writer's work for everyone.
- `nv commit` during a Git merge wiped the merge's index state.
- After a rename that changed only a letter's case, `restore` deleted the
  file; a name with a decomposed accent could not be published beside Git.
- A directory that is a symbolic link let `nv record` reach outside the
  workspace.
- A refusal by the user's own hook dropped what the user had staged.

Those are fixed in the same way. What the second round measured, on oxc
unless said otherwise, with two other reviewers loading the same machine:

| | nv | Git |
| --- | ---: | ---: |
| Record one edited file (hook; `git commit -am` with fsmonitor and untracked cache) | 6.5 ms | 20.2 ms |
| Record 100 edited files (`--recorded`; `git commit -am`) | 24.8 ms | 66.3 ms |
| Mark a state; list what changed since (`--recorded`) | 4.3 ms; 3.9 ms | 37.4 ms; 14.9 ms |
| Go back to the marked state, keeping the bad attempt | 14.7 ms | 75.7 ms |
| Publish one changed file as a commit, beside Git | 74.6 ms | 31.2 ms |
| `status`, Git with its defaults | 37.4 ms | 59.3 ms |
| `status`, Git with fsmonitor and untracked cache | 37.4 ms | 22.5 ms |
| No Git beside it: commit one staged file; `add`; `commit -a`; `diff` | 5.7; 8.9; 21.2; 18.2 ms | 30.8; 12.3; 31.8; 17.9 ms |
| 8 writers, 50 commits each, to one branch | 2.9 to 4.1 s | 43.7 s |
| 16 writers, 50 commits each | 8.7 to 14.4 s | 275.7 s |
| A workspace of one crate | 17 ms | 58 ms (sparse worktree) |
| 10 working copies, with build output | 2.4 to 3.0 s, 60 MB | 10 to 11.6 s, 1.25 to 1.68 GB (`worktree add`, no build output) |
| Put 201 files of another repository in this one | 103 ms, 4 KB | 1.0 s (submodule), 1.4 s (subtree) |

So, in their words and numbers: recording is about three times quicker
than Git's quickest commit and going back five times; many writers on one
branch are ten to thirty times quicker and need no retries where their
paths differ; a partial workspace and a fork are several times quicker
and smaller. Publishing a commit beside Git is three to four times slower
than `git commit`, because it is `git commit` and more. `git status` with
its file monitor and untracked cache on is quicker than `nv status`, and
`git diff` is level with it. Setting up costs an import: 20 s on oxc,
where `git clone` takes 2.

**The third round**, by a third set of reviewers, again confirmed the
round before fixed (the lost update through `restore` could not be
reproduced in more than twenty variations; 448 more kills of a push or a
sync, and two of the server, all converged with every writer's work
present once; beside Git, 43 of 43 command lines were Git's byte for byte
and `--undo` left `.git` identical). It found:

- An edit that keeps a file's size and time was invisible, and `restore`
  then wrote over it. Git saw it.
- A merge by `nv sync` dropped the other writer's change of a file's mode.
- A second sync after one that left conflicts forgot them, and the markers
  could then be committed and pushed.
- `git push` in nv's own Git commands ignored its arguments; a dozen
  smaller differences in formats and names.
- An adoption killed half-way left `.nv/` visible to `git add -A`; a
  sparse checkout's absent files were reported as removed.

A fourth round was given that build. It found the third round's fixes
holding where they had been tested, and one that did not go far enough:

- **The edit that keeps its size and time was still lost in a fork.** The
  fork's index came with the times of the files it was copied from, and
  was believed. A copy now believes only that its files have not changed
  since the copy was made.
- **One flipped bit in the store was restored as the file, and
  published.** The store checked what it wrote and not what it read.
  Every read is checked now.
- **A server that anyone can reach could be made to write anywhere.** A
  commit naming `../../x`, an absolute path or `.git/hooks/pre-commit`
  was accepted, stored, and written out by the next workspace to sync:
  code execution on another writer's machine. A commit with an empty path
  made a sync delete the workspace. Paths, modes and names are checked
  where a commit is decoded, on both sides, and a workspace refuses a
  commit a server should never have taken.
- **A push could name contents the server did not have**, and the branch
  could no longer be read by anyone; an upload of wrong bytes under a
  right name replaced the right ones. A push is refused unless its
  contents are there, and an upload is checked before it has a name.
- **A watcher that fell behind was believed.** After ten thousand files
  written at once, `--recorded` gave a state missing 184 of them and said
  nothing. A watcher that has not said it caught up within two seconds is
  not trusted: the command looks at every file itself. Events the system
  says it dropped make the watcher look at every file, and a watcher left
  behind when its workspace was moved is replaced.
- A snapshot taken over a sync that had been killed recorded the half-way
  state; a file whose text conflicted lost a mode change; a pipe in the
  tree made nv wait for ever; one unreadable file stopped all recording;
  `nv commit` committed the whole of a file the user had staged in part,
  and published in the middle of a bisect; restoring over a directory of
  ignored files deleted them.
- In nv's own Git commands: a new file of 120,000 lines took 15 GB to
  show, a merge started over staged changes, messages were not cleaned as
  Git cleans them (so ids differed), and a dozen smaller differences.
  They are case 26.

Those are fixed, each with a test or a case that failed first.

A fifth round was given that build: one reviewer on recording and the
store, one on Git beside nv and nv's own Git commands, one on many
writers to one ref. (A fourth, asked to send the server what no client
would, was stopped by the model's own safeguards before it reported. The
fourth round's fixes on that side, the path checks above all, have been
looked at by nobody but their tests.) Concurrency held everywhere it was
tried: 32 writers, 400 kills of push and sync, twelve forks recording on
one store, a full disk. What broke was single workspaces doing ordinary
things in an order nobody had tried:

- **A workspace reset to an older commit removed, with its next push,
  what others had pushed since.** The difference between where it was and
  where the ref was read as its own deletions.
- **A push treated the workspace's own commit as someone else's.** A file
  committed, edited again and pushed came back a conflict with itself;
  one committed, removed and pushed was written back, and the commit
  pushed a second time; with a binary file the push was reported refused
  though it had landed, and the workspace could go no further.
- **`nv git commit`, killed between two writes, left the branch behind
  its workspace for good**, and later commits fell off the branch at the
  next switch.
- **Beside Git, a file only removed was never published**: `git ls-files`
  was given an option it does not have, and the answer taken as "no such
  file". A file moved was published as half a move.
- **Beside Git, `GIT_DIR` in the environment sent the commit into another
  repository**; a mark from before a `git pull` could be restored and
  committed, undoing the pull; a path reported with `nv record` was
  forgotten when Git's own commit finished behind a killed `nv commit`.
- **A watcher answered "caught up" while events were still arriving**:
  7 rounds in 36 of two thousand writes gave a mark missing files, with
  no warning. It answers now only once the events have stopped.
- **A file of 4 GiB or more was recorded as kept and could not be read
  back.** It is refused before anything is removed.
- **`nv restore` removed a file it had just said it could not read**, and
  wrote over a file the rules leave out (`.env`) that stood where a
  tracked file had to go. Both are refused, naming the file.
- **The store's ready copies of files, cloned into workspaces without
  being read, were believed.** One byte changed in one gave a restore of
  other bytes. A single file's copy is hashed before it is cloned;
  `nv verify` reads every copy, and fails when a ref or a Git id names
  an object that is not there (it passed on an emptied segment).
- **A fork took its parent's index on trust**, and an edit the parent had
  not looked at yet was invisible in the fork. The parent is looked over,
  under its lock, before it is copied.
- `nv git switch` wrote half the files before finding one it would not
  write over; `nv git add .nv` was accepted and stopped every later
  commit; a directory that could not be listed stopped every command; a
  workspace stuck on a change that cannot be merged had no way out that
  worked (`nv restore <dir> pushed` is one now).

Those are fixed too, each with a test that failed first.

A sixth round, three reviewers again (and again none sending the server
what no client would), found the fifth round's fixes holding: a thousand
kills of publishing beside Git, 1,477 kills of push and sync, 129 watcher
bursts of up to ten thousand writes without one silent miss, no wrong
bytes out of any damaged store. And it found more:

- **`nv git switch` wrote over an untracked file whose name differed from
  a tracked one only in case.** `WAY`, untracked, became the branch's
  `way`; the bytes were in no state. Where the file system takes two
  spellings for one file, an untracked file under either is in the way.
- **`nv git` wrote and removed files outside the repository** through a
  tracked directory that had been replaced by a link (`reset --hard`,
  `switch`, `merge`, `rm`), and `nv git add` took a path beyond a link.
  Nothing is written or removed beyond a link now; `add` refuses as Git
  does.
- **A switch, merge, reset or pull wrote half its files before finding
  one it could not write** (an untracked file where a directory had to
  be). It is found before anything is written.
- **Publishing beside Git, killed while Git was committing, left the
  commit made and Git's index not knowing of it**: a plain `git commit`
  afterwards recorded the reversal. That was the price of building the
  commit in an index of nv's own, and it was paid by whoever's tool has a
  time limit. The commit and the bringing-up of Git's index now run as a
  process of their own, which whoever kills `nv commit` does not kill.
- **`nv commit` waited for ever** when a hook of the commit ran nv on the
  same workspace. Such a command is told why it cannot run.
- **In a workspace `nv git clone` made, a sync or a push that put its
  commits on a newer tip left the branch behind**, and the commits made
  after were lost at the next switch. The branch goes where the workspace
  goes.
- **A sync forgot a change of mind**: a file committed, then put back as
  it was and not committed, came out of the sync as committed, on the
  ref and for nv, with the disk saying otherwise.
- **A directory that became a file (or the reverse), reported as one
  path, was recorded as that path alone**, and no state before it could
  be restored again. A reported path now answers for what it held.
- **Looking with `nv git status` made nv forget which paths had been
  reported**, and `nv commit --recorded` then found nothing to commit.
- A rule changed so that files are no longer left out went unseen by
  `--recorded`; `nv git add f; nv commit` left the staging behind and the
  next commit removed the file; a file the user had taken out of Git and
  written a rule for was published again; a restore over an ignored file
  where a directory had to be wrote half its files.

Those are fixed, with tests that failed first.

For the seventh round the reviewers were asked to stop writing scenarios
and write generators: random sequences of ordinary operations, checked
after every step against a model of their own, or against real Git doing
the same in a twin directory. About 125,000 steps between them. No
panic, no hang, no damaged store, 240 more kills of publishing with
Git's index right every time. And:

- **A sync merged the wrong version of a file.** Where both sides had
  changed a file and the workspace had edited it again without
  committing, the uncommitted text was merged with theirs and came out
  committed: edits nobody committed were pushed, lines that had been
  committed were dropped, a file could differ from the commit with every
  command calling it clean (the tester met these 322 times). A sync is
  now two steps kept apart: this workspace's commits against the ref's,
  as committed; then what the files have become since, on top of the
  result, still uncommitted.
- **Links again, in the places the sixth round's fix did not reach.** A
  tracked file replaced by a link to a file that was not there: `restore`,
  `checkout` and `nv git switch` wrote through it and made the file it
  pointed at, outside the workspace. A tracked directory replaced by a
  link: `--tracked` and `nv git commit -a` read through it and published
  what was outside. Nothing is read beyond a link now either, and a link
  at a file's own path is removed, never followed.
- **A Git repository with nv beside it could not take a sync of two
  commits to one file**, and could do nothing afterwards. A merge commit
  could be pushed, and nobody else could then read the ref's history; it
  is refused. A push that had landed was reported refused when catching
  up afterwards could not be done.
- **`nv git reset --hard` and a true merge wrote some files before
  finding one in the way**; `nv git add <dir>` did not stage the removal
  of the file the directory had replaced, and a later `commit -a` dropped
  the directory's files from history.
- Looking with `nv git status` still changed what `nv commit --tracked`
  published; a publishing that came to nothing, followed by the user's
  own `git reset --soft`, un-staged what they had staged; undoing a sync
  dropped commits made after it.

Those are fixed, with tests that failed first.

An eighth round ran the random testers again, longer: about 160,000
steps and 1,400 kills. The sync written anew held (nothing lost,
duplicated or published uncommitted in 9,300 steps over three kinds of
workspace); `nv restore` lost no file's content in some 25,000 restores;
no panic, no hang, no store damaged. What was found:

- **`nv checkout` into a directory that was there wrote over what it
  held**, unrecorded edits included, and through a link in it to outside.
  A checkout makes a workspace, in an empty place or none.
- **`nv git add f/in1`, where `f` had been a tracked file and was now a
  directory, did not stage the file's removal**; the next `commit -a`
  then removed `f/in1` from history, with the file still on disk and
  every command calling the tree clean.
- **`nv git rm` removed files beyond a link standing for a directory**,
  where Git refuses.
- **Beside Git, a publishing that a hook refused left a note behind, and
  after a commit of the user's own the next `nv snapshot` reset Git's
  index**, un-staging what the user had staged. The note does not outlive
  the attempt now, and nv's own commit is known by its message.
- **A look with `nv git status` still changed what `nv commit` published
  next** in two orders. Showing snapshots as Git would see them set them
  aside; nv's own commands now take them up again as they were.
- **A workspace with a push that had landed and a catching-up that could
  not be done then conflicted with its own commit**; one that had undone
  a sync and switched branch took the ref's commits for its own; a commit
  that came to nothing against the ref was pushed as an empty commit; a
  workspace that looked for the ref before it existed had no way out.
- `reset --hard`, `checkout -- .`, `restore .` and a merge that stops for
  a conflict still wrote some files before finding a directory in the way
  of a file; a restore did the same at a directory it could not write in.

Those are fixed, with tests that failed first, and nobody has reviewed
that build either. Eight rounds have each found data loss the tests did
not, though less each time since the testers went random: the eighth's
were at the edges (a checkout over an existing directory, a file that
became a directory, a link standing for one). This is not yet something
to trust with work that exists nowhere else.

A ninth round had a reviewer the safeguards of the model doing the
reviews had stopped since the fifth: one sending the server and the
client what an honest peer never would. It found the worst thing any
round has found.

- **A tree's entry names were never checked, by either side.** A commit's
  paths were, since the fourth round; but a commit may set a whole
  directory by its tree, and the names inside that tree went unread. One
  push through the real server, of a directory whose tree named
  `../../outside/pwned`, made every client that synced the ref write
  that file outside its workspace. Named `../.git/hooks/pre-commit`, with
  the mode of a program, it planted a hook in a Git repository with nv
  beside it, and the user's next `git commit` ran it. Every tree is now
  read as a commit is, on both sides: each name is one name (no `/`, not
  `.` or `..`, not empty), not anything a file system takes for `.git` or
  `.nv` (in any case, with characters HFS+ ignores, with the dots and
  spaces NTFS drops, as NTFS's short name `GIT~1`, in full-width letters),
  each mode one a file has, the names in order and once each.
- **The server did not know a directory's id from a file's**, and a push
  giving one for the other made the ref one that nobody could sync again.
  It keeps which ids came as directories now.
- **The server took commits with more than one parent**, parents nobody
  had among them, and the ref's history could no longer be written out
  by anyone. A ref is one line of commits; such a push is refused.
- A malformed escape in an address answered with a server error; a `/`
  spelled `%2F` made two addresses one repository; `after=abc` was taken;
  a client fetched whatever a server named as a large file.

The other reviewers of the round, on the same build:

- **Beside Git, a commit-msg hook that adds to the message (a sign-off),
  with something the user had staged, left Git's index behind nv's
  commit**, and the user's next `git commit` took nv's changes back. nv
  knew its own commit by its message; the step that makes the commit now
  knows it by having made it.
- `nv git commit -a` with nothing to commit dropped what had been staged;
  `nv git restore` of a file staged as new and then edited was refused;
  ignore rules did not match `Secret.env` against `secret.env` on a file
  system that takes them for one file, where Git does; merging a tag gave
  another message than Git's, and another id.

The last two reviewers of the round, with random testers again (about
290,000 steps between them), found:

- **Beside Git, `nv restore <dir> before-sync` left Git on the commits
  the sync had brought** until the next command of nv's, and a plain
  `git commit` in between recorded the undoing of another writer's work,
  which the next push published. Git goes with nv at once now.
- **Beside Git, a sync killed while it brought Git along left Git's
  index on the old tree** with every command saying all was in step; a
  plain `git commit` then reverted what had arrived. Git is brought along
  in an order a kill cannot break: objects, then the index, then `HEAD`.
- **A push that landed without the workspace hearing so (killed) made
  the next commit of the same file a conflict with itself.** A
  workspace's commits are now known on the ref by their message and
  their changes, wherever the server put them.
- A restore wrote half its files before finding a tracked directory it
  could not go into; a watcher missed a directory moved away and another
  made in its place; `nv git status` changed what `nv status` listed; a
  file put back with a sync's markers in it could be committed; a
  checkout went through a link to a directory; a workspace made by
  `nv git clone` had nowhere to set its work aside to.

Those are fixed, each with a test that failed first. The concurrency,
kill and store results of the rounds before held again: no lost content
in 27,000 restores, no panic, no hang, no store damaged, every `verify`
clean.

In the tenth round the reviewer sending crafted input found the ninth's
checks holding, name by name, and went around them:

- **Two names a file system takes for one let a checkout write outside
  its directory.** A tree with a link `Link` to `../outside` and a file
  `link/pwned` is two paths to Git; on macOS the directory `link` made
  for the file became the link, and the file was written through it. The
  server now refuses a commit or a tree with names that differ only in
  case or in how their characters are composed (the directories on the
  way included), and a client on a file system that takes them for one
  refuses to check out or sync such a tree.
- **A path longer than a file system takes, or a tree 20,000 directories
  deep, made a ref nobody could sync**, the deep one by overflowing the
  client's stack. Paths are held to 1,024 bytes on both sides, and the
  depth of what is handed over with them.
- **A directory's id, taken over from another repository, could be given
  to a file**, and the ref could not be synced again. A server that went
  silent on a connection kept from an earlier request was waited for
  until the command's own limit; each request now has a connection of
  its own. A client took a ref that went backwards, and a merge, from a
  server: it refuses both.

The reviewer of recording, with 180,000 steps of random testing (no lost
content in 24,000 restores, nothing written outside, no store damaged):

- **One file reported under two spellings (`a` and `A`, on a file system
  that takes them for one) recorded a state with the same path twice**,
  which nothing could read again: not `since`, not `commit`, not
  `restore base`. A watcher seeing a rename that changes only the case,
  and an edit, did the same. Reported paths are taken once each, as the
  file system has them.
- **A link to a pipe made every walk wait for ever**: checking whether a
  file could be read opened what the link led to. A link is read as a
  link and nothing more.
- Before the first commit, `nv git status` changed what a later commit
  published; a restore wrote half its files before finding a directory
  it could list and not empty; a pipe nobody tracked was replaced by a
  file; the snapshot made before the first commit could not be gone back
  to; a fork that failed left a copy that was not a workspace.

The reviewer of many writers (55,000 steps, 1,500 kills; nothing lost
under concurrency, no duplicate, no panic) found the worst thing of the
round, and it was a fix of the eighth's:

- **After `nv git status`, a command of nv's killed in its first
  milliseconds made what was not committed the workspace's commit**, and
  the next push published it, as a commit called "snapshot". Taking the
  snapshots back up after a look wrote where the workspace stood twice,
  and the first write said the snapshots were the last commit. It is one
  write now.
- A push that landed unheard, of a commit a sync had put on another's
  tip, still made the next commit of those lines a conflict with itself:
  a commit the server took as it was was not counted as the workspace's
  own. A file with a sync's markers in it, committed with `nv git commit`
  after a restore, was pushed; a push refuses it now.

The reviewer beside Git and of nv's own Git commands (32,000 compared
steps, 790 kills of publishing) found nothing lost, written outside,
hung or damaged, and:

- **Beside Git, a hook that staged a file of its own, while the user had
  something else staged, left Git's index without that file**, and the
  user's next `git commit` removed it from history. After a commit, every
  path the commit changed is brought up in Git's index, not only those
  nv named.
- **Beside Git, a file the user had removed from Git (`git rm --cached`)
  was put back by `nv commit --recorded`** when nv had once seen it go
  and come back. Its removal is the user's.
- `nv git add` of a file removed with `git rm` and made again as it was
  did not take the removal back, and the next `commit -a` removed it; in
  a merge that stopped, `reset`, `restore --staged`, `rm` and `mv` of the
  conflicted file did not do what Git does (`mv` is now refused as Git
  refuses it; the others end the merge or settle the path as Git does).

In the eleventh round the reviewer sending crafted input went around the
tenth's checks again, and wrote outside a directory once more:

- **Names APFS takes for one and lower case alone does not, let a
  checkout write outside its directory**: a link `ss` to `../outside` and
  a file `ß/pwned`; the same with `s` and `ſ`, `fi` and `ﬁ`, `σ` and `ς`,
  and a dozen more. The tenth round's fix folded names as NFC and lower
  case; both sides now fold case as Unicode does in full, as APFS does
  (lower, upper and lower again), and take more pairs for one where in
  doubt, never fewer.
- **Names that collide across two commits, two pushes, or a commit and a
  directory set whole were taken by the server**, which only looked
  within one commit, and every macOS client was then refused the ref.
  The server now keeps the folded spelling of every path on each ref,
  the directories on the way and the entries of directories set whole
  included, and refuses a push that would give a path a second spelling.
  The honest form of this is a writer on Linux committing `Readme` one
  day and `README` the next.
- **A directory whose files were never sent, a file entry holding a
  directory's id, and paths too long once the place a directory is set
  at, or several handings-over, are counted, were taken by the server.**
  It now keeps, for each directory handed over, what is in it and the
  longest path below it, and refuses a push setting a directory that is
  not whole or would make a path too long.
- **A client checked length and depth only the first time it saw a
  commit**: the second sync of a 20,000-deep tree overflowed its stack,
  and a path that fits 1,024 bytes but not below where the workspace is
  left it half-written. Both are checked at every arrival, against what
  is left of 1,024 bytes once the workspace's own place is counted,
  before anything is written.
- **The answer to a push could move the ref backwards**, and the client
  removed another writer's file to follow it. The forward-only check of a
  sync is made of a push's answer as well. And an answer is read to at
  most 1,024 MB (`NV_ANSWER_MB`): a server that never stopped sending
  took the client's memory with it.

The server's checks are tested by `server/test/hostile.ts`; the client's,
against a server that lies (it passes requests to the real one and
changes the answers), by `tests/lying_server.rs`.

Publishing beside Git was measured by a reviewer at 3 to 14 times
`git commit`, on a clone with no commit-graph: taking Git's new commit in
asked Git for "what is behind this and not behind that", which without a
commit-graph is a walk of all history. A commit made on the commit
already known is now asked for by itself.

The link check costs a look at each directory: `--tracked` on oxc takes
19.3 ms where it took 18.1.

Two of the fixes cost speed: a fork looks over its parent first (277 ms
on oxc where it was 227), and a restore hashes the ready copy of each
file it writes and looks at what stands in the way (5.6 ms for two files
where it was 5.0).

What the eleventh round found and is now fixed, each with a test that
failed first:

- **A `nv snapshot` killed after it moved the workspace's state and before
  it logged it left a state nothing named**, and the next `nv restore`
  removed a file's only copy. A state is now logged before anything names
  it, everywhere a state is made, and a record is one write: a kill no
  longer tears a line into the next, and a torn line names nothing.
- **`nv git merge --abort` threw away an unstaged edit to a file the merge
  did not touch.** It is Git's `reset --merge` now: the files the merge
  wrote go back, the others keep what was done to them.
- **Finishing a conflicting sync with `--amend` amended the other writer's
  commit**, and a later sync undid a third writer's change. Refused, as
  Git refuses an amend in a merge that stopped.
- **A killed `nv git commit --amend` left the branch on the commit it
  replaced**, and every commit after was refused ("another workspace
  moved it"). The next command finishes the move, as it already did for a
  plain commit.
- `nv commit` opened what a link to a pipe led to, and waited for ever; it
  reads only regular files, and a link as a link.
- Beside Git, `git mv` and `nv commit --tracked` published half the move;
  the paths Git has staged are now looked at by `--tracked`, as
  `git commit -a` commits them. A lock Git left behind (`index.lock`,
  `HEAD.lock`, the branch's) is found before anything is written, where
  `nv sync` used to write the files and fail at the end, and `nv commit`
  wrote Git's index over the lock. A Git commit stopped by
  `NV_GIT_TIMEOUT` no longer leaves its locks behind.
- `nv record . a ../zz` refused `../zz` and had noted `a`; it notes all or
  none. A push refused over a sync's markers in a commit now says what
  takes them out of the chain (a commit on top does not). A restore that
  could not read a file it should have recorded no longer says it is
  done. A change to `.nv/exclude` (or Git's `info/exclude`) is seen by
  `--recorded` without being reported.
- `nv git`: `reset <path>` in a stopped merge, a merge refused over a
  local edit (nothing on stdout, exit 2), a fast-forward over a staged
  file it does not touch, `restore --staged` before the first commit,
  `rm` of a tracked link, "Initial commit", `show` of a merge, and
  `reset --hard` before the first commit now do what Git does (case 33).

**A model of pushing and syncing** (`formal/sync`, checked with
[idealis](https://github.com/mizchi/idealis)) follows the client and the server as they are
written, kills a workspace while it waits for an answer, and writes lines back to what they
were. Its counterexamples, each then reproduced with nv against the server:

- **Work after a push that landed unheard was merged on the wrong tree.** A line changed back
  after that push was silently taken from the ref (the push's own version of it) when another
  writer had changed the file elsewhere, and a line changed again was a conflict with itself.
  It is merged now on what the workspace's landed commits left.
- **Going back past a push that may have landed made its commits again**: `restore pushed`
  set aside as "what the ref does not have" a commit the ref had, `restore before-sync` undid
  a sync whose result was pushed, and an amend made the pushed commit again. Each made the
  next sync a conflict between two versions of the workspace's own. A push leaves a note from
  before it is sent until its answer is heard or a sync finds its commits on the ref, and
  those three are refused while it is there.
- Found beside it: **amending a commit that was pushed and heard** did the same. A ref only
  goes forward, and the amend is refused.

**Tuning on Linux.** Measured on oxc (17,002 files, 22,530 commits) on a
4-core Linux VM (ext4, Git 2.43), each row the old binary and the new one
back to back, medians of 20 runs, with Git beside them in the same session:

| | before | after | Git |
| --- | ---: | ---: | ---: |
| `nv status` (beside Git) / `git status` | 36.3 ms | 34.9 ms | 52.1 ms |
| `nv git status` (no Git beside it; older than mizchi/newvcs#13) | 48.5 ms | 39.9 ms | 52.1 ms |
| `nv git diff --stat` | 29.2 ms | 19.7 ms | 14.2 ms |
| `nv git commit -qam` | 36.4 ms | 22.2 ms | 36.9 ms |
| `nv git switch` there and back, 52 files | 101.3 ms | 89.6 ms | 81.6 ms |
| `nv git log -20 --oneline` | 7.7 ms | 3.1 ms | 2.5 ms |
| `nv snapshot --recorded` | 10.4 ms | 4.0 ms | |
| `nv snapshot --tracked` | 29.1 ms | 18.9 ms | |
| `nv mark` / `nv since` with `--recorded` | 11.3 / 9.9 ms | 4.8 / 4.7 ms | |
| `nv commit` beside Git, `--recorded` | 81.1 ms | 78.8 ms | 36.9 ms (`commit -qam`) |
| `nv commit` beside Git, `--tracked` | 144.9 ms | 105.9 ms | |
| `nv commit` beside Git, walking | 172.9 ms | 130.0 ms | |
| first `nv status` after `nv fork` | 121 ms, 17,002 files read | 63 ms, none read | |

What changed, found with callgrind: opening the store read every commit's
root into a hash map, which was 90% of a `rev-parse`; roots are now in a
sorted, mapped `roots.idx` as Git ids are in `git.idx`. Maps keyed by ids
hash the id's first eight bytes, where SipHash cost more than the lookups.
Listing the index merged its parts through a map of every path, and comparing
a file with it allocated its path; both are gone. A commit looked for a
sync's markers with a look of its own, so `--tracked` and walking looked at
the tree twice; it now looks in what it recorded. A copy made where there is
no clone kept nothing of when files were written, and every file was read
again after a fork. Publishing beside Git is still twice `git commit`: Git's
index (2 MB for oxc) is written twice, by `git add` and by Git's commit,
where `git commit -a` writes it once.

What the rounds agree on, measured three times by different hands on a
machine busy with the other reviewers: recording is about three times
quicker than Git's quickest commit; going back is five to six times
quicker; eight writers to one branch are nine to thirteen times quicker;
publishing a commit beside Git was two to three times slower than
`git commit` (it is three to four times now: see "Not done").

What nv does that Git does not, or only with a script around it: going
back in one command that saves the state left behind first; snapshots
that never reach history; recording that costs what was written, not the
tree; a server that puts non-overlapping pushes on the tip itself; a
workspace of one directory with nothing else on disk; forks that carry
build output; a directory of another repository standing in this one as
an ordinary directory, by its id.

**The twelfth round** was given the build that added server-side union
merges, `nv note` and `nv publish`, and the new `nv git` paths. Four
reviewers: one with the server's address alone, sending what a client
never would (about 15,000 requests); three writing random testers with an
oracle of their own: many writers on one ref with kills and lost answers
(8,666 steps, 453 kills); a developer that never commits, with
`nv publish` and kills (2,520 steps, 523 kills); and `nv git` against
real Git in a twin directory (95,411 steps). What they found, each fixed
with a test or a Git case that failed first, most severe first:

- **A sync killed while it wrote files, then finished by the next
  command, wrote over what was edited after the kill**: 7 losses in 86
  killed syncs, the edit in no recorded state. A file that is neither what
  the workspace had nor what arrives is now merged with what arrives.
  Killed later, after the workspace stood on the new commit, a clashing
  sync forgot the file it left with both versions, and the next push went
  through with the markers: what the sync knows is now written first.
- **`nv git mv f ..` (and `mv f .` at the top) moved the file to the root
  of the file system**, and `mv . ..` a whole directory. A name moved into
  the top is the name alone; a destination outside the workspace is
  refused (case 38).
- **`reset --hard` removed a file `rm --cached` had let go of**, edits and
  all; `restore -- b d` with `d` a staged removal put `b` back over an
  edit; a file staged under a directory then ignored, or put back to the
  commit after `add`, was shown as gone and left out of the next commit;
  `mv` onto a tracked file already gone dropped the files moved from the
  next commit; `add -A <path>` staged the whole tree; `rm --cached` and
  `.gitignore` did not stop a file being tracked (cases 39 to 41).
- **A commit that fails its conditions landed marked as passing**: the
  runner kept the conditions it started with when the writer changed them.
  A run reads them again once its state is recorded.
- **Provisional messages reached the ref**: `nv commit <dir> <message>`
  dropped the message where the runner had committed first, and `nv push`,
  which nv's refusals named, pushed `checkpoint:` commits as they were.
  The runner's commit takes the message; under `[commit] each`, a push
  refuses provisional messages.
- **Notes were lost**: 110 of 184 reached no commit. A note now waits for
  the next commit the conditions pass on, whatever happens between; notes
  waiting together are one line joined by `; `; and commits a sync makes
  one keep all their lines.
- **A publish killed after its push landed left every later publish
  refused**, and `nv sync` said nothing came. A sync that finds its push on
  the ref says so; a publish after an unheard push syncs first.
- **The server**: one 2 MB push of 40,000 paths took 55 s and stalled
  every repository (a delete that read the whole table for each path: now
  4 s); a fetch answered every repeat of an id with another copy (419 MB
  for 26 KB asked); one commit could set `l` as a link and `l/x` as a file,
  which a client taking changes in order writes through; a change's kind
  byte was read as true or false, so one commit had 255 ids; names NTFS
  reads as `.git`, as a parent or as one another were taken
  (`.git::$INDEX_ALLOCATION`, `..\x`, `a` beside `a.`); a push sent again
  was told it had not been behind.
- Counts: "caught up 0 commits" where a fork's shared store had them;
  "0 of linked directories" where there are no links.

Not fixed, and in `TODO.md`: several stderr wordings of `nv git` beside
Git's, and one of the reviewers' timings: on a generated tree of 20,000
files, under other load, `nv git status` took 1.3 to 1.75 times `git
status`, where on oxc it is ahead. The rest of what this round left is
fixed since, and listed under "Fixed since, of `nv git` and of rules":
rename pairing and score, the order of mode lines in a rename, `--stat`
names, quoting, `mv`, a push the server merged not saying whose commits
it was merged with, and a full `nv git log` of a history with one commit
of 20,000 files, which took 33 ms against Git's 2.1 and takes 3.7 against
2.4.

**The thirteenth round** was given the build that added Git's verbs toward
a server's ref (`fetch`, `pull --rebase`, `rebase --continue`), commits put
on the tip one by one and settled into the writer's own commit, merge
drivers and `tools/merge-cst`. Four reviewers: one with the server's
address alone (about 20,000 requests); three writing random testers with
an oracle of their own: three to six writers on one ref through `nv git`,
with kills and answers dropped after the server acted (3,340 steps, 108
kills, 133 answers lost); `nv git` against real Git in a twin directory
(17,686 steps); and drivers, against Git merging the same histories and
against properties `merge_cst.py` must keep (4,720 twin merges, 571
syncs, 3,200 random merges of its own). What they found, each fixed with
a test or a Git case that failed first, most severe first:

- **A file staged before `git pull --rebase` kept its staged copy through
  the pull, and the next commit took the other writer's line back out of
  the ref.** The pull is refused as Git refuses it; `nv sync` refuses
  where the ref changed a staged path. At a pull that stopped, a file
  settled and added but not committed let a second pull or a push go
  through, dropping the writer's commit or landing it without its change;
  undoing the pull kept what was added during it staged, and a plain commit
  then committed the other writer's line as this writer's change. Nothing
  moves now until the commit is completed or the pull undone, and undoing
  it gives back the index as it was.
- **A commit's header was taken as any bytes.** A `parent` line there gave
  every client's Git history a parent the ref did not have (a merge on a
  ref of one line, or a parent nobody had), and an empty one made the ref
  impossible to export. Both sides hold it to an author line first and no
  `tree`, `parent` or NUL in the header.
- **A link to 5,000 bytes, to a NUL or to nothing, was taken**, and no
  client could sync the ref, or push the fix, again. **An empty file
  could not be fetched by itself**, so a sync of a ref holding one failed
  for everyone.
- **`merge_cst.py` called merges clean that were not.** A unit put after
  one with no line end of its own ran into it (`# note` and `b = 2` became
  one comment); a list one side removed went with the items the other put
  in it. A clean result now has to read back as the units merged. Of the
  reviewer's 1,600 random merges, 128 broke a property before and 8 do now,
  all of them a unit moved between sections; 16,000 units put in at one
  place take 0.3 s where they took 16.
- **`.gitattributes` macros were not read**, so the server merged by union
  a path Git gives a driver. **The server's union merge had no bound**: one
  push of 200,000 reordered lines held it for seconds and the watchdog
  restarted it; and a dozen union pushes at once had half refused.
- **A merge driver that never returned went on after `NV_TIMEOUT` stopped
  the sync**, and wrote into the workspace without its lock. One killed by
  a signal had its half-written result taken as the conflict; one that
  exited 0 and left markers had them committed. A file name with a newline
  broke the notes of what a sync left unsettled, and a push went through
  with the markers on disk.
- **`git fetch` left `log origin/<ref>` unable to name the commits it
  brought**, and after a push never heard back left origin behind the tip.
  `nv restore` over an edit a push had recorded did not say where it was
  kept. A union push sent again was not told what was merged; `after` took
  `0x1` and an empty value.
- **`nv git` beside Git**: `merge origin/dev` made another commit than Git
  ("Merge remote-tracking branch"); annotated tags with a blank message or
  runs of empty lines were other objects; `pull` on a branch that follows
  nothing merged anyway; `checkout <branch>` of a branch only origin has
  was taken for a path; the empty tree was unknown; and revisions nv does
  not look for (`HEAD@{0}`, `HEAD^@`, `:/text`, `origin`) were answered with
  Git's error for a name that is nothing, not refused (case 48).

Not fixed, and in `TODO.md`: the rest of what the Git reviewer found of
output and exit codes, a failed `merge` that leaves a staged file deleted
where Git writes it back, a ref
whose first commit has no rules taking the rules a union push states, ref
names Git cannot hold, and the reviewer's timings: on 5,000 files and 43
commits, a full `nv git log` takes 16 times Git's, `ls-tree -r` 8 times
and a diff of two revisions 4 times (`status`, `add`, `commit` and `fetch`
are at parity or ahead).

The same four were given the build with those fixes, told what each
changed, and asked to break them (about 15,000 more steps and 12,000
requests). Every finding of the first pass held but those in `TODO.md`.
What the second pass found, fixed the same way:

- **What was added at a stopped pull to a file a later commit of the
  writer's also changed was lost** under that commit's version, and a
  catching-up after a push that unstaged a file lost what was staged of it
  and not on disk. Others added at a stop go on the last commit; what is
  unstaged is kept as a state, and named. A completion killed in its first
  milliseconds left the workspace naming a commit never written, which no
  command could open: it is stored before it is named. A branch left
  behind by such a kill is taken along; staging a completion spent is no
  reason to refuse a pull.
- **A link inside a directory set whole got past the check of a commit's
  own changes**, and the ref was again one nobody could sync: the server
  checks the links of a directory handed over, or their contents when they
  come, and a client opens such a directory for its links.
- **Headers Git's `fsck` refuses** (no committer, a date or zone that is not
  one, two authors, no email, no end) were taken, and a Git that checks
  what it is given refused the export. A server takes, and a client takes
  from one, only what `fsck` would.
- **A macro set on one line and unset by a later one still expanded**:
  attributes are filled as Git fills them, the line of highest priority
  first, each once. **The union merge was bounded by file and not by
  push**: sixteen files of 248 KiB held the server for 2.4 s; a push's
  merging is now bounded as a whole.
- **`merge_cst.py` called clean a unit run into the next under the same
  name** (`a = 1` and `@d` read as `a = 1@d`, and `f` lost its decorator),
  and Lean units with no line end between them: the read-back compares
  text, and Lean units that run together are a conflict. **A driver killed
  inside a shell** (an exit above 128) and **one that started a process in
  a session of its own** are stopped and give no result, as Git has it.
- **`nv git`**: tag messages given in several `-m`, or with lines of `#`,
  made other tags than Git's, and a tag of a tree said it tagged a commit;
  merging a revision that is no branch's name made another commit ("Merge
  commit"); `checkout -b b origin/b` followed nothing, and pull was then
  refused; an amend refused in a stopped merge staged the markers first;
  `tags/<t>` and `remotes/<r>/<b>` were not read; and a tree or a file named
  where a commit is meant read as a damaged store (case 49).

A third pass, given the build with those fixes (about 13,500 steps, 700
kills and 12,000 requests), found every second-pass fix holding but the
items `TODO.md` lists, and these, fixed the same way:

- **An undo at a stopped pull, killed while it wrote files, left the
  workspace half undone**, still at the stop: going on from there with
  Git's verbs (add, commit, push) took the other writer's committed lines
  off the ref, 17 times in 27; and an undo run again after a later kill
  refused, leaving the stop's index on the commit gone back to. An undo now
  notes where it goes, from where, and from which commit the branch is to
  be taken back, before the first file is written; while the note is
  there, nothing records, commits or pushes, and the undo run again
  finishes the work from what was recorded, not from the half-written
  files (as an arrival cut short is finished). A file edited between the
  kill and that second run, so that it is neither what the undo went from
  nor what it goes to, is recorded before it is written over, and the state
  that holds it is the one named as kept.
- **A driver went on after nv was stopped** by SIGTERM, SIGINT or SIGHUP
  (as `timeout(1)`, a supervisor or a Ctrl-C stops it), and wrote into the
  workspace without its lock: what nv started is stopped first, then nv
  ends as the signal would have ended it.
- **The server took a link's content sent by itself** (`PUT
  /objects/<id>`) after a directory holding that link had been handed over
  without it, and the ref was again one nobody could sync; **dates past a
  64-bit `time_t`** got past the check of headers. **`nv commit` and `nv
  git commit` wrote a name or an address as the environment gave it**
  (`A <b>`, a line end), which the server then refused, so the writer's own
  commit could not be pushed: both are cleaned as Git cleans them.
- **`merge_cst.py` read a unit whose own text names it (a list item, a
  heading, a function's name) edited on one side and taken out on the
  other as taken out and added**, and brought it back; two different edits
  of one list item were both kept. Both are conflicts. Only a list item
  that holds a place (`TBD`, `TODO`, `none yet`, `n/a`, `...`, `empty` and a
  few more, alone, in brackets or emphasis or not: `(none yet)`, `*(empty)*`;
  a bare `None`, `todo` or `empty` among other items is an item like them)
  may be put in place of by both sides, each with its own items; any other
  item replaced differently by the two, or taken out by one and replaced by
  the other, is a conflict. An item with a list of its own below it holds
  no place. On 800 random merges, 183 are conflicts where 162 were before
  the third pass.
- **`nv git`**: a tag and a branch of one name were the branch, where Git
  takes the tag (and says the name is ambiguous); merges of `tags/<t>`,
  `refs/tags/<t>` and `remotes/origin/<b>` were "Merge commit"; `merge` of a
  revision nv does not look for answered with Git's error, not a refusal;
  `branch -d` deleted a branch merged to HEAD and not to the branch it
  follows, which Git refuses (and refused one merged to that branch and not
  to HEAD, which Git deletes); `switch` went over a file staged as new and
  gone from disk that the branch gone to has; and `show` of a file by its
  id read it as a damaged commit (case 50).

A fourth pass (about 11,000 steps, 600 kills and 10,000 requests) found
the third pass's fixes holding, and these, fixed the same way:

- **The note of a link whose content had not come refused that content
  as any file's**: one request handing over a directory with a link to the
  empty content made every empty file unpushable to that repository; and
  the content brought by adopting another repository's directory got past
  it, and the ref was again one nobody could sync. Nothing is noted now: a
  push that sets a directory whole walks it for its links, wherever their
  content came from, and holds each to what a link may be.
- **An identity variable set to nothing was taken as not set**, where Git
  refuses an empty name and writes an empty address; **a date Git refuses
  was taken** (`0`, `-5`: a commit with a negative date pushed to a Git
  origin failed `git fsck` there), and a zone out of range was kept. Of a
  date, nv reads only what it knows Git to read the same way (see the fifth
  pass below), and refuses with 125 a form it does not read.
- **An undo finished after a kill wrote over an edit made in between and
  named as kept a state without it**: the edit is recorded first.
- **`merge_cst.py` compared list items by likeness**, which was slow on
  long items (a list both sides rewrote, 41 KB: 62 s) and wrong below its
  threshold (`- yes` taken out on one side and made `- no` on the other
  came back). Only an item that holds a place is filled by both.
- **`nv git`**: a tag of the name of a branch only origin has was taken for
  that branch (`checkout` is refused, as it would leave HEAD on no branch,
  and `switch` says a branch is expected); `merge -m ''` committed an empty
  message where Git stops; `rev-parse --abbrev-ref HEAD` gave a name that
  finds something else; and `switch` removed a file taken out of the index
  and kept on disk, which Git refuses (case 51).

A fifth pass (about 12,000 steps, 200 kills and 7,000 requests) found the
fourth pass's fixes holding, and these, fixed the same way:

- **A `git commit -a` refused for who made it, or when, had staged every
  file first**, and the next commit of other files published them: lines
  nobody committed reached the ref twice in ten runs. Who makes a commit is
  settled before anything is staged.
- **Dates**: one before 1970 was written negative and pushed, and a Git
  origin's `fsck` refused it; forms Git reads otherwise were taken and
  written otherwise (`+01:00` after seconds, `-0000`); and forms nv does not
  read answered with Git's error instead of a refusal. A date is taken only
  as seconds of nine or ten digits before 2100 (`@` before them, or none),
  with a zone of under 24 hours and 60 minutes, `+hh:mm` or `+hhmm`, or
  none, or one out of range (this machine's, as Git has it, except after
  `@`, where it is not read); or ISO 8601 to the second, from 1970 to 2099,
  with `Z`, such a zone, or none. Seconds too few or a year out of range are
  refused as Git refuses them (128); RFC 2822, fractions of a second and
  every other form are not read (125). On 600 random environments, every
  one nv takes gives Git's commit, and the rest are refused.
- **Files of the tree were written in place**: killed, a restore or an undo
  left a file half written (a build saw empty files), and an undo finished
  after such a kill took the half file for an edit and named it as kept. A
  file is made under `.nv/writing`, in a directory of each thread's own,
  and renamed into place; a kill leaves nothing in the tree. (The sixth
  pass found the first way of it, a name beside the file, too long for a
  name of 245 bytes, left in the tree by a kill and then committed, and
  written over an untracked file of that name.) Outside a workspace, in a
  checkout to a new directory before its `.nv` exists, a short name beside
  the file is used, made only where nothing is. A checkout of 20,000 files
  takes the same time as before, within what this container varies
  (5.0–5.8 s for each way, alternating runs). The state an undo records is
  written into its note, so that a run after another kill goes on from it.
- **`merge_cst.py` took items that only begin or end like a placeholder
  for one** (`TODO: fix the auth bug`, `(urgent) rotate the keys (today)`),
  and an edit was lost: what holds a place is one of a few words, alone.
- **The server took a directory of 2^60 files in 3 KB** (shared
  directories), which no client could finish writing: a directory handed
  over may hold 4,194,304 files at most, counted with those handed over
  before, and so may all a push sets whole (the sixth pass set one such
  directory 64 times in one push). A directory handed over before files
  were counted is counted when it is first built on, and taken to hold
  links. **A push that set a large directory walked all of it each time,
  for its links and its files**: the walk now goes only where a link is
  below, and not again into a directory found whole and sound. Setting a
  directory of 2,021 trees, each holding a link, takes 1.1 s the first time
  on the local runtime, where every repository shares one process and
  waits; set again, 0.03 s.
- **`nv git`**: `merge -m x -m y` kept only `x`, and a merge's message was
  not cleaned; a tag without a message of an annotated tag named the commit
  under it; `--abbrev-ref` gave `origin` and `refs/tags/y` for branches of
  those names; `checkout -b` in a merge that stopped was refused, where Git
  makes the branch (or refuses while a file is unmerged); and `merge -m ''`
  that would only move the branch forward is refused, where Git moves the
  files and not the branch (case 51).

A sixth pass (about 10,000 steps, 300 kills and 5,000 requests) found the
fifth pass's fixes holding but the way files were written, and these,
fixed the same way: the file bound per push and for directories counted
before (above); an adopt that asked the repository once for each
directory it held (1,011 trees: 11.9 s, now 7.4 s); `git push origin <b>`
where `b` also names a tag or a remote's branch, which Git refuses and nv
pushed as a new branch; `checkout -b` in a merge with a file unmerged,
which Git does unless told `-q`; ISO dates Git takes at the edges of its
years, which nv refused as Git refusing them (now 125); and `- ...`, not
taken for a placeholder (case 51).

### The seventh pass

The reviewers were given the build with what the model below found
fixed, and were told of each fix. What they found:

- **A sync killed once it had written its files, and finished by the
  next, took what it had written for the writer's edit** (a regression
  of the fix for files written after a kill): a line added next to the
  ref's change became a conflict with nothing, an edit to a file left
  with both versions put markers within markers and, settled, a line of
  the other writer's reached the ref twice, and a driver whose output
  differs between runs had its merge twice. An arrival now notes each
  file as it writes it; finished, a file as it wrote it is done, and one
  written since is the writer's, on top of what arrived. Only a file it
  had not written yet is recorded as the writer's and worked out again.
- **A file the ref changed, removed after a killed sync, wedged the
  workspace for good**: worked out again, it could not be merged as
  text, and everything that could have moved the workspace was refused
  while the sync was cut short. A removal, a directory or a link written
  since stands as the writer's change on top of what arrived.
- **One lying answer to `locate`, after a push not heard back from,
  wedged the workspace**: it was saved as where the workspace stood. An
  answer is now held to the ref's own log, and not taken otherwise.
- **A push not heard back from that the server had put on a newer tip
  made the next push a conflict with itself**: a push after one not
  heard back from, and not found as it was sent, catches up first.
- **The server's bound on files was per push**, so pushes of 160 bytes
  each set a large directory under one more name; and trees the
  sixth-pass server counted wrongly kept that count. What a ref holds
  set whole is bounded as one directory is, and counts are made again.
- `nv git`: a pull settled by taking the other writer's version could
  not be gone on from (`git add` staged nothing, and `rebase
  --continue` refused it as not added); `git push origin origin/dev`
  beside origin's `dev` was refused, where Git takes a match under
  heads before one under remotes; and `git push -q` toward a server of
  nv's was not quiet.

Left as they were then, and fixed since: a settling that comes to the
other writer's version kept the workspace's commit, empty, where Git
drops it (mizchi/newvcs#4); under `NV_PAUSE_AT=child-started` (a test's
hold of two seconds) a driver ran to its end past the time limit, the
hold coming before the child was known to the stop (#8; it now comes
after); and a push after one not heard back from caught up and wrote
files without saying so first (#7; it now says so before it writes).

### The eighth pass

The reviewers were given the build with the seventh pass fixed. Every
reproduction of the seventh pass held. What they found:

- **A sync killed once it had written its files, and finished by the
  next, left the index at what the files were before it**, so `git
  status` and `git diff` showed changes nobody made, and `git commit -a`
  published a commit that changed nothing. Killed with the workspace
  saved where it went and the index not yet, it did the same for every
  file it wrote. Finished either way, the index now has what the arrival
  noted it wrote (a file left with both versions as the commit has it),
  and each such file is read once more by the next look.
- **A sync killed after a driver's merge was written, and finished with
  another driver, merged the commit again with the new one**: the file
  stayed as written and the commit disagreed with it, so markers on disk
  were no longer held as unsettled and a push sent a merge that was never
  on disk, or a clean merge was said to hold both versions. A file of the
  commit's own the arrival wrote, and nobody touched since, is now the
  merge: with markers, still to be settled; without, what the commit has.
- **At a pull with `--rebase` that stopped, a file settled to the other
  writer's version was taken as added**: `git commit -m` with nothing
  added ended the stop, where Git refuses (the file is unmerged until it
  is added). The files a pull held out are now unmerged to `nv git`, as
  at Git's rebase stopped there: `git status` shows them `UU`, a commit
  before they are added is refused with Git's words, and `git commit -a`,
  refused before, adds them as Git's does. Settled to the other writer's
  version and added, the commit is completed under the message given; it
  kept its own before.
- **The server**: with the ref's log agreeing, a lying answer to
  `locate` naming the workspace's newest commit, which no push had sent,
  was taken. While a push is not heard back from, a commit of the
  workspace's own named by `locate` must be at or below the last that
  push carried. And a workspace a lying server told a false place stayed
  there with the server honest again, with nothing to say what to do:
  the refusals now say that `nv remote` again makes it ask anew.

Fixed since (filed as mizchi/newvcs#4 and #5): a settling that leaves
the workspace's commit with nothing in it now drops the commit, as Git's
`rebase --continue` does (`nv commit` given no message does the same),
and `git commit -m` there has nothing to commit; and no push goes ahead
while a pull is stopped, whatever the held files hold. While it is
stopped, `git diff` is refused as it is during a merge with conflicts:
Git shows a combined diff there, which nv does not speak.

Fixed since (mizchi/newvcs#13): `nv git status` with many untracked
files took a snapshot of every one of them, reading and hashing each, to
print one line for their directory. It now asks the snapshot about the
tracked files only, and finds what is untracked as Git does: it lists
directories and reads no file, goes into a directory only where something
tracked is below it, and stops looking in an untracked one at its first
file the rules do not leave out. Measured on a 4-core Linux VM, medians of
15 runs, the old binary and the new one on the same files:

| | before | after | Git |
| --- | ---: | ---: | ---: |
| one tracked file and 30,000 untracked ones in one directory | 100.4 ms, 20 MB | 10.9 ms, 12 MB | 2.3 ms, 12 MB |
| 17,000 tracked files in 1,000 directories, one edited, one new, 3,000 untracked in `target/` | 149.0 ms, 34 MB | 28.8 ms, 12 MB | 21.1 ms, 12 MB |

(The reviewer's 0.9 s and 320 MB for the first were on their machine, under
load; both binaries were measured here.) The `nv git status` row of the
Linux tuning table above is from before this change. Both are also from
before `nv git status` stopped copying and hashing every tracked path
three times (see "Fixed since, of `nv git` and of rules"), and were not
measured again.

Fixed since (mizchi/newvcs#12): `switch`, `reset --hard` and `merge` of
`nv git` killed half-way left some files of the other commit, the branch
where it was, and nothing to say so: a commit would have taken those files
for edits. Each now works out the whole move first (every file and what it
was and becomes, the commit the workspace goes to, Git's state in `.nv`,
the branch), notes it in `.nv/git-moving`, and then makes it with the same
code that finishes it. The next `nv git` command that writes finishes a
move it finds noted, leaving a file changed in between as it is, on top of
where the move went; one that only looks says it is looking at half a move;
`nv snapshot` and `nv commit` refuse until it is finished. The note costs
nothing that shows: a switch there and back of 52 files of 17,000 took
106.6 ms before and 103.9 ms after, one of 30,000 new files 2.22 s before
and 1.94 s after (the same 4-core VM, medians, the old binary and the new
one on the same trees).

Fixed since (mizchi/newvcs#10): a file taken out of Git with `git rm
--cached` and then left out by a rule was kept in every commit nv published
beside Git, and its removal stayed staged. Its removal is now published with
the rest, as `git commit` publishes it, and the file stays on disk. Only a
file the rules leave out is taken: one they do not would be found on disk and
published again, so its removal stays the user's to commit. `git commit
--only` takes a file named to it from the disk, so such a commit is made in
an index of its own read from the commit Git is on, with nv's paths added and
those removals taken out; Git's index is then brought up to it for those
paths alone. No Git command is added to an ordinary publishing: the
removals are read from the list of staged paths already asked for. On a
4-core Linux VM, publishing one recorded file of 17,000 beside Git took
154.1 ms before and 154.0 ms after (medians of 20, the old binary and the
new one on two copies of the same tree).

Fixed since (mizchi/newvcs#21): `nv git mv` looked at what a link at the
destination leads to, where Git looks at the link. A file moved onto an
untracked link to a directory went through the link into that directory,
written beyond a link and recorded as moved under it; one moved onto a link
that leads nowhere replaced the link. Both are refused now, as Git refuses
them ("destination exists"), and nothing is touched. A file staged or
committed and then matched by a new ignore rule (mizchi/newvcs#22) was not
dropped by `commit -a` in any way tried: a rule for the file or for its
directory, in `.gitignore` above or beside it or in `info/exclude`, the file
edited, untouched or removed, the command run from a subdirectory. Case 55
keeps all of these.

Fixed since (mizchi/newvcs#20): a workspace reset to an older commit
(`nv git reset --hard HEAD~1`, a switch back) and then restored to a state
it had recorded before stayed on the older commit, with the state's files as
its own changes: a file of a commit the reset took away came back as a file
this workspace added, and when someone had removed it from the ref since, the
next sync kept it and the next push added it back. The workspace now goes
back to standing where the state stood, on the commit the reset took away
(the ref's, or its own), with what the state had on top of it uncommitted on
top of it; the edit and the removal then meet at the sync, which refuses as
it refuses any edit of a removed file. Beside Git the workspace stands where
Git is, and the restore is what it was. Restoring the state `before-sync`
kept by its id (mizchi/newvcs#18) and a sync over a file renamed and not
committed (mizchi/newvcs#19), both listed as not fixed since the ninth
round, were found refused with nothing written: a test keeps both.

Fixed since (mizchi/newvcs#23): a write through a second hard link to a
tracked file is reported, by a watcher or a hook, under the name it was
written through, and the file's own name was not looked at: a command with
`--recorded` took the file as unchanged, and a restore could write over the
edit. A look at a file now notes whether it has another name; the files
that do are kept in `.nv/linked`, and a command that trusts reported writes
looks at each of them besides what was reported. A file found with another
name that the list did not have makes that command look at everything once,
since which of the workspace's files that name is cannot be asked of the
index. On a 4-core Linux VM, in a workspace of 100,000 files with none
linked, `snapshot --recorded` of one reported file took 2.8 to 2.9 ms
(medians of 60) before and after, and `status` 130 to 139 ms before and 134
to 147 after (medians of 20 to 30, four rounds each, with the order of the
two binaries swapped; the fastest runs 108 to 119 and 111 to 117 ms): the
same within what the machine varies by.

Fixed since (mizchi/newvcs#24): a file rewritten in a workspace while
`nv fork` copied it, and given back its size and its time, could go unseen
in the fork: the fork's files all changed, to the file system, when they
were copied, so the index that came with them vouched for the new bytes as
the old. The fork now looks at the original's tracked files once more after
the copy, a stat each and nothing read, and does not take the index's word
in the copy for any file that changed in the original since the look that
began the fork. On a 4-core Linux VM, forking a workspace of 17,000 files
on tmpfs took 168 and 179 ms before and 169 and 177 ms after (medians of 20,
two rounds); the look added is what `snapshot --tracked` costs there, 9 ms.
(On ext4, which has no clones, the same forks took anything from 0.2 to 2.9
s whichever binary ran.)

Fixed since (mizchi/newvcs#35): on a file system without clones, a fork of
a workspace that has its store inside it (`nv git init`, `nv git clone`,
`nv adopt`) copied the store byte for byte. On Linux the store's logs
(`objects.seg`, `git.map`, `roots.map`) and their indexes are now cloned
where the file system clones, and are otherwise the same files under a
second name: a hard link, which an append-only file allows. Each store
then takes in what the other appended, as two workspaces on one store do,
under the one lock the file itself is. The refs are copied, so a branch
stays each workspace's own; the indexes are replaced whole when they are
rewritten, so each store comes to have its own. Either workspace can be
removed and the other stands. The store's ready copies of files and trees
are carried only where carrying them is a clone, and are made again when
next needed. Where a link cannot be made (another file system, a store
that is someone else's), the logs are copied as before. On a 4-core Linux
VM, ext4, a workspace of oxc (17,540 files, 149 MB) with 300 commits in a
store of 162 MB inside it, of which 136 MB are ready copies (five forks
each, into new directories):

| | Before | After |
| --- | --- | --- |
| `nv fork` | 745 to 1,137 ms | 444 to 693 ms |
| Disk a fork takes | 313 MB | 151 MB, the files |

What is left is the files themselves, which ext4 can only copy. (Forking
into a directory just removed takes 3 to 6 s there with either binary:
the disk, not nv.) What it costs: the fork and the workspace it came from
have those logs in common for good, so something that writes into one in
place, or `chmod -R` on one workspace, reaches the other, as it does for
two workspaces on one store.

Fixed since (mizchi/newvcs#34): rewriting many files was three times as
slow as Git, and none of it was the writing. Before a switch, the check for
untracked files in the way read and decoded every directory on the way to
every path again (three quarters of the instructions of a switch); every
name of every directory read was folded as Unicode folds it to see whether
it was `.git` or `.nv`, though nearly all names are ASCII; ids were written
in hex one `format!` a byte; each file written asked after its directories,
the store's directory for it and nv's own directory of files being
written, and opened the store's ready copy twice, once to check it and once
to copy it; `nv git checkout -- <paths>` looked over the whole tree twice;
`nv git log` decoded, and checked, every changed path of every commit to
print a subject line; and `nv export` asked Git about every object, which
for an object Git does not have takes it 88 system calls. Now a directory
is read once in a command and asked after once in a move (forgotten when a
link is written or a file removed), an ASCII name is compared as it stands,
the ready copy is read, checked and copied from as it stands open, a log
reads a commit's parents and message and stops, and a repository whose
objects are all loose files is asked nothing. On a 4-core Linux VM (Xeon,
2.1 GHz), tmpfs, Git 2.43, three runs each:

| | Before | After | Git |
| --- | --- | --- | --- |
| Switch between two commits that differ in all of 30,000 files (600 directories, 630 bytes each) | 2,930 to 3,120 ms | 790 to 900 ms | 430 to 550 ms one way, 830 to 1,000 the other |
| System calls of that switch | 1,064,000 | 439,000 | 368,000 |
| `log --format=%s` of those two commits | 224 to 258 ms | 8.2 to 8.6 ms | 2.8 to 3.7 ms |
| `checkout -- .` over 10,000 changed files of 100,000 | 1,670 to 1,740 ms | 580 to 610 ms | 325 to 345 ms |
| `nv export` of 300 commits of oxc into a new bare repository (24,707 objects) | 9.6 s | 2.8 s | |

What is left: a switch looks over the whole tree once, as `status` does,
asks about each file it is to write three times before the first is
written, and writes them one after another on one thread; going back reads
each changed file to know what it is, which Git, discarding it, need not.
A commit never checked out before is slower the first time (1.8 to 2.3 s
for the 30,000 files, where it was 3.9 to 4.3), since each file's ready
copy is made in the store before it is copied. An export into
a repository that has packs still asks Git about each object, and writes
loose objects, one file each. The store's first whole checkout of 100,000
files takes 3.4 s there where `git worktree add` takes 1.1 to 1.2, and the
next one 1.1: on a file system without clones each file of the first is
written twice, into the tree the store keeps and from there into the
workspace, and that tree is 400 MB of tmpfs for 61 MB of files.

Fixed since (mizchi/newvcs#36), of large files: a delta saw only the last
megabyte of the version it was made against (zstd, at the level used here
and given a dictionary, reads no more of it), so a file of more than a
megabyte or two with a byte changed near its start was stored whole again;
recording one held four copies of it in memory; and every command that
opened a store read into memory all of its segment that the index did not
yet cover, which for a store with one large file was the file. A version
of 512 KB or more is now matched against over long distances and used
where it lies, not copied (a smaller one is compressed against as before,
to the same bytes); a large object that is stored as it is, is written
from where it lies, one that does not compress is found out from a sample
of it, and one of more than 8 MB is not kept in memory once written;
opening a store reads what each record says of itself and steps over the
rest. Found on the way: a file that begins with the four bytes a zstd
dictionary begins with could not have its next version recorded at all
("Allocation error"), since zstd read it as a dictionary. On a 4-core Linux
VM, tmpfs, a file of 1.5 GB of random bytes:

| | Before | After |
| --- | --- | --- |
| Recording it (`nv snapshot`) | 6.8 s, 6.1 GB at most | 3.1 s, 3.1 GB |
| Recording it with one byte changed | 12.8 s, 6.2 GB, 1,610 MB more in the store | 7.4 s, 3.2 GB, 2.7 MB more |
| `nv status` afterwards | 2.0 s, 3.1 GB | 13 MB, at once |
| `nv commit` of it | 2.6 s, 1.5 GB | 1.8 s, 1.5 GB |

What is left: a file of 4 GiB or more is refused, since a record says how
long its object is in four bytes; a version of more than 2 GiB is beyond
what a delta can reach back; a file is read whole to be recorded, and held
whole to be written, so memory is still a multiple of the largest file;
and nothing fetches a large file only when it is opened.

Fixed since (mizchi/newvcs#37), of filters: with no Git beside a workspace,
a file at a path `.gitattributes` puts under a filter (`*.bin filter=lfs`)
was published as it was on disk, where Git publishes what the filter makes
of it; exported to Git, the file itself stood where a pointer belongs.
Running filters was decided against: a process for each file, on the path
that is to cost what changed, and LFS wants a Git remote's configuration.
Such a file is now refused where it would be published: `nv commit` names
it and the filter and commits nothing; `nv git add` and `nv git commit -a`
refuse as what `nv git` does not speak, with nothing staged. The attribute
is read as `merge` is, through macros and the nearer file first, and
answers as `git check-attr filter` does for the lines of the test. What a
commit made before this published, `nv export` writes as the commit has
it: it cannot tell a file from what a filter made of one. A commit of
1,000 changed files of 10,000 (4-core Linux VM, tmpfs): 41–53 ms before
and 40–52 ms after where no attributes file says `filter`, 40–49 ms before
and 41–60 ms after where one does (about 5 µs a changed path, for reading
the rules again for each).

Fixed since, of `nv git` with no Git beside it (what `TODO.md` kept of the
thirteenth round; cases 63 to 67, and 18):

- **A switch goes by the index, as Git's does.** Where the index already
  had what the branch gone to has, nv refused ("local changes would be
  overwritten") or wrote the branch's file over the one on disk. The file
  is now left as it is and nothing of it stays staged. A tracked file
  gone from the disk is no longer in the way of writing it, and one that
  HEAD and the branch both have stays gone.
- **A name that is two things is refused as Git refuses it**: a revision
  that is also a file's name, given without `--` to `show` and `reset`;
  a branch made from a name a tag has too, the current branch's included
  (`branch <new> <start>` is now spoken). `log <rev> --` and `show <rev>
  --` take the bare `--`; the second printed nothing.
- **The empty tree is known by its id** in `rev-parse`, `ls-tree`, `show`
  and `diff`, not in `cat-file` alone.
- **What is said**: a merge names files as they are, without quoting; a
  message given to a merge that only moves the branch is said to be
  ignored; nothing to commit is found before an empty message is; `switch
  -c` with nothing to start from names no files; `status` and a commit
  that finds nothing tell paths from where they are run, and the
  directory itself is `./`; a path given twice to `rm` is removed once;
  `add` with nothing given says so on its errors; a tag with an empty
  message has no blank line for it.

Fixed since, of a push with nothing to push: from a workspace with no
commit of its own, to a ref the server did not have, `nv push` sent
nothing, left the ref not existing, and said `0 file contents sent; nothing
else came from the ref`, as after any push. It says now that no commit was
made in the workspace and that the ref does not exist until the first
commit pushed makes it. Nothing else of the push changed.

Fixed since, of names (what `TODO.md` kept of the twelfth and thirteenth
rounds; cases 68 and 69):

- **A ref has a name Git can hold.** A ref is exported to Git under its
  name, and the server took names no Git branch has: `.a`, `a..b`,
  `main.lock`, `-x`, `HEAD`, a name ending in a dot. It took `a/` and
  `a//b` for `a` and `a/b`, so that one ref had several addresses. And it
  took `a` beside `a/b`, and `main` beside `Main`, which no Git on any
  file system holds together. All of these are refused now, by the server
  where a ref is named and by `nv remote` before anything is sent; a new
  ref is compared with the refs the repository has, folded as file names
  are. A deployed server that already holds a ref under such a name no
  longer answers for it: look at its refs before deploying this.
- **A rules file that is a link is not read.** nv followed a `.gitignore`
  or `.gitattributes` that was a symbolic link, and took its rules from
  wherever it led, outside the workspace too; Git reads neither (since
  2.32). So nv left out files Git adds, converted line endings Git leaves,
  and merged by union where Git stops. The files are now opened without
  following a link, in a working tree and in a tree alike, and a link
  there is tracked as the link it is. Rules outside the tree
  (`.nv/exclude`, `.git/info/exclude`, the user's own) are read as before.
- **A link at `.gitmodules` is in no tree**, under any name a file system
  takes for it (`.GITMODULES`, `GITMOD~1`, with what HFS+ ignores or NTFS
  drops). Git reads that file from wherever a link leads, so it adds no
  such link and checks none out. The server refuses a commit or a tree
  with one, a client refuses one from a server, and `nv git add` refuses
  it with Git's words and Git's exit code.
- **A file whose name no tree may have is refused before it is recorded.**
  A file named `git~1`, `.GIT` below the top, anything under a directory
  `.Nv`, or a path over 1,024 bytes was taken by `nv snapshot` into a
  commit that nothing could decode again: every later command stopped at
  it, and removing the file did not help. The snapshot (and so `commit`,
  the watcher and the hook) now refuses, names the file, and says the
  ways out: rename it, remove it, or leave it out with a line in
  `.gitignore` or `.nv/exclude`. To `nv git status` it is a file that is
  not tracked, and `nv git add` refuses it, as Git does. Nothing nv
  writes as a commit is written unless it can be read (`Commit::store`).
  A workspace that an older nv left stuck this way is not repaired.

Fixed since, of `nv git` and of rules (the same list; cases 70 to 85):

- **A hint names a command that works.** `add` of an ignored path told
  the user to run `git config set advice.addIgnoredFile false`, which nv
  refused and Git 2.43 does not have; `branch -` added a hint Git 2.43
  does not give. Both are as Git 2.43 says them now, `advice.<name>` can
  be set, and `advice.addIgnoredFile` set to false leaves the hint out
  (case 89, which compares only whether a hint is given: a later Git, as
  on the macOS runner, words them otherwise and gives more).
- **`nv git status` no longer copies and hashes every tracked path three
  times.** What it lists as untracked was found with three sets of every
  tracked path, each path copied into them and hashed with SipHash, each
  of a file's directories hashed again for every file in it, and a copy
  made of every name a directory listed. The sets now borrow the paths
  from the index, hash them as a look at the tree does (`PathHasher`), and
  a file's directories stop at the first one already there. On 17,000
  files in 850 directories with no Git beside the workspace (a 4-core
  Linux VM, under other load): 123.5 million instructions to 73.9 million
  (callgrind; Git takes 37.4 million), 32.0 ms to 27.4 ms (Git 21.3 to
  23.9). Still behind Git there: what is left is a stat of each tracked
  file and a listing of each directory, as Git does, at about twice
  Git's cost per file.
- **A branch deleted and made again follows nothing.** nv kept what a
  branch followed under its name, so `branch -D main; switch -c main`
  made a branch that pushed to origin's `main`, where Git's new branch
  has no upstream and its push is refused.
- **A pull that clashes names the fetched commit by its id** in the
  markers it leaves, as Git's does (`>>>>>>> origin/main` before).
- **Line endings asked for by way of a macro are given.** `[attr]win
  text eol=crlf` and `*.bat win` stored and wrote such a file as it was,
  where Git stores LF and writes CRLF: macros were read for `merge`
  alone. The rules of line endings are now filled as Git fills
  attributes: each once, by the line of highest priority that names it,
  a macro saying what it stands for in its turn. With that, a macro
  taken off by a nearer line (`keep.bat -win`) says nothing, and a value
  that means nothing (`eol=bogus`) is still the last word on `eol`,
  where nv went on to the line below. `text=input` is read. Measured
  with the binary from before on a 4-core Linux VM, tmpfs, 20,000 files
  under `* text=auto` with a rules file in each of 200 directories
  (medians, two rounds): writing all 20,000 back 495 and 499 ms before,
  521 and 496 after; a snapshot of 1,000 changed files 41.8 and 43.4
  against 40.7 and 44.6; `snapshot --recorded` of one file 1.52 and 1.56
  against 1.50 and 1.56.
- A limit that is not a number is refused (see "How long nv waits").
- A merge whose driver is killed fails as Git's does, with exit 2 and
  nothing of it left (128 before; case 73).
- A commit that finds nothing to commit, on a branch gone apart from the
  one it follows, says so without the advice to pull, which Git keeps for
  `status` (case 74).
- Small things the twelfth round found said differently (case 75):
  before the first commit, `reset HEAD -- <path>` takes the path out of
  the index, where it was refused as an unknown revision; `commit -a`
  that finds nothing says so of the index as the commit would have had
  it; `ls-tree <rev> .` at the top lists the top; a commit that changed
  nothing, shown with `--pretty=format:`, ends without a newline.
- **A file the index has and the directory does not** (case 76): `mv` of
  it, or of a directory with one in it, is refused as Git refuses it
  ("bad source"), where nv renamed the directory and took the entry along
  to a name with no file; `rm` of one, and `rm --cached` of one whose
  staged content is in neither the file nor the last commit, go ahead as
  Git's do, since no file is there to lose anything from. One difference
  is kept on purpose: `switch` to a branch that has a file where an
  ignored, untracked one stands is refused, where Git writes over the
  ignored file without a word. nv writes over nothing it does not track.
- **A rename is written as Git writes it** (case 77). What the two paths
  share is said once around what differs, and the shared start and end
  may meet in one slash, so that a directory taken out is `d1/{s => }/b`
  (`d1/{s/b => b}` before); a name Git quotes is written whole, each side
  quoted for itself, in `--stat` and in the summary of a commit; a change
  of mode is said before the similarity; a binary file whose bytes are as
  they were (its mode changed, or it moved) is `Bin` with no byte counts;
  and the list after a `reset` has its paths as they are, unquoted, as
  Git's has.
- **Which files are one file that moved is decided as Git decides it**
  (case 78; it changes `status`, `diff`, `show` and the summary of a
  commit). nv scored every removed file against every added one and took
  the best pairs first. Git goes in three steps, and nv now takes the
  same: the same bytes first, by the same name where there is a choice (a
  link and a file with nothing in it move this way, and were never paired
  before); then two files of one name, where one file on each side bears
  it and three quarters of the one is in the other; then the most alike,
  of the four removed files most like each added one, and no more than a
  million pairs. The score is Git's to the number: a span of a file is
  known by Git's hash of it, so that two spans Git takes for one are one
  here. A random tester with Git beside it (`tools/rename-tester.sh`; 2
  to 21 files moved, edited, copied and removed at random; `status`,
  `diff --cached --name-status`, `--stat` and `show` compared) found no
  difference in 700 runs, where the
  binary from before differed in 12 of the first 60 and in 31 of 61 with
  families of similar files. Scoring is also what took the time: a span
  was kept as its bytes, and cut again for every pair. On a 4-core Linux
  VM, tmpfs, 400 files of 200 lines moved to another directory with 40
  lines of each changed (160,000 pairs; medians of 7, two rounds),
  `nv git status` took 10.1 and 9.9 s before and 356 and 353 ms after,
  `diff --cached --stat` 10.0 and 9.9 s before and 362 and 365 ms after;
  Git 2.43 takes 345 and 344 ms for the one, 373 and 373 for the other.
- `add` of a file in a directory the rules leave out names the directory
  in its refusal, as Git does (the file before).
- **A branch made from one of origin's follows that branch, whatever its
  own name** (case 79): `checkout -b mine origin/feature`, `switch -c`
  and `branch mine origin/feature` (which was refused). `status` says how
  far the two are apart, `pull` merges `origin/feature`, `branch -d` asks
  whether that branch has the commits, and `push` with nothing named is
  refused, as Git's default refuses it where the names differ. What a
  branch follows is one line in `.nv/git-upstream`: its name, and after a
  tab the name of origin's where that is another. A line an older nv
  wrote is read as before.
- **A name that is origin's branch and a file here is not guessed at**
  (the same case): `checkout docs` is refused as Git refuses it, where nv
  took it for the path and said nothing; `checkout docs --` makes the
  branch (it was refused as files of another commit).
- A revision nv does not look for (`origin`, `HEAD@{1}`, `:/text`,
  `HEAD^2`) is refused as that revision, whatever command it was given
  to: `merge origin` was refused as `git rev-parse origin`, a command
  nobody had run.
- **A merge refused over what is staged writes back a file staged as new
  and then removed** (case 80), as Git does by setting the state aside
  and putting it back. Nothing else is touched: a file staged as changed
  and removed stays removed, in Git too.
- **A driver and the attribute that names it are found where Git finds
  them** (case 81). nv read `.git/config`, the user's file and the
  `.gitattributes` of the tree, and nothing else: a driver defined in a
  file the user's configuration includes, or by `GIT_CONFIG_COUNT`, was
  no driver, and a path given `merge=<name>` by the user's attributes
  file or by `.git/info/attributes` was merged as text, where Git ran the
  driver. All of Git's configuration that nv reads comes through the same
  lookup, so the same holds of `user.name`, an alias, `core.autocrlf`,
  `core.excludesFile` and `core.hooksPath`; and `nv git config <key>`
  prints what the user's configuration says where the workspace says
  nothing, as `git config` does (it printed nothing and exited 1). A file
  that includes itself is read once; Git stops with an error there.
  The lookup is one more variable of the environment asked for and the
  real path of each file: on 20,000 files (4-core Linux VM, tmpfs, medians
  of 15 in two rounds, the two binaries in turn) `nv status` took 29 and
  32 ms before and 30 and 31 after, `snapshot --recorded` of one file 5.6
  and 5.2 ms before and 5.1 and 4.9 after, starting Python included.
- **A file staged after one's own commit stays staged when that commit
  is pushed.** The catching-up that follows a push unstages what was
  staged of a path the ref changed, since a commit of the staged copy
  would take the ref's change out again. It counted the workspace's own
  commit, now on the ref, as the ref's change: `git commit -am one`, an
  edit, `git add`, `git push` left the file unstaged, with a line saying
  the ref had changed it. What the workspace published is taken out
  before the staged paths are looked at, as it already was before the
  files are merged; a path someone else changed is in the way as before.
- **A name of forty hex digits is the object of that id** (case 82),
  whatever branch was given the same name: Git ignores the ref there and
  warns, and nv took the branch, so `rev-parse`, `log` and `diff` of a
  commit's id answered for another commit once a branch was named as it.
  A branch named as the start of an id is still the branch, with Git's
  warning; and a name that is two things is warned of once in a command,
  not once for each time the command looked it up (`diff` said it thrice).
- **A file the user's configuration includes under a condition is read
  where the condition holds** (case 84): `includeIf "gitdir:~/work/"`,
  which is how one person commits under one name at work and another at
  home, `gitdir/i:` and `onbranch:`. Without it a commit made in a
  workspace with no Git beside it was signed with the name set for
  everywhere. The patterns are matched as Git matches them (`gix-glob`,
  already here): `~/` is the home, `**/` is put before a pattern that
  starts nowhere, `**` after one that ends in a slash. For a workspace
  with no Git beside it the place is where its `.git` would be.
- **`reset --hard` looks at the files once.** It asked three times what
  state every file was in, and twice more what differed from the commit,
  before it wrote anything: five walks of the tree. One look is now made
  and handed to each (`merge --abort` the same). On the tree of 5,000
  files and 43 commits above (4-core Linux VM, tmpfs, Git 2.43, medians
  of 15 in two rounds, the three in turn, each reset followed by the one
  back): to a commit 20 back, 2,000 files written, Git 40.5 and 44.6 ms,
  nv 111.7 and 109.9 before and 82.7 and 85.1 after; with nothing to
  write, Git 34.5 and 31.1, nv 45.9 and 45.5 before and 19.2 and 19.4
  after. `switch` over the same 2,000 files made one walk already and is
  as it was (70.7 and 78.4 before, 76.7 and 72.1 after; Git 56.6 and
  53.5). What is left of the reset is in the writing: each file is made
  beside and renamed into place, with three questions to the file system
  around it, where Git writes over the file; and a file written a moment
  ago is read, since its time says nothing yet.
- **Line endings asked for outside the tree are read beside Git.** A
  rule for `text` or `eol` in `.git/info/attributes` or in the user's
  attributes file was not read: Git wrote such a file with CRLF and
  stored it with LF, `nv status` listed it as changed and went on
  listing it, and nv's record of a commit held other bytes than the
  commit. Both files are read now where Git shares the directory, Git's
  own before the tree's and the user's after, with a macro known across
  the three. It costs one more lookup in Git's configuration for each
  command that asks about a line ending, 30 µs on a 4-core Linux VM:
  beside Git on 20,000 files (tmpfs, 300 runs each, the two binaries in
  turn), `snapshot --recorded` says 1.10 ms before and after at the
  median, and takes 3.33 and 3.35 ms with the start of the process.
- **A line of `ls-tree` is written where it goes.** Each line was made
  by `format!` around a hex string of its own and then copied, after the
  directory's names had been copied to be put in Git's order and each
  path copied once more: five allocations a line, a third of the
  command. A line is written digit by digit into the piece that is
  printed, and a directory's names are ordered where they were read. On
  20,000 files in 1,400 directories (4-core Linux VM, tmpfs, Git 2.43,
  no Git beside nv, medians of 25 in two rounds, the output compared
  byte for byte with the binary before): `ls-tree -r HEAD` 27.9 and 30.4
  ms before, 22.4 and 20.4 after, Git 11. What is left is reading the
  1,400 directories, each hashed and each of its names checked and put
  in a map (half of the command), and the look for each blob's Git id
  (an eighth).
- **Markers are as long as `conflict-marker-size` says** (case 85). The
  attribute was not read: `nv git merge` wrote markers of seven where Git
  writes the length asked for, a driver was told 7, and a file showing an
  example of a sync's markers could not be committed or pushed at all.
  Read as Git reads it (a value that is no whole number above zero
  means seven; `3x` is 3 to Git 2.43 and seven to a newer Git, and nv
  does as the newer), where markers are written and wherever they are
  looked for. A file with no line that could be a
  marker of any length is not asked about, so its attributes are not
  read: a commit of 5,000 changed files of 200 lines (4-core Linux VM,
  tmpfs, medians of 8 against the binary before, in turn) takes 155 ms
  before and 154 after as `nv git commit`, 247 and 225 as `nv commit`.
- **A commit waits for the step a killed commit left committing.** Beside
  Git, the commit is made by a step that outlives the command, so that a
  kill does not leave a commit made and an index that has not heard of
  it. The next `nv commit` asked whether a Git was running before it
  waited for that step, and so could find the ref locked by the Git its
  own step was running: refused ("another Git is running"), and Git a
  commit ahead of nv once the step was done, until the next command took
  it in. A step that lives is waited for first, as long as a lock is; a
  lock of Git's with no step alive is refused at once, as before. Seen
  once on macOS in CI, after a hundred killed commits (the test had not
  kept what the refused commit said); made to happen with a hook that
  holds the step, which is the test.
- **A killed checkout of a whole tree says what it is.** A whole checkout
  is one clone of the store's copy of the tree, made straight into the
  new directory: killed on the way, it left some or all of the files and
  nothing of nv's, and on Linux the `cp` that makes the clone went on
  after the kill. The clone is made in a directory of the process's own
  beside the target (`.<name>.nv-checkout-<pid>`, which says what it is
  before anything is cloned into it), with a note of the checkout in it,
  and put in the target's place whole; `cp` ends with the command that
  started it. A kill leaves no directory, an empty one, or one the next
  checkout refuses as a checkout that was stopped, and what it left
  beside the target is removed by the next checkout made there: what a
  checkout puts in such a directory, where the directory says it is one.
  A directory that only has the name is somebody's, and stays. (The
  directory that says it is a checkout that was stopped is finished by
  the next checkout of that commit: see below.) A checkout
  of 19,600 files of a tree the store has (4-core Linux VM, tmpfs,
  medians of 15 against the binary before, in turn, two rounds): 184.5
  and 180.3 ms before, 175.1 and 186.0 after (measured before the clone
  was made inside a directory of its own, which added four calls to the
  file system).
- **Asking whether a watcher lives is not being one.** A command asked
  by taking the watcher's own lock for a moment, so two commands asking
  at the same instant could each take the other for a watcher: one that
  was gone was then not started again, a command waited two seconds for
  an answer nobody was there to give and then looked at every file, and
  `nv watch --stop` sent its signal to whatever process had the number
  in `watch.pid`. That number outlives a watcher that was killed, and a
  restart of the machine: a watcher run by hand (`nv watch <dir>`) left
  it there through its first look at every file, and stopping it then
  signalled the process that had the number (the test: a `sleep` was
  ended). Commands ask with a lock they can hold together, a watcher
  that starts removes the number before anything else, and one that
  finds the lock held tries again for 300 ms before it says the
  workspace is watched. The instant is short: eight threads asking in a
  loop got 13,890 wrong answers of 32,000, and eight writers at once
  making 320 snapshots of reported writes in a workspace with no watcher
  got none before or after (0.50–0.62 s before, 0.53–0.67 after, two
  runs each, 4-core Linux VM, tmpfs).
- **A pager left open does not hold the workspace.** A command that only
  looks writes what it found after it has let go of the workspace (see
  "How long nv waits"): found while measuring `ls-tree`, by two listings
  compared through pipes that waited on each other for a minute. Keeping
  what is said costs nothing that shows (19,600 files in 1,400
  directories, 301 commits, 4-core Linux VM, tmpfs, medians of 31 against
  the binary before, in turn, two rounds): `nv git status` 36.0 and 37.2
  ms before, 35.7 and 36.4 after; `nv status` 36.6 and 36.7, 35.4 and
  36.6; `nv git diff` 13.9 and 13.8, 14.0 and 13.8; `nv git rev-parse
  HEAD` 2.0 and 2.3, 2.0 and 2.2; `snapshot --recorded` after one write,
  which keeps nothing, 2.44 and 2.61, 2.50 and 2.65. A whole `nv git log`
  read through a pipe went from 9.4 and 9.5 ms to 5.8 and 6.0: it was
  written a line at a time.
- **Found by a review of the pull request these came in with**, each
  made to happen in a test first:
  - *A file left to settle is one until the markers it was given are
    gone.* Every command after a sync asked the attributes again how
    long a path's markers are. A `.gitattributes` that came with the
    same sync, or was edited since, gave another length: the file with
    both versions was then settled to every command without an edit, and
    was committed and pushed. The length is noted with the file
    (`.nv/conflicts-markers`), and in the sync's own note of what it
    wrote, for the sync that finishes one that was killed.
  - *A marker at the end of a CRLF line is a marker.* Under `eol=crlf`,
    `nv commit` read the file where the index vouched for it, found
    `<<<<<<< yours` followed by a CR, and took the line for text.
  - *What could not be written is a failure.* With what is said going
    through one place, a write that failed was no longer looked at:
    `nv git log > /dev/full` ended with 0 where it had ended in a panic.
    See "How long nv waits". And what is said past 16 MB no longer
    holds the workspace while it is written.
  - *A checkout removes only the file it asked the file system with.*
    The file a killed checkout left in an empty directory
    (`.nv-case-probe-<pid>`) was removed by its name: one of that name
    that held something went with it, and one beyond a link was removed
    before the link was refused. It is removed where it is empty, and
    the link is refused before the directory is looked into.
  - *The user's attributes file, named from the top of the working
    tree.* `core.attributesFile` (and `core.excludesFile`) with a name
    that does not say where it starts was read from where the command
    was started, and not found from anywhere but the top: Git reads it
    from the top.
  - *The way on from a publish that stopped is one the workspace has.*
    It named `nv checkpoint` for every workspace; where no conditions
    are declared that command has nothing to run, and where they are
    declared and what passes them is not committed (`[commit] each` is
    not set) it commits nothing: there the way on is `nv commit`.
  - *What a killed checkout left beside its target is removed for what
    it is, not for its name.* A directory named as a checkout names its
    own (`.<name>.nv-checkout-<pid>`, of a process that is gone) was
    removed with everything in it, whoever had made it.
  - *A file listed as left to settle has the length of its markers at
    every moment.* When one of two such files was settled, the lengths
    were written without it before the list was: a kill between the two
    left it listed with no length, and its markers, put back, were then
    looked for at the length the rules give now. The lengths are written
    for the files listed until now and those to be listed, then the
    list, then the lengths of the listed alone (`NV_DIE_AT` between).
  - *The way on from a publish that stopped, where the file that
    declares the conditions is the path that stopped it.* What `nv.toml`
    says in the workspace is not what it says once it is as the ref has
    it (gone there, it declares nothing, and `nv checkpoint` has nothing
    to run): the way named is `nv commit`.
  - *The copy of a tree does not start for a command that is gone.* On
    Linux the `cp` a checkout runs asks to be killed with the command
    that started it; a command killed before `cp` had asked was not
    there to be told of. `cp` now looks, once it has asked, whether that
    command is still its parent, and does not start otherwise. (No test
    makes a kill fall between a fork and the two calls after it; the
    kills of the checkout tests fall where they fall.)
  What is said still costs nothing that shows (the tree and history of
  the lines above, made again; 4-core Linux VM, tmpfs, medians of 61
  against the binary before, in turn, three rounds, read through a
  pipe): `nv git ls-tree -r HEAD` 14.3, 15.4 and 14.8 ms before, 15.1,
  14.5 and 14.0 after; `nv git log` 5.8, 6.0 and 5.5, then 5.8, 5.7 and
  5.6; `nv git rev-parse HEAD` 1.9, 2.1 and 2.0, then 2.0, 2.0 and 2.2.
  A `nv git diff` of a change of 20 MB, which goes through the file
  (medians of 9, two rounds; the file on ext4): 138.6 and 140.0 ms
  before, 144.0 and 143.8 after.
- **What Git says first, where more than one thing is wrong** (case 83).
  A `--diff-filter` with a letter Git has no kind of change for is Git's
  error and exit 129, for `diff`, `log` and `show`, whatever else the
  command names (it was refused as not spoken, exit 125, or answered as a
  name that is nothing, 128). And a `merge` or `pull` that would only
  move the branch forward prints `Updating <from>..<to>` before it finds
  an edited or untracked file in the way, as Git does.
- **What a refusal says is Git's words** (case 86, the twelfth round's
  wording). A name that is no revision and no file is followed by Git's
  two lines on `--`, by every command that says so; named before `--`,
  it is `bad revision` (`log`, `show`, `diff`), and the start of a branch
  is `not a valid object name`. `show <rev>:<path>` of a file the work
  tree has and the commit has not says it exists on disk; `mv` of what is
  not there at all is a `bad source`. A path above the top of the tree is
  Git's refusal, exit 128, naming the top, where it was refused as not
  spoken (exit 125) by `add` and `rm`, read as a range by `log`, and
  taken without a word by `diff -- ../x`, which printed nothing and
  exited 0.
- **What a killed command was writing in `.nv` is removed too.** A file
  that says where the workspace stands was written beside itself, under a
  name of its process (`.workspace.tmp<pid>`, `index.tmp<pid>`), and
  renamed; a kill between the two left one for every kill (the twelfth
  round saw two, and the eleventh two `.git-publishing.tmp*`; three kills
  of `nv snapshot` left three). The first such write of the next command
  lists `.nv` once and removes those of processes that are gone. Writing
  them under `.nv/writing`, as the files of the tree are, was tried first
  and dropped: making and clearing a directory there for every command
  cost `snapshot --recorded` 8 to 15% on 2,000 files; the listing costs
  1.5% (2,007 µs to 2,037 µs at best of eight runs of 300 snapshots with
  nothing reported, this 4-core Linux VM).
- **What a killed command was writing is removed.** A file is made under
  `.nv/writing`, in a directory named for the process and thread, and
  renamed into place; a kill left it there and nothing took it away. The
  first write of the next command removes the directories of processes
  that are gone. A checkout of part of a tree into a new directory,
  killed before the directory was a workspace, left its `.nv-<pid>-<n>`
  beside the file it was making (in 27 of 35 kills that landed on the
  way, of 3,000 files), and the next checkout said only that the
  directory was not empty. The directory's `.nv` is made before its
  first file now, with a note of the checkout in it: a file being made
  is under `.nv/writing` there too, and a directory left half made says
  what it is (and is finished by the next checkout of that commit: the
  next item). And a checkout of a whole tree, killed
  while the store's copy of that tree was built, left the half-built
  copy in the store (`trees/<id>.tmp<pid>`) for good, one for every kill
  (30 after 30 kills): the next tree built removes those whose process
  is gone. And the empty file a checkout asks the file system about
  names with (`.nv-case-probe-<pid>`), left in the new directory by a
  kill, made the next checkout refuse the directory as not empty: it is
  removed, once its process is gone, and the checkout goes on.
- **A checkout that was stopped is finished by the next checkout of that
  commit.** A directory a killed checkout left was refused as that by
  the next one, and had to be removed by hand. The note in it names the
  commit; a checkout of that commit into it looks at everything that is
  there before it writes anything, links not followed, and what is there
  has to be what the commit has there: the same bytes (as the line
  endings asked for write them), the same mode, a link to the same
  place. A file that is not, or one the commit does not have, is named,
  and nothing is written: nv writes over no file it cannot give back,
  and the files of a checkout that never became a workspace are recorded
  nowhere. Otherwise what is missing is written, what is there stays as
  it is, and the directory is a workspace. A checkout of another commit
  into it is refused, and says which commit it is of. While a checkout
  makes a directory it holds it, as a command holds a workspace: a
  second checkout of it waits, and then finds a workspace and refuses.
  What the directory is, is asked once it is held, by both: of two
  checkouts that found it empty, the second, where the first was killed
  with files written, finishes what is there (the same commit) or
  refuses (another), and does not write its files over them as it did
  when the look before the wait was believed (a reviewer of the pull
  request, as the next three). The directory becomes a workspace last,
  with its index written: killed between the two it was a workspace
  with no index, to which nothing it tracked had changed and every file
  was new; it is a checkout that was stopped until then. The note a
  kill after that leaves is removed by the first snapshot. The files
  that were there are counted as files: a link to another repository is
  a directory and none of them. And what a whole checkout makes beside
  its target is named for the target only while that leaves the name
  room (200 bytes) and is text, and for a hash of its name otherwise: a
  directory with a name of 250 bytes could not be checked out into, nor,
  through `workspace::checkout`, one with a name of 200 bytes that are
  not UTF-8 (written out as text they are 600). A command is not given
  such a name: an argument that is not UTF-8 is refused as that, exit 2
  (125 for `nv git`), where it was a panic.
  Made to happen at each place a kill leaves something (`NV_DIE_AT`:
  the note written, the files written, the index written, the workspace
  said, a whole tree put in place), and
  in the random kills of the two tests before it: every directory a
  kill left with something in it is finished and is then the tree.
  Holding the directory costs a checkout nothing that shows (19,600
  files of 30 lines in 1,400 directories, 4-core Linux VM, tmpfs,
  medians of 15 against the binary before, in turn, two rounds): a
  whole checkout 174.0 and 173.6 ms before, 174.7 and 171.1 after; one
  directory of 1,400 files 12.0 and 12.2 ms before, 12.1 and 12.4
  after. Finishing a whole checkout of those files that was stopped
  with all of them there, each read and compared, takes 111 to 116 ms
  (five runs); one of the directory with 28 of its files there, 11 to
  13 ms (three). Measured again with what the review changed, the same
  tree made again on that VM on a slower day, against the same binary
  before (medians of 15, in turn, two rounds, twice): a whole checkout
  198.7, 230.3, 205.8 and 205.0 ms before, 203.7, 205.7, 206.5 and
  192.4 after; the directory 16.3, 16.2, 14.7 and 16.3 ms before, 16.5,
  16.4, 13.9 and 15.8 after; finishing the whole one 131 to 157 ms
  (five), the directory's 13 to 17 ms (three). A trusting snapshot,
  which now also takes away a note a killed checkout left (medians of
  101, three rounds): 3.02, 2.96 and 2.94 ms before, 2.58, 2.51 and
  2.68 after.
- **Rules of what is left out that nothing was noted of are a reason to
  look once.** The rules that are not files of the tree (`.nv/exclude`,
  Git's `info/exclude`) are noted when a snapshot is taken, and a
  trusting look (`--recorded`) that finds them changed looks at
  everything. In a workspace with no such note (one made before they
  were noted) nothing said they had changed, and the first trusting
  snapshot noted them as it found them: a file a rule had kept out, and
  that no rule keeps out any more, was not seen until something walked.
  No note is now a reason to look at everything, once. A workspace says
  when it is made that no snapshot was taken in it yet, so in one made
  by this version the first trusting look is at what was reported, as
  before: nothing was kept out there that a report was spent on.
  A trusting snapshot of one reported file among 19,600 (4-core Linux
  VM, tmpfs, process start included, medians of 101 against the binary
  before, in turn, three rounds): 2.68, 2.85 and 3.29 ms before, 2.49,
  2.60 and 3.07 after; the first one after a checkout 3.26 ms before and
  2.82 after (once each). With the note taken away, the one that looks
  at everything took 69.4 ms, and the next 3.2.
- **What an undo of a catching-up wrote over has a name, `before-undo`.**
  An undo (`nv restore <dir> before-sync`, `git rebase --abort`)
  records what is on disk before it writes over it, and said under
  which id. Killed once it was done and before it said so (after a kill
  of its own, finished by the next run), the id was in `nv log` and
  nowhere else, and the undo run again said the workspace "has
  committed since it last caught up". The state is named `before-undo`
  before the undo is done (and the name is taken away by an undo that
  kept nothing, so that it never names an earlier one's), and an undo
  run where the workspace already stands where it stood before the
  catching-up says that, and names the state: `nv restore <dir>
  before-undo` goes back to it. A writer cannot give that name with
  `nv mark`, in any case (a file system that folds case takes
  `BEFORE-UNDO` for the same file); one given before this version is
  written over by the next undo that keeps something. A review of the
  pull request found two ways the name could say what was not so: an
  undo of a clean catching-up, killed once it had moved the workspace
  back and run again, compared what it went from with where the
  workspace stood after the kill, and named the ref's tip as kept; it
  compares with where the workspace stood when the undo began, as the
  note says. And an undo that could not take an earlier undo's name
  away went on to say it was done; it stops there now, to be run again.
- **A checkpoint's message and what ran on it are told apart.** A
  commit the runner made says in its message what passed on its files;
  put on top of other commits by a sync or a rebuild, its files are
  others, and `nv pending` listed it as "checkpoint: unit passed
  (conditions not run on it)". It says now that nothing ran on it as it
  is, and that what its message says passed on it before it was moved.
- **Waiting is not settled while writes come.** With a writer that never
  stopped, `nv pending --wait` said "settled", and that
  `.nv/checks/runner.log` would say why the conditions were not run,
  which it did not: a watcher that had not caught up was taken for none,
  and a runner started for one state was taken to have answered for the
  next. Now a watcher that has not said it caught up, or a head that
  moved since the runner was started, is writes still coming, and the
  wait goes on until its limit, a little short of the command's own, and
  says then that writes kept coming. A runner whose every run found the
  files changed under it (twenty rounds) says so in its log. And what is
  recorded has to have stood still for half a second (judged from when
  the workspace last said where it stands, so a workspace left alone
  waits for nothing more): a watcher may say it caught up between two
  writes of a writer that has not stopped, as CI on macOS showed, where
  events come in batches, and a writer with 50 ms between writes showed
  on Linux too.
- **`git pull --rebase` over an edit not committed is refused, as in
  Git.** It went ahead as `nv sync` does, and where the edit clashed with
  the ref, it said what to do in nv's verbs, and `git rebase --continue`
  there was not spoken; Git refuses such a pull ("You have unstaged
  changes"). It refuses now over any change to a tracked file, staged or
  not, read as `git status` reads it, with Git's lines and exit code. A
  pull that stopped, an undo of one or an arrival cut short is still
  finished or undone by the verbs it was before. The thirteenth round's
  second pass also saw a pull with a new file staged go ahead once, after
  a push whose answer was lost; that was not made again, and the refusal
  no longer depends on nv's note of what was staged.
- **`merge_cst.py` took a list item that is an everyday word for a
  placeholder** (`- None` among states, `- todo` among columns), and kept
  both sides' edits of it. Of the words that hold a place, those that are
  as often an item of their own (`none`, `todo`, `empty`, `na`, `-`,
  `wip`) hold one only alone in their list, or in brackets or emphasis
  (`(none)`, `_todo_`); among other items, bare, both sides changing one
  is a conflict, as for any item. `TBD`, `(none yet)`, `n/a` and `...`
  hold a place wherever they are.
- **A command a signal stops ends by that signal.** Once a child of
  nv's has run (a condition, a driver, a hook), a signal is acted on by
  a thread of its own, which stops the children and then ends nv by the
  signal. A command whose own work ended meanwhile, done or failed for
  being interrupted, ended first with its own code: a sync stopped by
  SIGHUP exited 2. It waits for that thread now, and ends by the signal
  (`NV_PAUSE_AT` takes several points between commas, which is how the
  test holds the two at once).
- **A date in a commit's header is read as Git's fsck reads it.** A
  header with two spaces before the date, or a tab, was refused on both
  sides, where Git takes it (it never writes one): fsck takes spaces and
  tabs before the date. A sign, another white space (VT, FF, CR) or a
  date padded with a zero after them (`0123`; the date `0` itself is
  taken) it calls a bad date, which both sides first took
  as well (a review of the pull request; Git 2.43's `fsck --strict`,
  asked of each). Both sides read it as Git does now, and `nv git log` shows such a commit as Git does (reads case 04).
  Git itself was then asked of the 3,000 headers of
  `tests/header-cases.txt` (`git hash-object -t commit`, which runs
  fsck's checks): 2,968 verdicts are the same, none taken by nv that Git
  refuses, and the 32 Git takes and nv refuses are all of one kind, kept
  on purpose: a second `committer` line, or a `tree` or `parent` line,
  after the committer (a `parent` line there once gave every client a
  parent the ref did not have). Before the change, 62 differed.
- **A command that only looks says that an undo or a sync was cut
  short.** `git status`, `diff`, `log` and the others that write nothing
  went on as if nothing were the matter, where `add` and `commit` refuse;
  now they say on stderr what was cut short and which command finishes
  it, and show what there is.
- **A command that finishes a sync that was cut short says so, and what
  that sync did.** `nv sync`, `nv push` and `git pull --rebase` finish an
  arrival a kill interrupted before they do anything else, and then said
  only what they did after it: "nothing else came from the ref", while
  files were written and the workspace's commits were put on the tip.
  What the finished arrival did is now counted with the rest, under
  "finished the sync that was cut short".
- **A push the server merged says whose commits it was merged with.**
  Where a path under `merge=union` was changed on the ref too, the server
  merges and the push lands; a sync that merges says that the commit's
  message was written before the commits it now sits on, and the push
  said only which path was merged. It now names those commits by their
  first lines. The commit is on the ref by then, so there is no writing
  its message again: what it left unsaid is for the next commit to say.
- **A restore that is refused says how to have the files all the same.**
  A state from before the workspace last caught up is not somewhere
  `restore` goes, and only `nv checkout` of it into a directory of its own
  gives its files back; the refusal now ends with that command, with the
  store and the state's id filled in.
- **An object is read and written without making a zstd context for
  it.** The reviewers' timings (a full `log` 16 times Git's, `fsck` 3.6
  times, a diff of two revisions 4 times) came down to one thing: the
  store made a compression context for each object it read or wrote and
  let it go again, and on Linux that is 15 µs each time, where taking a
  30-line file out of a context already made is 0.3 µs and putting one in
  1.3 µs. Each thread now keeps one of each kind and resets it between
  frames; one that worked on more than a megabyte is let go. Three
  smaller things with it: `fsck` and `nv verify` threw away what they had
  read after every object, and so read each chain of deltas from its
  start for every link of it (they now hold 32 MB at most); an object's
  kind and its bytes are one read, not two; `ls-tree` wrote each line by
  itself. Every object read is still hashed, a delta's base too: leaving
  the bases out took another fifth off the diff below, and "an object
  read from the store is hashed before it is used" is worth more.

  On a 4-core Linux VM, tmpfs, Git 2.43, no Git beside nv; medians of 15
  runs, the three taken in turn, in two rounds. The first tree is 5,000
  files of 30 lines in 50 directories and 42 commits that each change 100
  of them; the second 20,000 files in 200 directories, committed at once,
  and 40 commits of one file each.

  | 5,000 files, 43 commits | Git | nv before | nv after |
  | --- | ---: | ---: | ---: |
  | `log` | 3.5, 2.3 ms | 5.3, 3.7 ms | 4.2, 2.9 ms |
  | `ls-tree -r HEAD` | 4.8, 3.6 ms | 22.8, 17.0 ms | 11.8, 9.0 ms |
  | `show --stat HEAD` | 7.9, 6.6 ms | 22.9, 20.7 ms | 11.3, 9.2 ms |
  | `diff --stat HEAD~5 HEAD` | 21.6, 15.1 ms | 48.6, 36.7 ms | 14.2, 11.4 ms |
  | `diff HEAD~20 HEAD` (2,000 files) | 74.6, 54.4 ms | 139.4, 127.2 ms | 37.8, 28.8 ms |
  | `fsck` | 212, 206 ms | 1,025, 966 ms | 101, 93 ms |

  | 20,000 files, 41 commits | Git | nv before | nv after |
  | --- | ---: | ---: | ---: |
  | `log` | 2.3, 2.4 ms | 4.3, 4.6 ms | 3.6, 3.8 ms |
  | `ls-tree -r HEAD` | 9.3, 9.1 ms | 28.7, 25.1 ms | 24.3, 18.9 ms |
  | `show --stat HEAD` | 2.3, 1.9 ms | 3.5, 2.9 ms | 3.3, 2.7 ms |
  | `diff HEAD~20 HEAD` | 3.5, 3.6 ms | 6.0, 5.9 ms | 4.2, 4.4 ms |
  | `fsck` | 61, 57 ms | 65, 68 ms | 40, 41 ms |

  On the first tree, medians of 7, each in a copy of its own: `switch` to
  a branch 20 commits back and forth again 94 ms before and 67 after
  (Git 52), `reset --hard` over the same 113 and 80 (Git 43), and the
  first checkout of the 5,000 files from a store that has made none 240
  ms before and 83 after. With the 222 commits this checkout of newvcs
  has, three rounds: `nv import` 814 to 981 ms before and 762 to 911
  after, `nv verify` 909 to 1,118 and 276 to 289, the first `nv checkout`
  of its tree 62 to 91 and 48 to 57, publishing 53 snapshots of one file
  7 to 8 and 4 to 5; `snapshot --recorded` 5 ms both ways. What is still
  behind Git: `ls-tree -r`, at about twice, `reset --hard` at 1.9 times,
  `switch` at 1.3, and the 0.5 to 1 ms more that starting nv takes.
  Every other number in this README for an operation that reads or
  writes objects is older than this change, and was not measured again:
  oxc and the other repositories were not at hand.

Fixed since, of checkpoints (the first reviewer given them, fourteenth
round, each with a test that failed first in `tests/checks.rs`, or
`tests/agent.rs` for notes):

- **A file changed and put back during a run is no checkpoint.** The
  files at the end were the state the run began on, and the state was
  named `checkpoint-<name>`, and committed with `each`, though the
  conditions had seen something else. Reproduced with a hook, with the
  watcher and with nothing reporting.
- **Files that passed are committed though history below them was made
  again.** `nv rebuild` while a run was under way recorded the same files
  on the new commits; the runner, not finding its state among those since
  the last commit, committed nothing, and `nv pending --wait` said
  settled.
- **The conditions are not run twice at once.** `nv checkpoint` while the
  runner behind a write ran ran them beside it, and, the runner having
  committed the state first, exited 2 though everything had passed.
- **A second note at one state joins the first.** It took its place,
  where a second line for files committed under a note joined it.
- **`nv.toml` says what is wrong with it.** Unknown keys were read as
  nothing, so that `afetr` ran a condition before the one it waited for
  and `[commit] eahc` committed nothing; `run = ""` passed; `auto =
  "yes"` was false; `timeout = 1.5` was said to be "not a number".

Fixed since, of the server (what `TODO.md` kept of the same rounds):

- **A ref whose whole history is on the server answers for what was
  never there.** For a merge by union the server takes a path's entry at
  the push's base from the ref's history, and from the pusher where the
  history is silent: before the ref began, nobody else can say. A ref
  begun by a commit with no parent has nothing before it, and the server
  still believed the pusher: rules that were never on the ref made a
  list union, and a file that was not at the base was merged from what
  the push said it had been. Silence there is now absence, except below
  a directory set whole, whose files the history does not list.
- **A union file new on both sides was refused**, where Git merges it on
  nothing: 8 of 1,100 random union pushes of the thirteenth round's third
  pass. A random tester of two writers against a server (one to three
  commits a side, some pushes at once, a file of the same name now and
  then added by both) saw a push refused in 47 of 480 rounds, every one
  over such a file. The server now merges it on an empty base, where the ref's
  history says the path was not at the base (or is silent, before the ref
  began), with the bytes a sync makes. The tester again, with this and
  the move to `gix-merge` 0.24 (above): no push refused in 560 rounds,
  and each list merged from one commit a side `git merge-file --union`'s
  bytes, whichever side it takes first.
- **A ref's spellings are folded as the server folds names now.** The
  server keeps each ref's paths under their fold, to refuse a push that
  adds `a.` beside `a` or `Docs` beside `docs`. Names kept before the
  twelfth round's NTFS folding were kept under the older fold, and a name
  the newer one takes for them was looked up under a key nobody had. The
  table now says which fold wrote it, and a server whose fold is newer
  folds it again the first time it opens the repository, a thousand rows
  at a time into a table that then takes the old one's place (one read
  of a setting each time after). Two names of one ref that the newer fold
  takes for one were both on the ref already; one is kept, and pushes of
  the other spelling are refused from then on.
- **A push that starts a ref on history the server lacks says so.** A
  workspace that stands on commits imported from Git sends what it made
  since, and the ref begins on a commit the server was never given: by
  design, since a workspace with that history finds itself on the ref,
  and one without it is refused the clone. The push that starts such a
  ref now names the commit and says who can join.
- The two merges by union the thirteenth round saw the server refuse (a
  macro on a line ending in CRLF, `[attr]` again in a subdirectory) were
  tried again, with two writers against a server, and are made. Which
  change since made them so was not traced; each now has a test of how
  the rules are read, on both sides.

The checks are made of paths that changed, and a rules file costs one more
question of the file it was opened as. On a 4-core Linux VM, tmpfs, a tree
of 20,000 files in 2,000 directories with a `.gitignore` in each (medians
of 40, two rounds, before and after): `nv status` 41.2 and 42.7 ms against
41.7 and 43.1; `nv git status` 45.4 and 45.7 against 45.6 and 45.8;
`snapshot --recorded` of one file 1.45 and 1.50 against 1.42 and 1.54; a
snapshot that finds 1,000 changed files (medians of 10) 104 and 109 ms
against 105 and 110.

Fixed since (mizchi/newvcs#25): a file under an `eol` or `text` rule of
`.gitattributes` was recorded as the rule says Git stores it, and came back
from `mark` and `restore` as the rule says it is written: a file of LF lines
under `eol=crlf` came back with CRLF, and one of mixed line endings with
one kind. A snapshot now also keeps, for a file under such a rule that the
rule would not write back as it was, the bytes that were on disk, in the
store, named in `.nv/as-written` once they are there; `restore` writes
those bytes. Commits, and so Git's ids, are as before: what is published is
what Git stores. Only a file that changed and is under such a rule is read
again. On a 4-core Linux VM, `snapshot --recorded` of one reported file of
100,000 on tmpfs took 3.77 and 2.75 ms before and 3.64 and 2.99 ms after
(medians of 60, two rounds).

Fixed since (mizchi/newvcs#26): there was no second copy of a store, and
bytes cut from the end of its segment took the commits written last for
good. `nv mirror <store> <dir>` keeps one: the segment and the two maps
beside it (Git's ids, the roots of commits) only grow, so the copy is
brought up to date by appending what the store appended since, after
comparing the last 64 KiB the two have in common; the refs are copied
whole. A copy is never made shorter, nor of another store, and a copy cut
short by a kill is finished by the next run. `nv recover <store> <dir>`
puts back what the store lost: where the store is what the copy begins
with, as after a cut, the copy's own bytes are appended and every object
they bring is read and hashed; otherwise each object the store does not
have is read from the copy, hashed and stored. Git ids, roots, and refs
that the store lost or that name what it no longer had come back with
them. In a workspace of 100,000 files on tmpfs (a 13.5 MB segment), the
first copy took 13.9 ms and each one after a commit 2.5 ms (mean of 20;
a 4-core Linux VM).

Fixed since (mizchi/newvcs#9): on a file system that folds case, `git rm
way` and then `nv git add WAY` staged nothing, and status listed the file
twice as untracked: the file was still found under the name the last
commit had for it. Where Git's index no longer has that name, the file is
now taken under the spelling its directory lists, as Git with
`core.ignorecase` takes it; whether or not its content changed. `nv git mv
a.txt A.txt` no longer refuses the destination as existing. A directory
renamed only in case (`d` to `D`) was not, after all, recorded beside the
old spelling: nv keeps one path under the old name, as Git there does, in
its own commands and in `nv git`. These are checked on macOS (APFS) by a
job of GitHub Actions that runs the tests and the Git compatibility cases
there, beside real Git; case 56 has each of them.

Fixed since (mizchi/newvcs#39, #32, and what #38 came to):

- In nv's own Git commands, `restore --staged` of a file below a
  directory that had become a file left that file staged beside it, where
  Git's index holds a name as a file or as a directory and never both;
  and status listed `?? f/` for a directory standing where the index has
  the file `f`, where Git lists nothing. Case 57 has both. `reset --hard`
  still refuses where a file or directory nobody tracks stands in the
  place of a tracked one, which Git removes: nv removes only what it can
  give back, and says which file is in the way.
- There was no way to take a ref from a server without a commit of it:
  every writer had to import the same Git history first, and a ref
  started from a first commit made again (amended) could be synced by
  nobody who had the old one. `nv clone <url> <ref> [<dir>]` makes a
  workspace of a ref from its first commit, and `nv sync` in a workspace
  with no commit does the same. A workspace whose commits the ref's
  history never reaches is told so, with the command that takes the ref
  as it is. A ref started on history imported from Git still stands on a
  commit the server was never given: a clone of it is refused, saying so,
  and that import is the way in.
- A push that moves commits onto a newer tip was reported, once, to say
  it had caught up when it had not. A tester written for it (three
  writers on one ref, with nv alone and beside Git, pushes one at a time
  and two at once, an observer's log of the ref as the order of things)
  held every push that said it landed to its word: everything the ref
  had by then in its files, Git in step, and a sync straight after
  changing nothing. 14 seeds, about 540 pushes of which 291 pairs raced:
  none failed. Left as not reproduced.

Changed since (mizchi/newvcs#31): a merge commit among the commits to
push was refused, with a recipe that made all of them one commit by
hand. `nv push <dir> --flatten` sends each merge as the commit it is on
its first parent, which is what a commit says it changed: the same
message, the same files, and the commits after it on top. The ref stays
one line. The commits as they are sent are written to the store first,
so that a push killed before its answer is known for what it was when
the next one asks; beside Git, the line that was merged is kept under
`refs/nv/merged/<commit>` before anything is sent, since Git's branch
is brought along to the flattened commits and may be the last name that
held it. A test does it with and without Git beside, killed once.

Fixed since (mizchi/newvcs#17 and #6), with the same tester killing its
commands (`KILL=0.6 tools/many-writers.py`: six in ten commits, pushes
and syncs killed at a random moment in their first 80 ms, then every
writer driven by commit, push and sync until nothing is left, and every
line anyone wrote looked for on the ref):

- Beside Git, a sync killed once nv had arrived and before Git was
  brought along, followed by a commit made with Git, left a workspace in
  which every command of nv's failed: "blob … is not in the store". Both
  had moved; what nv had from the server is given to Git under a name
  (`nv-kept-…`), and writing it needs every version of a file the ref
  went through, where a sync had fetched the last. They are fetched
  first now, as `nv export` and the bringing along of Git already did.
- 42 seeds since, 22 with nv alone and 20 beside Git, 300 steps and 30
  to 70 kills each: no line lost, no workspace that could not be brought
  to the end. Where the eighth pass's tester saw writers whose lines
  never reached the ref, it had stopped following them; followed, each
  ends. A push killed after it was sent may land after the kill, so the
  tester asks the server where the ref stood before each command and
  after: a command that says it caught up stands at least where the ref
  was when it started, and a sync after it brings something only when
  the ref moved since.
- One error about a commit's header was seen once under load and never
  again. The one error a client has about a header is of a commit the
  server took and the client would not: the two sides each have the
  rule, in Rust and in TypeScript. They are held to one list now,
  `tests/header-cases.txt`: 3,000 headers that are nearly right, with
  the verdict on each, read by a test on each side. It found one
  difference: the server's check of the author and committer lines took
  a header with a NUL or a `tree` line where the client's did not, and
  was right only because another check ran beside it. It stands on its
  own now. Of 1,500 random identities and dates given to Git, the 305
  commits Git made all have headers both sides take.

Fixed since, of what a fifteenth round found running real Git in a twin
directory (cases 92 to 95, and a test beside Git):

- **A file staged with `git add` is tracked to `--tracked`.** Beside Git,
  `nv snapshot --tracked` left out a file Git's index had and nv's did
  not, and `nv restore . '~0'`, to the state just recorded, then removed
  it from the disk. `snapshot`, `mark` and `restore` given `--tracked`
  now look at what Git's index has staged, as `nv commit --tracked`
  already did and as `git commit -a` commits it; where `nv git` answers
  itself, at what it was told to add. Asking Git costs a process (3 to 6
  ms on 15,000 files, a quarter of the look); it is asked again only when
  its index file or its HEAD has changed since it last said nothing was
  staged, by the file system's word on the index file (which file, size,
  both times; one written in the last 20 ms is asked about). On a 4-core
  Linux VM, 15,000 files beside Git with nothing staged, medians of 80,
  two rounds, the binary from before and after built alike: `snapshot
  --tracked` 16.9 and 18.8 ms before, 16.0 and 17.8 after; with Git
  asked every time, in a noisier run, 24.0 before and 30.6 after. The
  same note spares `nv commit` beside Git the same process when nothing
  is staged (not measured). `nv since --tracked`
  does not ask: it only looks, and noting the paths would be a write.
- **A file the rules leave out, at a path the last commit has and the
  index let go of** (moved, `rm --cached`), was listed as untracked and
  committed by `add -A`, where Git ignores it. It is still a file on disk
  to whatever would write there: `reset --hard` leaves it, as before.
- **A merge of histories with nothing in common is refused for that
  first**, before what is staged is looked at, as Git refuses it; it had
  refused for the staged file and written back one staged as new and
  then removed.
- **A removal staged and carried to a commit without the file is no
  difference there.** A `git mv D x` carried to a branch without `D`
  kept the removal of `D` staged, and back on the branch that has `D`,
  `D` was written and left out of the index, so the next commit removed
  it.
- **A file moved on one side of a merge and removed, or moved
  elsewhere, on the other** was merged silently, the removal or one of
  the moves lost. Git stops with a conflict whose entries nv's index does
  not keep; nv refuses the merge as one it does not speak, with the
  repository as it was (see "Not done").

### What the model of stopping found

`formal/stop` is a model in TLA+ of syncing, stopping, completing and
undoing with a kill between any two steps, checked, and then run against
nv as the test: each command of a random walk of the model is run on nv,
killed where the model kills it (`NV_DIE_AT`), and what nv then shows is
compared with what the model says (its README has every difference and
which side changed). Where nv was wrong:

- A sync finished from its note after a kill took the workspace's own
  commits for the common point when the workspace had never pushed, and
  lost them; it now asks where the workspace stands first.
- Finished again after a second kill, a sync took its own merge for the
  writer's edit and merged it again, markers within markers; and a file
  edited after a kill that came before any markers were written was taken
  for one already settled, so the ref's change was not in it and
  `git commit -a` took it back. Files written since a kill are now
  recorded as the writer's first and the arrival worked out again.
- `git add` while a sync was cut short staged a file it was still to
  write; `nv git commit` (with or without `-a`) published a file holding
  a sync's markers; a sync and a push ran while an undo was cut short and
  forgot a file still to be settled. All refuse now.
- A sync stopped at a commit that merged cleanly because an edit not
  committed met the ref's change: settling would have put the edit into
  the commit. Only a commit's own changes stop a sync now.
- A push after one not heard back from took what it last heard for where
  it stood, sent the push again and could be killed before hearing once
  more; once it found the push landed, it forgot where it stood. It asks,
  and saves the answer, now. `git push` of nothing caught up with the ref.

And in the same weeks, from tests that failed under load: a merge driver
started as a command's time ran out was not stopped with it, and the
command went on after it was stopped; and beside Git, a file written
again in the second Git's index had recorded it in, with the same size,
was left out of `nv commit`, because nv's copy of Git's index was newer
than its records and Git took the file for unchanged.

### The fifteenth round, and a model of going back

Four reviewers who had not written the code: one at the server with its
address alone, one driving syncs between writers at random, one
recording at random against a model of the files of its own, one with
real Git in a twin directory. Beside them, `formal/loss`: a model in TLA+
of recording, committing, pushing, syncing, setting aside and going back,
with a kill inside each command that writes files, and three invariants:
no edit of anyone's is lost, nothing someone else pushed is undone without
`before-sync`, and nothing written is lost to what a command left half
done. Its README says what it holds, how far it was checked, and which of
nv's choices each counterexample needs. Each fix below has a test that
failed first.

Found by the model and the sync reviewer together:

- **A workspace whose own records reach the root went back past a sync.**
  The writer of a ref's first commit, or any workspace that recorded
  every state below one, could restore a state from before its last sync:
  its files on top of what came were a revert of the other writers' work
  that nobody asked for. Whether a state is the workspace's own to go back
  to now counts what it made, never what a sync brought, and reaching the
  root is not enough.
- **A setting aside killed half-way left the ref's files on the
  workspace's own commit.** `nv restore <dir> pushed` killed after the
  files were written left the head where it was; the next snapshot took
  the ref's files for a change of the workspace's. It is now one write:
  a note before the first file, the head and the index after the last.
- **A restore killed half-way was recorded as it stood.** The next
  snapshot took the half-written files for an edit of the old head, and a
  later restore over it undid someone else's work. A restore notes what
  it goes to before it writes (`.nv/restoring`); until the same restore
  is run again and finishes, nothing is recorded, and every command says
  how to finish it. An edit made in between is kept, as a state of its
  own, by the restore that finishes.

Found by the sync reviewer:

- **A stop after a push that never reached the server outlived its
  settling.** A push killed before it was sent, another writer's change to
  the same line, and a sync that stopped there: the commit the sync stopped
  at was not taken for one to complete, since a push not heard back from
  might have carried it, though the sync had made it again on top of the
  ref. `git commit -m` made a commit of its own, and the notes of the stop
  stayed, to name old commits in a later settling's trailer. Only a commit
  that push carried is held back now.
- **A push not heard back from left no way out where the ref had removed
  its file.** Push and sync advised setting the work aside, which was
  refused while the push might still land, and stayed refused. A push now
  sends the push not heard back from again, as it was, after the same
  position: the server answers one that landed with where it landed, and
  checks one that did not against everything since, which only grows. A
  refusal means it never lands, and the note goes; landed, it is found on
  the ref as before.

Found by the server reviewer:

- **Names HFS+ takes for one were two on a ref.** HFS+ leaves out of a
  name the characters Unicode ignores (U+200C to U+200F, U+202A to
  U+202E, U+206A to U+206F, U+FEFF), and `ı` folds to `i` after NFKC there;
  `.gıt` was a name a tree could have and macOS writes as `.git`. Both
  sides fold them out now (`manifest::fold_name`, `folded` in
  `server/src/commit.ts`, fold version 3, which a server applies to a
  ref's kept names the first time it opens it).
- **A rename only in case within one commit was refused** by the server's
  decoder, which took the removal and the addition for two spellings on
  one ref. A removal is not a spelling.
- **A content whose zstd frame carries a wrong checksum was taken.** The
  server's unpacker does not read a checksum; the client's does, and
  refused the content on every clone of the ref after it. A client never
  makes one (a content's name is its checksum), and the server now refuses
  a frame that says it has one.

Found by the reviewer recording at random:

- **A copy made with `cp -a` lost an edit** whose size and time had been
  put back (below, under "Not done").
- **`--recorded` trusted a watcher that could not be started.** One meant
  to run that would not start (a directory nv may not list) was taken for
  no watcher at all: every write was believed reported, after half a
  minute of waiting for it, and a mark named a state without an edit on
  disk. Such a watcher is not believed now, and the command walks; one
  that ends as it starts is not waited for.
- **A restore stopped half-way at a directory it could list and not go
  into** (mode 644): what came before it was written. Such a directory is
  found before the first file now, as one that cannot be listed is.
- **A checkout of part of a tree refused its commit's id**, where `base`
  named it. What `base` and `pushed` name is taken by id too.

What the round left as it is: commands that only look write caches and
notes in `.nv` (under "Not done").

### A machine that goes down

Everything above takes a process killed: whatever a finished system call
did is there afterwards. A machine that loses power, or a kernel that
panics, keeps less. On ext4 (`data=ordered`, delayed allocation) a rename
reaches the disk in the order it was made, but appended bytes go when
their blocks are given, possibly after a later rename; a file renamed to a
name that was free may come back empty. APFS without `F_FULLFSYNC`, or
POSIX at its weakest, orders nothing between files. A push is across the
network as well: the server may have taken it when the machine went down.

Two tools looked at this, and each found what the other had not:

- `formal/crash`: a model in TLA+ of one workspace, its store, its notes,
  two files of the user's and a server, under three file systems (`kill`,
  `ordered`, `weak`), with each of nv's choices one that can be left out.
  The kernel writes back one operation at a time, as the file system
  allows; a crash keeps what was written back. Its README has the
  results; leaving out any one choice breaks an invariant (except the
  copy of the workspace's file, which only the weak file system needs).
- `tools/crash-states.py`: the binary itself, a command at a time under
  `strace`, every state a crash could leave built from the trace under
  the same three models, and nv run on each: `status`, `verify`, `since`,
  `restore` to every state, `sync`, `snapshot`, `commit`.

What was found, each with a test that failed first:

- The line of the log saying a commit was the workspace's own was lost,
  and the workspace's file naming the commit was not: every state below
  it was refused as not the workspace's own.
- Zeros at the end of the segment or a map (a length that reached the disk
  and bytes that did not) were read as objects with the id 0, and
  `verify` failed for good. They are a torn end now, cut by the next
  append.
- A file a sync or a restore made new kept its name and lost its bytes,
  and the next command took the empty file for the writer's edit. Files a
  sync or a restore wrote are synced before the workspace says it is
  there; an arrival finished after a restart (its note carries the boot)
  records what is on disk aside and writes the files again.
- A mark, a restore's note and the note of where `before-sync` goes back
  to could name a snapshot the store lost. The store is durable before
  anything names what is in it.
- On the weak file system the workspace's file came back empty. It is
  written durably at a commit, push, sync and restore, with a copy
  (`.nv/workspace.kept`) read when it is empty. The copy is written
  before the workspace's file, whose directory's sync makes both names
  durable: written after, the copy could be older than a push the server
  took, and was read when a later snapshot left the file empty (found by
  the model at larger bounds).
- The index's log reached the disk and the workspace's file that named
  its snapshot did not: an edit the index vouched for was taken for
  unchanged. An index written in another boot of the machine is made the
  head's again, once, and `nv status` takes in a restart as other
  commands do.
- An arrival removed its note before the workspace's file was on the disk.

What nv does, in short: snapshots are not synced, so recording often costs
what it did; a commit, a push, a mark, a ref, a note and the files a
restore or a sync writes over are durable before anything names them.
After a crash, a workspace that names a state the store lost goes back to
the last commit kept, its files as they are, as changes not committed
(`nv status` says so). A push the server took is known to the workspace or
noted as not heard back from: the note is durable before the request is
sent, and the server is durable when it answers.

Checked on this VM: the model with nv's design holds on `ordered` (26,282
states) and `weak` (34,158) at three objects, one edit and two restores;
the explorer found nothing in 1,568 distinct states of 3,064 it built
(eight commands, three models, seed 8).

What it costs, on this VM (ext4 on a virtual disk, where one `fsync` takes
about 1.5 ms idle and 2.4 ms under load): a snapshot syncs nothing; a
commit makes 7 syncs, a restore 10 and one for each file it writes, a
mark 3. The store was synced three
times in a commit, nine syncs where three would do; a file nothing has
written to since this store synced it (its size and times the same) is not
synced again. The reference numbers of `commit`, `restore` and `mark` in
the table of costs (`AGENTS.md`) are from before this change, and each now
adds its syncs to them: on this VM about 10 ms to a commit and 15 to a
restore, more where a sync waits on a busy disk. That is what the user
chose over a workspace that a crash could leave naming what is not there.

## Why these choices

Measured on real histories before any of this was written (the tools are
`examples/chunk_probe.rs` and `examples/pack_probe.rs` in
[astscan](https://github.com/mizchi/astscan)):

- **Content-defined chunking loses to deltas on source code, five to one.**
  Over 2,000 playwright commits: chunks of about 1 KB store 22% of what
  whole files do, a delta against the previous version 4.4%. Cutting chunks
  at syntax-tree boundaries instead of by rolling hash made no difference
  (21.9% against 22.2%).
- **Cutting delta chains is nearly free.** Unbounded chains store 0.52% of
  the raw bytes, a full copy every 64 versions 0.62%, every 16 versions
  1.18%. A shared trained dictionary instead of deltas stores 14.9%.
- **Most commits cross directories.** In playwright 59% of commits touch
  more than one second-level directory (helix: 36%). So a checkout is a set
  of prefixes, not one subdirectory.

## How long nv waits

Nothing nv does waits without end. Each wait has a limit, set by the
environment (`0` is no limit), and when one is reached nv says what it was
waiting for and stops; a command stopped part-way leaves what was, or what
was meant, as one killed at any moment does.

| What | Limit | Set by | When it is reached |
| --- | --- | --- | --- |
| A lock another nv command holds (the workspace, the store, a commit still being made beside Git) | 60 s | `NV_LOCK_TIMEOUT` | exit 2, naming the lock; the command does not go ahead without it |
| A server: making the connection / a request with no byte moving | 10 s / 60 s | `NV_HTTP_TIMEOUT` | the request fails, and the command with it |
| A commit Git makes for `nv commit` beside it, its hooks included | 300 s | `NV_GIT_TIMEOUT` | Git and everything it started are stopped; Git's index is as it was |
| A merge driver on one file | 120 s | `NV_MERGE_DRIVER_TIMEOUT` | the driver and everything it started, in its process group or a session of its own, are stopped; nothing of the merge is taken from it. The same is done when nv itself is stopped by SIGTERM, SIGINT or SIGHUP, before nv ends |
| One command, all of it | 1,800 s | `NV_TIMEOUT` | exit 124, as `timeout(1)` gives |
| A command handed from `nv git` to Git and back (Git runs a hook, the hook runs `git`, which is nv) | 32 deep | | exit 128, saying that the `git` it hands to is nv itself |

A limit is a whole number. A variable set to anything else (`NV_TIMEOUT=5m`)
was taken as not given, and the default stood where another limit was
meant; the command now names the variable and does nothing (exit 2, or
128 as `nv git`). Empty is not given.

The last of these is no wait, and was found as one: with nv under the
name `git` before Git on `PATH`, and no `NV_REAL_GIT` to say where the
real one is, `nv git` beside a Git repository handed the command to `git`,
which was nv, which handed it on, each a new process with a new 1,800 s.
The hand-overs are counted in the environment now, and the thirty-third is
refused. `tools/git-shim/bin/git` was such a `git` unless whoever used it
set `NV_REAL_GIT`, as the test harness does: it now looks for the next
`git` on `PATH` after itself.

A watcher (`nv watch <dir>`) is no command but a process that stays, and
has no limit. A hook's write is noted before the hook waits for the
workspace, so a hook that gives up waiting loses nothing: the next snapshot
takes it in.

Until these limits were put in, a command that found the workspace's lock
held went on without it once its wait failed: two writers at once. It now
stops.

A command that only looks holds the workspace while it reads, and not
while what it found is read. It used to: a listing longer than a pipe
holds, with a pager left open behind it (`nv git log | less`), held the
workspace for as long as the pager stayed open, and every other command
there, the hook after a tool's write among them, waited its 60 s and gave
up. `nv status`, `since`, `log` and `pending`, and under `nv git` every
command but those that change files or commits (`add`, `rm`, `mv`,
`restore`, `reset`, `commit`, `checkout`, `switch`, `merge`, `pull`,
`push`) and `init`, `clone` and `fetch`, now keep what they say and write
it once they have let go of the workspace, a line on stderr in its place
among those on stdout. `nv git log` lets go as soon as it knows where it
starts: from there it reads only the store, as any number may at once,
and writes as it goes, 64 KB at a time. What is kept in memory is 16 MB
at most: what a command says past that is kept in a file with no name,
where files of the moment go (`TMPDIR`), and written from there once the
workspace is let go of. Where no such file can be made, it is written
while the workspace is held, as all was.

What a command said and could not write is how it ends: `nv: what the
command said was not written, or not all of it`, with the system's
reason, exit 2, and 128 under `nv git`, where Git ends so. A command
stopped at its time limit before it let go of the workspace has written
none of what it found, and says that too. Stopped by a signal, it writes
none of it and says nothing: part of a listing reads as all of one.

## Not done

- A machine that goes down loses the snapshots it had not synced: they
  are not made durable, so that recording often costs what it did. The
  workspace comes back on its last commit, with what is on disk as
  changes not committed; the states in between are gone, and `nv log` may
  list one the store lost (going there is refused). Where `nv git` answers
  for Git, what was staged is put back to the head's then. The first command after a restart
  looks at every tracked file once, since the index's times are of the
  boot before. On a file system that keeps no order between files (APFS
  without `F_FULLFSYNC`, which nv asks for), nv is checked by the model
  and the explorer only, not on the machine; and both take one crash, not
  a crash during the recovery from one.

- An argument that is not UTF-8 (a file name in another encoding) is
  refused, by `nv git` as by the rest, and beside a Git repository too,
  where Git itself would take it. Such a file in the tree is recorded
  and committed as it is; it cannot be named on a command line.

- On a file system that folds case, a file or directory renamed only in
  case with `mv` keeps its old name in nv's commits, as in Git's there;
  `nv git mv` renames a file, and refuses a directory (`git mv d D`), as
  Git does.

- The server checks a push against the spellings of the ref's paths it
  has kept since those checks were added: a ref older than them was not
  gone over. It knows the entries of a directory set whole one level
  down, not all the way. A server that sends one byte a second is cut
  off only by the command's own limit (30 minutes).

- Publishing a commit beside Git is two to four times slower than
  `git commit`. On oxc as it is now (17,002 files, 22,530 commits; a
  4-core Linux VM, ext4, Git 2.43; medians of 25 runs), `nv commit
  --recorded` takes 90 to 94 ms, `--tracked` 150, where `git commit -qam`
  takes 39. Until the eleventh round's fixes `--recorded` took 143 to 147
  ms there: looking for a sync's markers before publishing walked the whole
  tree, whatever the look, and now it looks where the commit does. Taking
  Git's commit in asks Git once where it asked twice. `--tracked` still
  looks at every tracked file twice, once for the markers and once to
  record. What makes a killed or refused publishing leave Git's index alone
  costs the rest: a look at what the user has staged, an index of nv's
  own, a process of its own for the commit; six Git commands are run where
  `git commit` is one. `git status` with fsmonitor and the untracked cache
  is quicker than `nv status`, which has no equivalent of either.

  Where the time of one `nv commit --recorded` goes (#33; oxc of 17,540
  files, the same VM and Git, on tmpfs, signing off; one run timed inside
  the command, 68 ms of the 72 to 107 the command takes, where `git commit
  -qam` takes 30 to 41):

  | Step | ms |
  | --- | --- |
  | `git diff --cached`: what the user has staged | 5.1 |
  | The snapshot of what was reported | 3.5 |
  | Looking for files that are gone | 2.3 |
  | Copying Git's index to nv's own | 0.9 |
  | `git ls-files` | 4.4 |
  | `git add` of the changed paths, in nv's index | 18.1 |
  | The process that outlives the command, and its `git commit` | 28.2 |
  | Taking the commit in (`git log --raw`, `cat-file --batch`) | 4.8 |

  `--tracked` differs by its snapshot alone, 13.6 ms. Git's own commit is
  the 28; the 40 beside it are the invariants (the commit is Git's, made in
  an index that is not the user's, by a process a kill of the command does
  not reach). `git commit --include <paths>` in place of the `git add`
  would save about 13 ms, only where no path is new (Git includes what it
  tracks, and a new file has to be added first), and a `pre-commit` hook
  is then handed the lock of the index and not the index. Two ways of
  making one commit for a sixth of its time: not done.

- After a push that was not heard back from, `restore pushed`, `restore before-sync` and
  `nv git commit --amend` are refused until the workspace knows where it stands: a push that
  is answered, or a sync that finds the push's commits on the ref. A push that never reached
  the server is known only by pushing again, which sends it again as it was and hears whether
  it lands or is refused; a sync does not send it, and leaves the workspace unsure. A commit
  a sync made again on top of the ref is not one the push carried, and settles as any.
- The model in `formal/sync` is checked for two writers, one file of two lines and a ref of
  three commits. A bug that needs more than that is not ruled out by it.
- Two writers who each add a file whose names differ only in case both
  land; on a file system that does not tell the names apart, a workspace
  then has one file on disk for the two.
- The server knows a writer by a key and by nothing else ("Who may read
  and who may write"): no expiry, no limit on how much or how often a key
  may write, no record of which key pushed what, and one permission for
  all of a repository. A file with a sync's markers in it
  is refused by the client's commit and push whatever became of
  `.nv/conflicts` (mizchi/newvcs#28); the server does not look for them.
- The store is one segment. Bytes cut from its end take the commits written
  last with them, and every mark that named them, until `nv recover` puts
  them back from a copy `nv mirror` made: what was written after the last
  `nv mirror` is not in the copy, and nothing runs `nv mirror` on its own.
  A store written to after it was cut, and recovered, is no longer one its
  old copy is a copy of: `nv mirror` says so, and a new copy is made in
  another directory. The copy is on the same machine unless it is put
  elsewhere; the ready copies of files and trees are not in it.
- Dates in `GIT_AUTHOR_DATE` are read as ISO 8601, as RFC 2822 (as mail
  writes them), or as seconds and a zone; Git's looser forms ("yesterday",
  "Apr 7 2005") are not read, and a command given one says so.
- `nv export` of 20,876 commits to a bare Git repository took 185 s, before
  mizchi/newvcs#34; 300 commits of oxc now take 2.8 s where they took 9.6,
  and the whole history has not been exported again. It writes loose
  objects, one file each, and into a repository that has packs it asks Git
  about every object.
- A file of 4 GiB or more is refused. Recording a large file holds it
  twice in memory, and three times while a delta against the version
  before is made (3.1 and 3.2 GB for a file of 1.5 GB, where it was 6.1:
  mizchi/newvcs#36); a diff of a changed one holds both versions. A byte
  changed in a large file is stored as a delta (tried at 1.5 GB); a delta
  reaches back 2 GiB at most, so a larger file is stored whole again.
  The 4 GiB limit is decided to stand (mizchi/newvcs#36): lifting it
  changes the record every store is made of, for files this is not for.
- `roots.map`, `git.map` and the two index files of the store are derived
  and are read without a checksum. `nv verify` recomputes every commit's
  Git id and so finds a changed bit that changes one; a reviewer flipped
  bits in `roots.map` and `git.map` 130 times and `verify` passed 109 of
  them, without a wrong checkout or a wrong id coming of any. A whole
  tree's ready copy is cloned without being read; `nv verify` reads it,
  and the index kept with it.
- A file under an `eol` or `text` rule of `.gitattributes` comes back from
  `restore` with the line endings it had when it was recorded, but only
  where it differs from the workspace in what it stores: one whose stored
  bytes are the same and whose line endings alone changed is left as it is.
  A sync or a switch writes it as the rule says.
- Beside Git: on a file system that folds case, a rename that changes only
  the case of a name (`git mv a.txt A.txt`) is not published (where case is
  not folded, as on Linux ext4, it is: checked again on this build).
- In nv's own Git commands: writing 30,000 files in a switch took three
  times as long as Git, and now takes 790 to 900 ms where Git takes 430 to
  1,000 (mizchi/newvcs#34); the first switch to a commit never checked out
  takes 1.8 to 2.3 s, since each file's ready copy is made first.
- A ref is one line of commits, and a merge commit is not pushed as one:
  `nv push <dir> --flatten` sends it as one commit on its first parent,
  with its message and its changes, and the commits of the line it
  merged are not in the ref's history (mizchi/newvcs#31). Merging that
  line again later starts from where the two parted, as after any squash.
  A ref whose commits have two parents would need the server to hold
  lines beside the ref's own. It does not, and it is decided that it will
  not: one line is what lets the server put a push on a newer tip.
- `nv checkout` writes into an empty directory or a new one, never over
  files: there is no checkout "in place".
- `nv git rm` and `nv git mv` refuse a path beyond a link (Git, forced,
  removes and moves what the link leads to). `nv git switch -c` and
  `reset --soft` refuse in the middle of a merge, as Git does.
- `nv status` lists what no snapshot has yet, not what differs from the
  last commit; `nv since <dir> base` lists that.
- A server refuses names that differ only in case or composition, on any
  platform: a repository with `README` and `readme` cannot be pushed,
  though Git on Linux holds it. nv checks a tree for such names once,
  the first time it is checked out on a file system that folds them.
- Each request to a server is made on a new connection.
- A ref started on history imported from Git cannot be cloned from the
  server alone: the commit it stands on was never sent. Whoever joins it
  imports that repository first.
- A workspace with commits of its own and none of the ref's is not
  brought onto the ref by a sync: it is told to clone, and what it has
  is brought over as files.
- A repository takes over another's contents by naming their ids when it
  is handed a directory (`adopt/trees?from=`), which is the linking of a
  directory of another repository. The key that asks has to read the
  other repository; whoever may read it may take any content of it whose
  id they know, which is what reading it is.
- Names that differ only in case, in nv's own Git commands on a file
  system that does not tell them apart: `nv git add Src/Lib` takes the
  name as typed where Git takes nothing, and a rename that changes only
  the case, then `reset --soft`, is published as a removal.
- A reviewer of the ninth round once saw a killed push leave an
  uncommitted edit as a commit; 500 tries on a later build, and 520 rounds
  on this one (a new file and an edit uncommitted, the push killed at a
  random moment or at each of its kill points, another writer pushing
  between), did not make it happen again (mizchi/newvcs#27).
- Workspaces that share a store (a fork of an `nv checkout` workspace)
  share its branch names: a branch one of them moves is not one the other
  can commit on, and `nv git commit` there says so.
- In nv's own Git commands: `reset --hard` refuses where an untracked
  file stands in the place of a tracked directory, or an untracked
  directory in the place of a tracked file (Git removes them).
- Beside Git, restoring a state after `git reset --hard` to an older
  commit brings back, as changes on the commit Git is on, files the
  commits reset away had, as `git checkout <state> -- .` does there; if
  someone has removed one since, Git's next merge keeps it.
- A watcher sees a change to `.gitignore`, and then every file is looked
  at; a change to `.nv/exclude` it does not see. A hard link to a tracked
  file made from outside the workspace while a watcher runs, and written
  through, is not seen until a command looks at everything: the operating
  system tells a watcher of directories nothing of either (Linux; macOS
  not tried). One made before the watcher started, or inside the
  workspace, is.
- `nv fork` fails when the tree holds a file or directory that may not be
  read.
- A command given `--recorded` waits at most 2 s for a running watcher to
  say it has caught up, and up to 30 s for one it starts (less when the
  watcher ends as it starts); a watcher that does not answer, or one meant
  to run that cannot be started, is not believed, and the command looks
  at every file. `--tracked` waits for nobody: it looks at every file the
  index knows itself. A reported `.gitignore` or `.nv/exclude` makes the
  next look a look at everything, since what is left out changed.
- A file nv tracks that it may no longer read is kept in each new state
  as it was last recorded, and said on stderr; it is not taken for gone.
- A copy of the workspace made by something other than `nv fork` (`cp -a`)
  reads every file the first time it is looked at, as Git does in a copy:
  its index says nothing anybody brought up to date, and a file edited with
  its size and time put back is told apart only by the time it last
  changed, which a copy does not keep (fifteenth round: one copy in eight
  lost such an edit). A fork brings its index up to date before it copies,
  and trusts it.
- A command that only looks leaves what is recorded as it was, and may
  still write in `.nv` what can be worked out again from it: the tree of a
  commit (`objects.seg`, `roots.map`), Git's id of an object (`git.map`),
  the times of files the index learnt by looking (`index.log`), the store's
  `.idx` files, and, under `nv git`, the note of snapshots set aside to
  show them as Git would (`folded`), which nv's own commands take up again.
  `since --recorded` starts a watcher that should be running. None of it
  is a state, a change or a ref; all of it is a cache or a note, and a
  store copied before and after holds the same states, though not the
  same bytes.
- Going back over 10,000 changed files of 100,000 took 3.5 s where
  `git checkout` took 1.4 (on a Mac); on a Linux VM it now takes 580 to 610
  ms where Git takes 325 to 345 (mizchi/newvcs#34). With 100,000 small
  files the store's ready copies take 517 MB where `.git` is 16 MB.
- A checkout killed half-way leaves a directory that is not a workspace.
  The next checkout of the same commit into it finishes it; one of
  another commit, or one that finds a file there that is not the
  commit's, refuses and says which.
- Beside Git, a submodule's pointer is not nv's to publish: after a commit
  inside a submodule `nv commit` says there is nothing to commit, and
  `git commit` is what records it.
- In a workspace with no Git beside it, `nv git` reads the user's Git
  configuration for who they are, what to leave out (`core.excludesFile`),
  line endings (`core.autocrlf`), the first branch's name, aliases and
  `core.hooksPath`. An alias is expanded as Git expands one (its words,
  another alias, a line for the shell after `!`), from what `nv git config
  alias.<name>` set or else from the user's configuration, and never in
  place of a command of Git's own (#37). It runs no hooks: where
  `core.hooksPath` names a directory with a hook Git would run for the
  command, the command is refused and says which, since a commit nobody
  checked is not `git commit`; `--no-verify` leaves out what it leaves
  out for Git, and `nv git config core.hooksPath /dev/null` says none is
  to be run in the workspace. nv's own commands (`nv commit`, `nv push`)
  are not Git's and run none. `nv git config` shows only what was set
  through it.
- `nv git reset --hard <commit>` refuses where an untracked file stands in
  the way of one the commit has; Git writes over it. Some of Git's hint
  lines and a few messages are worded differently (the exit codes are
  Git's). `nv git add` takes patterns as Git matches them without magic
  (`*`, `?`, `[...]`, across directories, from the directory the command
  is run in); `:(glob)`, `:!` and the other magic, a pattern that steps
  up (`../*.c`) and patterns for the other commands are refused. A
  pattern that is also the name of a file takes everything it matches, as
  Git does since 2.50; Git before that stopped at the file of that name
  (the macOS job's Git and the Linux one's disagreed, which is how it was
  found).
- `~N` counts recorded states, not restores: a restore is undone with the
  id it printed, not with `~1`. Nor syncs: `~0` is the newest state the
  workspace recorded, which after a sync is not where it stands, so that
  after two snapshots and a sync `~1` is the first snapshot.
- A push that had to catch up first (its commits put on a newer tip by
  the server, or a sync before it) leaves no sync to undo: `before-sync`
  undoes `nv sync` and `git pull`, and says there is nothing after a
  push. Undoing a sync moves what the workspace believes of the ref back
  with it (`origin/<ref>` included); it is the one way a ref goes back as
  a workspace sees it, and only to where that workspace saw it before.
- A state set aside by `nv restore <dir> pushed` holds the commits that
  were not pushed: restoring it puts the workspace back on them, its last
  commit included, as it was before it set them aside, and an amended
  commit set aside comes back as it was set aside.
- After `nv sync` stops, Git's verbs go on as at a `pull --rebase` that
  stopped: `git add` the settled file and `git rebase --continue`, or
  `git commit -m <message>`; while a file is not yet added both refuse,
  with Git's words for a commit with unmerged files.
- The server keeps each content compressed by itself (35 MB where Git's
  pack is 17, for 300 commits of oxc): the delta chains of the local store
  do not exist there, a large file sent by itself is kept as it is, and
  no content is ever collected: what came with a push that was refused,
  or with one that failed a check after its contents were written, stays
  in the bucket. Collecting it is decided against (mizchi/newvcs#30):
  contents are shared by every repository, so it would be a sweep over
  all of them that deletes what a ref names if it is wrong, for the
  contents of refused pushes, once. Its check of a large upload has only
  been timed locally, and a worker's limits on time and memory have not
  been met by a real file of a gigabyte. Nothing fetches a large file only
  when it is opened, and it is decided that nothing will
  (mizchi/newvcs#36): that needs something standing in a workspace for a
  file that is not there. A directory checked out by itself is how part
  of a large tree is had.
- A workspace with several unpushed commits that has to catch up gets them
  put on the ref's tip one by one, each with its message, where each file of
  each merges as a sync merges and the last comes to the same files as one
  commit would; a file left with both versions belongs to the last commit
  that changed it, and its settling goes into that commit, those after it
  made again on top. Those before it that changed the file are held out of
  it too, and when it is settled each is given its own version with what
  the settling brought in (three-way: from the last commit's version, to
  its own and to the settled one), and the same trailer, as a rebase
  stopped at each would have them; where that does not merge clean, the
  commit keeps the tip's version and nothing says so. A commit that
  changed nothing but such files is on the tip with nothing in it until
  then; where its version does not merge clean, it is one commit with the
  one after it, under the lines of both. While such a commit waits, the
  settling cannot be made a commit of its own (`nv commit <dir>
  <message>` is refused and says to give no message). Where none of this
  can be (a commit clashes with the ref on the way though the commits
  together do not; a directory set whole), they are one commit,
  under the lines of all of them (their summary lines joined by `; `, their
  bodies one after another), and the sync says so. The model in
  `formal/sync` folds them always: it does not cover the commits put on the
  tip one by one.
- The server compares paths. Two changes to different functions of one file
  need a sync and a second push from one of the writers; the merge is the
  client's. A push that was refused stays on the server as a row nobody
  reads or removes.
- A ref has to be started from history its writers share. The server knows
  the ref's own commits and the one before the first; a workspace on
  something older cannot find its place.
- A workspace that is a view of part of the tree does not see the
  `.gitignore` or `.gitattributes` of the directories above its view: they
  are not on its disk. Files written outside the view are pointed out by
  `status`, `snapshot` and `commit`, and not recorded.
- `nv adopt` imports the whole history behind the commit Git is on: 20 s
  and a store about the size of `.git` on a repository of 20,000 commits.
  There is no shallow adoption, and it is decided there will be none
  (mizchi/newvcs#33): a commit's id says everything behind it, so the
  last commit of a shallow clone would get an id nobody with the whole
  history has. `nv adopt` refuses a shallow clone before it writes
  anything and names `git fetch --unshallow`.
- Segments are written in arrival order. Reading one old version may touch a
  chain scattered over the file; a compaction that puts a path's chain
  together is not written.
- A fork keeps build output, but whether a build tool still trusts it under
  a new absolute path has not been tried.
- In a workspace with no Git beside it, `.gitattributes` is read for line
  endings and for how a path is merged (`merge=union`, merge drivers,
  and `-merge`, `binary` or `merge=binary` for a path that is not merged:
  `nv git merge` keeps ours and leaves it to settle, as Git does, and a
  sync refuses with nothing touched, as for a file without lines). No
  filter is run and there is no LFS, and it is decided that nv will run
  none (mizchi/newvcs#37): a file at a path `.gitattributes` puts under
  a filter (`filter=<name>`) is recorded by snapshots as it is on disk
  and is not published so. `nv commit` refuses and names it; `nv git
  add` and `nv git commit -a` refuse with 125. The rule is the attribute
  alone: whether Git's configuration defines the filter is not asked, so
  a path under a filter Git knows nothing of, which Git stores as it is,
  is refused too. Removing such a file is not refused, and what came
  committed from elsewhere is taken and written as it was committed: an
  LFS pointer imported from Git stays a pointer in the workspace. Beside
  Git, commits are Git's and filters apply to them; nv's own snapshots
  hold the files as they are on disk.
- `.gitignore` is honoured, and `.nv/exclude` is a workspace's own list in
  the same form. Nothing is skipped by name, so a workspace without rules
  sees its `target` and `node_modules`.
- Nothing searches the snapshots for the one that broke a test.
- The watcher has been run on macOS, and on Linux by the tests only.
  Copy-on-write clones are APFS's, and Btrfs's and XFS's through
  `cp --reflink=auto`: on another file system (ext4) a checkout or fork
  copies, keeping the times files were written, so that the index that
  comes with them still vouches for them: 444 to 693 ms and 151 MB for a
  fork of oxc on ext4. A store inside the workspace (as `nv git clone`
  makes one) is no longer copied with a fork on Linux (#35): its logs are
  one file under two names. On such a file system the store's ready
  copies are a second copy of every file checked out (136 MB for oxc),
  which a fork leaves behind and a checkout still writes. On macOS a fork
  that cannot clone (a volume that is not APFS) copies everything.
- A tree whose entries are not in Git's order, or whose directory modes are
  written with a leading zero, would not round-trip. File modes Git no
  longer writes do. None of the former turned up in 271,812 commits.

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
release. Numbers in this file are measured with release builds only.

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
