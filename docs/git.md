# Git

What `nv git` speaks, and how nv shares a directory with a Git repository.

## Speaking Git

There are two cases, and they are different on purpose.

**In a directory that is a Git repository, `nv git` is Git.** It runs the
real `git` with the arguments it was given: every command, Git's index,
configuration, hooks and remotes. Nothing is approximated because nothing
is reimplemented. See ["Sharing a directory with Git"](#sharing-a-directory-with-git).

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
| `log` | `--oneline` `--format=` `--pretty=format:` `--pretty=tformat:` `-n`, a revision; the default format. Placeholders: `%H %h %T %t %P %p %s %b %B %an %ae %at %cn %ce %ct %n %%`. `-p` (`--patch`), `--stat`, `--name-only` or `--name-status` for each commit (a merge shows none, as Git's default); `-S <text>`; paths after `--`, or named without it, simplified as Git's default (a merge with the same at those paths as a parent is followed down that parent alone) |
| `blame` | a file, at a revision (`blame <rev> [--] <file>`): Git's default output. Followed across a commit that moved the whole file, as Git follows it without `-M` or `-C`, with each line's name in a column of its own where any came from another name. `-L`, once or several times: `<start>,<end>`, `<start>,+<count>`, `<start>,-<count>`, `<start>,` (to the end), `,<end>`, either side a pattern (`/re/`, or `^/re/` from the top), or a function's lines (`:<name>`), read as Git reads them; `:<name>` not in a file the attributes give a diff driver (`diff=<name>`), whose functions are the driver's to find; not a file with changes not committed (`blame HEAD -- <file>` blames it as committed) |
| `show` | the same formats, `--name-status` `--name-only` `--stat`, a revision, an annotated tag, or `<rev>:<path>`; a commit kept to paths after `--` |
| `diff` | patches, `--name-status`, `--name-only`, `--stat`, `--diff-filter=`: two revisions, one revision against the files (or with `--cached` against the index), the working tree against the index, `--cached`; each kept to paths after `--`, or named without it where Git would take them for paths |
| `rev-parse` | a revision, `<rev>^{tree}`, `<rev>:<path>`, `--short`, `--abbrev-ref HEAD`, `--show-toplevel` |
| `cat-file` | `-t` `-p` `-e` for commits, trees, blobs and tags, by revision or `<rev>:<path>` |
| `ls-tree` | `-r` `--name-only`, a revision or `<rev>:<path>`, one path (`dir/` lists what is in it) |
| `branch` | list, create (from `origin/<branch>` it follows that branch), `--show-current` (alone: with `-d` or `-D` it is refused, as Git refuses it), `-d`, `-D` |
| `tag` | list, create, `-a` / `-m` for an annotated one, `-d` (listing and deleting each alone: Git's error for both, and a refusal for either with `-a` or `-m`) |
| `checkout`, `switch` | a branch (one only `origin` has is made, following it; `<branch> --` where the name is a path too), `-b` / `-c` with a start point (one of origin's branches is followed), `checkout [--] <paths>` |
| `merge` | `-q` `--no-ff` `--ff-only` `--no-verify` `-m`, one branch; `--abort` (alone). It stops for lines that met and for a file that is not merged by lines (binary, or `-merge` in `.gitattributes`), which keeps ours |
| `config` | `user.name`, `user.email`, `alias.<name>`, `core.hooksPath`, a merge driver's `name` and `driver`; `--unset` of one of them (exit 5 where it is not set); `set <key> <value>`, `get <key>` and `unset <key>`, the forms a Git later than 2.43 names in its hints, as the same |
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
flips single bytes of the store and expects it to say so. A tag may name
a file or a directory and a branch may not: one that does is said as Git
says it (`refs/heads/<name>: not a commit`), with Git's exit for a wrong
ref, 8 (9 with anything else wrong, which is 1 by itself).

The index is real: `git add` takes the content as it is then, a commit
records that and nothing else, and `status` and `diff` tell the last commit,
the index and the working tree apart. It is kept as the paths where it
differs from `HEAD` (`.nv/git-staged`), so an untouched index is an empty
file whatever the size of the tree.

Opening a store never changes it. Bytes after the last whole record of the
segment (a record cut short by a crash, or damage that hides what follows)
stay where they are until a command has to append; `fsck` reports them. The
command that appends cuts a record cut short, and only that: a record whose
bytes are all there, by its own length or by its compressed frame, with more
after them, says a length it does not have (one bit of the length flipped),
and the records after it are whole. The command refuses, names the byte and
writes nothing, rather than cut them away.

Where Git's rules are only Git's, the code is gitoxide's rather than a
second writing of it: `.gitignore` is matched by `gix-ignore`, and
`.gitattributes` is parsed by `gix-attributes` and matched by `gix-glob`.
Each was measured before and after on oxc (14,716 files, 2,499
directories, 11 `.gitignore` files, 49 rules at the root):

| | before | after |
| --- | ---: | ---: |
| `status`, clean tree (40 ms since: see ["Looking over the tree"](performance.md#looking-over-the-tree)) | 62.4 ms | 63.8 ms |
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
- The words of some errors (`rm`, `switch` during a merge) are not
  Git's. An untracked file in the way of `switch` or `merge` is said in the
  words Git uses for an edit ("Your local changes ... would be
  overwritten"), and `branch -d` of a branch not merged says it in a later
  Git's words than 2.43's. A revision that is nothing is "ambiguous
  argument" in places where Git says "invalid object name" or "Not a valid
  object name", with the same exit code.
- `reset --hard`, `restore .`, `checkout -- .` and `switch` refuse, naming
  it, an untracked file where they would write a tracked one, and change
  nothing; Git writes over it. nv removes only what it can give back. An
  untracked link standing where a tracked directory was is in the way of
  `switch` and `merge`, as to Git; `reset --hard` removes it to put the
  directory back, as Git does, and records it first.
- What `reset --hard`, `restore <path>` and `checkout -- <path>` discard
  (an edit, what was staged and is in no commit, a link a hard reset
  removes) is recorded first, as
  a state on the commit named "what was on disk before `git reset
  --hard`" (or the command's name). The files are put back as Git puts
  them back, and the workspace stays on its commit; the state is the last
  one `nv log` names, and `nv restore <dir> <id>` goes to it. Git keeps
  nothing of them.
- `restore --staged .` or `rm -r --cached .`, run in a directory that took
  the place of a tracked file, takes `.` for that file and exits 0, where
  Git finds nothing under the directory and fails. `add` of a path under a
  directory the rules leave out, where that directory was a tracked file,
  is refused with Git's advice about ignored paths; Git adds nothing and
  exits 0. An `add` pattern that matches such a directory exits 0 where Git
  gives the advice and exits 1. `merge --abort` refuses over an untracked
  file at a path the merge removed in some cases where Git aborts.
- `switch` to the branch one is on lists `D` for a file staged as new and
  gone from disk, which Git does not list; `reset` lists a path under what
  is a file now as `D` where Git says `M`; `log -- .`, run in a directory
  that was a file, lists the commit that changed the file.
- A directory with a Git repository of its own inside is left alone: Git
  would record it as a submodule. Another repository's commit that a
  tree from Git holds (a gitlink, mode 160000) is shown as Git shows it:
  a diff reads it as the line `Subproject commit <id>`, `rev-parse
  <rev>:<path>` prints its id, `cat-file` and `show` of it find no object,
  and its directory is not looked into: there, it is as committed, and
  gone, it is removed, as to Git (thirty-second round: every look at a
  commit with one died of "a blob is missing from the store"). A file or
  a link at its name is a change of type, staged and committed as that
  file, and `reset --hard` puts the directory back in its place. A path
  after `<rev>:` is held to what Git holds it to before one is looked for
  (`HEAD:/sm`, `HEAD:d//sub` and `HEAD:sm/` find none), and `reset
  --hard` run from inside the directory of one it would remove is
  refused, as Git refuses it (a review of the pull request: each went
  otherwise). `log` and
  `diff` given `<rev>:<path>` of one say "ambiguous argument" where Git
  says "bad object", with the same exit code. A `.git` that Git could not open as a
  repository (an empty directory, a file that names nothing) does not make
  one, as it does not to Git.
- A staged file under a directory that became a link to itself is gone to
  nv (`AD`), as any file beyond a link is. Git cannot look through the
  loop, says so, and keeps the file staged (`A `), and `commit -a` commits
  it.
- A tag Git made of a file or a directory is taken in, listed, checked
  by `fsck` and, of a file, shown as Git shows it; where a command would
  read it as a commit (`log`, `diff`, `merge`, `checkout -b`, `^{commit}`,
  a step back from it) or show a directory it names, nv refuses
  (thirty-second round: read as a commit, "cut short", and a sound store
  called corrupt by `fsck`).
- A tag of a tag, the lines of `show` of a merge whose files differ from
  each of its parents (Git's combined diff: their names, with
  `--name-only`, `--name-status` or `--stat`, are shown as Git shows
  them), and a merge where one side renamed a file the other edited are
  refused or stop, where Git goes on. So is the tree of a commit of no
  files named through the commit (`HEAD^{tree}`, `HEAD:`): nv stores no
  object for it and a command that only looks writes none. The empty tree
  by its id, `4b825dc6...`, is known. A branch does not remember which
  branch of `origin` it follows: the lines Git prints about being ahead or
  behind are not printed.
- Short ids are as long as Git makes them from the number of objects
  (seven, and more in a large repository), counted in nv's store, which
  can differ from Git's count near a boundary.
- `status` during a merge with conflicts ends with a different last line;
  `commit --amend` of a commit that changes nothing is made, where Git says
  "No changes"; `init` says it made an nv repository, in `.nv/`; a few
  exit codes differ where a command fails (`switch` during a merge).
- Some messages are worded otherwise, with the same exit code: `rm` of a
  file with changes, local changes in the way of a `switch`, `checkout`
  or `merge` (Git's advice lines are not printed), a tag that exists,
  and the quoting of a name in `blame`'s errors. An alias whose value
  starts with blanks is read without them.
- `fetch` follows every tag of `origin` it does not have, where Git
  follows only those that point into what it fetched; a tag it has, it
  never moves, as Git does not on a fetch that names no tags (thirty-first
  round: nv took `origin`'s in place of the user's own). What `fetch`,
  `pull` and `clone` say on their way is Git's: where from, and a line for
  each ref they took (a branch made, moved forward or forced, a tag made).
  A tag is made before it is said, and only where there is still none: one
  another workspace on the store made since the fetch looked stays, and is
  not said. (Where a hard link cannot be made, for want of one on the file
  system or because something refuses it, a tag an nv from before
  the store's `refs.lock` made between the look and the write is written
  over: `docs/limitations.md`.) A `pull` whose merge nv refuses (exit 125)
  leaves `origin`'s branches where they were and takes back the tags its
  fetch made, as a refusal leaves everything; it has said what it fetched,
  and the commits it fetched are in the store, named by nothing (a review
  of the thirty-first round's pull request: `origin/main` had moved). A
  tag it could not take back is said, with exit 128. A pull that fails as
  Git's does, such as a diverged `pull --ff-only` (exit 128), moves
  `origin`'s branches and keeps the tags it fetched, as Git 2.43 does.
  A ref a fetch would make where another is in the way (`x/y` where
  there is an `x`, or the other way) is not made, as Git cannot lock it:
  the others are, each is said in Git's words, and `fetch` and `pull`
  exit 1, the pull merging nothing (thirty-second round: the pull
  merged, and both died of the system's "File exists"). Git's hint about
  pruning is said where the ref in the way is one Git keeps loose, not
  where it is one a clone made and Git keeps packed; nv notes which those
  are in `.nv/git-packed`.
- `clone` of a repository of 20,876 commits and 578 tags takes 25 s where
  `git clone --local` takes 2: the history is converted, not copied. (It
  took 465 s when every tag asked Git for the whole history again.)

What is not spoken at all is a long list, and an ordinary day runs into
it: `log --graph`, `log --all`, `stash`,
`rebase`, `cherry-pick`, `switch -`, a detached `HEAD`,
and so a `clone` of a repository whose HEAD is detached, which is
refused with nothing made (thirty-second round: an empty, unborn
`master`, exit 0). A
workspace with no Git beside it is for a writer that records and
publishes, and for scripts that stay within the table. Someone who wants
all of Git has it by keeping Git in the directory.

- A merge stops for someone only where lines of text met. Where one side
  deleted a file the other changed, both added one of the same name, or the
  file is binary, it refuses and touches nothing. So it does where one side
  moved a file and the other removed it or moved it elsewhere (Git's
  rename/delete and rename/rename, which leave the path in the index in
  ways nv's index does not keep): the moves are looked for, as Git looks
  for them, only where both sides removed the same file. And it refuses
  where one side added a file to a directory the other side moved
  elsewhere whole (Git's directory rename, which stops for the file's
  location): the moves are looked for only where the other side no longer
  has the directory.
- Paths after `--` are names of files and directories, from where the
  command is run. Git's patterns and magic (`'*.txt'`, `:(exclude)...`,
  `:/`) are refused, as are paths given to `show` of a merge or a tag. As
  in Git, `show` of a commit that changes nothing under them prints
  nothing, and a move with one end outside them is the other end alone.
- `diff` while a merge has conflicts is refused: Git shows both sides
  against the result, which is not spoken.
- A `.gitignore` or `.gitattributes` that is a link is not read, as Git
  does not read it, but nv says nothing of it where Git warns "unable to
  access '.gitignore': Too many levels of symbolic links" (thirty-second
  round). Git reads the rules of each directory it walks as it enters
  it, and warns then; nv reads a directory's rules only when a path
  there is to be matched by them, so a warning would come at other
  times than Git's, and to come at Git's it would open a file in every
  directory a `status` walks.
- `.gitattributes` is read for line endings (`text`, `text=auto`,
  `eol`, `-text`, `binary`), and for `merge=union`, which `git merge` and
  `nv sync` both honour: where both sides changed the same lines of such a
  path, both sides' lines are kept, ours first, and the path is merged.
  `merge=<name>` is merged by the command `merge.<name>.driver` gives, as
  in Git (`%O %A %B %L %P %S %X %Y`, the result left in `%A`, exit 0 where
  it is clean; a driver that replaces `%A` with a link is read through it,
  a relative one from the top directory, where Git's `%A` is), wherever
  the workspace's configuration (`nv git config merge.<name>.driver
  <command>`) or Git's defines it, never the
  repository's files; a name nobody defined is the text merge. Git's
  configuration is read where Git reads it and in its order: the
  environment (`GIT_CONFIG_COUNT` with its keys and values, then
  `GIT_CONFIG_PARAMETERS`, which is how `git -c` hands configuration on), the
  repository's `.git/config` beside Git or what `nv git config` set where
  there is none, then the user's files, then the system's
  (`GIT_CONFIG_SYSTEM`, or where the Git on `PATH` keeps it, and not at
  all under `GIT_CONFIG_NOSYSTEM`), and with each the files it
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
  (not under `GIT_ATTR_NOSYSTEM`). Only the tree's
  `.gitattributes` decide what the server merges: it cannot read the
  others, and a push states none of them. The system's two files are in
  `/etc` for a Git in `/usr/bin`, and where no Git is found; one built
  with another prefix has them in `etc` under it, beside its `bin`
  (mizchi/newvcs#65). Where the one looked for is not there and `/etc` has
  one, that Git may read `/etc` all the same, or neither: it is asked
  (`git var GIT_CONFIG_SYSTEM`, `GIT_ATTR_SYSTEM`), a process more for the
  command. Apple's Git, which is `/usr/bin/git` too and
  reads a file of Xcode's besides, is not asked. Reading the system's configuration costs a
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
  Line endings are read as Git reads them on a system whose line ending
  is LF, with `core.autocrlf` and `core.eol` read where the workspace is
  Git's (beside Git, or made by `nv git`): `core.autocrlf` true writes
  CRLF for a file no rule names and for one `text` or `text=auto` calls
  text and gives no `eol`, `input` writes LF, and where it is neither
  `core.eol=crlf` writes CRLF for those the rules call text (the
  twenty-eighth round found `text=auto` files written with LF under
  `core.autocrlf` true). A `.gitattributes` gone from the disk
  and still in the index (the last commit's, with what `nv git` staged
  over it) is read from the index for what goes in, as Git reads it, and
  `nv git add`, `commit -a` and `diff` warn, as Git does by default, of a
  file whose line endings a checkout would not give back ("CRLF will be
  replaced by LF"). `core.safecrlf` is not read: the warning is given
  whatever it says, and it never refuses a file. Where `commit -a` or
  `add` of a directory also stages the removal of a `.gitattributes`
  gone from the disk, the files are read as Git's staging reads them, in
  the index's order, a directory's rules kept while the files go on
  under it. Git also reads the rules of a file whose times leave it in
  doubt, before it stages anything, and keeps them for the files after
  it: nv does not, and such a file and those after it are stored as no
  rule says, where Git stores them as the removed file said. `diff`, `show` and their `--stat` show a file whose
  attributes say `-diff` or `binary` as Git shows a binary file, by the
  attributes on disk, for history too, and by the index's for a directory
  whose `.gitattributes` is gone from the disk; a driver named by `diff=<name>` is
  not run, and its file is shown as text. Filters, `ident` and
  `working-tree-encoding` are not applied. A file under `text=auto` that
  was committed with CRLF and is then edited is stored with LF, where Git
  would keep its CRLF. A move of the workspace (`switch`, `checkout
  <branch>`, `merge`, `reset --hard`) writes files by the attributes of
  the index it leaves, and by the disk's only where the index has none,
  as Git's checkout reads them: an edit of a `.gitattributes` not staged
  does not change how the files of a switch are written. A file read
  where only the index knows it (taken out with `rm --cached` and added
  again, or staged and then left out by `.gitignore`) is stored by its
  rules of line endings, as every file read is. Git's own stat rules are
  not copied where they make a file changed whose stored content is not:
  Git calls a file whose size changed modified without reading it (` M`,
  with an empty `diff`), and its `restore` writes a file again whose
  times changed though its normalized content did not; nv reads such a
  file, finds it as stored, and leaves it. And where an attributes edit
  leaves a staged file's rules behind, Git's `diff --cached` prints that
  file's bytes from the disk under the staged blob's id; nv prints the
  blob. A staged file keeps what Git's index knows of it where Git keeps
  it: `mv` carries it to the new name, refreshed there by the file's
  content under the rules of line endings the move finds (thirtieth
  round). What a look finds of a file's times is kept only where Git
  writes its index, so that a file read and found as staged is believed
  from then on where Git believes it and not before (thirty-first round:
  a `diff` or a `status` that Git leaves its index alone in made a file
  clean to nv that Git still called modified, after a rule of line
  endings changed). Git writes it in `status`, unless `GIT_OPTIONAL_LOCKS`
  says not to; in `diff` where a file's times no longer held; in `add`,
  `rm`, `mv`, `commit` and `merge` where anything changed; and in
  `restore`, `checkout`, `switch` and `reset` (not `--soft`) always. And
  it is believed as Git believes it, by the second (Git built without
  nanoseconds in its index, as the Ubuntu and macOS builds are): a file
  whose last change is in the second the index was written, or later, is
  racily clean and is read, not believed; an index written while such a
  file differs from what was staged notes it as changed, as Git's
  `ce_smudge_racily_clean_entry` does. Its times are then never believed:
  each look reads it, and finds it clean once it holds again what was
  staged (or once it is added); an index written while it does notes its
  times anew. Only what a command that writes the index read and found as
  staged is noted: not a file a `status` under `GIT_OPTIONAL_LOCKS=0` read
  because only its time of last change moved, and not a note a commit read
  again and found otherwise (case 158, a review of the thirty-first
  round's pull request).
- `nv git merge` merges a file as `git merge-file` does, by Myers' diff,
  where `git merge` (its `ort` strategy) finds each side's lines by the
  histogram diff. Where the two diffs part, so do the merges: on 200
  random three-way merges of short files made of five kinds of line,
  `git merge-tree` 2.43 and `nv git merge` made other bytes, or one was
  clean where the other was not, in 10 (the twentieth round found 8 in
  700 between `merge-tree` and `merge-file`). The histogram diff of
  `gix-merge` 0.24 is not Git's either: with it, 9 of the 200 differed. Nor
  is the diff the whole of the difference: `git merge` told to take Myers'
  diff can still make another conflict than `git merge-file` makes of the
  same three files (twenty-seventh round). A merge made otherwise is a
  commit with another id.
- A file that was added and then became ignored is not looked at again
  while it stays as it was added; changed, it is read by its rules, as
  Git reads it.
- A merge refused because files have local changes leaves the working
  tree as it was. Git resets and puts back what it had set aside, and in
  doing so can remove an untracked file standing where a tracked
  directory was, or drop what was staged (twenty-sixth round); nv
  removes nothing it cannot give back. The thirtieth round found two
  more of these, and they are left as they are: Git 2.43 removes an
  untracked file `d` that stands where the tracked directory `d` was
  when the merge is refused for an untracked file the other side adds,
  where nv keeps it; and under `core.autocrlf=input` Git writes a file
  staged as new with CRLF back with LF as it puts back what it had set
  aside, where nv leaves the file's bytes. The thirty-first round's twin
  found the other way round: a file staged as new with LF, under
  `eol=crlf` in an attribute file not yet added, is written back with
  CRLF. Either way nv's files are the ones the user had.
- `checkout -b <name> <start>` and `switch -c <name> <start>`, where
  another branch stands in the way of the name (`feat` of `feat/x`): Git
  finds it only as it writes the branch, after it has gone to `<start>`
  and named the files that differ. From the commit HEAD is on, nv names
  the same files and fails as Git does (case 151). From another commit,
  Git has moved the files and stays on the old branch; nv refuses before
  it moves anything, with Git's error and without its list.
- `fsck` does not report dangling objects.
- Commit dates are taken from `GIT_AUTHOR_DATE` / `GIT_COMMITTER_DATE` only
  as `<seconds> <+hhmm>`.
- Which lines a patch shows, and so which commit `blame` puts a line on, is
  Git's choice among equally short diffs (mizchi/newvcs#60): gitoxide's
  Myers diff and Git's indentation heuristic, given the whole of both files,
  and for `blame`, which writes no context, without the tail both files end
  with in blocks of 1,024 bytes, as Git leaves it out. Before, nv placed a
  run of lines by its own shortest diff and slid it down as far as it went:
  `show` of 91 of this repository's 336 commits differed from Git's, and
  `blame` put 302 lines of 27 of its 447 files on another commit. Now all
  336 and all 447 give Git's bytes, as do 6,000 commits of 200 random
  histories of indented lines, blank lines and copied blocks (a 4-core
  Linux VM, busy). The time did not move the wrong way: `blame
  src/gitcli.rs` took 70 ms before and 71 after where Git took 75 to 97,
  and `log -p` of the whole history 590 ms before and 527 after, where Git
  took 911 (medians of 11, release builds). Splitting each version into
  lines had been half of `blame`'s time; it is `memchr` now. Following a
  file across a move costs the diff of the commit that made it, as in Git.
- Where Git's output changed between versions, nv's is the newest Git's
  it has been held to (2.56, macOS CI's): `blame` keeps a column for a
  boundary's `^` only where a line shown is from one and is not left
  blank by `blame.blankBoundary` (2.43 kept it always, and printed the
  other ids a character longer), and a rename's
  score counts a last line with no line feed after it (2.43 did not: a
  rename it scored 61% is 79%). Case 122 holds nv to these and runs only
  on Git 2.56 or later (`# needs Git 2.56`; the harness passes over it
  elsewhere). The thirtieth round's reviewer, on Git 2.43, found both
  again (a boundary's column, a rename of short files with no last line
  feed); they were checked against Git 2.56's `builtin/blame.c` and
  `diffcore-delta.c` and left. A name too long for a stat's column loses
  as many columns of its start as it must (2.56; 2.43 took off as many
  bytes, so that a name of wide characters kept more than fits): case
  149, which needs Git 2.56. Names are measured in the columns Git gives
  them (a mark that combines takes none, a wide character two: case
  148), by tables made from Unicode 15.1's character database by Git's
  rule (`src/width.rs`); Git 2.56's tables come from a later Unicode,
  and a character assigned or made wide since 15.1 is one column to nv. One difference is left as 2.43 has it: `config --get
  --unset` says "only one action at a time" (2.56: "options '--get' and
  '--unset' cannot be used together"), and the cases avoid that line.
  A name a branch or a tag may not have is refused in 2.56's words, and
  `HEAD` is no tag's name, as it is no branch's (2.43 makes a tag
  `HEAD`, which the thirty-second round's reviewer, on 2.43, found; 2.56
  says it is not a valid tag name, exit 128): case 129, which needs Git
  2.56.
  Git's configuration is read as 2.56 reads it, where 2.43 read it
  otherwise: a blank inside a value is kept as it is, a tab too (2.43 made
  each one a space); a comment string may be longer than one character,
  and `core.commentString` is another name for it (2.43 died of more than
  one); and the key of a `GIT_CONFIG_PARAMETERS` entry of the older form
  (`'key=value'`) keeps its blanks, so that `' c.d = e'` is a key Git
  refuses (2.43 took the blanks off). Case 134 holds nv to these and needs
  Git 2.56. `status.showUntrackedFiles` may be a boolean, false for `no`
  and true for `normal` (Git 2.46's release notes; 2.43 died of `NO`, `0`
  and `true`): case 141, which needs Git 2.56 too. A value Git reads as a
  boolean or a number and cannot read, Git dies of before it does
  anything, in each command that reads the key; nv does too, by a table
  of the keys and the commands that read them (`CHECKED` in
  `src/git.rs`), found by giving Git 2.43 `bogus` for each (case 140).
  Three are read as 2.56 reads them, as the macOS CI found: Git 2.56
  reads `core.bigFileThreshold` only where it hashes or diffs a file's
  content, which depends on what is on disk, so nv, which has no use for
  it, dies of no value of it (2.43 died in every command); `merge.stat`
  and `merge.diffstat` are a word of a boolean, and anything else is the
  stat as by default (2.43 read `0k` as false and died of `bogus`), with
  `compact` refused, as nv does not draw that stat; and
  `status.showUntrackedFiles` with no value is true, so `normal` (2.43
  died of it). Case 152 holds nv to these and needs Git 2.56. The
  thirty-first round gave Git `true` for every key it reads and found ten
  more Git dies of: `index.version`, `core.maxTreeDepth` and
  `checkout.thresholdForParallelism` as numbers; `diff.wsErrorHighlight`,
  `diff.colorMovedWS`, `diff.ignoreSubmodules`, `log.diffMerges` and
  `grep.patternType` as words of their own (case 155, read as Git 2.50's
  source reads them; 2.56 also says which value of
  `diff.wsErrorHighlight` it could not read, as case 152 holds); and
  `merge.verbosity` and `merge.renameLimit`, which Git reads as it begins
  a merge of trees and a fast-forward does not. Git 2.56 reads
  `core.maxTreeDepth` in fewer commands than 2.43, which died of it in
  every one: a `branch` that lists branches goes on, a `status` dies, as
  the macOS CI found. nv takes it for one of the repository's settings,
  as `index.version` is (case 152; which other commands 2.56 reads it in
  was not seen, and no Git 2.56 was run here). `index.threads` is a
  boolean or a number, and `true` stopped every nv command. Of these, Git
  reads `checkout.thresholdForParallelism` wherever it writes files of a
  tree (`reset --hard`, `merge`, `clone` too) and `index.version` also in
  a `branch` or `tag` that makes one; nv dies of them in `checkout`,
  `switch` and `restore`, and in what reads the repository's settings,
  and not there. `blame` dies of a date format Git does not know and of a
  `blame.ignoreRevsFile` it cannot open, as Git does; it refuses any
  format but ISO's, a file that names commits to pass over, and
  `blame.showRoot`; `blame.showEmail` and `blame.blankBoundary` are
  written as Git writes them. Of what Git reads as text, nv refuses what
  would make it say or store otherwise: `diff.relative` below the top of
  the tree, `merge.renormalize`, `rerere.enabled` where a merge stops for
  conflicts, `core.ignoreStat`, `core.sparseCheckout`, `attr.tree` and
  `GIT_ATTR_SOURCE`, `branch.autoSetupMerge` of `always` or `inherit` for
  a branch being made, and `init` or `clone` from a template
  (`init.templateDir`, `GIT_TEMPLATE_DIR`) that has files in it, whose
  hooks and rules nv would not copy. `diff.suppressBlankEmpty` and
  `status.relativePaths` are honoured. A refusal writes nothing first:
  the thirty-first round found a refused merge that had stored the files
  it merged, and a refused `rm` that had noted which directory the index
  is about. `nv git clone` reads the repository it copies by running Git's
  `log` there, under the user's configuration: a value that `log` dies of
  stops nv's clone where Git's goes on. Of
  `advice.*`, Git dies only of an advice it knows: 2.43's, asked of it,
  and eight that later Gits added by their release notes, which were not
  asked of a Git 2.56. They were read from Git 2.55's source (Ubuntu's
  `git_2.55.0.orig.tar.xz`) and the release notes in it (2.45 for the
  first two, 2.52 for the rewrite of the third's code), and checked
  against what Git 2.56.1 printed on the macOS CI; no Git 2.56 was run
  here.

## Sharing a directory with Git

`nv adopt <dir>` makes a Git repository's directory an nv workspace as
well: the history of the commit Git is on is imported, the files are left
alone, and one line (`.nv/`) is added to `.git/info/exclude`. Nothing else
of Git's is touched, and `nv adopt <dir> --undo` takes nv out again.
An undo refuses, naming each path and every state that holds it, if
any version of a file that a state of the workspace recorded (a snapshot,
a mark, what a restore kept, what was set aside, a commit) is neither in
the files nor anything Git can reach: a commit, a stash, a reflog or the
index. An object Git has and nothing of Git's names does not count, as
`git gc` removes it. Whether a version was a step the writer went past or
work Git wrote over is not something the bytes say, so an edit recorded
and then edited again before Git's commit is named too. `nv checkout
.nv/store <state> <new dir>` writes a named state out beside the files;
`--undo --drop` takes nv out all the same. Git is asked about the paths
alone first (`git log --all --reflog -- <paths>` and the index), and only
what is still unanswered by a walk of every object Git keeps.

An undo moves `.nv` into Git's directory (`.git/nv-undoing`) first, in one
rename, then puts `.git/info/exclude` back as it was found and removes what
nv recorded. Killed after the rename, nothing of nv's is in the files Git
sees, and the next `nv adopt <dir>` or `nv adopt <dir> --undo` finishes
the undo; until then the exclude file may still have nv's line.

An undo also refuses, `--drop` or not, and touches nothing:

- while another workspace stands on the store in `.nv` (one made by
  `nv checkout .nv/store <state> <dir>`, as the refusal above advises, or by
  `nv fork`): the undo names it, and goes ahead once it is removed. A
  workspace made by a build older than this one is not on the list the
  store keeps, and is not found by it;
- while a command of nv's was cut short in the middle of writing files (a
  restore, a sync): the next command of nv's finishes it, and the undo
  then goes ahead. A commit cut short with nv's `index.lock` left behind is
  finished by the undo itself, which removes the lock;
- where `.git` is on another file system than the files, as `.nv` cannot
  be moved into it in one rename; the refusal says how to take nv out by
  hand.

Nor does the list follow a workspace that was moved or copied. So the
undo also asks about every commit in the store that Git has no id for
and that the workspace here did not record: one another workspace made.
What such a commit holds that neither Git nor the files here have is
named as what only nv holds is, and the refusal says another workspace
made it; `--drop` takes it with the store. A workspace removed as
advised leaves its commits in the store, and nv cannot tell it from one
moved: after removing one that had committed, `--drop` is the way out.
A refused undo writes nothing, in `.nv` or elsewhere in the directory.

`nv adopt` refuses a directory that already has a `.nv` of its own, one
Git tracks or has staged, one with names nv does not give or with no
store of nv's in it, and a workspace of nv's own that Git was put beside
and that was never adopted: taking nv out removes that directory whole.

`.nv/` holds an empty Git repository of its own (`.nv/.git`: a `HEAD`, no
commit), made by `nv adopt` and, for a directory adopted before nv did
this, by the next command that follows Git. To Git, `.nv/` is then a
repository inside the working tree, and `git clean -fdx` (an everyday way
to drop build output) leaves it alone, as `git stash --all` does: each of
them took `.nv/` away before, and every snapshot and mark with it. Git
removes such a directory only when told twice, `git clean -ffdx`; there
`-e .nv` keeps it (`git clean -ffdx -e .nv`). Were the line in
`.git/info/exclude` lost, `git add -A` refuses (`'.nv/' does not have a
commit checked out`) instead of taking the store into Git. For the same
reason `git add -f .` and `git add -f -A`, which set the exclude line
aside, refuse with that message and stage nothing, where Git alone would
stage every ignored file; `git add -f` of the files themselves
(`git add -f build.log`) stages them as Git does.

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
  how the two stand without changing anything, and exits 0 only when they
  are in step and nothing is waiting to be finished: with a command cut
  short (a restore, a sync), it says so first, and exits 1.
- **`nv commit` is a commit by Git.** The paths that differ between the
  last commit and the recorded state are staged with `git add` and
  committed with `git commit`, from the files. So what
  `.git/info/exclude`, `core.excludesFile`, a clean filter or
  `core.autocrlf` keeps out or changes is kept out or changed; the author
  is Git's, and so is the signature where Git signs (`commit.gpgSign`;
  a checkpoint under `[commit] each` is Git's commit too); what nv makes
  of commits itself here, `nv rebuild` and `nv publish`, is refused under
  `commit.gpgSign` or `i18n.commitEncoding`, nothing changed (see
  `docs/limitations.md`); a `pre-commit` hook runs, may change what is committed, and
  its refusal is a refusal. The hook runs in the environment nv was
  given: the paths are handed to Git as pathspecs of their own taken
  literally (`:(literal)<path>`), not by setting `GIT_LITERAL_PATHSPECS`,
  which a hook's `git diff --cached -- '*.py'` would inherit and match
  nothing with. What the user's environment says of every pathspec
  (`GIT_LITERAL_PATHSPECS`, `GIT_GLOB_PATHSPECS`, `GIT_NOGLOB_PATHSPECS`,
  `GIT_ICASE_PATHSPECS`) is the commit's and its hooks', and not that of
  the Git commands nv runs to look, which name paths and nothing else
  (thirtieth round: with any of them set, `git check-ignore` refused and
  `nv commit` of a new file failed). The hooks are given, as
  `GIT_INDEX_FILE`, the whole path of the index the commit is made from,
  which is nv's own: Git's own `commit -a`, `-i` and `-o` give
  `pre-commit` the whole path of an index that is not `.git/index`
  either, and keep Git's index locked meanwhile, as nv does. Its
  `post-commit` is the exception (see "Not done" below). What Git and the
  hooks say is shown as they say it, and a job a hook leaves running in
  the background does not hold the command up. A
  `GIT_INDEX_FILE` that names another index than Git's own, given to
  `nv commit` where `GIT_DIR` names no other repository, is refused
  before anything is touched: the commit is made from Git's index, and
  the other one was left unread. nv's own look at the files reads the same exclude files,
  `core.autocrlf` and `core.fileMode` (where it is false, a file's
  executable bit is not a change, and a new file is not executable, as
  Git has it). A tree from Git may hold a file of mode `100664`, which
  older Git wrote and Git still reads as `100644`: nv reads it the same
  way, so such a file is not a change until it is made executable, and
  its mode is kept as it was in what nv writes back (sixty-first round:
  every such file was listed as changed). What nv records of a file is the file: one Git stores
  through a clean filter (a token replaced, outputs stripped) is recorded
  with the bytes on disk, and going back to a state gives them back. Where
  a filter may be configured (a `[filter` section in the repository's, the
  user's or the system's configuration, in the environment, or a file any
  of them includes, which is not followed and is taken as one), nv asks
  Git which files are as committed after following a commit, and notes
  those whose bytes are not the commit's (`.nv/git-same`, by the ids of
  both), as it does for files Git found nothing to commit in once Git has
  said, by `git diff`, that they are the commit's: `nv status`,
  `nv since <dir> base` and `nv commit` do not call them changed, as Git
  does not. Each time the note is read, Git is asked again, of its files
  alone, which differ from its commit (`git diff HEAD`), and a file Git
  says differs is a change: so the note follows Git's rules as they are
  now, the filters and line endings of every configuration, their
  attributes, and what a filter reads beyond them (a script it runs), and
  as Git does, it takes a file nothing touched as its index has it.
  Reading the note costs one Git process (and the filter, for a file that
  was touched), and following a commit where a filter may be configured
  two more (a global Git LFS is one); neither is measured.
- **What the user staged is the user's.** If the user has staged nothing,
  the commit is the plain one of the whole index. If they have, it is a
  commit of nv's paths only (`--only`), and their staging is left. A
  file whose removal the user staged while it is still on disk
  (`git rm --cached`, or a `git reset --soft` to a commit whose file the
  index lacks) is not tracked, and whether it is is theirs to say: what
  nv recorded of it is not published over that. `nv commit` names it,
  publishes the rest, and fails when it is all there is, rather than say
  there is nothing to commit while `nv status` says it is recorded and
  not published; `git add` of it, then `nv commit`, publishes it. A file
  Git's rules leave out (`git rm --cached`, then a line in `.gitignore`)
  is the exception: its removal is published with the rest, as
  `git commit` would publish it, also when it is all there is, and the
  file stays on disk. `nv status` and `nv since <dir> base` list that
  removal before the commit publishes it (thirty-first round: they did
  not); to say so they ask Git what is staged once each time Git's
  index changes, and note what it said (`.nv/git-removals-staged`): on
  10,000 files, `git diff --cached` costs 4.3 ms where `nv status`
  takes 16 to 33 ms. The
  commit is built in an index of nv's own, a copy of Git's; Git's index
  is touched only once a commit exists, to be brought up to it. So if no
  commit comes of it (a hook said no, Git would not add a path, nv was
  killed), Git's index was never changed. Where nv's index then becomes
  Git's, it names nothing the repository lacks: what a hook staged in it
  after the commit is kept where the repository has its object, and
  taken back to the commit's where it does not (thirtieth round: a
  `post-commit` hook that committed in another repository, `cd ../mirror
  && git add m`, staged the mirror's file in it, and Git's index then
  named a blob `git fsck` called missing, and refused the next commit).
  The index's own record of its trees says, from the file alone, that no
  hook staged anything; only where it does not is Git asked. Bringing
  Git's index up to a commit is a reset of its paths, of the index alone:
  ORIG_HEAD stays as the user's last reset, merge or rebase left it
  (thirtieth round: a reset of no paths wrote it over). A file staged in part is
  refused by name: which of its lines go in is the user's to say. A
  commit refused, by a hook or for such a file, leaves Git's index file
  as it was, byte for byte: the Git commands nv runs only to look take no
  optional lock (`GIT_OPTIONAL_LOCKS=0`), and where `git diff` would note
  the times of files it found unchanged in the index all the same, nv
  asks `git status` instead. A
  removal or a rename made with `git rm` or `git mv` is published like
  any other change. (Staging in Git's own index first, as an earlier
  version did, left nv's staging behind whenever nv was killed, and the
  Git it had started went on staging after it; nothing could then tell
  that staging from the user's.)
- **nv keeps out of what Git is in the middle of.** During a merge, a
  rebase, a cherry-pick or a revert that stopped (or a series of them,
  stopped and settled, that Git has not been told to `--continue`), `nv
  commit` refuses before touching anything, and says to conclude or abort
  it with Git. A
  commit made around a stopped merge would lose what the index says is
  settled; a reviewer showed the merge then concluding without the other
  side's files. Recording (`snapshot`, `mark`) goes on working; `restore`
  refuses too, since the files it would write back are what Git brought in,
  and the commit that concludes it would undo them (forty-eighth round).
  The same holds where Git brought work in and left no `MERGE_HEAD`: a
  squash merge, stopped or not, until it is committed or reset, and a
  conflict Git's index holds unsettled after a `cherry-pick -n` or a
  `stash pop` (forty-ninth round). A `cherry-pick -n` that applied cleanly
  is only staging, which Git does not tell apart from the user's, and is
  not refused.
- **A file Git stopped tracking stays untracked.** After `git rm --cached`
  and a commit, or `git reset HEAD~1` of the commit that added a file, the
  file is on disk and in no commit or index of Git's; nv takes it for
  untracked too, and `nv commit` (with `--recorded` and `--tracked` as
  well) does not publish it again (forty-ninth round). nv notes it
  (`.nv/git-untracked`, one anchored rule a line, read beside
  `.nv/exclude`), so that a look at every file leaves it out too, as
  does a state that had an edit of it recorded before Git let go of it,
  and `status` and `restore` treat it as the untracked file it is
  (fiftieth round: a plain `nv commit`, or a `--recorded` one after such
  an edit, published it again, also after `nv commit` had said to
  `git commit` its removal and the developer had). Once Git's index has
  it again (`git add`), it is out of the note at the next move of Git's
  that nv follows, and tracked like any other file. A change to the note
  is a change to the rules of what is left out: the next `--recorded`
  command looks at every file once. A file is taken for one Git stopped
  tracking when Git had it where the two last agreed, whatever it holds
  now: written again before nv looked, or removed in nv and put back by
  Git (fifty-first round: those were published again). Where what the
  file holds then is not what Git had, nobody but nv has it: Git let go
  of it, or took it away (`git rm`, a switch to a branch without it) and
  a writer wrote it again before nv followed, and the next `git reset
  --hard` or `git switch -f` writes over it. nv keeps it, as a state of
  its own on the one the workspace stands on, never published, and says
  so with the state's id and the `nv checkout` that writes it out
  (fifty-second round: it was in no state, and a reset took it). So is
  every later write a writer reports to it (the hook, the watcher,
  `nv record`), where it is not what was last kept, and the hook tells
  the session so (fifty-third round: the second write was in no state,
  and `git switch -f` took it). A look at every file (`nv snapshot`
  with nothing reported, a shell command's hook, a watcher's first look)
  reads and hashes each such file too and keeps it the same way, so a
  write nobody named is found by the next such look (fifty-fourth round:
  a shell command's write, and one made while the watcher was down,
  were in no state, and `git reset --hard` took them). A `--recorded`
  command does not look at files nobody reported. The note outranks the
  `.gitignore` files: a `!` rule for the file does not make Git track it
  again, and does not make nv publish it (sixty-sixth round: `*.log` and
  `!keep.log`, or `!keep.log` alone, and `keep.log` was published by
  every commit after a write to it). A file Git added and stopped
  tracking in commits nv takes in at once (no command of nv's that
  follows Git ran between them; `nv status` only looks) is one too:
  the commits on Git's first-parent line since the two last agreed are
  read, 256 at most, for the files they set (sixty-sixth round: it was
  taken for a new file, and published again). What nv does not see is a
  commit made and undone with Git between two nv commands, or one on a
  line HEAD is no longer on (`git reset HEAD~2` and a commit): the file
  is then a new file like any other. Nor can a name with a newline be
  noted.
- **A file Git's index has is tracked, whatever the rules say.** One that
  `git add -f` put there, or a soft reset left there, and that a rule of
  what is left out matches, is looked at as Git's `commit -a` would: a
  reported write to it is recorded, and published as staged (fifty-first
  round: such a write was in no state, and `git checkout` lost it). Git
  is asked only where something is staged, and only about such paths.
- **No publishing during a squash merge either.** `git merge --squash`
  leaves no `MERGE_HEAD`, applied clean or not; `nv commit` waits until
  Git's commit or a reset ends it, as `restore` does (fifty-first round:
  it published the squash under the agent's message).
- **What nv recorded survives whatever Git does.** After
  `git reset --hard`, `nv restore <dir> '~0'` brings back the state
  recorded before it; a mark made before a rebase still names its state.
- **A commit nv cannot take in is followed all the same.** Git takes
  names that no tree of nv's may have: `.nv` in any case, `.nv.`, or a
  path longer than 1,024 bytes (see "What must hold"). A Git commit that
  has one, or stands on one that has, is not imported: nothing of it is
  written to the store, which would then hold a tree nothing reads
  again. nv stands on it instead (`.nv/git-standing`): its own commit
  for it is private, has the commit's other files and no Git id, and
  is made from what changed between the two Git commits
  (`git diff-tree`), as a commit taken in is. The paths nv cannot have
  are left out of what it records: `status`, `since`, snapshots and the
  watcher do not list them, `restore` neither writes nor removes them,
  and `nv commit`, made by Git from the files, leaves them in Git's
  commit as they are. Recording, marks, restores and `nv commit` go on;
  the command that began to stand says so, and `nv check` says what nv
  could not take in and how to get past it (take the name out of the
  history with Git, or move Git to a commit before it; nv then takes in
  the rest). What needs the history to be nv's (`push`, `sync`,
  `publish`, `export`, `link`, `unlink`, `links --update`, `rebuild`)
  is refused, and touches nothing. Each commit of Git's stood on is
  noted with nv's commit for it (`.nv/git-stood/<id>`), apart from the
  map of Git's ids: back on it, after a commit and a `git reset`, nv
  stands on the same commit of its own, and a mark made there is
  somewhere to go again. That commit is never a move of nv's for Git to
  be brought along to, nor one given to Git under a name, whatever a
  command killed on its way left. The watcher, and `nv watch --stop`,
  follow Git before they look, as a command does. Before the
  thirty-first round, one raw commit of `t/.NV` stopped every command of
  nv's in the directory for good, and adopting it again failed. A file
  of such a name that Git has in its index and not in its commit
  (`git reset --soft` of the commit that added it) is Git's in the same
  way: left out of what nv records, never written or removed by nv, and
  left staged by `nv commit`; `nv status` says so. Before the
  thirty-second round every command that records refused it.

The one way nv moves first is `nv sync`, which brings commits from a
server; Git's branch, and its index for the paths that changed, are then
brought along in the same command. Git's index lock is held from the look
at what Git has staged to the move of Git's branch, which is longer than
`git pull` holds it (Git lets go of its index before its branch moves): a
`git add` or `git commit` meanwhile is refused by Git, and its version
stays on disk. A Git command that takes no index lock (`git reset
--soft`, `git update-ref`, a commit with another `GIT_INDEX_FILE`) is not
held off: the move of Git's branch is then refused, with Git's own
"cannot lock ref" message, and the next command takes Git's move in. The branch moves only from where it was when the
lock was taken; a commit of Git's made before is taken in by the next
command, and Git brought along then (ninetieth round: a `git add` in the
gap was replaced by nv's version, and a `git commit` was left on no
branch). A commit of Git's made while a push catches up, before the lock,
on top of what the push handed to Git and named `refs/nv/mirroring`, is
the user's on what the workspace published, not a revert of the ref's
change: the next push or sync keeps the ref's change under it
(ninety-first round: the next push took the ref's change back, also after
a push killed holding the lock, whose lock the user removed).

A workspace publishes from one branch: the one Git is on when it is
joined to its ref (`nv remote`), noted in `.nv/publishes-from` (with Git
on no branch, no branch). While Git is on another branch, or on none,
`nv push`, `nv sync`, `nv publish`, and `nv restore <dir> before-sync` or
`pushed`, are refused with exit 2 before anything is touched, naming the
branch Git is on, the one the workspace publishes from, and the ref:
Git's own `git push` from a branch goes to the branch of its name, or is
refused for want of one, and its `git pull` there does not bring in
another branch's. `nv status`, `nv pending` and `nv check` say so in a
line. What is committed on the other branch is Git's affair: `nv commit`
there is Git's commit on that branch, as `git commit` is, and the ref
never sees it. `git switch <branch>` back, and the commands go ahead;
`nv remote <dir> <url> <ref>` run on the other branch has the workspace
publish from that branch, to that ref, from then on (a ref of its own
leaves the first as it is). A branch renamed (`git branch -m`) is another
branch until `nv remote` is run on it. A workspace joined before the
branch was noted publishes from the branch of its ref's name, where Git
has one, and otherwise from the branch its next push or sync is made on,
which is noted then. With no Git beside it the same holds of the branch
`nv git` is on (`nv clone` notes the ref's). Before the thirty-second
round's review (mizchi/newvcs#94), `nv push` from a local branch
`experiment` put its commit on the shared `main`, and `nv pending` had
said nothing was waiting; reading the branch costs two small files read,
and only where the workspace has a ref.

A commit Git makes while `nv restore` writes the files (after the restore
last looked at Git, before its last file is in place: `git commit`, an
amend, `commit -a`) is the later word. The restore notes the files it wrote
(`.nv/git-restored-over`) before it says it is done, and the follow that
takes Git's commit in puts back, as Git's commit has them, those of them
Git's commit changed that are still as the restore wrote them; it says
which. The state restored to still has them as it had them, and what was
on disk before the restore is kept as always (sixty-eighth round: the
restore left its files over the commit, and the next `nv commit` published
a revert of the user's commit that nobody asked for). A Git move found
before the first file is written refuses the restore, as before.

A commit the step makes after the command that started it was killed is
the workspace's own: the step notes which commit it made, on which
(`.nv/git-published`), and the next command takes it in as a commit of
the workspace, not as a move Git made on its own, after waiting for a
step that is still running. States recorded before it, since the last
sync, are still somewhere `nv restore` goes (sixteenth round: taken for
Git's, it put every one of them out of reach); one from before the last
sync is not, as anywhere, and `before-sync` is how a sync is undone.

Which commit is nv's is what Git says: the line `git commit` prints last
(`[main 1a2b3c4] subject`) names it, and a commit a developer or a hook
made in the meantime is not taken for it. Where Git said nothing (it was
stopped, or the step was killed), nv's commit is the first since the step
began under nv's message, or one of nothing but nv's paths as the files
are. A commit Git refused, after a pre-commit hook committed nv's paths
itself from the index it was handed, is nv's on the same terms. Git's
index after the commit is the one Git wrote: Git writes the index it was
handed, with what post-commit hooks staged, committed or amended, and that
takes the place of Git's, as it would in a `git commit` the user ran;
where Git did not write it, Git's index is brought up to the commit. Killed
before that, the next nv command, or `nv reconcile .`, does it from the
note (`.nv/git-publishing`), which names that index.

Killing `nv commit` at a random moment a hundred times, in a test, leaves
Git's history and `fsck` clean every time, and the next `nv commit`
publishes what was left. The content is staged before it is committed for
that reason: Git's partial commit brings the real index up to date last,
and a process killed before that would leave the index behind the commit.
What a kill between the two does leave is the changed paths staged in nv's
own index and not committed; Git's index is not changed by it.

On oxc: `nv adopt` takes 20 s, nearly all of it importing 20,876 commits,
and adds a 252 MB store beside a 283 MB `.git`. That is the price of
admission and it is paid once; `--undo` took 10 ms (measured before it
looked for what only nv holds, which reads the workspace's log and asks Git
up to three times, the last of them a walk of every object Git keeps where
a recorded version is in Git but not at its path).

Not done here: a Git worktree or submodule (`.git` as a file) is not
recognised. A file marked `skip-worktree` or `assume-unchanged` that nv
recorded an edit of stops `nv commit`, which names it (Git would not
commit it, and nv does not leave it out unsaid), and a sync whose ref
changed such a file while it holds an edit Git does not see is refused
with nothing touched, as Git's `pull` is (sixtieth round: the sync
merged the edit, took the flag off, and the next commit, made for another
file, published the edit). A sync keeps the two flags on the files it writes; one killed between
writing Git's index and setting them again leaves the flags off, which
`git ls-files -v` shows. Too late to refuse is a push that lands on a
newer tip which changed such a file: it catches up as any push does, the
file is merged on disk and Git is still told to leave it, so the merged
edit is in no commit until the flag is taken off (sixty-first round,
where it was found; refusing the push after it landed would leave the
ref ahead of the workspace). A sync that finds Git on another branch
than the one the workspace publishes from, because Git was switched
while it wrote, does not bring Git along: the workspace stands on the
ref's commit, Git's branches are left as they were, and switching back
lets any command of nv's bring Git along there (sixty-first round: the
branch switched to was moved to the ref's commit). Files a sparse checkout keeps out of
the tree are not taken for files removed. An adoption that was cut short
is finished by running `nv adopt` again, and Git is told to ignore `.nv/`
before anything is imported. `nv status` and `nv pending` do not
take Git's moves in, because looking changes nothing; each says when Git
has moved, and what it then lists is against the commit nv knows
(`pending` took them in until the thirtieth round). Where the commit Git
is on is one a publishing of nv's made and did not live to take in, they
and `nv check` say that, and not that Git moved, and they name a lock on
Git's index such a publishing left.
A `post-commit` hook runs inside Git's commit, and so before nv has
made Git's index the commit's and let go of its lock: it is given nv's
index as `GIT_INDEX_FILE`, where Git's own commit gives `post-commit`
`.git/index`, brought up and unlocked. What it stages there is kept, as
above; a hook that stages in Git's index itself (`unset GIT_INDEX_FILE;
git add built.txt`) is refused by the lock and its staging is lost, and
one that commits in another repository with the index it was given
fails there (the mirror's commit is not made) where under `git commit`
it is. Doing as Git does would need Git's index to hold nv's staging
before the commit exists (Git's own commit has it there from the
start), or nv to run that hook itself after Git's commit; the first is
what nv keeps from, so that a commit refused or killed leaves Git's
index the user's, and Git has no way to leave out one hook of a commit. Only the history behind the commit Git is on is imported, and
more when Git goes elsewhere. A file stored through a filter whose bytes
are not the commit's is taken for the commit's only once Git has said so
(after a commit, or when Git found nothing to commit in it): until then
`nv status` lists it, where Git would run the filter and call it the
same. A Git command nv starts that writes Git's index (`git add`, `git
reset`) runs a `post-index-change` hook with `GIT_NO_LAZY_FETCH=1` in its
environment; the commit's own hooks run without it. Of Git's configuration the system's file, `include.path`, every
kind of `includeIf` Git 2.43 has, `GIT_CONFIG_COUNT` and `GIT_CONFIG_PARAMETERS` are read.
