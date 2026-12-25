//! A directory that is a Git repository and an nv workspace at once.
//!
//! There Git is Git. Its commands, index, configuration and hooks are its
//! own: `nv git` in such a directory runs Git, and nothing of nv's stands in
//! Git's way. A hook that stopped Git from moving a branch would stop it
//! after it had rewritten the files, which is worse than letting it move.
//!
//! So nv follows. It writes down the state in which the two last agreed
//! (`.nv/git-synced`), and a command of its own that finds Git elsewhere
//! takes Git's commits in, with their ids, before it does anything. Its
//! snapshots are nobody's business but the workspace's and never reach Git;
//! `nv commit` publishes them by having Git make the commit, from the files,
//! so that what is excluded, filtered, signed or refused is so by Git's
//! rules and nobody else's.
//!
//! The one way nv moves first is by catching up with a server (`nv sync`).
//! Git is then brought along (`mirror`).

use std::path::{Path, PathBuf};

use crate::commit::{Commit, root_of};
use crate::git::{git, git_id_of};
use crate::manifest::Entry;
use crate::store::Store;
use crate::workspace::{self, Look, Workspace};
use crate::{Id, Result, hex, unhex};

/// What `eval \"$(nv shell-init)\"` defines, for bash and zsh.
pub const SHELL_INIT: &str = r#"# Inside an nv workspace, `git` is nv. Elsewhere, and with NV_GIT=raw, it is Git.
git() {
  if [ "${NV_GIT:-}" != raw ]; then
    _nv_dir=$PWD
    while :; do
      if [ -f "$_nv_dir/.nv/workspace" ]; then
        command nv git "$@"
        _nv_status=$?
        if [ "$_nv_status" -eq 125 ]; then
          echo "nv: to run the real Git here all the same: NV_GIT=raw git $*" >&2
        fi
        unset _nv_dir
        return "$_nv_status"
      fi
      if [ -e "$_nv_dir/.git" ] || [ -z "$_nv_dir" ]; then
        break
      fi
      _nv_dir=${_nv_dir%/*}
    done
    unset _nv_dir
  fi
  command git "$@"
}
"#;

/// Where the two were when they last agreed: Git's commit, the branch, nv's commit.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct Point {
  git: Option<String>,
  branch: Option<String>,
  nv: Option<Id>,
}

fn meta(root: &Path, name: &str) -> PathBuf {
  root.join(".nv").join(name)
}

/// Whether a Git repository has its directory here.
/// Whether what Git is configured to do with files applies here: Git shares the directory, or
/// the workspace is one `nv git` answers for, where the user's own configuration is Git's to them.
pub fn as_git(root: &Path) -> bool {
  shared(root) || root.join(".nv").join("git-head").exists()
}

pub fn shared(root: &Path) -> bool {
  root.join(".git").is_dir()
}

/// The note `nv adopt` writes before anything else it writes, and takes away once it is done: an
/// adoption cut short leaves a workspace whose index and files say less than the adoption would
/// have, and nothing is recorded until `nv adopt` again finishes it (ninety-seventh round: killed
/// once it had saved nv's index, the next `nv commit` left out the removals not yet committed, and
/// nothing said the adoption was cut short). Kept in Git's directory, where nv's is made after it.
pub fn adopting(root: &Path) -> PathBuf {
  root.join(".git").join("nv-adopting")
}

fn read_point(root: &Path) -> Option<Point> {
  let text = std::fs::read_to_string(meta(root, "git-synced")).ok()?;
  let mut fields = text.split_whitespace().map(|f| Some(f).filter(|f| *f != "-"));
  Some(Point {
    git: fields.next()?.map(str::to_string),
    branch: fields.next()?.map(str::to_string),
    nv: fields.next()?.and_then(unhex).and_then(|b| Id::try_from(b).ok()),
  })
}

fn write_point(root: &Path, point: &Point) -> Result<()> {
  let or_dash = |field: Option<String>| field.unwrap_or_else(|| "-".into());
  let text = format!("{} {} {}\n", or_dash(point.git.clone()), or_dash(point.branch.clone()), or_dash(point.nv.map(|id| hex(&id))));
  crate::write_whole(&meta(root, "git-synced"), text)
}

/// Where Git is, where Git shares the directory: its branch and commit, read from its files.
/// Whether Git's commit is not the one the two last agreed on, where nothing of Git's is under
/// way: a move of Git's made after the command took Git's moves in.
pub(crate) fn moved_since_agreed(root: &Path) -> bool {
  shared(root) && bringing_in(root).is_none() && read_point(root).is_some_and(|point| point.git != git_head(root).1)
}

pub(crate) fn where_git_is(root: &Path) -> Option<(Option<String>, Option<String>)> {
  shared(root).then(|| git_head(root))
}

/// Git's branch and commit, read from its files: no process is started.
/// The branch is `None` when Git is on no branch.
fn git_head(root: &Path) -> (Option<String>, Option<String>) {
  let dir = root.join(".git");
  let head = std::fs::read_to_string(dir.join("HEAD")).unwrap_or_default();
  let Some(name) = head.trim().strip_prefix("ref: ") else {
    return (None, Some(head.trim().to_string()).filter(|h| h.len() == 40));
  };
  let branch = name.strip_prefix("refs/heads/").map(str::to_string);
  if let Ok(oid) = std::fs::read_to_string(dir.join(name)) {
    return (branch, Some(oid.trim().to_string()));
  }
  let packed = std::fs::read_to_string(dir.join("packed-refs")).unwrap_or_default();
  let oid = packed.lines().find_map(|line| line.strip_suffix(name).and_then(|oid| oid.strip_suffix(' '))).map(str::to_string);
  (branch, oid)
}

/// Which side has moved since the two last agreed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Drift {
  InStep,
  /// Only nv moved, by catching up with a server: Git can be brought along.
  NvMoved,
  /// Only Git moved, to this commit if it has one: nv takes it in.
  GitMoved(Option<String>),
  BothMoved(Option<String>),
}

/// `None` for a workspace with no Git repository in its directory, or one never joined to it.
/// Reads two small files of each side and starts nothing.
pub fn drift(ws: &Workspace) -> Option<Drift> {
  if !shared(&ws.root) {
    return None;
  }
  let point = read_point(&ws.root)?;
  let (_, oid) = git_head(&ws.root);
  // Which branch Git is on is Git's affair: the two agree when they are on the same commit.
  let git_moved = oid != point.git;
  let nv_moved = ws.base != point.nv;
  Some(match (git_moved, nv_moved) {
    (false, false) => Drift::InStep,
    (false, true) => Drift::NvMoved,
    (true, false) => Drift::GitMoved(oid),
    (true, true) => Drift::BothMoved(oid),
  })
}

fn run_git(root: &Path, args: &[&str]) -> Result<String> {
  let out = git(root).args(args).output().map_err(|e| format!("cannot run git: {e}"))?;
  if !out.status.success() {
    return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
  }
  Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The lines of commits that merges about to be sent flattened brought in are kept in Git under
/// names of nv's (`refs/nv/merged/<commit>`). Once the merge is on the ref as one commit and Git
/// is brought along to it, no branch of Git's may hold that line any more; what Git committed is
/// not dropped for that. Made before the push is sent: a kill in between leaves a name too many.
pub fn keep_merged(store: &mut Store, root: &Path, commits: &[Id]) -> Result<usize> {
  let mut kept = 0;
  for id in commits {
    // One Git never had came from a server, and is nothing of Git's to lose.
    if let Some(oid) = store.git_of(id) {
      run_git(
        root,
        &["update-ref", "-m", "nv: a line merged, and pushed as one commit", &format!("refs/nv/merged/{}", hex(&oid)), &hex(&oid)],
      )?;
      kept += 1;
    }
  }
  Ok(kept)
}

/// How many commits of Git's line a follow reads for files Git set and let go of since the two
/// last agreed: past that, a move is taken in as before, by where the two stand.
const SET_SINCE_MAX: usize = 256;

/// The files the commits on the first-parent line from `tip` back to `was` set, each as the
/// newest of them set it: what Git had since the two last agreed. Directories set whole are not
/// files Git tracks, and are left out. Empty where `was` is not on that line within
/// `SET_SINCE_MAX` commits.
fn set_since(store: &mut Store, tip: Id, was: Id) -> Result<std::collections::HashMap<Vec<u8>, Entry>> {
  let mut set = std::collections::HashMap::new();
  let mut at = tip;
  for _ in 0..SET_SINCE_MAX {
    if at == was {
      return Ok(set);
    }
    let commit = Commit::load(store, &at)?;
    for (path, entry) in &commit.changes {
      if let Some(entry) = entry
        && !entry.is_dir()
      {
        set.entry(path.clone()).or_insert(*entry);
      }
    }
    let Some(&parent) = commit.parents.first() else { break };
    at = parent;
  }
  Ok(std::collections::HashMap::new())
}

/// Where the first-parent lines of `a` and `b` meet, looked for 256 commits back on each.
fn first_parents_meet(store: &mut Store, a: Id, b: Id) -> Result<Option<Id>> {
  let line = |store: &mut Store, from: Id| -> Result<Vec<Id>> {
    let mut line = vec![from];
    while line.len() < 256 {
      match Commit::parents_of(store, line.last().expect("not empty"))?.first() {
        Some(&parent) => line.push(parent),
        None => break,
      }
    }
    Ok(line)
  };
  let of_b: std::collections::HashSet<Id> = line(store, b)?.into_iter().collect();
  Ok(line(store, a)?.into_iter().find(|id| of_b.contains(id)))
}

/// Whether the last thing the workspace did, snapshots aside, was to set aside its own commits
/// with `wanted` among them (`nv restore <dir> pushed`): going back from there is what was asked
/// for, and a commit of Git's that takes it in reverts nobody else's work (eighty-third round: cut
/// short before Git was brought along, the commit the writer made of `git status` was taken for
/// a revert nobody asked for, and the push published what was set aside).
fn set_aside_over(store: &mut Store, ws: &Workspace, wanted: Id) -> Result<bool> {
  let operations = ws.operations();
  let Some((_, what, id)) = operations.iter().rev().find(|(_, what, _)| what != "snapshot") else { return Ok(false) };
  if what != "set-aside" {
    return Ok(false);
  }
  let Some(kept) = crate::unhex(id).and_then(|b| Id::try_from(b.as_slice()).ok()) else { return Ok(false) };
  holds(store, kept, wanted)
}

/// Whether Git's commit `theirs` stands on some of what nv went back over from `was` to `mine`:
/// on `was` itself, or on a commit below it that `mine` does not have (ninety-fourth round: after
/// `before-sync` was cut short, Git was moved back onto the ref's commit itself and committed,
/// and the files nv had written, a revert of that commit, were published).
/// Whether Git's commit has, at a path where it is not what nv took the files for and the file is
/// still as nv noted it, what the point the two last agreed had and nv's own state has not: a
/// commit made from Git's index as it was before nv went back, wherever Git's branch was moved to
/// first (ninety-fifth round: `git reset --soft` to the commit `before-sync` went back to, or to
/// the root, then a commit; Git's commit took the ref's change in, and the files the restore
/// wrote, left on disk, were committed next as a revert of it).
fn took_in_what_went_back(store: &mut Store, differ: &[crate::manifest::Change], mine: Id, was: Id, theirs: Id) -> Result<bool> {
  // A commit Git made, not a move back onto one either side has: after `git reset HEAD~1` over a
  // commit nv was taking in, the file still holds the developer's edit, and is theirs to commit.
  if holds(store, was, theirs)? || holds(store, mine, theirs)? {
    return Ok(false);
  }
  let (agreed, own, git_has) = (root_of(store, &was)?, root_of(store, &mine)?, root_of(store, &theirs)?);
  for (path, _) in differ {
    let at = |store: &mut Store, root: Option<Id>| root.map_or(Ok(None), |at| crate::manifest::lookup(store, at, path));
    let (before, now, committed) = (at(store, agreed)?, at(store, own)?, at(store, git_has)?);
    if committed == before && committed != now {
      return Ok(true);
    }
  }
  Ok(false)
}

/// Whether the point the two last agreed has a commit nv's line has neither nor made again: what a
/// going back went back over. A catching up that put the workspace's own commits on the ref's made
/// each of them again, and went over nothing (ninety-fifth round: a sync killed once it had moved
/// Git, then a merge of the workspace's own commit as it was before the sync, was taken for a
/// going back, and the ref's change was put back as it was before and published).
/// Only a commit of nv's line that the point the two last agreed does not have is one made again:
/// one it has is history both share, whatever it says (found running the hundredth round's tests
/// under load: an earlier commit of the other writer's that said all the ref's change says, same
/// author, second and message, was taken for the ref's change made again, and the revert was
/// published unsaid).
fn went_back_over_any(store: &mut Store, mine: Id, was: Id) -> Result<bool> {
  let mut line = Vec::new();
  let mut at = Some(mine);
  while let Some(id) = at {
    if line.len() >= 256 || holds(store, was, id)? {
      break;
    }
    let commit = Commit::load(store, &id)?;
    at = commit.parents.first().copied();
    line.push(commit);
  }
  let mut at = Some(was);
  for _ in 0..256 {
    let Some(id) = at else { return Ok(false) };
    if holds(store, mine, id)? {
      return Ok(false);
    }
    let commit = Commit::load(store, &id)?;
    if !line.iter().any(|again| workspace::made_again_as(&commit, again)) {
      return Ok(true);
    }
    at = commit.parents.first().copied();
  }
  Ok(true)
}

fn stands_on_what_went_back(store: &mut Store, mine: Id, theirs: Id, was: Id) -> Result<bool> {
  if holds(store, theirs, was)? {
    return Ok(true);
  }
  let Some(met) = first_parents_meet(store, theirs, was)? else { return Ok(false) };
  if holds(store, mine, met)? {
    return Ok(false);
  }
  // Not where nv went on, not back: the workspace's own commit that a catching up made again on
  // the ref's (ninety-fifth round: a push's catching up, killed before Git was brought along, then
  // `git reset` to that commit as it was and a commit of what was on disk, was taken for a going
  // back, and the ref's change in Git's commit was put back as it was before, and published).
  let again = Commit::load(store, &met)?;
  let mut at = Some(mine);
  for _ in 0..256 {
    // One both have is shared history, not made again, whatever it says.
    let Some(id) = at.filter(|id| !matches!(holds(store, met, *id), Ok(true))) else { break };
    let commit = Commit::load(store, &id)?;
    if workspace::made_again_as(&again, &commit) {
      return Ok(false);
    }
    at = commit.parents.first().copied();
  }
  Ok(true)
}

fn holds(store: &mut Store, tip: Id, wanted: Id) -> Result<bool> {
  let mut seen = std::collections::HashSet::from([tip]);
  let mut todo = vec![tip];
  while let Some(at) = todo.pop() {
    if at == wanted {
      return Ok(true);
    }
    for parent in Commit::parents_of(store, &at)? {
      if seen.insert(parent) {
        todo.push(parent);
      }
    }
  }
  Ok(false)
}

/// Beside Git, work Git brought into the files that its next commit is to hold and nv's states do
/// not: what it is in the middle of, a squash merge (stopped or not, it leaves no MERGE_HEAD), or a
/// conflict its index holds unsettled (a `cherry-pick -n`, a `stash pop`). Read once by a restore,
/// which would write that work away and have the next commit undo it (forty-ninth round).
pub fn bringing_in(root: &Path) -> Option<&'static str> {
  if !shared(root) {
    return None;
  }
  busy(root).or_else(|| root.join(".git").join("SQUASH_MSG").exists().then_some("a squash merge")).or_else(|| {
    let index = gix_index::File::at(root.join(".git").join("index"), gix_index::hash::Kind::Sha1, false, Default::default()).ok()?;
    index.entries().iter().any(|entry| entry.stage_raw() != 0).then_some("a conflict its index holds unsettled")
  })
}

/// How what `bringing_in` found is ended, in Git's own commands: a squash merge, and a conflict
/// the index holds with nothing under way (a `git cherry-pick -n`, a `git stash pop`), have no
/// abort (seventy-sixth round: told to abort a squash, Git answered "There is no merge to abort").
pub fn how_to_end(what: &str) -> &'static str {
  match what {
    "a squash merge" => {
      "`git commit` concludes it, and `git reset` gives it up (it leaves the files as they are and unstages what is staged)"
    }
    "a conflict its index holds unsettled" => {
      "settle it and `git add` the files (or `git commit` them), or give it up with `git reset` (it leaves the files as they are and unstages what is staged)"
    }
    _ => "finish or abort it with Git",
  }
}

/// Whether Git is in the middle of something it has to finish itself.
fn busy(root: &Path) -> Option<&'static str> {
  let dir = root.join(".git");
  // `git am` that stopped keeps its state where a rebase that applies patches does, and says so
  // with a file `applying` there, as Git's own `wt-status` tells them apart (twenty-eighth round:
  // a stopped `am` was said to be a rebase).
  if dir.join("rebase-apply").join("applying").exists() {
    return Some("an am session");
  }
  [
    ("MERGE_HEAD", "a merge"),
    ("rebase-merge", "a rebase"),
    ("rebase-apply", "a rebase"),
    ("CHERRY_PICK_HEAD", "a cherry-pick"),
    ("REVERT_HEAD", "a revert"),
    ("BISECT_LOG", "a bisect"),
  ]
  .into_iter()
  .find(|(file, _)| dir.join(file).exists())
  .map(|(_, what)| what)
  .or_else(|| {
    // A series of picks or reverts that stopped and was settled has no `*_HEAD` left, and is
    // under way until `--continue` (round 18): its kind is its next step's, as `git status` says.
    let todo = std::fs::read_to_string(dir.join("sequencer").join("todo")).ok()?;
    let next = todo.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('#'))?;
    Some(if next.starts_with("revert ") || next.starts_with("r ") { "a revert" } else { "a cherry-pick" })
  })
}

/// A lock of Git's that is there: another Git is running, or one was stopped and left it. Git
/// refuses to write what it locks, and nv refuses before writing anything, files included,
/// rather than half-way through. The index, HEAD, and the branch HEAD is on.
///
/// The Git that the committing step of an earlier publishing runs is nv's own: that step
/// outlives a command that was killed, and is waited for first, as long as a lock is. (Seen on
/// macOS in CI: the commit after a killed one found the ref locked by the Git its step was still
/// running, refused, and left Git a commit ahead once that step was done.)
/// The committing step of an earlier publishing, still alive because the command that started
/// it was killed, is waited for, as long as a lock is: the commit it makes is then there to be
/// taken in as the workspace's own. One file opened where there is no such step.
fn wait_for_step(root: &Path) -> Result<()> {
  if let Ok(step) = std::fs::File::options().append(true).open(meta(root, "publishing.lock")) {
    crate::limits::lock(&step, "an earlier publishing's commit")?;
  }
  wait_for_steps_git(root)
}

/// The commit of nv's being given to Git under a branch of its own, until the branch is there.
const KEEPING: &str = "git-keeping";

/// Where the step of a publishing notes the Git it started, by process id, while that Git runs.
const STEPS_GIT: &str = "publishing-git";

/// The Git a killed step started goes on without it, and may still make the commit: it is waited
/// for, for as long as it lives and holds the index nv built for it (round 18: taken for gone, its
/// commit came after the next command had said none would, and was taken in as Git's own, with
/// Git's index never brought up to it).
fn wait_for_steps_git(root: &Path) -> Result<()> {
  let note = meta(root, STEPS_GIT);
  let Some(pid) = std::fs::read_to_string(&note).ok().and_then(|text| text.trim().parse::<i32>().ok()) else {
    return Ok(());
  };
  let committing = || {
    std::fs::read_dir(root.join(".nv")).into_iter().flatten().flatten().any(|entry| {
      let name = entry.file_name();
      let name = name.to_string_lossy();
      name.starts_with("git-index-publishing.") && name.ends_with(".lock")
    })
  };
  // Alive and not yet holding the copy is waited for too: it is about to read it (model of the
  // commit beside Git, `wait-git-alive`: the copy was removed under it, and it committed an empty
  // index, which removed every file). So long as the process is the Git started for this
  // workspace, not another that took its number.
  crate::limits::wait_while(&format!("the Git an earlier publishing started (process {pid})"), crate::limits::git_commit(), || {
    !gone(pid) && (committing() || steps_git(root, pid))
  })?;
  let _ = std::fs::remove_file(note);
  Ok(())
}

/// Whether process `pid` is a Git a publishing step started for this workspace: it has the step's
/// `NV_PUBLISHING` in its environment where the system says (Linux), or is a `git` committing
/// where only its command line can be read.
fn steps_git(root: &Path, pid: i32) -> bool {
  if let Ok(environ) = std::fs::read(format!("/proc/{pid}/environ")) {
    // A process that is there and shows no environment is between two programs (the step's
    // `git` given as a script that `exec`s Git), or has ended and not been reaped: the first is
    // still the step's, and is waited for (eighty-ninth round: taken for another's, the wait
    // ended, the index copy went, and Git committed an empty index, which removed every file).
    if environ.is_empty() {
      return !ended_unreaped(pid);
    }
    let Ok(dir) = std::fs::canonicalize(root) else { return false };
    let wanted = [b"NV_PUBLISHING=".as_slice(), dir.as_os_str().as_encoded_bytes()].concat();
    return environ.split(|&b| b == 0).any(|entry| entry == wanted.as_slice());
  }
  if Path::new("/proc/self/environ").exists() {
    return false;
  }
  std::process::Command::new("ps")
    .args(["-o", "command=", "-p", &pid.to_string()])
    .output()
    .is_ok_and(|out| String::from_utf8_lossy(&out.stdout).split_whitespace().any(|word| word == "commit"))
}

/// Have the process `command` starts write its own id to `note` between its start and the program
/// it runs: written whole, under the name `write_whole` would use, with nothing but calls that may
/// be made there.
fn note_own_start(command: &mut std::process::Command, note: &Path) {
  use std::os::unix::ffi::OsStrExt;
  use std::os::unix::process::CommandExt;
  let temp = crate::temporary_for(note);
  let (Ok(temp), Ok(note)) = (std::ffi::CString::new(temp.as_os_str().as_bytes()), std::ffi::CString::new(note.as_os_str().as_bytes()))
  else {
    return;
  };
  let write = move || -> std::io::Result<()> {
    // SAFETY: between fork and exec, only calls safe there: getpid, open, write, close, rename,
    // into a buffer on this stack.
    unsafe {
      let mut digits = [0u8; 24];
      let mut at = digits.len() - 1;
      digits[at] = b'\n';
      let mut pid = libc::getpid() as u64;
      loop {
        at -= 1;
        digits[at] = b'0' + (pid % 10) as u8;
        pid /= 10;
        if pid == 0 {
          break;
        }
      }
      let fd = libc::open(temp.as_ptr(), libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC, 0o644);
      if fd >= 0 {
        let line = &digits[at..];
        let whole = libc::write(fd, line.as_ptr().cast(), line.len()) == line.len() as isize;
        libc::close(fd);
        if whole {
          libc::rename(temp.as_ptr(), note.as_ptr());
        } else {
          libc::unlink(temp.as_ptr());
        }
      }
    }
    Ok(())
  };
  // SAFETY: the closure makes only the calls above, which may be made between fork and exec.
  unsafe {
    command.pre_exec(write);
  }
}

/// What Git's index lock holds while a publishing of nv's holds it: Git keeps the next index in
/// that file, and nv nothing, so a lock that says this is nv's, and one that does not is Git's.
/// It says what to do where nv was killed holding it: removed by hand, it leaves Git's index behind
/// the commit nv published, if Git made it, and the next `git commit` takes nv's change back out.
const INDEX_HELD: &[u8] = b"held by nv while it publishes; no Git is writing this. If no nv is running here, run `nv reconcile .` in this directory: it brings Git's index up to what nv published and removes this file, which removed by hand leaves Git's index behind nv's commit, for the next `git commit` to take back out.\n";

/// What the lock said before the twenty-ninth round: a lock an earlier nv left is nv's too.
const INDEX_HELD_BEFORE: &[u8] = b"held by nv while it publishes; no Git is writing this\n";

fn held_by_nv(said: &[u8]) -> bool {
  said == INDEX_HELD || said == INDEX_HELD_BEFORE
}

/// Take Git's index lock, as `git commit` holds it while it runs: a `git add` from elsewhere
/// meanwhile is refused, as Git refuses it, rather than taken and then lost when the index is
/// brought up to the commit. Let go of by the committing step, or by this guard where no step
/// was started.
struct IndexHeld {
  root: PathBuf,
  handed: bool,
}

impl Drop for IndexHeld {
  fn drop(&mut self) {
    // Handed to a step, the lock is the step's to let go of; either way a signal to this process no
    // longer lets go of it (a reviewer of the pull request: still noted, a signal after the step had
    // ended removed a lock a later Git had taken under the same words).
    if !self.handed {
      let_go_of_index(&self.root);
    }
    crate::limits::release_on_stop(None);
  }
}

/// The lock is made whole under a name of this process's own and linked into place, which only
/// one can do: a kill at any moment leaves no lock, or one that says it is nv's.
fn hold_index(root: &Path) -> Result<IndexHeld> {
  let dir = root.join(".git");
  // A signal from the moment the lock is there lets go of it: the lock is linked into place and
  // noted as one.
  crate::limits::release_on_stop(None);
  let mine = dir.join(format!("nv-index-held.{}", std::process::id()));
  std::fs::write(&mine, INDEX_HELD).map_err(|e| format!("cannot take Git's index lock: {e}"))?;
  let linked =
    crate::limits::take_released_on_stop(|| std::fs::hard_link(&mine, dir.join("index.lock")), dir.join("index.lock"), INDEX_HELD);
  let _ = std::fs::remove_file(&mine);
  linked.map_err(|e| match e.kind() {
    std::io::ErrorKind::AlreadyExists => "Git's lock `.git/index.lock` is there: another Git is running, or one was stopped and left it behind. Nothing was touched.\nOnce no Git is running here, remove it and try again."
      .to_string(),
    _ => format!("cannot take Git's index lock: {e}"),
  })?;
  Ok(IndexHeld { root: root.to_path_buf(), handed: false })
}

/// Git's index lock, held while a restore that goes back (`before-sync`, `pushed`) writes its files
/// beside Git, and let go of when it has written them. A guard, until the window it closes is
/// closed another way: with nothing killed, a `git update-ref` or `git reset --soft` to a commit
/// below and a commit made on it while the restore placed its files was now and then taken in
/// part, and Git's commit, holding what the restore wrote, published a revert of the ref's change
/// (ninety-fifth and ninety-sixth rounds). Held, a commit Git would make then is refused by Git
/// itself, as `git pull` makes it refuse one. Killed holding it, the lock says it is nv's, and the
/// next command of nv's lets go of it (`nv reconcile .` says so); until then Git refuses to stage.
pub(crate) struct HeldWhileGoingBack(#[allow(dead_code)] Option<IndexHeld>);

pub(crate) fn hold_while_going_back(root: &Path) -> Result<HeldWhileGoingBack> {
  // `NV_NO_GUARD_GOING_BACK=1`: the tests of what nv does with a Git commit in that window, which
  // the guard would have Git refuse.
  if !shared(root) || std::env::var_os("NV_NO_GUARD_GOING_BACK").is_some_and(|v| v == "1") {
    return Ok(HeldWhileGoingBack(None));
  }
  // What an earlier nv killed holding it left is let go of first, and a Git at work refuses.
  locked(root)?;
  Ok(HeldWhileGoingBack(Some(hold_index(root)?)))
}

/// Let go of Git's index lock if it is one nv took.
fn let_go_of_index(root: &Path) {
  let dir = root.join(".git");
  let lock = dir.join("index.lock");
  if std::fs::read(&lock).is_ok_and(|said| held_by_nv(&said)) {
    let _ = std::fs::remove_file(&lock);
  }
}

/// The copies of Git's index that publishings and looks killed part-way left in `.nv`. Called with
/// the workspace held and no step of a publishing alive: every publishing's copy is nobody's, and
/// a look's is once its process is gone, as another may be reading its own.
fn clear_index_copies(nv_dir: &Path) {
  for left in std::fs::read_dir(nv_dir).into_iter().flatten().flatten() {
    let name = left.file_name().to_string_lossy().into_owned();
    let looker_gone = name.strip_prefix("git-index-looking.").and_then(|pid| pid.parse::<i32>().ok()).is_some_and(gone);
    if name.starts_with("git-index-publishing") || looker_gone {
      let _ = std::fs::remove_file(left.path());
    }
  }
}

/// Whether the process of this id has ended and waits to be reaped, where the system says (Linux).
fn ended_unreaped(pid: i32) -> bool {
  std::fs::read_to_string(format!("/proc/{pid}/stat"))
    .ok()
    .and_then(|stat| stat.rsplit_once(')').map(|(_, rest)| rest.trim_start().starts_with(['Z', 'X'])))
    .unwrap_or(true)
}

/// Whether the process of this id has ended.
fn gone(pid: i32) -> bool {
  // SAFETY: signal 0 sends nothing; it asks whether the process is there.
  (unsafe { libc::kill(pid, 0) }) == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

/// What a publishing killed while it took Git's index lock left under a name of its own.
fn clear_index_held(root: &Path) {
  let dir = root.join(".git");
  for left in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
    let name = left.file_name();
    if name.to_str().and_then(|n| n.strip_prefix("nv-index-held.")).and_then(|pid| pid.parse::<i32>().ok()).is_some_and(gone) {
      let _ = std::fs::remove_file(left.path());
    }
  }
}

pub fn locked(root: &Path) -> Result<()> {
  if !shared(root) {
    return Ok(());
  }
  wait_for_step(root)?;
  // A lock on Git's index that a publishing of nv's took and was killed holding: no step of one
  // is alive now, and the workspace is this command's, so it is nobody's.
  repair_under_left_lock(root)?;
  let_go_of_index(root);
  clear_index_held(root);
  let dir = root.join(".git");
  let mut locks = vec![PathBuf::from("index.lock"), PathBuf::from("HEAD.lock")];
  if let Some(branch) =
    std::fs::read_to_string(dir.join("HEAD")).ok().and_then(|head| head.trim().strip_prefix("ref: ").map(str::to_string))
  {
    locks.push(PathBuf::from(format!("{branch}.lock")));
  }
  match locks.iter().find(|lock| dir.join(lock).exists()) {
    None => Ok(()),
    Some(lock) => Err(format!(
      "Git's lock `.git/{}` is there: another Git is running, or one was stopped and left it behind. Nothing was touched.\nOnce no Git is running here, remove it and try again.",
      lock.display()
    )),
  }
}

/// Bring Git to where nv is, after nv caught up with a server: the commits,
/// whatever HEAD names, and Git's index for the paths that changed. Files
/// are not touched; nv wrote them as it caught up.
fn mirror(store: &mut Store, ws: &Workspace, was: Option<Id>) -> Result<PutBack> {
  let Some(head) = ws.base else { return Ok(PutBack::default()) };
  // nv stands where it went and Git is where it was: what nv wrote shows to Git as changes.
  crate::limits::die_at("mirror-begun");
  // Nor while it holds work no HEAD of its names: a squash merge, a conflict its index holds
  // unsettled (seventy-fifth round: a `merge --squash` stopped in a restore's window had its
  // conflicts reset away, and the commit that ended it did not have what it brought).
  if let Some(what) = bringing_in(&ws.root) {
    return Err(format!("Git is in the middle of {what}: {}, and Git will be brought along then", how_to_end(what)));
  }
  // What came from the ref belongs on the branch the workspace publishes from: Git switched to
  // another while a sync wrote is not moved there (sixty-first round: `side`, made during the
  // sync, was moved to the ref's commit and `main` stayed behind). Git is left as it is.
  if let Some((now, from)) = off_branch(ws) {
    return Err(format!(
      "Git is on {} and the workspace publishes from {}: Git was not brought along, and nothing of Git's was changed. `git switch {}` and any command of nv's brings it along there",
      branch_named(&now),
      branch_named(&from),
      from.as_deref().unwrap_or("<branch>")
    ));
  }
  // Met after nv wrote: the files are as nv has them, and only Git is behind (seventy-sixth round:
  // a sync, a push's catch-up or a restore that had written its files said nothing was touched).
  locked(&ws.root).map_err(|e| {
    // A Git that holds its lock now is in the window: what it commits is a move in it, for what a
    // restore noted pending (ninety-third round: an amend holding Git's index lock took the files
    // written for the going back, and the next push took the ref's change off it).
    moved_in_window(&ws.root);
    e.replace(
      "Nothing was touched.\nOnce no Git is running here, remove it and try again.",
      "The files are as nv has them, and Git was not brought along to them.\nOnce no Git is running here (remove the lock if one was stopped and left it), the next `nv commit` brings Git along.",
    )
  })?;
  // Git's history holds every version of every file; what came from a server came with the
  // latest only. The rest is fetched before Git is written to.
  crate::remote::fetch_for_export(store, ws)?;
  // In an order a kill cannot turn into Git on the new commit with an index of the old one: the
  // objects first, under a ref of nv's; then the index; then HEAD. Killed before HEAD moves, Git
  // is where it was with the new commit staged, and the next command, finding nv ahead of Git,
  // does all of it again.
  let (oid, _) = crate::git::export(store, &head, &ws.root, "refs/nv/mirroring")?;
  // Git's index lock is held from the look at what Git has staged until HEAD is moved, as `git
  // pull` holds it: a `git add` or a `git commit` meanwhile is refused, as Git refuses it
  // (ninetieth round: an add between the look and the write was replaced by nv's version and kept
  // nowhere; a commit before HEAD moved was left on no branch). Git's index is written as a copy
  // that takes its place; a kill leaves the lock as nv's, which the next command lets go of.
  let held = hold_index(&ws.root).map_err(|e| {
    moved_in_window(&ws.root);
    e.replace(
      "Nothing was touched.\nOnce no Git is running here, remove it and try again.",
      "The files are as nv has them, and Git was not brought along to them.\nOnce no Git is running here (remove the lock if one was stopped and left it), the next `nv commit` brings Git along.",
    )
  })?;
  crate::limits::die_at("mirror-held");
  // Where Git is, now that no commit of Git's can be made: where the two last agreed, or Git moved
  // before the lock was taken, and that is taken in first by the next command.
  let (_, git_was) = git_head(&ws.root);
  if read_point(&ws.root).is_some_and(|point| point.git != git_was) {
    moved_in_window(&ws.root);
    return Err(
      "Git committed while nv wrote: Git was not brought along, and nothing of Git's was changed. The files are as nv has them; the next command of nv's takes Git's commit in, then brings Git along"
        .into(),
    );
  }
  crate::limits::pause_at("mirror-looked");
  let index_copy = copy_of_index(&ws.root)?;
  let _left = IndexCopy(Some(index_copy.clone()));
  let in_copy = |mut command: std::process::Command| {
    command.env("GIT_INDEX_FILE", &index_copy);
    command
  };
  let mut put_back = put_back_undone(store, ws, was, head)?;
  let mut lines = Vec::new();
  match was.filter(|was| *was != head) {
    // Told path by path what changed since the two agreed: Git need not compare two trees to find out.
    Some(was) => {
      let (from, to) = (root_of(store, &was)?, root_of(store, &head)?);
      let changed = crate::manifest::diff(store, from, to)?;
      // What Git has staged of these paths since the two agreed is kept before Git's index takes
      // nv's version of them, and said.
      let apart = keep_staged_apart(store, ws, from, &changed)?;
      put_back.unstaged = apart.names;
      put_back.unstaged_kept = apart.kept;
      // What a path held below it, as a directory staged in its place, goes with it.
      for path in &apart.below {
        lines.extend_from_slice(format!("0 {}\t", "0".repeat(40)).as_bytes());
        lines.extend_from_slice(path);
        lines.push(0);
      }
      // What Git is told to leave as it is stays so: a path's record replaced loses it, and an
      // edit Git did not see would then be committed (sixtieth round). Read before, given again
      // after; killed in between, the flag is lost (`docs/limitations.md`).
      let paths: Vec<Vec<u8>> = changed.iter().filter(|(_, entry)| entry.is_some()).map(|(path, _)| path.clone()).collect();
      let flagged = let_be_of(&ws.root, &paths)?;
      for (path, entry) in changed {
        let (mode, oid) = match entry {
          Some(entry) if entry.mode == crate::manifest::MODE_GITLINK => (entry.mode, hex(&entry.id[..20])),
          Some(entry) => (entry.mode, hex(&crate::git::git_blob_of(store, &entry.id, &mut |_, _| Ok(()))?)),
          None => (0, "0".repeat(40)),
        };
        lines.extend_from_slice(format!("{mode:o} {oid}\t").as_bytes());
        lines.extend_from_slice(&path);
        lines.push(0);
      }
      let mut child = in_copy(git(&ws.root))
        .args(["update-index", "-z", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git: {e}"))?;
      feed(&mut child, &lines)?;
      if !child.wait().map_err(|e| e.to_string())?.success() {
        return Err("git would not take the changes into its index".into());
      }
      for how in ["skip-worktree", "assume-unchanged"] {
        let mut names = Vec::new();
        for (name, _) in flagged.iter().filter(|(_, was)| *was == how) {
          names.extend_from_slice(name);
          names.push(0);
        }
        if names.is_empty() {
          continue;
        }
        let mut child = in_copy(git(&ws.root))
          .env("GIT_LITERAL_PATHSPECS", "1")
          .args(["update-index", &format!("--{how}"), "-z", "--stdin"])
          .stdin(std::process::Stdio::piped())
          .spawn()
          .map_err(|e| format!("cannot run git: {e}"))?;
        feed(&mut child, &names)?;
        if !child.wait().map_err(|e| e.to_string())?.success() {
          return Err(format!("git would not be told again to leave as they are what it was told to ({how})"));
        }
      }
    }
    None => {
      let out = in_copy(git(&ws.root)).args(["read-tree", "--reset", &hex(&oid)]).output().map_err(|e| format!("cannot run git: {e}"))?;
      if !out.status.success() {
        return Err(format!("git read-tree failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
      }
    }
  }
  // Git's index as it was, to be given back if HEAD cannot be moved: nobody else writes it while
  // the lock is held.
  let index_was = copy_of_index_as(&ws.root, "git-index-before-mirror")?;
  let _was_left = IndexCopy(Some(index_was.clone()));
  if index_copy.exists() {
    std::fs::rename(&index_copy, ws.root.join(".git").join("index")).map_err(|e| format!("cannot put Git's index in place: {e}"))?;
  }
  // `HEAD` is the branch Git is on, or HEAD itself when it is on none; moved only from where it was
  // looked at under the lock.
  let mut moving = vec!["update-ref", "-m", "nv: where nv is", "HEAD"];
  let to = hex(&oid);
  moving.push(&to);
  if let Some(from) = &git_was {
    moving.push(from);
  }
  // Refused where Git moved without the index lock (`git reset --soft`, `git update-ref`): a move
  // in the window as well, for what a restore noted pending.
  if let Err(e) = run_git(&ws.root, &moving) {
    // Git's index goes back to what it was, still under the lock: left, it had nv's going back
    // staged on whatever Git's branch had moved to, which no command of nv's would look at again,
    // and the next `git commit` took the ref's change off it (ninety-sixth round: a branch moved
    // with `git commit-tree` and `git update-ref` while `before-sync` wrote).
    let index = ws.root.join(".git").join("index");
    let given_back = if index_was.exists() { std::fs::rename(&index_was, &index) } else { std::fs::remove_file(&index) };
    if let Err(back) = given_back.or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }) {
      return Err(format!(
        "{e}\nGit's index could not be given back as it was ({back}): it has nv's version of the paths nv changed staged"
      ));
    }
    // Or Git is moving it now, holding the lock of HEAD or of its branch (ninety-third round: a
    // commit whose move of the branch was still under way).
    let ref_lock = |name: &str| ws.root.join(".git").join(format!("{name}.lock")).exists();
    let branch_locked = git_head(&ws.root).0.is_some_and(|branch| ref_lock(&format!("refs/heads/{branch}")));
    if git_head(&ws.root).1 != git_was || ref_lock("HEAD") || branch_locked {
      moved_in_window(&ws.root);
    }
    return Err(e);
  }
  drop(held);
  crate::limits::die_at("mirror-moved");
  let _ = run_git(&ws.root, &["update-ref", "-d", "refs/nv/mirroring"]);
  let (branch, _) = git_head(&ws.root);
  write_point(&ws.root, &Point { git: Some(hex(&oid)), branch, nv: Some(head) })?;
  Ok(put_back)
}

/// What Git had staged of the paths nv changed since the two last agreed that is neither what they
/// agreed on nor what nv has now: staged while nv wrote, in a window where it was too late to
/// refuse. Brought along, Git's index would take nv's version and drop it unsaid; and a removal
/// staged there (a `git mv`, a `git rm`, after a `git stash` took what nv wrote for the writer's
/// change) would be committed next, and take another writer's change off the ref (eighty-ninth
/// round: staged at a path the catching up had written already, or at one it had not reached and
/// that was edited again, the staged version was in no state). What was staged is kept as a
/// state; a file the removal took off the disk has nv's version again, as a removal staged before
/// the catching up wrote has.
#[derive(Default)]
struct StagedApart {
  /// The paths, as they are said.
  names: Vec<String>,
  /// The state that keeps what was staged of them.
  kept: Option<Id>,
  /// Entries Git's index had below one of the paths, a directory staged in place of its file: to
  /// be taken out of Git's index with it.
  below: Vec<Vec<u8>>,
}

fn keep_staged_apart(store: &mut Store, ws: &Workspace, from: Option<Id>, changed: &[(Vec<u8>, Option<Entry>)]) -> Result<StagedApart> {
  use std::os::unix::ffi::OsStrExt;
  type Form = Option<(u32, String)>;
  /// A path as Git had it where the two agreed, as nv has it now, as Git's index has it, what the
  /// index has below it, and whether Git is in the middle of it (unmerged) or it is a submodule.
  #[derive(Default)]
  struct Side {
    was: Form,
    now: Form,
    staged: Form,
    below: Vec<Vec<u8>>,
    left: bool,
  }
  let plain = |entry: &Option<Entry>| entry.is_none_or(|e| !e.is_dir() && e.mode != crate::manifest::MODE_GITLINK);
  // Each path a file, or none, on both sides: as Git would have it where the two agreed, and now.
  let mut sides: std::collections::HashMap<Vec<u8>, Side> = std::collections::HashMap::new();
  for (path, entry) in changed {
    let was = match from {
      Some(from) => crate::manifest::lookup(store, from, path)?,
      None => None,
    };
    if !plain(&was) || !plain(entry) {
      continue;
    }
    let mut form = |entry: Option<Entry>| -> Result<Form> {
      Ok(match entry {
        Some(entry) => Some((entry.mode, hex(&crate::git::git_blob_of(store, &entry.id, &mut |_, _| Ok(()))?))),
        None => None,
      })
    };
    let (was, now) = (form(was)?, form(*entry)?);
    sides.insert(path.clone(), Side { was, now, ..Side::default() });
  }
  if sides.is_empty() {
    return Ok(StagedApart::default());
  }
  let paths: Vec<Vec<u8>> = sides.keys().cloned().collect();
  for some in paths.chunks(512) {
    let mut joined = Vec::new();
    for path in some {
      joined.extend_from_slice(path);
      joined.push(0);
    }
    let named: Vec<std::ffi::OsString> =
      literally(&joined).split(|&b| b == 0).filter(|p| !p.is_empty()).map(|p| std::ffi::OsStr::from_bytes(p).to_os_string()).collect();
    let out =
      looking(git(&ws.root)).args(["ls-files", "-s", "-z", "--"]).args(&named).output().map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
      return Err(format!("git ls-files failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    for line in out.stdout.split(|&b| b == 0).filter(|line| !line.is_empty()) {
      let Some(tab) = line.iter().position(|&b| b == b'\t') else { continue };
      let (head, path) = (&line[..tab], &line[tab + 1..]);
      let mut fields = head.split(|&b| b == b' ');
      let (Some(mode), Some(oid), Some(stage)) = (fields.next(), fields.next(), fields.next()) else { continue };
      let Some(mode) = std::str::from_utf8(mode).ok().and_then(|m| u32::from_str_radix(m, 8).ok()) else { continue };
      if let Some(side) = sides.get_mut(path) {
        // Unmerged, or a submodule: Git's own to settle, and left to it.
        if stage != b"0" || mode == crate::manifest::MODE_GITLINK {
          side.left = true;
        } else {
          side.staged = Some((mode, String::from_utf8_lossy(oid).into_owned()));
        }
        continue;
      }
      let above = path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(i, _)| &path[..i]).find(|above| sides.contains_key(*above));
      if let Some(above) = above.map(<[u8]>::to_vec) {
        let side = sides.get_mut(&above).expect("there");
        if stage != b"0" || mode == crate::manifest::MODE_GITLINK {
          side.left = true;
        } else {
          side.below.push(path.to_vec());
        }
      }
    }
  }
  // Each path, what was below it, and whether Git had it staged as no file at all.
  let mut apart: Vec<(Vec<u8>, Vec<Vec<u8>>, bool)> = sides
    .into_iter()
    .filter(|(_, side)| !side.left && (!side.below.is_empty() || (side.staged != side.was && side.staged != side.now)))
    .map(|(path, side)| {
      let removed = side.staged.is_none() && side.below.is_empty();
      (path, side.below, removed)
    })
    .collect();
  if apart.is_empty() {
    return Ok(StagedApart::default());
  }
  apart.sort();
  let mut asked: Vec<Vec<u8>> = Vec::new();
  for (path, below, _) in &apart {
    asked.push(path.clone());
    asked.extend(below.iter().cloned());
  }
  asked.sort();
  let staged = staged_entries_in_git(store, &ws.root, &asked)?;
  // Against the state the workspace stands on: a change that would be no change is left out.
  let standing = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  let mut changes = Vec::new();
  for (path, entry) in staged {
    let there = match standing {
      Some(root) => crate::manifest::lookup(store, root, &path)?,
      None => None,
    };
    if there != entry && !(entry.is_none() && there.is_none()) {
      changes.push((path, entry));
    }
  }
  let kept = if changes.is_empty() {
    ws.head
  } else {
    let id = Commit { parents: ws.head.into_iter().collect(), rest: crate::remote::rest_of_staged(crate::AUTHOR), changes }.store(store)?;
    root_of(store, &id)?;
    store.durable()?;
    ws.log("unstaged", &id)?;
    Some(id)
  };
  // A removal staged took the file off the disk: nv's version is put back, and the removal is in
  // the state. Only where nothing stands there, and nothing on the way to it is a link.
  for (path, _, removed) in &apart {
    let Some(now) = changed.iter().find(|(p, _)| p == path).and_then(|(_, e)| *e) else { continue };
    let absent = std::fs::symlink_metadata(ws.root.join(workspace::to_path(path))).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound);
    if *removed && absent && workspace::link_on_the_way(&ws.root, path).is_none() {
      workspace::place(store, &ws.root, path, now)?;
    }
  }
  Ok(StagedApart {
    names: apart.iter().map(|(path, _, _)| String::from_utf8_lossy(path).into_owned()).collect(),
    kept,
    below: apart.into_iter().flat_map(|(_, below, _)| below).collect(),
  })
}

/// Before Git is brought along to what nv caught up with: a file the catching up wrote that is
/// back, byte for byte, as it was where the two last agreed. Until Git is brought along it shows
/// what came as changes of the writer's own, and Git's cleaning (`git checkout -- .`, `git reset
/// --hard`, `git stash`, `git clean`) takes them back; brought along then, Git would hold the
/// ref's commit with the files undone, and the next commit would take another writer's work off
/// the ref (thirty-seventh round). What came is put back as the ref has it, and named; what was
/// there is in the commit both agreed on. A file changed in any other way is the writer's edit.
/// Where a commit of Git's took in a revert of what it stands on and nv put the files back on top
/// of it: each path, and what it was put back as (`<mode>:<id>`, or `-` for no file).
const REVERT_PUT_BACK: &str = "revert-put-back";

/// Refuse a push while a revert nobody asked for, taken in by a commit of Git's, is on the line to
/// be pushed and what put it back is not committed: pushed alone, it takes another writer's work
/// off the ref until the next push. A path whose file is no longer as it was put back is the
/// writer's to have kept the revert (`git checkout HEAD -- <path>`).
pub fn refuse_revert_pending(store: &mut Store, ws: &Workspace) -> Result<()> {
  let note = meta(&ws.root, REVERT_PUT_BACK);
  let Ok(noted) = std::fs::read_to_string(&note) else { return Ok(()) };
  let base = match ws.base {
    Some(base) => root_of(store, &base)?,
    None => None,
  };
  let mut pending = Vec::new();
  for line in noted.lines() {
    let Some((path, what)) = line.split_once(' ') else { continue };
    let Some(path) = unhex(path) else { continue };
    let want = match what.split_once(':') {
      Some((mode, id)) => match (u32::from_str_radix(mode, 8), unhex(id).and_then(|b| Id::try_from(b.as_slice()).ok())) {
        (Ok(mode), Some(id)) => Some((mode, id)),
        _ => continue,
      },
      None => None,
    };
    let committed = match base {
      Some(base) => crate::manifest::lookup(store, base, &path)?.map(|e| (e.mode, e.id)),
      None => None,
    };
    if committed == want {
      continue;
    }
    let disk = match workspace::stored_at(ws, &path) {
      Ok(Some((mode, bytes))) => Some((mode, crate::store::object_id(crate::store::Kind::Blob, &bytes))),
      _ => None,
    };
    if disk == want {
      pending.push(String::from_utf8_lossy(&path).into_owned());
    }
  }
  if pending.is_empty() {
    let _ = std::fs::remove_file(&note);
    return Ok(());
  }
  Err(format!(
    "the push was refused: Git's commit took in a revert of what it stands on, which nv put back as changes not yet committed ({}). Pushed alone, it takes that work off the ref. `nv commit` them first, or `git checkout HEAD -- <path>` to keep the revert, and push again",
    pending.join(", ")
  ))
}

/// What bringing Git along did to the files a cut short arrival had written.
#[derive(Default)]
pub struct PutBack {
  /// Back as Git had them before, and put back as the ref has them.
  pub back: Vec<String>,
  /// Edited on top of what Git had before, and merged with what the ref changed.
  pub merged: Vec<String>,
  /// The same, where the edit and the ref's change clash: both versions are left to settle.
  pub clashed: Vec<String>,
  /// Edited on top of what Git had before where the ref removed them: the edit stands.
  pub stood: Vec<String>,
  /// Staged with Git while nv wrote them, apart from what Git and nv last agreed on and from what
  /// nv has: unstaged as Git was brought along.
  pub unstaged: Vec<String>,
  /// The state that keeps what was staged of them.
  pub unstaged_kept: Option<Id>,
}

impl PutBack {
  fn said(&self) -> String {
    let mut said = String::new();
    if !self.back.is_empty() {
      said.push_str(&format!(
        ". Written by the sync, and found back as Git had it before the sync once nv came to bring Git along, as Git's own cleaning (or an editor saving the version it had open) leaves it: put back as the ref has it: {}. The version before is in Git's commit from before the sync; to undo the ref's change, edit it and commit",
        self.back.join(", ")
      ));
    }
    if !self.merged.is_empty() {
      said.push_str(&format!(
        ". Edited on top of what Git had before the sync (or saved by an editor that had that version open), and merged with what the ref changed: {}",
        self.merged.join(", ")
      ));
    }
    if !self.clashed.is_empty() {
      said.push_str(&format!(
        ". Edited on top of what Git had before the sync (or saved by an editor that had that version open), where the ref changed the same lines: {} left with both versions to settle (edit, then `nv commit`)",
        self.clashed.join(", ")
      ));
    }
    if !self.stood.is_empty() {
      said.push_str(&format!(
        ". Edited on top of what Git had before the sync (or saved by an editor that had that version open), though the ref removed them: {} stand as edits not committed, and a commit puts them back on the ref",
        self.stood.join(", ")
      ));
    }
    if !self.unstaged.is_empty() {
      let kept = self.unstaged_kept.map(|id| format!("; what was staged of them is kept as {}", hex(&id))).unwrap_or_default();
      said.push_str(&format!(
        ". Staged with Git while nv wrote them, and unstaged as Git was brought along, for Git's index to have what nv has: {}. A file such a staging removed has nv's version on disk again{kept}",
        self.unstaged.join(", ")
      ));
    }
    said
  }
}

fn put_back_undone(store: &mut Store, ws: &Workspace, was: Option<Id>, head: Id) -> Result<PutBack> {
  let Some(was) = was.filter(|was| *was != head) else { return Ok(PutBack::default()) };
  let (from, to) = (root_of(store, &was)?, root_of(store, &head)?);
  // Where the workspace stood on the ref before the catching up: a path the catching up left with
  // both versions, which the writer's own commits changed since, is as Git's HEAD has it because
  // the writer settled it to its own side, and Git's cleaning would leave the same; either way the
  // writer's committed version, not the catching up undone (eightieth round: the writer's
  // committed line, settled as its own beside Git, was written over with the ref's, and published
  // nowhere). A path merged with no clash was settled by nobody: as committed, it is undone; and
  // so is one whose clash came only from an edit not committed, put back on top.
  let agreed = match workspace::Standing::kept(ws) {
    Some(standing) => Some(match standing.pushed {
      Some(id) => root_of(store, &id)?,
      None => None,
    }),
    None => None,
  };
  let clashed = crate::remote::left_with_both(ws);
  // Where the ref went, to judge whether the writer's commits clashed with it (an edit not
  // committed put back on top can leave both versions where the commits merged clean).
  let tip = match ws.base {
    Some(base) => root_of(store, &base)?,
    None => None,
  };
  let mut put_back = PutBack::default();
  let index = ws.load_index();
  // The edits found, as they were on disk, kept before anything is written over them.
  let mut kept: Vec<Found> = Vec::new();
  let changes = crate::manifest::diff(store, from, to)?;
  // Removals first, so that a directory they empty is gone before what the ref has in its place
  // is written. A file the ref removed, back as Git's HEAD has it, is the catching up undone as
  // much as a file the ref changed (eighty-second round: a file or a directory the ref removed, a
  // directory it made a file or a link, a file it made a directory, each put back by Git's
  // cleaning in the window before Git was brought along, stood as the writer's, and the commit
  // after took the other writer's change off the ref).
  for (path, entry) in &changes {
    if entry.is_some() || workspace::link_on_the_way(&ws.root, path).is_some() {
      continue;
    }
    let Some(old) = (match from {
      Some(from) => crate::manifest::lookup(store, from, path)?.filter(|e| !e.is_dir() && e.mode != crate::manifest::MODE_GITLINK),
      None => None,
    }) else {
      continue;
    };
    if let Some(agreed) = agreed
      && clashed.contains(path)
      && crate::remote::commits_clash(store, ws, path, agreed, from, tip)?
    {
      let then = match agreed {
        Some(root) => crate::manifest::lookup(store, root, path)?.filter(|e| !e.is_dir()),
        None => None,
      };
      if then != Some(old) {
        continue;
      }
    }
    let disk = workspace::stored_at(ws, path);
    let as_it_was =
      matches!(&disk, Ok(Some((mode, bytes))) if *mode == old.mode && crate::store::object_id(crate::store::Kind::Blob, bytes) == old.id);
    if as_it_was && workspace::unplace(&ws.root, path) {
      put_back.back.push(String::from_utf8_lossy(path).into_owned());
    } else if matches!(&disk, Ok(Some(_))) {
      // Edited where the ref removed it (eighty-third round: put back by Git's cleaning and then
      // edited, it went back on the ref unsaid).
      put_back.stood.push(String::from_utf8_lossy(path).into_owned());
    }
  }
  for (path, entry) in changes {
    let Some(new) = entry.filter(|e| !e.is_dir() && e.mode != crate::manifest::MODE_GITLINK) else { continue };
    let old = match from {
      Some(from) => crate::manifest::lookup(store, from, &path)?.filter(|e| !e.is_dir()),
      None => None,
    };
    let settles = match agreed {
      Some(agreed) if clashed.contains(&path) => crate::remote::commits_clash(store, ws, &path, agreed, from, tip)?,
      _ => false,
    };
    if let Some(agreed) = agreed.filter(|_| settles) {
      let then = match agreed {
        Some(root) => crate::manifest::lookup(store, root, &path)?.filter(|e| !e.is_dir()),
        None => None,
      };
      if then != old {
        continue;
      }
    }
    let as_it_was = match (workspace::stored_at(ws, &path), old) {
      // Nothing at all there, not a directory either: as it was where nothing was.
      (Ok(None), None) => {
        std::fs::symlink_metadata(ws.root.join(workspace::to_path(&path))).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
      }
      (Ok(Some((mode, bytes))), Some(old)) => mode == old.mode && crate::store::object_id(crate::store::Kind::Blob, &bytes) == old.id,
      _ => false,
    };
    if as_it_was {
      workspace::place(store, &ws.root, &path, new)?;
      put_back.back.push(String::from_utf8_lossy(&path).into_owned());
      continue;
    }
    // Edited on top of what Git had before (eighty-third round: Git's cleaning and then an edit,
    // and the file was no longer byte for byte as Git had it; taken for an edit of what the ref
    // has, the commit after took the other writer's line off the ref). An edit of what the sync
    // wrote merges the same: the ref's change is on both sides.
    let Some(old) = old.filter(|old| old.mode != crate::manifest::MODE_LINK && new.mode != crate::manifest::MODE_LINK) else { continue };
    let Ok(Some((mode, bytes))) = workspace::stored_at(ws, &path) else { continue };
    if mode == crate::manifest::MODE_LINK || crate::store::object_id(crate::store::Kind::Blob, &bytes) == new.id {
      continue;
    }
    // A file this catching up left with both versions, as it wrote it, is its own merge of an edit
    // not committed, not an edit of what Git had (eighty-fifth round: merged again, it was written
    // with markers inside markers, said of edits made before "the sync that was cut short").
    if !settles && clashed.contains(&path) && crate::drivers::holds_a_marker(&ws.root, &path, &bytes) {
      continue;
    }
    // Nor is a file still as nv last wrote or noted it, by the file system's word: Git's cleaning
    // has not been at it (eighty-fifth round: `restore before-sync` wrote the edit back, and it was
    // merged with the catching up it went back over, markers and all).
    if workspace::still_as_indexed(ws, &index, &path) {
      continue;
    }
    let (Some(base), Some(theirs)) = (store.get(&old.id)?, store.get(&new.id)?) else { continue };
    if [&base[..], &bytes[..], &theirs[..]].iter().any(|text| text.contains(&0)) {
      put_back.stood.push(String::from_utf8_lossy(&path).into_owned());
      continue;
    }
    let (merged, clean) = crate::drivers::merge_file_marked(&ws.root, &path, &base, &bytes, &theirs)?;
    if merged == bytes {
      continue;
    }
    kept.push((path.clone(), mode, bytes.clone(), Some(old.id)));
    let name = String::from_utf8_lossy(&path).into_owned();
    if clean {
      put_back.merged.push(name)
    } else {
      put_back.clashed.push(name)
    }
    let id = store.put(crate::store::Kind::Blob, &merged, Some(new.id))?;
    workspace::place(store, &ws.root, &path, Entry { mode, id })?;
  }
  if !kept.is_empty() {
    // What was on disk is kept before it was written over, though the merge holds all of it.
    keep_aside(store, ws, kept, "the edits of {} made on Git's files from before the sync were merged with what the ref changed")?;
  }
  if !put_back.clashed.is_empty() {
    let mut listed = workspace::unsettled_listed(ws);
    let mut given = std::collections::HashMap::new();
    for path in &put_back.clashed {
      given.insert(path.as_bytes().to_vec(), crate::drivers::marker_size(&ws.root, path.as_bytes()));
      if !listed.contains(path) {
        listed.push(path.clone());
      }
    }
    workspace::set_unsettled(ws, &listed, &given)?;
  }
  Ok(put_back)
}

/// Moving nv's head to a commit of Git's, with Git asked which files are as
/// that commit has them where it stores files other than as they are on disk
/// (a filter, `core.autocrlf`): for those, comparing bytes would call every
/// such file changed.
fn move_to(store: &mut Store, ws: &mut Workspace, target: Option<Id>) -> Result<()> {
  if !crate::git::may_set_filters(&ws.root) {
    return workspace::move_head(store, ws, target);
  }
  // Git is asked only about the paths the move gives an entry: the others are not asked about
  // below. After a publishing, Git's commit is what nv recorded, and there are none.
  let root = |store: &mut Store, id: Option<Id>| match id {
    Some(id) => root_of(store, &id),
    None => Ok(None),
  };
  let (from, to) = (root(store, ws.head)?, root(store, target)?);
  let moving: Vec<Vec<u8>> =
    crate::manifest::diff(store, from, to)?.into_iter().filter(|(_, entry)| entry.is_some()).map(|(path, _)| path).collect();
  if moving.is_empty() {
    return workspace::move_head(store, ws, target);
  }
  // A few are named to Git, which then looks at those alone; many are a look at every file.
  let named: Vec<std::ffi::OsString> = if moving.len() <= 256 {
    let listed: Vec<u8> = moving.iter().flat_map(|path| git_name(&ws.root, path).into_iter().chain([0])).collect();
    literally(&listed)
      .split(|&b| b == 0)
      .filter(|spec| !spec.is_empty())
      .map(|spec| <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(spec.to_vec()))
      .collect()
  } else {
    Vec::new()
  };
  // The paths Git finds changed against its index, and those it has staged: every other is as committed.
  let mut changed = std::collections::HashSet::new();
  for args in [&["diff-files", "--name-only", "-z", "--"][..], &["diff-index", "--cached", "--name-only", "-z", "HEAD", "--"][..]] {
    let out = looking(git(&ws.root)).args(args).args(&named).output().map_err(|e| format!("cannot run git: {e}"))?;
    changed.extend(out.stdout.split(|&b| b == 0).filter(|path| !path.is_empty()).map(<[u8]>::to_vec));
  }
  let same = workspace::move_head_trusting(store, ws, target, &|path| !changed.contains(path))?;
  note_same(store, ws, same)
}

/// Where nv notes the files Git takes for what its commit has though their bytes are not the
/// commit's: one record for each, `<mode> <id> <mode> <id> <path>` and a NUL, what nv records of
/// the file first, then what the commit has. Ids name contents, but whether Git takes the one
/// for the other is its rules' to say, and those change (a filter, an attribute, a script a
/// filter runs): a record is believed only once Git, asked as the note is read, agrees. One whose
/// commit side is no longer the commit's is dropped when the note is next written.
const SAME_TO_GIT: &str = "git-same";

/// The files Git takes for its commit's, as noted (`SAME_TO_GIT`).
#[derive(Default)]
pub struct SameToGit(std::collections::HashMap<Vec<u8>, Vec<(Entry, Entry)>>);

impl SameToGit {
  /// As noted in the workspace at `root`: nothing where Git does not share the directory, or
  /// where nothing was ever noted, and then nothing is read but whether the note is there.
  pub fn of(root: &Path) -> SameToGit {
    let Ok(bytes) = std::fs::read(meta(root, SAME_TO_GIT)) else { return SameToGit::default() };
    let mut records = bytes.split(|&b| b == 0).filter(|record| !record.is_empty());
    // A note from before Git was asked about each of its files when it is read (PR 46's review)
    // is of no known rules.
    if records.next() != Some(ASKED) {
      return SameToGit::default();
    }
    let mut known: std::collections::HashMap<Vec<u8>, Vec<(Entry, Entry)>> = std::collections::HashMap::new();
    for record in records {
      let mut fields = record.splitn(5, |&b| b == b' ');
      let mut entry = || -> Option<Entry> {
        let mode = u32::from_str_radix(std::str::from_utf8(fields.next()?).ok()?, 8).ok()?;
        let id = unhex(std::str::from_utf8(fields.next()?).ok()?).and_then(|id| Id::try_from(id).ok())?;
        Some(Entry { mode, id })
      };
      if let (Some(now), Some(committed)) = (entry(), entry())
        && let Some(path) = fields.next()
      {
        known.entry(path.to_vec()).or_default().push((now, committed));
      }
    }
    // Git takes a file for its commit's under the rules it has now: its filters and line endings
    // from every configuration, their attributes, and what a filter itself reads (a script it
    // runs). Only Git knows all of that, so Git is asked again, of the noted files alone, as it
    // would answer `git diff HEAD`; a file it says differs is a change (PR 46's review).
    let mut paths: Vec<&Vec<u8>> = known.keys().collect();
    paths.sort();
    let Some(differ) = differ_from_head(root, &paths) else { return SameToGit::default() };
    known.retain(|path, _| !differ.contains(path));
    SameToGit(known)
  }

  /// Whether Git takes `now`, at `path`, for `committed`, as noted.
  pub fn same(&self, path: &[u8], now: Option<Entry>, committed: Option<Entry>) -> bool {
    let (Some(now), Some(committed)) = (now, committed) else { return false };
    self.0.get(path).is_some_and(|pairs| pairs.contains(&(now, committed)))
  }

  pub fn is_empty(&self) -> bool {
    self.0.is_empty()
  }
}

/// Note that Git takes these files for its commit's (`SAME_TO_GIT`), keeping of what was noted
/// before only what is still about the commit the workspace is on.
fn note_same(store: &mut Store, ws: &Workspace, same: Vec<workspace::SameToGit>) -> Result<()> {
  let was = SameToGit::of(&ws.root);
  if same.is_empty() && was.is_empty() {
    return Ok(());
  }
  let tree = match ws.base {
    Some(base) => root_of(store, &base)?,
    None => None,
  };
  // A path, what nv records of its file, and what the commit has: each a mode and an id.
  type Noted = (Vec<u8>, (u32, Id), (u32, Id));
  let mut kept: std::collections::BTreeSet<Noted> = std::collections::BTreeSet::new();
  let old = was.0.into_iter().flat_map(|(path, pairs)| pairs.into_iter().map(move |(now, committed)| (path.clone(), now, committed)));
  for (path, now, committed) in same.into_iter().chain(old) {
    let theirs = match tree {
      Some(tree) => crate::manifest::lookup(store, tree, &path)?,
      None => None,
    };
    if theirs == Some(committed) && now != committed {
      kept.insert((path, (now.mode, now.id), (committed.mode, committed.id)));
    }
  }
  let note = meta(&ws.root, SAME_TO_GIT);
  if kept.is_empty() {
    return match std::fs::remove_file(&note) {
      Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("cannot remove {}: {e}", note.display())),
      _ => Ok(()),
    };
  }
  let mut bytes = ASKED.to_vec();
  bytes.push(0);
  for (path, (now_mode, now), (mode, committed)) in kept {
    bytes.extend_from_slice(format!("{now_mode:o} {} {mode:o} {} ", hex(&now), hex(&committed)).as_bytes());
    bytes.extend_from_slice(&path);
    bytes.push(0);
  }
  crate::write_whole(&note, bytes)
}

/// The first record of the note: its files are asked about again, of Git, each time it is read.
const ASKED: &[u8] = b"asked";

/// Of these paths, those Git says differ from its commit (`git diff HEAD`, which takes a file as
/// its index has it where nothing about the file changed, and filters it again where something
/// did). None where Git could not say. One Git process for a few thousand paths, run only where a
/// note of files Git takes for the commit's is there to be read.
fn differ_from_head(root: &Path, paths: &[&Vec<u8>]) -> Option<std::collections::HashSet<Vec<u8>>> {
  use std::os::unix::ffi::OsStrExt;
  let mut differ = std::collections::HashSet::new();
  for some in paths.chunks(2048) {
    let (mut command, _copy) = looking_on_a_copy(root).ok()?;
    let out = command
      .env("GIT_LITERAL_PATHSPECS", "1")
      .args(["diff", "--name-only", "-z", "--no-renames", "--no-ext-diff", "HEAD", "--"])
      .args(some.iter().map(|path| std::ffi::OsStr::from_bytes(path)))
      .stdin(std::process::Stdio::null())
      .stderr(std::process::Stdio::null())
      .output()
      .ok()?;
    if !out.status.success() {
      return None;
    }
    differ.extend(out.stdout.split(|&b| b == 0).filter(|path| !path.is_empty()).map(<[u8]>::to_vec));
  }
  Some(differ)
}

/// Of the paths that differ between the commit the workspace is on and its recorded state,
/// those whose recorded file Git takes for the commit's: nothing to publish.
pub fn same_as_committed(store: &mut Store, ws: &Workspace, changed: &[(Vec<u8>, Option<Entry>)]) -> Result<Vec<Vec<u8>>> {
  let same = SameToGit::of(&ws.root);
  if same.is_empty() || changed.is_empty() {
    return Ok(Vec::new());
  }
  let tree = match ws.base {
    Some(base) => root_of(store, &base)?,
    None => None,
  };
  let mut out = Vec::new();
  for (path, now) in changed {
    let committed = match tree {
      Some(tree) => crate::manifest::lookup(store, tree, path)?,
      None => None,
    };
    if same.same(path, *now, committed) {
      out.push(path.clone());
    }
  }
  Ok(out)
}

/// A Git command nv runs only to look: it takes no lock it can do without, and so does not write
/// Git's index to note what it found out (`--no-optional-locks`). A refused commit leaves Git's
/// index file as it was, byte for byte.
fn looking(mut command: std::process::Command) -> std::process::Command {
  command.env("GIT_OPTIONAL_LOCKS", "0");
  command
}

/// A copy of Git's index for a Git that looks to read, and to write if it will: `git diff HEAD`
/// refreshes the index it reads and writes it back, `GIT_OPTIONAL_LOCKS` or not (seventeenth
/// round: a look, and a commit a hook refused, rewrote Git's index). Removed when dropped.
struct IndexCopy(Option<PathBuf>);

impl Drop for IndexCopy {
  fn drop(&mut self) {
    if let Some(copy) = &self.0 {
      let _ = std::fs::remove_file(copy);
    }
  }
}

/// `looking`, on a copy of Git's index: kept for as long as the copy is.
fn looking_on_a_copy(root: &Path) -> Result<(std::process::Command, IndexCopy)> {
  let index = root.join(".git").join("index");
  let mut command = looking(git(root));
  let Ok(when) = std::fs::metadata(&index).and_then(|meta| meta.modified()) else { return Ok((command, IndexCopy(None))) };
  // By its whole path, as Git reads a relative one from where it is started; with the index's
  // own time, as Git takes a file noted in the second the index was written for racily clean.
  let copy = std::fs::canonicalize(root).map_err(|e| e.to_string())?.join(".nv").join(format!("git-index-looking.{}", std::process::id()));
  let guard = IndexCopy(Some(copy.clone()));
  std::fs::copy(&index, &copy)
    .and_then(|_| std::fs::File::options().write(true).open(&copy))
    .and_then(|file| file.set_times(std::fs::FileTimes::new().set_modified(when).set_accessed(when)))
    .map_err(|e| format!("cannot copy Git's index to {}: {e}", copy.display()))?;
  command.env("GIT_INDEX_FILE", &copy);
  Ok((command, guard))
}

/// Say how the two stand. The exit code is 0 only when they are in step.
/// Nothing is changed: the next command of nv's that needs to catches up.
pub fn check(root: &Path) -> Result<(i32, String)> {
  let ws = Workspace::open(root)?;
  // The directory given may be inside the workspace: it is the workspace's top that Git has or has not.
  let root = ws.root.as_path();
  if !shared(root) {
    return Ok((0, "no Git repository here: nothing to be out of step with".into()));
  }
  let (branch, oid) = git_head(root);
  let short = |oid: &Option<String>| oid.as_ref().map_or("no commit".to_string(), |o| o.chars().take(7).collect());
  let Some(drift) = drift(&ws) else {
    return Ok((1, "a Git repository and an nv workspace share this directory but were never joined: `nv reconcile .` joins them".into()));
  };
  let mut store = Store::open(&ws.store)?;
  // Standing on a commit of Git's it could not take in, nv's commit for it has no Git id: it is
  // at that commit of Git's, as far as it can be.
  let stands = standing(&ws);
  let nv = match (ws.base, &stands) {
    (_, Some(stands)) => Some(stands.git.clone()),
    (Some(head), None) => Some(hex(&git_id_of(&mut store, &head)?)),
    (None, None) => None,
  };
  let both = format!("Git is at {} on {}, nv at {}", short(&oid), branch.as_deref().unwrap_or("no branch"), short(&nv));
  let (mut code, mut said) = match drift {
    Drift::InStep => (0, "in step".to_string()),
    Drift::NvMoved => (1, format!("nv caught up with a server and Git was not brought along: {both}\n`nv reconcile .` brings it")),
    // nv's own commit, which a publishing cut short made and did not take in, is not a move of
    // Git's (thirtieth round: it was called one).
    Drift::GitMoved(_) if own_commit_not_taken_in(&ws, &oid) => (
      1,
      format!(
        "nv's last commit was made by Git, and the command that published it was cut short before it took it in: {both}\nThe next command of nv's takes it in as this workspace's own, or now `nv reconcile .`"
      ),
    ),
    Drift::GitMoved(_) => (1, format!("Git moved: {both}\nnv takes that in the next time it is used, or now with `nv reconcile .`")),
    Drift::BothMoved(_) => (1, format!("both moved: {both}\n`nv reconcile .` takes Git's commits in and keeps nv's beside them")),
  };
  if let Some(stands) = &stands {
    said = format!("{said}\n{}", standing_said(stands));
  }
  if let Some(lock) = lock_said(root) {
    said = format!("{said}\n{lock}");
  }
  // A command cut short while it wrote files stops every command that records until it is
  // finished: said here too, as `status` says it (thirty-second round: a restore cut by SIGTERM,
  // every snapshot and commit refused, and `check` said only "in step").
  if let Err(why) = workspace::interrupted(&ws) {
    // Not "in step" first, nor exit 0, while nothing can be recorded (fifty-fifth round: read by
    // its first line or its exit code, it said all was well).
    if code == 0 {
      code = 1;
      said = said.replacen("in step", "Git and nv are at the same commit, but a command was cut short here:", 1);
    }
    said = format!("{said}\n{why}");
  }
  if let Some(off) = off_branch_said(&ws) {
    said = format!("{said}\n{off}");
  }
  Ok((code, said))
}

/// Whether Git's commit `oid` is one a publishing of nv's made, as its step noted, on where the two
/// last agreed: the workspace's own, not yet taken in.
fn own_commit_not_taken_in(ws: &Workspace, oid: &Option<String>) -> bool {
  let at = read_point(&ws.root).and_then(|point| point.git);
  oid.is_some() && published_on(&ws.root, at.as_deref()).as_ref() == oid.as_ref()
}

/// What a lock of Git's index left there means, for a command that only looks and so takes
/// nothing away (thirtieth round: after a killed commit neither `check` nor `status` said why
/// `git add` was refused).
/// Whether a commit says so, a lock nv left on Git's index: what is said of a publishing killed
/// before Git made its commit, and of one killed after.
pub fn lock_said(root: &Path) -> Option<String> {
  let said = std::fs::read(root.join(".git").join("index.lock")).ok()?;
  if !held_by_nv(&said) {
    return Some(
      "Git's index lock (`.git/index.lock`) is there: another Git is running, or one was stopped and left it behind. Once no Git is running here, remove it.".into(),
    );
  }
  // Killed before Git made a commit, nothing of the publishing reached Git: its commit is built in
  // an index of nv's own (thirty-second round: this said that reconcile brings Git's index up to
  // nv's commit, where none was made).
  // A step that outlived its command may still be making the commit: what it will have made is
  // not known yet (sixty-sixth round: this said no commit was made, and the step then made it).
  if left_lock_commit(root).is_none() && step_still_running(root) {
    return Some(
      "Git's index lock (`.git/index.lock`) is one an `nv commit` took: the command is gone, and the step it started is still making the commit. Leave the lock to it: once it is done, `nv check` says what it made, and the next command of nv's takes it in.".into(),
    );
  }
  Some(match left_lock_commit(root) {
    None => "Git's index lock (`.git/index.lock`) is one an `nv commit` took and did not let go of: it was killed while it prepared, and no commit was made. Git's index is as it was, and Git refuses to stage until the lock is gone: `nv reconcile .` takes it away, as the next command of nv's that records or publishes does. What nv recorded is kept, for the next `nv commit`.".into(),
    Some(made) => format!(
      "Git's index lock (`.git/index.lock`) is one an `nv commit` took and did not let go of: it was killed after Git made its commit {}. `nv reconcile .` takes it away and brings Git's index up to that commit, as the next command of nv's that records or publishes does; until then Git refuses to stage, and removed by hand, the lock leaves Git's index behind the commit, for the next `git commit` to take nv's change back out.",
      &made[..made.len().min(7)]
    ),
  })
}

/// Of a publishing killed holding Git's index lock, the commit Git made for it, if it made one:
/// found as `repair_under_left_lock` finds it.
fn left_lock_commit(root: &Path) -> Option<String> {
  let head = git_head(root).1;
  match PublishingNote::read(root) {
    Some(PublishingNote { before, message, mark: Some(mark), .. }) => made_unsaid(root, &before, mark, head.as_deref(), &message),
    // A note of an older nv says too little to tell; a step that brought Git's index up to its
    // commit and was killed before it let go of the lock left no note, and the commit noted as
    // published.
    Some(PublishingNote { before, .. }) => head.filter(|head| *head != before),
    None => noted_published(root).filter(|made| Some(made) == head.as_ref()),
  }
}

/// The note a publishing keeps of what it is about to commit (`git-publishing`), as far as its
/// first line says.
struct PublishingNote {
  /// The commit Git was on.
  before: String,
  /// How much of the index is nv's to commit: `all`, `some` or `these`.
  how: String,
  message: String,
  /// Where HEAD's log stood (a note of an older nv has none).
  mark: Option<LogMark>,
  /// The index nv built for Git, by its name in `.nv` (nor that).
  own: Option<String>,
}

impl PublishingNote {
  fn read(root: &Path) -> Option<PublishingNote> {
    let bytes = std::fs::read(meta(root, "git-publishing")).ok()?;
    let first = String::from_utf8_lossy(bytes.split(|&b| b == b'\n').next().unwrap_or_default()).into_owned();
    let fields: Vec<&str> = first.split(' ').collect();
    let mark = fields.get(3).and_then(|mark| {
      let (len, file) = mark.split_once(':')?;
      Some(LogMark { len: len.parse().ok()?, file: Some(file.parse::<u64>().ok()?).filter(|&file| file != 0) })
    });
    let message = fields.get(2).and_then(|said| unhex(said)).map(|said| String::from_utf8_lossy(&said).into_owned()).unwrap_or_default();
    Some(PublishingNote {
      before: fields.first().copied().unwrap_or("-").to_string(),
      how: fields.get(1).copied().unwrap_or("some").to_string(),
      message,
      mark,
      own: fields.get(4).filter(|name| name.starts_with("git-index-publishing.")).map(|name| name.to_string()),
    })
  }
}

/// What a command that only looks says where Git is not where nv last saw it, `listed` being what
/// it lists then: against which commit, and what takes Git's move in. `None` where Git has not moved.
pub fn moved_said(ws: &Workspace, listed: &str) -> Option<String> {
  let (Drift::GitMoved(oid) | Drift::BothMoved(oid)) = drift(ws)? else { return None };
  let mut said = if own_commit_not_taken_in(ws, &oid) {
    format!(
      "nv's last commit was made by Git, and the command that published it was cut short before it took it in, so {listed} the commit before it. The next command that records or publishes takes it in as this workspace's own; so does `nv reconcile <dir>`."
    )
  } else {
    format!(
      "Git has moved since nv last looked, so {listed} the commit nv knows. `nv reconcile <dir>` takes Git's move in; so does anything that records or publishes."
    )
  };
  if let Some(lock) = lock_said(&ws.root) {
    said = format!("{said}\nnv: {lock}");
  }
  Some(said)
}

/// Take in where Git is. Returns nv's id for Git's commit.
fn take_in(store: &mut Store, root: &Path, oid: &str) -> Result<Id> {
  let bytes = unhex(oid).and_then(|b| <[u8; 20]>::try_from(b).ok()).ok_or("Git's HEAD is not a commit id")?;
  if let Some(id) = store.of_git(&bytes) {
    return Ok(id);
  }
  // What nv took in last is behind this commit as a rule, and then only what is new is asked for.
  // Standing on a commit it could not take in, that is the last it took in before it.
  let known =
    |store: &mut Store, oid: &String| unhex(oid).and_then(|b| <[u8; 20]>::try_from(b).ok()).is_some_and(|b| store.of_git(&b).is_some());
  let have: Vec<String> = read_point(root)
    .and_then(|point| point.git)
    .filter(|oid| known(store, oid))
    .or_else(|| read_standing(root).and_then(|standing| standing.have).filter(|oid| known(store, oid)))
    .into_iter()
    .collect();
  // The commit nv and Git last agreed on can be gone from Git (taken back and pruned, eighty-fourth
  // round: every command of nv's failed on it from then on): then what is new is told from
  // everything behind Git's commit, of which nv skips what it has.
  match crate::git::import_beyond(store, root, oid, None, &have) {
    Err(why) if !have.is_empty() && why.contains("bad object") => {
      crate::git::import_beyond(store, root, oid, None, &[])?;
    }
    done => {
      done?;
    }
  }
  store.of_git(&bytes).ok_or_else(|| format!("commit {oid} did not import"))
}

/// Where Git is on a commit nv cannot take in (a name in it, or in a commit behind it, that no
/// tree of nv's may have): the commit, nv's private commit that holds what nv can of it, the last
/// commit of Git's nv took in before it, and the paths of Git's commit nv leaves out.
/// `<git id> <nv id> <git id or ->`, a line of why, then `<mode> <path>` and a NUL for each path.
const STANDING: &str = "git-standing";

#[derive(Clone, Debug)]
pub struct Standing {
  pub git: String,
  pub nv: Id,
  have: Option<String>,
  /// Which commit of Git's nv could not take in, and why, as the import said.
  pub why: String,
  pub left_out: Vec<crate::git::LeftOut>,
}

fn read_standing(root: &Path) -> Option<Standing> {
  parse_standing(&std::fs::read(meta(root, STANDING)).ok()?)
}

/// Each commit of Git's nv has stood on, by Git's id, noted as `git-standing` notes the one it
/// stands on: nv's commit for it is the same each time Git is back there, and a mark made there
/// is somewhere to go again (a review of the thirty-first round: back on a commit stood on before,
/// nv made a second commit of its own for it, and the mark was "from before Git moved"). Apart
/// from the map of Git's ids, which never names a commit Git does not have.
const STOOD: &str = "git-stood";

fn stood_note(root: &Path, oid: &str) -> Option<PathBuf> {
  (matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())).then(|| meta(root, STOOD).join(oid))
}

/// How nv stood on Git's commit `oid`, where it has, and the store still has its commit for it.
fn stood_on(store: &Store, root: &Path, oid: &str) -> Option<Standing> {
  let standing = parse_standing(&std::fs::read(stood_note(root, oid)?).ok()?)?;
  (standing.git == oid && store.contains(&standing.nv)).then_some(standing)
}

/// Whether nv's commit `id` is one it made for a commit of Git's it stood on: private, and never
/// a move of nv's for Git to be brought along to, nor one to give Git (a review of the
/// thirty-first round: a follow killed on its way, and Git reset, and the next command gave Git
/// nv's commit and moved Git's HEAD to it). Asked only where nv's commit is not Git's.
fn stood_in(root: &Path, id: &Id) -> bool {
  let at = |name: String| std::fs::read(meta(root, STOOD).join(name)).ok().and_then(|bytes| parse_standing(&bytes));
  read_standing(root).is_some_and(|standing| standing.nv == *id)
    || std::fs::read_dir(meta(root, STOOD)).is_ok_and(|dir| {
      dir.flatten().filter_map(|entry| entry.file_name().into_string().ok()).any(|name| at(name).is_some_and(|s| s.nv == *id))
    })
}

fn parse_standing(bytes: &[u8]) -> Option<Standing> {
  let end = bytes.iter().position(|&b| b == b'\n')?;
  let head = std::str::from_utf8(&bytes[..end]).ok()?;
  let mut fields = head.split(' ');
  let git = fields.next()?.to_string();
  let nv = unhex(fields.next()?).and_then(|b| Id::try_from(b).ok())?;
  let have = fields.next().filter(|f| *f != "-").map(str::to_string);
  let rest = &bytes[end + 1..];
  let end = rest.iter().position(|&b| b == b'\n')?;
  let why = String::from_utf8_lossy(&rest[..end]).into_owned();
  let mut left_out = Vec::new();
  for record in rest[end + 1..].split(|&b| b == 0).filter(|record| !record.is_empty()) {
    let space = record.iter().position(|&b| b == b' ')?;
    let mode = u32::from_str_radix(std::str::from_utf8(&record[..space]).ok()?, 8).ok()?;
    left_out.push((record[space + 1..].to_vec(), mode));
  }
  Some(Standing { git, nv, have, why, left_out })
}

fn write_standing(root: &Path, standing: &Standing) -> Result<()> {
  let bytes = standing_bytes(standing);
  if let Some(note) = stood_note(root, &standing.git) {
    std::fs::create_dir_all(meta(root, STOOD)).map_err(|e| format!("cannot make {}: {e}", meta(root, STOOD).display()))?;
    crate::write_whole(&note, &bytes)?;
  }
  crate::write_whole(&meta(root, STANDING), bytes)
}

fn standing_bytes(standing: &Standing) -> Vec<u8> {
  let mut bytes =
    format!("{} {} {}\n{}\n", standing.git, hex(&standing.nv), standing.have.as_deref().unwrap_or("-"), standing.why.replace('\n', " "))
      .into_bytes();
  for (path, mode) in &standing.left_out {
    bytes.extend_from_slice(format!("{mode:o} ").as_bytes());
    bytes.extend_from_slice(path);
    bytes.push(0);
  }
  bytes
}

/// Whether the workspace stands on a commit of Git's that nv could not take in: what it stands on,
/// as long as its commit is nv's for it. `None` everywhere else, at the cost of one file not found.
pub fn standing(ws: &Workspace) -> Option<Standing> {
  if !shared(&ws.root) {
    return None;
  }
  read_standing(&ws.root).filter(|standing| ws.base == Some(standing.nv))
}

/// The paths of Git's commit that nv leaves out of what it records, standing on it: to a look
/// they are neither files nv has nor files new to it.
pub fn left_out_of_git(ws: &Workspace) -> Option<std::collections::HashSet<Vec<u8>>> {
  standing(ws).map(|standing| standing.left_out.into_iter().map(|(path, _)| path).collect())
}

/// Paths named in a line: the first four, and how many more.
fn named_in_a_line(paths: &[Vec<u8>]) -> (String, &'static str, &'static str) {
  let named: Vec<String> = paths.iter().take(4).map(|path| format!("`{}`", String::from_utf8_lossy(path))).collect();
  let more = if paths.len() > named.len() { format!(" and {} more", paths.len() - named.len()) } else { String::new() };
  let (is, it) = if paths.len() == 1 { ("is", "it") } else { ("are", "them") };
  (format!("{}{more}", named.join(", ")), is, it)
}

/// What `status` says of the files of a name no tree of nv's may have that Git's index has
/// (`Looked::left_to_git`).
pub fn left_to_git_said(paths: &[Vec<u8>]) -> String {
  let (named, is, it) = named_in_a_line(paths);
  format!(
    "{named} {is} staged in Git's index with a name no tree of nv's may have (one a file system takes for `.git` or `.nv`, or a path past {} bytes): nv leaves {it} to Git. It records nothing of {it}, never writes or removes {it}, and `nv commit` leaves {it} staged. `git commit` commits {it}, and nv then stands on that commit without taking in its history, which stops `nv push` and `nv sync` until the name is out of the history. For nv to record {it}, rename {it} with `git mv`.",
    crate::manifest::MAX_PATH,
  )
}

/// What `status` says of the files of such a name that Git's index does not have
/// (`Looked::unnameable`): every command that records refuses them.
pub fn unnameable_said(paths: &[Vec<u8>]) -> String {
  let (named, is, it) = named_in_a_line(paths);
  format!(
    "{named} {is} not in Git's index and {is} named as no tree of nv's may have (one a file system takes for `.git` or `.nv`, or a path past {} bytes): snapshots, marks, restores and `nv commit` refuse {it}, and record nothing, until {it} {is} renamed, removed, or left out with a line in `.gitignore` (or in `.nv/exclude`, which is this workspace's alone).",
    crate::manifest::MAX_PATH,
  )
}

/// What is said of standing on Git's commit without its history, by `check`, `status` and the
/// command that began to.
pub fn standing_said(standing: &Standing) -> String {
  let mut said = format!(
    "Git is on {}, which nv cannot take in: it, or a commit behind it, has a name no tree of nv's may have, or a tree Git would not write today ({}).",
    &standing.git[..standing.git.len().min(7)],
    standing.why
  );
  let named: Vec<String> = standing
    .left_out
    .iter()
    .take(4)
    .map(|(path, mode)| crate::manifest::unrecordable(path, Some(*mode)).unwrap_or_else(|| format!("`{}`", String::from_utf8_lossy(path))))
    .collect();
  if !named.is_empty() {
    said.push_str(&format!(
      "\nLeft out of what nv records, and never written or removed by nv{}:\n{}",
      if standing.left_out.len() > named.len() {
        format!(" ({} paths; the first {})", standing.left_out.len(), named.len())
      } else {
        String::new()
      },
      named.join("\n")
    ));
  }
  said.push_str(
    "\nnv stands on Git's commit without taking in its history: snapshots, marks, restores and `nv commit` (made by Git) go on as before. What needs the history as nv's is refused: `nv push`, `nv sync`, links. To get past it, take the name out of the history with Git, or write the tree again (`git rebase -i` from before the commit that added it, or `git filter-repo`), or move Git to a commit before it; nv takes in the rest then.",
  );
  said
}

/// `standing_said` in a line, for a command that lists something else.
pub fn standing_short(standing: &Standing) -> String {
  let left = match standing.left_out.len() {
    0 => String::new(),
    1 => format!("; `{}` is left out of what nv records", String::from_utf8_lossy(&standing.left_out[0].0)),
    n => format!("; {n} of its paths are left out of what nv records"),
  };
  format!(
    "Git is on {}, which nv cannot take in, and nv stands on it without its history{left}. `nv check <dir>` says why, and how to get past it.",
    &standing.git[..standing.git.len().min(7)],
  )
}

/// Refuse what needs the history the workspace stands on to be nv's, where it is not.
pub fn refuse_standing(ws: &Workspace, what: &str) -> Result<()> {
  match standing(ws) {
    None => Ok(()),
    Some(standing) => Err(format!("{what} is refused, and nothing was touched. {}", standing_said(&standing))),
  }
}

/// The branch a workspace joined to a ref publishes from: the one it was on when it was joined
/// (`nv remote`, `nv clone`), `branch <name>`, or `no branch` where it was on none.
const PUBLISHES_FROM: &str = "publishes-from";

/// The branch the workspace is on: beside Git, Git's (`None` inside where Git is on no branch);
/// with no Git beside it, the one `nv git` is on (`.nv/git-head`). `None` for a workspace with no
/// Git beside it that `nv git` has never put on a branch or off one: it has no branches.
fn on_branch(ws: &Workspace) -> Option<Option<String>> {
  if shared(&ws.root) {
    return Some(git_head(&ws.root).0);
  }
  let head = std::fs::read_to_string(meta(&ws.root, "git-head")).ok()?;
  Some(head.trim().strip_prefix("ref: ").map(str::to_string))
}

/// Whether Git has a branch of this name, read from its files.
fn git_has_branch(root: &Path, name: &str) -> bool {
  let dir = root.join(".git");
  dir.join("refs").join("heads").join(name).is_file()
    || std::fs::read_to_string(dir.join("packed-refs"))
      .is_ok_and(|packed| packed.lines().any(|line| line.strip_suffix(name).is_some_and(|rest| rest.ends_with(" refs/heads/"))))
}

/// The branch the workspace publishes from, as noted when it was joined to its ref; for one
/// joined before that was noted, the branch of the ref's name where there is one. `None` where
/// nothing says, and the first push or sync notes the branch it is on.
fn publishes_from(ws: &Workspace) -> Option<Option<String>> {
  if let Ok(text) = std::fs::read_to_string(meta(&ws.root, PUBLISHES_FROM)) {
    let text = text.trim_end_matches('\n');
    if text == "no branch" {
      return Some(None);
    }
    if let Some(name) = text.strip_prefix("branch ") {
      return Some(Some(name.to_string()));
    }
  }
  let name = ws.remote_ref.as_deref()?;
  let has = if shared(&ws.root) {
    git_has_branch(&ws.root, name)
  } else {
    // The store's own branches, as `nv git` keeps them, without opening it.
    ws.store.join("refs").join("heads").join(name).is_file()
  };
  has.then(|| Some(name.to_string()))
}

/// Note the branch the workspace is on as the one it publishes from: when it is joined to a ref.
pub fn note_publishes_from(ws: &Workspace) -> Result<()> {
  let Some(now) = on_branch(ws) else { return Ok(()) };
  let text = match now {
    Some(name) => format!("branch {name}\n"),
    None => "no branch\n".to_string(),
  };
  crate::write_whole(&meta(&ws.root, PUBLISHES_FROM), text)
}

/// The branch the workspace is on, and the one it publishes from, where they are not the same.
fn off_branch(ws: &Workspace) -> Option<(Option<String>, Option<String>)> {
  ws.remote.as_ref()?;
  let now = on_branch(ws)?;
  let from = publishes_from(ws)?;
  (now != from).then_some((now, from))
}

fn branch_named(branch: &Option<String>) -> String {
  branch.as_ref().map_or("no branch".to_string(), |name| format!("`{name}`"))
}

/// Where it is on another branch than the one it publishes from: who is on which, and from which
/// the workspace publishes, to which ref.
fn off_branch_stated(ws: &Workspace, now: &Option<String>, from: &Option<String>) -> String {
  let who = if shared(&ws.root) { "Git" } else { "`nv git`" };
  format!(
    "{who} is on {}, and the workspace publishes from {}, to `{}` on {}",
    branch_named(now),
    branch_named(from),
    ws.remote_ref.as_deref().unwrap_or("?"),
    ws.remote.as_deref().unwrap_or("?")
  )
}

/// Refuse a command that moves work between the workspace and its ref (`push`, `sync`, `publish`,
/// a restore to where the ref was) while the branch it is on is not the one it publishes from.
/// Git's own `git push` from another branch goes to a branch of that name, or is refused for want
/// of one, and its `git pull` there does not bring in the other branch's (mizchi/newvcs#94: the
/// commit of a local branch was pushed to the shared ref, and nothing said so). Nothing is
/// touched. Where nothing noted the branch yet, the one it is on is noted, and the command goes on.
pub fn refuse_off_branch(ws: &Workspace, what: &str, would: &str) -> Result<()> {
  if ws.remote.is_none() {
    return Ok(());
  }
  if let Some(why) = off_branch_refusal(ws, what, would) {
    return Err(why);
  }
  // Catching up writes files before Git is brought along: in the middle of something Git has to
  // finish itself, what came would be left as changes of this writer's once Git is done, and
  // published as such (thirty-seventh round). As `git pull` does, nothing is touched. So too while
  // Git's index holds work brought in and not concluded, which leaves no such file (a squash
  // merge, a conflict `git cherry-pick -n` left): a push landed, and its catch-up wrote the ref's
  // change into a file holding Git's markers and settled Git's index for it (seventy-second round).
  if shared(&ws.root)
    && let Some(busy) = bringing_in(&ws.root)
  {
    return Err(format!(
      "{what} is refused, and nothing was touched: Git is in the middle of {busy}: {}; then run it again",
      how_to_end(busy)
    ));
  }
  if !meta(&ws.root, PUBLISHES_FROM).exists() && on_branch(ws).is_some() {
    note_publishes_from(ws)?;
  }
  Ok(())
}

/// Why `refuse_off_branch` refuses, or `None`; it writes nothing, and is asked before the
/// workspace is held as well (`nv publish`, before it waits for the watcher and the conditions).
/// `{now}` in `would` is the branch the workspace is on.
pub fn off_branch_refusal(ws: &Workspace, what: &str, would: &str) -> Option<String> {
  let (now, from) = off_branch(ws)?;
  let git = if shared(&ws.root) { "git" } else { "nv git" };
  let back = match &from {
    Some(name) => format!(" `{git} switch {name}` goes back to it."),
    None => String::new(),
  };
  let (url, name) = (ws.remote.as_deref().unwrap_or("?"), ws.remote_ref.as_deref().unwrap_or("?"));
  let join = match &now {
    Some(here) => format!(
      " `nv remote <dir> {url} <ref>` run on `{here}` has the workspace publish from it to that ref from then on: one of its own, such as `{here}`, leaves `{name}` as it is."
    ),
    None => format!(" `nv remote <dir> {url} <ref>` run here has the workspace publish from no branch to that ref from then on."),
  };
  Some(format!(
    "{what} is refused, and nothing was touched: {}; {what} would {}.{back}{join}",
    off_branch_stated(ws, &now, &from),
    would.replace("{now}", &branch_named(&now)),
  ))
}

/// What a command that only looks (`status`, `pending`, `check`) says where the workspace is on
/// another branch than the one it publishes from. `None` everywhere else.
pub fn off_branch_said(ws: &Workspace) -> Option<String> {
  let (now, from) = off_branch(ws)?;
  Some(format!("{}: `nv push` and `nv sync` are refused until it is back on {}", off_branch_stated(ws, &now, &from), branch_named(&from)))
}

/// Take in Git's commit `oid`, or, where it cannot be (a name no tree of nv's may have, in it or
/// behind it), stand on it: nv's id for what it holds of it, and whether it stands. Git is Git
/// and nv follows; what nv writes it can read; so nv follows without taking in what it could not
/// read, and leaves out of what it records the paths it could not have (thirty-first round: one
/// raw commit of `t/.NV` stopped every command of nv's there for good).
/// The note of where it stands is the caller's to write, once the store has what it names.
fn take_in_or_stand(store: &mut Store, root: &Path, oid: &str) -> Result<(Id, Option<Standing>)> {
  // Stood on before, it is stood on as it was: one commit of nv's for it.
  if let Some(standing) = stood_on(store, root, oid) {
    return Ok((standing.nv, Some(standing)));
  }
  let point = read_point(root).unwrap_or_default();
  let standing = read_standing(root);
  let on_standing = standing.as_ref().filter(|s| Some(&s.git) == point.git.as_ref() && Some(s.nv) == point.nv);
  // On top of the commit stood on, it has what nv cannot take in as well: not asked again, which
  // would be a look at every commit since the last nv took in.
  let above = on_standing.is_some_and(|s| {
    s.git == oid
      || crate::git::git(root)
        .args(["merge-base", "--is-ancestor", &s.git, oid])
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
  });
  let why = match on_standing {
    Some(s) if above => s.why.clone(),
    _ => match take_in(store, root, oid) {
      Ok(id) => return Ok((id, None)),
      Err(why) if why.starts_with(crate::git::CANNOT_TAKE_IN) => why,
      Err(why) => return Err(why),
    },
  };
  let from = match (&point.git, point.nv) {
    (Some(git), Some(nv)) => Some((git.as_str(), nv)),
    _ => None,
  };
  // What Git's commit nv stood on had left out, and the last commit nv took in: known from the
  // note where the two last agreed on the commit stood on, and from the commit itself where that
  // was one nv took in.
  let real = |store: &mut Store, (git, nv): (&str, Id)| store.git_of(&nv).is_some_and(|known| hex(&known) == git);
  let (left_out, have) = match (on_standing, from) {
    (Some(s), _) => (Some(s.left_out.clone()), s.have.clone()),
    (None, Some(from)) if real(store, from) => (Some(Vec::new()), Some(from.0.to_string())),
    _ => (None, None),
  };
  let now = workspace::now_nanos() / 1_000_000_000;
  let author = crate::AUTHOR;
  let rest = format!(
    "author {author} {now} +0000\ncommitter {author} {now} +0000\n\nGit's commit {oid}, as far as nv can hold it: nv cannot take it in\n"
  )
  .into_bytes();
  let (id, left_out) = crate::git::stand_in(store, root, from, left_out, oid, rest)?;
  Ok((id, Some(Standing { git: oid.to_string(), nv: id, have, why, left_out })))
}

/// Put the two in step, whichever moved, and say what was done if anything
/// was. Nothing either side committed is dropped. Every command of nv's
/// that builds on where the workspace stands does this first.
pub fn follow(store: &mut Store, ws: &mut Workspace) -> Result<Option<String>> {
  follow_as(store, ws, true)
}

/// How the two drifted, as `follow` takes it: a commit of nv's that came from Git, and did not
/// live to write down that the two agreed there, is a move of Git's, not of nv's.
fn drift_to_follow(store: &mut Store, ws: &Workspace) -> Option<Drift> {
  let mut state = drift(ws)?;
  // nv's head is the commit a publishing made, which did not live to write down that the two
  // agreed there: it came from Git, not from a server, and Git has moved from it since (a
  // `git reset`). Git moved last (twenty-fourth round: Git was moved forward again, over the
  // reset, with the files as the reset left them).
  if state == Drift::NvMoved
    && let Some(made) = noted_published(&ws.root).and_then(|made| unhex(&made)).and_then(|b| <[u8; 20]>::try_from(b).ok())
    && store.of_git(&made).is_some_and(|made| ws.base == Some(made))
  {
    state = Drift::GitMoved(git_head(&ws.root).1);
  }
  // Nor is a commit of Git's that a follow took in, and did not live to write down that the two
  // agreed there (twenty-sixth round: taken back with `git reset HEAD~1`, it was brought back to
  // Git over the reset).
  else if state == Drift::NvMoved
    && let Some(taken) =
      std::fs::read_to_string(meta(&ws.root, FOLLOWING)).ok().and_then(|t| unhex(t.trim())).and_then(|b| <[u8; 20]>::try_from(b).ok())
    && store.of_git(&taken).is_some_and(|taken| ws.base == Some(taken))
  {
    state = Drift::GitMoved(git_head(&ws.root).1);
  }
  // Nor is nv's commit for one of Git's it stood on, which a follow made and did not live to
  // write down that the two agreed there: it is private, and never given to Git.
  else if state == Drift::NvMoved && ws.base.is_some_and(|base| store.git_of(&base).is_none() && stood_in(&ws.root, &base)) {
    state = Drift::GitMoved(git_head(&ws.root).1);
  }
  Some(state)
}

/// Paths, each with the mode and content it had where the two last agreed (none: not there).
pub type Undone = std::collections::HashMap<Vec<u8>, Option<(u32, Id)>>;

/// What Git's cleaning put back, while Git is still to be brought along to where a sync left nv,
/// of what the sync had written: each path as the sync found it, and as it is on disk again.
/// The next command that builds on the workspace puts it back as the ref has it
/// (`put_back_undone`); it is not the writer's edit, and a snapshot does not record it as one
/// (eighty-third round: a mark held it, and going back to the mark took the other writer's
/// change off the ref). Where the sync left a path with both versions, the writer's word decides,
/// and it is recorded as it is.
pub fn undone_in_window(ws: &Workspace) -> Option<Undone> {
  if !matches!(drift(ws)?, Drift::NvMoved) {
    return None;
  }
  let mut store = Store::open(&ws.store).ok()?;
  if !matches!(drift_to_follow(&mut store, ws)?, Drift::NvMoved) {
    return None;
  }
  let (was, head) = (read_point(&ws.root)?.nv?, ws.base?);
  let (from, to) = (root_of(&mut store, &was).ok()?, root_of(&mut store, &head).ok()?);
  let clashed = crate::remote::left_with_both(ws);
  let mut out = std::collections::HashMap::new();
  for (path, _) in crate::manifest::diff(&mut store, from, to).ok()? {
    if clashed.contains(&path) || workspace::link_on_the_way(&ws.root, &path).is_some() {
      continue;
    }
    let old = match from {
      Some(from) => crate::manifest::lookup(&mut store, from, &path).ok()?,
      None => None,
    };
    if old.is_some_and(|e| e.is_dir() || e.mode == crate::manifest::MODE_GITLINK) {
      continue;
    }
    out.insert(path, old.map(|e| (e.mode, e.id)));
  }
  Some(out)
}

/// What `follow` does where Git moved, and nothing where only nv did: Git is not moved. For what
/// runs behind the writer, the watcher and the hook after a tool's write, which no command of the
/// writer's started: Git's HEAD moving then moves it under whatever Git command is running
/// (thirty-seventh round). The next command of nv's brings Git along.
pub fn follow_gits_moves(store: &mut Store, ws: &mut Workspace) -> Result<Option<String>> {
  follow_as(store, ws, false)
}

fn follow_as(store: &mut Store, ws: &mut Workspace, move_git: bool) -> Result<Option<String>> {
  if shared(&ws.root) {
    wait_for_step(&ws.root)?;
    keep_from_cleaning(&ws.root);
    // What a publishing killed part-way left (seventeenth round, C6: kept until the next one, Git's
    // index lock refused the user's `git add` meanwhile): no step is alive, and the workspace is
    // this command's.
    repair_under_left_lock(&ws.root)?;
    let_go_of_index(&ws.root);
    clear_index_held(&ws.root);
    clear_index_copies(&ws.root.join(".nv"));
  }
  repair(&ws.root)?;
  // A file Git let go of and was given back without a commit (`git add -N`, `git add`) is tracked
  // to Git again, and `git commit -a` commits a write to it: it is no longer left out, whether or
  // not Git's HEAD moved (fifty-seventh round: a mark left the write out, a commit had nothing to
  // commit, and a restore removed the file). Asked of Git only while something is noted.
  if shared(&ws.root) {
    note_untracked_by_git(&ws.root, &[])?;
  }
  let Some(state) = drift_to_follow(store, ws) else { return Ok(None) };
  let root = ws.root.clone();
  let (branch, _) = git_head(&root);
  let was = read_point(&root).and_then(|point| point.nv);
  match state {
    Drift::InStep => {
      // What a publishing or a follow noted is done with once the two agree, wherever they agree.
      let _ = std::fs::remove_file(meta(&root, PUBLISHED));
      let _ = std::fs::remove_file(meta(&root, FOLLOWING));
      // Not what a restore noted while Git is in the middle of something that has not moved HEAD
      // yet (a `merge --no-commit`): the commit that concludes it is the move the note is for
      // (seventy-first round: the note went at the next look, and the commit after the merge
      // published the restore's file over the branch's change).
      if bringing_in(&root).is_none() {
        let _ = std::fs::remove_file(meta(&root, RESTORED));
        let _ = std::fs::remove_file(meta(&root, WENT_BACK));
        let _ = std::fs::remove_file(meta(&root, WENT_BACK_PENDING));
      }
      Ok(None)
    }
    Drift::NvMoved if !move_git => Ok(None),
    Drift::NvMoved => mirror(store, ws, was).map(|put_back| {
      // Git is where nv is: what a restore noted for a move of Git's is done with (Git's operation
      // that was under way was given up).
      let _ = std::fs::remove_file(meta(&root, RESTORED));
      let _ = std::fs::remove_file(meta(&root, WENT_BACK));
      let _ = std::fs::remove_file(meta(&root, WENT_BACK_PENDING));
      Some(format!("Git brought along to where nv is{}", put_back.said()))
    }),
    Drift::GitMoved(oid) | Drift::BothMoved(oid) => {
      let stood = standing(ws).is_some();
      let (id, stands) = match &oid {
        Some(oid) => {
          // Written as it goes, by a look as well: what is taken in from Git is not worked out
          // again from the store.
          let (id, stands) = store.taking_in(|store| take_in_or_stand(store, &root, oid))?;
          (Some(id), stands)
        }
        None => (None, None),
      };
      crate::limits::die_at("follow-taken-in");
      // A command that only looks, at a store with a torn end it may not cut, keeps what it took
      // in to itself: nothing that names it is saved, and the next command follows Git again (a
      // review of the pull request: where the workspace stands was saved naming commits the
      // store never had).
      store.keep_taken_in()?;
      if store.withheld() {
        return Ok(None);
      }
      // Standing on a commit nv cannot take in, what it stands on is noted before anything says
      // the two agree there: killed in between, the next command follows again.
      if let Some(stands) = &stands {
        write_standing(&root, stands)?;
      }
      // A commit a publishing of nv's made, and did not live to take in: the workspace's own, as
      // it would have been, wherever it was made, as long as it is on the line Git is on now. The
      // note names the very commit, which nothing but that publishing made (model of the commit
      // beside Git, `follow-line`: made on a commit the user made while nv prepared, it was taken
      // for one of Git's).
      let mut own = false;
      if let (Some(made), Some(theirs)) = (noted_published(&root), id)
        && let Some(made) = unhex(&made).and_then(|b| <[u8; 20]>::try_from(b).ok()).and_then(|b| store.of_git(&b))
        && holds(store, theirs, made)?
      {
        ws.log_commits(store, &[made])?;
        own = made == theirs;
      }
      // Stood on, the commit a publishing of nv's made is nv's commit for it: the workspace's own
      // as well.
      if let (Some(_), Some(theirs)) = (&stands, id)
        && noted_published(&root).is_some_and(|made| Some(&made) == oid.as_ref())
      {
        ws.log_commits(store, &[theirs])?;
        own = true;
      }
      // What nv has that Git's commit does not hold came from a server. It is given to Git under a name.
      // One Git has itself (a commit Git made and moved away from, taken in by a command that was
      // killed before it wrote that down) is Git's, and not given to it again (twenty-fourth round:
      // a branch `nv-kept-…` was made, and a server spoken of where there was none).
      let mut kept = None;
      if let (Some(mine), Some(theirs)) = (ws.base, id)
        && Some(mine) != was
        && !holds(store, theirs, mine)?
        // nv's commit for one of Git's it stood on did not come from a server, and is not Git's to have.
        && !(store.git_of(&mine).is_none() && stood_in(&root, &mine))
        // Given to Git and not yet under its name, by a command that failed or was killed between
        // the two, it is in Git's objects all the same (a reviewer of the pull request: the next
        // command found it there and made no branch, and nothing named nv's commit any more).
        && (!git_has(store, &root, &mine)
          || std::fs::read_to_string(meta(&root, KEEPING)).is_ok_and(|noted| noted.trim() == hex(&mine))
          // Handed to Git by a bringing along that went no further (Git committed before its
          // lock was taken, or it was killed holding it): Git has it under nv's name only, and it
          // is no commit of Git's (ninety-first round: a push's catching up was then taken for a
          // going back, the ref's change in Git's commit for a revert, and the old version was
          // put back and published).
          // Only where it went forward to the ref as it was last seen, which the point the two last
          // agreed is short of: what a going back handed over is not the server's.
          || (mirroring_names(store, &root, &mine)
            && match ws.pushed {
              Some(seen) => holds(store, mine, seen)? && !was.map_or(Ok(false), |was| holds(store, was, seen))?,
              None => false,
            }))
      {
        let name = format!("refs/heads/nv-kept-{}", &hex(&mine)[..8]);
        // Git's id of a commit needs every version of a file the ref went through, where a sync
        // fetched the last.
        crate::remote::fetch_for_export(store, ws)?;
        crate::write_whole(&meta(&root, KEEPING), format!("{}\n", hex(&mine))).map_err(|e| e.to_string())?;
        crate::git::export(store, &mine, &root, &name)?;
        let _ = std::fs::remove_file(meta(&root, KEEPING));
        if mirroring_names(store, &root, &mine) {
          let _ = run_git(&root, &["update-ref", "-d", "refs/nv/mirroring"]);
        }
        kept = Some(name);
      }
      let mut put_back: Vec<String> = Vec::new();
      let mut gone_back: Vec<String> = Vec::new();
      let mut took_back: Option<(Id, Vec<String>)> = None;
      let mut restored_back: Vec<String> = Vec::new();
      // What nv had recorded and not published is, from here on, a difference between the files
      // and Git's commit like any other. A command that trusts reported writes has to be told
      // of those paths again, or it would never look at them.
      let root_of = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
      if ws.head != ws.base {
        let (from, to) = (root_of(store, ws.base)?, root_of(store, ws.head)?);
        for (path, _) in crate::manifest::diff(store, from, to)? {
          let _ = ws.record(&path);
        }
      }
      // And the paths where Git's commit is not what nv took the files for: Git may have moved
      // without writing them (`git reset --soft`), and they then differ from where it is.
      // Only where the file is still as nv noted it: one Git wrote as it moved is Git's commit's.
      if ws.head != id {
        let (from, to) = (root_of(store, ws.head)?, root_of(store, id)?);
        let index = ws.load_index();
        let differ: Vec<_> =
          crate::manifest::diff(store, from, to)?.into_iter().filter(|(path, _)| workspace::still_as_indexed(ws, &index, path)).collect();
        // A commit Git made on the point the two last agreed, while nv went on from there with
        // what came from a server (a `git commit` made while a sync wrote): the files nv wrote
        // of the server's, still as it wrote them, are put back as Git's commit has them. Left,
        // they were the ref's change on disk as one of the workspace's own, and the next commit
        // published it (sixty-first round: a push took back a revert the ref had made since).
        // nv's commit is under its branch, and the next sync brings the ref's change as the ref's.
        // A commit Git made while a restore wrote (after its last look at Git, before its last
        // file was in place): the files the restore wrote that Git's move changed, still as the
        // restore wrote them, are put back as Git's commit has them. Git's commit is the later
        // word; what the restore went to is its state, and what was on disk before it is kept.
        // Left, they were a revert of the user's commit, and the next commit published it
        // (sixty-eighth round).
        // What Git's move made is what its commit has beyond where it and that point meet: a reset
        // back made nothing, and what it goes back to is older than the restore (sixty-ninth round:
        // after `git reset HEAD~1` in the window, the restore's files were set to the commit reset
        // to, which neither order of the two gives).
        if let (Some(over), Some(was), Some(theirs)) = (still_as_noted(&root, RESTORED), was, id) {
          let met = first_parents_meet(store, was, theirs)?.unwrap_or(was);
          let (agreed, git_has) = (root_of(store, Some(met))?, root_of(store, Some(theirs))?);
          // Each as Git's commit has it, whatever nv's index says: the note has already said the
          // file is as the restore wrote it, and a follow between may have left the index on a
          // commit of Git's that the file is not (seventy-second round: a series whose first step
          // moved HEAD and whose next stopped, concluded after the restore).
          let moved: Vec<crate::manifest::Change> = crate::manifest::diff(store, agreed, git_has)?
            .into_iter()
            .filter(|(path, _)| over.contains(path))
            .map(|(path, _)| {
              let entry = git_has.map_or(Ok(None), |at| crate::manifest::lookup(store, at, &path))?;
              Ok((path, entry))
            })
            .collect::<Result<_>>()?;
          let moved = as_gits_index_has(store, &root, moved)?;
          let moved = gits_to_have_left(store, agreed, moved)?;
          put_back_as_git_has(store, ws, None, from, from, &moved, &mut restored_back)?;
        }
        // Whatever Git's move was: a commit on top of that point, or one that took the
        // workspace's own commit back (`git commit --amend`, `git reset HEAD~1`). What the sync
        // wrote is the ref's either way (sixty-ninth round: after an amend or a reset back it was
        // left as the workspace's own, and a push took the other writer's revert back).
        if kept.is_some()
          && let (Some(was), Some(_)) = (was, id)
        {
          let (agreed, base) = (root_of(store, Some(was))?, root_of(store, ws.base)?);
          let from_server: std::collections::HashSet<Vec<u8>> =
            crate::manifest::diff(store, agreed, base)?.into_iter().map(|(path, _)| path).collect();
          let differ = as_gits_index_has(store, &root, differ.iter().filter(|(path, _)| from_server.contains(path)).cloned().collect())?;
          let differ = gits_to_have_left(store, agreed, differ)?;
          put_back_as_git_has(store, ws, Some(&from_server), base, from, &differ, &mut put_back)?;
        }
        // A commit Git made on the point the two last agreed, while nv went back from there
        // (`nv restore <dir> before-sync` over what a sync brought, `pushed` over the workspace's
        // own commits): Git's commit stands on what nv went back over, and is the later word.
        // The files nv wrote, still as it wrote them, are put back as Git's commit has them.
        // Left, they were a revert of what it stands on, as changes of the workspace's own, and
        // the next commit published it (sixty-third round: A's work was taken off the ref).
        // Known for certain where the restore noted that Git moved while it wrote: then whatever
        // Git's move was, and whatever the restore went back to (sixty-ninth round: after a sync
        // that put the workspace's own commit on the ref's, what `before-sync` goes back to is not
        // below the point the two last agreed, and a commit, an amend or a reset back of Git's
        // was left with A's work reverted on disk, which the next push published).
        // A note a restore left pending and no refusal of its own made good: the restore was cut
        // short before it found Git moved, and Git's move is not known to have been in its window.
        let _ = std::fs::remove_file(meta(&root, WENT_BACK_PENDING));
        let went_back = still_as_noted(&root, WENT_BACK);
        if kept.is_none()
          && let (Some(was), Some(theirs), Some(mine)) = (was, id, ws.base)
          && mine != was
          // Gone back below that point, or beside it: to the workspace's own commit as it was
          // before a sync put it on the ref's (eighty-third round: `before-sync` cut short after
          // such a sync went to neither, and Git's commit took in a revert of the ref's).
          && (went_back.is_some()
            || (!holds(store, mine, was)?
              && went_back_over_any(store, mine, was)?
              && stands_on_what_went_back(store, mine, theirs, was)?
              && !set_aside_over(store, ws, was)?)
            || took_in_what_went_back(store, &differ, mine, was, theirs)?)
        {
          let base = root_of(store, ws.base)?;
          // As Git's index has them where Git is bringing something in (seventy-third round: a
          // series whose second step stopped with the file staged had it put back as the first
          // step's commit had it, and the next commit published a revert of the second).
          let differ = as_gits_index_has(store, &root, differ.clone())?;
          put_back_as_git_has(store, ws, went_back.as_ref(), base, from, &differ, &mut gone_back)?;
          // And the files Git's commit took in as nv had written them: what nv went back over,
          // committed by Git as a revert of what its commit stands on, which nobody asked for.
          // Still as nv wrote them, they are put back as they were where the two last agreed, a
          // change on top of Git's commit, said: left, the next commit published the revert
          // (sixty-fourth round: A's work was taken off the ref, from a restore finished after a
          // kill, and from one whose files Git's commit caught part way).
          let (agreed, git_has) = (root_of(store, Some(was))?, root_of(store, Some(theirs))?);
          // Not one Git's commit had as nv wrote it before nv wrote it: a revert the user made
          // with Git in the window (`git revert HEAD`), which took nothing in from nv (seventy-fourth
          // round: put back, the next commit published the change both had taken back).
          let before = noted_git_before(&root, WENT_BACK);
          let mut taken: Vec<crate::manifest::Change> = Vec::new();
          // And one the file system says was written since, whose bytes are those nv wrote: what
          // nv had written, taken out and put back by Git (`git stash` and `git stash pop`), with
          // a record between that took what Git's stash left for the writer's (seventy-eighth
          // round: `nv snapshot` between, and the push published the revert unsaid). Written over
          // with what it already holds lost nothing, whatever nv recorded between.
          let mut taken_as_written: Vec<crate::manifest::Change> = Vec::new();
          for (path, entry) in crate::manifest::diff(store, base, agreed)? {
            let wrote = base.map_or(Ok(None), |at| crate::manifest::lookup(store, at, &path))?;
            let committed = git_has.map_or(Ok(None), |at| crate::manifest::lookup(store, at, &path))?;
            if committed != wrote || had_before(store, &before, &path, wrote)? {
              continue;
            }
            if workspace::still_as_indexed(ws, &index, &path) {
              taken.push((path, entry));
            } else if wrote.is_none_or(|e| !e.is_dir()) && workspace::on_disk_as(store, ws, &path, wrote)? {
              taken_as_written.push((path, entry));
            }
          }
          let mut reverted = Vec::new();
          put_back_as_git_has(store, ws, None, base, from, &taken, &mut reverted)?;
          put_back_as_git_has(store, ws, None, base, base, &taken_as_written, &mut reverted)?;
          for path in &reverted {
            let _ = ws.record(path.as_bytes());
          }
          if !reverted.is_empty() {
            // Noted until it is committed: Git's commit alone, pushed, is the revert (eighty-third
            // round: the push right after published it, and the ref held it until the next).
            let mut noted = String::new();
            for path in &reverted {
              let entry = agreed.map_or(Ok(None), |at| crate::manifest::lookup(store, at, path.as_bytes()))?;
              noted.push_str(&format!(
                "{} {}\n",
                hex(path.as_bytes()),
                entry.map_or("-".to_string(), |e| format!("{:o}:{}", e.mode, hex(&e.id)))
              ));
            }
            crate::write_whole(&meta(&root, REVERT_PUT_BACK), noted)?;
            took_back = Some((was, reverted));
          }
        }
        // One Git's commit does not have and its index does not either (`git rm --cached` and a
        // commit, `git reset HEAD~1`) is a file Git stopped tracking, as `git status` says: nv
        // takes it for one too, and publishes it no more (forty-ninth round: the next `nv commit`
        // put it back in Git).
        // Only one Git had where the two last agreed: a file nv recorded and never published was
        // never Git's to stop tracking. And whatever the file holds now, or nv recorded of it
        // since: written before nv looked, or removed in nv and put back by Git, it is still a file
        // Git stopped tracking (fifty-first round: those were published again).
        let agreed = root_of(store, ws.base)?;
        let mut gone: Vec<Vec<u8>> =
          crate::manifest::diff(store, agreed, to)?.into_iter().filter(|(_, entry)| entry.is_none()).map(|(path, _)| path).collect();
        // And one a commit of Git's set since the two last agreed, which Git's commit now does not
        // have: Git had it, and stopped tracking it, in commits nv takes in at once (sixty-sixth
        // round: added and untracked with no command of nv's following Git between, it was a
        // file nv had never seen tracked, and the next `nv commit` published it again).
        let lately = match (id, was) {
          (Some(theirs), Some(was)) => set_since(store, theirs, was)?,
          _ => std::collections::HashMap::new(),
        };
        for path in lately.keys() {
          let now = to.map_or(Ok(None), |at| crate::manifest::lookup(store, at, path))?;
          let then = agreed.map_or(Ok(None), |at| crate::manifest::lookup(store, at, path))?;
          if now.is_none() && then.is_none() {
            gone.push(path.clone());
          }
        }
        let staged = in_gits_index(&root, &gone)?;
        let gone: Vec<Vec<u8>> = gone.into_iter().filter(|path| !staged.contains(path)).collect();
        keep_what_git_did_not_have(store, ws, agreed, &lately, &gone)?;
        let gone_set: std::collections::HashSet<&Vec<u8>> = gone.iter().collect();
        for (path, _) in differ {
          if !gone_set.contains(&path) {
            let _ = ws.record(&path);
          }
        }
        // And so it stays, to a look at every file as well, and where nv had recorded an edit of
        // it before: left out as Git leaves it out, until Git's index has it again (fiftieth
        // round: a plain `nv commit`, or a `--recorded` one after an edit recorded before, put it
        // back in Git).
        note_untracked_by_git(&root, &gone)?;
      } else {
        note_untracked_by_git(&root, &[])?;
      }
      // Git wrote the files as it moved, so only what nv believes has to change. What is taken in
      // is noted first: killed before the point says the two agree there, nv's move is Git's,
      // and never one for Git to be brought along to.
      match &oid {
        Some(oid) => crate::write_whole(&meta(&root, FOLLOWING), format!("{oid}\n")).map_err(|e| e.to_string())?,
        None => {
          let _ = std::fs::remove_file(meta(&root, FOLLOWING));
        }
      }
      move_to(store, ws, id)?;
      store.flush()?;
      crate::limits::die_at("follow-moved");
      write_point(&root, &Point { git: oid.clone(), branch, nv: id })?;
      // The note of what a killed publishing made goes only once the point says where the two agree:
      // gone before, a follow killed on its way left nothing to tell nv's commit from Git's (a
      // reviewer of the pull request: Git was brought forward over a reset).
      let _ = std::fs::remove_file(meta(&root, PUBLISHED));
      let _ = std::fs::remove_file(meta(&root, FOLLOWING));
      // Not what a restore noted while Git is still in the middle of what moved HEAD: a series
      // (`git cherry-pick A B`, `git am` of two) whose first step moved it and whose next stopped
      // has its move still to come (seventy-second round: the note went with the first step, and
      // the commit after the series published the restore's file over the second's change).
      if bringing_in(&root).is_none() {
        let _ = std::fs::remove_file(meta(&root, RESTORED));
        let _ = std::fs::remove_file(meta(&root, WENT_BACK));
        let _ = std::fs::remove_file(meta(&root, WENT_BACK_PENDING));
      }
      if stands.is_none() {
        let _ = std::fs::remove_file(meta(&root, STANDING));
      }
      let at = oid.map_or("no commit".to_string(), |oid| oid[..7].to_string());
      // Said in full where it begins; after that, where it goes on, `nv check` says it.
      match &stands {
        Some(stands) if !stood => return Ok(Some(format!("followed Git to {at}, without its history. {}", standing_said(stands)))),
        Some(_) => return Ok(Some(format!("followed Git to {at}, without its history, which nv cannot take in (`nv check .` says why)"))),
        None => {}
      }
      let mut back = if put_back.is_empty() {
        String::new()
      } else {
        format!(
          ". What it had written of the server's is back as Git's commit has it, and the next `nv sync` brings it again: {}",
          put_back.join(", ")
        )
      };
      if !gone_back.is_empty() {
        back.push_str(&format!(
          ". Git committed on what nv went back over, while nv wrote: what nv had written is back as Git's commit has it, which stands on what was gone back over: {}",
          gone_back.join(", ")
        ));
      }
      if !restored_back.is_empty() {
        back.push_str(&format!(
          ". Git moved while the restore wrote: what the restore had written over what Git's move committed is back as Git's commit has it (the state restored to still has it as it was): {}",
          restored_back.join(", ")
        ));
      }
      if let Some((agreed, paths)) = &took_back {
        let at = store.git_of(agreed).map_or_else(|| format!("nv {}", &hex(agreed)[..12]), |oid| hex(&oid)[..7].to_string());
        back.push_str(&format!(
          ". Git's commit took in what nv had written as it went back over what Git's commit stands on, a revert nobody asked for: put back as {at} has it, a change on top of Git's commit that the next commit publishes ({}). To keep the revert instead: `git checkout HEAD -- <path>`, or removing the file where Git's commit has none",
          paths.join(", ")
        ));
      }
      Ok(Some(match kept {
        Some(name) => {
          format!("took in Git's commits: nv is at {at}. What nv had from the server is in Git as {name}: merge it with Git{back}")
        }
        None if own => format!("took in the commit an earlier `nv commit` made and did not live to take in: nv is at {at}"),
        None => format!("took in Git's commits: nv is at {at}{back}"),
      }))
    }
  }
}

/// Of the files to put back as Git has them, those Git's commit and Git's index no longer have,
/// which they had where the two last agreed (`agreed`), are left out: Git stopped tracking them,
/// and what is on disk is Git's to have left or removed (eighty-seventh round: after `git rm
/// --cached` in a restore's or a sync's window, the file Git left was taken off the disk).
fn gits_to_have_left(store: &mut Store, agreed: Option<Id>, changes: Vec<crate::manifest::Change>) -> Result<Vec<crate::manifest::Change>> {
  let mut kept = Vec::with_capacity(changes.len());
  for (path, entry) in changes {
    if entry.is_none() && agreed.map_or(Ok(None), |at| crate::manifest::lookup(store, at, &path))?.is_some_and(|e| !e.is_dir()) {
      continue;
    }
    kept.push((path, entry));
  }
  Ok(kept)
}

/// Put back as Git's commit has them (`differ`, against nv's) the files that came from a server
/// (`from_server`: changed between where the two last agreed and nv's commit, `base`; every one
/// of `differ` where it is none) and that the workspace has not changed since (the same in
/// `from`, where it stands, as in `base`), each swapped out and kept where it is no longer what
/// nv wrote. Named in `said`. A file the
/// workspace changed is its own work, and stays as it is (sixty-second round: a file the ref
/// never touched, edited and not committed, was put back as Git's commit had it, the edit in
/// no state anything named).
fn put_back_as_git_has(
  store: &mut Store,
  ws: &Workspace,
  from_server: Option<&std::collections::HashSet<Vec<u8>>>,
  base: Option<Id>,
  from: Option<Id>,
  differ: &[crate::manifest::Change],
  said: &mut Vec<String>,
) -> Result<()> {
  let _aside = workspace::SetAside::hold();
  let mut kept: Option<Id> = None;
  let mut saved: Vec<String> = Vec::new();
  workspace::made_way_begin();
  for (path, entry) in differ.iter().filter(|(path, _)| from_server.is_none_or(|from_server| from_server.contains(path))) {
    if entry.is_some_and(|e| e.is_dir()) || workspace::link_on_the_way(&ws.root, path).is_some() {
      continue;
    }
    let wrote = match from {
      Some(from) => crate::manifest::lookup(store, from, path)?.filter(|e| !e.is_dir()),
      None => None,
    };
    let came = match base {
      Some(base) => crate::manifest::lookup(store, base, path)?.filter(|e| !e.is_dir()),
      None => None,
    };
    if wrote != came {
      continue;
    }
    let displaced = match entry {
      Some(entry) => {
        let (result, displaced) = workspace::swapping(|| workspace::place(store, &ws.root, path, *entry));
        result?;
        displaced
      }
      None => {
        let (_, aside) = workspace::unplace_setting_aside(&ws.root, path);
        aside.map(|aside| (ws.root.join(workspace::to_path(path)), aside)).into_iter().collect()
      }
    };
    for (at, aside) in displaced {
      let rel = at.strip_prefix(&ws.root).unwrap_or(&at).as_os_str().as_encoded_bytes().to_vec();
      let looked = if &rel == path { wrote } else { None };
      if let Some(found) = workspace::set_aside_kept(store, &aside, looked, None)? {
        kept = Some(workspace::keep_found(store, ws, crate::AUTHOR, kept.or(ws.head), &rel, found)?);
        saved.push(String::from_utf8_lossy(&rel).into_owned());
      }
    }
    said.push(String::from_utf8_lossy(path).into_owned());
  }
  // Each directory made where a link stood is given all the workspace had under it that is not
  // put back here (`workspace::fill_made_way`).
  let putting: std::collections::HashSet<&[u8]> = differ.iter().map(|(path, _)| path.as_slice()).collect();
  let filling = workspace::fill_made_way(store, &ws.root, &ws.load_index(), &|path| putting.contains(path))?;
  for (at, aside) in filling.displaced {
    let rel = at.strip_prefix(&ws.root).unwrap_or(&at).as_os_str().as_encoded_bytes().to_vec();
    if let Some(found) = workspace::set_aside_kept(store, &aside, None, None)? {
      kept = Some(workspace::keep_found(store, ws, crate::AUTHOR, kept.or(ws.head), &rel, found)?);
      saved.push(String::from_utf8_lossy(&rel).into_owned());
    }
  }
  workspace::unfilled(ws, &filling.unwritten)?;
  // What was saved in the moment nv put a file back is the writer's, and is said with where it
  // is (seventy-sixth round: kept, the state was named nowhere).
  if let Some(kept) = kept {
    let line = format!(
      "what was saved at {} as nv put the files back as Git's commit has them is kept as {} (not published): `nv checkout {} {} <new-dir>` writes it out",
      saved.join(", "),
      hex(&kept),
      ws.store.display(),
      hex(&kept)
    );
    eprintln!("nv: {line}");
    if let Ok(mut all) = SAID.lock() {
      all.push(line);
    }
  }
  Ok(())
}

/// A restore cut short, given up once Git moved: the files it wrote that Git's move changed, still
/// as it wrote them, are put back as Git has them, as they are where a restore Git moved under
/// lived to its end. Git's move is the later word; the state the restore went to still has them
/// as it had them. Left, they were a revert of Git's move, and the next commit published it
/// (seventy-second round: a restore killed in the window of a cherry-pick or a merge).
pub fn put_back_over_a_cut_restore(
  store: &mut Store,
  ws: &mut Workspace,
  began_on: Option<Id>,
  target: Id,
  from: Option<Id>,
) -> Result<Vec<String>> {
  let mut said = Vec::new();
  if !shared(&ws.root) || began_on == ws.base {
    return Ok(said);
  }
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (agreed, git_has, wrote, was) = (tree(store, began_on)?, tree(store, ws.base)?, tree(store, Some(target))?, tree(store, from)?);
  let at = |store: &mut Store, root: Option<Id>, path: &[u8]| -> Result<Option<Entry>> {
    Ok(root.map_or(Ok(None), |root| crate::manifest::lookup(store, root, path))?.filter(|e| !e.is_dir()))
  };
  let mut changes: Vec<crate::manifest::Change> = Vec::new();
  for (path, entry) in crate::manifest::diff(store, agreed, git_has)? {
    if entry.is_some_and(|e| e.is_dir()) {
      continue;
    }
    let Some(written) = at(store, wrote, &path)? else { continue };
    if Some(written) == entry || at(store, was, &path)? == Some(written) {
      continue;
    }
    let still = matches!(workspace::stored_at(ws, &path), Ok(Some((mode, bytes)))
      if mode == written.mode && crate::store::object_id(crate::store::Kind::Blob, &bytes) == written.id);
    if still {
      changes.push((path, entry));
    }
  }
  let changes = as_gits_index_has(store, &ws.root, changes)?;
  put_back_as_git_has(store, ws, None, wrote, wrote, &changes, &mut said)?;
  for path in &said {
    let _ = ws.record(path.as_bytes());
  }
  Ok(said)
}

/// Files to be put back as Git has them, where Git is in the middle of bringing something in (a
/// series stopped part way, a merge not concluded): as its index has them, which is what it
/// commits when it goes on, and not as its HEAD does. One the index holds in conflict is Git's to
/// settle, and is left as it is (seventy-second round: put back as HEAD had it, a file the second
/// step of a cherry-pick of two had staged clean lost that step's change on disk, and the commit
/// after the series published its revert).
fn as_gits_index_has(store: &mut Store, root: &Path, changes: Vec<crate::manifest::Change>) -> Result<Vec<crate::manifest::Change>> {
  if changes.is_empty() || bringing_in(root).is_none() {
    return Ok(changes);
  }
  let paths: Vec<Vec<u8>> = changes.iter().map(|(path, _)| path.clone()).collect();
  let present = in_gits_index(root, &paths)?;
  let staged = staged_entries_in_git(store, root, &paths)?;
  Ok(
    staged
      .into_iter()
      .zip(changes)
      .filter(|((path, entry), _)| entry.is_some() || !present.contains(path))
      .map(|((path, entry), (_, head))| (path, if head.is_some_and(|e| e.is_dir()) { head } else { entry }))
      .collect(),
  )
}

/// Whether Git's repository has this commit of nv's, by Git's id for it.
fn git_has(store: &mut Store, root: &Path, id: &Id) -> bool {
  store.git_of(id).is_some_and(|oid| {
    looking(git(root))
      .args(["cat-file", "-e", &format!("{}^{{commit}}", hex(&oid))])
      .stderr(std::process::Stdio::null())
      .status()
      .is_ok_and(|status| status.success())
  })
}

/// Whether nv's own name for a commit it is handing to Git (`refs/nv/mirroring`) names `id`.
fn mirroring_names(store: &mut Store, root: &Path, id: &Id) -> bool {
  let Some(oid) = store.git_of(id) else { return false };
  run_git(root, &["rev-parse", "-q", "--verify", "refs/nv/mirroring^{commit}"]).is_ok_and(|named| named.trim() == hex(&oid))
}

/// `follow`, as a command: the exit code says whether they are in step now.
pub fn reconcile(root: &Path) -> Result<(i32, String)> {
  let top = Workspace::open(root)?.root;
  let root = top.as_path();
  if !shared(root) {
    return Err("there is no Git repository in this directory".into());
  }
  // One writer at a time, as for every other command that changes the workspace, and the
  // workspace read once it is held (a review of the thirty-second round's pull request: run while
  // `nv commit` was making its commit, it read where nv stood before that commit, and once the
  // commit was made put Git back there).
  let _held = crate::workspace::lock(root)?;
  let mut ws = Workspace::open(root)?;
  let mut store = Store::open(&ws.store)?;
  if read_point(root).is_none() {
    write_point(root, &Point::default())?;
  }
  // What a killed `nv commit` left is taken away as nv follows Git, and said (thirty-second round:
  // reconcile removed the lock and said only "in step"). Said as it is once the step of a
  // publishing that outlived its command is done, which `follow` waits for, and not as it was
  // before (a review of the thirty-second round's pull request: a lock held by a step in Git's
  // pre-commit hook was said to be left with no commit made, and the step made one).
  wait_for_step(root)?;
  let lock = root.join(".git").join("index.lock");
  let left = std::fs::read(&lock).is_ok_and(|said| held_by_nv(&said)).then(|| left_lock_commit(root));
  let followed = follow(&mut store, &mut ws)?.unwrap_or_else(|| "in step".to_string());
  Ok((
    0,
    match left {
      Some(made) if !lock.exists() => format!(
        "removed Git's index lock (`.git/index.lock`) that a killed `nv commit` left {}\n{followed}",
        match made {
          Some(made) => format!("after Git made its commit {}: Git's index is brought up to it", &made[..made.len().min(7)]),
          None => "while it prepared: no commit was made, and Git's index is as it was".to_string(),
        }
      ),
      _ => followed,
    },
  ))
}

/// Publish the workspace's snapshots as one commit made by Git: the paths
/// that differ are added to Git's index from the files and committed. Git's
/// rules apply to what goes in, Git's identity signs it, Git's hooks may
/// change or refuse it. `None` when there is nothing to commit.
///
/// What the user had staged is the user's. If no commit comes of this, Git's
/// index is put back exactly as it was found.
pub fn commit(store: &mut Store, ws: &mut Workspace, author: &str, message: &str, look: Look) -> Result<Option<String>> {
  for _ in 0..crate::limits::PREPARE_TRIES {
    match commit_once(store, ws, author, message, look) {
      Err(why) if why == STAGING_MOVED => continue,
      done => return done,
    }
  }
  Err("Git's index changed each time nv prepared its commit: something is staging files all the while. Nothing was touched, and what nv recorded is kept.".into())
}

/// Beside Git, a commit is made from Git's index; one the environment names instead
/// (`GIT_INDEX_FILE`, as for `git commit`) is refused before anything is touched, rather than
/// left unread while Git's own is committed from and changed (thirtieth round). The index of the
/// repository itself, named so (as a hook of Git's is given it), is no other.
pub fn refuse_another_index(dir: &Path) -> Result<()> {
  let Some(named) = std::env::var_os("GIT_INDEX_FILE").filter(|named| !named.is_empty()) else { return Ok(()) };
  let ws = Workspace::open(dir)?;
  if !shared(&ws.root) {
    return Ok(());
  }
  let here = std::env::current_dir().map_err(|e| e.to_string())?;
  let whole = |path: &Path| if path.is_absolute() { path.to_path_buf() } else { here.join(path) };
  // Where the environment names another repository too (a hook of that one's runs nv), the index
  // is that repository's, and both are left to it: the repository is the one in the directory.
  if let Some(dir) = std::env::var_os("GIT_DIR").filter(|dir| !dir.is_empty())
    && std::fs::canonicalize(whole(Path::new(&dir))).ok() != std::fs::canonicalize(ws.root.join(".git")).ok()
  {
    return Ok(());
  }
  let named = whole(Path::new(&named));
  let full = |path: &Path| match (path.parent().and_then(|parent| std::fs::canonicalize(parent).ok()), path.file_name()) {
    (Some(parent), Some(name)) => Some(parent.join(name)),
    _ => None,
  };
  let gits = full(&ws.root.join(".git").join("index"));
  if gits.is_some() && full(&named) == gits {
    return Ok(());
  }
  Err(format!(
    "GIT_INDEX_FILE names an index other than Git's own ({}): beside Git, `nv commit` is made from Git's index, and does not take another for it. Nothing was touched. Unset GIT_INDEX_FILE, or commit from that index with Git.",
    named.display()
  ))
}

/// What `commit_once` says when Git's index was changed between nv reading what is staged and nv
/// taking Git's lock on it: prepared again, from what is staged now.
const STAGING_MOVED: &str = "\0Git's index changed while nv prepared";

/// Which index file Git has, and where HEAD is: Git writes a new file each time, so another write
/// is another file, whenever it came. Written so lately that another write could come back with
/// the same inode, size and times (`index_in_doubt`), what it holds too.
type IndexSeen = (u64, u64, i64, i64, i64, i64, Option<String>, Option<[u8; 32]>);

/// `hold`: whether to say what it holds; `None` where that is for how lately it was written to say.
fn index_seen(root: &Path, hold: Option<bool>) -> Option<IndexSeen> {
  use std::os::unix::fs::MetadataExt;
  let file = root.join(".git").join("index");
  let meta = std::fs::metadata(&file).ok()?;
  let holds = hold
    .unwrap_or_else(|| index_in_doubt(changed_at(&meta), crate::workspace::now_nanos()))
    .then(|| std::fs::read(&file).ok().map(|bytes| *blake3::hash(&bytes).as_bytes()))
    .flatten();
  Some((meta.ino(), meta.len(), meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec(), git_head(root).1, holds))
}

fn commit_once(store: &mut Store, ws: &mut Workspace, author: &str, message: &str, look: Look) -> Result<Option<String>> {
  // A merge or a rebase that stopped is Git's to conclude: its index says what is settled and what is
  // not, and a commit made around it would lose that. So is a squash merge, stopped or not: it
  // leaves no `MERGE_HEAD`, and a commit around it took it in under the agent's message (fifty-first
  // round).
  // A conflict the index holds unsettled is named, path by path, where what is staged is read.
  let squash = || (shared(&ws.root) && ws.root.join(".git").join("SQUASH_MSG").exists()).then_some("a squash merge");
  if let Some(what) = busy(&ws.root) {
    return Err(format!(
      "Git is in the middle of {what}: conclude it or abort it with Git first. Nothing was touched, and what nv recorded is kept."
    ));
  }
  // Git has no abort for a squash: its note goes with the commit that concludes it, or with a
  // reset (fifty-second round: the advice was to abort it, and a squash whose files had been put
  // back by hand left the developer nothing to run).
  if let Some(what) = squash() {
    return Err(format!(
      "Git is in the middle of {what}: `git commit` concludes it, and `git reset` gives it up (it leaves the files as they are and unstages what is staged). Nothing was touched, and what nv recorded is kept."
    ));
  }
  locked(&ws.root)?;
  // What is staged is read before Git's lock is taken, so that the look at the files does not keep
  // the user's Git out; the index read is checked again under the lock (twentieth round: a `git
  // add` between the two went into nv's commit, and the user's staging of it was gone).
  let seen = index_seen(&ws.root, None);
  let (staged_said, staged_list) = match gits_index(&ws.root) {
    Some(index) if nothing_staged_by_index(store, &ws.root, &index) => (true, Vec::new()),
    _ => staged_in_git(&ws.root)?,
  };
  // A file Git left unmerged with nothing stopped (a `git stash pop`, a `git checkout -m`): Git
  // commits nothing until it is settled, and neither does nv (twentieth round: the agent's other
  // change was published beside it).
  let unmerged: Vec<String> =
    staged_list.iter().filter(|(status, _)| status == b"U").map(|(_, path)| String::from_utf8_lossy(path).into_owned()).collect();
  if !unmerged.is_empty() {
    return Err(format!(
      "these hold a conflict Git's index has not settled: {}\nSettle each, mark it settled with `git add` or `git rm`, and `nv commit` again. Nothing was touched, and what nv recorded is kept.",
      unmerged.join(", ")
    ));
  }
  let staged_paths: std::collections::HashSet<Vec<u8>> = staged_list.iter().map(|(_, path)| path.clone()).collect();
  noted_as_tracked(ws, look, &staged_list)?;
  // A file the user took out of Git (`git rm --cached`) and that Git's rules now leave out: its
  // removal is published with the rest, as `git commit` would publish it, though the file is still
  // on disk (mizchi/newvcs#10: it was left staged, and the file stayed in every commit). One the
  // rules do not leave out is not: nv would find it on disk and publish it again.
  let removed: Vec<Vec<u8>> = staged_list.iter().filter(|(status, _)| *status == b"D").map(|(_, path)| path.clone()).collect();
  let dropped = dropped_from_git(&ws.root, removed.clone())?;
  // One the rules do not leave out, still on disk: its removal stays staged, the user's, and what
  // nv finds in the file is not published over it (fifteenth round: an edit to it was committed,
  // and the file tracked again).
  let untracked_by_user: std::collections::HashSet<Vec<u8>> =
    removed.into_iter().filter(|path| !dropped.contains(path) && on_disk(&ws.root, path).is_some_and(|meta| !meta.is_dir())).collect();
  workspace::snapshot(store, ws, author, look)?;
  if ws.head == ws.base && dropped.is_empty() {
    return Ok(None);
  }
  // A file nv has recorded and that is no longer there, its going not looked at (nobody
  // reported it): Git cannot add what is not there. Its path is looked at now.
  {
    let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
    let (from, to) = (tree(store, ws.base)?, tree(store, ws.head)?);
    let gone: Vec<Vec<u8>> = crate::manifest::diff(store, from, to)?
      .into_iter()
      .filter(|(path, entry)| entry.is_some_and(|e| !e.is_dir()) && on_disk(&ws.root, path).is_none())
      .map(|(path, _)| path)
      .collect();
    if !gone.is_empty() {
      ws.note(&gone)?;
      workspace::snapshot(store, ws, author, Look::Recorded)?;
      if ws.head == ws.base && dropped.is_empty() {
        return Ok(None);
      }
    }
  }
  workspace::refuse_sync_markers(store, ws)?;
  let root = |store: &mut Store, id: Option<Id>| match id {
    Some(id) => root_of(store, &id),
    None => Ok(None),
  };
  let (from, to) = (root(store, ws.base)?, root(store, ws.head)?);
  let mut changed = crate::manifest::diff(store, from, to)?;
  // What nv recorded of such a file since (an edit) is not published: the file goes.
  changed.retain(|(path, _)| !dropped.contains(path));
  changed.extend(dropped.iter().map(|path| (path.clone(), None)));
  if changed.is_empty() {
    // The snapshots undid each other.
    ws.head = ws.base;
    ws.save()?;
    return Ok(None);
  }
  // A file Git takes for the commit's, though what nv recorded of it is the bytes on disk (a
  // clean filter): nothing to publish, as `nv status` says. The state keeps those bytes, so the
  // workspace stays on it.
  let same = same_as_committed(store, ws, &changed)?;
  changed.retain(|(path, _)| !same.contains(path));
  if changed.is_empty() {
    return Ok(None);
  }
  let dir = ws.root.clone();
  let listed = |paths: &[&Vec<u8>]| -> Vec<u8> { paths.iter().flat_map(|path| git_name(&dir, path).into_iter().chain([0])).collect() };
  let said = |out: &std::process::Output| {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim().to_string()
  };

  // The commit is built in an index of nv's own, a copy of Git's: Git's index is not touched until
  // a commit has come of this, and then only to be brought up to it. A process killed at any point,
  // and the Git it started going on without it, leave the user's staging exactly the user's.
  // A commit an earlier publishing started, and did not live to see made, is waited for: one at a time.
  // The lock is kept from here and handed to the step: a command killed after the step started
  // and before it took the lock itself left a step alive with the lock nobody's, and the next
  // command went on as if none were (seen on macOS in CI: Git's index left at an older commit's).
  let step_held = step_lock(&dir, true).map(StepHeld::new);
  repair(&dir)?;
  let index = dir.join(".git").join("index");
  // By its whole path: Git is started inside the directory, and would read a relative one from there.
  // Under a name of this command's own: a Git that an earlier, killed publishing started may still
  // be writing the index that one built.
  let nv_dir = std::fs::canonicalize(&dir).map_err(|e| e.to_string())?.join(".nv");
  clear_index_copies(&nv_dir);
  let own = nv_dir.join(format!("git-index-publishing.{}", std::process::id()));
  let fail = |what: &str, e: std::io::Error| format!("cannot {what} {}: {e}", own.display());
  let mut index_held = hold_index(&dir)?;
  crate::limits::pause_at("index-held");
  // Asked again as it was asked first: what it holds where that was looked at then.
  if index_seen(&dir, Some(seen.as_ref().is_some_and(|seen| seen.7.is_some()))) != seen {
    drop(index_held);
    return Err(STAGING_MOVED.into());
  }
  match std::fs::copy(&index, &own) {
    // With the index's own time: Git takes a file whose record is as new as the index file for
    // racily clean, and reads it, comparing times to the second. A copy made later is newer than
    // every record, and a file written again in its record's second with the same size was taken
    // for unchanged, and left out of the commit (found running the agent test's publishing at once
    // many times over).
    Ok(_) => {
      let when = std::fs::metadata(&index).and_then(|meta| meta.modified()).map_err(|e| fail("read the time of", e))?;
      std::fs::File::options()
        .write(true)
        .open(&own)
        .and_then(|file| file.set_times(std::fs::FileTimes::new().set_modified(when).set_accessed(when)))
        .map_err(|e| fail("set the time of", e))?;
    }
    // No index yet: a repository nothing was ever added in.
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
      let _ = std::fs::remove_file(&own);
    }
    Err(e) => return Err(fail("write", e)),
  }
  crate::limits::die_at("publishing-copied");
  let with_own = |args: &[&str], paths: &[u8]| -> Result<std::process::Output> {
    let mut child = git(&dir)
      .env("GIT_INDEX_FILE", &own)
      .args(args)
      .args(["--pathspec-from-file=-", "--pathspec-file-nul"])
      .stdin(std::process::Stdio::piped())
      .stdout(std::process::Stdio::piped())
      .stderr(std::process::Stdio::piped())
      .spawn()
      .map_err(|e| format!("cannot run git: {e}"))?;
    feed(&mut child, &literally(paths))?;
    child.wait_with_output().map_err(|e| e.to_string())
  };
  // Whether the user has anything staged of their own. If not, the commit is the plain one, of the
  // whole index: a hook that changes a file and adds it again then leaves the index as the commit.
  let only_ours = staged_said && staged_paths.is_empty();
  // A file the user has staged in part is two decisions in one file: which lines go in is theirs
  // to say, and committing the whole file, or only what they staged, would each unsay one of them.
  // The new name of a rename the user staged (`git mv x x.log`) that nv's rules leave out, where
  // nv publishes the old name's going: the rename goes whole, as `git commit` makes it, not as a
  // removal with the content left staged (round 19).
  let renamed_to = if only_ours { Vec::new() } else { renamed_out_of_sight(&dir, &staged_list, &changed)? };
  if !only_ours {
    // Of nv's paths, those the user has staged: whether each also differs from the staging is
    // asked of `git status`, which, unlike `git diff`, does not write Git's index to note what it
    // found unchanged when it may not take the lock (`looking`). None staged: nothing to ask.
    let candidates: Vec<std::ffi::OsString> = changed
      .iter()
      .map(|(path, _)| git_name(&dir, path))
      .filter(|path| staged_paths.contains(path))
      .chain(renamed_to.iter().cloned())
      .map(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec)
      .collect();
    let (mut partly, mut unsettled): (Vec<String>, Vec<String>) = (Vec::new(), Vec::new());
    for some in candidates.chunks(256) {
      let out = looking(git(&dir))
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args(["status", "--porcelain", "-z", "--untracked-files=no", "--no-renames", "--"])
        .args(some)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
      if !out.status.success() {
        return Err(format!("Git would not say what is staged:\n{}", said(&out)));
      }
      // Each `XY path`: Y is how the file differs from what is staged. A conflict Git has not seen
      // settled (`UU`, `AA`, `DD`, or a `U` on either side) is no staging of the user's at all
      // (seventeenth round: one a `git stash pop` left was called staged in part).
      // Only the paths asked about: a path that is a directory now names the files under it too
      // (round 19: one the user marked with `git add -N` under it was called staged in part).
      for line in out.stdout.split(|&b| b == 0).filter(|line| line.len() > 3) {
        if !some.iter().any(|asked| asked.as_encoded_bytes() == &line[3..]) {
          continue;
        }
        let path = String::from_utf8_lossy(&line[3..]).into_owned();
        if line[0] == b'U' || line[1] == b'U' || &line[..2] == b"AA" || &line[..2] == b"DD" {
          unsettled.push(path);
        } else if line[1] != b' ' {
          partly.push(path);
        }
      }
    }
    if !unsettled.is_empty() {
      return Err(format!(
        "these hold a conflict Git's index has not settled: {}\nSettle each, mark it settled with `git add`, and `nv commit` again. Nothing was touched.",
        unsettled.join(", ")
      ));
    }
    if !partly.is_empty() {
      return Err(format!(
        "these are staged in part in Git's index, and the rest of each is not: {}\nCommit them with Git, or stage or unstage each as a whole, and `nv commit` again. Nothing was touched.",
        partly.join(", ")
      ));
    }
  }

  // What Git's index has of the paths that changed. A path gone from the disk that the index does
  // not have either (the user removed it with Git already) is nothing to add.
  let mut in_index = std::collections::HashSet::new();
  // And of those, the ones Git is told to leave as they are (`skip-worktree`, `assume-unchanged`):
  // Git would not commit an edit of one, and nv does not leave it out unsaid.
  let mut let_be = Vec::new();
  // And of those nv has an edit of, the ones whose record in Git's index has the file's size and
  // time of writing (fifty-sixth round: an edit made with the time put back, as `cp -p` leaves
  // it). Git compares the time the file last changed in any way to the second, or not at all
  // (`core.trustctime`), and took the file for unchanged: nothing was committed, or the rest was,
  // unsaid. Their records in nv's copy of the index lose what Git compares, so that Git reads them.
  // Where nv cannot read Git's index, each of them is.
  let mut doubted: Vec<u8> = Vec::new();
  let mut doubt_all = false;
  // Read from Git's index where nv can read it as Git does; else asked of `ls-files`, which reads
  // no list of paths from a file: they are given as arguments, some at a time.
  let gits = gits_index(&dir);
  for some in changed.chunks(256) {
    if let Some(index) = &gits {
      for (path, entry) in some {
        let name = git_name(&dir, path);
        let Some(found) = index.entry_by_path(bstr::ByteSlice::as_bstr(name.as_slice())) else { continue };
        let how = if found.flags.contains(gix_index::entry::Flags::SKIP_WORKTREE) {
          Some("skip-worktree")
        } else if found.flags.contains(gix_index::entry::Flags::ASSUME_VALID) {
          Some("assume-unchanged")
        } else {
          None
        };
        // A removal too, of one Git takes for unchanged: Git's `commit -a` leaves it out as it
        // leaves an edit (fifty-seventh round: the rest was committed and the removal left out
        // unsaid). A file kept out of the tree is not on disk by design.
        if let Some(how) = how
          && (entry.is_some() || how == "assume-unchanged")
        {
          let_be.push(format!("{} ({how})", String::from_utf8_lossy(&name)));
        }
        if entry.is_some()
          && let Some(meta) = on_disk(&dir, path)
          && meta.is_file()
          && u64::from(found.stat.size) == meta.len() & 0xffff_ffff
          && i64::from(found.stat.mtime.secs) == std::os::unix::fs::MetadataExt::mtime(&meta)
        {
          doubted.extend(format!("{:o} {}\t", found.mode.bits(), found.id.to_hex()).as_bytes());
          doubted.extend(&name);
          doubted.push(0);
        }
        in_index.insert(name);
      }
      continue;
    }
    doubt_all = true;
    let names: Vec<std::ffi::OsString> =
      some.iter().map(|(path, _)| <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(git_name(&dir, path))).collect();
    let known = looking(git(&dir))
      .env("GIT_LITERAL_PATHSPECS", "1")
      .args(["ls-files", "-v", "-z", "--"])
      .args(&names)
      .output()
      .map_err(|e| format!("cannot run git: {e}"))?;
    if !known.status.success() {
      return Err(format!("Git would not say what its index has:\n{}", said(&known)));
    }
    // Each `<tag> <path>`: `S` for skip-worktree, a small letter for assume-unchanged.
    for line in known.stdout.split(|&b| b == 0).filter(|line| line.len() > 2) {
      let path = line[2..].to_vec();
      let how = match line[0] {
        b'S' | b's' => Some("skip-worktree"),
        tag if tag.is_ascii_lowercase() => Some("assume-unchanged"),
        _ => None,
      };
      if let Some(how) = how
        && some.iter().any(|(changed, entry)| (entry.is_some() || how == "assume-unchanged") && git_name(&dir, changed) == path)
      {
        let_be.push(format!("{} ({how})", String::from_utf8_lossy(&path)));
      }
      in_index.insert(path);
    }
  }
  // Under a sparse checkout, a file outside its definition, written on disk: Git takes the bit
  // that keeps it out off the file once it finds it present, and then stages it no more than
  // before (`git add` refuses it, `git commit -a` passes over it). nv committed the rest and left
  // it out unsaid (fifty-sixth round); it names it. Git says which paths are inside.
  if kept_out_by_rules(&dir) {
    let edited: Vec<Vec<u8>> = changed.iter().filter(|(_, entry)| entry.is_some()).map(|(path, _)| git_name(&dir, path)).collect();
    let inside = sparse_inside(&dir, &edited)?;
    let mut outside: Vec<String> =
      edited.iter().filter(|path| !inside.contains(*path)).map(|path| String::from_utf8_lossy(path).into_owned()).collect();
    if !outside.is_empty() {
      outside.sort();
      return Err(format!(
        "these are outside the sparse checkout's definition, and nv recorded an edit of each: Git would not commit it, and nv does not leave it out unsaid: {}\nCommit them with Git (`git add --sparse <path>` and `git commit`), undo the edits, or widen the definition (`git sparse-checkout add`), and `nv commit` again. Nothing was touched.",
        outside.join(", ")
      ));
    }
  }
  if !let_be.is_empty() {
    return Err(format!(
      "Git is told to leave these as they are, and nv recorded an edit or a removal of each: Git would not commit it, and nv does not leave it out unsaid: {}\nUndo the edit, or tell Git to look at the file again (`git update-index --no-skip-worktree <path>` or `--no-assume-unchanged`), and `nv commit` again. Nothing was touched.",
      let_be.join(", ")
    ));
  }
  // A file Git does not track and its rules leave out is not committed, though nv has it recorded:
  // the user took it out of Git and wrote the rule since.
  let unknown: Vec<Vec<u8>> = changed
    .iter()
    .filter(|(_, entry)| entry.is_some())
    .map(|(path, _)| git_name(&dir, path))
    .filter(|path| !in_index.contains(path))
    .collect();
  let mut left_out = std::collections::HashSet::new();
  if !unknown.is_empty() {
    let mut child = looking(git(&dir))
      .args(["check-ignore", "-z", "--stdin"])
      .stdin(std::process::Stdio::piped())
      .stdout(std::process::Stdio::piped())
      .stderr(std::process::Stdio::null())
      .spawn()
      .map_err(|e| format!("cannot run git: {e}"))?;
    feed(&mut child, &to_check(unknown.iter()))?;
    let out = answered(child.wait_with_output().map_err(|e| e.to_string())?)?;
    left_out.extend(checked(&out.stdout).map(<[u8]>::to_vec));
  }
  let changed: Vec<&(Vec<u8>, Option<crate::manifest::Entry>)> =
    changed.iter().filter(|(path, _)| !left_out.contains(&git_name(&dir, path))).collect();
  if changed.is_empty() {
    return Ok(None);
  }
  // Asked of what goes in, once Git's rules have left out what they leave out (a reviewer of the pull
  // request: a path nv recorded under a directory Git now leaves out was refused as if committed).
  if !only_ours {
    // Staged under a directory that is a file now: Git's index cannot have both, and committing the
    // file would take what is staged out of it, where it may be its only copy (round 18).
    // A removal staged there is no copy of anything (round 19: `git rm -r d` and `git add d` of
    // the file was refused).
    let mut under: Vec<String> = staged_list
      .iter()
      .filter(|(status, _)| status != b"D")
      .map(|(_, path)| path)
      .filter(|staged| {
        let below = |a: &[u8], b: &[u8]| a.len() > b.len() && a.starts_with(b) && a[b.len()] == b'/';
        changed.iter().any(|(path, entry)| {
          let name = git_name(&dir, path);
          // Under a path nv makes a file, or removes: the pathspec of the removal names what is
          // below it too (twenty-second round: `a` made a directory by the developer, `a/k`
          // staged, the directory gone, and nv's removal of `a` took `a/k` out of the index).
          (entry.is_none_or(|e| !e.is_dir()) && below(staged, &name))
        // Or a file staged where nv has a directory and writes below it: Git's index cannot have
        // both (twenty-second round: a staged `d`, and the agent's `d/e`).
        || (entry.is_some() && below(&name, staged))
        })
      })
      .map(|path| String::from_utf8_lossy(path).into_owned())
      .collect();
    if !under.is_empty() {
      under.sort();
      return Err(format!(
        "these are staged in Git's index where a path went between file and directory, and committing nv's change would take them out of the index: {}\nCommit or unstage them with Git, and `nv commit` again. Nothing was touched.",
        under.join(", ")
      ));
    }
  }
  // A removal nv recorded of a file that is on disk again and not in Git's index (the user
  // removed it from Git with `git rm --cached`): the removal is the user's, staged by them, and
  // naming the path to `git commit --only` would put the file back in.
  let held_back: Vec<Vec<u8>> = changed.iter().filter(|(path, _)| untracked_by_user.contains(path)).map(|(path, _)| path.clone()).collect();
  let held: Vec<String> = held_back.iter().map(|path| String::from_utf8_lossy(&git_name(&dir, path)).into_owned()).collect();
  let held_said = format!(
    "these are recorded, and Git's index has their removal staged while the file is still on disk, not tracked: whether they are tracked is the user's to say, and nv does not publish over it: {}\n`git add` them and `nv commit` again to publish what nv recorded, or `git commit` to publish their removal",
    held.join(", ")
  );
  let changed: Vec<&(Vec<u8>, Option<crate::manifest::Entry>)> = changed
    .into_iter()
    .filter(|(path, _)| !untracked_by_user.contains(path))
    .filter(|(path, entry)| {
      entry.is_some()
        || in_index.contains(&git_name(&dir, path))
        || dropped.contains(path)
        // A directory where the file was is no file still there: the removal is published, as the
        // user staged it (round 19: never published, while `nv status` called it unpublished).
        || on_disk(&dir, path).is_none_or(|meta| meta.is_dir())
    })
    .collect();
  // Not published, and not nothing: `nv status` says they are recorded and not published, and this says why.
  if changed.is_empty() && !held.is_empty() {
    return Err(format!("{held_said}. Nothing was touched."));
  }
  if changed.is_empty() {
    return Ok(None);
  }
  if !held.is_empty() {
    crate::output::tell(format!("nv: {held_said}; the rest is published\n").as_bytes());
  }
  let to_add: Vec<&Vec<u8>> =
    changed.iter().filter(|(path, entry)| entry.is_some() || in_index.contains(&git_name(&dir, path))).map(|(path, _)| path).collect();
  let all: Vec<&Vec<u8>> = changed.iter().map(|(path, _)| path).chain(renamed_to.iter()).collect();
  // How much of the index the commit is: all of it (nothing of the user's staged), the paths given
  // (`commit --only`), or, where a removal of a file still on disk goes in, which `--only` would
  // take back from the disk, these paths over the commit Git is on, made in an index of their own.
  let dropping = changed.iter().any(|(path, entry)| entry.is_none() && dropped.contains(path));
  // A file, a directory and a link swapped for one another: `--only` cannot be given the paths of
  // either side (a removal where a directory stands is taken for a repository of its own, one
  // under a link is beyond it, a file made a directory deeper down is both at once), and the
  // index is made from the commit Git is on, as for a dropping (round 19).
  let swapping = changed.iter().any(|(path, entry)| {
    let under_a_link = path
      .iter()
      .enumerate()
      .filter(|(_, b)| **b == b'/')
      .any(|(at, _)| std::fs::symlink_metadata(dir.join(workspace::to_path(&path[..at]))).is_ok_and(|meta| meta.is_symlink()));
    under_a_link
      || (entry.is_none() && on_disk(&dir, path).is_some_and(|meta| meta.is_dir()))
      || changed.iter().any(|(other, _)| other.len() > path.len() && other.starts_with(path) && other[path.len()] == b'/')
  });
  let how = if only_ours {
    "all"
  } else if dropping || swapping {
    "these"
  } else {
    "some"
  };
  // Over the commit Git is on, nothing of Git's records is read.
  if how != "these" && (doubt_all || !doubted.is_empty()) {
    let done = if doubt_all {
      let paths: Vec<Vec<u8>> = to_add.iter().map(|path| git_name(&dir, path)).collect();
      copy_entries(&dir, &own, &paths)
    } else {
      own_entries(&dir, &own, &doubted)
    };
    if let Err(e) = done {
      let _ = std::fs::remove_file(&own);
      return Err(e);
    }
  }
  let (_, before) = git_head(&dir);
  let before_text = before.clone().unwrap_or_else(|| "-".to_string());
  // What is about to be committed, on what, and whether all of the index is nv's to bring up to
  // the commit: should nobody live to do that, the next command does, from this.
  // And where HEAD's log stood: Git's index is nv's from here, so the first commit the log has after
  // this is the step's, whatever a hook made of its paths.
  // And the index nv built for Git, by its name in `.nv`: the one Git writes after the commit, with
  // what hooks staged after it, is the index Git would leave.
  let mark = log_mark(&dir);
  let own_name = own.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
  let mut note =
    format!("{before_text} {how} {} {}:{} {own_name}\n", hex(message.trim().as_bytes()), mark.len, mark.file.unwrap_or(0)).into_bytes();
  note.extend(
    std::fs::read(meta(&dir, "git-publishing"))
      .ok()
      .filter(|was| was.starts_with(before_text.as_bytes()))
      .and_then(|was| was.splitn(2, |&b| b == b'\n').nth(1).map(<[u8]>::to_vec))
      .unwrap_or_default(),
  );
  note.extend(listed(&all));
  crate::write_whole(&meta(&dir, "git-publishing"), note)?;
  if how == "these" {
    let fresh = git(&dir).env("GIT_INDEX_FILE", &own).args(["read-tree", "HEAD"]).output().map_err(|e| format!("cannot run git: {e}"))?;
    if !fresh.status.success() {
      let _ = std::fs::remove_file(meta(&dir, "git-publishing"));
      let _ = std::fs::remove_file(&own);
      return Err(format!("Git would not read its commit into an index, and its index is as it was:\n{}", said(&fresh)));
    }
  }
  // Where all of the index is nv's, the paths Git's index has are staged by the commit itself
  // (`commit --include`), which writes the index once where `git add` and the commit wrote it
  // twice; only a file new to Git is added first, as the commit takes no path it does not know.
  let including: Vec<&Vec<u8>> =
    if how == "all" { to_add.iter().copied().filter(|path| in_index.contains(&git_name(&dir, path))).collect() } else { Vec::new() };
  let to_add: Vec<&Vec<u8>> = match how {
    "all" => to_add.into_iter().filter(|path| !in_index.contains(&git_name(&dir, path))).collect(),
    // Over the commit Git is on, each removal is taken out by name, before what takes its place
    // goes in, and nothing gone is named to `git add`, which would look beyond a link for it.
    "these" => changed.iter().filter(|(_, entry)| entry.is_some()).map(|(path, _)| path).collect(),
    _ => to_add,
  };
  let gone: Vec<&Vec<u8>> =
    changed.iter().filter(|(path, entry)| entry.is_none() && (dropped.contains(path) || how == "these")).map(|(path, _)| path).collect();
  if how == "these" && !gone.is_empty() {
    let removed = with_own(&["rm", "-q", "--cached", "--ignore-unmatch"], &listed(&gone))?;
    if !removed.status.success() {
      let _ = std::fs::remove_file(meta(&dir, "git-publishing"));
      let _ = std::fs::remove_file(&own);
      return Err(format!("Git would not take the removals, and its index is as it was:\n{}", said(&removed)));
    }
  }
  if how == "these" && !renamed_to.is_empty() {
    copy_entries(&dir, &own, &renamed_to)?;
  }
  if !to_add.is_empty() {
    let added = with_own(&["add", "-A", "--ignore-errors"], &listed(&to_add))?;
    // A path Git ignores is not an error here: it is simply not committed.
    if !added.status.success() && !said(&added).contains("ignored by one of your .gitignore files") {
      let _ = std::fs::remove_file(meta(&dir, "git-publishing"));
      let _ = std::fs::remove_file(&own);
      return Err(format!("Git would not add the changes, and its index is as it was:\n{}", said(&added)));
    }
  }
  // The commit, and Git's index brought up to it, are made by a process of their own, in a session
  // of its own: whoever kills this command (a tool's time limit) does not leave a commit made and
  // an index that has not heard of it.
  // A note an earlier step left of the commit it made, that nothing took in because Git went back
  // to where nv stood (`git reset --soft`): not this step's commit, and read after it as if it
  // were (twenty-second round: a commit the hook refused named the earlier one, exit 0).
  let _ = std::fs::remove_file(meta(&dir, PUBLISHED));
  let committed = {
    use std::os::unix::process::CommandExt;
    let mut step = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    step
      .arg("publish-step")
      .arg(std::fs::canonicalize(&dir).map_err(|e| e.to_string())?)
      .arg(&own)
      .arg(if how == "all" && !including.is_empty() { "include" } else { how })
      .arg(&before_text)
      .arg(message)
      .stdin(std::process::Stdio::piped())
      .stdout(std::process::Stdio::piped())
      .stderr(std::process::Stdio::piped());
    let lock_fd = step_held.as_ref().map(StepHeld::fd);
    match lock_fd {
      Some(fd) => step.env(STEP_LOCK_FD, fd.to_string()),
      None => step.env_remove(STEP_LOCK_FD),
    };
    // SAFETY: `setsid` and `fcntl` are safe to call between fork and exec; the flag is the
    // child's descriptor's, not this process's.
    unsafe {
      step.pre_exec(move || {
        if libc::setsid() == -1 || lock_fd.is_some_and(|fd| libc::fcntl(fd, libc::F_SETFD, 0) == -1) {
          return Err(std::io::Error::last_os_error());
        }
        Ok(())
      })
    };
    crate::limits::starting_step();
    let mut child = step.spawn().map_err(|e| {
      crate::limits::let_step_go();
      format!("cannot start the commit: {e}")
    })?;
    crate::limits::pause_at("step-spawned");
    // Interrupted (a Ctrl-C, `timeout`), this command interrupts Git through the step, as Git is
    // interrupted at a terminal, and the step takes in whatever Git did before it ended.
    crate::limits::hand_signals_to(child.id());
    crate::limits::trace_step(&format!("command: started step {} ({how}) on {before_text}", child.id()));
    // Git's index lock is the step's to let go of now, however this command ends.
    index_held.handed = true;
    // A file that became a directory is not named: Git takes the name for a repository of its own
    // there and refuses (round 18), and the files now under it take its place in the commit.
    let named: Vec<&Vec<u8>> = all
      .iter()
      .copied()
      .filter(|path| {
        !changed
          .iter()
          .any(|(other, entry)| entry.is_some() && other.len() > path.len() && other.starts_with(path) && other[path.len()] == b'/')
      })
      .collect();
    // What Git and its hooks say is shown as they say it, as `git commit` shows it, and kept to be
    // read after (twenty-fifth round: a hook that ran the tests was silent while they ran, and an
    // interrupted commit lost all it had said).
    let heard = child.stderr.take().map(|mut from| {
      std::thread::spawn(move || {
        use std::io::{Read, Write};
        let mut kept = Vec::new();
        let mut chunk = [0u8; 8192];
        while let Ok(read @ 1..) = from.read(&mut chunk) {
          let _ = std::io::stderr().lock().write_all(&chunk[..read]);
          kept.extend_from_slice(&chunk[..read]);
        }
        kept
      })
    });
    let fed = feed(&mut child, &literally_in_users_environment(&listed(if how == "all" { &including } else { &named })));
    let out = child.wait_with_output().map_err(|e| e.to_string());
    crate::limits::let_step_go();
    let mut out = out?;
    fed?;
    out.stderr = heard.and_then(|reading| reading.join().ok()).unwrap_or_default();
    drop(step_held);
    out
  };
  // Everything Git said, to read; what it said on its output, to show, the rest having been shown.
  let unshown = |out: &std::process::Output| String::from_utf8_lossy(&out.stdout).trim().to_string();
  let told = |out: &std::process::Output| {
    use std::os::unix::process::ExitStatusExt;
    match (unshown(out), out.status.signal()) {
      (text, Some(signal)) if text.is_empty() => format!("the process making the commit was stopped (signal {signal})"),
      (text, _) => text,
    }
  };
  let said = |out: &std::process::Output| {
    use std::os::unix::process::ExitStatusExt;
    match (said(out), out.status.signal()) {
      (text, Some(signal)) if text.is_empty() => format!("the process making the commit was stopped (signal {signal})"),
      (text, _) => text,
    }
  };
  let (branch, after) = git_head(&dir);
  // The commit the step made, as it noted it: not merely where HEAD is now, which a hook may have
  // moved (twentieth round). A step that ended of itself looked, and noted a commit if it made
  // one. A step killed before it noted the commit, while its Git went on to make it, noted
  // nothing: the commit is found as the step finds it, and before Git's index lock is let go of,
  // since a `git commit` after that writes HEAD's log too (found by the model: a commit the
  // developer made then was taken for nv's).
  // Killed, the step is finished here as the next command would finish it: once the Git it started
  // has ended, and under Git's index lock, which the step left. Its commit is told from a
  // developer's or a hook's as the step tells it when Git does not say (twenty-ninth round).
  let killed = committed.status.code().is_none();
  if killed {
    wait_for_steps_git(&dir)?;
    repair_under_left_lock(&dir)?;
  }
  let made = published_on(&dir, before.as_deref());
  // The step has ended, and the Git it started with it (they held its output open): whatever it
  // held of Git's is nobody's now. Killed, it left Git's index lock, and the commit Git went on to
  // make was never brought into the index (round 18).
  let_go_of_index(&dir);
  crate::limits::trace_step(&format!("command: step ended {:?}, made {made:?}", committed.status));
  // Moved while Git committed, the workspace is not where its commit is looked for: whether Git
  // made one is for a look where the workspace is now (sixty-sixth round: nv said Git had not,
  // and that its index was as it was, where Git had committed and its index was the commit's
  // parent's, so that a `git commit` on that word took back what the commit held).
  if made.is_none() && workspace::still_held(&meta(&dir, "lock")).is_err() {
    return Err(format!(
      "the workspace was moved from {} while Git made the commit: whether Git made it, and how its index stands, is for `nv check` to say where the workspace is now. Leave Git's index lock to it",
      dir.display()
    ));
  }
  if made.is_none() {
    // No commit came, and the step that could have made one has ended: nothing is half done, and
    // a note left here would be read, after a commit of the user's own, as nv's to finish.
    let _ = std::fs::remove_file(meta(&dir, "git-publishing"));
    let _ = std::fs::remove_file(&own);
    // Git found nothing in those paths to commit, or one of its hooks said no.
    if committed.status.success()
      || said(&committed).contains("nothing to commit")
      || said(&committed).contains("no changes added to commit")
    {
      // Only Git's word that the files are its commit's makes them so, not what a hook that
      // failed printed (PR 46's review: a hook's "nothing to commit" and exit 1 was taken for it).
      let differ: std::collections::HashSet<Vec<u8>> = match after {
        Some(_) => {
          let (mut command, _copy) = looking_on_a_copy(&dir)?;
          let out =
            command.args(["diff", "--name-only", "-z", "--no-renames", "HEAD"]).output().map_err(|e| format!("cannot run git: {e}"))?;
          if !out.status.success() {
            return Err(format!("Git did not make the commit, and cannot say what differs from its commit:\n{}", told(&committed)));
          }
          out.stdout.split(|&b| b == 0).filter(|path| !path.is_empty()).map(<[u8]>::to_vec).collect()
        }
        None => changed.iter().map(|(path, _)| path.clone()).collect(),
      };
      // A file new to Git is not its commit's, and `git diff HEAD` leaves out a file Git does not
      // track (PR 46's review).
      let tree = match ws.base {
        Some(base) => root_of(store, &base)?,
        None => None,
      };
      let mut same = Vec::new();
      for (path, now) in &changed {
        let theirs = match tree {
          Some(tree) => crate::manifest::lookup(store, tree, path)?,
          None => None,
        };
        if differ.contains(path) || (now.is_some() && theirs.is_none()) {
          return Err(format!(
            "Git did not make the commit. Nothing recorded was lost, and Git's index is as it was:\n{}",
            told(&committed)
          ));
        }
        // Git took every file it was given for what its commit has (a clean filter, `ident`): so
        // does nv, for as long as Git, asked again each time the note is read, still does.
        if let (Some(now), Some(theirs)) = (now, theirs) {
          same.push((path.clone(), *now, theirs));
        }
      }
      note_same(store, ws, same)?;
      return Ok(None);
    }
    return Err(format!("Git did not make the commit. Nothing recorded was lost, and Git's index is as it was:\n{}", told(&committed)));
  }
  let oid = made.ok_or("Git has no commit after committing")?;
  // What Git's hooks said on Git's output, as `git commit` shows it: Git itself is quiet here
  // (twenty-fourth round: a pre-commit hook's warning was shown only when the commit was
  // refused). What they said on its errors was shown as they said it.
  {
    use std::io::Write;
    let _ = std::io::stderr().lock().write_all(&committed.stdout);
  }
  bring_index_up(&dir, Some(&oid), false)?;
  // Made on a commit nv stands on without its history, it is stood on as well.
  let (id, stands) = take_in_or_stand(store, &dir, &oid)?;
  ws.log_commits(store, &[id])?;
  if let Some(stands) = &stands {
    write_standing(&dir, stands)?;
  }
  move_to(store, ws, Some(id))?;
  store.flush()?;
  crate::limits::die_at("publish-moved");
  write_point(&dir, &Point { git: Some(oid.clone()), branch, nv: Some(id) })?;
  // Removed once the two agree: until then it says that nv's head is the commit Git made, not one
  // from a server (twenty-fourth round: a kill between the two, then a `git reset`, and Git was
  // moved forward again over the reset).
  let _ = std::fs::remove_file(meta(&dir, PUBLISHED));
  if stands.is_none() {
    let _ = std::fs::remove_file(meta(&dir, STANDING));
  }
  // What was held back is still what nv recorded and did not publish: reported again, so that a
  // commit that trusts reported writes names it, and publishes it once the user adds it back.
  if !held_back.is_empty() {
    ws.record_all(&held_back.iter().map(Vec::as_slice).collect::<Vec<_>>())?;
  }
  Ok(Some(oid))
}

/// Of the renames the user staged, as Git pairs them, the new names that nv's rules leave out
/// (so that nv has no record of them) and whose old name nv publishes as gone.
fn renamed_out_of_sight(root: &Path, staged: &[Staged], changed: &[(Vec<u8>, Option<Entry>)]) -> Result<Vec<Vec<u8>>> {
  let added: std::collections::HashSet<&Vec<u8>> = staged
    .iter()
    .filter(|(status, path)| status == b"A" && !changed.iter().any(|(known, _)| known == path) && crate::ignore::is_ignored(root, path))
    .map(|(_, path)| path)
    .collect();
  if added.is_empty() {
    return Ok(Vec::new());
  }
  let out =
    looking(git(root)).args(["diff", "--cached", "--name-status", "-M", "-z"]).output().map_err(|e| format!("cannot run git: {e}"))?;
  if !out.status.success() {
    return Err(format!("Git would not say what is staged:\n{}", String::from_utf8_lossy(&out.stderr).trim()));
  }
  let mut words = out.stdout.split(|&b| b == 0).filter(|word| !word.is_empty());
  let mut found = Vec::new();
  while let Some(status) = words.next() {
    if status.starts_with(b"R") || status.starts_with(b"C") {
      let (Some(old), Some(new)) = (words.next(), words.next()) else { break };
      let gone = changed.iter().any(|(path, entry)| entry.is_none() && path.as_slice() == old);
      if status.starts_with(b"R") && gone && added.contains(&new.to_vec()) {
        found.push(new.to_vec());
      }
    } else {
      words.next();
    }
  }
  Ok(found)
}

/// Put records (`<mode> <id>\t<path>`, each ended by a NUL) into the index nv builds its commit
/// in, each with nothing of the file's times or size, so that Git reads the file before it takes
/// it for its record.
fn own_entries(root: &Path, own: &Path, records: &[u8]) -> Result<()> {
  let mut child = git(root)
    .env("GIT_INDEX_FILE", own)
    .args(["update-index", "-z", "--index-info"])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .map_err(|e| format!("cannot run git: {e}"))?;
  feed(&mut child, records)?;
  let out = child.wait_with_output().map_err(|e| e.to_string())?;
  if !out.status.success() {
    return Err(format!("Git would not take its records into nv's index:\n{}", String::from_utf8_lossy(&out.stderr).trim()));
  }
  Ok(())
}

/// Put what Git's index has at these paths into the index nv builds its commit in.
fn copy_entries(root: &Path, own: &Path, paths: &[Vec<u8>]) -> Result<()> {
  let names: Vec<std::ffi::OsString> =
    paths.iter().map(|path| <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(path.clone())).collect();
  let listed = looking(git(root))
    .env("GIT_LITERAL_PATHSPECS", "1")
    .args(["ls-files", "-s", "-z", "--"])
    .args(&names)
    .output()
    .map_err(|e| format!("cannot run git: {e}"))?;
  if !listed.status.success() {
    return Err(format!("Git would not say what its index has:\n{}", String::from_utf8_lossy(&listed.stderr).trim()));
  }
  own_entries(root, own, &listed.stdout)
}

/// Of `paths`, those Git's index tells Git to leave as they are (`skip-worktree`,
/// `assume-unchanged`), with which of the two, as Git names them. Read from Git's index where nv
/// can read it as Git does, else asked of `ls-files`, some paths at a time.
fn let_be_of(root: &Path, paths: &[Vec<u8>]) -> Result<Vec<(Vec<u8>, &'static str)>> {
  let mut out = Vec::new();
  if let Some(index) = gits_index(root) {
    for path in paths {
      let name = git_name(root, path);
      let Some(found) = index.entry_by_path(bstr::ByteSlice::as_bstr(name.as_slice())) else { continue };
      if found.flags.contains(gix_index::entry::Flags::SKIP_WORKTREE) {
        out.push((name, "skip-worktree"));
      } else if found.flags.contains(gix_index::entry::Flags::ASSUME_VALID) {
        out.push((name, "assume-unchanged"));
      }
    }
    return Ok(out);
  }
  for some in paths.chunks(256) {
    let names: Vec<std::ffi::OsString> =
      some.iter().map(|path| <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(git_name(root, path))).collect();
    let known = looking(git(root))
      .env("GIT_LITERAL_PATHSPECS", "1")
      .args(["ls-files", "-v", "-z", "--"])
      .args(&names)
      .output()
      .map_err(|e| format!("cannot run git: {e}"))?;
    if !known.status.success() {
      return Err(format!("Git would not say what its index has:\n{}", String::from_utf8_lossy(&known.stderr).trim()));
    }
    // Each `<tag> <path>`: `S` for skip-worktree, a small letter for assume-unchanged.
    for line in known.stdout.split(|&b| b == 0).filter(|line| line.len() > 2) {
      match line[0] {
        b'S' | b's' => out.push((line[2..].to_vec(), "skip-worktree")),
        tag if tag.is_ascii_lowercase() => out.push((line[2..].to_vec(), "assume-unchanged")),
        _ => {}
      }
    }
  }
  Ok(out)
}

/// Beside Git, of the paths the ref changed, those Git is told to leave as they are whose file
/// is not what Git's index has: an edit, or a removal, that Git does not see and nv does not
/// commit. `git pull` refuses to merge over one, and so does a sync (sixtieth round: the sync
/// merged the file, Git's index lost the flag, and the next `nv commit` published the edit). A
/// file kept out of a sparse checkout is not on disk by design, and is no edit.
pub fn hidden_edits(root: &Path, paths: &[Vec<u8>]) -> Result<Vec<String>> {
  let flagged = let_be_of(root, paths)?;
  if flagged.is_empty() {
    return Ok(Vec::new());
  }
  let staged = looking(git(root))
    .env("GIT_LITERAL_PATHSPECS", "1")
    .args(["ls-files", "-s", "-z", "--"])
    .args(flagged.iter().map(|(name, _)| <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(name.clone())))
    .output()
    .map_err(|e| format!("cannot run git: {e}"))?;
  if !staged.status.success() {
    return Err(format!("Git would not say what its index has:\n{}", String::from_utf8_lossy(&staged.stderr).trim()));
  }
  // `<mode> <id> <stage>\t<path>`.
  let mut in_index = std::collections::HashMap::new();
  for line in staged.stdout.split(|&b| b == 0).filter(|line| !line.is_empty()) {
    let Some(tab) = line.iter().position(|&b| b == b'\t') else { continue };
    let head = String::from_utf8_lossy(&line[..tab]).into_owned();
    let mut fields = head.split(' ');
    let (Some(mode), Some(id)) = (fields.next(), fields.next()) else { continue };
    in_index.insert(line[tab + 1..].to_vec(), (mode.to_string(), id.to_string()));
  }
  let mut hidden = Vec::new();
  let mut regular = Vec::new();
  for (name, how) in &flagged {
    let said = || format!("{} ({how})", String::from_utf8_lossy(name));
    match (on_disk(root, name), in_index.get(name)) {
      (None, _) if *how == "skip-worktree" => {}
      (None, _) | (_, None) => hidden.push(said()),
      (Some(meta), Some((mode, _))) if !meta.is_file() || !mode.starts_with("100") => hidden.push(said()),
      (Some(_), Some((_, id))) => regular.push((name.clone(), id.clone(), said())),
    }
  }
  if !regular.is_empty() {
    // Hashed as Git would stage them: with the path's filters and line endings.
    let mut paths = Vec::new();
    for (name, _, _) in &regular {
      paths.extend_from_slice(name);
      paths.push(b'\n');
    }
    let mut child = looking(git(root))
      .args(["hash-object", "--stdin-paths"])
      .stdin(std::process::Stdio::piped())
      .stdout(std::process::Stdio::piped())
      .spawn()
      .map_err(|e| format!("cannot run git: {e}"))?;
    let mut input = child.stdin.take().ok_or("cannot write to git")?;
    let writer = std::thread::spawn(move || std::io::Write::write_all(&mut input, &paths));
    let out = child.wait_with_output().map_err(|e| format!("cannot run git: {e}"))?;
    let _ = writer.join();
    if !out.status.success() {
      return Err(format!(
        "Git would not hash the files it is told to leave as they are:\n{}",
        String::from_utf8_lossy(&out.stderr).trim()
      ));
    }
    let ids: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap_or_default().lines().collect();
    for (i, (_, id, named)) in regular.into_iter().enumerate() {
      if ids.get(i) != Some(&id.as_str()) {
        hidden.push(named);
      }
    }
  }
  Ok(hidden)
}

/// What Git's index file is, as the file system says (its inode, the time it was written, its
/// size): Git replaces it whole, so a change to it is a change to this.
pub fn gits_index_stamp(root: &Path) -> Option<(u64, i64, i64, u64)> {
  use std::os::unix::fs::MetadataExt;
  let meta = std::fs::metadata(root.join(".git").join("index")).ok()?;
  Some((meta.ino(), meta.mtime(), meta.mtime_nsec(), meta.size()))
}

/// Git's index, read as Git reads it, where nv can read all of it: Git's own format, with no part
/// kept in a file of its own (`link`) and no directory standing for its files (a sparse index).
/// `None` leaves the question to Git (mizchi/newvcs#56: each question was a Git started, and the
/// two were a fifth of a commit beside Git). Its checksum is not computed: a damaged index is
/// Git's to refuse, when it is asked to make the commit.
fn gits_index(root: &Path) -> Option<gix_index::File> {
  let index = gix_index::File::at(root.join(".git").join("index"), gix_index::hash::Kind::Sha1, true, Default::default()).ok()?;
  (index.link().is_none() && !index.is_sparse()).then_some(index)
}

/// Whether Git's index holds Git's commit and nothing else, as the index's record of its own
/// trees says where that record is whole: the tree it would commit is the tree of HEAD. A file
/// Git was told of without its content (`add -N`) is in neither, as `git diff --cached` does not
/// show it either; a record made stale by any change to the index is not whole.
fn nothing_staged_by_index(store: &mut Store, root: &Path, index: &gix_index::State) -> bool {
  let Some(tree) = index.tree().filter(|tree| tree.num_entries.is_some()) else { return false };
  let (_, Some(head)) = git_head(root) else { return false };
  let Some(head) = unhex(&head).and_then(|b| <[u8; 20]>::try_from(b).ok()).and_then(|b| store.of_git(&b)) else { return false };
  let Ok(Some(dir)) = root_of(store, &head) else { return false };
  store.git_of(&dir).is_some_and(|oid| tree.id.as_slice() == oid.as_slice())
}

/// A path staged in Git's index: its status letter, then the path.
type Staged = (Vec<u8>, Vec<u8>);

/// What the user has staged in Git's index, against Git's HEAD: each path with its status letter,
/// and whether Git could say.
///
/// Where Git last said nothing was staged, and its index file and HEAD are still what they were
/// then, nothing is still staged, and Git is not asked again: a process of Git's costs a look at
/// the tracked files beside Git a quarter more (fifteenth round). The index file is the file
/// system's word, all of it (which file, its size, both its times), and one written so lately
/// that another write could follow in the same tick is not taken at its word.
fn staged_in_git(root: &Path) -> Result<(bool, Vec<Staged>)> {
  let noted = meta(root, "git-nothing-staged");
  let stamp = index_stamp(root);
  if stamp.as_ref().is_some_and(|stamp| std::fs::read_to_string(&noted).is_ok_and(|was| was == *stamp)) {
    return Ok((true, Vec::new()));
  }
  let out = looking(git(root))
    .args(["diff", "--cached", "--name-status", "--no-renames", "-z"])
    .output()
    .map_err(|e| format!("cannot run git: {e}"))?;
  // Each a status, then its path.
  let listed: Vec<Staged> =
    out.stdout.split(|&b| b == 0).collect::<Vec<_>>().chunks_exact(2).map(|pair| (pair[0].to_vec(), pair[1].to_vec())).collect();
  // Noted from before Git was asked: an index Git changed since is another index, and asked about.
  if let Some(stamp) = stamp.filter(|_| out.status.success() && listed.is_empty()) {
    let _ = crate::write_whole(&noted, stamp);
  }
  Ok((out.status.success(), listed))
}

/// Beside Git, the paths the user staged in Git's index apart from Git's HEAD. A sync must not
/// take these over (seventeenth round: the staged copy of a path the ref changed was dropped, in
/// no file, index or state). Where Git cannot say, nothing is assumed.
pub fn staged_in_gits_index(root: &Path) -> Result<Vec<Vec<u8>>> {
  let (said, listed) = staged_in_git(root)?;
  if !said {
    return Err("Git could not say what is staged in its index. Nothing was touched".into());
  }
  Ok(listed.into_iter().map(|(_, path)| path).collect())
}

/// Beside Git, the paths Git's index has and Git's commit does not: tracked to Git whatever the
/// rules of what is left out say (`git add -f`, a soft reset of the commit that added them). Noted
/// with the index's stamp where there are none, as all that is staged is, so that a look with
/// nothing staged asks Git nothing.
pub fn added_in_gits_index(root: &Path) -> Vec<Vec<u8>> {
  if !shared(root) {
    return Vec::new();
  }
  match staged_in_git(root) {
    Ok((true, listed)) => listed.into_iter().filter(|(status, _)| status.as_slice() == b"A").map(|(_, path)| path).collect(),
    _ => Vec::new(),
  }
}

/// Which of these paths Git's index has, at any stage. Asked only of paths nv has reason to
/// doubt, so it costs what they are, not the tree.
pub fn in_gits_index(root: &Path, paths: &[Vec<u8>]) -> Result<std::collections::HashSet<Vec<u8>>> {
  use std::os::unix::ffi::OsStrExt;
  if paths.is_empty() {
    return Ok(Default::default());
  }
  let mut joined = Vec::new();
  for path in paths {
    joined.extend_from_slice(path);
    joined.push(0);
  }
  let named: Vec<std::ffi::OsString> =
    literally(&joined).split(|&b| b == 0).filter(|p| !p.is_empty()).map(|p| std::ffi::OsStr::from_bytes(p).to_os_string()).collect();
  let out = looking(git(root)).args(["ls-files", "-z", "--"]).args(&named).output().map_err(|e| format!("cannot run git: {e}"))?;
  if !out.status.success() {
    return Err(format!("git ls-files failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
  }
  Ok(out.stdout.split(|&b| b == 0).filter(|p| !p.is_empty()).map(<[u8]>::to_vec).collect())
}

/// What Git's index has for these paths, its contents put in the store: each path with its
/// entry, `None` where the index has none (a removal staged).
pub fn staged_entries_in_git(store: &mut Store, root: &Path, paths: &[Vec<u8>]) -> Result<Vec<(Vec<u8>, Option<Entry>)>> {
  use std::os::unix::ffi::OsStrExt;
  let mut joined = Vec::new();
  for path in paths {
    joined.extend_from_slice(path);
    joined.push(0);
  }
  let named: Vec<std::ffi::OsString> =
    literally(&joined).split(|&b| b == 0).filter(|p| !p.is_empty()).map(|p| std::ffi::OsStr::from_bytes(p).to_os_string()).collect();
  let out = looking(git(root)).args(["ls-files", "-s", "-z", "--"]).args(&named).output().map_err(|e| format!("cannot run git: {e}"))?;
  if !out.status.success() {
    return Err(format!("git ls-files failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
  }
  let mut found: std::collections::HashMap<Vec<u8>, Option<Entry>> = paths.iter().map(|path| (path.clone(), None)).collect();
  for line in out.stdout.split(|&b| b == 0).filter(|line| !line.is_empty()) {
    let Some(tab) = line.iter().position(|&b| b == b'\t') else { continue };
    let (head, path) = (&line[..tab], &line[tab + 1..]);
    let mut fields = head.split(|&b| b == b' ');
    let (Some(mode), Some(oid), Some(b"0")) = (fields.next(), fields.next(), fields.next()) else { continue };
    let Some(mode) = std::str::from_utf8(mode).ok().and_then(|m| u32::from_str_radix(m, 8).ok()) else { continue };
    if !found.contains_key(path) || mode == crate::manifest::MODE_GITLINK {
      continue;
    }
    let blob = git(root)
      .args(["cat-file", "blob", std::str::from_utf8(oid).unwrap_or_default()])
      .output()
      .map_err(|e| format!("cannot run git: {e}"))?;
    if !blob.status.success() {
      return Err(format!(
        "Git's index names {} for {}, and Git does not have it",
        String::from_utf8_lossy(oid),
        String::from_utf8_lossy(path)
      ));
    }
    let id = store.put(crate::store::Kind::Blob, &blob.stdout, None)?;
    found.insert(path.to_vec(), Some(Entry { mode, id }));
  }
  Ok(paths.iter().map(|path| (path.clone(), found.remove(path).flatten())).collect())
}

/// Whether Git's index has at `path`, or below it, something other than Git's HEAD: staged and not
/// committed. Not where HEAD is unborn, nor where the path is unmerged (Git is in a merge of it).
pub fn staged_apart_in_git(root: &Path, path: &[u8]) -> Result<bool> {
  use std::os::unix::ffi::OsStrExt;
  if unmerged_in_git(root, path)? {
    return Ok(false);
  }
  let mut joined = path.to_vec();
  joined.push(0);
  let named = literally(&joined);
  let named = named.split(|&b| b == 0).find(|p| !p.is_empty()).unwrap_or(path);
  let out = looking(git(root))
    .args(["diff-index", "--cached", "--quiet", "HEAD", "--"])
    .arg(std::ffi::OsStr::from_bytes(named))
    .output()
    .map_err(|e| format!("cannot run git: {e}"))?;
  match out.status.code() {
    Some(0) => Ok(false),
    Some(1) => Ok(true),
    // No HEAD to compare with: nothing committed to stand apart from.
    _ => Ok(false),
  }
}

/// Whether Git's commit `oid` has a file or directory at `path`.
pub fn in_git_commit(root: &Path, oid: &str, path: &[u8]) -> Result<bool> {
  let spec = format!("{oid}:{}", String::from_utf8_lossy(path));
  let out = looking(git(root)).args(["cat-file", "-e", &spec]).output().map_err(|e| format!("cannot run git: {e}"))?;
  Ok(out.status.success())
}

/// Whether Git's index has `path` unmerged: a merge, cherry-pick or the like stopped with it.
pub fn unmerged_in_git(root: &Path, path: &[u8]) -> Result<bool> {
  use std::os::unix::ffi::OsStrExt;
  let mut joined = path.to_vec();
  joined.push(0);
  let named = literally(&joined);
  let named = named.split(|&b| b == 0).find(|p| !p.is_empty()).unwrap_or(path);
  let out = looking(git(root))
    .args(["ls-files", "-u", "-z", "--"])
    .arg(std::ffi::OsStr::from_bytes(named))
    .output()
    .map_err(|e| format!("cannot run git: {e}"))?;
  if !out.status.success() {
    return Err(format!("git ls-files failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
  }
  Ok(!out.stdout.is_empty())
}

/// When a file last changed in any way, which nobody sets.
fn changed_at(meta: &std::fs::Metadata) -> u128 {
  use std::os::unix::fs::MetadataExt;
  (meta.ctime().max(0) as u128) * 1_000_000_000 + meta.ctime_nsec().max(0) as u128
}

/// Whether Git's index, last changed at `changed`, may have been written again by `now` with the
/// same inode, size and times: within 20 ms, and on a file system that keeps whole seconds within
/// the rest of its tick (sixty-seventh round: two writes in the second nv looked came back as the
/// index it had read).
fn index_in_doubt(changed: u128, now: u128) -> bool {
  crate::workspace::time_in_doubt(changed, now)
}

/// Git's index file and the commit its HEAD names, as they stand; `None` where either is not to
/// be relied on (no index, no commit, or an index written within the last tick).
fn index_stamp(root: &Path) -> Option<String> {
  use std::os::unix::fs::MetadataExt;
  let file = root.join(".git").join("index");
  let meta = std::fs::metadata(&file).ok()?;
  if index_in_doubt(changed_at(&meta), crate::workspace::now_nanos()) {
    return None;
  }
  let (_, head) = git_head(root);
  Some(format!(
    "{} {} {} {}.{} {}.{} {}",
    meta.dev(),
    meta.ino(),
    meta.len(),
    meta.mtime(),
    meta.mtime_nsec(),
    meta.ctime(),
    meta.ctime_nsec(),
    head?
  ))
}

/// A look at the tracked files, which is `git commit -a`, would not find a file Git was told of and
/// nv was not (the new name of a `git mv`, a `git add` of a new file), where `git commit -a`
/// commits it: those paths are noted to be looked at too. A look at reported writes leaves the
/// user's staging the user's, and a look at everything finds them anyway.
/// A file Git was told of without its content (`git add -N`), which `git commit -a` commits, is in
/// no list of what is staged (twentieth round: `--tracked` left it out): it is noted too.
fn noted_as_tracked(ws: &Workspace, look: Look, staged: &[Staged]) -> Result<()> {
  if look != Look::Tracked {
    return Ok(());
  }
  let mut paths: Vec<Vec<u8>> = staged.iter().map(|(_, path)| path.clone()).chain(marked_in_git(&ws.root)).collect();
  if paths.is_empty() {
    return Ok(());
  }
  paths.sort();
  paths.dedup();
  ws.note(&paths)
}

/// The paths Git was told of without their content (`git add -N`). Such a mark is a flag an index
/// of version 2 cannot hold, and Git writes version 2 unless an entry needs more, so an index of
/// version 2 is not read past its first eight bytes.
fn marked_in_git(root: &Path) -> Vec<Vec<u8>> {
  let mut head = [0u8; 8];
  let Ok(mut file) = std::fs::File::open(root.join(".git").join("index")) else { return Vec::new() };
  if std::io::Read::read_exact(&mut file, &mut head).is_err() || head[4..] == [0, 0, 0, 2] {
    return Vec::new();
  }
  let Some(index) = gits_index(root) else { return Vec::new() };
  index
    .entries()
    .iter()
    .filter(|entry| entry.flags.contains(gix_index::entry::Flags::INTENT_TO_ADD))
    .map(|entry| entry.path(&index).to_vec())
    .collect()
}

/// Before a command records what a look at the tracked files finds (`snapshot`, `mark`, `restore`
/// given `--tracked`): what Git's index has is tracked too, as it is to `git commit -a` (fifteenth
/// round: a file staged with `git add` was left out of the state, and going back to that state
/// removed it). Beside Git that is Git's index; where `nv git` answers itself, its own, which is
/// read and costs nothing. With any other look nothing is asked.
pub fn tracked_as_git_tracks(ws: &Workspace, look: Look) -> Result<()> {
  if look != Look::Tracked {
    return Ok(());
  }
  if !shared(&ws.root) {
    return ws.note(&crate::gitcli::staged_paths(&ws.root));
  }
  let (_, staged) = staged_in_git(&ws.root)?;
  noted_as_tracked(ws, look, &staged)
}

/// What stands at a path of the tree, as the path of the tree it is: nothing where one of its
/// directories is a link or not a directory (round 19: a file under a directory made a link was
/// found through the link, and Git, asked about it, refused).
fn on_disk(root: &Path, path: &[u8]) -> Option<std::fs::Metadata> {
  for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
    if !std::fs::symlink_metadata(root.join(workspace::to_path(&path[..at]))).is_ok_and(|meta| meta.is_dir()) {
      return None;
    }
  }
  std::fs::symlink_metadata(root.join(workspace::to_path(path))).ok()
}

/// Beside Git, the files whose removal `nv commit` publishes though nv recorded none: their removal
/// is staged in Git's index (`git rm --cached`), the file is still on disk, and Git's rules leave
/// it out, as `git commit` would publish it. `status` and `since <dir> base` list them, as the
/// commit publishes them (thirty-first round: they listed only the `.gitignore` that made the
/// rule). Git is asked what is staged only where its index changed since it was last asked: what
/// it said is noted with the index file as the file system has it (`.nv/git-removals-staged`),
/// and asking costs a look at the tree like a seventh of a `status`.
pub fn dropped_in_git(ws: &Workspace) -> Result<Vec<Vec<u8>>> {
  if !shared(&ws.root) {
    return Ok(Vec::new());
  }
  let noted = meta(&ws.root, REMOVALS_STAGED);
  let stamp = index_stamp(&ws.root);
  let said = std::fs::read(&noted).ok().and_then(|bytes| {
    let end = bytes.iter().position(|&b| b == b'\n')?;
    (stamp.as_ref().is_some_and(|stamp| stamp.as_bytes() == &bytes[..end]))
      .then(|| bytes[end + 1..].split(|&b| b == 0).filter(|path| !path.is_empty()).map(<[u8]>::to_vec).collect::<Vec<_>>())
  });
  let removed = match said {
    Some(removed) => removed,
    None => {
      let (asked, staged) = staged_in_git(&ws.root)?;
      let removed: Vec<Vec<u8>> = staged.into_iter().filter(|(status, _)| status == b"D").map(|(_, path)| path).collect();
      // Noted from before Git was asked: an index Git changed since is another, and asked about.
      if let Some(stamp) = stamp.filter(|_| asked) {
        let mut bytes = format!("{stamp}\n").into_bytes();
        for path in &removed {
          bytes.extend_from_slice(path);
          bytes.push(0);
        }
        let _ = crate::write_whole(&noted, bytes);
      }
      removed
    }
  };
  if removed.is_empty() {
    return Ok(Vec::new());
  }
  dropped_from_git(&ws.root, removed)
}

/// Of the files taken for ones Git stopped tracking, those on disk that hold what Git did not have
/// where the two last agreed: Git took the file away (`git rm`, a switch to a branch without it)
/// and a writer wrote it again before nv followed, or a writer wrote over one Git let go of. Left
/// out from here on, as Git leaves it out, what it holds now would be in no commit and no state,
/// and a Git command that writes over untracked files would take it (fifty-second round). It is
/// kept as a state of its own, on the one the workspace stands on, and said; never published.
fn keep_what_git_did_not_have(
  store: &mut Store,
  ws: &Workspace,
  agreed: Option<Id>,
  lately: &std::collections::HashMap<Vec<u8>, Entry>,
  gone: &[Vec<u8>],
) -> Result<()> {
  let mut found = Vec::new();
  let mut held = Vec::new();
  for path in gone {
    let Ok(Some((mode, bytes))) = workspace::content_at(&ws.root, path) else { continue };
    let had = match agreed {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    }
    .or_else(|| lately.get(path).copied());
    let id = crate::store::object_id(crate::store::Kind::Blob, &bytes);
    if had.is_some_and(|had| had.id == id && had.mode == mode) {
      held.push((path.clone(), (mode, id)));
      continue;
    }
    found.push((path.clone(), mode, bytes, had.map(|had| had.id)));
  }
  // What Git had of them is what they last held that some commit keeps: a write after it is found
  // against it by any later look (fifty-fourth round).
  note_kept_last(&ws.root, held)?;
  keep_aside(
    store,
    ws,
    found,
    "Git does not track {} any more, and what is on disk is not what Git had: it is left out as Git leaves it out",
  )
}

/// Every write reported to a file Git does not track any more (noted in `UNTRACKED_BY_GIT`), as
/// it is now, where it is not what was last kept of it: left out of every look as Git leaves it
/// out, what it holds would be in no commit and no state, and a Git command that writes over
/// untracked files would take it (fifty-third round: the write after the one kept when nv
/// followed Git was recorded nowhere, and `git switch -f` took it). Kept as a state of its own and
/// said, as `keep_what_git_did_not_have` keeps the first.
pub(crate) fn keep_reported_untracked(store: &mut Store, ws: &Workspace, reported: &[Vec<u8>]) -> Result<()> {
  if reported.is_empty() || !shared(&ws.root) {
    return Ok(());
  }
  let noted: std::collections::HashSet<Vec<u8>> = untracked_by_git(&ws.root).into_iter().collect();
  if noted.is_empty() {
    return Ok(());
  }
  let last = kept_last(&ws.root);
  let stood = match ws.head {
    Some(head) => crate::commit::root_of(store, &head)?,
    None => None,
  };
  let mut found = Vec::new();
  // Each path once, however often it was reported (sixty-sixth round: a write the hook reported
  // and the walk found again was kept twice in one state, and every plain commit after it
  // stopped on "a commit says two things of one path").
  let mut seen = std::collections::HashSet::new();
  for path in reported.iter().filter(|path| noted.contains(*path) && seen.insert(path.as_slice())) {
    let Ok(Some((mode, bytes))) = workspace::content_at(&ws.root, path) else { continue };
    let id = crate::store::object_id(crate::store::Kind::Blob, &bytes);
    // What was last kept of it, or else what the state the workspace stands on has of it.
    let before = match last.get(path).copied() {
      Some(kept) => Some(kept),
      None => match stood {
        Some(root) => crate::manifest::lookup(store, root, path)?.map(|had| (had.mode, had.id)),
        None => None,
      },
    };
    if before.is_some_and(|(was_mode, was)| was == id && was_mode == mode) {
      continue;
    }
    found.push((path.clone(), mode, bytes, before.map(|(_, id)| id)));
  }
  keep_aside(store, ws, found, "{} is a file Git does not track any more: this write is left out as Git leaves it out")
}

/// What was last kept of each file Git does not track any more, by `keep_aside`: path, id, mode.
const KEPT_LAST: &str = "git-untracked-kept";

fn note_kept_last(root: &Path, held: Vec<(Vec<u8>, (u32, Id))>) -> Result<()> {
  if held.is_empty() {
    return Ok(());
  }
  let mut last = kept_last(root);
  last.extend(held);
  let mut note = Vec::new();
  for (path, (mode, id)) in &last {
    note.extend(path.iter().chain([&0u8]));
    note.extend(hex(id).bytes().chain([0u8]));
    note.extend(mode.to_string().bytes().chain([0u8]));
  }
  crate::write_whole(&meta(root, KEPT_LAST), note).map_err(|e| e.to_string())
}

fn kept_last(root: &Path) -> std::collections::HashMap<Vec<u8>, (u32, Id)> {
  let bytes = std::fs::read(meta(root, KEPT_LAST)).unwrap_or_default();
  let fields: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
  fields
    .chunks_exact(3)
    .filter_map(|record| {
      let id = unhex(std::str::from_utf8(record[1]).ok()?).and_then(|b| Id::try_from(b).ok())?;
      let mode = std::str::from_utf8(record[2]).ok()?.parse().ok()?;
      Some((record[0].to_vec(), (mode, id)))
    })
    .collect()
}

/// What is said of states kept here, for the session a hook answers: drained by `kept_said`.
static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// What this process said of states it kept aside, once.
pub fn kept_said() -> Vec<String> {
  SAID.lock().map(|mut said| std::mem::take(&mut *said)).unwrap_or_default()
}

/// A file found to keep: its path, mode, bytes on disk, and what Git had there, if anything.
type Found = (Vec<u8>, u32, Vec<u8>, Option<Id>);

/// Keep these files, as they are on disk, as one state on the one the workspace stands on: logged,
/// never published, and said with how to get it back.
fn keep_aside(store: &mut Store, ws: &Workspace, found: Vec<Found>, why: &str) -> Result<()> {
  if found.is_empty() {
    return Ok(());
  }
  let mut changes = Vec::new();
  for (path, mode, bytes, base) in &found {
    let id = store.put(crate::store::Kind::Blob, bytes, *base)?;
    changes.push((path.clone(), Some(Entry { mode: *mode, id })));
  }
  let named: Vec<String> = changes.iter().map(|(path, _)| String::from_utf8_lossy(path).into_owned()).collect();
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
  let author = crate::AUTHOR;
  let rest =
    format!("author {author} {now} +0000\ncommitter {author} {now} +0000\n\nwhat files Git does not track held: kept, not published\n");
  let kept: Vec<(Vec<u8>, Entry)> = changes.iter().filter_map(|(path, entry)| entry.map(|entry| (path.clone(), entry))).collect();
  let id = Commit { parents: ws.head.into_iter().collect(), rest: rest.into_bytes(), changes }.store(store)?;
  root_of(store, &id)?;
  store.durable()?;
  ws.log("snapshot", &id)?;
  note_kept_last(&ws.root, kept.into_iter().map(|(path, entry)| (path, (entry.mode, entry.id))).collect())?;
  let said = format!(
    "{}, and kept as {} (not published): `nv checkout {} {} <new-dir>` writes it out",
    why.replace("{}", &named.join(", ")),
    hex(&id),
    ws.store.display(),
    hex(&id)
  );
  eprintln!("nv: {said}");
  if let Ok(mut all) = SAID.lock() {
    all.push(said);
  }
  Ok(())
}

/// What Git's index had staged as removed when it was last asked, by `dropped_in_git`.
const REMOVALS_STAGED: &str = "git-removals-staged";

/// The files Git stopped tracking while they stayed on disk (`git rm --cached` and a commit, a
/// `git reset` of the commit that added them), as rules of what is left out, one anchored path a
/// line: the walk, `status` and every commit leave them out as Git does, until Git's index has
/// them again. Read by `ignore::Ignores` beside `.nv/exclude`, and a change to it is one to the
/// rules of what is left out (`workspace::rules_outside`).
pub const UNTRACKED_BY_GIT: &str = "git-untracked";

/// A path as a line of `.gitignore` that matches it and nothing else: from the top, with every
/// character a pattern gives a meaning to taken literally. None for a name no line can hold.
fn as_rule(path: &[u8]) -> Option<Vec<u8>> {
  if path.contains(&b'\n') || path.contains(&b'\r') {
    return None;
  }
  let mut line = vec![b'/'];
  for &byte in path {
    if matches!(byte, b'\\' | b'*' | b'?' | b'[' | b']' | b' ' | b'!' | b'#') {
      line.push(b'\\');
    }
    line.push(byte);
  }
  Some(line)
}

fn from_rule(line: &[u8]) -> Option<Vec<u8>> {
  let rest = line.strip_prefix(b"/")?;
  let mut path = Vec::with_capacity(rest.len());
  let mut bytes = rest.iter();
  while let Some(&byte) = bytes.next() {
    path.push(if byte == b'\\' { *bytes.next()? } else { byte });
  }
  Some(path)
}

/// The paths noted as left untracked by Git.
pub fn untracked_by_git(root: &Path) -> Vec<Vec<u8>> {
  std::fs::read(meta(root, UNTRACKED_BY_GIT))
    .map(|bytes| bytes.split(|&b| b == b'\n').filter(|line| !line.is_empty()).filter_map(from_rule).collect())
    .unwrap_or_default()
}

/// The note of paths left untracked by Git as rules of what is left out, without those Git's index
/// has again; as noted where Git cannot be asked. None where nothing is noted.
pub fn untracked_by_git_rules(root: &Path) -> Option<Vec<u8>> {
  let bytes = std::fs::read(meta(root, UNTRACKED_BY_GIT)).ok()?;
  let noted: Vec<Vec<u8>> = bytes.split(|&b| b == b'\n').filter(|line| !line.is_empty()).filter_map(from_rule).collect();
  let Ok(tracked) = in_gits_index(root, &noted) else { return Some(bytes) };
  if tracked.is_empty() {
    return Some(bytes);
  }
  let mut rules = Vec::new();
  for path in noted.iter().filter(|path| !tracked.contains(*path)) {
    rules.extend(as_rule(path).unwrap_or_default());
    rules.push(b'\n');
  }
  Some(rules)
}

/// Note these paths as left untracked by Git where the file is still on disk, and take out of the
/// note what Git's index has again, or what is no longer on disk. Written only where it changed:
/// a change to it is a look at every file for the next `--recorded` command.
fn note_untracked_by_git(root: &Path, gone: &[Vec<u8>]) -> Result<()> {
  let noted = untracked_by_git(root);
  if noted.is_empty() && gone.is_empty() {
    return Ok(());
  }
  let mut all: Vec<Vec<u8>> = noted.iter().chain(gone).cloned().collect();
  all.sort();
  all.dedup();
  all.retain(|path| on_disk(root, path).is_some_and(|meta| !meta.is_dir()) && as_rule(path).is_some());
  let tracked = in_gits_index(root, &all)?;
  all.retain(|path| !tracked.contains(path));
  if all == noted {
    return Ok(());
  }
  if all.is_empty() {
    let _ = std::fs::remove_file(meta(root, UNTRACKED_BY_GIT));
    return Ok(());
  }
  let mut bytes = Vec::new();
  for path in &all {
    bytes.extend(as_rule(path).unwrap_or_default());
    bytes.push(b'\n');
  }
  crate::write_whole(&meta(root, UNTRACKED_BY_GIT), bytes).map_err(|e| e.to_string())
}

/// Of the paths whose removal the user staged in Git's index (`removed`), those whose file is
/// still on disk and that Git's rules leave out (`git rm --cached`, then a rule).
fn dropped_from_git(root: &Path, removed: Vec<Vec<u8>>) -> Result<Vec<Vec<u8>>> {
  let on_disk: Vec<Vec<u8>> = removed.into_iter().filter(|path| on_disk(root, path).is_some_and(|meta| !meta.is_dir())).collect();
  if on_disk.is_empty() {
    return Ok(Vec::new());
  }
  let mut child = looking(git(root))
    .args(["check-ignore", "-z", "--stdin"])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .spawn()
    .map_err(|e| format!("cannot run git: {e}"))?;
  feed(&mut child, &to_check(on_disk.iter()))?;
  let ignored = answered(child.wait_with_output().map_err(|e| e.to_string())?)?;
  let ignored: std::collections::HashSet<&[u8]> = checked(&ignored.stdout).collect();
  Ok(on_disk.into_iter().filter(|path| ignored.contains(path.as_slice())).collect())
}

/// Paths for `git check-ignore --stdin`, each ended by a NUL. It reads a path that begins with `:`
/// as pathspec magic, and refuses the magic it does not take (`:!notes` stopped every commit) or
/// takes a name for magic (`:(top)secret` for `secret`), and takes no `:(literal)`: such a path is
/// given as `./` and the path, which is the file of that name and nothing else (twenty-third round).
fn to_check<'a>(paths: impl Iterator<Item = &'a Vec<u8>>) -> Vec<u8> {
  let mut out = Vec::new();
  for path in paths {
    if path.starts_with(b":") {
      out.extend_from_slice(b"./");
    }
    out.extend_from_slice(path);
    out.push(0);
  }
  out
}

/// The paths `git check-ignore -z` named, as they were before `to_check`.
fn checked(said: &[u8]) -> impl Iterator<Item = &[u8]> {
  said.split(|&b| b == 0).filter(|path| !path.is_empty()).map(|path| match path.strip_prefix(b"./") {
    Some(rest) if rest.starts_with(b":") => rest,
    _ => path,
  })
}

/// What `git check-ignore` said, which exits 0 where it names some, and 1 where it names none:
/// anything else is no answer, and a file taken for not left out because of it would be published.
fn answered(out: std::process::Output) -> Result<std::process::Output> {
  match out.status.code() {
    Some(0 | 1) => Ok(out),
    _ => Err(format!("git check-ignore did not answer ({})", out.status)),
  }
}

/// Paths, each ended by a NUL, as pathspecs Git takes for the paths they are and nothing else:
/// each with the magic `:(literal)`, for a Git started by `git`, which reads nothing of the user's
/// environment about pathspecs. Given this way and not by setting `GIT_LITERAL_PATHSPECS`, which
/// every hook of the commit would inherit.
fn literally(paths: &[u8]) -> Vec<u8> {
  literally_in(paths, false)
}

/// `literally`, for the commit, which runs with the user's environment for its hooks' sake: where
/// that says already that every pathspec is literal, Git would take the magic for part of the
/// name. (`GIT_GLOB_PATHSPECS` and `GIT_NOGLOB_PATHSPECS` give way to `:(literal)`.)
fn literally_in_users_environment(paths: &[u8]) -> Vec<u8> {
  let already = std::env::var("GIT_LITERAL_PATHSPECS").is_ok_and(|value| {
    let value = value.trim().to_ascii_lowercase();
    ["true", "yes", "on"].contains(&value.as_str()) || value.parse::<i64>().is_ok_and(|n| n != 0)
  });
  literally_in(paths, already)
}

fn literally_in(paths: &[u8], already: bool) -> Vec<u8> {
  if already {
    return paths.to_vec();
  }
  let mut out = Vec::with_capacity(paths.len() + 11 * paths.len() / 8);
  for path in paths.split(|&b| b == 0).filter(|path| !path.is_empty()) {
    out.extend_from_slice(b":(literal)");
    out.extend_from_slice(path);
    out.push(0);
  }
  out
}

/// What a Git command is handed on its input. One that stopped reading (it failed, or found its
/// lock taken) closes the pipe: that is said by its exit and what it wrote, which the caller
/// reads, not by a signal that ends nv with nothing said (a test under load: exit 141 after
/// "took in Git's commits").
fn feed(child: &mut std::process::Child, bytes: &[u8]) -> Result<()> {
  use std::io::Write;
  let Some(mut input) = child.stdin.take() else { return Ok(()) };
  // SAFETY: the disposition of SIGPIPE is put back as it was once the write is done.
  let was = unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
  let wrote = input.write_all(bytes);
  drop(input);
  // SAFETY: as above.
  unsafe { libc::signal(libc::SIGPIPE, was) };
  match wrote {
    Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
    other => other.map_err(|e| e.to_string()),
  }
}

/// Where the command tells the step it starts which descriptor is the step's lock, held.
const STEP_LOCK_FD: &str = "NV_STEP_LOCK_FD";

/// Whether this process holds the step's lock, between a publishing's wait and the end of its step.
static HOLDS_STEP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The step's lock, held by a publishing from its wait for an earlier step until its own step
/// has ended, and inherited by that step: there is no moment at which a step lives and the lock
/// is nobody's.
struct StepHeld(std::fs::File);

impl StepHeld {
  fn new(file: std::fs::File) -> StepHeld {
    HOLDS_STEP.store(true, std::sync::atomic::Ordering::SeqCst);
    StepHeld(file)
  }

  fn fd(&self) -> i32 {
    use std::os::fd::AsRawFd;
    self.0.as_raw_fd()
  }
}

impl Drop for StepHeld {
  fn drop(&mut self) {
    HOLDS_STEP.store(false, std::sync::atomic::Ordering::SeqCst);
  }
}

/// The step's lock as the command that started this step handed it over, if it did: the
/// descriptor it named, if that is this workspace's lock file. Not handed on to what the step
/// starts (Git, and its hooks): a hook's process left running would hold it.
fn handed_step_lock(root: &Path) -> Option<std::fs::File> {
  use std::os::fd::FromRawFd;
  use std::os::unix::fs::MetadataExt;
  let fd: i32 = std::env::var(STEP_LOCK_FD).ok()?.parse().ok()?;
  let file = meta(root, "publishing.lock");
  let wanted = std::fs::metadata(file).ok()?;
  // SAFETY: fstat only reads what it is given; a descriptor that is not open is an error.
  let mut stat: libc::stat = unsafe { std::mem::zeroed() };
  if unsafe { libc::fstat(fd, &mut stat) } != 0 || stat.st_dev as u64 != wanted.dev() || stat.st_ino as u64 != wanted.ino() {
    return None;
  }
  // SAFETY: the descriptor is open, and is this process's from here: nothing else uses it.
  unsafe {
    libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
    Some(std::fs::File::from_raw_fd(fd))
  }
}

/// Whether the step of a publishing is still running: it holds the step's lock, or the Git it
/// started is alive. Asked without writing anything: the lock file is opened, not made.
fn step_still_running(root: &Path) -> bool {
  use std::os::fd::AsRawFd;
  if let Ok(file) = std::fs::File::options().append(true).open(meta(root, "publishing.lock"))
    // SAFETY: the descriptor is open for as long as `file` is.
    && unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } != 0
  {
    return true;
  }
  std::fs::read_to_string(meta(root, STEPS_GIT))
    .ok()
    .and_then(|text| text.trim().parse::<i32>().ok())
    .is_some_and(|pid| !gone(pid) && steps_git(root, pid))
}

fn step_lock(root: &Path, wait: bool) -> Option<std::fs::File> {
  use std::os::fd::AsRawFd;
  let file = std::fs::File::options().create(true).append(true).open(meta(root, "publishing.lock")).ok()?;
  if wait {
    // A publishing still making its commit is waited for, as long as a lock is.
    return crate::limits::lock(&file, "an earlier publishing's commit").ok().map(|()| file);
  }
  // SAFETY: the descriptor is open for as long as `file` is.
  (unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(file)
}

/// `path`, under `dir`, named through `held` (`dir` open) so that the name leads to it wherever
/// `dir` is moved: on Linux, by the descriptor's own name in `/proc`, which follows the directory
/// itself. The name is the holder's own (`/proc/self`): the process given it must hold the same
/// descriptor, which outlives this one (a step killed while Git ran a hook left Git a name that
/// led nowhere). Elsewhere, none.
fn through_held(held: &std::fs::File, dir: &Path, path: &Path) -> Option<PathBuf> {
  #[cfg(target_os = "linux")]
  {
    use std::os::fd::AsRawFd;
    let rel = path.strip_prefix(dir).ok()?;
    let through = PathBuf::from(format!("/proc/self/fd/{}", held.as_raw_fd()));
    // Only where the name leads where it should (a /proc that is not mounted leads nowhere).
    through.join(rel).parent().is_some_and(|parent| parent.is_dir()).then(|| through.join(rel))
  }
  #[cfg(not(target_os = "linux"))]
  {
    let _ = (held, dir, path);
    None
  }
}

/// The step of publishing that must not be left half done: Git's commit, from the index nv built
/// for it, and then Git's own index brought up to that commit. Run as a process of its own; the
/// paths committed come on its input when only some of the index is nv's.
pub fn publish_step(args: &[String]) -> i32 {
  let [dir, own, how, before, message] = args else { return 2 };
  let (dir, own) = (Path::new(dir), Path::new(own));
  // The command that started this step may be gone, and what the step shows on of Git's goes to
  // nobody: that is no reason to stop half-way. The Git it starts has the default back.
  // SAFETY: before any thread of this process writes; the disposition is the process's.
  unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
  crate::limits::pause_at("publish-step-begun");
  // Held for as long as this step lives: the next publishing waits for it. The command that
  // started it hands it over held; started otherwise, it is taken here.
  let handed = handed_step_lock(dir);
  crate::limits::trace_step(&format!("step {how} on {before}, lock handed: {}", handed.is_some()));
  let _held = handed.or_else(|| step_lock(dir, true));
  let mut commit = git(dir);
  // A hook of this commit that runs nv on this workspace is told so, instead of waiting for ever
  // for the lock this publishing holds.
  // Not quiet: what Git prints last, after its hooks, names the commit it made, which is how that
  // commit is known for nv's (twenty-ninth round: a developer's `git commit` that let go of the
  // index before its hook ran landed under nv's, and was the first commit in HEAD's log).
  // The index is named to Git through the directory as this step holds it open, which goes with
  // the workspace wherever it is moved: Git reads its index again after the pre-commit hook, and
  // under the old path there was none (sixty-fifth round: the workspace moved while a hook ran,
  // Git committed an empty index, which removed every file, and nv published it).
  let held_dir = std::fs::File::open(dir).ok();
  let through = held_dir.as_ref().and_then(|held| through_held(held, dir, own));
  if through.is_some()
    && let Some(held) = &held_dir
  {
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    let fd = held.as_raw_fd();
    // SAFETY: `fcntl` is safe to call between fork and exec; the flag is the child's descriptor's.
    unsafe { commit.pre_exec(move || if libc::fcntl(fd, libc::F_SETFD, 0) == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
  }
  let own_for_git = through.unwrap_or_else(|| own.to_path_buf());
  commit.env("GIT_INDEX_FILE", &own_for_git).env("NV_PUBLISHING", dir).env_remove(STEP_LOCK_FD).args(["commit", "-m", message]);
  // HEAD's log says `commit:` of this commit, which is how it is known for nv's: an action the
  // command was started with (`git pull` running it) would have Git say that instead (a reviewer
  // of the pull request: the commit was made, and nv said none was).
  commit.env_remove("GIT_REFLOG_ACTION");
  // The hooks run in the environment the user gave, not in the one nv gives the Git it runs to
  // look (`git`): a partial clone's hook may fetch what it lacks.
  match std::env::var_os("GIT_NO_LAZY_FETCH") {
    Some(theirs) => commit.env("GIT_NO_LAZY_FETCH", theirs),
    None => commit.env_remove("GIT_NO_LAZY_FETCH"),
  };
  // And with what the user's environment says of pathspecs, which a hook's own Git reads.
  crate::git::with_users_pathspecs(&mut commit);
  if how == "include" {
    commit.args(["--include", "--pathspec-from-file=-", "--pathspec-file-nul"]);
  } else if how == "some" {
    // Each path comes as a pathspec of its own taken literally (`literally`): nothing of nv's is
    // put in the environment the hooks of the commit inherit, where it would change what the
    // Git commands they run do (sixteenth round: `GIT_LITERAL_PATHSPECS` made a hook's `'*.py'`
    // match nothing, and what it refused was committed).
    commit.args(["--only", "--pathspec-from-file=-", "--pathspec-file-nul"]);
  } else {
    commit.stdin(std::process::Stdio::null());
  }
  // Git's hooks are the user's programs: one that does not return is stopped, with Git, after a while.
  let noted = |pid: u32| {
    crate::limits::die_at("step-git-unnoted");
    let _ = crate::write_whole(&meta(dir, STEPS_GIT), format!("{pid}\n"));
  };
  // Looked for again here, under the locks, the moment before Git starts: a merge begun before nv
  // took Git's index fails on it, and leaves `MERGE_HEAD` all the same, which the commit would
  // read and conclude, as a merge with none of the other branch's changes (twenty-fifth round).
  // Git's own commit looks for a merge before it takes the index; so does this.
  if let Some(what) = busy(dir) {
    say(&format!(
      "Git began {what} while nv was publishing: Git's commit would have concluded it, so none was made. Conclude it or abort it with Git; what nv recorded is kept."
    ));
    let_go_of_index(dir);
    return 2;
  }
  // What Git says comes to this step, which shows it on: the command that started the step may be
  // gone (killed with its process group), and Git, writing to nobody, would die of it, after its
  // commit or after a hook's own commit had made it fail, and say neither (twenty-ninth round: the
  // hook's commit was taken for nv's). What Git prints on its output is kept, to be read.
  let (Some((out_to, printed)), Some((err_to, shown))) = (hear(dir, "out", false), hear(dir, "err", true)) else {
    say("cannot make a file in .nv for what Git's commit says");
    let_go_of_index(dir);
    return 2;
  };
  commit.stdout(out_to).stderr(err_to);
  // The index Git is handed, under a second name: Git writes a new file in its place once it has
  // made the commit, and that file, with what hooks did to it after, is the index Git would leave.
  keep_own_before(own);
  let log_from = log_mark(dir);
  crate::limits::interrupt_children_on_signals();
  crate::limits::pause_at("step-gentle");
  // And the Git notes itself, before it begins: a step killed between Git's start and its own
  // note left a Git nobody knew of, and the next command removed the index from under it (it
  // committed the empty index, which removed every file). Until Git begins it shares the step's
  // lock, so the next command, which waits for that lock, finds the note.
  note_own_start(&mut commit, &meta(dir, STEPS_GIT));
  let ran = crate::limits::run_noting(&mut commit, crate::limits::git_commit(), "Git's commit, hooks included", noted);
  let _ = std::fs::remove_file(meta(dir, STEPS_GIT));
  drop(commit);
  let printed = printed.all();
  let (before_summary, summary) = summary_of(&printed);
  {
    use std::io::Write;
    let _ = std::io::stdout().lock().write_all(before_summary);
  }
  let code = match &ran {
    Ok(status) => status.code().unwrap_or(2),
    Err(why) => {
      say(why);
      stopped_gits_locks(dir, own);
      2
    }
  };
  let (_, after) = git_head(dir);
  let made = match &ran {
    // Git made its commit and said which: that one, whatever else HEAD's log has had written since
    // (a developer's commit that landed as this step started, a hook's before or after it).
    Ok(status) if status.success() => {
      made_as_said(dir, log_from, &summary).or_else(|| made_by_commit(dir, before, log_from, code, after.as_deref(), message))
    }
    // Git ended of itself and said it made no commit: then it made none, whatever HEAD's log says
    // (twenty-second round: Git lets go of the index before its hook runs, and a commit of the
    // developer's, a hook's own, or an amend that moved HEAD meanwhile made Git fail to lock HEAD;
    // the first commit in the log was theirs, and nv named it as its own). Unless Git made it and
    // failed after (exit 128, "unable to write new index file"), or a hook made, from the index nv
    // built, the commit nv meant, and Git then found nothing to commit (twenty-ninth round): one
    // commit since, from where nv stood, of nothing but nv's paths as the files are.
    Ok(status) if status.code().is_some() => after
      .as_deref()
      .and_then(|after| made_before_failing(dir, before, log_from, after))
      .filter(|made| changed_what_nv_gave(dir, made))
      .filter(|made| holds_what_the_files_are(dir, made)),
    // Git was stopped (a signal, the time limit) and said nothing.
    _ => made_unsaid(dir, before, log_from, after.as_deref(), message),
  };
  crate::limits::trace_step(&format!("step's git ended {code}, HEAD {after:?}, said {summary:?}, made {made:?}"));
  if let (None, Some(signal)) = (&made, crate::limits::signal_came()) {
    say(&format!("the commit was stopped (signal {signal}) before Git made it"));
  }
  if let Some(made) = made {
    // The commit is nv's, whoever lives to take it in.
    note_published(dir, before, &made);
    // Held until the index is the commit's (a test stops here to commit with Git meanwhile).
    crate::limits::pause_at("publish-step-index-up");
    // The index Git wrote after its commit, and hooks after it, is the index now: as Git leaves it
    // (twenty-ninth round: brought up to the commit alone, Git's index lacked what a post-commit
    // hook staged and committed, and had what an amend after it had left out). Git stopped after
    // the branch moved and before it wrote that file (a hook past the time limit) leaves the one
    // from before the paths went in, which is not taken (seventeenth round: renamed into place, it
    // took the commit back at the user's next `git commit`).
    let written = how != "these" && own_written(own);
    crate::limits::trace_step(&format!("written {written}, own there {}", own.exists()));
    if written && how == "some" {
      staged_by_hooks_only_in_the_commit(dir, own, before, &made, after.as_deref() == Some(made.as_str()));
    }
    if written && only_what_git_has(dir, own, &made) && std::fs::rename(own, dir.join(".git").join("index")).is_ok() {
      crate::limits::die_at("publish-step-index-written");
      let _ = std::fs::remove_file(meta(dir, "git-publishing"));
      let_go_of_index(dir);
    } else {
      // This step made the commit (Git committed on the commit it was told of): it is nv's,
      // whatever a hook did to its message, and wherever a hook moved HEAD after it. The index is brought up to it before Git's lock
      // is let go of: a `git commit` between the two committed the index from before nv's commit,
      // undoing it (round 19).
      let up = bring_index_up(dir, Some(&made), true);
      crate::limits::trace_step(&format!("step brought the index up: {up:?}"));
      let_go_of_index(dir);
      let _ = std::fs::remove_file(own);
      // Git is gone, by now: what it locked of nv's index is nobody's.
      let mut lock = own.as_os_str().to_owned();
      lock.push(".lock");
      let _ = std::fs::remove_file(&lock);
    }
  } else {
    let_go_of_index(dir);
  }
  let _ = std::fs::remove_file(own_before(own));
  // What Git and its hooks said on Git's errors is shown to its end, once nothing of Git's is
  // held; what a process a hook left running says after that is its own.
  shown.all();
  code
}

/// Whether the index the commit was made from, as Git left it, names nothing the repository lacks,
/// and so may be Git's index: once what a hook staged in it after the commit, of objects that are
/// not here, is taken back to what the commit has. A hook runs with that index as its
/// `GIT_INDEX_FILE`, and one that went on to stage a file in another repository (`cd ../mirror &&
/// git add m`) put the other's object in it (thirtieth round: installed, Git's index named a blob
/// the repository did not have, `git fsck` said so, and the next `git commit` failed). What a hook
/// staged that the repository has is kept, as after Git's own commit.
///
/// Where the index's own record of its trees says it is the commit's tree, nothing else is asked:
/// that is a commit with no hook that staged anything, read from two files. Otherwise Git is asked
/// what differs from the commit, and whether it has each object that does.
fn only_what_git_has(dir: &Path, own: &Path, made: &str) -> bool {
  if let (Ok(index), Some(tree)) =
    (gix_index::File::at(own, gix_index::hash::Kind::Sha1, true, Default::default()), crate::git::loose_commit_tree(dir, made))
    && index.tree().is_some_and(|root| root.num_entries.is_some() && unhex(&tree).is_some_and(|tree| tree == root.id.as_slice()))
  {
    return true;
  }
  let differ = git(dir)
    .env("GIT_INDEX_FILE", own)
    .args(["diff-index", "--cached", "--no-renames", "--no-abbrev", "-z", made])
    .stderr(std::process::Stdio::null())
    .output();
  let Some(differ) = differ.ok().filter(|out| out.status.success()) else { return false };
  // `:<mode> <mode> <id> <id> <status>` and the path, each ended by a NUL.
  let mut fields = differ.stdout.split(|&b| b == 0);
  let mut staged: Vec<(Vec<u8>, String)> = Vec::new();
  while let (Some(head), Some(path)) = (fields.next(), fields.next()) {
    let words: Vec<&[u8]> = head.split(|&b| b == b' ').collect();
    let [_, mode, _, id, _] = words[..] else { return false };
    let id = String::from_utf8_lossy(id).into_owned();
    // A removal names nothing; a submodule's commit is the submodule's to have.
    if mode == b"000000" || mode == b"160000" || id.bytes().all(|b| b == b'0') {
      continue;
    }
    staged.push((path.to_vec(), id));
  }
  if staged.is_empty() {
    return true;
  }
  let Ok(mut child) = git(dir)
    .args(["cat-file", "--batch-check=%(objectname)"])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::null())
    .spawn()
  else {
    return false;
  };
  let asked: Vec<u8> = staged.iter().flat_map(|(_, id)| id.bytes().chain(*b"\n")).collect();
  if feed(&mut child, &asked).is_err() {
    return false;
  }
  let Some(out) = child.wait_with_output().ok().filter(|out| out.status.success()) else { return false };
  // Each answer is the id, or `<id> missing`, in the order asked.
  let answers: Vec<&[u8]> = out.stdout.split(|&b| b == b'\n').filter(|line| !line.is_empty()).collect();
  if answers.len() != staged.len() {
    return false;
  }
  let lacking: Vec<&Vec<u8>> =
    staged.iter().zip(&answers).filter(|((_, id), answer)| **answer != id.as_bytes()).map(|((path, _), _)| path).collect();
  if lacking.is_empty() {
    return true;
  }
  crate::limits::trace_step(&format!("own names {} objects Git lacks", lacking.len()));
  let listed: Vec<u8> = lacking.iter().flat_map(|path| path.iter().copied().chain([0])).collect();
  let Ok(mut child) = git(dir)
    .env("GIT_INDEX_FILE", own)
    .args(["reset", "-q", made, "--pathspec-from-file=-", "--pathspec-file-nul"])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
  else {
    return false;
  };
  feed(&mut child, &literally(&listed)).is_ok() && child.wait().is_ok_and(|status| status.success())
}

/// Where Git committed some paths only (`commit --only`), a pre-commit hook's `git add` went into
/// the index Git made for the commit alone, and not into the one that is the index after it: as
/// Git alone leaves it, the user's next commit would take what the hook added back out (tenth
/// round). The paths the commit changed besides those nv gave it, where the index after it still
/// has what the commit Git was on had, are brought up to the commit, in `own`; and so are nv's own
/// paths where a hook changed what was committed of them, while the commit is still HEAD.
fn staged_by_hooks_only_in_the_commit(dir: &Path, own: &Path, before: &str, made: &str, still_head: bool) {
  let Ok(bytes) = std::fs::read(meta(dir, "git-publishing")) else { return };
  let noted: Vec<&[u8]> =
    bytes.splitn(2, |&b| b == b'\n').nth(1).unwrap_or_default().split(|&b| b == 0).filter(|p| !p.is_empty()).collect();
  let Ok(changed) =
    looking(git(dir)).args(["diff-tree", "--root", "--no-commit-id", "--no-renames", "--name-only", "-r", "-z", made]).output()
  else {
    return;
  };
  let os = |path: &[u8]| <std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(path.to_vec());
  let others: Vec<std::ffi::OsString> =
    changed.stdout.split(|&b| b == 0).filter(|path| !path.is_empty() && !noted.contains(path)).map(os).collect();
  // nv's own paths: Git's commit of some paths puts them in the index as the files are before the
  // hooks run, and commits what the hooks staged of them in an index of its own. One that differs
  // from the commit is one a hook changed and added again: the index takes the commit's, as after
  // a `git commit` the person ran (forty-first round: it kept them as they were before the hook,
  // and the next commit made with no hook took the hook's changes back out).
  // Only while the commit is still where HEAD is: a post-commit hook that amended it made the
  // commit from the index as Git left it, and that index is the one Git leaves (twenty-ninth round).
  let mut up = Vec::new();
  let noted: Vec<std::ffi::OsString> = if still_head { noted.iter().map(|path| os(path)).collect() } else { Vec::new() };
  for some in noted.chunks(256) {
    let Ok(differ) = looking(git(dir))
      .env("GIT_INDEX_FILE", own)
      .env("GIT_LITERAL_PATHSPECS", "1")
      .args(["diff-index", "--cached", "--name-only", "-z", made, "--"])
      .args(some)
      .output()
    else {
      return;
    };
    up.extend(differ.stdout.split(|&b| b == 0).filter(|path| !path.is_empty()).map(os));
  }
  // The empty tree, where there was no commit.
  let was = if before == "-" { "4b825dc642cb6eb9a060e54bf8d69288fbee4904" } else { before };
  for some in others.chunks(256) {
    let Ok(differ) = looking(git(dir))
      .env("GIT_INDEX_FILE", own)
      .env("GIT_LITERAL_PATHSPECS", "1")
      .args(["diff-index", "--cached", "--name-only", "-z", was, "--"])
      .args(some)
      .output()
    else {
      return;
    };
    let differ: Vec<&[u8]> = differ.stdout.split(|&b| b == 0).filter(|path| !path.is_empty()).collect();
    up.extend(some.iter().filter(|path| !differ.contains(&path.as_encoded_bytes())).cloned());
  }
  if up.is_empty() {
    return;
  }
  let listed: Vec<u8> = up.iter().flat_map(|path| path.as_encoded_bytes().iter().copied().chain([0])).collect();
  if let Ok(mut child) = git(dir)
    .env("GIT_INDEX_FILE", own)
    .args(["reset", "-q", made, "--pathspec-from-file=-", "--pathspec-file-nul"])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null())
    .spawn()
  {
    let _ = feed(&mut child, &literally(&listed));
    let _ = child.wait();
  }
}

/// Say something on the step's errors, which may go nowhere now: the command that started the step
/// may be gone, and the step goes on all the same.
fn say(what: &str) {
  use std::io::Write;
  let _ = writeln!(std::io::stderr().lock(), "{what}");
}

/// What Git says, to a file with no name in `.nv` that is read as it grows, by a thread of its
/// own: shown on this process's errors as it comes, or kept. Not a pipe: a process a hook leaves
/// running holds what it was given, and the end of a pipe came with the end of that process, which
/// the step waited for (thirtieth round: 5 s on every commit, where `git commit` returns at once).
/// A file ends nothing and is waited for by nobody, and Git, writing to it, never dies of a reader
/// gone.
struct Hearing {
  kept: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
  stop: std::sync::mpsc::Sender<()>,
  reading: std::thread::JoinHandle<()>,
}

/// The file Git is to write to, and the hearing of it. Made under a name `clear_index_copies`
/// knows, should the step be killed before the name is taken away.
fn hear(dir: &Path, which: &str, show: bool) -> Option<(std::fs::File, Hearing)> {
  let path = meta(dir, &format!("git-index-publishing-said.{}.{which}", std::process::id()));
  let _ = std::fs::remove_file(&path);
  let to = std::fs::File::options().append(true).create_new(true).open(&path);
  // Read through a file of its own, whose place in the file is not the writers'.
  let from = std::fs::File::open(&path);
  let _ = std::fs::remove_file(&path);
  let (to, mut from) = (to.ok()?, from.ok()?);
  let kept = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
  let keeping = kept.clone();
  let (stop, stopped) = std::sync::mpsc::channel::<()>();
  let reading = std::thread::spawn(move || {
    use std::io::{Read, Write};
    let mut chunk = [0u8; 8192];
    let mut at = 0u64;
    // What the file has now, and no more: a process that writes without end does not keep this
    // reading.
    let mut read_on = || {
      let end = from.metadata().map(|meta| meta.len()).unwrap_or(0);
      while at < end {
        let want = chunk.len().min(usize::try_from(end - at).unwrap_or(chunk.len()));
        match from.read(&mut chunk[..want]) {
          Ok(0) => break,
          Ok(read) => {
            at += read as u64;
            if show {
              let _ = std::io::stderr().lock().write_all(&chunk[..read]);
            } else {
              keeping.lock().unwrap_or_else(|e| e.into_inner()).extend_from_slice(&chunk[..read]);
            }
          }
          Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
          Err(_) => break,
        }
      }
    };
    loop {
      read_on();
      if !matches!(stopped.recv_timeout(std::time::Duration::from_millis(20)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
        return read_on();
      }
    }
  });
  Some((to, Hearing { kept, stop, reading }))
}

impl Hearing {
  /// Everything written so far: all Git said, once Git has ended. What a process a hook left
  /// running says after is not waited for.
  fn all(self) -> Vec<u8> {
    let _ = self.stop.send(());
    let _ = self.reading.join();
    std::mem::take(&mut *self.kept.lock().unwrap_or_else(|e| e.into_inner()))
  }
}

/// What Git printed before the summary it prints last of a commit it made (`[<branch> <id>]
/// <subject>`, and the lines under it), and the words of that summary that may be the id, as
/// short as Git makes it: unique, when it was printed, among the objects there were.
fn summary_of(printed: &[u8]) -> (&[u8], Vec<String>) {
  let mut starts = std::iter::once(0).chain(printed.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(at, _)| at + 1));
  let Some(at) = starts.rfind(|&at| printed.get(at) == Some(&b'[')) else { return (printed, Vec::new()) };
  let line = printed[at..].split(|&b| b == b'\n').next().unwrap_or_default();
  let words = String::from_utf8_lossy(line)
    .split(' ')
    .filter_map(|word| word.strip_suffix(']'))
    .filter(|id| (4..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    .map(str::to_string)
    .collect();
  (&printed[..at], words)
}

/// The commit Git said it made, by the start of its id: the first commit HEAD's log has had
/// written since `from` with that start (one written before it was there when Git printed it, so
/// does not have it), or, where the log does not have it, the one Git finds by it.
fn made_as_said(dir: &Path, from: LogMark, said: &[String]) -> Option<String> {
  if said.is_empty() {
    return None;
  }
  if let Some(new) = logged_since(dir, from)
    && let Some((made, _)) = commits_in(&new).into_iter().find(|(made, _)| said.iter().any(|id| made.starts_with(id.as_str())))
  {
    return Some(made);
  }
  said.iter().find_map(|id| {
    let out = looking(git(dir)).args(["rev-parse", "--verify", "-q", &format!("{id}^{{commit}}")]).output().ok()?;
    let made = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && made.starts_with(id.as_str())).then_some(made)
  })
}

/// nv's commit among those HEAD's log has had written since `from`, where Git did not live to say
/// which it made (stopped by a signal, or at the time limit; or this step itself killed): the first
/// under nv's subject, or of nothing but nv's paths as the files are (the commit nv meant, whoever
/// made it). A hook's own commit of something else, and a developer's that landed meanwhile, are
/// not nv's (twenty-ninth round: the first commit in the log was taken for nv's, and Git's index
/// brought up to it for nv's paths, which dropped what the user had staged of them). Where the log
/// is not the file it was, as `made_by_commit` finds it.
fn made_unsaid(dir: &Path, before: &str, from: LogMark, after: Option<&str>, message: &str) -> Option<String> {
  let Some(new) = logged_since(dir, from) else { return made_by_commit(dir, before, from, 0, after, message) };
  let subject = message.trim().lines().next().unwrap_or_default().trim();
  commits_in(&new)
    .into_iter()
    .find(|(made, said)| said.trim() == subject || (changed_what_nv_gave(dir, made) && holds_what_the_files_are(dir, made)))
    .map(|(made, _)| made)
    .filter(|made| on_heads_line(dir, made, after))
}

/// Whether HEAD is at `made` or stands on it. Git writes HEAD's log before it moves the branch:
/// killed between, the log names a commit no ref does (ninety-fourth round: taken for made, Git's
/// index was brought up to it with HEAD still where it was, and the user's next `git commit` took
/// in what nv had recorded and nobody had staged).
fn on_heads_line(dir: &Path, made: &str, after: Option<&str>) -> bool {
  let Some(after) = after else { return false };
  if after == made {
    return true;
  }
  looking(git(dir)).args(["merge-base", "--is-ancestor", made, after]).output().is_ok_and(|out| out.status.success())
}

/// Where the step keeps the index it hands Git, as it was then: a second name of the same file, or
/// an empty file where there was none.
fn own_before(own: &Path) -> PathBuf {
  let mut before = own.as_os_str().to_owned();
  before.push(".before");
  PathBuf::from(before)
}

fn keep_own_before(own: &Path) {
  let before = own_before(own);
  let _ = std::fs::remove_file(&before);
  if !own.exists() {
    let _ = std::fs::write(&before, b"");
  } else {
    let _ = std::fs::hard_link(own, &before);
  }
}

/// Whether Git wrote the index it was handed anew, as it does once it has made the commit (and a
/// hook after it, which stages), and nothing is writing it now. Not known, it was not.
fn own_written(own: &Path) -> bool {
  use std::os::unix::fs::MetadataExt;
  let mut lock = own.as_os_str().to_owned();
  lock.push(".lock");
  if Path::new(&lock).exists() {
    return false;
  }
  let (Ok(now), Ok(was)) = (std::fs::symlink_metadata(own), std::fs::symlink_metadata(own_before(own))) else { return false };
  now.is_file() && (now.dev(), now.ino()) != (was.dev(), was.ino())
}

/// The commit a Git that failed made all the same: Git moves HEAD and then writes the index, and
/// one that cannot write it says so and exits 128 with the commit made (a reviewer of the pull
/// request: nv said none was, and left Git's index from before it); or the commit a hook made
/// before Git found nothing left to commit. Only the one entry that can be nothing but that:
/// written since the mark, a `commit:` from the commit the step was started on to where HEAD is
/// now. Whether it is nv's is for its paths to say (`changed_what_nv_gave`, `holds_what_the_files_are`).
fn made_before_failing(dir: &Path, before: &str, from: LogMark, after: &str) -> Option<String> {
  let new = logged_since(dir, from)?;
  let old = if before == "-" { "0".repeat(after.len()) } else { before.to_string() };
  let mut entries = new.split(|&b| b == b'\n').filter(|line| !line.is_empty());
  let line = String::from_utf8_lossy(entries.next()?).into_owned();
  if entries.next().is_some() {
    return None;
  }
  let (ids, said) = line.split_once('\t')?;
  let mut ids = ids.splitn(3, ' ');
  let (Some(was), Some(made)) = (ids.next(), ids.next()) else { return None };
  said.strip_prefix("commit: ").or_else(|| said.strip_prefix("commit (initial): "))?;
  (was == old && made == after).then(|| made.to_string())
}

/// Whether `made` changed some of the paths the publishing note says nv gave Git, and nothing else.
/// A commit Git made and then failed after did; a hook's own commit under the same subject, made
/// on a second index, need not have (a reviewer of the pull request: an empty one was taken for
/// nv's, and Git's index brought up to it; then one with nv's path as the file is and a path of
/// the hook's besides, and Git's index was brought up to the hook's path too). A hook's commit of
/// nothing but nv's paths, as the files are, is the commit nv meant, whoever made it.
fn changed_what_nv_gave(dir: &Path, made: &str) -> bool {
  let Ok(bytes) = std::fs::read(meta(dir, "git-publishing")) else { return true };
  let noted: Vec<&[u8]> =
    bytes.splitn(2, |&b| b == b'\n').nth(1).unwrap_or_default().split(|&b| b == 0).filter(|p| !p.is_empty()).collect();
  if noted.is_empty() {
    return true;
  }
  let Ok(changed) =
    looking(git(dir)).args(["diff-tree", "--root", "--no-commit-id", "--no-renames", "--name-only", "-r", "-z", made]).output()
  else {
    return false;
  };
  let changed: Vec<&[u8]> = changed.stdout.split(|&b| b == 0).filter(|path| !path.is_empty()).collect();
  changed.iter().any(|path| noted.contains(path)) && changed.iter().all(|path| noted.contains(path))
}

/// Whether `made` has, at each path the publishing note says nv gave Git, what the file there is
/// now: a commit Git made from those files and then failed after does; a hook's own commit under
/// the same subject that made Git fail (HEAD moved under it, exit 128 as for an index Git could
/// not write) has bytes of its own (a reviewer of the pull request).
fn holds_what_the_files_are(dir: &Path, made: &str) -> bool {
  let Ok(bytes) = std::fs::read(meta(dir, "git-publishing")) else { return true };
  let noted: Vec<&[u8]> =
    bytes.splitn(2, |&b| b == b'\n').nth(1).unwrap_or_default().split(|&b| b == 0).filter(|p| !p.is_empty()).collect();
  // A name the two Git commands below cannot be given one to a line: nothing more is known.
  if noted.is_empty() || noted.iter().any(|path| path.contains(&b'\n')) {
    return true;
  }
  let mut asked = Vec::new();
  for path in &noted {
    asked.extend_from_slice(made.as_bytes());
    asked.push(b':');
    asked.extend_from_slice(path);
    asked.push(b'\n');
  }
  let mut check = looking(git(dir));
  check.args(["cat-file", "--batch-check=%(objectname)"]);
  let Some(committed) = reply_of(check, asked) else { return false };
  let committed: Vec<Option<&[u8]>> =
    committed.split(|&b| b == b'\n').take(noted.len()).map(|line| (!line.ends_with(b" missing")).then_some(line)).collect();
  if committed.len() != noted.len() {
    return false;
  }
  // What each file is now, as Git would store it: a file through Git's filters for its path, a
  // link as what it points to, anything else nothing.
  let mut on_disk: Vec<Option<Vec<u8>>> = vec![None; noted.len()];
  let mut files = (Vec::new(), Vec::new());
  for (at, path) in noted.iter().enumerate() {
    let Ok(meta) = std::fs::symlink_metadata(dir.join(workspace::to_path(path))) else { continue };
    if meta.is_file() {
      files.0.push(at);
      files.1.extend_from_slice(path);
      files.1.push(b'\n');
    } else if meta.is_symlink() {
      let Ok(target) = std::fs::read_link(dir.join(workspace::to_path(path))) else { return false };
      let mut hash = looking(git(dir));
      hash.args(["hash-object", "--no-filters", "--stdin"]);
      let Some(id) = reply_of(hash, target.into_os_string().into_encoded_bytes()) else { return false };
      on_disk[at] = Some(id.trim_ascii_end().to_vec());
    }
  }
  if !files.0.is_empty() {
    let mut hash = looking(git(dir));
    hash.args(["hash-object", "--stdin-paths"]);
    let Some(ids) = reply_of(hash, files.1) else { return false };
    let ids: Vec<&[u8]> = ids.split(|&b| b == b'\n').filter(|id| !id.is_empty()).collect();
    if ids.len() != files.0.len() {
      return false;
    }
    for (at, id) in files.0.into_iter().zip(ids) {
      on_disk[at] = Some(id.to_vec());
    }
  }
  committed.iter().zip(&on_disk).all(|(there, here)| *there == here.as_deref())
}

/// What a Git command that reads its input says, given all of `input`; nothing where it failed.
fn reply_of(mut command: std::process::Command, input: Vec<u8>) -> Option<Vec<u8>> {
  use std::io::Write;
  use std::process::Stdio;
  let mut child = command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
  let mut stdin = child.stdin.take()?;
  // SAFETY: the disposition of SIGPIPE is put back as it was once the writer is done.
  let was = unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
  // Written while the answer is read: a long one would fill the pipe the other way.
  let writer = std::thread::spawn(move || {
    let _ = stdin.write_all(&input);
  });
  let out = child.wait_with_output();
  let _ = writer.join();
  // SAFETY: as above.
  unsafe { libc::signal(libc::SIGPIPE, was) };
  out.ok().filter(|out| out.status.success()).map(|out| out.stdout)
}

/// What HEAD's log has had written since `from`, while it is still the file it was then.
fn logged_since(dir: &Path, from: LogMark) -> Option<Vec<u8>> {
  use std::io::{Read, Seek};
  use std::os::unix::fs::MetadataExt;
  let mut log = std::fs::File::open(dir.join(".git").join("logs").join("HEAD")).ok()?;
  let meta = log.metadata().ok()?;
  if from.file.is_some_and(|file| file != meta.ino()) || meta.len() < from.len {
    return None;
  }
  // Only what was written since: HEAD's log of a long-lived repository is long.
  let mut new = Vec::new();
  log.seek(std::io::SeekFrom::Start(from.len)).and_then(|_| log.read_to_end(&mut new)).ok()?;
  Some(new)
}

/// The commits of these lines of HEAD's log, each with its subject: a commit, or the first; never
/// an amend, a merge or a cherry-pick of a hook's (`commit (amend)`, `commit (merge)`).
fn commits_in(new: &[u8]) -> Vec<(String, String)> {
  let mut found = Vec::new();
  for line in new.split(|&b| b == b'\n') {
    let Some(tab) = line.iter().position(|&b| b == b'\t') else { continue };
    let (ids, said) = (&line[..tab], &line[tab + 1..]);
    let mut ids = ids.splitn(3, |&b| b == b' ');
    let (Some(_), Some(made)) = (ids.next(), ids.next()) else { continue };
    if let Some(subject) = said.strip_prefix(b"commit:").or_else(|| said.strip_prefix(b"commit (initial):")) {
      found.push((String::from_utf8_lossy(made).into_owned(), String::from_utf8_lossy(subject).trim().to_string()));
    }
  }
  found
}

/// The first commit of these lines of HEAD's log.
fn first_commit_in(new: &[u8]) -> Option<String> {
  commits_in(new).into_iter().next().map(|(made, _)| made)
}

/// How long HEAD's log is, and which file it is: the mark from which `made_by_commit` reads.
#[derive(Clone, Copy)]
struct LogMark {
  len: u64,
  file: Option<u64>,
}

fn log_mark(dir: &Path) -> LogMark {
  use std::os::unix::fs::MetadataExt;
  let meta = std::fs::metadata(dir.join(".git").join("logs").join("HEAD")).ok();
  LogMark { len: meta.as_ref().map_or(0, |meta| meta.len()), file: meta.map(|meta| meta.ino()) }
}

/// The commit Git's commit made, if it made one: as HEAD's log has it, the first commit written
/// since the log was `from` long, which, while nv holds Git's index lock, no `git commit` but the
/// step's can have written. Not merely where HEAD is now (twentieth round): a hook that moved HEAD
/// before the commit landed made Git refuse it, and one that moved it after left HEAD on somebody
/// else's commit, and each was taken for nv's; HEAD reset under the commit (`git reset --soft`
/// takes no lock) put it on another parent, and it was taken for none.
///
/// Where Git keeps no log of HEAD, or the log is no longer the file it was (Git expires old
/// entries by writing it anew, in the background after a commit or a `gc`, and the commit's own
/// entry may go with them), a commit a few down HEAD's first parents and not at or below
/// `before` (`-` for none): one whose message begins with `message` (a hook that committed after
/// it, HEAD reset under it, a Git killed after it moved the branch), or HEAD made on `before` by
/// a Git that said it committed (a hook that changed the message).
fn made_by_commit(dir: &Path, before: &str, from: LogMark, code: i32, after: Option<&str>, message: &str) -> Option<String> {
  match logged_since(dir, from) {
    Some(new) => return first_commit_in(&new),
    None if dir.join(".git").join("logs").join("HEAD").exists() => {
      crate::limits::trace_step("HEAD's log was written anew under the commit");
    }
    None => {}
  }
  let after = after.filter(|after| *after != before)?;
  let mut log = looking(git(dir));
  log.args(["log", "--first-parent", "-n", "8", "--format=%H%x00%P%x00%B%x1e", after]);
  if before != "-" {
    log.arg(format!("^{before}"));
  }
  let out = log.output().ok()?;
  let text = String::from_utf8_lossy(&out.stdout);
  for (n, record) in text.split('\x1e').map(|r| r.trim_start_matches('\n')).filter(|r| !r.is_empty()).enumerate() {
    let mut fields = record.splitn(3, '\0');
    let (Some(id), Some(parents), Some(said)) = (fields.next(), fields.next(), fields.next()) else { continue };
    let parent = parents.split(' ').next().unwrap_or_default();
    let on_before = parent == before || (before == "-" && parent.is_empty());
    if said.trim().starts_with(message.trim()) || (n == 0 && code == 0 && on_before) {
      return Some(id.to_string());
    }
  }
  None
}

/// What a Git stopped part-way leaves: the lock on the index nv built for it, and the index of
/// `commit --only`, named after its process. Only a lock whose process is gone is removed.
fn stopped_gits_locks(dir: &Path, own: &Path) {
  let mut lock = own.as_os_str().to_owned();
  lock.push(".lock");
  let _ = std::fs::remove_file(lock);
  for entry in std::fs::read_dir(dir.join(".git")).into_iter().flatten().flatten() {
    let name = entry.file_name();
    let Some(pid) = name.to_str().and_then(|n| n.strip_prefix("next-index-")?.strip_suffix(".lock")?.parse::<i32>().ok()) else {
      continue;
    };
    // SAFETY: signal 0 sends nothing; it asks whether the process is there.
    let gone = unsafe { libc::kill(pid, 0) } == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    if gone {
      let _ = std::fs::remove_file(entry.path());
    }
  }
}

/// Where the step of a publishing notes the commit it made, as `<commit it was made on> <commit>`
/// (`-` for none): a command killed before it took the commit in leaves it for the next one,
/// which takes it in as a commit of this workspace's own, not as a move Git made on its own
/// (sixteenth round: taken for Git's, it put every state recorded before it out of reach of
/// `nv restore`). Removed by whoever takes the commit in.
const PUBLISHED: &str = "git-published";

/// Where a follow notes the commit of Git's it is taking in, until the point says the two agree
/// there: a command killed in between leaves nv on Git's commit, which is no move of nv's own.
const FOLLOWING: &str = "git-following";

/// Where a restore notes the files it wrote while Git moved (a commit, an amend, `commit -a`
/// made after the restore's last look at Git, before its last file was in place), one path in
/// hex to a line: the follow that takes Git's move in puts back those Git's move changed, as it
/// has them. Removed once the two agree.
const RESTORED: &str = "git-restored-over";
const WENT_BACK: &str = "git-went-back-over";
/// What a restore that went back wrote, noted before it brings Git along whether or not Git has
/// moved by then: made `WENT_BACK` where bringing Git along finds that Git moved in the window, and
/// removed otherwise (ninety-second round: an amend or a squash of Git's made after the restore's
/// last look and before the lock left nothing for the follow, which took the files written for
/// the user's change). A restore cut short before then leaves it pending, and it is not taken:
/// a commit of Git's after the kill was made of what the restore had written.
const WENT_BACK_PENDING: &str = "git-went-back-pending";

/// Make good what a restore left pending, where bringing Git along found that Git moved.
fn moved_in_window(root: &Path) {
  let pending = meta(root, WENT_BACK_PENDING);
  if pending.exists() {
    let _ = std::fs::rename(&pending, meta(root, WENT_BACK));
  }
}

/// Note, before the restore says it is done, the files it wrote while Git moved (sixty-eighth
/// round: the restore took Git's commit in and left its own files over the commit's, and the next
/// `nv commit` published a revert of the user's commit that nobody asked for).
/// What a restore wrote while Git moved. `back` where it went back over commits (`before-sync`,
/// `pushed`): what it wrote is then a revert of what Git's commit may stand on.
/// Each path with the content it was written with (none where it was removed), so that a file a
/// writer wrote over since is told from one still as the restore wrote it (seventy-second round:
/// kept while Git's merge stayed stopped, the note put back a writer's later edit).
/// And, where Git had moved by the time the file was written, the commit Git was at then.
/// And what Git's index had staged at the path just before it was written, where Git's index had
/// changed since the restore began: a commit Git made of that index after the write took nothing
/// of the file in from nv.
pub(crate) fn note_restored_over(root: &Path, paths: &[(Vec<u8>, Option<Id>, GitBefore)], back: bool, pending: bool) -> Result<()> {
  let text: String = paths
    .iter()
    .map(|(path, id, (git, staged))| {
      let id = id.as_ref().map_or("-".to_string(), |id| hex(id));
      let git = git.as_deref().unwrap_or("-");
      match staged {
        Some(entry) => format!("{} {id} {git} {:o}:{}\n", hex(path), entry.mode, hex(&entry.id)),
        None if git != "-" => format!("{} {id} {git}\n", hex(path)),
        None => format!("{} {id}\n", hex(path)),
      }
    })
    .collect();
  if pending {
    return crate::write_durable(&meta(root, WENT_BACK_PENDING), text);
  }
  let _ = std::fs::remove_file(meta(root, WENT_BACK_PENDING));
  crate::write_durable(&meta(root, if back { WENT_BACK } else { RESTORED }), text)
}

/// What a note says was written at each path: `Some(content)` (`None` for a removal), or nothing
/// said, in a note of an older nv.
type Noted = std::collections::HashMap<Vec<u8>, Option<Option<Id>>>;

fn noted_writes(root: &Path, name: &str) -> Option<Noted> {
  let text = std::fs::read_to_string(meta(root, name)).ok()?;
  Some(
    text
      .lines()
      .filter_map(|line| {
        let mut fields = line.split(' ');
        let path = unhex(fields.next()?)?;
        let wrote = match fields.next() {
          None => None,
          Some("-") => Some(None),
          Some(id) => Some(Some(unhex(id).and_then(|b| Id::try_from(b).ok())?)),
        };
        Some((path, wrote))
      })
      .collect(),
  )
}

/// Where Git stood just before a restore wrote a path: the commit Git had moved to by then, and
/// what Git's index had staged there, where its index had changed since the restore began.
pub(crate) type GitBefore = (Option<String>, Option<Entry>);

/// Of what a note names, where Git stood just before each path was written: a commit that holds
/// the path as it was written, or an index that had it staged so, had it before nv wrote it, and a
/// commit of Git's with it took nothing in.
fn noted_git_before(root: &Path, name: &str) -> std::collections::HashMap<Vec<u8>, (Option<crate::store::GitOid>, Option<Entry>)> {
  let Ok(text) = std::fs::read_to_string(meta(root, name)) else { return Default::default() };
  text
    .lines()
    .filter_map(|line| {
      let mut fields = line.split(' ');
      let path = unhex(fields.next()?)?;
      let _wrote = fields.next()?;
      let oid = fields.next().and_then(unhex).and_then(|bytes| crate::store::GitOid::try_from(bytes).ok());
      let staged = fields.next().and_then(|field| {
        let (mode, id) = field.split_once(':')?;
        Some(Entry { mode: u32::from_str_radix(mode, 8).ok()?, id: unhex(id).and_then(|bytes| Id::try_from(bytes).ok())? })
      });
      (oid.is_some() || staged.is_some()).then_some((path, (oid, staged)))
    })
    .collect()
}

/// Of what a note names, the paths whose files hold what the note says was written: not one a
/// writer wrote over since, recorded or not (seventy-second round). A file is read, not taken
/// for what nv's head or index has: the noted paths are few.
fn still_as_noted(root: &Path, name: &str) -> Option<std::collections::HashSet<Vec<u8>>> {
  let noted = noted_writes(root, name)?;
  let mut kept = std::collections::HashSet::new();
  for (path, wrote) in noted {
    // What the file holds now is the word: a follow between may have moved nv's head to a commit
    // of Git's that does not have it (seventy-second round: the first step of a series moved
    // HEAD, and the restore's file, still as written, was no longer the head's).
    if let Some(wrote) = wrote {
      let now = match workspace::content_at(root, &path) {
        Ok(Some((_, bytes))) => Some(crate::store::object_id(crate::store::Kind::Blob, &bytes)),
        Ok(None) => None,
        Err(_) => continue,
      };
      if now != wrote {
        continue;
      }
    }
    kept.insert(path);
  }
  Some(kept)
}

/// Whether the commit of Git's noted as where Git was before nv wrote `path` held it as nv wrote it.
fn had_before(
  store: &mut Store,
  before: &std::collections::HashMap<Vec<u8>, (Option<crate::store::GitOid>, Option<Entry>)>,
  path: &[u8],
  wrote: Option<crate::manifest::Entry>,
) -> Result<bool> {
  let Some((oid, staged)) = before.get(path) else { return Ok(false) };
  if staged.is_some() && *staged == wrote {
    return Ok(true);
  }
  let Some(oid) = oid else { return Ok(false) };
  let Some(id) = store.of_git(oid) else { return Ok(false) };
  let at = crate::commit::root_of(store, &id)?;
  Ok(at.map_or(Ok(None), |at| crate::manifest::lookup(store, at, path))? == wrote)
}

fn note_published(root: &Path, before: &str, after: &str) {
  let _ = crate::write_whole(&meta(root, PUBLISHED), format!("{before} {after}\n"));
}

/// The commit a publishing made, as noted, whatever it was made on.
fn noted_published(root: &Path) -> Option<String> {
  let text = std::fs::read_to_string(meta(root, PUBLISHED)).ok()?;
  text.trim().split_once(' ').map(|(_, after)| after.to_string())
}

/// The commit a publishing made, as noted, if it was made on `on` (where nv and Git last agreed).
fn published_on(root: &Path, on: Option<&str>) -> Option<String> {
  let text = std::fs::read_to_string(meta(root, PUBLISHED)).ok()?;
  let (before, after) = text.trim().split_once(' ')?;
  (before == on.unwrap_or("-")).then(|| after.to_string())
}

/// Bring Git's index up to a commit that nv published and did not live to bring it up to: for the
/// paths that were being committed, the index gets what the commit has. Nothing to do when no
/// publishing was cut short, or when no commit came of the one that was.
fn repair(root: &Path) -> Result<()> {
  bring_index_up(root, None, false)
}

/// A publishing killed holding Git's index lock left it: nobody has written Git's index since the
/// note was written, and the step's commit is among those HEAD's log has after the mark the note
/// keeps. Not merely the first of them: a plain `git commit` lets go of the index before its hook
/// runs, and one of the developer's may land first, as may a hook's own before Git's (twenty-ninth
/// round). The first under nv's subject (a hook may have changed its paths whole: a reviewer of the
/// pull request saw one that took nv's path out of the commit and put its own in taken for the
/// user's, and Git's index left from before it), or of nothing but nv's paths as the files are
/// (`made_unsaid`). The index Git wrote after the commit, where it did, takes the place of Git's,
/// with what hooks staged after the commit. Run before the lock is let go of, as the one who now
/// holds it.
fn repair_under_left_lock(root: &Path) -> Result<()> {
  if !std::fs::read(root.join(".git").join("index.lock")).is_ok_and(|said| held_by_nv(&said)) {
    return Ok(());
  }
  // Where HEAD's log stood when the note was written (a note of an older nv has none).
  let Some(PublishingNote { before, how, message, mark: Some(mark), own }) = PublishingNote::read(root) else { return Ok(()) };
  let (before, how) = (before.as_str(), how.as_str());
  let Some(made) = made_unsaid(root, before, mark, git_head(root).1.as_deref(), &message) else { return Ok(()) };
  // The index nv built for Git, by its name in `.nv` (a note of an older nv has none).
  let own = own.map(|name| meta(root, &name));
  if let Some(own) = own
    && how != "these"
    && own_written(&own)
    && {
      if how == "some" {
        staged_by_hooks_only_in_the_commit(root, &own, before, &made, git_head(root).1.as_deref() == Some(made.as_str()));
      }
      only_what_git_has(root, &own, &made) && std::fs::rename(&own, root.join(".git").join("index")).is_ok()
    }
  {
    note_published(root, before, &made);
    let _ = std::fs::remove_file(meta(root, "git-publishing"));
    return Ok(());
  }
  bring_index_up(root, Some(&made), true)
}

/// `repair`; with `ours`, the caller knows that commit to be the one nv's publishing made, wherever
/// Git is now; with `held`, Git's index lock is the caller's, and the index is brought up on a copy
/// that takes its place before the lock is let go of.
fn bring_index_up(root: &Path, ours: Option<&str>, held: bool) -> Result<()> {
  let note = meta(root, "git-publishing");
  let Ok(bytes) = std::fs::read(&note) else {
    if ours.is_some() {
      crate::limits::trace_step("index up: no note");
    }
    return Ok(());
  };
  let mut parts = bytes.splitn(2, |&b| b == b'\n');
  let first = parts.next().map(|line| String::from_utf8_lossy(line).into_owned()).unwrap_or_default();
  let mut words = first.split(' ');
  let (before, how, said) = (words.next().unwrap_or_default(), words.next().unwrap_or("some"), words.next().unwrap_or_default());

  // When all of the index was nv's to commit, all of it is brought up to the commit: a hook may
  // have added paths of its own to what was committed.
  let paths: &[u8] = if how == "all" { b"" } else { parts.next().unwrap_or_default() };
  let whole = how == "all";
  let now = match ours {
    Some(made) => Some(made.to_string()),
    None => git_head(root).1,
  };
  // Whether a committing step is still alive: only one of those can still make the commit. A
  // publishing that holds the lock itself has no step alive.
  let idle = HOLDS_STEP.load(std::sync::atomic::Ordering::SeqCst) || step_lock(root, false).is_some();
  // Git's HEAD has not moved: no commit was made. While a step lives the note stays, for the
  // commit that may still come; with none alive there is nothing left to come.
  crate::limits::trace_step(&format!("index up: note on {before} {how}, ours {ours:?}, HEAD {now:?}, held {held}, idle {idle}"));
  if now.as_deref().unwrap_or("-") == before {
    if idle {
      let _ = std::fs::remove_file(&note);
    }
    return Ok(());
  }
  // Git's HEAD moved, and not by a commit made on where it was: the user moved it (a reset, a
  // switch). Nothing of nv's is half done, and the index is the user's.
  if ours.is_none() {
    let parent = looking(git(root)).args(["rev-parse", "--verify", "-q", "HEAD^"]).output().map_err(|e| format!("cannot run git: {e}"))?;
    // Otherwise nv's commit is known by its message: as nv gave it, or with what a hook added after it.
    let message = looking(git(root)).args(["log", "-1", "--format=%B"]).output().map_err(|e| format!("cannot run git: {e}"))?;
    let given = unhex(said).map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    let by_message =
      said.is_empty() || given.is_some_and(|given| String::from_utf8_lossy(&message.stdout).trim().starts_with(given.as_str()));
    // And by what it changed: a commit of the user's on the same commit, under the same subject,
    // that changed none of the paths nv was committing is the user's (twenty-third round: taken
    // for nv's, a restore to a state from before it removed the user's committed file).
    let noted: Vec<&[u8]> =
      bytes.splitn(2, |&b| b == b'\n').nth(1).unwrap_or_default().split(|&b| b == 0).filter(|p| !p.is_empty()).collect();
    let by_paths = noted.is_empty() || {
      let changed = looking(git(root))
        .args(["diff-tree", "--root", "--no-commit-id", "--name-only", "-r", "-z", "HEAD"])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
      changed.stdout.split(|&b| b == 0).any(|path| noted.contains(&path))
    };
    if !by_message
      || !by_paths
      || (String::from_utf8_lossy(&parent.stdout).trim() != before && !(before == "-" && !parent.status.success()))
    {
      crate::limits::trace_step(&format!("index up: not ours (by message {by_message}, by paths {by_paths})"));
      if idle {
        let _ = std::fs::remove_file(&note);
      }
      return Ok(());
    }
  }
  // What the index is brought up to: the commit made, which Git is on unless a hook moved it.
  let target = match ours {
    Some(made) if git_head(root).1.as_deref() != Some(made) => made,
    _ => "HEAD",
  };
  // The commit Git is on is the one this publishing made: nv's own, to whoever takes it in.
  if let Some(now) = &now {
    note_published(root, before, now);
  }
  if !held && root.join(".git").join("index.lock").exists() {
    crate::limits::trace_step("index up: Git's index lock is there");
    return Ok(());
  }
  // Held, the reset is made on a copy of Git's index, which then takes its place: Git's index is
  // never the one from before the commit with nobody holding it.
  let copy = if held { Some(copy_of_index(root)?) } else { None };
  let reset = || {
    let mut command = git(root);
    if let Some(copy) = &copy {
      command.env("GIT_INDEX_FILE", copy);
    }
    command.args(["reset", "-q"]).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
    command
  };
  if whole {
    // Of paths, and so of the index alone: a reset with none writes ORIG_HEAD as well, which a
    // `git reset --hard ORIG_HEAD` then takes back to the wrong commit (thirtieth round: the one
    // a merge had left, which Git's own commit leaves alone). Where HEAD is not the target, it
    // stays where the hook put it, as it does after Git's own commit.
    let done = reset().args([target, "--", "."]).status();
    crate::limits::trace_step(&format!("index up: reset to {target} {done:?}"));
  } else {
    // Every path the commit changed, not only those nv gave it: a hook may have added others to
    // it, and Git's index has to know of them too, or the user's next commit takes them back.
    // Against the commit's own parent, which is not `before` where HEAD was reset under it.
    let changed = looking(git(root))
      .args(["diff-tree", "-r", "--root", "--no-commit-id", "--no-renames", "--name-only", "-z", target])
      .output()
      .map_err(|e| format!("cannot run git: {e}"))?;
    let mut paths = paths.to_vec();
    paths.extend_from_slice(&changed.stdout);
    if paths.is_empty() {
      let _ = std::fs::remove_file(note);
      return Ok(());
    }
    let mut child = reset()
      .args([target, "--pathspec-from-file=-", "--pathspec-file-nul"])
      .stdin(std::process::Stdio::piped())
      .spawn()
      .map_err(|e| format!("cannot run git: {e}"))?;
    feed(&mut child, &literally(&paths))?;
    let done = child.wait().map_err(|e| e.to_string())?;
    crate::limits::trace_step(&format!("index up: reset of paths to {target} {done:?}"));
  }
  if let Some(copy) = copy {
    let index = root.join(".git").join("index");
    if copy.exists() {
      std::fs::rename(&copy, &index).map_err(|e| format!("cannot put Git's index in place: {e}"))?;
    }
  }
  let _ = std::fs::remove_file(note);
  Ok(())
}

/// A copy of Git's index, with its time, under a name `clear_index_copies` knows: for a Git to
/// write while nv holds the lock on the index itself.
fn copy_of_index(root: &Path) -> Result<PathBuf> {
  copy_of_index_as(root, "git-index-publishing-up")
}

/// Git's index copied into `.nv` under `name` and this process's id, with its time, or no file
/// where Git has no index.
fn copy_of_index_as(root: &Path, name: &str) -> Result<PathBuf> {
  let index = root.join(".git").join("index");
  let copy = std::fs::canonicalize(root).map_err(|e| e.to_string())?.join(".nv").join(format!("{name}.{}", std::process::id()));
  match std::fs::metadata(&index).and_then(|meta| meta.modified()) {
    Ok(when) => std::fs::copy(&index, &copy)
      .and_then(|_| std::fs::File::options().write(true).open(&copy))
      .and_then(|file| file.set_times(std::fs::FileTimes::new().set_modified(when).set_accessed(when)))
      .map_err(|e| format!("cannot copy Git's index to {}: {e}", copy.display()))?,
    Err(_) => {
      let _ = std::fs::remove_file(&copy);
    }
  }
  Ok(copy)
}

/// A path as Git names it. On macOS Git composes the characters of a name
/// the file system gave it decomposed (`core.precomposeunicode`), and a path
/// given to Git has to be the composed one.
fn git_name(root: &Path, path: &[u8]) -> Vec<u8> {
  if path.is_ascii() || !cfg!(target_os = "macos") {
    return path.to_vec();
  }
  static COMPOSES: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
  let composes = *COMPOSES.get_or_init(|| crate::git::config_value(root, "core", "precomposeunicode").as_deref() != Some("false"));
  match std::str::from_utf8(path) {
    Ok(text) if composes => crate::workspace::composed(text).into_bytes(),
    _ => path.to_vec(),
  }
}

/// After a command of nv's own published a commit in a workspace with no
/// Git repository: the branch nv's Git commands know is where the commit is.
pub fn published(store: &mut Store, ws: &Workspace) -> Result<()> {
  let branch =
    std::fs::read_to_string(meta(&ws.root, "git-head")).ok().and_then(|text| text.trim().strip_prefix("ref: ").map(str::to_string));
  if let (Some(base), Some(branch)) = (ws.base, branch) {
    store.set_ref(&format!("heads/{branch}"), base)?;
  }
  Ok(())
}

/// The paths Git has in its index and keeps out of the working tree on purpose (a sparse
/// checkout, `skip-worktree`): absent from the disk, and not removed. `None` where Git is
/// not asked to keep anything out, which is nearly everywhere, and then no process is started.
pub fn kept_out(root: &Path) -> Option<std::collections::HashSet<Vec<u8>>> {
  if !shared(root) || !kept_out_by_rules(root) {
    return None;
  }
  let out = looking(git(root)).args(["ls-files", "-t", "-z"]).output().ok()?;
  Some(out.stdout.split(|&b| b == 0).filter_map(|line| line.strip_prefix(b"S ")).map(<[u8]>::to_vec).collect())
}

/// Whether Git keeps paths out of the working tree by rules of a sparse checkout.
fn kept_out_by_rules(root: &Path) -> bool {
  root.join(".git").join("info").join("sparse-checkout").is_file()
    || crate::git::config_value(root, "core", "sparsecheckout").is_some_and(|value| value == "true")
}

/// Which of these paths (Git's names) the sparse checkout's definition takes in, as Git says.
fn sparse_inside(root: &Path, paths: &[Vec<u8>]) -> Result<std::collections::HashSet<Vec<u8>>> {
  if paths.is_empty() {
    return Ok(Default::default());
  }
  let mut child = looking(git(root))
    .args(["sparse-checkout", "check-rules", "-z"])
    .stdin(std::process::Stdio::piped())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .spawn()
    .map_err(|e| format!("cannot run git: {e}"))?;
  let mut listed = Vec::new();
  for path in paths {
    listed.extend(path);
    listed.push(0);
  }
  feed(&mut child, &listed)?;
  let out = child.wait_with_output().map_err(|e| e.to_string())?;
  if !out.status.success() {
    return Err(format!(
      "Git would not say which paths its sparse checkout takes in (`git sparse-checkout check-rules`, Git 2.41 and later), and nv does not commit what Git may leave out. Nothing was touched.\n{}",
      String::from_utf8_lossy(&out.stderr).trim()
    ));
  }
  Ok(out.stdout.split(|&b| b == 0).filter(|path| !path.is_empty()).map(<[u8]>::to_vec).collect())
}

const EXCLUDED: &str = ".nv/";

/// Make nv's directory, to Git, a repository of its own: an empty one (`.nv/.git`, with a HEAD
/// and no commit). Git's `clean` leaves such a directory alone unless it is told twice (`-ff`),
/// `-x` or not, and `stash --all` ignores it; both took nv's directory away, and every snapshot
/// and mark with it, where it was only listed in `.git/info/exclude` (sixteenth round). Its
/// HEAD is written last: there, it is whole. One file looked at where it is there already.
/// A protection, not a condition of working: where it cannot be made (something else is at
/// `.nv/.git`), the command goes on, as it did before there was one.
fn keep_from_cleaning(root: &Path) {
  let dir = meta(root, ".git");
  if dir.join("HEAD").is_file() {
    return;
  }
  if ["objects", "refs"].iter().all(|part| std::fs::create_dir_all(dir.join(part)).is_ok()) {
    let _ = crate::write_whole(&dir.join("HEAD"), "ref: refs/heads/main\n");
  }
}

/// Make an nv workspace of a Git repository's directory, in place: the
/// history of the branch it is on is imported, its files are left as they
/// are, and Git is left as it is.
pub fn adopt(root: &Path) -> Result<String> {
  if !shared(root) {
    // A `.git` that is a file: a linked worktree (`git worktree add`) or a repository kept
    // elsewhere. nv's Git is the directory `.git` (fifty-sixth round: it said "not the top").
    if std::fs::symlink_metadata(root.join(".git")).is_ok_and(|meta| meta.is_file()) {
      return Err(format!(
        "{}'s `.git` is a file: a linked worktree, or a repository kept elsewhere, and nv adopts only a directory whose `.git` is the repository itself. Adopt the main worktree; for another working copy beside it, `nv fork` that one. Nothing was touched.",
        root.display()
      ));
    }
    return Err(format!("{} is not the top of a Git repository", root.display()));
  }
  // An undo that was cut short is finished first (eighty-fourth round).
  if std::fs::symlink_metadata(root.join(".nv")).is_err() {
    finish_undo(root)?;
  }
  // An adoption that was cut short is finished here; one that was finished is not done twice.
  let cut_short = adopting(root).exists();
  if !cut_short && meta(root, "workspace").exists() && read_point(root).is_some() {
    return Err("this directory is an nv workspace already: `nv check .` says how it stands with Git".into());
  }
  // A commit's id here says everything behind it. A clone that holds only the last commits
  // cannot be given the ids the whole history gives, and what it was given would not be what
  // anybody else has: refused, before a file is written.
  if std::fs::read(root.join(".git").join("shallow")).is_ok_and(|cut| !cut.is_empty()) {
    return Err(
      "this is a shallow clone, and nv takes in the whole history behind the commit Git is on: `git fetch --unshallow`, then `nv adopt` again"
        .into(),
    );
  }
  refuse_others_nv(root)?;
  if !cut_short {
    crate::write_durable(&adopting(root), "adopting\n")?;
  }
  // First of all, Git is told not to see nv's directory: whatever happens next, `git add -A` must not take it.
  let exclude = root.join(".git").join("info").join("exclude");
  let listed = std::fs::read_to_string(&exclude).unwrap_or_default();
  // How the file was found, so that taking nv out again can leave it exactly so.
  let mut found = None;
  let linked = std::fs::symlink_metadata(&exclude).is_ok_and(|m| m.file_type().is_symlink());
  if linked && !listed.lines().any(|line| line.trim() == EXCLUDED) {
    // A file of patterns shared through a link is not written through, nor replaced by a copy
    // that no longer follows it (twenty-second round: adopt replaced the link, and undo left the
    // copy). Refused before anything is written.
    let to = std::fs::read_link(&exclude).map(|to| to.display().to_string()).unwrap_or_default();
    return Err(format!(
      ".git/info/exclude is a link (to {to}), and nv neither writes through it nor replaces it. Nothing was touched. Add the line `{EXCLUDED}` to the file it leads to, or make .git/info/exclude a file of its own, and `nv adopt` again"
    ));
  }
  if !listed.lines().any(|line| line.trim() == EXCLUDED) {
    let info = exclude.parent().expect("in .git");
    found = Some(match (info.is_dir(), exclude.exists()) {
      (false, _) => "no directory".to_string(),
      (true, false) => "no file".to_string(),
      (true, true) => format!("{} bytes", listed.len()),
    });
    std::fs::create_dir_all(info).map_err(|e| e.to_string())?;
    let sep = if listed.is_empty() || listed.ends_with('\n') { "" } else { "\n" };
    crate::write_whole(&exclude, format!("{listed}{sep}{EXCLUDED}\n"))?;
  } else if !meta(root, "workspace").exists() {
    found = Some("the line was there".to_string());
  }
  let mut ws = if meta(root, "workspace").exists() { Workspace::open(root)? } else { workspace::init(root)? };
  keep_from_cleaning(root);
  if let Some(found) = found {
    crate::write_whole(&meta(root, "git-exclude-before"), found)?;
  }
  let mut store = Store::open(&ws.store)?;
  let (branch, oid) = git_head(root);
  // The commit Git is on, and what is behind it. The rest is taken in when Git goes there. One
  // nv cannot take in is stood on, as a command that follows Git stands on it.
  let (head, stands) = match &oid {
    Some(oid) => {
      let (id, stands) = take_in_or_stand(&mut store, root, oid)?;
      (Some(id), stands)
    }
    None => (None, None),
  };
  store.flush()?;
  match &stands {
    Some(stands) => write_standing(root, stands)?,
    None => {
      let _ = std::fs::remove_file(meta(root, STANDING));
    }
  }
  move_to(&mut store, &mut ws, head)?;
  ws.start = head;
  ws.save()?;
  store.flush()?;
  write_point(root, &Point { git: oid, branch: branch.clone(), nv: head })?;
  // The first state is the files as Git wrote them.
  crate::eol::note_if_converted(root)?;
  // One look at every file, so that the next is as quick as any.
  let (differences, looked) = workspace::status(&ws, Look::Everywhere)?;
  let adopted = format!(
    "adopted: on {}, {} files, {} that differ from the commit{}",
    branch.as_deref().unwrap_or("no branch"),
    looked.stats,
    differences.len(),
    if cut_short { " (an adoption that was cut short is finished)" } else { "" }
  );
  std::fs::remove_file(adopting(root))
    .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    .map_err(|e| format!("{}: {e}", adopting(root).display()))?;
  Ok(match &stands {
    Some(stands) => format!("{adopted}\n{}", standing_said(stands)),
    None => adopted,
  })
}

/// A `.nv` here that is not nv's, or one Git has files in, is refused before anything is written
/// (eighty-fifth round: a directory of the writer's own by that name had nv's store written into
/// it, and taking nv out took it away whole). nv's own, from an adoption cut short, is a directory
/// with nothing in it yet or with nv's store in it.
/// Names nv gives what it keeps in `.nv`, besides those beginning as `NV_STARTS` says.
const NV_NAMES: &[&str] = &[
  "store",
  "lock",
  "oplog",
  "exclude.seen",
  "publishing.lock",
  "publishing-git",
  "publishes-from",
  "arriving",
  "as-written",
  "checked-out-as",
  "checking-out",
  "cloning",
  "config-arrived",
  "converted-once",
  "fetched",
  "folded",
  "forking",
  "inbox",
  "journal",
  "landed-apart",
  "large-sent",
  "linked",
  "marks",
  "moved",
  "pushing",
  "refs-seen",
  "restoring",
  "revert-put-back",
  "rules-doubt",
  "settling",
  "taking",
  "taken",
  "takings",
  "take-pending",
  "trying",
  "checks",
  "undoing",
  "writing",
  "aside",
  "commit-done",
];
/// Beginnings of names nv gives what it keeps in `.nv` (eighty-seventh round: the watcher's
/// `watch.*` were taken for the writer's own, and an adoption cut short could not be finished).
const NV_STARTS: &[&str] = &["index", "workspace", "git-", "undo-", ".", "watch.", "before-", "conflicts", "incomplete", "unheard"];

fn refuse_others_nv(root: &Path) -> Result<()> {
  let dir = root.join(".nv");
  let refuse = |what: String| -> Result<()> {
    Err(format!(
      "{} {what}. nv keeps what it records in `.nv`, and taking nv out takes that directory away whole. Nothing was touched.\nMove it elsewhere (and out of Git: `git rm -r --cached .nv`), then `nv adopt` again.",
      dir.display()
    ))
  };
  // A workspace of nv's own that Git was put beside: never adopted, as an adoption first of all
  // has Git leave `.nv` out (eighty-sixth round: taken for an adoption cut short).
  let excluded = std::fs::read_to_string(root.join(".git").join("info").join("exclude"))
    .is_ok_and(|listed| listed.lines().any(|line| line.trim() == EXCLUDED));
  if dir.join("workspace").exists() && !excluded {
    return Err(format!(
      "{} is an nv workspace of its own, with Git beside it, and was never adopted: nv adopts a Git repository nv is not in. Nothing was touched.\nKeep working in it with nv, or move its `.nv` elsewhere and `nv adopt` again.",
      root.display()
    ));
  }
  let tracked = run_git(root, &["--literal-pathspecs", "ls-files", "--", ".nv"])?;
  if !tracked.is_empty() {
    let first = tracked.lines().next().unwrap_or_default();
    return refuse(format!("has files Git tracks or has staged ({first} among them)"));
  }
  match std::fs::symlink_metadata(&dir) {
    Err(_) => Ok(()),
    Ok(meta) if !meta.is_dir() => refuse("is there and is not a directory of nv's".into()),
    Ok(_) => {
      let names: Vec<std::ffi::OsString> = std::fs::read_dir(&dir)
        .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
      // nv's: written after Git was told to leave `.nv` out, with a store of nv's in it, and
      // nothing beside it of a name nv does not give (eighty-sixth round: a directory `store` of
      // the writer's was enough).
      let nvs = |name: &std::ffi::OsString| {
        let name = name.to_string_lossy();
        NV_NAMES.contains(&name.as_ref()) || NV_STARTS.iter().any(|start| name.starts_with(start))
      };
      if names.is_empty() || excluded && dir.join("store").join("objects.seg").is_file() && names.iter().all(nvs) {
        Ok(())
      } else {
        let first = names.iter().find(|name| !nvs(name)).unwrap_or(&names[0]);
        refuse(format!("is there with files of its own ({} among them), and is not nv's", first.to_string_lossy()))
      }
    }
  }
}

/// Every version of a file that a state of this workspace recorded (a snapshot, a mark, what a
/// restore kept, what was set aside, a commit) and that neither the files here nor anything Git
/// can reach (a commit, a stash, an index, a reflog) have: taking nv out would leave them nowhere.
/// Each path with the newest state that holds such a version of it.
///
/// Eighty-third round: an edit written over by Git went with `.nv`. Eighty-fourth: only the last
/// state of each path was asked about, so an edit recorded and then recorded again as Git wrote it
/// over (by a watcher, a mark, a snapshot), one held by a mark, one kept by nv's own restore, one
/// for a file Git let go of and then cleaned away, and one Git moved back over went all the same,
/// and an object Git had but nothing of Git's named was taken for one Git keeps. Whether a version
/// was a step the writer went past or work thrown away is not something the bytes say: every one
/// is asked about.
fn only_nv_holds(root: &Path) -> Result<Vec<(String, Id)>> {
  use sha1::{Digest, Sha1};
  // Asking writes nothing: a refusal says nothing was touched (eighty-sixth round: the roots it
  // worked out were appended to the store).
  crate::store::only_looking();
  let ws = Workspace::open(root)?;
  let mut store = Store::open(&ws.store)?;
  // What the workspace recorded of its own files; what a sync, a landing or a push brought is the ref's.
  let own = |what: &str| matches!(what, "snapshot" | "restore" | "unstaged" | "commit" | "set-aside") || what.starts_with("mark:");
  let mut states: Vec<Id> = ws
    .operations()
    .into_iter()
    .filter(|(_, what, _)| own(what))
    .filter_map(|(_, _, id)| crate::unhex(&id).and_then(|bytes| Id::try_from(bytes.as_slice()).ok()))
    .collect();
  // And every commit in the store that Git has no id for and this workspace did not record: one
  // another workspace made, standing on this store from where its list does not say (forked,
  // moved, copied, or removed: nv cannot tell which). Eighty-sixth round: what those committed
  // went with the store.
  let known: std::collections::HashSet<Id> =
    ws.operations().into_iter().filter_map(|(_, _, id)| crate::unhex(&id).and_then(|bytes| Id::try_from(bytes.as_slice()).ok())).collect();
  // A Git id in the store's map is not a commit Git has: `nv git commit` in another workspace on
  // this store gives one to a commit no Git repository holds (eighty-seventh round). Those Git
  // does not have are asked about as unmapped ones are.
  let mut mapped: std::collections::HashSet<Id> = Default::default();
  let unknown: Vec<(Id, crate::store::GitOid)> = store.with_git_ids().into_iter().filter(|(id, _)| !known.contains(id)).collect();
  if !unknown.is_empty() {
    let listed: String = unknown.iter().map(|(_, oid)| format!("{}\n", hex(oid))).collect();
    let answered = ask_git(root, &["cat-file", "--batch-check=%(objectname)"], listed.as_bytes(), "git cat-file")?;
    let answered = String::from_utf8_lossy(&answered);
    let missing: std::collections::HashSet<&str> = answered.lines().filter_map(|line| line.strip_suffix(" missing")).collect();
    for (id, oid) in &unknown {
      if !missing.contains(hex(oid).as_str()) {
        mapped.insert(*id);
      }
    }
  }
  for id in store.ids() {
    if !mapped.contains(&id) && !known.contains(&id) && store.kind_of(&id)? == Some(crate::store::Kind::Commit) {
      states.push(id);
    }
  }
  // Each path, each version of it recorded, and the newest state that recorded it.
  let mut recorded: std::collections::BTreeMap<Vec<u8>, Vec<(Id, Id)>> = Default::default();
  let mut seen: std::collections::HashSet<Id> = Default::default();
  for state in states {
    if !seen.insert(state) {
      continue;
    }
    let Ok(commit) = Commit::load(&mut store, &state) else { continue };
    let was = match commit.parents.first() {
      Some(parent) => root_of(&mut store, parent)?,
      None => None,
    };
    let now = root_of(&mut store, &state)?;
    for (path, entry) in crate::manifest::diff(&mut store, was, now)? {
      let Some(entry) = entry.filter(|e| !e.is_dir() && e.mode != crate::manifest::MODE_GITLINK) else { continue };
      let versions = recorded.entry(path).or_default();
      match versions.iter_mut().find(|(id, _)| *id == entry.id) {
        Some(version) => version.1 = state,
        None => versions.push((entry.id, state)),
      }
    }
  }
  // What the files here have is not lost; nor is what nv has no bytes of, nor an empty file.
  // A file Git keeps through a filter (a clean filter, as git-lfs has) is asked about as Git keeps
  // it: what the filter makes of it (eighty-seventh round: the bytes on disk were asked about, which
  // Git never has, and the undo was refused).
  let filtered: std::collections::HashSet<Vec<u8>> = if recorded.is_empty() {
    Default::default()
  } else {
    let mut listed = Vec::new();
    for path in recorded.keys() {
      listed.extend_from_slice(path);
      listed.push(0);
    }
    let answer = ask_git(root, &["check-attr", "-z", "--stdin", "filter"], &listed, "git check-attr")?;
    let fields: Vec<&[u8]> = answer.split(|b| *b == 0).collect();
    fields.chunks(3).filter(|f| f.len() == 3 && !matches!(f[2], b"unspecified" | b"unset" | b"")).map(|f| f[0].to_vec()).collect()
  };
  let mut wanted: Vec<(Vec<u8>, String, Id)> = Vec::new();
  for (path, versions) in recorded {
    let disk = match workspace::content_at(root, &path) {
      Ok(Some((_, bytes))) => Some(crate::store::object_id(crate::store::Kind::Blob, &bytes)),
      _ => None,
    };
    for (id, state) in versions {
      if disk == Some(id) {
        continue;
      }
      let Some(bytes) = store.get(&id)? else { continue };
      if bytes.is_empty() {
        continue;
      }
      if filtered.contains(&path) {
        let named = String::from_utf8_lossy(&path).into_owned();
        let oid = ask_git(root, &["hash-object", "--path", &named, "--stdin"], &bytes, "git hash-object")?;
        let oid = String::from_utf8_lossy(&oid).trim().to_string();
        // Git has the version only where what it gives back of that object at that path is the
        // version: a filter that does not keep the bytes (one that scrubs a word) leaves Git with
        // something else (eighty-eighth round: taken for the version, the only copy was taken).
        let back = ask_git_given(root, &["cat-file", "--filters", &format!("--path={named}"), &oid], b"")?;
        if back.as_deref() == Some(bytes.as_slice()) {
          wanted.push((path.clone(), oid, state));
          continue;
        }
      }
      let mut h = Sha1::new();
      h.update(format!("blob {}\0", bytes.len()).as_bytes());
      h.update(bytes.as_slice());
      wanted.push((path.clone(), hex(h.finalize().as_slice()), state));
    }
  }
  if wanted.is_empty() {
    return Ok(Vec::new());
  }
  // First, which objects Git has at all: one it does not have is lost with nv.
  let listed: String = wanted.iter().map(|(_, oid, _)| format!("{oid}\n")).collect();
  let answered = ask_git(root, &["cat-file", "--batch-check=%(objectname)"], listed.as_bytes(), "git cat-file")?;
  let answered = String::from_utf8_lossy(&answered);
  let missing: std::collections::HashSet<&str> = answered.lines().filter_map(|line| line.strip_suffix(" missing")).collect();
  let (mut only, mut asked): (Vec<_>, Vec<_>) = wanted.into_iter().partition(|(_, oid, _)| missing.contains(oid.as_str()));
  // Then, of those it has, which a commit, a stash, a reflog or the index names at that path:
  // asked of the paths alone, so that it costs what touched them.
  if !asked.is_empty() {
    let mut reached: std::collections::HashSet<String> = Default::default();
    let paths: std::collections::BTreeSet<&[u8]> = asked.iter().map(|(path, _, _)| path.as_slice()).collect();
    if paths.iter().all(|p| !p.contains(&b'\n')) {
      let mut listed = b"--\n".to_vec();
      for path in &paths {
        listed.extend_from_slice(path);
        listed.push(b'\n');
      }
      let log = ask_git(
        root,
        &[
          "--literal-pathspecs",
          "log",
          "--all",
          "--reflog",
          "--format=",
          "--raw",
          "-z",
          "--no-abbrev",
          "--no-renames",
          "--diff-merges=first-parent",
          "--root",
          "--stdin",
        ],
        &listed,
        "git log",
      )?;
      for field in log.split(|b| *b == 0) {
        let field = String::from_utf8_lossy(field);
        // `:<mode> <mode> <oid> <oid> <status>`: the second id is what the commit has there.
        if let Some(header) = field.trim_start_matches('\n').strip_prefix(':')
          && let Some(oid) = header.split(' ').nth(3)
        {
          reached.insert(oid.to_string());
        }
      }
    }
    let index = ask_git(root, &["ls-files", "-s", "-z"], b"", "git ls-files")?;
    for entry in index.split(|b| *b == 0) {
      if let Some(oid) = String::from_utf8_lossy(entry).split(' ').nth(1) {
        reached.insert(oid.to_string());
      }
    }
    asked.retain(|(_, oid, _)| !reached.contains(oid));
    // What is left Git has but not at that path, or not at all as far as its refs go: the one
    // question that walks everything Git keeps, asked only when there is something to ask.
    if !asked.is_empty() {
      let objects = ask_git(root, &["rev-list", "--objects", "--all", "--reflog", "--indexed-objects"], b"", "git rev-list")?;
      let objects = String::from_utf8_lossy(&objects);
      let kept: std::collections::HashSet<&str> = objects.lines().filter_map(|line| line.split(' ').next()).collect();
      asked.retain(|(_, oid, _)| !kept.contains(oid.as_str()));
    }
    only.extend(asked);
  }
  // Each path with every state that holds a version of it only nv has, newest first (eighty-fifth
  // round: only the newest was named, and an older version written over went with `.nv`).
  let order: std::collections::HashMap<Id, usize> = ws
    .operations()
    .into_iter()
    .enumerate()
    .filter_map(|(n, (_, _, id))| Some((Id::try_from(crate::unhex(&id)?.as_slice()).ok()?, n)))
    .collect();
  let named: std::collections::BTreeSet<(Vec<u8>, std::cmp::Reverse<usize>, Id)> =
    only.into_iter().map(|(path, _, state)| (path, std::cmp::Reverse(order.get(&state).copied().unwrap_or(0)), state)).collect();
  Ok(named.into_iter().map(|(path, _, state)| (String::from_utf8_lossy(&path).into_owned(), state)).collect())
}

/// Run Git with `input` on its standard input, and give back what it wrote: through files of nv's
/// own, so that neither side waits on a pipe the other has not read.
static GIT_ASKED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn ask_git(root: &Path, args: &[&str], input: &[u8], what: &str) -> Result<Vec<u8>> {
  ask_git_given(root, args, input)?
    .ok_or_else(|| format!("{what} could not say which of the files nv recorded Git has: nothing was touched"))
}

/// What Git answers, or nothing where it does not answer (an object it does not have).
fn ask_git_given(root: &Path, args: &[&str], input: &[u8]) -> Result<Option<Vec<u8>>> {
  let what = format!("git {}", args.first().copied().unwrap_or_default());
  // Outside the workspace: an undo that is refused leaves `.nv` as it found it, times and all
  // (eighty-sixth round).
  let _ = root;
  let n = GIT_ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let here = std::env::temp_dir();
  let (ask, answer) =
    (here.join(format!("nv-undo-ask-{}-{n}", std::process::id())), here.join(format!("nv-undo-answer-{}-{n}", std::process::id())));
  std::fs::write(&ask, input).map_err(|e| e.to_string())?;
  let stdin = std::fs::File::open(&ask).map_err(|e| e.to_string())?;
  let stdout = std::fs::File::create(&answer).map_err(|e| e.to_string())?;
  let ran = crate::limits::run(
    git(root).args(args).stdin(stdin).stdout(stdout).stderr(std::process::Stdio::null()),
    crate::limits::command(),
    &what,
  );
  let answered = std::fs::read(&answer).unwrap_or_default();
  let _ = std::fs::remove_file(&ask);
  let _ = std::fs::remove_file(&answer);
  Ok(ran?.success().then_some(answered))
}

/// Whether Git takes these bytes of a file for `kept`, what it has of it: put through what the
/// path's attributes ask for on the way in (a clean filter, `ident`), they are the same. `false`
/// where no Git shares the directory, or it does not say.
pub(crate) fn same_to_git(root: &Path, path: &[u8], bytes: &[u8], kept: &[u8]) -> Result<bool> {
  use sha1::{Digest, Sha1};
  let Ok(named) = std::str::from_utf8(path) else { return Ok(false) };
  if !shared(root) {
    return Ok(false);
  }
  let Some(oid) = ask_git_given(root, &["hash-object", "--path", named, "--stdin"], bytes)? else { return Ok(false) };
  let mut h = Sha1::new();
  h.update(format!("blob {}\0", kept.len()).as_bytes());
  h.update(kept);
  Ok(String::from_utf8_lossy(&oid).trim() == hex(h.finalize().as_slice()))
}

/// Where `.nv` goes, whole, when nv is taken out: into Git's directory, so that a kill after the
/// first change leaves nothing in the files Git could take in, and the next undo or adopt can
/// finish from what is there.
fn undoing(root: &Path) -> PathBuf {
  root.join(".git").join("nv-undoing")
}

/// Finish taking nv out once `.nv` is in Git's directory: the exclude file as it was found, then
/// what nv recorded gone. The exclude file is put back before the note of how it was found goes,
/// and that note is set apart under another name first, so that a second kill does not take the
/// line out where the writer had it.
fn finish_undo(root: &Path) -> Result<()> {
  let moved = undoing(root);
  let done = root.join(".git").join("nv-undone");
  if moved.is_dir() {
    let found = std::fs::read_to_string(moved.join("git-exclude-before")).unwrap_or_default();
    put_exclude_back(root, &found)?;
    if done.exists() {
      std::fs::remove_dir_all(&done).map_err(|e| format!("cannot remove {}: {e}", done.display()))?;
    }
    std::fs::rename(&moved, &done).map_err(|e| format!("cannot move {} to {}: {e}", moved.display(), done.display()))?;
  }
  if done.exists() {
    std::fs::remove_dir_all(&done).map_err(|e| format!("cannot remove {}: {e}", done.display()))?;
  }
  let _ = std::fs::remove_file(adopting(root));
  Ok(())
}

/// `.git/info/exclude` as nv found it, by the note `found` of how that was.
fn put_exclude_back(root: &Path, found: &str) -> Result<()> {
  let exclude = root.join(".git").join("info").join("exclude");
  // A link is left as it is: nv never wrote through one.
  let linked = std::fs::symlink_metadata(&exclude).is_ok_and(|m| m.file_type().is_symlink());
  let Ok(listed) = std::fs::read_to_string(&exclude).map_err(drop).and_then(|listed| if linked { Err(()) } else { Ok(listed) }) else {
    return Ok(());
  };
  let ours = format!("{EXCLUDED}\n");
  // As it was found, to the byte, when nothing but nv's line was added since.
  let before = found
    .strip_suffix(" bytes")
    .and_then(|n| n.parse::<usize>().ok())
    .filter(|n| listed.get(*n..).is_some_and(|added| added == ours || added.strip_prefix('\n') == Some(ours.as_str())));
  match (found, before) {
    ("the line was there", _) => {}
    (_, Some(length)) => crate::write_whole(&exclude, &listed[..length])?,
    ("no file" | "no directory", _) if listed == ours => {
      let _ = std::fs::remove_file(&exclude);
      if found == "no directory" {
        let _ = std::fs::remove_dir(exclude.parent().expect("in .git"));
      }
    }
    _ => {
      if listed.lines().any(|line| line.trim() == EXCLUDED) {
        let kept: String = listed.lines().filter(|line| line.trim() != EXCLUDED).map(|line| format!("{line}\n")).collect();
        crate::write_whole(&exclude, kept)?;
      }
    }
  }
  Ok(())
}

/// Take nv out of a Git repository's directory again. Git is as it was:
/// nothing of nv's was ever in it but one line of an exclude file.
pub fn unadopt(root: &Path, drop_held: bool) -> Result<String> {
  let out = "nv is out of this directory: the files and the Git repository are as they were, and what nv had recorded is gone";
  // An undo cut short after `.nv` went into Git's directory is finished.
  if shared(root)
    && std::fs::symlink_metadata(root.join(".nv")).is_err()
    && (undoing(root).exists() || root.join(".git").join("nv-undone").exists())
  {
    finish_undo(root)?;
    return Ok(format!("{out} (an undo that was cut short is finished)"));
  }
  if !shared(root) || !meta(root, "workspace").is_file() {
    return Err(format!("{} is not a Git repository that nv was added to", root.display()));
  }
  // What a command of nv's cut short left of its own in Git's way is taken away first, as the
  // next command of nv's would (eighty-fifth round: Git's index stayed locked, with nothing of
  // nv's left to unlock it).
  locked(root)?;
  let ws = Workspace::open(root)?;
  // Files a sync or a restore was cut short writing are half one state and half another: the next
  // command of nv's finishes that, or gives it up. Taken out now, nv would leave them to Git as
  // edits of the writer's own (eighty-fifth round).
  // An adoption cut short is taken out as it is: what it had written is nv's alone.
  if !adopting(root).exists() {
    workspace::interrupted(&ws).map_err(|e| format!("{e}\nnv is not taken out while that is so. Nothing was touched."))?;
  }
  // A workspace made on this store from outside stands on it (eighty-fifth round: `nv checkout
  // .nv/store <state> <dir>`, as the refusal below advises, and the undo took the store from
  // under it). `--drop` does not let go of what is another workspace's.
  let others = workspace::standing_on(&ws.store, root);
  if !others.is_empty() {
    let named: Vec<String> = others.iter().map(|p| p.display().to_string()).collect();
    return Err(format!(
      "these workspaces stand on the store nv keeps here, and would lose it: {}. Nothing was touched.\nTake from them what is wanted and remove them (their `.nv` is enough), then take nv out.",
      named.join(", ")
    ));
  }
  // What nv alone holds is named, and kept, until the writer says to drop it (eighty-third and
  // eighty-fourth rounds).
  let refuse = |only: Vec<(String, Id)>| -> Result<()> {
    if only.is_empty() {
      return Ok(());
    }
    let shown = 20;
    let mut named: Vec<String> = only.iter().take(shown).map(|(path, state)| format!("{path} (state {})", hex(state))).collect();
    if only.len() > shown {
      named.push(format!("and {} more", only.len() - shown));
    }
    // A state no command here recorded was made by another workspace on this store.
    let mine: std::collections::HashSet<String> = ws.operations().into_iter().map(|(_, _, id)| id).collect();
    let others = match only.iter().any(|(_, state)| !mine.contains(&hex(state))) {
      true => {
        " Some of these states were made by another workspace on this store, one nv has no note of (forked, moved or copied from one made on it, or removed): if it is still somewhere, it loses them with the store."
      }
      false => "",
    };
    Err(format!(
      "nv holds the only copy of what it recorded of these files, which neither the files here nor anything Git keeps have: {}. Nothing was touched.{others}\n`nv checkout .nv/store <state> <new dir>` writes a state out in a directory outside this one, to take from it what is wanted (remove that directory after, or nv stays: it stands on this store); `nv adopt <dir> --undo --drop` takes nv out all the same, and they go with it.",
      named.join(", ")
    ))
  };
  if !drop_held {
    refuse(only_nv_holds(root)?)?;
  }
  // `.nv` goes into Git's directory in one step, which a file system does not take across to
  // another: said before anything is stopped or moved (eighty-fifth round: the watcher was stopped
  // and the move failed, with no way out).
  {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &Path| std::fs::metadata(path).map(|meta| meta.dev()).ok();
    if device(&root.join(".nv")) != device(&root.join(".git")) {
      return Err(format!(
        "{}'s `.git` is on another file system than its files, and nv is taken out by moving `.nv` into `.git` whole, which cannot cross file systems. Nothing was touched.\nTo take nv out by hand: `nv watch {0} --stop`, remove `{0}/.nv`, and take the line `{EXCLUDED}` out of .git/info/exclude.",
        root.display()
      ));
    }
  }
  // The command holds the workspace: no watcher records a state between the answer and the move.
  let _ = crate::watch::forget(root);
  let moved = undoing(root);
  if moved.exists() {
    std::fs::remove_dir_all(&moved).map_err(|e| format!("cannot remove {}: {e}", moved.display()))?;
  }
  std::fs::rename(root.join(".nv"), &moved).map_err(|e| format!("cannot move {} into Git's directory: {e}", root.join(".nv").display()))?;
  workspace::let_go(root);
  crate::limits::die_at("undo-moved");
  finish_undo(root)?;
  Ok(out.into())
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Sixty-seventh round: on a file system that keeps whole seconds, Git's index written twice in
  /// the second nv looked at it came back with the inode, size and times it had, and nv took it
  /// for the index it had read: a note of nothing staged let a sync write over what was staged,
  /// and a commit took in what was staged while it prepared. An index written within its tick
  /// is not known by its stamp.
  #[test]
  fn an_index_written_within_its_tick_is_not_known_by_its_stamp() {
    let second = 1_797_000_000u128 * 1_000_000_000;
    assert!(index_in_doubt(second, second + 900_000_000));
    assert!(index_in_doubt(second, second + 2_000_000_000));
    assert!(!index_in_doubt(second, second + 2_100_000_000));
    assert!(index_in_doubt(second + 5, second + 5 + 19_000_000));
    assert!(!index_in_doubt(second + 5, second + 5 + 21_000_000));
  }
}
