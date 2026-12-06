# crash-states.py

A crash-consistency explorer for nv, after ALICE (Pillai et al., OSDI 2014) and
CrashMonkey. nv is built for a process killed at any moment, where every finished
system call survives. This tool asks what happens when the machine crashes instead
and writes the kernel had not put on disk are lost or land out of order.

```
tools/crash-states.py run                                   # every scenario, every model
tools/crash-states.py run --scenario restore --model ext4-ordered --states 300
tools/crash-states.py run --scenario restore --model ext4-ordered --seed 1 --states 150 \
    --only 17 --keep --reuse -v                             # one state, kept, with its transcript
tools/crash-states.py ops restore                           # the operations of the last recording
```

`--reuse` checks the recording kept under `--scratch` (default `~/.cache/nv-crash-states`,
or under `$XDG_CACHE_HOME`) instead of recording again, and fails if there is none. The
recording is JSON, read back only from a directory of the user's that nobody else may
write. A recording whose replay does not give what the command left on disk is not
explored (the trace missed something; `ops` shows it). A state number belongs to one recording and one seed: a
new recording can differ by a write or two (threads, timing), and the same seed then
picks other states. The push and sync scenarios need the local server
(`NV_SERVER`, default `http://localhost:8799`; `NV_TOKEN`).

The push scenario takes the server to have the push from the write that completes the
request's body (its headers may come in several writes); a recording in which no whole
request is found applies none of the checks that assume the push landed. Those readings
are tested by `python3 -m unittest discover -s tools -p 'test_crash_states.py'`.

## What it does

1. **Record.** Builds a small workspace with the binary (three files, two commits, a
   mark, and edits not yet recorded), copies it, and runs one command under
   `strace -f -y -xx`.
2. **Rebuild.** Turns the trace into logical operations on the workspace and its store:
   creat, mkdir, rmdir, rename, link, unlink, symlink; write at an offset, truncate;
   fsync of a file or a directory. A clone (`FICLONE`, `copy_file_range`, `sendfile`) is
   a write of the source's bytes at that moment. The rebuild is checked: replaying
   every operation onto the copy must give what is on disk after the real run.
3. **Generate** crash states: a crash point plus which issued operations persisted.
4. **Check** each in a scratch copy, with the tool's own invariants as the oracle.

## Persistence models

- `kill`: every operation before the crash point persisted. Every prefix is checked.
  nv is built for this; a finding here is a bug in nv or in this tool.
- `ext4-ordered`: ext4, `data=ordered`, delayed allocation, `auto_da_alloc` (the
  defaults, and this machine's `/`).
  - Directory operations persist in program order, as a prefix (one journal).
  - Each file's data persists as a prefix of its writes, and may lag behind later
    directory operations: with delayed allocation, blocks are allocated at writeback,
    up to 30 s later, while the journal commits every 5 s.
  - Data never persists ahead of a directory operation made before it: an extending
    write is durable only when the transaction that allocates its blocks commits, and
    that transaction is opened after the write and committed after every earlier one.
  - `auto_da_alloc` (Documentation/admin-guide/ext4.rst): a rename onto an existing
    file carries the renamed file's data (fs/ext4/namei.c allocates the delayed blocks
    when `new.inode` exists). A rename onto a new name carries nothing. A truncate to 0
    then close does the same.
  - fsync of a file persists its data and, since ext4 commits the running transaction,
    every earlier directory operation; fsync of a directory likewise.
  - Optionally (`--zero-prob`) a file keeps its new size with zeros. `data=ordered` is
    meant to prevent this, so findings that need it are marked `[needs zeros]`; treat
    them as a guess.
- `weak`: POSIX at its weakest, or APFS without `F_FULLFSYNC`. Each operation not made
  durable may or may not persist, independently. Only dependencies are kept (a rename
  with what made its source, an entry with its directory's mkdir). A file's writes
  persist as a prefix, possibly with zeros after. fsync of a file makes its writes
  durable (not its name); fsync of a directory makes its entries durable.

## The oracle

- **Names**: every ref, `roots.map` and `git.map` record, `base`/`head`/`pushed` of
  `.nv/workspace`, `.nv/oplog`, marks and notes name an object `objects.seg` has (the
  segment is scanned as nv's `scan` does).
- **Looking**: `nv status --unrecorded` saying nothing changed, or `nv since . <id>` saying nothing
  differs, while the files differ from that state in the run that did not crash.
- **Going back** (in a copy): `nv restore . <id>` to each logged id gives the files the
  same restore gave in the uncrashed run; a state from before the command still
  restores; every file the workspace had before the command is on disk or comes back.
- **Carrying on**: `nv sync` (where there is a server), `nv snapshot`, an edit,
  `nv snapshot`, `nv commit`, `nv verify`; the new snapshots restore to what they
  recorded; what was on disk at the crash is still on disk or in a logged state;
  `nv status` works at the end (else `stuck`).
- **Notes**: a note that exists but is empty or unreadable is reported; recording past
  it is reported. A refusal that names its remedy (`nv sync <dir>`, `nv restore <dir>
  …`) is followed once, as a user would.
- **Push**: the crash comes after the request was sent (the server has it). While the
  workspace has not heard, `nv restore . pushed` must refuse (it does with the note
  whole); setting aside a commit the ref has is reported, as is `nv pending` listing a
  commit the server has after `nv sync`.
- **Sync**: after `nv sync` finishes one that was cut short, the files must be those of
  the sync that did not crash.

## Limits

- Materialized files are written fresh: new ctimes, and `.nv/index.root` names another
  directory, so nv reads every file again. A crash that leaves a file the index's size,
  mtime and ctime with zeros in it cannot be shown this way.
- Within a file, writes persist as a prefix; page-granular reordering is not modelled.
- The client crashes; the server is taken as durable.
