//! `nv git …`: the part of Git's command line that nv speaks.
//!
//! Enough to run a script written for Git's everyday commands against an nv
//! store and get the same output and the same commit ids.
//!
//! What is spoken is a table, `SPOKEN`: each command with the options it
//! takes. An invocation is checked against the table before anything runs,
//! so a command or an option that is not in it never reaches code that might
//! half-understand it. It fails with "not supported": a script that depends
//! on it should stop, not go on with something that only looks like Git.
//! `tools/git-compat.sh` runs the same scripts under Git and under this and
//! compares; `tools/git-compat-unsupported.txt` lists what must be refused.
//!
//! Where it is not Git even inside those commands:
//!
//! - The index is kept as the paths where it differs from `HEAD`, not as a
//!   list of every file.
//! - A merge stops for someone to settle where lines of text met, or where both sides changed a
//!   file that is not merged by lines (a binary one, or one `.gitattributes` says so of). Other
//!   conflicts (a file deleted on one side) are refused.
//! - `.gitattributes` is read for line endings and for how a path is merged. No filter is run: a
//!   file at a path under one (`filter=<name>`) is not staged from the disk, and the command is refused.
//! - No hook is run: a command Git would run a configured one for is refused.
//! - `clone`, `fetch`, `pull` and `push` work against a Git repository on
//!   this machine, by reading and writing its objects.

use crate::commit::{Commit, root_of};
use crate::git::{TreeMemo, git_commit_bytes, git_commit_of, git_hash, git_tree_of, import_refs};
use crate::manifest::{Change, Entry, MODE_GITLINK, MODE_LINK, diff, load, lookup};
use crate::renames::{Moved, rename_pairs};
use crate::store::{Kind, Store};
use crate::textdiff;
use crate::workspace::{self, Workspace};
use crate::{Id, hex, unhex};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

// Everything said on stdout here goes through `output`, which keeps what a command that only
// looks says until the workspace is let go of: these stand where the standard ones would.
macro_rules! println {
  () => {
    crate::output::say(b"\n")
  };
  ($($arg:tt)*) => {{
    let mut line = format!($($arg)*);
    line.push('\n');
    crate::output::say(line.as_bytes())
  }};
}
#[allow(unused_macros)]
macro_rules! print {
  ($($arg:tt)*) => {
    crate::output::say(format!($($arg)*).as_bytes())
  };
}
macro_rules! eprintln {
  () => {
    crate::output::say_aside(b"\n")
  };
  ($($arg:tt)*) => {{
    let mut line = format!($($arg)*);
    line.push('\n');
    crate::output::say_aside(line.as_bytes())
  }};
}

/// Exit code for "nv does not speak this".
const UNSUPPORTED: i32 = 125;

struct Fail {
  code: i32,
  message: String,
}

type Res<T> = std::result::Result<T, Fail>;

/// What kind of ref a name was found to be.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Named {
  Branch,
  Tag,
  Remote,
}

/// Git's words for a name that is no revision and no file, with the two lines it always adds.
fn unknown_revision(name: &str) -> String {
  format!(
    "fatal: ambiguous argument '{name}': unknown revision or path not in the working tree.\nUse '--' to separate paths from revisions, like this:\n'git <command> [<revision>...] -- [<file>...]'"
  )
}

/// Whether Git, given a name with no `--` that is no revision, takes it for a path without
/// looking for it on disk: a pattern, or magic.
fn looks_like_pathspec(name: &str) -> bool {
  name.starts_with(':') || name.contains(['*', '?', '['])
}

/// A revision named before `--` that is none: Git's words there, which are not the ones above.
fn bad_revision(name: &str, failed: Fail) -> Fail {
  if failed.code == 128 && failed.message.starts_with(&format!("fatal: ambiguous argument '{name}': unknown revision")) {
    Fail { code: 128, message: format!("fatal: bad revision '{name}'") }
  } else {
    failed
  }
}

/// What `ls-tree` says of a name that is no revision, or of a path its revision does not have: one
/// thing for both (mizchi/newvcs#58: nv said what `rev-parse` says).
fn no_such_object(name: &str, failed: Fail) -> Fail {
  let unknown = failed.message.starts_with("fatal: ambiguous argument") && failed.message.contains("unknown revision");
  if failed.code == 128 && (unknown || failed.message.starts_with("fatal: path '")) {
    Fail { code: 128, message: format!("fatal: Not a valid object name {name}") }
  } else {
    failed
  }
}

fn unsupported<T>(what: impl std::fmt::Display) -> Res<T> {
  // `what` is a command line, or one whose own closing mark is followed by words about it.
  let what = what.to_string();
  let close = if what.matches('`').count() % 2 == 1 { "" } else { "`" };
  Err(Fail { code: UNSUPPORTED, message: format!("nv: `git {what}{close} is not supported") })
}

/// A path argument Git reads as a pattern (`*`, `?`, `[`, a backslash) or by its magic (`:!`,
/// `:(exclude)`, `:/`): refused by a command that takes paths as written, which would otherwise
/// do nothing and say it was done (twenty-second round: `reset -- '*.txt'` unstaged nothing,
/// exit 0, and `checkout -- '*.txt'` said no file matched).
fn paths_as_written(command: &str, given: &[&str]) -> Res<()> {
  match given.iter().find(|a| a.starts_with(':') || a.bytes().any(|b| matches!(b, b'*' | b'?' | b'[' | b'\\'))) {
    Some(arg) => unsupported(format_args!("{command} {arg}` (a path read as a pattern, or with pathspec magic)")),
    None => Ok(()),
  }
}

/// A revision nv does not look for, refused as what it is: the command it was given to may be
/// any (`merge origin` was refused as `git rev-parse origin`, which nobody had run).
fn unsupported_revision<T>(spec: &str, why: &str) -> Res<T> {
  Err(Fail { code: UNSUPPORTED, message: format!("nv: the revision `{spec}` ({why}) is not supported") })
}

/// The empty tree: an object Git always has, though nothing stores it. The tree of a commit of
/// no files, and known by its id wherever a tree is named (thirteenth round).
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Why the tree of a commit of no files is refused by name: nv stores no object for it, and a
/// command that reads may not write one (eighteenth round: refused in Git's words, as if unknown).
const EMPTY_TREE_OF_A_COMMIT: &str = "the tree of a commit with no files, which is the empty tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904";

fn is_empty_tree(spec: &str) -> bool {
  spec.strip_suffix("^{tree}").unwrap_or(spec).eq_ignore_ascii_case(EMPTY_TREE)
}

/// Git's refusal of a name, given without `--`, that is a revision and a file both.
fn both_revision_and_file<T>(name: &str) -> Res<T> {
  fatal(
    128,
    format!(
      "fatal: ambiguous argument '{name}': both revision and filename\nUse '--' to separate paths from revisions, like this:\n'git <command> [<revision>...] -- [<file>...]'"
    ),
  )
}

/// Whether a merge that writes `path` would write over a change made here: Git's word for it is
/// a change in the index or in the file. A file removed and not staged as removed is neither
/// (there is nothing on disk to lose), and Git writes it back (seventeenth round).
fn overwrites(states: &std::collections::BTreeMap<Vec<u8>, State>, path: &[u8]) -> bool {
  states.get(path).is_some_and(|s| s.unmerged || s.head != s.index || s.disk.is_some())
}

/// `overwrites`, for a merge, which takes a tracked file gone from the disk for one it may write
/// back, but not where a file stands where one of its directories was: Git asks the file system
/// for the file, and only "no such file" lets it by (twenty-first round: nv went on, wrote, met
/// the file in its way, and left a merge half done).
fn overwrites_in(root: &Path, states: &std::collections::BTreeMap<Vec<u8>, State>, path: &[u8]) -> bool {
  overwrites(states, path)
    || states.get(path).is_some_and(|s| s.index.is_some() && s.disk.is_none() && !s.disk_is_index)
      && std::fs::symlink_metadata(root.join(std::ffi::OsStr::from_bytes(path)))
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotADirectory)
}

/// A merge that is not a fast-forward, stopped before it began by what Git does not track: the
/// strategy failed, and Git exits 2 (seventeenth round: nv exited 1).
fn untracked_stop_a_merge(blocking: &[String]) -> Res<i32> {
  fatal(
    2,
    format!(
      "error: The following untracked working tree files would be overwritten by merge:\n\t{}\nPlease move or remove them before you merge.\nAborting\nMerge with strategy ort failed.",
      blocking.join("\n\t")
    ),
  )
}

fn fatal<T>(code: i32, message: impl Into<String>) -> Res<T> {
  Err(Fail { code, message: message.into() })
}

impl From<String> for Fail {
  fn from(message: String) -> Fail {
    Fail { code: 128, message: format!("fatal: {message}") }
  }
}

/// See `Repo::staged`.
pub(crate) type Staged = std::collections::BTreeMap<Vec<u8>, Option<Entry>>;

/// Git's index's stat data of the files nv keeps it of, and when it was written (`Repo::notes`).
type Notes = (std::collections::BTreeMap<Vec<u8>, crate::index::Indexed>, u64);

/// One path in the three places Git compares: the last commit, the index
/// (what a commit would record), and the working tree.
#[derive(Clone)]
struct State {
  head: Option<Entry>,
  index: Option<Entry>,
  /// The file's mode and bytes, if it is on disk and is not what the index has.
  disk: Option<(u32, std::sync::Arc<Vec<u8>>)>,
  /// Whether the file on disk is what the index has (both absent counts).
  disk_is_index: bool,
  /// A merge left both sides' lines in the file, for someone to choose between.
  unmerged: bool,
  /// A file the index let go of, on disk as something else, that the rules leave out: untracked
  /// and ignored, neither listed nor added. (Still a file on disk to whatever would write there.)
  ignored: bool,
}

impl State {
  /// How the index differs from the last commit: `A`, `M`, `D`, or nothing.
  fn staged(&self) -> Option<char> {
    if self.unmerged {
      return Some('U');
    }
    match (self.head, self.index) {
      (a, b) if a == b => None,
      (None, _) => Some('A'),
      (_, None) => Some('D'),
      (Some(a), Some(b)) if kind(a.mode) != kind(b.mode) => Some('T'),
      _ => Some('M'),
    }
  }

  /// How the working tree differs from the index, for a path the index has.
  fn unstaged(&self) -> Option<char> {
    if self.unmerged {
      return Some('U');
    }
    match (self.index.is_some(), self.disk_is_index, self.on_disk()) {
      (true, false, true) if self.index.zip(self.disk.as_ref()).is_some_and(|(index, (mode, _))| kind(index.mode) != kind(*mode)) => {
        Some('T')
      }
      (true, false, true) => Some('M'),
      (true, false, false) => Some('D'),
      _ => None,
    }
  }

  fn on_disk(&self) -> bool {
    self.disk.is_some() || (self.disk_is_index && self.index.is_some())
  }

  fn untracked(&self) -> bool {
    self.index.is_none() && self.disk.is_some() && !self.ignored
  }
}

/// What kind of thing a mode says is there (a file, a link, a commit of another repository),
/// apart from whether it may run: a change of kind is what Git calls a type change
/// (mizchi/newvcs#11: shown as modified).
fn kind(mode: u32) -> u32 {
  mode & 0o170000
}

/// Whether what is at `path` cannot be known: a directory on the way may not be searched, or the
/// file may not be read. Such a file is as the index has it, not gone, as it is left out of a
/// look over the tree (seventeenth round: a staged file in a directory that may not be listed was
/// taken for removed, and its removal committed).
fn unknowable(root: &Path, path: &[u8]) -> bool {
  let full = root.join(std::ffi::OsStr::from_bytes(path));
  match std::fs::symlink_metadata(&full) {
    Err(e) => !matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory),
    Ok(meta) => meta.is_file() && std::fs::File::open(&full).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied),
  }
}

/// The mode and bytes of a file at `path`, if a file (or a link) is there and can be read.
/// Nothing is read beyond a link: where one of the directories on the way is a link, the file is
/// not there (seventeenth round: a staged file was read, and committed, from where the link led).
fn on_disk_as_is(root: &Path, path: &[u8]) -> Option<(u32, std::sync::Arc<Vec<u8>>)> {
  use std::os::unix::fs::PermissionsExt;
  if workspace::link_on_the_way(root, path).is_some() {
    return None;
  }
  let full = root.join(std::ffi::OsStr::from_bytes(path));
  let meta = std::fs::symlink_metadata(&full).ok()?;
  if meta.file_type().is_symlink() {
    let target = std::fs::read_link(&full).ok()?;
    return Some((MODE_LINK, std::sync::Arc::new(target.as_os_str().as_bytes().to_vec())));
  }
  if !meta.is_file() {
    return None;
  }
  let mode = if meta.permissions().mode() & crate::manifest::OWNER_RUNS != 0 { 0o100755 } else { 0o100644 };
  Some((mode, std::sync::Arc::new(std::fs::read(&full).ok()?)))
}

struct Repo {
  ws: Workspace,
  store: Store,
  /// Where the command was run, relative to the workspace root.
  prefix: Vec<u8>,
  /// Held for as long as the repository is open: one writer at a time. A command that only
  /// reads the store from some point on lets go of it there (`let_go`).
  _lock: Option<std::fs::File>,
  /// What the looks at the files so far found of line endings to warn of (`Looked::line_endings`).
  line_endings: std::cell::RefCell<std::collections::BTreeMap<Vec<u8>, &'static str>>,
  /// When the first look at the files began: what a command stages was read then, and a file
  /// changed since is not taken as what was read (`noted_as_read`).
  looked_from: std::cell::Cell<u128>,
  /// Noted files a look found as noted, though not believed by their size and times (changed in
  /// them, or too new to Git's index): noted anew where Git writes its index (`index_written`).
  refreshed: std::cell::RefCell<std::collections::BTreeMap<Vec<u8>, crate::index::Indexed>>,
  /// Files of the workspace's index a look read and found as it has them (`Looked::unsaved`):
  /// noted there where Git writes its index, and not where it does not.
  found_as_indexed: std::cell::RefCell<Vec<(Vec<u8>, crate::index::Indexed)>>,
  /// Whether a look found a file as Git's index has it whose times Git's index had and no longer
  /// held: what makes Git's `diff` write its index (`skip_stat_unmatch`).
  stale: std::cell::Cell<bool>,
  /// Whether a look found the workspace's index not yet said to be about this directory
  /// (`Looked::unnoted`): said where Git writes its index, and not by a command that refuses.
  unnoted: std::cell::Cell<bool>,
  /// Paths this command noted as read (`stage`, `mv`): not looked at again when it writes.
  noted_now: std::cell::RefCell<std::collections::BTreeSet<Vec<u8>>>,
  /// The index as the command found it (`git-staged`), to tell whether it changed.
  staged_then: Vec<u8>,
}

fn out(bytes: &[u8]) {
  crate::output::say(bytes);
}

/// Whether a command may take a lock it does not need, `GIT_OPTIONAL_LOCKS`, which Git reads as a
/// boolean and dies of where it is none.
fn optional_locks() -> Res<bool> {
  match std::env::var("GIT_OPTIONAL_LOCKS") {
    Err(_) => Ok(true),
    Ok(value) => match crate::git::config_bool(&value) {
      Some(locks) => Ok(locks),
      None => fatal(128, format!("fatal: bad boolean environment value '{value}' for 'GIT_OPTIONAL_LOCKS'")),
    },
  }
}

/// Whole seconds of a time in nanoseconds since 1970.
fn seconds(nanos: u128) -> u64 {
  u64::try_from(nanos / 1_000_000_000).unwrap_or(u64::MAX)
}

/// Whether Git's index, written in the second `written`, believes a note by its times: one made of
/// a file that changed in an earlier second (Git compares whole seconds, `is_racy_stat`).
fn settled_by(known: &crate::index::Indexed, written: u64) -> bool {
  known.mtime != 0 && seconds(known.mtime) < written
}

/// A command killed between moving the workspace to a new commit and moving its branch there
/// leaves the branch one step behind, or, for an amend, on the commit that was replaced. Nothing else leaves a branch behind the workspace that is
/// on it, so the move is finished here: otherwise every later commit would be made off the
/// branch, and lost to it at the next switch.
fn caught_up(store: &mut Store, ws: &Workspace) -> Res<()> {
  let head_file = ws.root.join(".nv").join("git-head");
  let Some(name) = std::fs::read_to_string(head_file).ok().and_then(|text| text.trim().strip_prefix("ref: ").map(str::to_string)) else {
    return Ok(());
  };
  let (Some(head), tip) = (ws.head, store.read_ref(&format!("heads/{name}"))) else { return Ok(()) };
  if tip == Some(head) {
    return Ok(());
  }
  // Only forwards, and only along first parents: the commits this workspace made on the branch.
  let mut at = head;
  for _ in 0..4096 {
    let Some(parent) = Commit::parents_of(store, &at)?.first().copied() else { break };
    if Some(parent) == tip {
      store.compare_and_set_ref(&format!("heads/{name}"), tip, head)?;
      store.flush()?;
      return Ok(());
    }
    at = parent;
  }
  // Or sideways, for an amend: the workspace's commit is one it logged after the branch's, in its
  // place, on the same parents.
  if let Some(tip) = tip {
    let logged = ws.operations();
    let last = |id: &Id| logged.iter().rposition(|(_, what, at)| what == "commit" && *at == hex(id));
    if let (Some(replaced), Some(replacing)) = (last(&tip), last(&head))
      && replaced < replacing
      && Commit::parents_of(store, &tip)? == Commit::parents_of(store, &head)?
    {
      store.compare_and_set_ref(&format!("heads/{name}"), Some(tip), head)?;
      store.flush()?;
    }
  }
  Ok(())
}

/// Whether a path is inside nv's own directory, or what would be Git's: never a file of the tree.
fn own_place(path: &[u8]) -> bool {
  let first = path.split(|&b| b == b'/').next().unwrap_or_default();
  first.eq_ignore_ascii_case(b".nv") || first.eq_ignore_ascii_case(b".git")
}

/// Whether a path is inside nv's own directory, or Git's, in the workspace at `root`: as named,
/// or under a name the file system takes for it.
fn own_place_here(root: &Path, path: &[u8]) -> bool {
  use std::os::unix::fs::MetadataExt;
  let first = path.split(|&b| b == b'/').next().unwrap_or_default();
  if first == b".nv" || first == b".git" {
    return true;
  }
  let same = |own: &str| {
    let (named, own) = (std::fs::metadata(root.join(std::ffi::OsStr::from_bytes(first))), std::fs::metadata(root.join(own)));
    matches!((named, own), (Ok(a), Ok(b)) if a.dev() == b.dev() && a.ino() == b.ino())
  };
  own_place(path) && (same(".nv") || same(".git"))
}

impl Repo {
  /// The path an argument names, for a command that takes paths of the tree only.
  /// Git's refusal of a path above the top of the tree: named with the argument it came in, but
  /// for `<rev>:<path>`.
  fn outside(&self, arg: &str, named: bool) -> Fail {
    let said = if named { format!("{arg}: ") } else { String::new() };
    Fail { code: 128, message: format!("fatal: {said}'{arg}' is outside repository at '{}'", self.ws.root.display()) }
  }

  fn inside(&self, arg: &str) -> Res<Vec<u8>> {
    let depth = self.prefix.split(|&b| b == b'/').filter(|p| !p.is_empty()).count() as isize;
    let mut level = depth;
    for part in arg.split('/') {
      match part {
        ".." => level -= 1,
        "" | "." => {}
        _ => level += 1,
      }
      if level < 0 {
        return Err(self.outside(arg, true));
      }
    }
    if arg.starts_with('/') {
      return unsupported(format_args!("{arg}` (an absolute path)"));
    }
    Ok(self.rooted(arg))
  }

  /// `inside`, for the commands whose refusal Git words without the argument in front (`blame`,
  /// `mv`).
  fn inside_unnamed(&self, arg: &str) -> Res<Vec<u8>> {
    self.inside(arg).map_err(|f| if f.code == 128 { self.outside(arg, false) } else { f })
  }

  fn open(start: &Path) -> Res<Repo> {
    Self::open_fetching(start, true)
  }

  /// `fetching`: whether history a server sent without its files has them fetched, for Git's ids
  /// of its commits. A look that names no commit by Git's id does without (a review of
  /// mizchi/newvcs#44: a pull refused over uncommitted changes waited on the server first).
  fn open_fetching(start: &Path, fetching: bool) -> Res<Repo> {
    let start = std::fs::canonicalize(start).map_err(|e| e.to_string())?;
    let mut dir = start.as_path();
    loop {
      if dir.join(".nv").join("workspace").is_file() {
        let _lock = workspace::lock(dir)?;
        let mut ws = Workspace::open(dir)?;
        let mut store = Store::open(&ws.store)?;
        // Git has commits and uncommitted changes and nothing between: snapshots are seen as the latter.
        workspace::fold(&mut store, &mut ws)?;
        caught_up(&mut store, &ws)?;
        // History that came from a server came without the files of commits this workspace never
        // had on disk, and Git's id of a commit is over all of its files. They are fetched once.
        let tip = workspace::ref_as_seen(&ws);
        if fetching && ws.remote.is_some() && [ws.base, tip].iter().flatten().any(|at| store.git_of(at).is_none()) {
          let _ = crate::remote::fetch_for_export(&mut store, &ws);
        }
        let prefix = start.strip_prefix(dir).map(|p| p.as_os_str().as_bytes().to_vec()).unwrap_or_default();
        // Git counts its own objects. Those are the ones here that have a Git id, when the history came from Git.
        let objects = store.git_count().max(store.stats.objects);
        ABBREV.store(abbrev_for(objects), std::sync::atomic::Ordering::Relaxed);
        return Ok(Repo {
          ws,
          store,
          prefix,
          _lock: Some(_lock),
          line_endings: Default::default(),
          looked_from: Default::default(),
          refreshed: Default::default(),
          found_as_indexed: Default::default(),
          stale: Default::default(),
          unnoted: Default::default(),
          noted_now: Default::default(),
          staged_then: std::fs::read(dir.join(".nv").join("git-staged")).unwrap_or_default(),
        });
      }
      match dir.parent() {
        Some(parent) => dir = parent,
        None => return fatal(128, "fatal: not a git repository (or any of the parent directories): .git"),
      }
    }
  }

  /// The workspace is let go of, for a command that from here on only reads the store, which
  /// any number read at once, and may say a great deal (a log): another command need not wait
  /// until somebody has read it all. What it says from here on is written as it comes.
  fn let_go(&mut self) {
    self._lock = None;
    crate::output::let_go();
  }

  /// Whether a name given on the command line is that of something on disk, as Git asks: of the
  /// name itself, a link that leads nowhere included (sixteenth round: it was taken for nothing).
  fn names_on_disk(&self, name: &str) -> bool {
    // A step up is the file system's: `HEAD:d/../a` names no file unless there is a directory
    // `HEAD:d` (twenty-second round: taken as `a`, and the revision printed as a file's name).
    if name.split('/').any(|part| part == "..") {
      let here = self.ws.root.join(std::ffi::OsStr::from_bytes(&self.rooted(".")));
      return std::fs::symlink_metadata(here.join(name)).is_ok();
    }
    let at = self.ws.root.join(std::ffi::OsStr::from_bytes(&self.rooted(name)));
    // Written with a slash at its end, as the file system reads it: a directory, or nothing.
    if name.ends_with('/') && !self.rooted(name).is_empty() {
      return std::fs::metadata(at).is_ok_and(|meta| meta.is_dir());
    }
    std::fs::symlink_metadata(at).is_ok()
  }

  fn meta(&self, name: &str) -> PathBuf {
    self.ws.root.join(".nv").join(name)
  }

  /// The branch HEAD is on, if it is on one.
  fn branch(&self) -> Option<String> {
    let text = std::fs::read_to_string(self.meta("git-head")).ok()?;
    text.trim().strip_prefix("ref: ").map(str::to_string)
  }

  /// The branch of `origin` this branch follows, if it follows one: the branch of its own name
  /// where it was cloned or made from that, another where it was made from another. One line a
  /// branch in `git-upstream`: its name, and after a tab the name of origin's where that differs.
  fn followed(&self, branch: &str) -> Option<String> {
    let text = std::fs::read_to_string(self.meta("git-upstream")).ok()?;
    text.lines().find_map(|line| match line.split_once('\t') {
      Some((ours, theirs)) => (ours == branch).then(|| theirs.to_string()),
      None => (line == branch).then(|| branch.to_string()),
    })
  }

  fn follows(&self, branch: &str) -> bool {
    self.followed(branch).is_some()
  }

  fn set_follows(&self, branch: &str) -> Res<()> {
    self.set_follows_as(branch, branch)
  }

  fn set_follows_as(&self, branch: &str, theirs: &str) -> Res<()> {
    if let Some((name, Some(text))) = self.follows_noted_as(branch, theirs) {
      crate::write_whole(&self.meta(&name), text)?;
    }
    Ok(())
  }

  /// `git-upstream` without the line of this branch.
  fn upstreams_but(&self, branch: &str) -> String {
    let text = std::fs::read_to_string(self.meta("git-upstream")).unwrap_or_default();
    text.lines().filter(|line| line.split_once('\t').map_or(*line, |(ours, _)| ours) != branch).map(|line| format!("{line}\n")).collect()
  }

  /// The branch follows nothing any more: it is being deleted.
  fn unfollow(&self, branch: &str) -> Res<()> {
    if self.follows(branch) {
      crate::write_whole(&self.meta("git-upstream"), self.upstreams_but(branch))?;
    }
    Ok(())
  }

  /// `set_follows`, as a note of Git's state for a move to write.
  fn follows_noted(&self, branch: &str) -> Option<(String, Option<Vec<u8>>)> {
    self.follows_noted_as(branch, branch)
  }

  /// `set_follows_as`, as a note of Git's state for a move to write.
  fn follows_noted_as(&self, branch: &str, theirs: &str) -> Option<(String, Option<Vec<u8>>)> {
    if self.followed(branch).as_deref() == Some(theirs) {
      return None;
    }
    let mut text = self.upstreams_but(branch);
    text.push_str(&if theirs == branch { format!("{branch}\n") } else { format!("{branch}\t{theirs}\n") });
    Some(("git-upstream".to_string(), Some(text.into_bytes())))
  }

  /// The branch of origin's that a name to start a branch from is, where it is that and nothing
  /// else: Git has a branch made from one follow it.
  fn origins_branch(&self, start: &str) -> Option<String> {
    let name = ["refs/remotes/origin/", "remotes/origin/", "origin/"].iter().find_map(|prefix| start.strip_prefix(prefix))?;
    let found = self.all_named(start);
    (!found.is_empty() && found.iter().all(|(kind, _)| *kind == Named::Remote)).then(|| name.to_string())
  }

  fn set_branch(&self, name: &str) -> Res<()> {
    crate::write_whole(&self.meta("git-head"), format!("ref: {name}\n"))?;
    Ok(())
  }

  /// `set_branch`, as a note of Git's state for a move to write.
  fn branch_noted(name: &str) -> (String, Option<Vec<u8>>) {
    ("git-head".to_string(), Some(format!("ref: {name}\n").into_bytes()))
  }

  fn branch_tip(&self, name: &str) -> Option<Id> {
    self.store.read_ref(&format!("heads/{name}"))
  }

  fn branches(&self) -> Vec<String> {
    self.store.refs_under("heads").into_iter().map(|(name, _)| name).collect()
  }

  /// Move the branch HEAD is on from `before` to `to`. Nothing to move when HEAD is on no branch.
  fn advance(&mut self, before: Option<Id>, to: Id) -> Res<()> {
    if let Some(name) = self.branch() {
      let expected = self.branch_tip(&name);
      if expected != before || !self.store.compare_and_set_ref(&format!("heads/{name}"), expected, to)? {
        return fatal(128, format!("fatal: branch '{name}' moved while this command ran"));
      }
    }
    Ok(())
  }

  fn config(&self, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(self.meta("git-config")).ok()?;
    text.lines().rev().find_map(|l| l.split_once('=').filter(|(k, _)| same_key(k, key)).map(|(_, v)| v.to_string()))
  }

  /// The index, as far as it differs from HEAD: for each path that was
  /// added, removed or moved, the entry a commit would now record (`None`
  /// for no file). Every other path is in the index as HEAD has it.
  fn staged(&self) -> Staged {
    let mut staged = staged_of(&self.ws.root);
    // A commit killed once it was the head and before it let go of what it staged: what is the
    // index's now is no staging (eighteenth round: a `switch` carried it to another branch as
    // staged, and the next commit there put this branch's edits on it).
    if !staged.is_empty() && self.ws.index_ahead() {
      let index = self.ws.load_index();
      staged.retain(|path, entry| index.get(path).map(|known| known.entry) != *entry);
    }
    staged
  }

  /// The paths a merge could not settle, until each is added; and those a pull with --rebase
  /// held out of the commit it stopped at, until each is added (eighth pass: one settled to the
  /// other writer's version was taken as added, and `commit` ended the stop with nothing added).
  fn unmerged(&self) -> std::collections::BTreeSet<Vec<u8>> {
    // A commit killed once it was the head was made with nothing unmerged, whatever note it left.
    let mut paths: std::collections::BTreeSet<Vec<u8>> = if self.ws.index_ahead() {
      Default::default()
    } else {
      std::fs::read_to_string(self.meta("git-unmerged")).unwrap_or_default().lines().filter_map(unhex).collect()
    };
    if let Some((id, held)) = workspace::stopped_at(&self.ws.root) {
      let settled = self.settled(&id);
      paths.extend(held.into_iter().filter(|path| !settled.contains(path)));
    }
    paths
  }

  /// Of the files held out of the commit `id`, those added since: the note names the commit, so
  /// that it is not taken for another stop's.
  fn settled(&self, id: &Id) -> std::collections::BTreeSet<Vec<u8>> {
    let text = std::fs::read_to_string(self.meta("git-settled")).unwrap_or_default();
    let mut lines = text.lines();
    match lines.next() == Some(hex(id).as_str()) {
      true => lines.filter_map(unhex).collect(),
      false => Default::default(),
    }
  }

  fn set_unmerged(&self, paths: &std::collections::BTreeSet<Vec<u8>>) -> Res<()> {
    for (name, text) in self.unmerged_noted(paths) {
      if let Some(text) = text {
        crate::write_whole(&self.meta(&name), text)?;
      }
    }
    Ok(())
  }

  /// `set_unmerged`, as notes of Git's state for a move to write.
  fn unmerged_noted(&self, paths: &std::collections::BTreeSet<Vec<u8>>) -> Vec<(String, Option<Vec<u8>>)> {
    let mut noted = Vec::new();
    let held = workspace::stopped_at(&self.ws.root);
    let held_paths: std::collections::BTreeSet<&Vec<u8>> = held.iter().flat_map(|(_, paths)| paths).collect();
    if let Some((id, held)) = &held {
      let settled: String = held.iter().filter(|path| !paths.contains(*path)).map(|p| format!("{}\n", hex(p))).collect();
      noted.push(("git-settled".to_string(), Some(format!("{}\n{settled}", hex(id)).into_bytes())));
    }
    let text: String = paths.iter().filter(|path| !held_paths.contains(path)).map(|p| format!("{}\n", hex(p))).collect();
    noted.push(("git-unmerged".to_string(), Some(text.into_bytes())));
    noted
  }

  /// What `add` read each file it staged as, with its size and times then: believed at the commit
  /// for a file still as it was (`workspace::still_as`), so that the file is not read again. Only
  /// in the boot of the machine the note was written in, as the index's own times are
  /// (`Index::of_another_boot`): what the file system said of a file before the machine went down
  /// may have been on the disk without its bytes (twenty-eighth round: the note said nothing of
  /// when it was written, and vouched for a file across a crash).
  ///
  /// The notes are Git's index's stat data of the files that differ from HEAD, and of files of
  /// HEAD's that Git's index does not yet believe (`index_written`). With them is when Git's index
  /// was last written, in whole seconds: a note of a file that changed in that second or after is
  /// not believed, and the file is read, as Git reads a racily clean entry (thirty-first round).
  fn read_as(&self) -> std::collections::BTreeMap<Vec<u8>, crate::index::Indexed> {
    self.notes().0
  }

  /// `read_as`, and when Git's index was last written, in seconds since 1970.
  fn notes(&self) -> Notes {
    let file = self.meta("git-read-as");
    let text = std::fs::read_to_string(&file).unwrap_or_default();
    let mut noted = std::collections::BTreeMap::new();
    let mut lines = text.lines().peekable();
    let then = lines.peek().and_then(|line| line.strip_prefix("boot ")).map(str::to_string);
    if then.is_some() {
      lines.next();
    }
    // Written by an nv that did not say when: when the note was written.
    let written = match lines.peek().and_then(|line| line.strip_prefix("written ")).map(str::parse::<u64>) {
      Some(Ok(seconds)) => {
        lines.next();
        seconds
      }
      _ => std::fs::metadata(&file)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs()),
    };
    if let Some(now) = crate::boot_id()
      && then.as_deref() != Some(now.as_str())
    {
      return (noted, written);
    }
    for line in lines {
      let mut fields = line.split(' ');
      let mut next = || fields.next().unwrap_or_default();
      let (path, size, mtime, ctime, mode, id) = (next(), next(), next(), next(), next(), next());
      let (Some(path), Ok(size), Ok(mtime), Ok(ctime), Ok(mode), Some(id)) = (
        unhex(path),
        size.parse(),
        mtime.parse(),
        ctime.parse(),
        u32::from_str_radix(mode, 8),
        unhex(id).and_then(|id| Id::try_from(id).ok()),
      ) else {
        continue;
      };
      noted.insert(path, crate::index::Indexed { entry: Entry { mode, id }, size, mtime, ctime });
    }
    (noted, written)
  }

  /// Whether Git's index believes, by its stat data, that the file at `path` is `entry`: noted
  /// so, still as noted, and noted as changed before the second Git's index was written in.
  fn believes(&self, notes: &Notes, path: &[u8], entry: Entry) -> bool {
    notes.0.get(path).is_some_and(|k| {
      k.entry == entry
        && settled_by(k, notes.1)
        && workspace::still_as(&self.ws.root, &self.ws.root.join(std::ffi::OsStr::from_bytes(path)), k)
    })
  }

  /// Whether the file at `path`, read as its rules of line endings store it now, is `entry`. The
  /// rules are read once for all the files a command reads so, while what is staged stays as it
  /// is (a review of the thirty-first round's pull request: each file read every staged entry
  /// again for its first CRLF).
  fn reads_as(&self, path: &[u8], entry: Entry, eols: &mut Option<crate::eol::Eols>) -> bool {
    match on_disk_as_is(&self.ws.root, path) {
      Some((mode, bytes)) if crate::manifest::same_mode(mode, entry.mode) => {
        let stored = match mode {
          MODE_LINK => None,
          _ => eols.get_or_insert_with(|| crate::eol::Eols::of_workspace(&self.ws.root, &self.store.dir)).to_store_at(
            path,
            &bytes,
            Some(entry.id),
          ),
        };
        crate::store::object_id(Kind::Blob, stored.as_deref().unwrap_or(&bytes)) == entry.id
      }
      _ => false,
    }
  }

  /// Git writes its index here. Of what it notes, files read and found as it has them are noted
  /// with their times now (`refreshed`, `found_as_indexed`); a file noted as changed in the second
  /// the index was last written or after (racily clean), and not looked at by this command, is
  /// read now, and where it is no longer what is noted it is never again believed by its times
  /// (Git's `ce_smudge_racily_clean_entry`). The index's time is then now: a file that last
  /// changed in an earlier second is believed from here on. Notes of HEAD's files go to the
  /// workspace's index once believed. `always`: whether Git writes its index whatever changed;
  /// otherwise only where something did (`SKIP_IF_UNCHANGED`).
  fn index_written(&self, always: bool) -> Res<()> {
    let (mut notes, written) = self.notes();
    let before = notes.clone();
    let refreshed = self.refreshed.take();
    let found = self.found_as_indexed.take();
    let noted_now = self.noted_now.take();
    let changed = !refreshed.is_empty()
      || !found.is_empty()
      || !noted_now.is_empty()
      || std::fs::read(self.meta("git-staged")).unwrap_or_default() != self.staged_then;
    if !always && !changed {
      return Ok(());
    }
    let now = seconds(workspace::now_nanos());
    let full = |path: &[u8]| self.ws.root.join(std::ffi::OsStr::from_bytes(path));
    let mut eols = None;
    for (path, known) in notes.iter_mut() {
      if noted_now.contains(path) || refreshed.contains_key(path) || (known.mtime != 0 && seconds(known.mtime) < written) {
        continue;
      }
      // Noted with no time (it changed within moments of being read): noted again where it is
      // what was noted, as Git takes a racily clean file that is.
      if known.mtime == 0 {
        let began = workspace::now_nanos();
        if self.reads_as(path, known.entry, &mut eols) {
          *known = workspace::noted_as_read(&full(path), known.entry, began);
        }
      } else if workspace::still_as(&self.ws.root, &full(path), known) && !self.reads_as(path, known.entry, &mut eols) {
        known.mtime = 0;
      }
    }
    notes.extend(refreshed);
    let staged = self.staged();
    let index = self.ws.load_index();
    let mut settled = Vec::new();
    for (path, known) in found {
      if staged.contains_key(&path) || known.mtime == 0 {
        continue;
      }
      if seconds(known.mtime) < now {
        notes.remove(&path);
        settled.push((path, known));
      } else {
        notes.insert(path, known);
      }
    }
    // A note of a file of HEAD's is kept while Git's index does not yet believe it, and the file
    // is as noted; believed, it is the workspace's index's to say.
    notes.retain(|path, known| {
      match staged.get(path) {
        Some(entry) => return *entry == Some(known.entry),
        None if index.get(path).map(|i| i.entry) != Some(known.entry) => return false,
        None => {}
      }
      if known.mtime == 0 || !workspace::still_as(&self.ws.root, &full(path), known) {
        return false;
      }
      if seconds(known.mtime) < now {
        settled.push((path.clone(), *known));
        return false;
      }
      true
    });
    workspace::note_found(&self.ws, &settled)?;
    if self.unnoted.take() {
      workspace::note_place(&self.ws)?;
    }
    let racy = notes.values().any(|k| k.mtime != 0 && seconds(k.mtime) >= written);
    if notes != before || (racy && written < now) {
      self.write_notes(&notes, now)?;
    }
    Ok(())
  }

  /// Notes of what files were staged as (`read_as`), written by a command as it stages them; when
  /// Git's index was written is said by `index_written`.
  fn set_read_as(&self, noted: &std::collections::BTreeMap<Vec<u8>, crate::index::Indexed>) -> Res<()> {
    self.write_notes(noted, self.notes().1)
  }

  fn write_notes(&self, noted: &std::collections::BTreeMap<Vec<u8>, crate::index::Indexed>, written: u64) -> Res<()> {
    let boot = crate::boot_id().map(|now| format!("boot {now}\n")).unwrap_or_default();
    let text: String = std::iter::once(boot)
      .chain(std::iter::once(format!("written {written}\n")))
      .chain(
        noted.iter().map(|(path, k)| format!("{} {} {} {} {:o} {}\n", hex(path), k.size, k.mtime, k.ctime, k.entry.mode, hex(&k.entry.id))),
      )
      .collect();
    crate::write_whole(&self.meta("git-read-as"), text)?;
    Ok(())
  }

  /// Whether files are noted unmerged: during a merge, and after `checkout -b` left one behind
  /// with its files unmerged (twenty-third round: they could then never be added).
  fn notes_unmerged(&self) -> bool {
    self.merging().is_some() || self.meta("git-unmerged").exists()
  }

  /// The commit whose Git id is `oid`, deriving the Git ids of what this workspace stands on and
  /// what it last saw of the ref where they are not known yet: commits a fetch or a sync brought
  /// have none until something asks (fifty-ninth round: a commit fetched was "not a valid object
  /// name" by its id until `origin/main` had been named once).
  fn of_git_derived(&mut self, oid: &crate::store::GitOid) -> Option<Id> {
    if let Some(id) = self.store.of_git(oid) {
      return Some(id);
    }
    let tips: Vec<Id> = [self.ws.head, self.ws.base, self.ws.pushed, workspace::ref_as_seen(&self.ws)].into_iter().flatten().collect();
    for tip in tips {
      if crate::git::git_id_of(&mut self.store, &tip).is_ok()
        && let Some(id) = self.store.of_git(oid)
      {
        return Some(id);
      }
    }
    crate::git::by_git_id(&mut self.store, oid)
  }

  /// The merge under way, if one stopped for conflicts: the commit being merged in, and the message its commit will carry.
  fn merging(&self) -> Option<(Id, String)> {
    // A commit killed once it was the head concluded the merge, whatever note it left.
    if self.ws.index_ahead() {
      return None;
    }
    let text = std::fs::read_to_string(self.meta("git-merge")).ok()?;
    let (id, message) = text.split_once('\n')?;
    Some((unhex(id).and_then(|b| Id::try_from(b).ok())?, message.to_string()))
  }

  fn end_merge(&self) {
    let _ = std::fs::remove_file(self.meta("git-merge"));
    let _ = std::fs::remove_file(self.meta("git-unmerged"));
  }

  /// What a `git reset` that leaves the files (`mode`: `soft` or `mixed`) is to make of HEAD and
  /// the staging, written before it writes either (`workspace::resetting`).
  fn note_reset(&self, mode: &str, was: Option<Id>, target: Option<Id>, staged: &Staged) -> Res<()> {
    let id = |at: Option<Id>| at.map_or("-".to_string(), |at| hex(&at));
    let branch = self.branch().map_or("-".to_string(), |name| hex(name.as_bytes()));
    let (_, staging) = Repo::staged_noted(staged);
    let mut text = format!("{mode}\n{}\n{}\n{branch}\n", id(was), id(target)).into_bytes();
    text.extend(staging.unwrap_or_default());
    crate::write_whole(&workspace::resetting(&self.ws), text)?;
    crate::limits::die_at("reset-noted");
    Ok(())
  }

  /// The `git reset` noted, as its mode (`soft`, `mixed`), the commit it left and the one it goes to.
  fn noted_reset(&self) -> Option<(String, Option<Id>, Option<Id>)> {
    let text = std::fs::read_to_string(workspace::resetting(&self.ws)).ok()?;
    let mut lines = text.splitn(4, '\n');
    let mode = lines.next()?.to_string();
    let id = |line: Option<&str>| line.filter(|l| *l != "-").and_then(unhex).and_then(|b| Id::try_from(b).ok());
    Some((mode, id(lines.next()), id(lines.next())))
  }

  /// Whether `git reset <args>` is the reset noted and cut short before HEAD moved: the same mode,
  /// and from where HEAD still is, to the same commit. Finishing that one is all of it (ninety-
  /// seventh round: run again, as a killed command is, it finished the one cut short and then
  /// went back as far again).
  fn is_noted_reset(&mut self, args: &[&str]) -> bool {
    let Some((mode, was, target)) = self.noted_reset() else { return false };
    let asked = args.iter().rev().find(|a| ["--hard", "--soft", "--mixed"].contains(a)).copied().unwrap_or("--mixed");
    if asked.trim_start_matches("--") != mode || self.ws.head != was || args.contains(&"--") {
      return false;
    }
    let given = positional("reset", args);
    let to = match given.as_slice() {
      [] => self.ws.head,
      [spec] => self.resolve(spec).ok(),
      _ => return false,
    };
    to.is_some() && to == target
  }

  /// Make the `git reset` noted, from where it was cut short or from its start: whatever of it was
  /// written is written again as it was meant. `false` where none is noted. A note HEAD has moved
  /// on from since (to neither the commit it left nor the one it went to) is given up.
  fn finish_reset(&mut self) -> Res<bool> {
    let noted = workspace::resetting(&self.ws);
    let Ok(text) = std::fs::read_to_string(&noted) else { return Ok(false) };
    let mut lines = text.splitn(5, '\n');
    let mode = lines.next().unwrap_or_default().to_string();
    let id = |line: Option<&str>| line.filter(|l| *l != "-").and_then(unhex).and_then(|b| Id::try_from(b).ok());
    let (was, target) = (id(lines.next()), id(lines.next()));
    let branch = lines.next().filter(|l| *l != "-").and_then(unhex).and_then(|b| String::from_utf8(b).ok());
    let staging = lines.next().unwrap_or_default().as_bytes().to_vec();
    if self.ws.head != was && self.ws.head != target {
      let _ = std::fs::remove_file(&noted);
      eprintln!("nv: a `git reset` cut short here was given up: HEAD has moved since, and what is staged is as it left it");
      return Ok(true);
    }
    let staged_at = self.meta("git-staged");
    if mode == "soft" {
      // The index first, as the files do not move: killed before HEAD moved, what is staged is
      // HEAD's own, and nothing is lost of it (ninetieth round: HEAD moved first, and killed then,
      // the reset was a mixed one, and the commit made again left out the files it added).
      crate::write_whole(&staged_at, &staging)?;
      crate::limits::die_at("soft-reset-between");
      if self.ws.head != target {
        workspace::move_head(&mut self.store, &mut self.ws, target)?;
      }
    } else {
      if self.ws.head != target {
        workspace::move_head(&mut self.store, &mut self.ws, target)?;
      }
      crate::limits::die_at("mixed-reset-between");
      crate::write_whole(&staged_at, &staging)?;
      // The index is the commit's again: nothing is unmerged, and no merge is under way.
      self.end_merge();
    }
    if let (Some(name), Some(target)) = (branch, target) {
      let tip = self.branch_tip(&name);
      if tip == was || tip == Some(target) {
        self.store.set_ref(&format!("heads/{name}"), target)?;
      }
    }
    crate::limits::die_at("reset-written");
    let _ = std::fs::remove_file(&noted);
    Ok(true)
  }

  fn set_staged(&self, staged: &Staged) -> Res<()> {
    let staged = self.one_kind_per_name(staged);
    if let (name, Some(text)) = Repo::staged_noted(&staged) {
      crate::write_whole(&self.meta(&name), text)?;
    }
    Ok(())
  }

  /// The index holds a name as a file or as a directory, never both. A file newly staged at a
  /// path takes the place of a file at one of its directories and of every file below it, as an
  /// entry added to Git's index replaces those (sixteenth round: `mv c b` where the file `b` had
  /// become a directory kept `b` beside `b/c`, and the commit after `add -A` lost `b/c`; a
  /// directory become a file and added by a pattern kept the files below it, and the commit had
  /// none). What is newly staged is what differs from the index as it was written last: the
  /// paths this command staged, and nothing else is looked at.
  fn one_kind_per_name(&self, staged: &Staged) -> Staged {
    let before = self.staged();
    let new: Vec<Vec<u8>> =
      staged.iter().filter(|(path, entry)| entry.is_some() && before.get(*path) != Some(entry)).map(|(path, _)| path.clone()).collect();
    if new.is_empty() {
      return staged.clone();
    }
    let index = self.ws.load_index();
    let mut staged = staged.clone();
    // Out of the index: an entry of HEAD's is staged as removed, one only staged is dropped.
    let drop = |staged: &mut Staged, path: &[u8]| {
      if index.get(path).is_some() {
        staged.insert(path.to_vec(), None);
      } else {
        staged.remove(path);
      }
    };
    let held = |staged: &Staged, path: &[u8]| match staged.get(path) {
      Some(entry) => entry.is_some(),
      None => index.get(path).is_some(),
    };
    for path in new {
      // Dropped already by one staged after it, in this same command: the later one stands.
      if !staged.get(&path).is_some_and(|entry| entry.is_some()) {
        continue;
      }
      for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
        if held(&staged, &path[..at]) {
          drop(&mut staged, &path[..at]);
        }
      }
      let prefix = [path.as_slice(), b"/"].concat();
      let below: Vec<Vec<u8>> = staged
        .range(prefix.clone()..)
        .take_while(|(p, _)| p.starts_with(&prefix))
        .filter(|(_, entry)| entry.is_some())
        .map(|(p, _)| p.clone())
        .chain(index.paths_under(&path).into_iter().filter(|p| !staged.contains_key(p)))
        .collect();
      for p in below {
        drop(&mut staged, &p);
      }
    }
    staged
  }

  /// `set_staged`, as a note of Git's state for a move to write.
  fn staged_noted(staged: &Staged) -> (String, Option<Vec<u8>>) {
    let mut text = String::new();
    for (path, entry) in staged {
      text.push_str(&match entry {
        Some(entry) => format!("{} {:o} {}\n", hex(path), entry.mode, hex(&entry.id)),
        None => format!("{} -\n", hex(path)),
      });
    }
    ("git-staged".to_string(), Some(text.into_bytes()))
  }

  /// `advance`, as a branch for a move to move: refused now if the branch is not where it was.
  fn advance_noted(&self, before: Option<Id>, to: Id) -> Res<Option<workspace::Moving>> {
    let Some(name) = self.branch() else { return Ok(None) };
    if self.branch_tip(&name) != before {
      return fatal(128, format!("fatal: branch '{name}' moved while this command ran"));
    }
    Ok(Some((format!("heads/{name}"), Some(before), to)))
  }

  /// The path given after `<rev>:`, from the top, once it is found to be one Git looks for; or
  /// what Git says of it. Taken as written, unless it begins with `./` or `../`: one slash may end
  /// it, and no part of it is empty or `.` (twenty-second round: `HEAD:d//a` was found as `d/a`).
  fn tree_path(&self, rev: &str, given: &str) -> Res<Vec<u8>> {
    let missing = || Fail { code: 128, message: format!("fatal: path '{given}' does not exist in '{rev}'") };
    // Git asks the file system of the path as written, from the top: one that begins with `/` is
    // looked for where it says (seventy-ninth round: a file `/a.txt` left at the root of the
    // machine changed what Git said, and nv said otherwise).
    let on_disk = || std::fs::symlink_metadata(self.ws.root.join(given)).is_ok();
    if given.starts_with('/') {
      return Err(if on_disk() {
        Fail { code: 128, message: format!("fatal: path '{given}' exists on disk, but not in '{rev}'") }
      } else {
        missing()
      });
    }
    if given.starts_with("./") || given.starts_with("../") {
      self.inside(given).map_err(|f| if f.code == 128 { self.outside(given, false) } else { f })?;
    } else {
      let parts = given.strip_suffix('/').unwrap_or(given);
      if !parts.is_empty() && parts.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return if on_disk() {
          Err(Fail { code: 128, message: format!("fatal: path '{given}' exists on disk, but not in '{rev}'") })
        } else {
          Err(missing())
        };
      }
    }
    Ok(self.rooted_from_top(given))
  }

  /// A path given on the command line, relative to the workspace root.
  /// A path given after `<rev>:`, which Git reads from the top of the tree unless it begins with `./`.
  fn rooted_from_top(&self, path: &str) -> Vec<u8> {
    if path.starts_with("./") || path.starts_with("../") {
      return self.rooted(path);
    }
    path.trim_matches('/').as_bytes().to_vec()
  }

  /// Git's id of the commit of another repository (a gitlink) that `<rev>:<path>` names, if it
  /// names one: what `rev-parse` prints of it, and what other commands find is in no store here
  /// (thirty-second round: it was "not in 'HEAD'"). The path is held to what `resolve_any` holds
  /// it to before it is put in order, and one ended by `/` names a directory, which a gitlink is
  /// not (a review of the thirty-second round's pull request: `HEAD:/sm` and `HEAD:d//sub` were
  /// found).
  fn gitlink_named(&mut self, spec: &str) -> Option<String> {
    let (rev, given) = spec.split_once(':').filter(|(rev, _)| !rev.is_empty())?;
    let commit = self.resolve(rev).ok()?;
    let path = self.tree_path(rev, given).ok().filter(|_| !given.ends_with('/'))?;
    let root = root_of(&mut self.store, &commit).ok()??;
    let entry = crate::manifest::lookup(&mut self.store, root, &path).ok()??;
    (entry.mode == MODE_GITLINK).then(|| hex(&entry.id[..20]))
  }

  /// Git's id of any object: a commit, a tag, a directory or a file.
  fn object_oid(&mut self, id: &Id) -> Res<String> {
    Ok(match self.store.kind_of(id)? {
      Some(Kind::Tree) => self.tree_oid(Some(*id))?,
      Some(Kind::Blob) => hex(&crate::git::git_blob_of(&mut self.store, id, &mut |_, _| Ok(()))?),
      _ => self.git_oid(id)?,
    })
  }

  fn rooted(&self, arg: &str) -> Vec<u8> {
    let mut parts: Vec<&[u8]> = self.prefix.split(|&b| b == b'/').filter(|p| !p.is_empty()).collect();
    for part in arg.as_bytes().split(|&b| b == b'/') {
      match part {
        b"" | b"." => {}
        b".." => {
          parts.pop();
        }
        other => parts.push(other),
      }
    }
    parts.join(&b'/')
  }

  /// Git's id for a commit or an annotated tag.
  fn git_oid(&mut self, id: &Id) -> Res<String> {
    Ok(hex(&crate::git::git_id_of(&mut self.store, id)?))
  }

  fn tree_oid(&mut self, dir: Option<Id>) -> Res<String> {
    let mut memo = TreeMemo::default();
    Ok(hex(&git_tree_of(&mut self.store, dir, &mut memo, &mut |_, _| Ok(()))?))
  }

  fn blob_oid(&mut self, id: &Id) -> Res<String> {
    Ok(hex(&self.blob_id(id)?))
  }

  /// Git's id of a blob, as its twenty bytes.
  fn blob_id(&mut self, id: &Id) -> Res<crate::store::GitOid> {
    if let Some(oid) = self.store.git_of(id) {
      return Ok(oid);
    }
    let bytes = self.store.get(id)?.ok_or_else(|| "a blob is missing from the store".to_string())?;
    let oid = git_hash("blob", &bytes);
    self.store.map_git(Kind::Blob, *id, oid)?;
    Ok(oid)
  }

  /// `origin/<ref>` (or `origin`) where the workspace pushes to a ref of nv's: the ref's tip as
  /// the workspace last saw it, from a sync, a push or a fetch.
  fn ref_tip(&self, name: &str) -> Option<Id> {
    let ref_name = self.ws.remote_ref.as_deref().filter(|_| self.ws.remote.is_some())?;
    let name = name.strip_prefix("refs/").unwrap_or(name);
    let name = name.strip_prefix("remotes/").unwrap_or(name);
    let named = name == "origin" || name == "origin/HEAD" || name.strip_prefix("origin/") == Some(ref_name);
    if named { crate::workspace::ref_as_seen(&self.ws) } else { None }
  }

  /// A ref by the name it is given, looked for in Git's order: `refs/<name>`, then a tag, a
  /// branch and a branch of a remote's (third pass: a tag and a branch of one name was the
  /// branch). Where more than one is found, Git's warning says so, and the first is taken.
  fn named(&self, name: &str) -> Option<(Named, Id)> {
    let found = self.all_named(name);
    if found.len() > 1 {
      ambiguous(name);
    }
    found.into_iter().next()
  }

  /// Every ref a name is found as, in Git's order.
  fn all_named(&self, name: &str) -> Vec<(Named, Id)> {
    let remote = |rest: &str| {
      let rest = rest.to_string();
      self.ref_tip(&rest).or_else(|| self.store.read_ref(&format!("remotes/{rest}"))).map(|tip| (Named::Remote, tip))
    };
    let of_kind = |rest: &str| -> Option<(Named, Id)> {
      if let Some(branch) = rest.strip_prefix("heads/") {
        self.branch_tip(branch).map(|tip| (Named::Branch, tip))
      } else if let Some(tag) = rest.strip_prefix("tags/") {
        self.store.read_ref(&format!("tags/{tag}")).map(|tip| (Named::Tag, tip))
      } else if let Some(rest) = rest.strip_prefix("remotes/") {
        remote(rest)
      } else {
        None
      }
    };
    if let Some(rest) = name.strip_prefix("refs/") {
      return of_kind(rest).into_iter().collect();
    }
    [
      of_kind(name),
      self.store.read_ref(&format!("tags/{name}")).map(|tip| (Named::Tag, tip)),
      self.branch_tip(name).map(|tip| (Named::Branch, tip)),
      remote(name),
    ]
    .into_iter()
    .flatten()
    .collect()
  }

  /// A branch by the shortest name that finds it and nothing else, as Git shortens one.
  fn short_branch(&self, branch: &str) -> String {
    // Found as the branch and nothing else: not a ref by a full name (`refs/tags/y`), and not the
    // name of a remote, whose HEAD Git finds by it (fifth pass: `origin`, `refs/tags/y`).
    let found = self.all_named(branch);
    let a_remote = !self.store.refs_under(&format!("remotes/{branch}")).is_empty();
    if found.len() == 1 && found[0].0 == Named::Branch && !branch.starts_with("refs/") && !a_remote {
      branch.to_string()
    } else {
      format!("heads/{branch}")
    }
  }

  /// A commit named the way Git names them: `HEAD`, a branch, a tag, a full id, with `^` and `~N` after.
  fn resolve(&mut self, spec: &str) -> Res<Id> {
    let id = self.resolve_any(spec)?;
    // A tree or a file named where a commit is meant is refused, not read as a commit and found
    // damaged (second pass: "a commit object is cut short", of a store `fsck` passes).
    // So is one an annotated tag names, which Git makes of a tree or a file it is given
    // (thirty-second round: such a tag was read as a commit, "cut short").
    let peeled = crate::git::peel(&mut self.store, id)?;
    if matches!(self.store.kind_of(&peeled)?, Some(Kind::Tree | Kind::Blob)) {
      return Err(Fail { code: UNSUPPORTED, message: format!("nv: a tree or a file (`{spec}`) where a commit is meant is not supported") });
    }
    Ok(peeled)
  }

  /// The same, but an annotated tag named and not stepped from is the tag itself.
  fn resolve_any(&mut self, spec: &str) -> Res<Id> {
    let unknown = || Fail { code: 128, message: unknown_revision(spec) };
    // Two dots between two names is a range; after a colon they are part of a path.
    if spec.split(':').next().is_some_and(|rev| rev.contains("..")) {
      return Err(Fail {
        code: UNSUPPORTED,
        message: format!(
          "nv: a range of commits (`{spec}`) is not supported here: name one commit, or see `nv pending` for what is not pushed"
        ),
      });
    }
    if spec.contains("@{") {
      return unsupported_revision(spec, "where a ref was before");
    }
    if spec.starts_with(":/") || spec.contains("^{/") || (spec.starts_with(':') && spec[1..].starts_with(|c: char| c.is_ascii_digit())) {
      return unsupported_revision(spec, "a commit found by its message, or a stage of the index");
    }
    // `<rev>:<path>` is what that commit has at the path: a file or a directory.
    if let Some((rev, path)) = spec.split_once(':') {
      if rev.is_empty() {
        return unsupported_revision(spec, "what the index has at a path");
      }
      let commit = self.resolve(rev)?;
      let given = path;
      let path = self.tree_path(rev, given)?;
      // One written from where the command is run is named from the top, as Git names it
      // (thirty-second round: `HEAD:./nope` from `d` was `./nope`, where Git says `d/nope`).
      let named = if given.starts_with("./") || given.starts_with("../") {
        let slash = if given.ends_with('/') && !path.is_empty() { "/" } else { "" };
        format!("{}{slash}", String::from_utf8_lossy(&path))
      } else {
        given.to_string()
      };
      let missing = || Fail { code: 128, message: format!("fatal: path '{named}' does not exist in '{rev}'") };
      let root = match root_of(&mut self.store, &commit)? {
        Some(root) => root,
        None if path.is_empty() => return unsupported_revision(spec, EMPTY_TREE_OF_A_COMMIT),
        None => return Err(missing()),
      };
      if path.is_empty() {
        return Ok(root);
      }
      // Ended by `/`, it names a directory and nothing else, in the commit and on disk (a review
      // of the thirty-second round's pull request: `HEAD:a/` was the file `a`).
      let mut on_disk = self.ws.root.join(std::ffi::OsStr::from_bytes(&path)).into_os_string();
      if given.ends_with('/') {
        on_disk.push("/");
      }
      return match crate::manifest::lookup(&mut self.store, root, &path)? {
        Some(entry) if given.ends_with('/') && !entry.is_dir() => match std::fs::symlink_metadata(&on_disk) {
          Ok(_) => Err(Fail { code: 128, message: format!("fatal: path '{named}' exists on disk, but not in '{rev}'") }),
          Err(_) => Err(missing()),
        },
        Some(entry) if entry.mode != crate::manifest::MODE_GITLINK => Ok(entry.id),
        // Another repository's commit is named, and is in no store here: Git finds its id and
        // then no object (`gitlink_named` has the id, for the commands that print it).
        Some(_) => Err(Fail { code: 128, message: format!("fatal: bad object {spec}") }),
        // As Git tells the two apart: a file the work tree has and the commit has not.
        _ if std::fs::symlink_metadata(&on_disk).is_ok() => {
          Err(Fail { code: 128, message: format!("fatal: path '{named}' exists on disk, but not in '{rev}'") })
        }
        _ => Err(missing()),
      };
    }
    if let Some(commit) = spec.strip_suffix("^{tree}") {
      let commit = self.resolve(commit)?;
      return match root_of(&mut self.store, &commit)? {
        Some(root) => Ok(root),
        None => unsupported_revision(spec, EMPTY_TREE_OF_A_COMMIT),
      };
    }
    let whole = spec;
    let (spec, peeled) = match spec.strip_suffix("^{commit}").or_else(|| spec.strip_suffix("^{}")) {
      Some(inner) => (inner, true),
      None => (spec, false),
    };
    let cut = spec.find(['^', '~']).unwrap_or(spec.len());
    let (name, mut steps) = spec.split_at(cut);
    let hex = name.bytes().all(|b| b.is_ascii_hexdigit());
    let at = if name == "HEAD" || name == "@" {
      self.ws.head
    } else if name.len() == 40 && hex {
      // An id written out is that object, whatever ref was given the same name: Git ignores the
      // ref there, and says so (fourth pass: the branch was taken).
      if !self.all_named(name).is_empty() && ambiguous(name) {
        eprintln!("{REF_NAMED_AS_AN_ID}");
      }
      unhex(name).and_then(|b| <[u8; 20]>::try_from(b).ok()).and_then(|oid| self.of_git_derived(&oid))
    } else if let Some((_, tip)) = self.named(name) {
      // A ref whose name is also the start of one object's id is the ref, and Git warns.
      if (4..40).contains(&name.len()) && hex && self.store.of_git_beginning(&name.to_ascii_lowercase()).len() == 1 {
        ambiguous(name);
      }
      Some(tip)
    } else if (4..40).contains(&name.len()) && hex {
      // The start of an id is the id, if only one object's begins so.
      match self.store.of_git_beginning(&name.to_ascii_lowercase())[..] {
        [one] => Some(one),
        [] => None,
        _ => {
          return fatal(128, format!("error: short object ID {name} is ambiguous\n{}", unknown_revision(name)));
        }
      }
    } else {
      None
    };
    // What Git would find and nv does not look for is refused, not answered as Git's error for a
    // name that is nothing (thirteenth round): a remote by itself (its HEAD), a ref by a full name
    // under `refs/` nv keeps no other way, and steps other than `^`, `~` and their counts.
    let spoken_steps = steps.bytes().all(|b| b == b'^' || b == b'~' || b.is_ascii_digit());
    if !spoken_steps
      || (at.is_none()
        && (name == "origin"
          || name.starts_with("origin/HEAD")
          || name.starts_with("refs/")
          || ["FETCH_HEAD", "ORIG_HEAD", "MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "AUTO_MERGE"].contains(&name)))
    {
      return unsupported_revision(spec, "a name nv does not look for a commit by");
    }
    let mut at = at.ok_or_else(unknown)?;
    if peeled || !steps.is_empty() {
      at = crate::git::peel(&mut self.store, at)?;
      // `^{}` is whatever the tag names; a commit asked for, or a step from one, is not a tree or
      // a file a tag names (thirty-second round: read as a commit, "cut short").
      if (whole.ends_with("^{commit}") || !steps.is_empty()) && matches!(self.store.kind_of(&at)?, Some(Kind::Tree | Kind::Blob)) {
        return unsupported_revision(whole, "a tag of a tree or a file, where a commit is meant");
      }
    }
    while !steps.is_empty() {
      let digits = steps[1..].find(|c: char| !c.is_ascii_digit()).map_or(steps.len(), |i| i + 1);
      let count: usize = if digits == 1 { 1 } else { steps[1..digits].parse().map_err(|_| unknown())? };
      if steps.starts_with('^') && count != 1 {
        return unsupported_revision(spec, "a parent other than the first");
      }
      for _ in 0..count {
        at = Commit::parents_of(&mut self.store, &at)?.first().copied().ok_or_else(unknown)?;
      }
      steps = &steps[digits..];
    }
    Ok(at)
  }

  /// Every path where the last commit, the index and the working tree are not all the same.
  fn states(&self) -> Res<std::collections::BTreeMap<Vec<u8>, State>> {
    self.states_at(false, &[Vec::new()])
  }

  /// `states`, for a command that has no use for what is new and unknown: the files
  /// Git tracks, which are those of the last commit and those added since.
  fn states_of_tracked(&self) -> Res<std::collections::BTreeMap<Vec<u8>, State>> {
    let added: Vec<Vec<u8>> = self.staged().into_keys().collect();
    self.states_at(true, &added)
  }

  /// `states`, looking on disk only at the files the index knows (`tracked`) and at
  /// what is at or below `under`. What the index itself says is always all there.
  fn states_at(&self, tracked: bool, under_: &[Vec<u8>]) -> Res<std::collections::BTreeMap<Vec<u8>, State>> {
    if self.looked_from.get() == 0 {
      self.looked_from.set(workspace::now_nanos());
    }
    // What the workspace's index notes of the files is left as it was: Git's index notes what a
    // look found only where the command writes it (`index_written`).
    let (found, looked) = workspace::status_at_unsaved(&self.ws, tracked, under_)?;
    self.line_endings.borrow_mut().extend(looked.line_endings);
    if looked.unnoted {
      self.unnoted.set(true);
    }
    let mut noted = self.found_as_indexed.borrow_mut();
    for (path, known, stale) in looked.unsaved {
      if stale {
        self.stale.set(true);
      }
      noted.push((path, known));
    }
    drop(noted);
    self.states_of(found, under_)
  }

  /// `states`, from a look at the files that was already made (`found`): a command that asks
  /// more than once what state the files are in looks at them once.
  fn states_of(&self, found: Vec<workspace::Difference>, under_: &[Vec<u8>]) -> Res<std::collections::BTreeMap<Vec<u8>, State>> {
    let (staged, unmerged) = (self.staged(), self.unmerged());
    let index = self.ws.load_index();
    let mut states = std::collections::BTreeMap::new();
    // On a file system that takes names differing in case for one, a file is found under the name
    // the last commit has for it. Where the index no longer has that name (`git rm way`), the file
    // there is what Git takes it for: a file under the name it has on disk (`WAY`).
    let respelt: std::collections::HashMap<Vec<u8>, Vec<u8>> = if workspace::names_fold(&self.ws) {
      staged
        .iter()
        .filter(|(path, entry)| entry.is_none() && index.get(path).is_some())
        .filter_map(|(path, _)| Some((path.clone(), workspace::spelt_on_disk(&self.ws.root, path)?)))
        .filter(|(path, spelt)| path != spelt)
        .collect()
    } else {
      Default::default()
    };
    let mut found = found;
    let mut also = Vec::new();
    for (path, new, _) in found.iter_mut() {
      if let Some(spelt) = respelt.get(path) {
        also.push((spelt.clone(), new.take(), index.get(spelt).map(|known| known.entry)));
      }
    }
    // Where the file is as the last commit had it, the look did not report it: what is under the
    // name on disk is looked at here, where it was asked about.
    for (path, spelt) in &respelt {
      if !found.iter().any(|(found, ..)| found == path) && under(under_, spelt) && !staged.contains_key(spelt) {
        let new = on_disk_as_is(&self.ws.root, spelt).map(|(mode, bytes)| (mode, std::sync::Arc::unwrap_or_clone(bytes)));
        also.push((spelt.clone(), new, index.get(spelt).map(|known| known.entry)));
      }
    }
    found.extend(also);
    // What `add` read a staged file as, while its size and times are as they were then: the
    // file is what was staged, as Git takes it from the stat data of its index, whatever the rules
    // of line endings have become since (twenty-fourth round: read again under rules changed after
    // the add, it was listed `AM` and `commit -a` stored other bytes).
    // So is a file of HEAD's that Git's index noted and the workspace's index does not believe.
    let notes = self.notes();
    // Where the working tree differs from the last commit.
    for (path, new, old) in found {
      let in_index = staged.get(&path).copied().unwrap_or(old);
      let as_added = |entry: Entry| self.believes(&notes, &path, entry);
      // Taken out of the index (moved, `rm --cached`) and there on disk as something else, where
      // the rules now leave it out: a file Git does not track and ignores, as one the look did not
      // report is below (fifteenth round: listed as untracked, and added by `add -A`). Staged
      // paths are few: the rules are asked of them alone.
      let ignored = matches!((&new, in_index, old), (Some(_), None, Some(_))) && crate::ignore::is_ignored(&self.ws.root, &path);
      let same = match (&new, in_index) {
        (Some((mode, bytes)), Some(entry)) => {
          let staged_here = staged.get(&path) == Some(&Some(entry));
          if crate::manifest::same_mode(*mode, entry.mode) && crate::store::object_id(Kind::Blob, bytes) == entry.id {
            // As staged, by its content under the rules as they are: Git's index takes the file's
            // stat data anew, and a rule changed later does not make it modified (thirtieth
            // round: nv read it again under the changed rule, and `commit -a` stored other bytes).
            if (staged_here || notes.0.get(&path).is_some_and(|k| k.entry == entry)) && !as_added(entry) {
              let full = self.ws.root.join(std::ffi::OsStr::from_bytes(&path));
              if notes.0.get(&path).is_some_and(|k| k.mtime != 0 && !workspace::still_as(&self.ws.root, &full, k)) {
                self.stale.set(true);
              }
              self.refreshed.borrow_mut().insert(path.clone(), workspace::noted_as_read(&full, entry, self.looked_from.get()));
            }
            true
          } else {
            as_added(entry)
          }
        }
        (None, None) => true,
        _ => false,
      };
      let disk = if same { None } else { new.map(|(mode, bytes)| (mode, std::sync::Arc::new(bytes))) };
      let unmerged = unmerged.contains(&path);
      states.insert(path, State { head: old, index: in_index, disk, disk_is_index: same, unmerged, ignored });
    }
    // Where it does not, but the index does. A file read here is what its rules of line endings
    // store of it, as the look stores what it reads (twenty-sixth round: one taken out of the
    // index and added again, or staged and then left out by the rules, was its bytes on disk).
    let mut eols: Option<crate::eol::Eols> = None;
    let mut stored = |path: &[u8], known: Option<Id>| {
      let (mode, bytes) = on_disk_as_is(&self.ws.root, path)?;
      if mode == MODE_LINK {
        return Some((mode, bytes));
      }
      let eols = eols.get_or_insert_with(|| crate::eol::Eols::of_workspace(&self.ws.root, &self.store.dir));
      Some((mode, eols.to_store_at(path, &bytes, known).map_or(bytes, std::sync::Arc::new)))
    };
    for (path, entry) in staged {
      let head = index.get(&path).map(|known| known.entry);
      if states.contains_key(&path) {
        continue;
      }
      let (disk, disk_is_index) = match (head, entry) {
        // Taken out of the index (`rm --cached`) and still on disk as the commit has it: a file
        // Git does not track, unless its rules leave it out.
        // Where a file is there under another spelling of the name, it is that name's.
        (Some(_), None) if respelt.contains_key(&path) => (None, true),
        (Some(_), None) if !crate::ignore::is_ignored(&self.ws.root, &path) => (stored(&path, None), false),
        // Staged, and not reported by the look over the tree: under a directory the rules now
        // leave out, or put back to what the last commit has. What it is, is the file's to say:
        // read, not taken for gone. (Staged files are few.)
        (_, Some(_)) if workspace::link_on_the_way(&self.ws.root, &path).is_none() && unknowable(&self.ws.root, &path) => (None, true),
        // Another repository's commit is not read from its directory: there is as staged, gone
        // is gone (thirty-second round: a gitlink staged by `reset --soft` was taken for gone).
        // A file or a link at its name is read as any other (a review of the thirty-second
        // round's pull request: it was taken for the gitlink, and `commit -a` recorded that).
        (_, Some(staged))
          if staged.mode == MODE_GITLINK
            && !std::fs::symlink_metadata(self.ws.root.join(std::ffi::OsStr::from_bytes(&path)))
              .is_ok_and(|meta| meta.is_file() || meta.file_type().is_symlink()) =>
        {
          (None, std::fs::symlink_metadata(self.ws.root.join(std::ffi::OsStr::from_bytes(&path))).is_ok())
        }
        // As Git's index believes it is by its times, whatever its rules now store of it.
        (_, Some(staged)) if self.believes(&notes, &path, staged) => (None, true),
        (_, Some(staged)) => match stored(&path, Some(staged.id)) {
          Some((mode, bytes)) if mode == staged.mode && crate::store::object_id(Kind::Blob, &bytes) == staged.id => (None, true),
          other => (other, false),
        },
        _ => (None, head == entry),
      };
      states.insert(path, State { head, index: entry, disk, disk_is_index, unmerged: false, ignored: false });
    }
    // Unmerged whatever the file now holds, until it is added.
    for path in unmerged {
      let head = index.get(&path).map(|known| known.entry);
      states.entry(path).or_insert(State { head, index: head, disk: None, disk_is_index: true, unmerged: true, ignored: false });
    }
    // A path whose three places agree after all is not a difference.
    states.retain(|_, s| s.unmerged || s.head != s.index || !s.disk_is_index);
    Ok(states)
  }

  fn blob(&mut self, id: &Id) -> Res<std::sync::Arc<Vec<u8>>> {
    Ok(self.store.get(id)?.ok_or_else(|| "a blob is missing from the store".to_string())?)
  }

  /// What a diff reads of an entry: a file's bytes, or, for another repository's commit (a
  /// gitlink), which no store here has, the line Git's diff reads in its place
  /// (`diff_populate_gitlink`). Thirty-second round: a gitlink was read as a blob, and every
  /// look at a commit that has one died of "a blob is missing from the store".
  fn content(&mut self, entry: &Entry) -> Res<std::sync::Arc<Vec<u8>>> {
    if entry.mode == MODE_GITLINK {
      return Ok(std::sync::Arc::new(format!("Subproject commit {}\n", hex(&entry.id[..20])).into_bytes()));
    }
    self.blob(&entry.id)
  }
}

/// The index of `nv git` where it differs from HEAD (`Repo::staged`), in the workspace at `root`.
pub(crate) fn staged_of(root: &Path) -> Staged {
  let text = std::fs::read_to_string(root.join(".nv").join("git-staged")).unwrap_or_default();
  let mut staged = Staged::new();
  for line in text.lines() {
    let mut fields = line.split(' ');
    let Some(path) = fields.next().and_then(unhex) else { continue };
    let entry = match (
      fields.next().and_then(|m| u32::from_str_radix(m, 8).ok()),
      fields.next().and_then(unhex).and_then(|b| Id::try_from(b).ok()),
    ) {
      (Some(mode), Some(id)) => Some(Entry { mode, id }),
      _ => None,
    };
    staged.insert(path, entry);
  }
  staged
}

/// The paths `nv git` has staged in a workspace it answers for (`Repo::staged`), whatever each
/// now is: for a look at the tracked files to look at them too, as `git commit -a` would.
pub fn staged_paths(root: &Path) -> Vec<Vec<u8>> {
  let text = std::fs::read_to_string(root.join(".nv").join("git-staged")).unwrap_or_default();
  text.lines().filter_map(|line| line.split(' ').next().and_then(unhex)).collect()
}

/// A path as Git prints it: in double quotes with C escapes when it holds
/// bytes Git will not print bare. `status` also quotes a path with a space.
pub fn quoted(path: &[u8], and_spaces: bool) -> Vec<u8> {
  let plain = printed_bare;
  if path.iter().all(|&b| plain(b)) && !(and_spaces && path.contains(&b' ')) {
    return path.to_vec();
  }
  let mut out = vec![b'"'];
  for &b in path {
    match b {
      b'"' | b'\\' => out.extend_from_slice(&[b'\\', b]),
      // The ones Git's `quote.c` writes by name.
      0x07 => out.extend_from_slice(b"\\a"),
      0x08 => out.extend_from_slice(b"\\b"),
      b'\t' => out.extend_from_slice(b"\\t"),
      b'\n' => out.extend_from_slice(b"\\n"),
      0x0b => out.extend_from_slice(b"\\v"),
      0x0c => out.extend_from_slice(b"\\f"),
      b'\r' => out.extend_from_slice(b"\\r"),
      b if plain(b) => out.push(b),
      b => out.extend_from_slice(format!("\\{b:03o}").as_bytes()),
    }
  }
  out.push(b'"');
  out
}

/// A byte Git prints as it is in a path: with `core.quotePath` false, a byte beyond ASCII too.
fn printed_bare(b: u8) -> bool {
  ((0x20..0x7f).contains(&b) && b != b'"' && b != b'\\') || (b >= 0x80 && !QUOTE_PATH.load(std::sync::atomic::Ordering::Relaxed))
}

/// What Git's configuration says of how paths and patches are printed, as the command's
/// workspace has it: `core.quotePath` (bytes beyond ASCII quoted, as they are unless it is false)
/// and `diff.noprefix` (no `a/` and `b/` before the paths of a patch). Read once, before the
/// command runs (twenty-ninth round: both were passed over). `diff.context` and
/// `diff.interHunkContext` too: how many lines a hunk shows around a change, and how many more
/// may part two changes that are one hunk (thirtieth round). A value Git cannot read has stopped
/// the command already.
static QUOTE_PATH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static NO_PREFIX: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CONTEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(3);
static INTER_HUNK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// `diff.suppressBlankEmpty`: an empty line of context is written without the space before it.
static BLANK_EMPTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn read_output_settings(root: &Path) {
  let bool_of = |section: &str, key: &str| crate::git::config_value(root, section, key).and_then(|value| crate::git::config_bool(&value));
  QUOTE_PATH.store(bool_of("core", "quotepath").unwrap_or(true), std::sync::atomic::Ordering::Relaxed);
  NO_PREFIX.store(bool_of("diff", "noprefix").unwrap_or(false), std::sync::atomic::Ordering::Relaxed);
  let lines = |key: &str, default: usize| {
    let value = crate::git::config_value(root, "diff", key);
    value
      .and_then(|v| crate::gitconfig::parse_signed(v.as_bytes(), i32::MAX as i64).ok())
      .and_then(|n| usize::try_from(n).ok())
      .unwrap_or(default)
  };
  CONTEXT.store(lines("context", 3), std::sync::atomic::Ordering::Relaxed);
  INTER_HUNK.store(lines("interhunkcontext", 0), std::sync::atomic::Ordering::Relaxed);
  BLANK_EMPTY.store(bool_of("diff", "suppressblankempty").unwrap_or(false), std::sync::atomic::Ordering::Relaxed);
}

/// The entries of a directory in the order Git keeps them: as if directory names ended in a slash.
fn git_ordered(store: &mut Store, dir: &Id) -> Res<Vec<(Vec<u8>, Entry)>> {
  let dir = store.dir(dir)?;
  Ok(in_git_order(&dir).into_iter().map(|(name, entry)| (name.to_vec(), entry)).collect())
}

/// The same, of a directory that is read: its names where they are, not copies of them.
fn in_git_order(dir: &crate::manifest::Dir) -> Vec<(&[u8], Entry)> {
  let mut entries: Vec<(&[u8], Entry)> = dir.iter().map(|(name, entry)| (name.as_slice(), *entry)).collect();
  fn as_git<'a>((name, entry): &'a (&[u8], Entry)) -> impl Iterator<Item = u8> + 'a {
    name.iter().copied().chain(entry.is_dir().then_some(b'/'))
  }
  // They come in the order of their names, which is Git's wherever no directory is compared.
  if entries.iter().any(|(_, entry)| entry.is_dir()) {
    entries.sort_by(|a, b| if a.1.is_dir() || b.1.is_dir() { as_git(a).cmp(as_git(b)) } else { a.0.cmp(b.0) });
  }
  entries
}

fn kind_name(entry: &Entry) -> &'static str {
  match entry.mode {
    m if m == crate::manifest::MODE_DIR => "tree",
    MODE_GITLINK => "commit",
    _ => "blob",
  }
}

/// `author`/`committer` identity and date: from the environment, then from `git config`.
/// Whether an identity that went into what this command made was not UTF-8, and was made so as
/// Git's commit makes it (bytes as Latin-1): Git then warns of the commit.
static IDENTITY_NOT_UTF8: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What Git says to someone it cannot find a name or an address for (`ident_env_hint`).
fn ident_hint(role: &str) -> String {
  let whose = if role == "AUTHOR" { "Author" } else { "Committer" };
  format!(
    "{whose} identity unknown\n\n*** Please tell me who you are.\n\nRun\n\n  git config --global user.email \"you@example.com\"\n  git config --global user.name \"Your Name\"\n\nto set your account's default identity.\nOmit --global to set the identity only in this repository.\n\n"
  )
}

/// The author or committer (`role`) of what a command makes, as Git's `fmt_ident` finds them:
/// the environment (`GIT_<role>_NAME`, set even if empty), then `author.*` or `committer.*` if
/// not empty, then `user.*` (the workspace's own, under the environment), and where none of
/// these is set, `$EMAIL` or an address made of the login and the machine's name, and the name
/// in the password database. A name or an address that `user.*`, `author.*` or `committer.*`
/// sets anywhere stops Git making either up, for either role (twenty-ninth round: nv made one up).
/// `user.useConfigOnly` stops it too, with Git's words. Bytes that are not UTF-8 are taken as
/// Latin-1, as Git's commit takes them (`IDENTITY_NOT_UTF8`).
fn identity(repo: &Repo, role: &str) -> Res<String> {
  use std::os::unix::ffi::OsStrExt;
  let root = &repo.ws.root;
  let text = |bytes: &[u8]| {
    let (text, fixed) = crate::gitconfig::latin1_fixed(bytes);
    if fixed {
      IDENTITY_NOT_UTF8.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    text
  };
  let var = |name: &str| std::env::var_os(format!("GIT_{role}_{name}")).map(|value| text(value.as_bytes()));
  let config = |section: &str, key: &str| -> Option<String> {
    let own = || if section == "user" { repo.config(&format!("user.{key}")) } else { None };
    crate::git::configured_bytes(root, section, key, own).map(|value| value.map_or_else(|| "true".to_string(), |bytes| text(&bytes)))
  };
  let lower = role.to_ascii_lowercase();
  let (user_name, user_email) = (config("user", "name"), config("user", "email"));
  let name_given = user_name.is_some() || config("author", "name").is_some() || config("committer", "name").is_some();
  let mail_given = user_email.is_some() || config("author", "email").is_some() || config("committer", "email").is_some();
  let config_only = crate::git::config_value(root, "user", "useconfigonly").is_some_and(|v| crate::git::config_bool(&v) == Some(true));
  let hint = ident_hint(role);
  let email = match var("EMAIL").or_else(|| config(&lower, "email").filter(|email| !email.is_empty())) {
    Some(email) => email,
    None if config_only && !mail_given => return fatal(128, format!("{hint}fatal: no email was given and auto-detection is disabled")),
    None if mail_given => user_email.unwrap_or_default(),
    None => match std::env::var_os("EMAIL").filter(|email| !email.is_empty()) {
      Some(email) => text(email.as_bytes()),
      None => match crate::git::default_email() {
        (email, true) => return fatal(128, format!("{hint}fatal: unable to auto-detect email address (got '{email}')")),
        (email, false) => email,
      },
    },
  };
  let (name, made_up) = match var("NAME").or_else(|| config(&lower, "name").filter(|name| !name.is_empty())) {
    Some(name) => (name, false),
    None if config_only && !name_given => return fatal(128, format!("{hint}fatal: no name was given and auto-detection is disabled")),
    None if name_given => (user_name.unwrap_or_default(), true),
    None => match crate::git::passwd_name() {
      Some(name) => (name.trim().to_string(), true),
      None => return fatal(128, format!("{hint}fatal: unable to auto-detect name (got 'unknown')")),
    },
  };
  if name.is_empty() {
    let hint = if made_up { hint.as_str() } else { "" };
    return fatal(128, format!("{hint}fatal: empty ident name (for <{email}>) not allowed"));
  }
  let raw = name.clone();
  let (name, email) = (crate::git::ident_part(&name), crate::git::ident_part(&email));
  if name.is_empty() {
    return fatal(128, format!("fatal: name consists only of disallowed characters: {raw}"));
  }
  let date = match var("DATE").filter(|date| !date.is_empty()) {
    Some(date) => match crate::git::stamp(&date) {
      crate::git::Stamp::Taken(stamp) => stamp,
      // What Git refuses is refused as Git refuses it; the rest of what Git reads is not spoken.
      crate::git::Stamp::Refused => return fatal(128, format!("fatal: invalid date format: {date}")),
      crate::git::Stamp::NotRead => {
        return unsupported(format_args!("commit with GIT_{role}_DATE={date}` (seconds and a zone, or a date as ISO 8601 writes it)"));
      }
    },
    None => format!("{} +0000", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())),
  };
  Ok(format!("{name} <{email}> {date}"))
}

/// Whether the committer's address was given, as Git's `committer_ident_sufficiently_given`
/// has it: `GIT_COMMITTER_EMAIL` (empty too), `user.email` or `committer.email` set (empty too),
/// or `$EMAIL` where Git reads it, which is where no address is set in the configuration at all.
fn committer_mail_given(repo: &Repo) -> bool {
  let set = |section: &str| {
    let own = || if section == "user" { repo.config("user.email") } else { None };
    crate::git::configured_bytes(&repo.ws.root, section, "email", own).is_some()
  };
  std::env::var_os("GIT_COMMITTER_EMAIL").is_some()
    || set("user")
    || set("committer")
    || (!set("author") && std::env::var_os("EMAIL").is_some_and(|email| !email.is_empty()))
}

/// What Git advises where it made the committer up (`implicit_ident_advice`): one text where the
/// user has a configuration file of their own, at `~/.gitconfig` or Git's place for it under
/// `$XDG_CONFIG_HOME` (or `~/.config`), and another where they have none.
fn implicit_identity_advice() -> &'static str {
  let home = std::env::var_os("HOME").map(PathBuf::from);
  let xdg = std::env::var_os("XDG_CONFIG_HOME")
    .filter(|dir| !dir.is_empty())
    .map(PathBuf::from)
    .or_else(|| home.as_ref().map(|home| home.join(".config")));
  let exists = home.is_some_and(|home| home.join(".gitconfig").exists()) || xdg.is_some_and(|dir| dir.join("git/config").exists());
  if exists {
    const TEXT: &str = concat!(
      "Your name and email address were configured automatically based\non your username and hostname. Please check that they are accurate.\n",
      "You can suppress this message by setting them explicitly:\n\n    git config --global user.name \"Your Name\"\n    git config --global user.email you@example.com\n\n",
      "After doing this, you may fix the identity used for this commit with:\n\n    git commit --amend --reset-author\n"
    );
    TEXT
  } else {
    const TEXT: &str = concat!(
      "Your name and email address were configured automatically based\non your username and hostname. Please check that they are accurate.\n",
      "You can suppress this message by setting them explicitly. Run the\nfollowing command and follow the instructions in your editor to edit\nyour configuration file:\n\n    git config --global --edit\n\n",
      "After doing this, you may fix the identity used for this commit with:\n\n    git commit --amend --reset-author\n"
    );
    TEXT
  }
}

/// Git's warning of a commit it made UTF-8 of (`commit_utf8_warn`): the message, a name or an
/// address had bytes that were not.
fn utf8_warning(message_fixed: bool) {
  if message_fixed || IDENTITY_NOT_UTF8.load(std::sync::atomic::Ordering::Relaxed) {
    eprintln!(
      "Warning: commit message did not conform to UTF-8.\nYou may want to amend it after fixing the message, or set the config\nvariable i18n.commitEncoding to the encoding your project uses."
    );
  }
}

/// What a commit's verbatim tail says: `(author, committer, message)`.
struct Told {
  author: String,
  committer: String,
  message: String,
}

fn told(rest: &[u8]) -> Told {
  let text = String::from_utf8_lossy(rest);
  let (headers, message) = text.split_once("\n\n").unwrap_or((&text, ""));
  let field = |name: &str| headers.lines().find_map(|l| l.strip_prefix(name)).unwrap_or("").to_string();
  Told { author: field("author "), committer: field("committer "), message: message.to_string() }
}

/// `Name <email> seconds zone` taken apart.
fn who(identity: &str) -> (&str, &str, i64, &str) {
  let (name, rest) = identity.split_once(" <").unwrap_or((identity, ""));
  let (email, rest) = rest.split_once('>').unwrap_or((rest, ""));
  // As Git's `split_ident_line` reads the rest: white space, the date's digits, white space, the
  // zone; a header may have more than one space before the date (the thirteenth round's third
  // pass), which Git takes though it never writes one.
  let rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace());
  let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
  let zone = rest[digits..].trim_start_matches(|c: char| c.is_ascii_whitespace());
  // A date that is no number is the start of 1970 in no zone, as Git shows it; and a zone is a
  // sign and four digits or none (a review of mizchi/newvcs#44: `é +0000` was taken for a zone,
  // and `date` cut the letter in two).
  let zone_ok = zone.len() == 5 && zone.starts_with(['+', '-']) && zone.bytes().skip(1).all(|b| b.is_ascii_digit());
  let zone = if digits == 0 || !zone_ok { "+0000" } else { zone };
  (name, email, rest[..digits].parse().unwrap_or(0), zone)
}

/// What a mailmap says to show for one email: a name, an email, and for the names it gives of
/// their own, what to show for each (names in lower case, as Git compares them).
#[derive(Default)]
struct Mapped {
  name: Option<String>,
  email: Option<String>,
  by_name: std::collections::HashMap<String, (Option<String>, Option<String>)>,
}

/// The names and emails Git shows in place of those a commit has (`.mailmap`, `mailmap.file`), as
/// its `mailmap.c` reads and asks them: by the email, in any case, and then by the name where the
/// map gives names of their own for that email.
#[derive(Default)]
struct Mailmap(std::collections::HashMap<String, Mapped>);

impl Mailmap {
  /// `read_mailmap_line`: `Name <email>`, `<new> <old>`, `Name <new> <old>` or
  /// `Name <new> Old <old>`; a line that begins with `#` says nothing.
  fn read(&mut self, text: &str) {
    // `parse_name_and_email`: the name, trimmed (none where empty), the email between the first
    // `<` and the `>` after it, and what follows, none where nothing does.
    fn split(text: &str, empty_email: bool) -> Option<(Option<&str>, &str, Option<&str>)> {
      let left = text.find('<')?;
      let right = left + 1 + text[left + 1..].find('>')?;
      if !empty_email && right == left + 1 {
        return None;
      }
      let name = Some(text[..left].trim_matches(GIT_BLANK)).filter(|name| !name.is_empty());
      Some((name, &text[left + 1..right], Some(&text[right + 1..]).filter(|rest| !rest.is_empty())))
    }
    for line in text.split_inclusive('\n') {
      if line.starts_with('#') {
        continue;
      }
      let Some((name1, email1, rest)) = split(line, false) else { continue };
      let (name2, email2) = match rest.and_then(|rest| split(rest, true)) {
        Some((name, email, _)) => (name, Some(email)),
        None => (None, None),
      };
      // `add_mapping`: with one email, it is the one to look up and the map gives a name only.
      let (new_email, old_email) = match email2 {
        Some(old) => (Some(email1), old),
        None => (None, email1),
      };
      let entry = self.0.entry(old_email.to_ascii_lowercase()).or_default();
      match name2 {
        None => {
          if let Some(name) = name1 {
            entry.name = Some(name.to_string());
          }
          if let Some(email) = new_email {
            entry.email = Some(email.to_string());
          }
        }
        Some(old_name) => {
          entry.by_name.insert(old_name.to_ascii_lowercase(), (name1.map(str::to_string), new_email.map(str::to_string)));
        }
      }
    }
  }

  /// `map_user`: the name and email to show for these.
  fn map<'a>(&'a self, name: &'a str, email: &'a str) -> (&'a str, &'a str) {
    let Some(entry) = self.0.get(&email.to_ascii_lowercase()) else { return (name, email) };
    let (new_name, new_email) = match entry.by_name.get(&name.to_ascii_lowercase()) {
      Some((new_name, new_email)) => (new_name.as_deref(), new_email.as_deref()),
      None => (entry.name.as_deref(), entry.email.as_deref()),
    };
    (new_name.unwrap_or(name), new_email.unwrap_or(email))
  }
}

static MAILMAP: std::sync::OnceLock<Mailmap> = std::sync::OnceLock::new();

/// The mailmap of the workspace, as Git's `read_mailmap` gathers it: `.mailmap` at the top of the
/// working tree (not a link, which Git will not follow), then the file `mailmap.file` names.
/// `mailmap.blob` is not spoken. Read once a command; for `log` and `show` only where
/// `log.mailmap` is not false (thirtieth round: no mailmap was read, and the names a commit has
/// were shown where Git showed the mapped ones).
fn read_mailmap(root: &Path, command: &str) -> Res<()> {
  if crate::git::config_value(root, "mailmap", "blob").is_some() {
    return unsupported(format_args!("{command}` (mailmap.blob is set, and nv reads no mailmap from a blob)"));
  }
  if command != "blame" && crate::git::config_value(root, "log", "mailmap").and_then(|v| crate::git::config_bool(&v)) == Some(false) {
    let _ = MAILMAP.set(Mailmap::default());
    return Ok(());
  }
  let mut map = Mailmap::default();
  let top = root.join(".mailmap");
  match std::fs::symlink_metadata(&top) {
    Ok(meta) if meta.file_type().is_symlink() => {
      eprintln!("error: unable to open mailmap at .mailmap: Too many levels of symbolic links");
    }
    Ok(_) => map.read(&String::from_utf8_lossy(&std::fs::read(&top).unwrap_or_default())),
    Err(_) => {}
  }
  if let Some(file) = crate::git::config_value(root, "mailmap", "file").and_then(|file| crate::git::expand_user(&file))
    && let Ok(bytes) = std::fs::read(root.join(file))
  {
    map.read(&String::from_utf8_lossy(&bytes));
  }
  let _ = MAILMAP.set(map);
  Ok(())
}

/// The name and email to show for these, by the mailmap read (`read_mailmap`).
fn mapped<'a>(name: &'a str, email: &'a str) -> (&'a str, &'a str) {
  match MAILMAP.get() {
    Some(map) => map.map(name, email),
    None => (name, email),
  }
}

/// A date as `git log` prints it by default, in the zone it was made in.
fn date(seconds: i64, zone: &str) -> String {
  let sign = if zone.starts_with('-') { -1 } else { 1 };
  let digits: i64 = zone.get(1..).and_then(|digits| digits.parse().ok()).unwrap_or(0);
  let local = seconds + sign * (digits / 100 * 3600 + digits % 100 * 60);
  let (days, secs) = (local.div_euclid(86400), local.rem_euclid(86400));
  let (year, month, day) = crate::civil(days);
  let weekday = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
  let name = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(month - 1) as usize];
  format!("{weekday} {name} {day} {:02}:{:02}:{:02} {year} {zone}", secs / 3600, secs % 3600 / 60, secs % 60)
}

/// Every command spoken, with the options it takes. An option is written as
/// it is typed; `X=` takes the next argument as its value, a trailing `*` is
/// a value attached to the option, and `#` stands for a number. Arguments that are not
/// options (paths, revisions, names) are for the command to judge.
pub const SPOKEN: &[(&str, &[&str])] = &[
  ("init", &["-q", "--quiet", "-b=", "--initial-branch=", "--initial-branch=*"]),
  ("clone", &["-q", "--quiet"]),
  ("add", &["-A", "--all", "--"]),
  ("rm", &["-r", "-q", "--quiet", "-f", "--force", "--cached", "--"]),
  ("mv", &[]),
  ("restore", &["--staged", "--"]),
  ("reset", &["-q", "--quiet", "--hard", "--soft", "--mixed", "--"]),
  (
    "commit",
    &[
      "-q",
      "--quiet",
      "-a",
      "--all",
      "--allow-empty",
      "--amend",
      "--no-edit",
      "--no-verify",
      "-n",
      "-m=",
      "-am=",
      "-qm=",
      "-qam=",
      "-aqm=",
      "-F=",
      "--file=",
      "--file=*",
    ],
  ),
  ("status", &["--porcelain", "--short", "-s", "-b", "--branch", "-sb", "-bs"]),
  (
    "log",
    &[
      "--oneline",
      "--format=*",
      "--pretty=format:*",
      "--pretty=tformat:*",
      "-n=",
      "-n#",
      "-#",
      "-p",
      "--patch",
      "--stat",
      "--name-only",
      "--name-status",
      "-S=",
      "-S*",
      "--",
    ],
  ),
  ("show", &["--name-status", "--name-only", "--stat", "--format=*", "--pretty=format:*", "--pretty=tformat:*", "--"]),
  ("diff", &["--name-status", "--name-only", "--stat", "--cached", "--staged", "--diff-filter=*", "--"]),
  ("blame", &["-L=", "--"]),
  ("rev-parse", &["--short", "--abbrev-ref", "--show-toplevel"]),
  ("cat-file", &["-t", "-p", "-e"]),
  ("ls-tree", &["-r", "--name-only"]),
  ("branch", &["--show-current", "-d", "-D"]),
  ("tag", &["-d", "-l", "--list", "-a", "-m="]),
  ("checkout", &["-q", "--quiet", "-b=", "--"]),
  ("switch", &["-q", "--quiet", "-c="]),
  ("merge", &["-q", "--quiet", "--no-ff", "--ff-only", "--no-edit", "--no-verify", "--abort", "-m="]),
  ("config", &["--get", "--local", "--unset"]),
  ("fsck", &["--full", "--strict", "--no-dangling"]),
  ("fetch", &["-q", "--quiet"]),
  ("remote", &["-v", "--verbose"]),
  ("pull", &["-q", "--quiet", "--ff-only", "--no-rebase"]),
  ("push", &["-q", "--quiet", "--no-verify"]),
];

/// Check an invocation against `SPOKEN`. Whatever passes is something a
/// command was written to handle.
fn permitted(command: &str, args: &[&str]) -> Res<()> {
  let Some((_, options)) = SPOKEN.iter().find(|(name, _)| *name == command) else { return unsupported(command) };
  // A kind of change Git has no letter for is Git's error, before anything else that is wrong
  // with the command (thirteenth round: refused as not spoken, or as a path that is not there).
  if matches!(command, "diff" | "log" | "show")
    && let Some(letters) = args.iter().take_while(|a| **a != "--").find_map(|a| a.strip_prefix("--diff-filter="))
    && let Some(unknown) = letters.chars().find(|c| !"ACDMRTUXB*".contains(c.to_ascii_uppercase()))
  {
    return fatal(129, format!("error: unknown change class '{unknown}' in --diff-filter={letters}"));
  }
  let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
  let mut it = args.iter();
  while let Some(&arg) = it.next() {
    if !arg.starts_with('-') || arg == "-" {
      continue;
    }
    let spoken = options.iter().find(|option| {
      if let Some(prefix) = option.strip_suffix('*') {
        arg.starts_with(prefix)
      } else if let Some(prefix) = option.strip_suffix('#') {
        arg.strip_prefix(prefix).is_some_and(digits)
      } else {
        option.strip_suffix('=').unwrap_or(option) == arg
      }
    });
    match spoken {
      // The option's value is whatever comes next, even if it looks like an option.
      Some(option) if option.ends_with('=') => {
        if it.next().is_none() {
          return no_value(command, arg);
        }
      }
      Some(_) if arg == "--" => break,
      Some(_) => {}
      None => return unsupported(format_args!("{command} {arg}")),
    }
  }
  Ok(())
}

/// A path that ends in a slash names a directory only: Git matches no file with it, and says the
/// path matched nothing. Where it names a file, a command here would have taken it for the file
/// (twentieth round: `rm -f d/` threw away an edit to `d`, and `checkout -- k/` one to `k`), so it
/// is refused, before anything is read or written.
fn slash_on_a_file(repo: &Repo, command: &str, args: &[&str]) -> Res<()> {
  let options = SPOKEN.iter().find(|(name, _)| *name == command).map_or(&[][..], |(_, o)| *o);
  let (mut it, mut paths_only) = (args.iter(), false);
  let index = std::cell::OnceCell::new();
  let staged = std::cell::OnceCell::new();
  while let Some(&arg) = it.next() {
    if !paths_only && arg == "--" {
      paths_only = true;
      continue;
    }
    if !paths_only && arg.starts_with('-') && arg != "-" {
      // The value of an option that takes one is no path.
      if options.iter().any(|o| o.strip_suffix('=') == Some(arg)) {
        it.next();
      }
      continue;
    }
    let trimmed = arg.trim_end_matches('/');
    if trimmed.len() == arg.len() || trimmed.is_empty() || trimmed.split('/').next_back().is_some_and(|last| last == "." || last == "..") {
      continue;
    }
    let path = repo.rooted(trimmed);
    if path.is_empty() || own_place(&path) {
      continue;
    }
    let disk = std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(&path)));
    if disk.as_ref().is_ok_and(|meta| meta.is_dir()) {
      continue;
    }
    let file = disk.is_ok()
      || index.get_or_init(|| repo.ws.load_index()).get(&path).is_some()
      || staged.get_or_init(|| repo.staged()).get(&path).is_some_and(Option::is_some);
    if file {
      return unsupported(format_args!(
        "{command} {arg}` (a path that ends in a slash, where there is a file: Git matches nothing with it)"
      ));
    }
  }
  Ok(())
}

/// An option that takes a value given last, with none, in Git's words: its parser's "switch `m'"
/// of a letter (the last of a cluster, `-am`), "option `file'" of a word; and `log -n`, which is
/// the revision parser's and exits 128.
fn no_value<T>(command: &str, arg: &str) -> Res<T> {
  if command == "log" && arg == "-n" {
    return fatal(128, "error: -n requires an argument");
  }
  match arg.strip_prefix("--") {
    Some(word) => fatal(129, format!("error: option `{word}' requires a value")),
    None => fatal(129, format!("error: switch `{}' requires a value", arg.chars().last().unwrap_or('-'))),
  }
}

/// Short options run together (`-qa`, `-qaF <file>`, `-m<text>`) as the options they are, as Git's
/// parser takes them: each letter one the command takes by itself, the last perhaps one that takes
/// a value, from the rest of the word or else from the next. A word the table has as it is stays
/// as it is, and so does one with a letter the command does not take: refused as it was written.
fn unbundled(command: &str, args: &[&str]) -> Vec<String> {
  let Some((_, options)) = SPOKEN.iter().find(|(name, _)| *name == command) else {
    return args.iter().map(|a| a.to_string()).collect();
  };
  let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
  let as_written = |arg: &str| {
    options.iter().find(|option| {
      if let Some(prefix) = option.strip_suffix('*') {
        arg.starts_with(prefix)
      } else if let Some(prefix) = option.strip_suffix('#') {
        arg.strip_prefix(prefix).is_some_and(digits)
      } else {
        option.strip_suffix('=').unwrap_or(option) == arg
      }
    })
  };
  let mut out = Vec::with_capacity(args.len());
  let mut it = args.iter();
  while let Some(&arg) = it.next() {
    if arg == "--" {
      out.push(arg.to_string());
      out.extend(it.map(|a| a.to_string()));
      break;
    }
    let takes_value = |option: &&&str| option.ends_with('=');
    if let Some(option) = as_written(arg) {
      out.push(arg.to_string());
      if takes_value(&option)
        && let Some(value) = it.next()
      {
        out.push(value.to_string());
      }
      continue;
    }
    let Some(letters) = arg.strip_prefix('-').filter(|l| l.len() > 1 && !l.starts_with('-')) else {
      out.push(arg.to_string());
      continue;
    };
    let mut parts: Vec<String> = Vec::new();
    let mut wants_next = false;
    let mut whole = true;
    for (at, letter) in letters.char_indices() {
      let flag = format!("-{letter}");
      if options.contains(&flag.as_str()) {
        parts.push(flag);
      } else if options.iter().any(|o| o.strip_suffix('=') == Some(flag.as_str())) {
        let rest = &letters[at + letter.len_utf8()..];
        parts.push(flag);
        if rest.is_empty() {
          wants_next = true;
        } else {
          parts.push(rest.to_string());
        }
        break;
      } else {
        whole = false;
        break;
      }
    }
    if !whole {
      out.push(arg.to_string());
      continue;
    }
    out.extend(parts);
    if wants_next && let Some(value) = it.next() {
      out.push(value.to_string());
    }
  }
  out
}

/// Git's own commands (`git --list-cmds=main`, 2.43). An alias never stands in for one of them,
/// spoken here or not: Git looks for a command of its own first.
const GITS_OWN: &[&str] = &[
  "add",
  "am",
  "annotate",
  "apply",
  "archive",
  "bisect",
  "blame",
  "branch",
  "bugreport",
  "bundle",
  "cat-file",
  "check-attr",
  "check-ignore",
  "check-mailmap",
  "check-ref-format",
  "checkout",
  "checkout--worker",
  "checkout-index",
  "cherry",
  "cherry-pick",
  "clean",
  "clone",
  "column",
  "commit",
  "commit-graph",
  "commit-tree",
  "config",
  "count-objects",
  "credential",
  "credential-cache",
  "credential-cache--daemon",
  "credential-store",
  "daemon",
  "describe",
  "diagnose",
  "diff",
  "diff-files",
  "diff-index",
  "diff-tree",
  "difftool",
  "difftool--helper",
  "fast-export",
  "fast-import",
  "fetch",
  "fetch-pack",
  "filter-branch",
  "fmt-merge-msg",
  "for-each-ref",
  "for-each-repo",
  "format-patch",
  "fsck",
  "fsck-objects",
  "fsmonitor--daemon",
  "gc",
  "get-tar-commit-id",
  "grep",
  "hash-object",
  "help",
  "hook",
  "http-backend",
  "http-fetch",
  "http-push",
  "imap-send",
  "index-pack",
  "init",
  "init-db",
  "instaweb",
  "interpret-trailers",
  "log",
  "ls-files",
  "ls-remote",
  "ls-tree",
  "mailinfo",
  "mailsplit",
  "maintenance",
  "merge",
  "merge-base",
  "merge-file",
  "merge-index",
  "merge-octopus",
  "merge-one-file",
  "merge-ours",
  "merge-recursive",
  "merge-recursive-ours",
  "merge-recursive-theirs",
  "merge-resolve",
  "merge-subtree",
  "merge-tree",
  "mergetool",
  "mktag",
  "mktree",
  "multi-pack-index",
  "mv",
  "name-rev",
  "notes",
  "pack-objects",
  "pack-redundant",
  "pack-refs",
  "patch-id",
  "pickaxe",
  "prune",
  "prune-packed",
  "pull",
  "push",
  "quiltimport",
  "range-diff",
  "read-tree",
  "rebase",
  "receive-pack",
  "reflog",
  "remote",
  "remote-ext",
  "remote-fd",
  "remote-ftp",
  "remote-ftps",
  "remote-http",
  "remote-https",
  "repack",
  "replace",
  "request-pull",
  "rerere",
  "reset",
  "restore",
  "rev-list",
  "rev-parse",
  "revert",
  "rm",
  "send-pack",
  "sh-i18n--envsubst",
  "shell",
  "shortlog",
  "show",
  "show-branch",
  "show-index",
  "show-ref",
  "sparse-checkout",
  "stage",
  "stash",
  "status",
  "stripspace",
  "submodule",
  "submodule--helper",
  "subtree",
  "switch",
  "symbolic-ref",
  "tag",
  "unpack-file",
  "unpack-objects",
  "update-index",
  "update-ref",
  "update-server-info",
  "upload-archive",
  "upload-archive--writer",
  "upload-pack",
  "var",
  "verify-commit",
  "verify-pack",
  "verify-tag",
  "version",
  "web--browse",
  "whatchanged",
  "worktree",
  "write-tree",
];

/// The words of an alias, as Git splits them (`split_cmdline`): at blanks, but for what is
/// between quotes; a backslash takes the next character as it is, except between single quotes.
fn alias_words(value: &str) -> std::result::Result<Vec<String>, &'static str> {
  let mut words = Vec::new();
  let mut word = String::new();
  let (mut quoted, mut begun) = (None, false);
  let mut chars = value.trim().chars();
  while let Some(c) = chars.next() {
    match (quoted, c) {
      (None, c) if c.is_ascii_whitespace() => {
        if begun {
          words.push(std::mem::take(&mut word));
        }
        begun = false;
      }
      (None, '\'' | '"') => (quoted, begun) = (Some(c), true),
      (Some(open), c) if c == open => quoted = None,
      (_, '\\') if quoted != Some('\'') => match chars.next() {
        Some(next) => {
          word.push(next);
          begun = true;
        }
        None => return Err("cmdline ends with \\"),
      },
      (_, c) => {
        word.push(c);
        begun = true;
      }
    }
  }
  if quoted.is_some() {
    return Err("unclosed quote");
  }
  if begun {
    words.push(word);
  }
  Ok(words)
}

/// What `alias.<name>` is set to for a workspace with no Git beside it: in the workspace's own
/// configuration (`nv git config alias.<name> ...`), the last one set, or else in the user's.
fn alias_of(top: &Path, name: &str) -> Option<String> {
  let own = std::fs::read_to_string(top.join(".nv").join("git-config")).unwrap_or_default();
  // As every key of Git's: `alias.Lg` is the alias `lg` (twenty-fourth round: not found).
  let key = format!("alias.{name}");
  crate::git::configured(top, "alias", name, || {
    own.lines().rev().find_map(|line| line.split_once('=').filter(|(k, _)| same_key(k, &key)).map(|(_, v)| v.to_string()))
  })
}

/// What a command line that begins with an alias comes to, as Git expands one: `Ok(Ok(words))`,
/// the words of a command to run (the alias's, then what was typed after it, an alias among them
/// expanded in its turn), or `Ok(Err(exit))` where the alias was a line for the shell and has
/// been run. A name that is a command of Git's, or a program `git-<name>`, is no alias.
fn expanded(top: &Path, at: &Path, typed: &[String]) -> Res<std::result::Result<Vec<String>, i32>> {
  let mut words = typed.to_vec();
  let mut seen: Vec<String> = Vec::new();
  loop {
    let name = words[0].clone();
    let program = || {
      let named = format!("git-{name}");
      std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(&named).is_file()))
    };
    if name.starts_with('-') || GITS_OWN.contains(&name.as_str()) || program() {
      return Ok(Ok(words));
    }
    if seen.contains(&name) {
      let trail: String = seen
        .iter()
        .enumerate()
        .map(|(k, step)| {
          format!(
            "\n  {step} {}",
            if k == 0 {
              "<=="
            } else if k + 1 == seen.len() {
              "==>"
            } else {
              ""
            }
          )
        })
        .collect();
      return fatal(
        128,
        format!("fatal: alias loop detected: expansion of '{}' does not terminate:{}", seen[0], trail.trim_end_matches(' ')),
      );
    }
    let Some(value) = alias_of(top, &name) else { return Ok(Ok(words)) };
    seen.push(name.clone());
    if let Some(line) = value.strip_prefix('!') {
      // Git hands the line to the shell with what was typed after the alias as its arguments,
      // at the top of the tree, and says where the command was given from.
      let prefix = std::fs::canonicalize(at).ok().and_then(|at| at.strip_prefix(top).ok().map(Path::to_path_buf)).unwrap_or_default();
      let prefix = if prefix.as_os_str().is_empty() { String::new() } else { format!("{}/", prefix.display()) };
      let mut shell = std::process::Command::new("sh");
      shell.arg("-c").arg(format!("{line} \"$@\"")).arg(line).args(&words[1..]).current_dir(top).env("GIT_PREFIX", prefix);
      let status = crate::limits::run(&mut shell, crate::limits::command(), &format!("the alias `{name}` (`{line}`)"))?;
      return Ok(Err(status.code().unwrap_or(128)));
    }
    let alias = match alias_words(&value) {
      Ok(alias) => alias,
      Err(why) => return fatal(128, format!("fatal: bad alias.{name} string: {why}")),
    };
    match alias.first() {
      // Git's first word of an empty line is an empty one, which is no command (thirty-first round:
      // nv died of it as of an alias that was only options).
      None => return fatal(1, format!("expansion of alias '{name}' failed; '' is not a git command")),
      Some(first) if *first == name => return fatal(128, format!("fatal: recursive alias: {name}")),
      // Options before the command are Git's own to read, not a command's.
      Some(first) if first.starts_with('-') => return unsupported(format_args!("{name}` (an alias that begins with an option: {first})")),
      Some(_) => {}
    }
    words.splice(0..1, alias);
  }
}

/// The hooks Git runs for a command (as Git 2.43 was seen to), and whether `--no-verify` leaves
/// each out.
fn hooks_of(command: &str, args: &[&str]) -> Vec<(&'static str, bool)> {
  let merge = [("pre-merge-commit", true), ("commit-msg", true), ("prepare-commit-msg", false), ("post-merge", false)];
  let (refs, index) = (("reference-transaction", false), ("post-index-change", false));
  match command {
    "commit" => {
      let mut hooks = vec![("pre-commit", true), ("commit-msg", true), ("prepare-commit-msg", false), ("post-commit", false), refs, index];
      if options_given(command, args).iter().any(|(option, _)| *option == "--amend") {
        hooks.push(("post-rewrite", false));
      }
      hooks
    }
    "merge" => merge.into_iter().chain([refs, index]).collect(),
    "pull" => merge.into_iter().chain([("pre-rebase", false), ("post-rewrite", false), ("post-checkout", false), refs, index]).collect(),
    "checkout" | "switch" => vec![("post-checkout", false), refs, index],
    "restore" => vec![("post-checkout", false), index],
    "clone" => vec![("post-checkout", false), refs],
    "push" => vec![("pre-push", true), refs],
    "fetch" | "branch" | "tag" => vec![refs],
    "reset" => vec![refs, index],
    "add" | "rm" | "mv" => vec![index],
    _ => Vec::new(),
  }
}

/// With no Git beside a workspace nothing runs a hook. Where the configuration names a directory
/// of hooks (`core.hooksPath`: the workspace's own, set through `nv git config`, or else the
/// user's) and it holds one Git would run for this command, going ahead without it would be
/// something other than the command asked for: refused, saying which hook and what says that
/// none is wanted (mizchi/newvcs#37; they were passed over in silence).
fn unhooked(at: &Path, command: &str, args: &[&str]) -> Res<()> {
  let hooks = hooks_of(command, args);
  if hooks.is_empty() {
    return Ok(());
  }
  let top = workspace::top_of(at).and_then(|top| std::fs::canonicalize(top).ok());
  let own = top.as_ref().and_then(|top| std::fs::read_to_string(top.join(".nv").join("git-config")).ok()).unwrap_or_default();
  let set_here = own.lines().rev().find_map(|line| {
    let (key, value) = line.split_once('=')?;
    key.eq_ignore_ascii_case("core.hooksPath").then(|| value.to_string())
  });
  let root = top.clone().unwrap_or_else(|| at.to_path_buf());
  let Some(named) = crate::git::configured(&root, "core", "hookspath", || set_here).filter(|named| !named.is_empty()) else {
    return Ok(());
  };
  // As Git reads the path: `~/` is the user's home, and one that is not absolute is from the top.
  let dir = match named.strip_prefix("~/").and_then(|rest| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(rest))) {
    Some(home) => home,
    None => root.join(&named),
  };
  use std::os::unix::fs::PermissionsExt;
  let given = options_given(command, args);
  let left_out = given.iter().any(|(option, _)| *option == "--no-verify" || (command == "commit" && *option == "-n"));
  let runs = |name: &str| std::fs::metadata(dir.join(name)).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0);
  let Some((hook, skippable)) = hooks.into_iter().find(|(name, skippable)| !(left_out && *skippable) && runs(name)) else { return Ok(()) };
  let without = if skippable { "--no-verify leaves it out, as it does for Git, and " } else { "" };
  unsupported(format_args!(
    "{command}` (a {hook} hook is set in {}, and nv runs no hooks: {without}`nv git config core.hooksPath /dev/null` says none is to be run in this workspace)",
    dir.display()
  ))
}

/// Whether Git's configuration for the repository in `root` turns a switch on: set, and not to
/// something Git reads as false. A value Git would not read as either is taken as on, since Git
/// would stop on it rather than go ahead as if it were off.
fn switched_on(root: &Path, section: &str, key: &str) -> bool {
  crate::git::config_value(root, section, key).is_some_and(|value| crate::git::config_bool(&value) != Some(false))
}

/// The commands that read Git's index, or write it.
const READS_THE_INDEX: &[&str] = &[
  "add",
  "rm",
  "mv",
  "restore",
  "reset",
  "commit",
  "status",
  "diff",
  "blame",
  "checkout",
  "switch",
  "merge",
  "pull",
  "clone",
  "rev-parse",
  "cat-file",
  "fsck",
];

/// The commands that take pathspecs.
const TAKES_PATHSPECS: &[&str] = &["add", "rm", "restore", "reset", "commit", "status", "diff", "checkout", "log", "show"];

/// What the environment tells Git to do otherwise, and nv does not speak: refused before anything
/// is read or written (twenty-ninth round: each was passed over, and nv committed from and used
/// up the user's own index where a script had named another, or staged by a pattern Git took as a
/// name). `GIT_INDEX_FILE` names an index of Git's, which nv does not keep; with
/// `GIT_LITERAL_PATHSPECS` or `GIT_NOGLOB_PATHSPECS` Git takes a pattern as a name, and with
/// `GIT_ICASE_PATHSPECS` a name in any case, as the options of those names, which are not spoken
/// either, have it; a command given no path that either would read otherwise goes ahead.
fn unspoken_environment(command: &str, args: &[&str]) -> Res<()> {
  if std::env::var_os("GIT_INDEX_FILE").is_some() && READS_THE_INDEX.contains(&command) {
    return unsupported(format_args!(
      "{command}` with GIT_INDEX_FILE set (nv keeps an index of its own, and would read and change it, not the one named)"
    ));
  }
  if TAKES_PATHSPECS.contains(&command) {
    let words = positional(command, args);
    let patterned = words.iter().any(|word| word.contains(['*', '?', '[', '\\']) || word.starts_with(':'));
    for (name, applies) in
      [("GIT_LITERAL_PATHSPECS", patterned), ("GIT_NOGLOB_PATHSPECS", patterned), ("GIT_ICASE_PATHSPECS", !words.is_empty())]
    {
      if applies && crate::git::env_true(name) {
        return unsupported(format_args!("{command}` with {name} set (as the option of that name, nv reads no pathspec otherwise)"));
      }
    }
  }
  Ok(())
}

/// Where a commit Git would make is in another encoding than UTF-8 (`i18n.commitEncoding`), which
/// Git writes into the commit and nv does not, the value set.
fn encoded_otherwise(root: &Path) -> Option<String> {
  crate::git::config_value(root, "i18n", "commitencoding")
    .filter(|value| !value.trim().eq_ignore_ascii_case("utf-8") && !value.trim().eq_ignore_ascii_case("utf8"))
}

/// What the configuration has Git do to a commit it makes and nv does not do to one: sign it
/// (`commit.gpgSign`), or write it in another encoding than UTF-8 (`i18n.commitEncoding`). Why a
/// commit is refused, or `None`. Asked by `git commit` here, and by nv's own commands that make a
/// commit (mizchi/newvcs#94: `nv commit` made unsigned the commit `nv git commit` refused).
pub fn commit_not_spoken(root: &Path) -> Option<String> {
  if switched_on(root, "commit", "gpgsign") {
    return Some("commit.gpgSign is set, and nv signs nothing: Git would sign the commit".to_string());
  }
  encoded_otherwise(root).map(|encoding| format!("i18n.commitEncoding is {encoding}: Git would write the commit in it"))
}

/// Configuration that changes what Git commits, or whether it commits, and that nv does not speak:
/// where it is set, a command it bears on is refused before anything is read or written, as a
/// command or an option that is not spoken is (twenty-eighth round: each was passed over in
/// silence, and what was made was not what Git makes). A commit Git signs (`commit.gpgSign`,
/// `tag.gpgSign`, which signs every tag made) is not to be made unsigned; a commit Git writes in
/// another encoding (`i18n.commitEncoding`) has another id; with `core.symlinks` false Git checks
/// a link out as a file of its target, and takes such a file for the link. What bears on a merge
/// only where it makes a commit or stops is asked there (`unspoken_in_a_merge`).
fn unspoken_configuration(at: &Path, command: &str, args: &[&str]) -> Res<()> {
  let top = workspace::top_of(at).and_then(|top| std::fs::canonicalize(top).ok());
  let root = top.clone().unwrap_or_else(|| at.to_path_buf());
  let looks_at_files =
    ["add", "rm", "mv", "restore", "reset", "commit", "status", "diff", "blame", "checkout", "switch", "merge", "pull", "clone"];
  // An excludes file that is a directory Git cannot read, and dies where it first reads it:
  // in every `status` and `add`, and in another command that looks at files as it happens to
  // ask what is left out (thirtieth round: nv went on). Not `diff`, which never asks.
  if looks_at_files.contains(&command)
    && command != "diff"
    && crate::colocated::as_git(&root)
    && let Some(file) = crate::git::global_excludes(&root).filter(|file| file.is_dir())
  {
    if matches!(command, "status" | "add") {
      return fatal(128, format!("fatal: cannot use {} as an exclude file", file.display()));
    }
    return unsupported(format_args!("{command}` (core.excludesFile names a directory, which Git dies of where it reads it)"));
  }
  if command == "commit"
    && let Some(why) = commit_not_spoken(&root)
  {
    return unsupported(format_args!("commit` ({why})"));
  }
  // Checked of what is merged before Git looks at whether it moves forward.
  if matches!(command, "merge" | "pull") && switched_on(&root, "merge", "verifysignatures") {
    return unsupported(format_args!("{command}` (merge.verifySignatures is set: Git checks a signature nv's commits do not have)"));
  }
  let makes_a_tag =
    command == "tag" && !["-d", "-l", "--list"].iter().any(|option| has(args, option)) && !positional("tag", args).is_empty();
  if makes_a_tag && switched_on(&root, "tag", "gpgsign") {
    return unsupported("tag` (tag.gpgSign is set, and nv signs nothing: Git would sign the tag)");
  }
  // A message given without `-a` makes Git sign the tag under tag.forceSignAnnotated
  // (twenty-ninth round: nv made it unsigned).
  if makes_a_tag && !has(args, "-a") && value(args, &["-m"]).is_some() && switched_on(&root, "tag", "forcesignannotated") {
    return unsupported("tag -m` (tag.forceSignAnnotated is set, and nv signs nothing: Git would sign the tag)");
  }
  let symlinks = crate::git::config_value(&root, "core", "symlinks");
  if looks_at_files.contains(&command) && symlinks.is_some_and(|value| crate::git::config_bool(&value) == Some(false)) {
    return unsupported(format_args!(
      "{command}` (core.symlinks is false: Git would check a link out as a file holding its target, and nv makes the link)"
    ));
  }
  // Git takes the files it adds as unchanged from then on, whatever is done to them
  // (`core.ignoreStat`, which marks them `assume-unchanged`); nv looks (thirty-first round).
  if looks_at_files.contains(&command) && switched_on(&root, "core", "ignorestat") {
    return unsupported(format_args!("{command}` (core.ignoreStat is set: Git would take the files it adds as unchanged from then on)"));
  }
  // The attributes Git reads from a tree in place of the files' (`attr.tree`, and
  // `GIT_ATTR_SOURCE` over it): how a file is stored, compared and merged (thirty-first round: nv
  // read the `.gitattributes` on disk, and stored other bytes).
  let attr_source = std::env::var_os("GIT_ATTR_SOURCE")
    .map(|_| "GIT_ATTR_SOURCE".to_string())
    .or_else(|| crate::git::config_value(&root, "attr", "tree").map(|_| "attr.tree".to_string()));
  if let Some(source) = attr_source
    && (looks_at_files.contains(&command)
      || command == "show"
      || (command == "log" && args.iter().any(|a| matches!(*a, "-p" | "-u" | "--patch" | "--stat" | "--numstat" | "--shortstat"))))
  {
    return unsupported(format_args!("{command}` ({source} is set: Git would read the attributes from a tree, and nv reads the files')"));
  }
  // A branch made from a branch of this repository follows it under branch.autoSetupMerge=always
  // (or the branch it follows, under `inherit`); nv's follows only what it is made from on origin
  // (thirty-first round: nv said nothing of it, and Git's status then said where it stood).
  let makes_a_branch = match command {
    "branch" => !positional("branch", args).is_empty() && args.iter().all(|a| !a.starts_with('-') || matches!(*a, "-f" | "--force")),
    "switch" => ["-c", "-C", "--create", "--force-create"].iter().any(|option| has(args, option)),
    "checkout" => has(args, "-b") || has(args, "-B"),
    _ => false,
  };
  if makes_a_branch
    && !has(args, "--no-track")
    && let Some(how) =
      crate::git::config_value(&root, "branch", "autosetupmerge").filter(|how| matches!(how.as_str(), "always" | "inherit"))
  {
    return unsupported(format_args!("{command}` (branch.autoSetupMerge is {how}: Git would have the new branch follow another)"));
  }
  // A sparse checkout has Git write only what its patterns name, and say how much that is.
  if looks_at_files.contains(&command) && switched_on(&root, "core", "sparsecheckout") {
    return unsupported(format_args!("{command}` (core.sparseCheckout is set: Git would check out only what its patterns name)"));
  }
  // From a subdirectory, Git's diffs under diff.relative show only what is below it, named from
  // there: in `diff`, `show`, a `log` that shows changes, and what `commit` and `merge` say they
  // changed (thirty-first round: nv showed the whole tree).
  let below_top = std::fs::canonicalize(at).is_ok_and(|here| here != root);
  let shows_changes = match command {
    "diff" | "show" => true,
    // Asked as options, not as words: `-m -q` is a message (a review of the thirty-first round's
    // pull request).
    "commit" | "merge" | "pull" => !options_given(command, args).iter().any(|(option, _)| {
      matches!(*option, "-q" | "--quiet")
        || (option.len() > 2 && !option.starts_with("--") && option.ends_with('m') && option.contains('q'))
    }),
    "log" => {
      args.iter().any(|a| matches!(*a, "-p" | "-u" | "--patch" | "--stat" | "--numstat" | "--shortstat" | "--name-only" | "--name-status"))
    }
    _ => false,
  };
  if below_top && shows_changes && !has(args, "--no-relative") && switched_on(&root, "diff", "relative") {
    return unsupported(format_args!(
      "{command}` (diff.relative is set: Git would show only what is below this directory, named from here)"
    ));
  }
  // Where the file system tells case apart, core.ignoreCase=true has Git take `a.txt` for the
  // tracked `A.txt`; nv tells names apart as the file system does (twenty-ninth round: it staged a
  // second file). Where the file system folds case, nv folds too, as Git does there.
  // Outside a workspace (a `clone` run in a Git checkout), the file system is asked: the name of
  // a directory on the way spelt in the other case (macOS CI: a clone inside a checkout was
  // refused, as no workspace there said that the file system folds).
  let folds = match &top {
    Some(_) => root.join(workspace::META.to_ascii_uppercase()).join("workspace").is_file(),
    None => folds_case(&root),
  };
  if looks_at_files.contains(&command) && !folds && switched_on(&root, "core", "ignorecase") {
    return unsupported(format_args!(
      "{command}` (core.ignoreCase is set on a file system that tells case apart: Git would take names that differ in case for one)"
    ));
  }
  Ok(())
}

/// What the configuration says of a merge that makes a commit or stops for someone to settle, and
/// nv does not speak: refused before anything is written (twenty-eighth round). `commit.gpgSign`
/// and `i18n.commitEncoding`, as for a commit; `merge.log` (or its older name `merge.summary`),
/// which puts the merged commits' subjects in the message; `merge.conflictStyle` other than
/// `merge`, which writes the base's lines between the markers.
fn unspoken_in_a_merge(repo: &Repo, name: &str) -> Res<()> {
  let root = &repo.ws.root;
  if switched_on(root, "commit", "gpgsign") {
    return unsupported(format_args!("merge {name}` (commit.gpgSign is set, and nv signs nothing: Git would sign the merge commit)"));
  }
  if let Some(encoding) = encoded_otherwise(root) {
    return unsupported(format_args!("merge {name}` (i18n.commitEncoding is {encoding}: Git would write the merge commit in it)"));
  }
  for key in ["log", "summary"] {
    if switched_on(root, "merge", key) {
      return unsupported(format_args!("merge {name}` (merge.{key} is set: Git would list the merged commits in the message)"));
    }
  }
  if let Some(style) = crate::git::config_value(root, "merge", "conflictstyle").filter(|style| style != "merge") {
    return unsupported(format_args!("merge {name}` (merge.conflictStyle is {style}: Git would mark what met otherwise)"));
  }
  // Each side's files are put through the rules of line endings before they are merged.
  if switched_on(root, "merge", "renormalize") {
    return unsupported(format_args!("merge {name}` (merge.renormalize is set: Git would merge the files as its rules store them)"));
  }
  Ok(())
}

/// Whether Git records conflicts and settles them as before (`rerere.enabled`): where it is not
/// set, Git does so in a repository that has a directory for it, which nv never makes.
fn rerere_enabled(root: &Path) -> bool {
  switched_on(root, "rerere", "enabled")
}

/// Git's refusal of `git pull --rebase` over changes not committed to the files it tracks, or
/// `None` where there are none: what is not tracked does not stop it. For a workspace whose
/// `pull --rebase` is nv's sync, which would put such changes back on top where Git asks for
/// them to be committed or stashed first.
pub fn refusal_to_rebase(root: &Path) -> std::result::Result<Option<String>, String> {
  let repo = Repo::open_fetching(root, false).map_err(|fail| fail.message)?;
  let states = repo.states_of_tracked().map_err(|fail| fail.message)?;
  let unstaged = states.values().any(|state| state.unstaged().is_some());
  let staged = states.values().any(|state| state.staged().is_some());
  let lines = match (unstaged, staged) {
    (false, false) => return Ok(None),
    (true, false) => "error: cannot pull with rebase: You have unstaged changes.",
    (false, true) => "error: cannot pull with rebase: Your index contains uncommitted changes.",
    (true, true) => {
      "error: cannot pull with rebase: You have unstaged changes.\nerror: additionally, your index contains uncommitted changes."
    }
  };
  Ok(Some(format!("{lines}\nerror: Please commit or stash them.")))
}

pub fn run(args: &[String]) -> i32 {
  let code = answered(args);
  // Whatever held the workspace has let go of it: what was kept to be said is said. Where it
  // could not be written, the command that had otherwise done what was asked did not answer:
  // 128, as Git ends on a write to its output that failed.
  match crate::output::settle() {
    Err(why) => {
      eprintln!("{why}");
      if code == 0 { 128 } else { code }
    }
    Ok(()) => code,
  }
}

/// The commands that change the workspace: they say what they say as they go.
const WRITES: &[&str] = &["add", "rm", "mv", "restore", "reset", "commit", "checkout", "switch", "merge", "pull", "push"];

fn answered(args: &[String]) -> i32 {
  let mut args = args;
  let mut at = PathBuf::from(".");
  // `--no-pager` and `-P` say what nv does anyway, which pages nothing; handed on to a Git beside
  // it, which would (twenty-ninth round: they were refused).
  let mut unpaged: Vec<&str> = Vec::new();
  loop {
    match args {
      [flag, rest @ ..] if flag == "--no-pager" || flag == "-P" => {
        unpaged.push(flag);
        args = rest;
      }
      [flag, dir, rest @ ..] if flag == "-C" => {
        at = at.join(dir);
        args = rest;
      }
      _ => break,
    }
  }
  let Some((command, rest)) = args.split_first() else {
    eprintln!("usage: nv git <command> [<args>]");
    return 1;
  };
  // Which Git this stands in for is a question about Git: tools ask it before anything else.
  if matches!(command.as_str(), "--version" | "version" | "--help" | "help") {
    let real = std::env::var_os("NV_REAL_GIT").unwrap_or_else(|| "git".into());
    let handed = match crate::limits::handed_on() {
      Ok(handed) => handed,
      Err(why) => {
        eprintln!("fatal: {why}");
        return 128;
      }
    };
    return std::process::Command::new(real)
      .env("NV_GIT_HANDED_ON", handed)
      .args(args)
      .status()
      .map_or(127, |status| status.code().unwrap_or(1));
  }
  // The table itself, for whoever wants to know before running a script.
  if command == "--spoken" {
    for (name, options) in SPOKEN {
      println!("{name} {}", options.join(" "));
    }
    return 0;
  }
  // Where a Git repository has the directory, Git answers: whatever it speaks, with its own
  // index, configuration and hooks. nv's own commands follow it; nothing here stands in for it.
  let real_git = |at: &Path| -> i32 {
    use std::os::unix::process::CommandExt;
    let real = std::env::var_os("NV_REAL_GIT").unwrap_or_else(|| "git".into());
    // A `git` that is nv again would hand this back, and so on without end.
    let handed = match crate::limits::handed_on() {
      Ok(handed) => handed,
      Err(why) => {
        eprintln!("fatal: {why}");
        return 128;
      }
    };
    let failed = std::process::Command::new(real).env("NV_GIT_HANDED_ON", handed).arg("-C").arg(at).args(&unpaged).args(args).exec();
    eprintln!("nv: cannot run git: {failed}");
    127
  };
  // Told where a Git repository is, by an option or by the environment: that is a question for Git.
  if command.starts_with("--git-dir") || command.starts_with("--work-tree") || std::env::var_os("GIT_DIR").is_some() {
    // Unless it names none, in a workspace with no Git beside it: the `.git` a script names there
    // is not, and Git's "not a git repository" is no refusal (twenty-fourth round). Refused as
    // what is not spoken, with the repository as it was.
    // The options in any order, each with its value attached (`=`) or as the next word
    // (twenty-eighth round: `--work-tree <dir> --git-dir <dir>` was read as naming none).
    let mut named = None;
    let mut at_option = 0;
    while let Some(option) = args.get(at_option) {
      let (name, attached) = option.split_once('=').map_or((option.as_str(), None), |(name, value)| (name, Some(value)));
      if name != "--git-dir" && name != "--work-tree" {
        break;
      }
      let value = match attached {
        Some(value) => Some(value),
        None => {
          at_option += 1;
          args.get(at_option).map(String::as_str)
        }
      };
      if name == "--git-dir" {
        named = value.map(PathBuf::from);
      }
      at_option += 1;
    }
    let named = named.or_else(|| std::env::var_os("GIT_DIR").map(PathBuf::from));
    let is_git = |dir: &Path| at.join(dir).join("HEAD").is_file();
    let no_git_beside = workspace::top_of(&at).is_some_and(|top| !top.join(".git").exists());
    if named.as_deref().is_none_or(|dir| !is_git(dir)) && no_git_beside {
      eprintln!(
        "nv: `git {command}` is not supported (where Git has no repository beside the workspace, nv answers for it, and takes no Git directory or work tree named)"
      );
      return 125;
    }
    return real_git(&at);
  }
  if !matches!(command.as_str(), "init" | "clone")
    && let Ok(start) = std::fs::canonicalize(&at)
  {
    // Git looks no higher than `GIT_CEILING_DIRECTORIES` lets it (twenty-ninth round: nv found
    // the workspace above one, and committed).
    let ceiling = crate::git::ceiling_of(&start);
    let mut found = false;
    for dir in start.ancestors() {
      if dir != start && ceiling.as_deref().is_some_and(|ceiling| !dir.starts_with(ceiling) || dir == ceiling) {
        break;
      }
      let (workspace, repository) = (dir.join(".nv").join("workspace").is_file(), dir.join(".git").exists());
      if repository {
        return real_git(&at);
      }
      if workspace {
        found = true;
        break;
      }
    }
    if !found && ceiling.is_some() {
      eprintln!("fatal: not a git repository (or any of the parent directories): .git");
      return 128;
    }
  }
  // What Git cannot read of its configuration it dies of before it does anything (twenty-ninth
  // round: nv read past it, and committed).
  let config_root = workspace::top_of(&at).and_then(|top| std::fs::canonicalize(top).ok()).unwrap_or_else(|| at.clone());
  let looked_up = if SPOKEN.iter().any(|(name, _)| name == command) { command.as_str() } else { "" };
  match crate::git::config_failure(&config_root, looked_up) {
    Ok(said) => {
      for line in said {
        eprintln!("{line}");
      }
    }
    Err(why) => {
      eprintln!("{why}");
      return 128;
    }
  }
  read_output_settings(&config_root);
  // A name that is no command may be an alias, as it is to Git: looked for only then.
  let aliased: Vec<String>;
  let (command, rest) = match workspace::top_of(&at).filter(|_| !SPOKEN.iter().any(|(name, _)| name == command)) {
    Some(top) => match std::fs::canonicalize(&top).map_err(|e| Fail::from(e.to_string())).and_then(|top| expanded(&top, &at, args)) {
      Ok(Ok(words)) => {
        aliased = words;
        aliased.split_first().expect("an alias is a word at least")
      }
      Ok(Err(exit)) => return exit,
      Err(fail) => {
        if !fail.message.is_empty() {
          eprintln!("{}", fail.message);
        }
        return fail.code;
      }
    },
    None => (command, rest),
  };
  let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
  let rest = unbundled(command, &rest);
  let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
  // An undo of a catching-up cut short has left files half written: nothing that writes goes on
  // from them until it is finished (third pass).
  // The reset given is the one cut short, and finishing that is all of it.
  let reset_finished = std::cell::Cell::new(false);
  let open = || {
    let mut repo = Repo::open(&at)?;
    let writes = WRITES.contains(&command.as_str());
    // A move of the files cut short (`switch`, `reset --hard`, `merge`) is finished first by a
    // command that writes, and said by one that only looks, which changes nothing.
    if let Some(cut) = workspace::moved_half(&repo.ws) {
      if writes {
        workspace::finish_moving(&mut repo.store, &mut repo.ws)?;
        eprintln!("nv: finished the `git {cut}` that was cut short while it was writing files here");
      } else {
        eprintln!(
          "nv: a `git {cut}` was cut short while it was writing files here, and what is shown is half of it: the next command that changes anything finishes it"
        );
      }
    }
    // An abort of a merge cut short is finished by the abort again; nothing else that writes goes
    // on from its half (ninety-first round: a commit concluded the merge with none of its changes).
    if workspace::aborting(&repo.ws).exists() {
      let again = command.as_str() == "merge" && rest.contains(&"--abort");
      if !writes {
        eprintln!("nv: {}; what is shown is half of it", workspace::ABORT_CUT_SHORT);
      } else if !again {
        return fatal(128, format!("fatal: {}", workspace::ABORT_CUT_SHORT));
      }
    }
    // A reset killed between moving HEAD and what is staged is finished by a command that writes,
    // and said by one that only looks (ninety-first round).
    // `branch` and `tag` that make, move or remove a ref read HEAD as the reset left it: it is
    // finished first (ninety-second round: a branch was made at the commit the reset left).
    let names = matches!(command.as_str(), "branch" | "tag")
      && rest.iter().any(|a| !a.starts_with('-') || matches!(*a, "-d" | "-D" | "-m" | "-M" | "-c" | "-C" | "-f" | "--delete" | "--force"))
      && !rest.iter().any(|a| matches!(*a, "-l" | "--list" | "--contains" | "--merged" | "--no-merged" | "--points-at" | "--show-current"));
    if workspace::resetting(&repo.ws).exists() {
      if writes || names {
        reset_finished.set(command.as_str() == "reset" && repo.is_noted_reset(&rest));
        repo.finish_reset()?;
        eprintln!("nv: finished the `git reset` that was cut short here");
      } else {
        eprintln!("nv: {}; what is shown is half of it", workspace::RESET_CUT_SHORT);
      }
    }
    // A commit killed once it was the head left what it staged noted as staged: a command that
    // writes lets go of it before it moves anything, as the commit would have (eighteenth round:
    // a `switch` carried it to another branch).
    if writes && repo.ws.index_ahead() {
      repo.set_staged(&repo.staged())?;
      // And the merge it concluded (ninety-third round: its note stayed, and the next commit
      // was a second, empty merge); then the commit's note goes, its entries in the index.
      repo.end_merge();
      workspace::ahead_kept(&repo.ws)?;
    }
    if workspace::undoing(&repo.ws).exists() {
      if writes {
        return fatal(128, format!("fatal: {}", workspace::UNDO_CUT_SHORT));
      }
      // One that only looks goes on, and says what it is looking at (fourth pass: `git status`
      // said nothing of it).
      eprintln!("nv: {}; what is shown is half of it", workspace::UNDO_CUT_SHORT);
    }
    // Nor while a restore is cut short: its files are half the state it went to, and the restore
    // that finishes it writes them again (nineteenth round: `git add -A` and `git commit` made a
    // commit of the half-written files, which `nv commit` refused).
    if let Some(cut) = workspace::cut_short(&repo.ws) {
      let said = workspace::cut_short_said(&cut);
      if writes {
        return fatal(128, format!("fatal: {said}"));
      }
      eprintln!("nv: {said}; what is shown is half of it");
    }
    // Nor while an arrival is cut short: its files are half the ref's, and the sync that finishes
    // it writes them again from what it noted (the oracle of formal/stop: `git add` there staged
    // a file the arrival was still writing).
    if workspace::arriving(&repo.ws).exists() {
      const CUT_SHORT: &str = "a sync was cut short while it was writing files here: `nv sync <dir>` (or `git pull --rebase`) finishes it, and nothing is staged or committed until then";
      if writes {
        return fatal(128, format!("fatal: {CUT_SHORT}"));
      }
      eprintln!("nv: {CUT_SHORT}; what is shown is half of it");
    }
    // `add` reads such a path as Git does, a directory's only (twenty-fifth round), and so do
    // `log`, `show` and `diff` (twenty-eighth round).
    // `ls-tree` matches what the tree has, not the disk (forty-third round: `ls-tree -r HEAD d/`
    // was refused where `d` was a file on disk and a directory in the commit).
    if !matches!(command.as_str(), "add" | "log" | "show" | "diff" | "ls-tree") {
      slash_on_a_file(&repo, command, &rest)?;
    }
    Ok(repo)
  };
  // One that only looks holds the workspace while it reads, not while somebody reads what it
  // says. (Not `init`, `clone` and `fetch`, which take their time and say how they get on.)
  if !WRITES.contains(&command.as_str()) && !matches!(command.as_str(), "init" | "clone" | "fetch") {
    crate::output::keep();
  }
  let result = permitted(command, &rest)
    .and_then(|()| unspoken_environment(command, &rest))
    .and_then(|()| unhooked(&at, command, &rest))
    .and_then(|()| unspoken_configuration(&at, command, &rest))
    .and_then(|()| unspoken_output(&at, command, &rest))
    .and_then(|()| match command.as_str() {
      "init" => init(&at, &rest),
      "clone" => clone(&at, &rest),
      "add" => add(open()?, &rest),
      "rm" => rm(open()?, &rest),
      "mv" => mv(open()?, &rest),
      "restore" => restore(open()?, &rest),
      "reset" => {
        let repo = open()?;
        if reset_finished.get() {
          return Ok(0);
        }
        reset(repo, &rest)
      }
      "commit" => commit(open()?, &rest),
      "status" => status(open()?, &rest),
      "log" => log(open()?, &rest),
      "blame" => blame(open()?, &rest),
      "show" => show(open()?, &rest),
      "diff" => diff_command(open()?, &rest),
      "rev-parse" => rev_parse(open()?, &rest),
      "cat-file" => cat_file(open()?, &rest),
      "ls-tree" => ls_tree(open()?, &rest),
      "branch" => branch(open()?, &rest),
      "tag" => tag(open()?, &rest),
      "checkout" => checkout(open()?, &rest, "-b", "checkout"),
      "switch" => checkout(open()?, &rest, "-c", "switch"),
      "merge" => merge(open()?, &rest),
      "config" => config(open()?, &rest),
      "fsck" => fsck(open()?),
      "fetch" => {
        let mut repo = open()?;
        match repo.meta("git-origin").exists() {
          true => fetch(&mut repo, !quiet(&rest)).map(|_| 0),
          false => no_origin(&repo, "fetch", &rest),
        }
      }
      "pull" => pull(open()?, &rest),
      "remote" => remote(open()?, &rest),
      "push" => push(open()?, &rest),
      other => unsupported(other),
    });
  match result {
    Ok(code) => code,
    Err(fail) => {
      if !fail.message.is_empty() {
        eprintln!("{}", reported(&fail.message));
      }
      fail.code
    }
  }
}

/// A message as Git reports one (`vreportf`): a control character but a tab or a newline is a `?`,
/// so that a name cannot write to the terminal (twenty-seventh round). Hints are Git's advice, and
/// are left as they are.
fn reported(message: &str) -> std::borrow::Cow<'_, str> {
  if !message.chars().any(|c| c.is_ascii_control() && c != '\t' && c != '\n') {
    return message.into();
  }
  let lines = message.split('\n').map(|line| {
    if line.starts_with("hint:") {
      line.to_string()
    } else {
      line.chars().map(|c| if c.is_ascii_control() && c != '\t' { '?' } else { c }).collect()
    }
  });
  lines.collect::<Vec<_>>().join("\n").into()
}

/// What the system says of an error, without Rust's "(os error N)" after it: Git's words are the
/// C library's.
fn os_words(error: &std::io::Error) -> String {
  let text = error.to_string();
  match text.rfind(" (os error ") {
    Some(at) if text.ends_with(')') => text[..at].to_string(),
    _ => text,
  }
}

/// How many characters of an id Git prints when it prints a short one: seven, and more in a
/// repository with enough objects that seven would soon not tell them apart.
static ABBREV: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(7);

fn abbrev() -> usize {
  ABBREV.load(std::sync::atomic::Ordering::Relaxed)
}

/// Git's rule: half the number of bits it takes to count the objects, rounded up, and never under
/// seven (`msb(count) + 1` bits: forty-third round, nv took one bit fewer, and printed seven
/// characters where Git prints eight from 16,384 objects on).
fn abbrev_for(objects: usize) -> usize {
  let bits = usize::BITS - objects.max(1).leading_zeros();
  (bits as usize).div_ceil(2).clamp(7, 40)
}

/// A message as Git keeps one given on the command line (`git stripspace`): no blank lines
/// before it or after it, no run of blank lines inside it, no spaces at the end of a line.
/// What Git takes for blank space in a message (its own `isspace`): not a form feed, a vertical
/// tab, or any space beyond ASCII (twenty-fifth round: they were stripped, and the commit had
/// another id).
const GIT_BLANK: [char; 4] = [' ', '\t', '\n', '\r'];

fn cleaned(message: &str) -> String {
  let mut out: Vec<&str> = Vec::new();
  for line in message.split('\n').map(|line| line.trim_end_matches(GIT_BLANK)) {
    if line.is_empty() && out.last().is_none_or(|last| last.is_empty()) {
      continue;
    }
    out.push(line);
  }
  while out.last().is_some_and(|last| last.is_empty()) {
    out.pop();
  }
  out.join("\n")
}

/// What a line begins with that `commit.cleanup=strip` takes for a comment, once the command has
/// read the configuration (`read_cleanup`); `None` where only blank space is cleaned off.
static COMMENTED: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// How `commit.cleanup` has Git clean a message a commit is made with, where no editor runs (as
/// none does here): `strip` takes out every line that begins with `core.commentChar` (`#`) as
/// well as blank space; `whitespace`, and `default` and `scissors`, which are that without an
/// editor, take out blank space. `verbatim` is not spoken, nor a comment character Git would
/// choose (`auto`) or refuse; a mode Git does not know is Git's error (twenty-eighth round: the
/// configuration was not read, and a comment was committed).
fn read_cleanup(repo: &Repo, command: &str) -> Res<()> {
  let mode = crate::git::configured(&repo.ws.root, "commit", "cleanup", || repo.config("commit.cleanup"));
  let commented = match mode.as_deref() {
    None | Some("default" | "whitespace" | "scissors") => None,
    Some("strip") => match crate::git::comment_string(&repo.ws.root) {
      None => Some("#".to_string()),
      Some(auto) if auto.eq_ignore_ascii_case("auto") => {
        return unsupported(format_args!("{command}` (commit.cleanup=strip with core.commentChar={auto})"));
      }
      Some(mark) => Some(mark),
    },
    Some("verbatim") => return unsupported(format_args!("{command}` (commit.cleanup=verbatim, which keeps a message exactly as given)")),
    Some(other) => return fatal(128, format!("fatal: Invalid cleanup mode {other}")),
  };
  let _ = COMMENTED.set(commented);
  Ok(())
}

/// What a merge's message says of the branch it is made on: ` into <branch>`, unless the branch
/// is one `merge.suppressDest` names (patterns, as many as are given; an empty one clears those
/// before it), or, where it names none, `main` or `master` (twenty-ninth round: it was not read).
fn into_branch(root: &Path, branch: Option<&str>) -> String {
  let Some(branch) = branch else { return String::new() };
  let given = crate::git::config_values(root, "merge", "suppressdest");
  let mut patterns: Vec<String> = Vec::new();
  for value in &given {
    match value.as_deref() {
      Some("") => patterns.clear(),
      Some(pattern) => patterns.push(pattern.to_string()),
      None => {}
    }
  }
  if given.is_empty() {
    patterns = vec!["main".into(), "master".into()];
  }
  let suppressed = patterns.iter().any(|pattern| {
    gix_glob::wildmatch(pattern.as_bytes().into(), branch.as_bytes().into(), gix_glob::wildmatch::Mode::NO_MATCH_SLASH_LITERAL)
  });
  if suppressed { String::new() } else { format!(" into {branch}") }
}

/// What a line of a message begins with to be a comment (`core.commentChar` or
/// `core.commentString`, of any length as Git 2.45 and later take it): `#` unless one is set;
/// `auto`, which has Git choose one when it writes a message for an editor, is `#` where it
/// writes none.
fn comment_string(root: &Path) -> String {
  match crate::git::comment_string(root) {
    Some(mark) if !mark.eq_ignore_ascii_case("auto") => mark,
    _ => "#".to_string(),
  }
}

/// A message a commit is made with, cleaned as Git cleans it (`read_cleanup`).
fn cleaned_message(message: &str) -> String {
  match COMMENTED.get().cloned().flatten() {
    Some(mark) => cleaned(&message.split('\n').filter(|line| !line.starts_with(mark.as_str())).collect::<Vec<_>>().join("\n")),
    None => cleaned(message),
  }
}

/// Why Git makes no commit of a message, cleaned: one that is empty as Git counts it, nothing but
/// blank lines and sign-off lines (sixteenth round: a message of a `Signed-off-by:` alone made a
/// commit); or one with a NUL in it, which ends a message where Git reads one (twenty-fourth
/// round: nv made one of `-F` a file that held one). Asked once there is known to be something
/// to commit, as Git asks (thirteenth round).
fn message_refused(message: &str) -> Option<Fail> {
  // Blank as Git's `isspace` has it: not a form feed or a vertical tab (thirtieth round: a message
  // of a form feed was taken for empty).
  let signed_off_only = message.split('\n').all(|line| line.starts_with("Signed-off-by: ") || line.trim_matches(GIT_BLANK).is_empty());
  if message.is_empty() || signed_off_only {
    return Some(Fail { code: 1, message: "Aborting commit due to empty commit message.".into() });
  }
  message.contains('\0').then(|| Fail {
    code: 128,
    message: "error: a NUL byte in commit log message not allowed.\nfatal: failed to write commit object".into(),
  })
}

/// Whether a message read off something already made (the commit amended, a merge's own) is
/// cleaned again: only where comments are taken out, which they may hold.
fn cleaned_again(message: String) -> String {
  if COMMENTED.get().is_some_and(Option::is_some) { cleaned_message(&message) } else { message }
}

/// Whether Git would take this as the name of a branch or a tag (`git check-ref-format`).
fn ref_name_ok(name: &str) -> bool {
  let part_ok = |part: &str| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock");
  // `@` alone is refused as a whole ref's name, `refs/heads/@` is not (twenty-seventh round).
  // `HEAD` is refused by the callers: as a branch's name, and since Git 2.56 as a tag's.
  !name.is_empty()
    && !name.starts_with('-')
    && !name.ends_with('.')
    && !name.contains("..")
    && !name.contains("@{")
    && !name.bytes().any(|b| b <= b' ' || b == 0x7f || b"~^:?*[\\".contains(&b))
    && name.split('/').all(part_ok)
}

impl Repo {
  /// Refuse a name Git would refuse, for a branch (`heads`) or a tag (`tags`): one that is
  /// not a name, or one that is, or is inside, a name there already.
  fn new_ref(&self, kind: &str, name: &str) -> Res<()> {
    let what = if kind == "heads" { "branch" } else { "tag" };
    // Git 2.56 refuses `HEAD` as a tag's name too (Git 2.43 made the tag).
    if !ref_name_ok(name) || name == "HEAD" {
      // Git ends one sentence with a stop and not the other, and says where the rules are
      // only of a branch's.
      if what == "tag" {
        return fatal(128, format!("fatal: '{name}' is not a valid tag name."));
      }
      return fatal(128, format!("fatal: '{name}' is not a valid branch name{}", self.ref_syntax_hint()));
    }
    let taken = self.store.refs_under(kind).into_iter().map(|(other, _)| other).find(|other| {
      let inside = |a: &str, b: &str| a.len() > b.len() && a.starts_with(b) && a.as_bytes()[b.len()] == b'/';
      inside(other, name) || inside(name, other)
    });
    match taken {
      Some(other) => {
        fatal(128, format!("fatal: cannot lock ref 'refs/{kind}/{name}': 'refs/{kind}/{other}' exists; cannot create 'refs/{kind}/{name}'"))
      }
      None => Ok(()),
    }
  }

  /// A path of the repository as Git shows it to someone standing where the command was run.
  fn shown(&self, path: &[u8]) -> Vec<u8> {
    let here: Vec<&[u8]> = self.prefix.split(|&b| b == b'/').filter(|part| !part.is_empty()).collect();
    let dir = path.ends_with(b"/");
    let there: Vec<&[u8]> = path.strip_suffix(b"/").unwrap_or(path).split(|&b| b == b'/').collect();
    let shared = here.iter().zip(&there).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<&[u8]> = vec![b".."; here.len() - shared];
    parts.extend(&there[shared..]);
    // The directory the command is run in, or one above it, is a directory to Git, shown with a
    // slash: `./`, `../` (seventeenth round: a file `b` shown from inside a directory `b` was `../b`).
    let mut shown = parts.join(&b'/');
    if dir || shared == there.len() {
      shown.extend_from_slice(if shown.is_empty() { b"./" } else { b"/" });
    }
    shown
  }
}

fn quiet(args: &[&str]) -> bool {
  args.iter().any(|a| *a == "-q" || *a == "--quiet")
}

/// The arguments that are not options: after `permitted`, what is left once
/// the options and their values are taken away.
fn positional<'a>(command: &str, args: &[&'a str]) -> Vec<&'a str> {
  let options = SPOKEN.iter().find(|(name, _)| *name == command).map_or(&[][..], |(_, o)| *o);
  let mut out = Vec::new();
  let mut it = args.iter();
  let mut only_paths = false;
  while let Some(&arg) = it.next() {
    if only_paths || !arg.starts_with('-') {
      out.push(arg);
    } else if arg == "--" {
      only_paths = true;
    } else if options.iter().any(|o| o.ends_with('=') && o.strip_suffix('=') == Some(arg)) {
      it.next();
    }
  }
  out
}

/// The options of a command line in order, each with the value it takes where `SPOKEN` says it
/// takes one: what follows such an option is its value, whatever it looks like. Up to `--`.
fn options_given<'a>(command: &str, args: &[&'a str]) -> Vec<(&'a str, Option<&'a str>)> {
  let options = SPOKEN.iter().find(|(name, _)| *name == command).map_or(&[][..], |(_, o)| *o);
  let mut out = Vec::new();
  let mut it = args.iter();
  while let Some(&arg) = it.next() {
    if arg == "--" {
      break;
    }
    if !arg.starts_with('-') || arg == "-" {
      continue;
    }
    let takes = options.iter().any(|o| o.strip_suffix('=') == Some(arg));
    out.push((arg, if takes { it.next().copied() } else { None }));
  }
  out
}

fn value<'a>(args: &[&'a str], names: &[&str]) -> Option<&'a str> {
  args.iter().position(|a| names.contains(a)).and_then(|i| args.get(i + 1)).copied()
}

fn has(args: &[&str], name: &str) -> bool {
  args.contains(&name)
}

fn init(at: &Path, args: &[&str]) -> Res<i32> {
  let attached = args.iter().find_map(|a| a.strip_prefix("--initial-branch="));
  let root = match positional("init", args)[..] {
    [] => at.to_path_buf(),
    [dir] => at.join(dir),
    _ => return unsupported("init` with more than one directory"),
  };
  // The configuration of the repository being made, as Git reads it: an `includeIf "gitdir:…"`
  // holds of where it will be (thirtieth round: asked of the directory `init` was run in, and the
  // branch was `master` where Git's was the one the included file named).
  let configured = crate::git::config_value(&root, "init", "defaultbranch");
  let branch = attached.or_else(|| value(args, &["-b", "--initial-branch"])).or(configured.as_deref()).unwrap_or("master");
  if !ref_name_ok(branch) || branch == "HEAD" {
    return fatal(128, format!("fatal: invalid initial branch name: '{branch}'"));
  }
  templated(&root, &root, "init")?;
  std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
  if root.join(".nv").join("workspace").exists() {
    return unsupported("init` in a directory that already has a repository");
  }
  workspace::init(&root)?;
  crate::write_whole(&root.join(".nv").join("git-head"), format!("ref: {branch}\n"))?;
  if !quiet(args) {
    let full = std::fs::canonicalize(&root).map_err(|e| e.to_string())?;
    println!("Initialized empty nv repository in {}/.nv/", full.display());
  }
  Ok(0)
}

/// Git copies a template into the repository it makes (`init.templateDir`, `GIT_TEMPLATE_DIR`):
/// hooks that run at a commit, rules of what is left out, configuration. nv makes no such files,
/// and a repository made from a template that has any is refused before anything is made
/// (thirty-first round: the template's `pre-commit` refused Git's commit and nv committed, and
/// its `info/exclude` left out a file nv added). A template named by a relative path is looked for
/// from `from`: `init` looks from the repository it makes, as Git copies the template once it is
/// there, and `clone` from where it is run (a review of the thirty-first round's pull request:
/// `init` looked from where it was run).
fn templated(root: &Path, from: &Path, command: &str) -> Res<()> {
  let named = match std::env::var_os("GIT_TEMPLATE_DIR") {
    Some(dir) => Some(("GIT_TEMPLATE_DIR", dir.to_string_lossy().into_owned())),
    None => crate::git::config_value(root, "init", "templatedir")
      .and_then(|dir| crate::git::expand_user(&dir))
      .map(|dir| ("init.templateDir", dir)),
  };
  let Some((by, dir)) = named.filter(|(_, dir)| !dir.is_empty()) else { return Ok(()) };
  // A repository not yet made is a directory not yet there: what is named through it is named
  // as the words say, and it is itself empty when Git copies from it. Past it, or named whole,
  // a `..` is what the file system makes of it, beyond a link too.
  let at = if Path::new(&dir).is_absolute() || from.exists() { from.join(&dir) } else { made_through(&from.join(&dir)) };
  if !root.exists() && made_through(&at) == made_through(root) {
    return Ok(());
  }
  match std::fs::read_dir(&at).map(|mut listed| listed.next().is_some()) {
    Ok(true) => {
      return unsupported(format_args!(
        "{command}` with a template ({by} names {dir}, and nv makes the repository without what Git would copy from it)"
      ));
    }
    Ok(false) => {}
    // Git copies nothing from what is not a directory it can list, and says so.
    Err(_) => eprintln!("warning: templates not found in {dir}"),
  }
  Ok(())
}

/// `path` as the file system will take it once the directories it names that are not there yet
/// are made: a `..` in those is the words', a `..` in what is there is the file system's, beyond
/// a link too.
fn made_through(path: &Path) -> PathBuf {
  use std::path::Component;
  let mut there = PathBuf::new();
  let mut made: Vec<std::ffi::OsString> = Vec::new();
  for part in path.components() {
    match part {
      Component::CurDir => {}
      Component::ParentDir if !made.is_empty() => {
        made.pop();
      }
      Component::ParentDir => match std::fs::canonicalize(if there.as_os_str().is_empty() { Path::new(".") } else { &there }) {
        Ok(real) => there = real.parent().map(Path::to_path_buf).unwrap_or(real),
        Err(_) => there.push(".."),
      },
      Component::Normal(name) if made.is_empty() && std::fs::symlink_metadata(there.join(name)).is_ok() => there.push(name),
      Component::Normal(name) => made.push(name.to_owned()),
      other => there.push(other),
    }
  }
  made.iter().fold(there, |at, name| at.join(name))
}

/// Bring a Git repository's branches and tags into the store, as `origin`'s.
/// Tags become this repository's tags too, as Git has it. A ref another is in the way of is not
/// made, and the fetch fails (exit 1) once it has made the others, as Git's does.
fn fetch(repo: &mut Repo, say: bool) -> Res<crate::git::Refs> {
  let fetched = fetched(repo, say)?;
  fetched.write(&repo.store)?;
  if fetched.refused {
    return fatal(1, "");
  }
  Ok(fetched.refs)
}

/// What a fetch brought, with the branches of origin's it moves not yet moved: `pull` moves them
/// once it knows its merge is not refused, so that a refusal leaves them as they were (a review
/// of the thirty-first round's pull request: `origin/main` had moved under a merge nv refused).
struct Fetched {
  refs: crate::git::Refs,
  /// The branches of origin's here that move, and to what.
  moved: Vec<(String, Id)>,
  /// The tags the fetch made here, made before they are said to be new: a tag made since it was
  /// looked for, by another workspace on the store, stays, and is not said (a review of the
  /// thirty-first round's pull request). A pull whose merge is refused takes them back.
  tagged: Vec<(String, Id)>,
  /// Whether a ref was not made for another in its way: the fetch has failed, as Git's has.
  refused: bool,
}

impl Fetched {
  /// Where a branch of origin's is once the fetch is written.
  /// Origin's branch as fetched: none where origin no longer has it, whatever is still here of it
  /// (thirty-second round's twin: a branch origin had deleted was merged with as last seen).
  fn branch(&self, store: &Store, name: &str) -> Option<Id> {
    if !self.refs.heads.iter().any(|(there, _)| there == name) {
      return None;
    }
    let here = format!("remotes/origin/{name}");
    self.moved.iter().find(|(moved, _)| *moved == here).map(|(_, id)| *id).or_else(|| store.read_ref(&here))
  }

  fn write(&self, store: &Store) -> Res<()> {
    for (here, id) in &self.moved {
      store.set_ref(here, *id)?;
    }
    Ok(())
  }

  /// Take back the tags the fetch made, each only where it is still the one the fetch made: each
  /// is tried, and those that could not be removed are said (a review of the thirty-first round's
  /// pull request: a failure was taken for a tag already gone).
  fn untag(&self, store: &Store) -> std::result::Result<(), String> {
    let failed: Vec<String> =
      self.tagged.iter().filter_map(|(name, id)| store.compare_and_delete_ref(&format!("tags/{name}"), *id).err()).collect();
    if failed.is_empty() { Ok(()) } else { Err(failed.join("\nfatal: ")) }
  }
}

/// What a fetch says of one ref, in the order Git says it: the line it writes of a ref it
/// updated (its mark, what became of it, the ref there and here, and why, where it says why), or
/// an error it met, said as it is met.
enum Said {
  Line(char, String, String, String, Option<&'static str>),
  Error(String),
}

/// The refs a clone made, which Git keeps packed until they are written again: `.nv/git-packed`,
/// a line each of the id and the name. A ref in the way of a fetch is said with Git's hint about
/// pruning where Git has it loose, and without where Git has it packed.
type Packed = std::collections::HashSet<(Id, String)>;

fn packed(repo: &Repo) -> Packed {
  let text = std::fs::read_to_string(repo.meta("git-packed")).unwrap_or_default();
  let read = |line: &str| {
    let (id, name) = line.split_once(' ')?;
    Some((crate::unhex(id).and_then(|b| Id::try_from(b).ok())?, name.to_string()))
  };
  text.lines().filter_map(read).collect()
}

/// A ref Git has taken out of its packed refs, deleted: made again, it is loose.
fn unpacked(repo: &Repo, name: &str) -> Res<()> {
  let Ok(text) = std::fs::read_to_string(repo.meta("git-packed")) else { return Ok(()) };
  let kept: String =
    text.lines().filter(|line| line.split_once(' ').is_none_or(|(_, packed)| packed != name)).map(|l| format!("{l}\n")).collect();
  if kept.len() != text.len() {
    crate::write_whole(&repo.meta("git-packed"), kept.as_bytes())?;
  }
  Ok(())
}

/// A ref that a fetch cannot make for the refs in its way (`here`, under `refs/`): Git's error,
/// and whether one of those refs is loose to Git.
fn in_the_way(repo: &Repo, packed: &Packed, here: &str) -> Option<(String, bool)> {
  let found = repo.store.refs_in_the_way(here);
  let first = found.first()?;
  let loose = found.iter().any(|name| repo.store.read_ref(name).is_none_or(|id| !packed.contains(&(id, name.clone()))));
  Some((format!("error: cannot lock ref 'refs/{here}': 'refs/{first}' exists; cannot create 'refs/{here}'"), loose))
}

/// The objects of a Git repository's branches and tags in the store, and what the fetch is to
/// move here; said where `say` says so. A ref with another in its way is not made, and said
/// whatever `say` says, as Git says an error (thirty-second round: nv said the branch was new,
/// and died of the system's "File exists" with exit 128, after a pull had merged).
fn fetched(repo: &mut Repo, say: bool) -> Res<Fetched> {
  let Ok(origin) = std::fs::read_to_string(repo.meta("git-origin")) else {
    return fatal(128, "fatal: 'origin' does not appear to be a git repository");
  };
  let refs = import_refs(&mut repo.store, Path::new(origin.trim()))?;
  let mut said: Vec<Said> = Vec::new();
  let (mut moved, mut tagged) = (Vec::new(), Vec::new());
  let packed = packed(repo);
  // Whether a ref was in the way, and whether one of those in the way is loose to Git.
  let (mut refused, mut loose) = (false, false);
  const UNABLE: Option<&str> = Some("unable to update local ref");
  // In the order of their names, as Git is told of them, after the one the branch here follows,
  // which Git takes first as the one to merge.
  let merged = repo.branch().and_then(|branch| repo.followed(&branch));
  let mut heads: Vec<&(String, Id)> = refs.heads.iter().collect();
  heads.sort_by_key(|(name, _)| (Some(name) != merged.as_ref(), name.clone()));
  // Whether a branch moved forward is asked only to say so, by a walk back from where it is now
  // that stops at where it was, once for each two commits (a review of the thirty-first round's
  // pull request: each branch walked the whole history, said or not).
  let mut forward: std::collections::HashMap<(Id, Id), bool> = std::collections::HashMap::new();
  for (name, id) in heads {
    let here = format!("remotes/origin/{name}");
    match repo.store.read_ref(&here) {
      Some(was) if was == *id => continue,
      Some(was) if say => {
        let (from, to) = (repo.git_oid(&was)?, repo.git_oid(id)?);
        let (from, to) = (&from[..abbrev()], &to[..abbrev()]);
        let ahead = match forward.get(&(was, *id)) {
          Some(ahead) => *ahead,
          None => {
            let ahead = reaches(&mut repo.store, *id, was)?;
            forward.insert((was, *id), ahead);
            ahead
          }
        };
        if ahead {
          said.push(Said::Line(' ', format!("{from}..{to}"), name.clone(), format!("origin/{name}"), None));
        } else {
          said.push(Said::Line('+', format!("{from}...{to}"), name.clone(), format!("origin/{name}"), Some("forced update")));
        }
      }
      Some(_) => {}
      None => {
        if let Some((error, is_loose)) = in_the_way(repo, &packed, &here) {
          said.push(Said::Error(error));
          said.push(Said::Line('!', "[new branch]".to_string(), name.clone(), format!("origin/{name}"), UNABLE));
          (refused, loose) = (true, loose || is_loose);
          continue;
        }
        said.push(Said::Line('*', "[new branch]".to_string(), name.clone(), format!("origin/{name}"), None));
      }
    }
    moved.push((here, *id));
  }
  // A tag is followed only where there is none of its name here: Git never moves a tag it has on
  // a fetch that names no tags (thirty-first round: nv took origin's tag of the same name in place
  // of the user's own, and in place of one origin had since moved).
  // Each is made here before it is said to be new, and only where the store still has none: one
  // another workspace made since this looked stays, and is not said (a review of the thirty-first
  // round's pull request: it was said, and then written over it).
  let new: Vec<&(String, Id)> = refs.tags.iter().filter(|(name, _)| repo.store.read_ref(&format!("tags/{name}")).is_none()).collect();
  crate::limits::pause_at("fetch-tags-looked");
  if !new.is_empty() {
    // Not named before it is in the store: an annotated tag is an object of its own.
    repo.store.flush()?;
  }
  for (name, id) in new {
    if let Some((error, is_loose)) = in_the_way(repo, &packed, &format!("tags/{name}")) {
      said.push(Said::Error(error));
      said.push(Said::Line('!', "[new tag]".to_string(), name.clone(), name.clone(), UNABLE));
      (refused, loose) = (true, loose || is_loose);
      continue;
    }
    if repo.store.compare_and_set_ref(&format!("tags/{name}"), None, *id)? {
      tagged.push((name.clone(), *id));
      said.push(Said::Line('*', "[new tag]".to_string(), name.clone(), name.clone(), None));
    }
  }
  // Where a ref in the way is loose to Git, it found it as a file where a directory had to be, or
  // the other way, which it takes for a stale branch (`STORE_REF_ERROR_DF_CONFLICT`).
  if loose {
    said.push(Said::Error(
      "error: some local refs could not be updated; try running\n 'git remote prune origin' to remove any old, conflicting branches".into(),
    ));
  }
  eprint!("{}", fetch_said(origin.trim(), &said, say));
  Ok(Fetched { refs, moved, tagged, refused })
}

/// Whether `ancestor` is `from` or one of its ancestors: a walk back from `from` that stops once
/// it is found.
pub(crate) fn reaches(store: &mut Store, from: Id, ancestor: Id) -> crate::Result<bool> {
  let mut seen = std::collections::HashSet::from([from]);
  let mut todo = vec![from];
  while let Some(at) = todo.pop() {
    if at == ancestor {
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

/// What Git's `fetch` writes of the refs it updated (`display_ref_update`): where from, before the
/// first line, then a line for each, the names of the refs there in a column as wide as the
/// widest (and never under ten) of those whose line would fit in 80 columns (thirty-first round:
/// nv said nothing). Its errors as they were met, the lines only where `say` says so.
fn fetch_said(url: &str, said: &[Said], say: bool) -> String {
  let columns = std::env::var("COLUMNS").ok().and_then(|n| n.parse::<usize>().ok()).filter(|n| *n > 0).unwrap_or(80);
  let column = said
    .iter()
    .filter_map(|said| match said {
      Said::Line(_, _, there, here, _) => Some((crate::width::of(there), crate::width::of(here))),
      Said::Error(_) => None,
    })
    .filter(|(there, here)| 21 + there + 4 + here < columns)
    .map(|(there, _)| there)
    .fold(10, usize::max);
  // The address without the slashes it ends in, nor a `.git` after them.
  let url = url.trim_end_matches('/');
  let url = match url.strip_suffix(".git") {
    Some(rest) if rest.len() > 1 => rest,
    _ => url,
  };
  let summary = 2 * abbrev() + 3;
  let mut text = String::new();
  let mut from_said = false;
  for said in said {
    match said {
      Said::Error(error) => {
        text.push_str(error);
        text.push('\n');
      }
      Said::Line(..) if !say => {}
      Said::Line(mark, what, there, here, why) => {
        if !from_said {
          text.push_str(&format!("From {url}\n"));
          from_said = true;
        }
        let pad = column.saturating_sub(crate::width::of(there));
        text.push_str(&format!(" {mark} {what:<summary$} {there}{:pad$} -> {here}", ""));
        if let Some(why) = why {
          text.push_str(&format!("  ({why})"));
        }
        text.push('\n');
      }
    }
  }
  text
}

/// `origin`, where there is one: the server and repository `nv remote` set, or else the Git
/// repository this one was cloned from. Listed, or its URL asked for; nothing else is spoken.
fn remote(repo: Repo, args: &[&str]) -> Res<i32> {
  let url = match &repo.ws.remote {
    Some(url) => Some(url.clone()),
    None => std::fs::read_to_string(repo.meta("git-origin")).ok().map(|o| o.trim().to_string()),
  };
  match positional("remote", args)[..] {
    [] => {
      if let Some(url) = url {
        if has(args, "-v") || has(args, "--verbose") {
          println!("origin\t{url} (fetch)\norigin\t{url} (push)");
        } else {
          println!("origin");
        }
      }
      Ok(0)
    }
    ["get-url", "origin"] if url.is_some() => {
      println!("{}", url.unwrap_or_default());
      Ok(0)
    }
    ["get-url", name] => fatal(2, format!("error: No such remote '{name}'")),
    _ => unsupported(format_args!("remote {}` (only the list, and `get-url`)", args.join(" "))),
  }
}

fn clone(at: &Path, args: &[&str]) -> Res<i32> {
  let (source, dir) = match positional("clone", args)[..] {
    // Into a directory named after the source, without the `.git` a bare repository's name ends in.
    [source] => {
      let name = Path::new(source.trim_end_matches('/')).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
      (source, PathBuf::from(name.strip_suffix(".git").filter(|n| !n.is_empty()).unwrap_or(&name)))
    }
    [source, dir] => (source, PathBuf::from(dir)),
    _ => return unsupported("clone` without a source and at most one directory"),
  };
  // As it was typed, made absolute and no more: Git writes this path into the
  // message of a merge a pull makes, and a commit's id is over its message.
  let source = source.strip_suffix('/').filter(|rest| !rest.is_empty()).unwrap_or(source);
  let origin = if Path::new(source).is_absolute() {
    PathBuf::from(source)
  } else {
    // Joined as text: Git keeps a `./` or `../` that was typed, and so must the message a pull writes.
    let here = std::env::current_dir().map_err(|e| e.to_string())?;
    // The directory as the shell names it, where that is this directory, as Git takes it: on
    // macOS `/tmp` is `/private/tmp` to the system, and `/tmp` to whoever typed the path.
    let here = std::env::var_os("PWD").map(PathBuf::from).filter(|pwd| pwd.is_absolute() && same_file(pwd, &here)).unwrap_or(here);
    let here = if at == Path::new(".") { here } else { here.join(at) };
    PathBuf::from(format!("{}/{source}", here.display()))
  };
  if !origin.is_dir() {
    if source.starts_with("http://") || source.starts_with("https://") {
      return unsupported(format_args!("clone {source}` (a ref of an nv server is taken with `nv clone <url> <ref> [<dir>]`)"));
    }
    return unsupported(format_args!("clone {source}` (only a Git repository on this machine)"));
  }
  let root = at.join(&dir);
  if root.exists() && std::fs::read_dir(&root).is_ok_and(|mut d| d.next().is_some()) {
    return fatal(128, format!("fatal: destination path '{}' already exists and is not an empty directory.", root.display()));
  }
  templated(&root, at, "clone")?;
  // Asked of the directory named and no other: Git is not let look above it, where a checkout
  // around it may stand (macOS CI: an nv workspace inside a pull request's detached checkout was
  // refused as detached, and one inside a checkout on a branch was cloned from that checkout).
  let asked = |args: &[&str]| {
    let mut git = crate::git::git(&origin);
    if let Some(parent) = origin.parent() {
      git.env("GIT_CEILING_DIRECTORIES", parent);
    }
    git.args(args).output().map_err(|e| format!("cannot run git: {e}"))
  };
  if !asked(&["rev-parse", "--git-dir"])?.status.success() {
    return fatal(128, format!("fatal: repository '{source}' does not exist"));
  }
  // Git checks out the commit a detached HEAD names, detached, which nv does not speak: refused
  // before anything is made (thirty-second round: an empty, unborn `master`, exit 0).
  if asked(&["symbolic-ref", "-q", "HEAD"])?.status.code() == Some(1) {
    return unsupported(format_args!("clone {source}` (its HEAD is detached, and Git would check its commit out detached)"));
  }
  let was_there = root.exists();
  if !quiet(args) {
    eprintln!("Cloning into '{}'...", dir.display());
  }
  let done = cloned(&root, &origin, !quiet(args));
  if done.is_err() {
    // A clone that did not come about leaves nothing that would pass for a repository.
    let _ = if was_there { std::fs::remove_dir_all(root.join(".nv")) } else { std::fs::remove_dir_all(&root) };
  }
  done
}

/// Whether two paths are one directory or file to the file system.
/// Whether the file system `dir` is on takes names that differ in case for one: the nearest
/// directory on the way whose name has a letter, spelt with each ASCII letter in the other case,
/// is the same directory. Nothing is written.
fn folds_case(dir: &Path) -> bool {
  let Ok(dir) = std::fs::canonicalize(dir) else { return false };
  for at in dir.ancestors() {
    let Some(name) = at.file_name().and_then(|name| name.to_str()) else { continue };
    if !name.bytes().any(|b| b.is_ascii_alphabetic()) {
      continue;
    }
    let other: String =
      name.chars().map(|c| if c.is_ascii_uppercase() { c.to_ascii_lowercase() } else { c.to_ascii_uppercase() }).collect();
    return same_file(at, &at.with_file_name(other));
  }
  false
}

fn same_file(a: &Path, b: &Path) -> bool {
  use std::os::unix::fs::MetadataExt;
  match (std::fs::metadata(a), std::fs::metadata(b)) {
    (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
    _ => false,
  }
}

fn cloned(root: &Path, origin: &Path, say: bool) -> Res<i32> {
  std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
  workspace::init(root)?;
  crate::write_whole(&root.join(".nv").join("git-origin"), origin.as_os_str().as_bytes())?;
  let mut repo = Repo::open(root)?;
  let refs = fetch(&mut repo, false)?;
  // What Git's clone writes packed: origin's branches and the tags.
  let packed: String = refs
    .heads
    .iter()
    .map(|(name, id)| format!("{} remotes/origin/{name}\n", hex(id)))
    .chain(refs.tags.iter().map(|(name, id)| format!("{} tags/{name}\n", hex(id))))
    .collect();
  crate::write_whole(&repo.meta("git-packed"), packed.as_bytes())?;
  // A copy of a repository on this machine is said to be done once it is made, and one of a
  // repository with no branch to be of an empty one before that.
  if refs.heads.is_empty() {
    eprintln!("warning: You appear to have cloned an empty repository.");
  }
  if say {
    eprintln!("done.");
  }
  // A branch origin is on that has no commit, beside others that have, is said once it is done.
  if !refs.heads.is_empty() && refs.current.as_ref().is_some_and(|current| !refs.heads.iter().any(|(name, _)| name == current)) {
    eprintln!("warning: remote HEAD refers to nonexistent ref, unable to checkout");
  }
  // One local branch, the one the source is on, and the files of its tip.
  let branch = refs.current.clone().unwrap_or_else(|| "master".to_string());
  repo.set_branch(&branch)?;
  repo.set_follows(&branch)?;
  if let Some((_, tip)) = refs.heads.iter().find(|(name, _)| *name == branch) {
    repo.store.set_ref(&format!("heads/{branch}"), *tip)?;
    workspace::switch(&mut repo.store, &mut repo.ws, *tip)?;
    // The commit the workspace was made at: where it goes back to if what it does next cannot go on a server's ref.
    repo.ws.start = Some(*tip);
    repo.ws.save()?;
  }
  Ok(0)
}

/// Git's refusal of a fast-forward that cannot be had, with its hint unless `advice.diverging`
/// turns it off (thirty-second round's twin: no hint).
fn no_fast_forward<T>(repo: &Repo) -> Res<T> {
  let hint = if advised(repo, "diverging") {
    "hint: Diverging branches can't be fast-forwarded, you need to either:\nhint:\nhint: \tgit merge --no-ff\nhint:\nhint: or:\nhint:\nhint: \tgit rebase\nhint:\nhint: Disable this message with \"git config set advice.diverging false\"\n"
  } else {
    ""
  };
  fatal(128, format!("{hint}fatal: Not possible to fast-forward, aborting."))
}

/// `fetch`, `pull` and `push` where there is no `origin`, in Git's words for each: a fetch of no
/// remote named does nothing, and one named is no repository (thirty-second round: all three were
/// "not a git repository", exit 128).
fn no_origin(repo: &Repo, command: &str, args: &[&str]) -> Res<i32> {
  const UNREAD: &str = "fatal: 'origin' does not appear to be a git repository\nfatal: Could not read from remote repository.\n\nPlease make sure you have the correct access rights\nand the repository exists.";
  let named = !positional(command, args).is_empty();
  match command {
    "fetch" if !named => Ok(0),
    "push" if !named => fatal(
      128,
      "fatal: No configured push destination.\nEither specify the URL from the command-line or configure a remote repository using\n\n    git remote add <name> <url>\n\nand then push using the remote name\n\n    git push <name>\n\nTo push to multiple remotes at once, configure a remote group using\n\n    git config remotes.<groupname> \"<remote1> <remote2>\"\n\nand then push using the group name\n\n    git push <groupname>\n",
    ),
    "pull" if !named => fatal(
      1,
      format!(
        "There is no tracking information for the current branch.\nPlease specify which branch you want to merge with.\nSee git-pull(1) for details.\n\n    git pull <remote> <branch>\n\nIf you wish to set tracking information for this branch you can do so with:\n\n    git branch --set-upstream-to=<remote>/<branch> {}\n",
        repo.branch().unwrap_or_default()
      ),
    ),
    "pull" => fatal(1, UNREAD),
    _ => fatal(128, UNREAD),
  }
}

fn pull(mut repo: Repo, args: &[&str]) -> Res<i32> {
  // How the configuration says to join the two, read before anything is fetched: a rebase
  // (`branch.<name>.rebase`, else `pull.rebase`, unless `--no-rebase` is typed) is not spoken;
  // `pull.ff` is handed to the merge as Git hands it (twenty-eighth round: neither was read).
  let rebase = repo
    .branch()
    .and_then(|branch| {
      Some((format!("branch.{branch}.rebase"), crate::git::config_value(&repo.ws.root, &format!("branch \"{branch}\""), "rebase")?))
    })
    .or_else(|| Some(("pull.rebase".to_string(), crate::git::config_value(&repo.ws.root, "pull", "rebase")?)));
  if let Some((key, value)) =
    rebase.as_ref().filter(|(_, value)| !has(args, "--no-rebase") && crate::git::config_bool(value) != Some(false))
  {
    return unsupported(format_args!("pull` ({key} is {value}: Git would rebase)"));
  }
  let ff = match crate::git::config_value(&repo.ws.root, "pull", "ff") {
    Some(value) if value == "only" => Some("--ff-only"),
    Some(value) => match crate::git::config_bool(&value) {
      Some(true) => Some("--ff"),
      Some(false) => Some("--no-ff"),
      None => return fatal(128, format!("fatal: invalid value for 'pull.ff': '{value}'")),
    },
    None => None,
  };
  let ff_only = has(args, "--ff-only") || ff == Some("--ff-only");
  // Nothing is fetched over files left unmerged, nor into a merge under way, as Git says before
  // it fetches (thirty-second round: nv fetched, and the merge was refused after).
  if !repo.unmerged().is_empty() {
    return fatal(
      128,
      "error: Pulling is not possible because you have unmerged files.\nhint: Fix them up in the work tree, and then use 'git add/rm <file>'\nhint: as appropriate to mark resolution and make a commit.\nfatal: Exiting because of an unresolved conflict.",
    );
  }
  if repo.merging().is_some() {
    return fatal(
      128,
      "error: You have not concluded your merge (MERGE_HEAD exists).\nhint: Please, commit your changes before merging.\nfatal: Exiting because of unfinished merge.",
    );
  }
  if !repo.meta("git-origin").exists() {
    return no_origin(&repo, "pull", args);
  }
  let fetched = fetched(&mut repo, !quiet(args))?;
  // A fetch that could not make a ref fails, and Git's pull with it, before any merge: the refs
  // it could make are made (thirty-second round: nv merged, and then died of the ref).
  if fetched.refused {
    fetched.write(&repo.store)?;
    return fatal(1, "");
  }
  let done = merged_by_pull(&mut repo, args, &fetched, rebase.is_some(), ff, ff_only);
  // Origin's branches move as Git moves them, whatever came of the merge, unless it is a merge nv
  // refuses: a refusal leaves everything as it was, and takes back the tags the fetch made.
  if let Err(refusal) = &done
    && refusal.code == UNSUPPORTED
  {
    // A tag that stays makes the repository other than it was, which exit 125 would say it is:
    // the refusal is said, and then what was left.
    if let Err(kept) = fetched.untag(&repo.store) {
      return fatal(128, format!("{}\nfatal: {kept}", refusal.message));
    }
  } else {
    fetched.write(&repo.store)?;
  }
  done
}

/// What a pull does once it has fetched: the merge of the branch of origin's that the branch here
/// follows, as it is in what was fetched.
fn merged_by_pull(repo: &mut Repo, args: &[&str], fetched: &Fetched, rebase: bool, ff: Option<&str>, ff_only: bool) -> Res<i32> {
  // A branch that follows nothing is not pulled into (thirteenth round: it was merged with the
  // branch of its name on origin, a commit Git would not make).
  if let Some(branch) = repo.branch().filter(|b| !repo.follows(b)) {
    return fatal(
      1,
      format!(
        "There is no tracking information for the current branch.\nPlease specify which branch you want to merge with.\nSee git-pull(1) for details.\n\n    git pull <remote> <branch>\n\nIf you wish to set tracking information for this branch you can do so with:\n\n    git branch --set-upstream-to=origin/<branch> {branch}\n"
      ),
    );
  }
  let Some(branch) = repo.branch() else { return fatal(1, "You are not currently on a branch.") };
  // The branch of origin's this one follows: its own name, or the one it was made from.
  let followed = repo.followed(&branch).unwrap_or_else(|| branch.clone());
  let Some(theirs) = fetched.branch(&repo.store, &followed) else {
    return fatal(
      1,
      format!("Your configuration specifies to merge with the ref 'refs/heads/{followed}'\nfrom the remote, but no such ref was fetched."),
    );
  };
  // Where both sides have commits the other lacks, Git wants to be told how to join them.
  if let Some(ours) = repo.ws.head {
    let diverged = !ancestors(&mut repo.store, theirs)?.contains(&ours) && !ancestors(&mut repo.store, ours)?.contains(&theirs);
    // Only forward, typed or configured, says so before anything else; then a pull that was told
    // neither how to join nor whether to move only forward wants to be.
    if diverged && ff_only {
      return no_fast_forward(repo);
    }
    // With the hint Git gives whatever advice says (thirty-second round's twin: none).
    if diverged && !has(args, "--no-rebase") && !rebase && ff.is_none() {
      return fatal(
        128,
        "hint: You have divergent branches and need to specify how to reconcile them.\nhint: You can do so by running one of the following commands sometime before\nhint: your next pull:\nhint:\nhint:   git config pull.rebase false  # merge\nhint:   git config pull.rebase true   # rebase\nhint:   git config pull.ff only       # fast-forward only\nhint:\nhint: You can replace \"git config\" with \"git config --global\" to set a default\nhint: preference for all repositories. You can also pass --rebase, --no-rebase,\nhint: or --ff-only on the command line to override the configured default per\nhint: invocation.\nfatal: Need to specify how to reconcile divergent branches.",
      );
    }
  }
  let origin = std::fs::read_to_string(repo.meta("git-origin")).unwrap_or_default();
  let into = into_branch(&repo.ws.root, Some(&branch));
  // Git names where it pulled from without the `.git` a repository's directory may end in.
  let from = origin.trim();
  let from = from.strip_suffix(".git").unwrap_or(from);
  let message = format!("Merge branch '{followed}' of {from}{into}");
  // The commit that was fetched is merged by its id, as Git's pull hands it to its merge: the
  // id is what the markers of a file with both versions name.
  let target = repo.git_oid(&theirs)?;
  let mut forwarded: Vec<&str> = args.iter().copied().filter(|a| *a == "-q" || *a == "--quiet" || *a == "--ff-only").collect();
  // What `pull.ff` says, unless `--ff-only` was typed: `--ff` too, which says over `merge.ff`.
  if let Some(said) = ff.filter(|_| !has(args, "--ff-only")) {
    forwarded.push(said);
  }
  forwarded.extend(["-m", &message, &target]);
  PULLING.store(true, std::sync::atomic::Ordering::Relaxed);
  merge_in(repo, &forwarded)
}

/// The merge is a pull's, and the message it is given is the pull's own, not one the user gave:
/// a pull that only moves the branch forward says nothing of it (twenty-fourth round: it said
/// the `-m` was ignored).
static PULLING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether a name finds more than one ref for `git push`, as Git counts: more than one strong
/// match (under heads or tags, or by a name from the top of refs), or no strong match and more
/// than one weak one (a remote's, by a name that does not say so).
fn ambiguous_to_push(repo: &Repo, named: &str) -> bool {
  let found = repo.all_named(named);
  let from_top = named.starts_with("refs/") || ["heads/", "tags/", "remotes/"].iter().any(|top| named.starts_with(top));
  let weak = if from_top { 0 } else { found.iter().filter(|(kind, _)| *kind == Named::Remote).count() };
  let strong = found.len() - weak;
  strong > 1 || (strong == 0 && weak > 1)
}

/// Write this branch's commits into the Git repository it was cloned from
/// and move the branch there, if that is a step forward for it.
fn push(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let Ok(origin) = std::fs::read_to_string(repo.meta("git-origin")) else {
    return no_origin(&repo, "push", args);
  };
  let origin = PathBuf::from(origin.trim());
  let (Some(branch), Some(head)) = (repo.branch(), repo.ws.head) else {
    return fatal(128, "fatal: You are not currently on a branch with a commit.");
  };
  // One thing is pushed: the branch one is on, to the branch of that name on `origin`.
  match positional("push", args)[..] {
    [] | ["origin"] if !repo.follows(&branch) => {
      return fatal(
        128,
        format!(
          "fatal: The current branch {branch} has no upstream branch.\nTo push the current branch and set the remote as upstream, use\n\n    git push --set-upstream origin {branch}\n\nTo have this happen automatically for branches without a tracking\nupstream, see 'push.autoSetupRemote' in 'git help config'.\n"
        ),
      );
    }
    // A branch that follows one of another name is not pushed by Git's default (`simple`)
    // without being told where to.
    [] | ["origin"] if repo.followed(&branch).is_some_and(|theirs| theirs != branch) => {
      let theirs = repo.followed(&branch).unwrap_or_default();
      return fatal(
        128,
        format!(
          "fatal: The upstream branch of your current branch does not match\nthe name of your current branch.  To push to the upstream branch\non the remote, use\n\n    git push origin HEAD:{theirs}\n\nTo push to the branch of the same name on the remote, use\n\n    git push origin HEAD\n\nTo choose either option permanently, see push.default in 'git help config'.\n\nTo avoid automatically configuring an upstream branch when its name\nwon't match the local branch, see option 'simple' of branch.autoSetupMerge\nin 'git help config'.\n"
        ),
      );
    }
    [] | ["origin"] => {}
    // A name that finds more than one ref here is not pushed, as Git will not choose (sixth pass:
    // a branch with the name of a tag, or named like a remote's, made a branch on origin). As Git
    // counts: a match under refs/remotes by a name that does not begin there is weak, and one
    // strong match with any weak ones is no choice to make (seventh pass: a branch `origin/dev`
    // beside origin's `dev` was refused).
    ["origin", named] if named == branch && ambiguous_to_push(&repo, named) => {
      return fatal(
        1,
        format!("error: src refspec {named} matches more than one\nerror: failed to push some refs to '{}'", origin.display()),
      );
    }
    ["origin", named] if named == branch => {}
    _ => return unsupported(format_args!("push {}` (only the current branch, to the branch of its name on origin)", args.join(" "))),
  }
  let ask = |args: &[&str]| -> String {
    let out = crate::git::git(&origin).args(args).output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default()
  };
  // Git refuses to move a branch that a working tree is sitting on.
  if ask(&["rev-parse", "--is-bare-repository"]) != "true" && ask(&["symbolic-ref", "-q", "--short", "HEAD"]) == branch {
    return fatal(1, format!("error: refusing to update checked out branch: refs/heads/{branch}"));
  }
  let theirs = ask(&["rev-parse", "-q", "--verify", &format!("refs/heads/{branch}")]);
  let mut was = None;
  if !theirs.is_empty() {
    let known = unhex(&theirs).and_then(|b| <[u8; 20]>::try_from(b).ok()).and_then(|oid| repo.store.of_git(&oid));
    was = known;
    // In Git's words, quiet or not: a commit there that is not here is to be fetched first, and
    // one here that this branch is not on is one it is behind (thirty-second round's twin: nv's
    // own words, once `push` said what it moved).
    if !known.is_some_and(|theirs| ancestors(&mut repo.store, head).is_ok_and(|a| a.contains(&theirs))) {
      let (why, advice, hint) = match known {
        None => (
          "fetch first",
          "pushFetchFirst",
          "hint: Updates were rejected because the remote contains work that you do not\nhint: have locally. This is usually caused by another repository pushing to\nhint: the same ref. If you want to integrate the remote changes, use\nhint: 'git pull' before pushing again.",
        ),
        Some(_) => (
          "non-fast-forward",
          "pushNonFFCurrent",
          "hint: Updates were rejected because the tip of your current branch is behind\nhint: its remote counterpart. If you want to integrate the remote changes,\nhint: use 'git pull' before pushing again.",
        ),
      };
      let to = origin.display();
      let summary = 2 * abbrev() + 3;
      let mut said =
        format!("To {to}\n ! {:<summary$} {branch} -> {branch} ({why})\nerror: failed to push some refs to '{to}'", "[rejected]");
      if advised(&repo, "pushUpdateRejected") && advised(&repo, advice) {
        said.push_str(&format!("\n{hint}\nhint: See the 'Note about fast-forwards' in 'git push --help' for details."));
      }
      return fatal(1, said);
    }
  }
  crate::git::export(&mut repo.store, &head, &origin, &format!("refs/heads/{branch}"))?;
  repo.store.set_ref(&format!("remotes/origin/{branch}"), head)?;
  // What moved on origin, or that nothing did, as Git says it on its errors (thirty-second round:
  // nv said nothing).
  if !quiet(args) {
    let summary = 2 * abbrev() + 3;
    match was {
      Some(was) if was == head => eprintln!("Everything up-to-date"),
      Some(_) => {
        let moved = format!("{}..{}", &theirs[..abbrev()], &repo.git_oid(&head)?[..abbrev()]);
        eprintln!("To {}\n   {moved:<summary$} {branch} -> {branch}", origin.display());
      }
      None => eprintln!("To {}\n * {:<summary$} {branch} -> {branch}", origin.display(), "[new branch]"),
    }
  }
  Ok(0)
}

fn under(paths: &[Vec<u8>], path: &[u8]) -> bool {
  paths.iter().any(|p| p.is_empty() || p == path || (path.len() > p.len() && path.starts_with(p) && path[p.len()] == b'/'))
}

/// Git's warning, on its errors, of each of these files of the working tree whose line endings
/// what is stored of it would not give back, as it warns when it reads one to store it or to
/// compare it (sixteenth round: nv said nothing). Found by the look that read them.
fn warn_of_line_endings<'a>(repo: &Repo, paths: impl IntoIterator<Item = &'a [u8]>) {
  let found = repo.line_endings.borrow();
  if found.is_empty() {
    return;
  }
  for path in paths {
    if let Some(change) = found.get(path) {
      eprintln!("warning: in the working copy of '{}', {change} the next time Git touches it", String::from_utf8_lossy(path));
    }
  }
}

/// `states`, with each file a `.gitattributes` staged for removal in the same pass speaks of read
/// as Git's staging reads it, where that is not as the look read it; `None` where nothing is.
///
/// Git stages the files it knows in the index's order, removals with the rest, and then those it
/// does not know; it reads a file's rules from the disk, or from its index where the disk has none,
/// and keeps the rules of each directory on the way to a file while the next file is on the same
/// way (its attribute stack). So a `.gitattributes` gone from the disk still speaks of a file read
/// before its removal is staged, and of every later file of a directory whose rules were read
/// then; it speaks of none read after, in a directory first come to after (fortieth round: the
/// look read them all by the index as it was, and `commit -a` made another commit than Git's).
/// Git reads the rules, too, of a file whose times leave it in doubt, before it stages anything:
/// those reads are not followed here (`docs/git.md`).
fn as_git_stages(
  repo: &Repo,
  states: &std::collections::BTreeMap<Vec<u8>, State>,
  pick: &dyn Fn(&[u8], &State) -> bool,
) -> Res<Option<std::collections::BTreeMap<Vec<u8>, State>>> {
  let staging = |path: &[u8], state: &State| pick(path, state) && (state.unmerged || !state.disk_is_index);
  let dir_of = |path: &[u8]| path.iter().rposition(|&b| b == b'/').map_or(&path[..0], |at| &path[..at]).to_vec();
  let removed: std::collections::BTreeSet<Vec<u8>> = states
    .iter()
    .filter(|(path, state)| staging(path, state) && state.index.is_some() && state.disk.is_none())
    .filter(|(path, _)| path.rsplit(|&b| b == b'/').next() == Some(&b".gitattributes"[..]))
    .filter(|(path, _)| std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path))).is_err())
    .map(|(path, _)| dir_of(path))
    .collect();
  if removed.is_empty() {
    return Ok(None);
  }
  let read = |state: &State| state.disk.as_ref().is_some_and(|(mode, _)| *mode != MODE_LINK);
  // The files Git knows, in the index's order with the removals; then those it does not.
  let known = states.iter().filter(|(path, state)| staging(path, state) && state.index.is_some());
  let unknown = states.iter().filter(|(path, state)| staging(path, state) && state.index.is_none());
  let mut gone_now: std::collections::HashSet<&[u8]> = Default::default();
  // Each directory on the way to the file last read, and whether its file was gone from the
  // index when the rules were read.
  let mut stack: Vec<(Vec<u8>, bool)> = Vec::new();
  let mut again: Vec<(&Vec<u8>, Vec<Vec<u8>>)> = Vec::new();
  for (path, state) in known.chain(unknown) {
    let dir = dir_of(path);
    if path.ends_with(b".gitattributes") && removed.contains(&dir) && state.disk.is_none() {
      gone_now.insert(&path[..path.len() - b".gitattributes".len()]);
      continue;
    }
    if !read(state) {
      continue;
    }
    let mut way: Vec<Vec<u8>> = vec![Vec::new()];
    way.extend(dir.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| dir[..at].to_vec()));
    if !dir.is_empty() {
      way.push(dir.clone());
    }
    let kept = stack.iter().zip(&way).take_while(|((held, _), on)| held == *on).count();
    stack.truncate(kept);
    for on in &way[kept..] {
      let file = if on.is_empty() { Vec::new() } else { [on.as_slice(), b"/"].concat() };
      stack.push((on.clone(), gone_now.contains(file.as_slice())));
    }
    let without: Vec<Vec<u8>> = stack.iter().filter(|(_, gone)| *gone).map(|(dir, _)| dir.clone()).collect();
    if !without.is_empty() {
      again.push((path, without));
    }
  }
  if again.is_empty() {
    return Ok(None);
  }
  let mut states = states.clone();
  let mut warnings = repo.line_endings.borrow_mut();
  for (path, without) in again {
    let Some((mode, bytes)) = on_disk_as_is(&repo.ws.root, path) else { continue };
    let mut eols = crate::eol::Eols::of_workspace(&repo.ws.root, &repo.store.dir).without(without);
    let state = states.get_mut(path).expect("a path of the states");
    let stored = eols.to_store_at(path, &bytes, state.index.map(|e| e.id));
    match crate::eol::round_trip_warning(eols.how(path), &bytes, stored.as_deref()) {
      Some(said) => warnings.insert(path.clone(), said),
      None => warnings.remove(path),
    };
    state.disk = Some((mode, stored.map_or(bytes, std::sync::Arc::new)));
  }
  Ok(Some(states))
}

/// Put into the index what is on disk now, for the paths of `states` that `pick` chooses.
fn stage(repo: &mut Repo, states: &std::collections::BTreeMap<Vec<u8>, State>, pick: &dyn Fn(&[u8], &State) -> bool) -> Res<()> {
  // What the rules leave out and the index does not have is not added, whatever asked for it.
  let pick = |path: &[u8], state: &State| !state.ignored && pick(path, state);
  let read_again = as_git_stages(repo, states, &pick)?;
  let states = read_again.as_ref().unwrap_or(states);
  // A name no tree may have, to Git as to nv (one NTFS or HFS+ takes for `.git`, a link at
  // `.gitmodules`): Git adds none of what it was asked to, and says which path.
  let unnameable = states
    .iter()
    .filter(|(path, state)| pick(path, state) && (state.unmerged || !state.disk_is_index))
    .find(|(path, state)| state.disk.as_ref().is_some_and(|(mode, _)| crate::manifest::unrecordable(path, Some(*mode)).is_some()));
  if let Some((path, _)) = unnameable {
    let path = String::from_utf8_lossy(path);
    return Err(Fail {
      code: 128,
      message: format!("error: invalid path '{path}'\nerror: unable to add '{path}' to index\nfatal: adding files failed"),
    });
  }
  // What Git would put through a filter on its way into the index is not put there as it is on
  // disk (mizchi/newvcs#37): refused before anything is staged.
  let from_disk = states
    .iter()
    .filter(|(path, state)| pick(path, state) && (state.unmerged || !state.disk_is_index))
    .filter(|(_, state)| state.disk.as_ref().is_some_and(|(mode, _)| *mode != crate::manifest::MODE_LINK))
    .map(|(path, _)| path.as_slice());
  let filtered = crate::drivers::filtered(&repo.ws.root, from_disk);
  if !filtered.is_empty() {
    let (paths, why) = crate::drivers::filtered_said(&filtered);
    return Err(Fail { code: UNSUPPORTED, message: format!("nv: adding {paths} to the index is not supported: {why}") });
  }
  warn_of_line_endings(
    repo,
    states
      .iter()
      .filter(|(path, state)| pick(path, state) && (state.unmerged || !state.disk_is_index))
      .filter(|(_, state)| state.disk.as_ref().is_some_and(|(mode, _)| *mode != crate::manifest::MODE_LINK))
      .map(|(path, _)| path.as_slice()),
  );
  let mut staged = repo.staged();
  let mut unmerged = repo.unmerged();
  let mut read_as = repo.read_as();
  for (path, state) in states.iter().filter(|(path, state)| pick(path, state) && (state.unmerged || !state.disk_is_index)) {
    // Adding an unmerged file says the file is now as it should be.
    unmerged.remove(path);
    let entry = match &state.disk {
      Some((mode, bytes)) => {
        let entry = Entry { mode: *mode, id: repo.store.put(Kind::Blob, bytes, state.index.or(state.head).map(|e| e.id))? };
        read_as.insert(
          path.clone(),
          workspace::noted_as_read(&repo.ws.root.join(std::ffi::OsStr::from_bytes(path)), entry, repo.looked_from.get()),
        );
        repo.noted_now.borrow_mut().insert(path.clone());
        Some(entry)
      }
      None if state.disk_is_index => state.index,
      // Known only as staged (a removal, say), and there on disk: what the look over the files did
      // not list is as the last commit has it.
      // (A directory standing there is not the file.)
      // Unless the index had let it go and the rules now leave it out: then it stays out, as an
      // untracked file the rules ignore is not added.
      // (Nor is a file beyond a link that stands where one of its directories was: seventeenth
      // round, the removal of a file was not committed where the link led to one of its name.)
      None
        if workspace::link_on_the_way(&repo.ws.root, path).is_none()
          && std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path))).is_ok_and(|meta| !meta.is_dir())
          && !(state.index.is_none() && crate::ignore::is_ignored(&repo.ws.root, path)) =>
      {
        state.head
      }
      None => None,
    };
    // An index entry that says what HEAD says is no entry at all.
    if entry == state.head {
      staged.remove(path);
    } else {
      staged.insert(path.clone(), entry);
    }
  }
  repo.store.flush()?;
  if repo.notes_unmerged() || workspace::stopped_at(&repo.ws.root).is_some() {
    repo.set_unmerged(&unmerged)?;
  }
  // A note of a path no longer staged is of a file of HEAD's now, or of nothing: which, is for
  // the write of the index to say (`index_written`).
  read_as.retain(|path, known| staged.get(path).is_none_or(|entry| *entry == Some(known.entry)));
  repo.set_read_as(&read_as)?;
  repo.set_staged(&staged)
}

/// A path argument with a wildcard in it (`*`, `?`, `[`, or a backslash that takes the next
/// character as written), as Git matches one that has no magic: what stands before the first
/// wildcard is compared as it is written, and the rest is matched by `wildmatch` with nothing
/// held to one component of a path, so that `*` goes across directories. Its own name, and what
/// is under a directory of its own name, match as a path's would.
struct Pattern<'a> {
  /// As it was given: what an error names.
  given: &'a str,
  /// From the top of the tree.
  whole: Vec<u8>,
  /// How much of `whole` is before its first wildcard.
  literal: usize,
}

impl<'a> Pattern<'a> {
  /// The pattern an argument is, if it is one. One that Git would read by rules not spoken here
  /// (a step up, a directory only) is refused.
  fn of(repo: &Repo, given: &'a str) -> Res<Option<Pattern<'a>>> {
    let special = |b: &u8| matches!(b, b'*' | b'?' | b'[' | b'\\');
    if !given.bytes().any(|b| special(&b)) {
      return Ok(None);
    }
    if given.starts_with('/') || given.ends_with('/') || given.split('/').any(|part| part == "..") {
      return unsupported(format_args!("add {given}` (a pattern that steps up, or names directories only)"));
    }
    let tail = given.split('/').filter(|part| !part.is_empty() && *part != ".").collect::<Vec<_>>().join("/");
    let whole = repo.rooted(given);
    let plain = tail.bytes().position(|b| special(&b)).unwrap_or(tail.len());
    let literal = whole.len() - tail.len() + plain;
    Ok(Some(Pattern { given, whole, literal }))
  }

  /// The directory everything it can match is under.
  fn root(&self) -> Vec<u8> {
    let before = &self.whole[..self.literal];
    before.iter().rposition(|&b| b == b'/').map_or(Vec::new(), |slash| before[..slash].to_vec())
  }

  /// Whether a path is the pattern's own name, to the letter.
  fn names(&self, path: &[u8]) -> bool {
    path == self.whole
  }

  fn matches(&self, path: &[u8]) -> bool {
    let (whole, literal) = (&self.whole, self.literal);
    self.names(path)
      || (path.len() > whole.len() && path.starts_with(whole) && path[whole.len()] == b'/')
      || (path.len() >= literal
        && path[..literal] == whole[..literal]
        && gix_glob::wildmatch(whole[literal..].into(), path[literal..].into(), gix_glob::wildmatch::Mode::empty()))
  }
}

/// Git's warning of the directory all of the names begin with (`common_prefix_len`), when it
/// cannot open it: once the first of its directories is there, Git goes down them as far as they
/// are directories and then opens the whole of it (`treat_leading_path`). A directory of its
/// path that the rules leave out is not gone into. One look at each of its directories, and the
/// rules asked only where one is not there.
fn warn_of_a_directory_not_there(repo: &Repo, written: &[Vec<u8>]) {
  let Some((first, rest)) = written.split_first() else { return };
  let common = rest.iter().fold(first.len(), |len, other| first.iter().zip(other).take(len).take_while(|(a, b)| a == b).count());
  let Some(end) = first[..common].iter().rposition(|&b| b == b'/') else { return };
  let leading = &first[..=end];
  let full = |path: &[u8]| repo.ws.root.join(std::ffi::OsStr::from_bytes(path));
  let slashes: Vec<usize> = leading.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| at).collect();
  // The first of them that is not a directory; none, or the very first, and Git opens nothing
  // that is not there.
  let Some(missing) = slashes.iter().position(|&at| !std::fs::metadata(full(&leading[..at])).is_ok_and(|meta| meta.is_dir())) else {
    return;
  };
  if missing == 0 || slashes[..missing].iter().any(|&at| crate::ignore::is_ignored(&repo.ws.root, &leading[..at])) {
    return;
  }
  if let Err(error) = std::fs::read_dir(full(leading)) {
    let why = std::io::Error::from_raw_os_error(error.raw_os_error().unwrap_or(libc::ENOENT)).to_string();
    let why = why.split(" (os error").next().unwrap_or_default();
    eprintln!("warning: could not open directory '{}': {why}", String::from_utf8_lossy(leading));
  }
}

fn add(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let given = positional("add", args);
  // Git's other ways of reading a path (`:(glob)`, `:!`, `:/`) are not spoken.
  if let Some(magic) = given.iter().find(|a| a.starts_with(':')) {
    return unsupported(format_args!("add {magic}` (pathspec magic)"));
  }
  let mut patterns = Vec::new();
  let mut plain = Vec::new();
  for arg in given {
    match Pattern::of(&repo, arg)? {
      Some(pattern) => patterns.push(pattern),
      None => plain.push(arg),
    }
  }
  // What is nv's own is not a file of the tree, as `.git` is not to Git: named, it is passed over.
  // A name that only folds to one of them where the file system does not is a directory like
  // any other, whose files no tree may have (thirty-first round: `add .GIT` said nothing was
  // specified, where Git says the path is invalid).
  let given: Vec<&str> = plain.into_iter().filter(|a| !own_place_here(&repo.ws.root, &repo.rooted(a))).collect();
  let mut paths: Vec<Vec<u8>> = given.iter().map(|a| repo.inside(a)).collect::<Res<_>>()?;
  // A name written with a slash at its end is a directory's to Git: it takes what is below it,
  // and never the file of that name (twenty-fifth round: `add d/`, with `d` a tracked file made
  // an empty directory, staged the file's removal, and Git stages nothing). Said of each name as
  // given: `d` beside `d/` still names the file (twenty-eighth round: `add d d/` staged nothing).
  let below_only: Vec<bool> = paths.iter().zip(&given).map(|(path, arg)| !path.is_empty() && names_a_directory(arg)).collect();
  let below = |at: usize| below_only.get(at).copied().unwrap_or(false);

  for (at, (path, arg)) in paths.iter().zip(&given).enumerate() {
    // Written as a directory, a link is on the way to what is below it (twenty-seventh round).
    let a_link = |path: &[u8]| {
      std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path))).is_ok_and(|meta| meta.file_type().is_symlink())
    };
    if workspace::link_on_the_way(&repo.ws.root, path).is_some() || (below(at) && a_link(path)) {
      return fatal(128, format!("fatal: pathspec '{arg}' is beyond a symbolic link"));
    }
  }
  // A pattern too, as Git reads its directories: as they are written, wildcards and all (twentieth
  // round: `add 'd/*'` with `d` a link staged the removal of what `d` had held).
  if let Some(pattern) = patterns.iter().find(|pattern| workspace::link_on_the_way(&repo.ws.root, &pattern.whole).is_some()) {
    return fatal(128, format!("fatal: pathspec '{}' is beyond a symbolic link", pattern.given));
  }
  // `-A` alone is the whole tree; with paths, what is under them.
  if (has(args, "-A") || has(args, "--all")) && paths.is_empty() {
    paths.push(Vec::new());
  }
  if paths.is_empty() && patterns.is_empty() {
    // Said on the errors, as Git says it.
    eprintln!("Nothing specified, nothing added.");
    if advised(&repo, "addEmptyPathspec") {
      eprintln!(
        "hint: Maybe you wanted to say 'git add .'?\nhint: Turn this message off by running\nhint: \"git config advice.addEmptyPathspec false\""
      );
    }
    return Ok(0);
  }
  // Git looks for what is not tracked from the directory all the names begin with, and warns of
  // one it cannot open (thirty-second round: nv said nothing).
  let written: Vec<Vec<u8>> = paths
    .iter()
    .enumerate()
    .map(|(at, path)| if below(at) { [path.as_slice(), b"/"].concat() } else { path.clone() })
    .chain(patterns.iter().map(|pattern| pattern.whole[..pattern.literal].to_vec()))
    .collect();
  warn_of_a_directory_not_there(&repo, &written);
  // A path has to be something: on disk, or in the index and now gone. Of those that are not,
  // and of the patterns that match nothing, Git names the first it was given (thirty-first round:
  // nv named a path before a pattern given ahead of it).
  let known = in_index(&repo);
  let order = |arg: &str| positional("add", args).iter().position(|given| *given == arg).unwrap_or(usize::MAX);
  let mut unmatched: Option<&str> = None;
  for (at, (path, arg)) in paths.iter().zip(&given).enumerate() {
    let meta = std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path)));
    let on_disk = if below(at) { meta.is_ok_and(|meta| meta.is_dir()) } else { meta.is_ok() };
    let in_it = |k: &Vec<u8>| {
      if below(at) { k.len() > path.len() && k.starts_with(path) && k[path.len()] == b'/' } else { under(std::slice::from_ref(path), k) }
    };
    if !path.is_empty() && !on_disk && !known.iter().any(in_it) {
      if patterns.is_empty() {
        return fatal(128, format!("fatal: pathspec '{arg}' did not match any files"));
      }
      unmatched = Some(arg);
      break;
    }
  }
  // Where the file system folds case, a name spelt as neither the disk nor the index has it is
  // there, and is not what Git's walk finds: it matches nothing, and Git says nothing of it
  // (mizchi/newvcs#64: `add .GITMODULES` of a link `.gitmodules` was refused). Its directories
  // are opened as they are spelt, so only its last part counts.
  if workspace::names_fold(&repo.ws) {
    let otherwise_spelt = |path: &Vec<u8>| {
      let last = |path: &[u8]| path.rsplit(|&b| b == b'/').next().map(<[u8]>::to_vec);
      // (A name with other letters than ASCII's may only be composed otherwise, which Git evens out.)
      path.is_ascii()
        && !path.is_empty()
        && !known.iter().any(|k| under(std::slice::from_ref(path), k))
        && workspace::spelt_on_disk(&repo.ws.root, path).is_some_and(|spelt| last(&spelt) != last(path))
    };
    let passed_over: Vec<&str> = paths.iter().zip(&given).filter(|(path, _)| otherwise_spelt(path)).map(|(_, arg)| *arg).collect();
    if !passed_over.is_empty() {
      let rest: Vec<&str> = args.iter().copied().filter(|arg| !passed_over.contains(arg)).collect();
      return if positional("add", &rest).is_empty() { Ok(0) } else { add(repo, &rest) };
    }
  }
  // Only what was named is looked at: adding a file does not walk the tree. A pattern is looked
  // for under the directory its beginning names, which for `*.rs` is all of it.
  let looked: Vec<Vec<u8>> = paths.iter().cloned().chain(patterns.iter().map(Pattern::root)).collect();
  let states = repo.states_at(false, &looked)?;
  // What the patterns take of the files Git does not know yet. (Git before 2.50 asked a pattern
  // that had met a file of its very name about none after it; Git since takes all it matches.)
  let mut taken: std::collections::BTreeSet<&Vec<u8>> = Default::default();
  let mut matched = vec![false; patterns.len()];
  for (path, _) in states.iter().filter(|(_, state)| state.index.is_none() && state.disk.is_some()) {
    for (k, pattern) in patterns.iter().enumerate() {
      if pattern.matches(path) {
        matched[k] = true;
        taken.insert(path);
      }
    }
  }
  // A pattern, too, has to match something: a file found just now, one the index has, or (as
  // Git lets pass) a file of its own name, whatever the rules say of it.
  for (k, pattern) in patterns.iter().enumerate() {
    let on_disk = || std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(&pattern.whole))).is_ok();
    if !matched[k] && !known.iter().any(|k| pattern.matches(k)) && !on_disk() {
      if unmatched.is_none_or(|arg| order(pattern.given) < order(arg)) {
        unmatched = Some(pattern.given);
      }
      break;
    }
  }
  if let Some(arg) = unmatched {
    return fatal(128, format!("fatal: pathspec '{arg}' did not match any files"));
  }
  // Naming a file the rules ignore is refused; a directory that holds some just leaves them out.
  // A name at or below a directory the rules leave out is said too, tracked or not, as Git's walk
  // comes across the directory before it asks the index (sixteenth round: a tracked file there was
  // added and nothing said); a tracked file left out by its own name is not.
  // Each is named from the top of the tree, however it was written and wherever the command was
  // run, and once (twenty-eighth round: the path as typed was said, `./f.o` and `../s/f.o` both).
  let mut refused: Vec<Vec<u8>> = Vec::new();
  let mut ignored: Vec<String> = Vec::new();
  let say = |ignored: &mut Vec<String>, name: &[u8]| {
    let name = String::from_utf8_lossy(name).into_owned();
    if !ignored.contains(&name) {
      ignored.push(name);
    }
  };
  for path in paths.iter().filter(|path| !path.is_empty()) {
    let mut ends: Vec<usize> = path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| at).collect();
    let meta = std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path)));
    let a_directory = meta.as_ref().is_ok_and(|meta| meta.is_dir());
    // A file where the index has a directory is that file to the rules (seventeenth round: one
    // the rules leave out was added in silence, as a directory of tracked files is).
    let a_file = meta.is_ok() && !a_directory;
    if a_directory {
      ends.push(path.len());
    }
    // Git names the outermost directory the rules leave out, not the file in it that was asked for.
    let end = match ends.iter().find(|&&at| crate::ignore::is_ignored(&repo.ws.root, &path[..at])) {
      Some(&at) => at,
      None
        if !known.iter().any(|k| if a_file { k == path } else { under(std::slice::from_ref(path), k) })
          && crate::ignore::is_ignored(&repo.ws.root, path) =>
      {
        path.len()
      }
      None => continue,
    };
    refused.push(path.clone());
    say(&mut ignored, &path[..end]);
  }
  // A pattern under a directory the rules leave out: Git's walk meets the directory, and names it,
  // and what is tracked there is added all the same (twenty-second round: `add 'd/*'`, exit 0).
  for pattern in &patterns {
    let root = pattern.root();
    let mut ends: Vec<usize> = root.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| at).collect();
    ends.push(root.len());
    if let Some(&at) = ends.iter().find(|&&at| at > 0 && crate::ignore::is_ignored(&repo.ws.root, &root[..at])) {
      say(&mut ignored, &root[..at]);
    }
  }
  let named = |path: &[u8]| {
    paths.iter().enumerate().any(|(at, p)| {
      if below(at) { path.len() > p.len() && path.starts_with(p) && path[p.len()] == b'/' } else { under(std::slice::from_ref(p), path) }
    })
  };
  let pick = |path: &[u8], state: &State| {
    named(path) || taken.contains(&path.to_vec()) || (state.index.is_some() && patterns.iter().any(|pattern| pattern.matches(path)))
  };
  // A path inside what was a tracked file and is now a directory: the file is gone, and Git
  // stages that with the first thing added below it, and not for a path the rules leave out,
  // as nothing is added there (twenty-first round: the removal was staged all the same).
  // Except where that file is the last the index has and what is added is not right below it:
  // Git then keeps both, and refuses the commit for them; what nv would make of that is not
  // Git's, and is refused before anything is staged (twenty-fifth round).
  let added: Vec<Vec<u8>> = states
    .iter()
    .filter(|(path, state)| !state.ignored && state.index.is_none() && state.disk.is_some() && pick(path, state))
    .map(|(path, _)| path.clone())
    .collect();
  let last = known.iter().max();
  let mut gone: Vec<Vec<u8>> = Vec::new();
  for path in added.iter().chain(paths.iter().filter(|path| !refused.contains(path))) {
    let mut upto = 0;
    while let Some(slash) = path[upto..].iter().position(|&b| b == b'/') {
      let parent = &path[..upto + slash];
      upto += slash + 1;
      if !known.iter().any(|k| k.as_slice() == parent) || gone.iter().any(|g| g.as_slice() == parent) {
        continue;
      }
      let is_dir = std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(parent))).is_ok_and(|meta| meta.is_dir());
      if !is_dir {
        continue;
      }
      // Where the file itself is named (`add -A`, `add .`, `add d`), Git's walk comes to it, and
      // stages its removal (twenty-eighth round: refused).
      if upto < path.len()
        && path[upto..].contains(&b'/')
        && last.is_some_and(|last| last.as_slice() == parent)
        && added.contains(path)
        && !named(parent)
      {
        return unsupported(format_args!(
          "add {}` (a path below the tracked file `{}`, made a directory, which Git would keep in the index beside it)",
          String::from_utf8_lossy(path),
          String::from_utf8_lossy(parent)
        ));
      }
      gone.push(parent.to_vec());
    }
  }
  stage(&mut repo, &states, &pick)?;
  let mut staged = repo.staged();
  let before = staged.len();
  for parent in &gone {
    if staged.get(parent) != Some(&None) {
      staged.insert(parent.clone(), None);
    }
  }
  if staged.len() != before {
    repo.set_staged(&staged)?;
  }
  repo.index_written(false)?;
  if !ignored.is_empty() {
    // Git 2.43's words, whose way of turning the hint off works in every Git since (and here).
    let hint = if advised(&repo, "addIgnoredFile") {
      "\nhint: Use -f if you really want to add them.\nhint: Turn this message off by running\nhint: \"git config advice.addIgnoredFile false\""
    } else {
      ""
    };
    ignored.sort();
    return fatal(1, format!("The following paths are ignored by one of your .gitignore files:\n{}{hint}", ignored.join("\n")));
  }
  Ok(0)
}

fn rm(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let states = repo.states()?;
  let mut staged = repo.staged();
  // What the index has: HEAD's files and what was added, less what was removed.
  let mut known: Vec<Vec<u8>> =
    repo.ws.load_index().entries().into_iter().map(|(p, _)| p).filter(|p| staged.get(p) != Some(&None)).collect();
  known.extend(staged.iter().filter(|(_, e)| e.is_some()).map(|(p, _)| p.clone()));
  known.sort();
  known.dedup();
  if positional("rm", args).is_empty() {
    return fatal(128, "fatal: No pathspec was given. Which files should I remove?");
  }
  paths_as_written("rm", &positional("rm", args))?;
  let mut doomed: Vec<Vec<u8>> = Vec::new();
  // Files named by a directory above them: Git says each of the index's entries of these, so an
  // unmerged one as many times as it has stages, where a file named as itself is said once.
  let mut by_dir = std::collections::HashSet::new();
  for arg in positional("rm", args) {
    let path = repo.inside(arg)?;
    // Beyond a link is somewhere else's file: Git removes it there when forced, and nv does not go
    // there. A link that is itself a tracked file is removed as one.
    let tracked_link = known.contains(&path)
      && std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(&path))).is_ok_and(|meta| meta.file_type().is_symlink());
    if (!tracked_link && workspace::link_on_the_way(&repo.ws.root, &[path.as_slice(), b"/."].concat()).is_some())
      || workspace::link_on_the_way(&repo.ws.root, &path).is_some()
    {
      return unsupported(format_args!("rm {arg}` (a path at or beyond a symbolic link that stands for a directory)"));
    }
    let files: Vec<&Vec<u8>> = known.iter().filter(|k| under(std::slice::from_ref(&path), k)).collect();
    if files.is_empty() {
      return fatal(128, format!("fatal: pathspec '{arg}' did not match any files"));
    }
    if files.iter().any(|f| **f != path) && !has(args, "-r") {
      return fatal(128, format!("fatal: not removing '{arg}' recursively without -r"));
    }
    by_dir.extend(files.iter().filter(|f| ***f != path).map(|f| (*f).clone()));
    doomed.extend(files.into_iter().cloned());
  }
  // A path named twice is one file to remove, and is said once.
  let mut once = std::collections::HashSet::new();
  doomed.retain(|path| once.insert(path.clone()));
  // With `--cached` the file stays where it is, and only the index forgets it.
  let cached = has(args, "--cached");
  // A file that is gone has nothing in it to lose: Git asks about none of these, and neither
  // about a name where a directory now stands.
  let gone =
    |path: &Vec<u8>| !std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path))).is_ok_and(|meta| !meta.is_dir());
  if cached && !has(args, "-f") && !has(args, "--force") {
    // What is staged is lost only where it is in neither the file nor the last commit.
    let changed: Vec<String> = doomed
      .iter()
      .filter(|p| !gone(p) && states.get(*p).is_some_and(|s| !s.unmerged && s.staged().is_some() && s.unstaged().is_some()))
      .map(|p| String::from_utf8_lossy(p).into_owned())
      .collect();
    if !changed.is_empty() {
      return fatal(
        1,
        format!(
          "error: the following file has staged content different from both the\nfile and the HEAD:\n    {}\n(use -f to force removal)",
          changed.join("\n    ")
        ),
      );
    }
  }
  if !cached && !has(args, "-f") && !has(args, "--force") {
    // Git will not throw away what is in neither the last commit nor, for the file's edits, the index.
    let changed: Vec<String> = doomed
      .iter()
      // A file that became a link, or a link a file, is as modified as an edit (fifteenth round:
      // it was removed, and the text in it, recorded nowhere, was lost).
      .filter(|p| {
        !gone(p) && states.get(*p).is_some_and(|s| !s.unmerged && (matches!(s.unstaged(), Some('M' | 'T')) || s.staged().is_some()))
      })
      .map(|p| String::from_utf8_lossy(p).into_owned())
      .collect();
    if !changed.is_empty() {
      return fatal(
        1,
        format!(
          "error: the following file has local modifications:\n    {}\n(use --cached to keep the file, or -f to force removal)",
          changed.join("\n    ")
        ),
      );
    }
  }
  doomed.sort();
  let said = said_as_by_git(&mut repo, &doomed, &by_dir)?;
  let say = |path: &Vec<u8>| {
    for _ in 0..said.get(path).copied().unwrap_or(1) {
      out(&[b"rm '".as_slice(), path, b"'\n"].concat());
    }
  };
  // Git takes every file out of its index, says so, and then removes them from the disk, where a
  // directory standing in the first one's place stops it with nothing written (sixteenth round:
  // the file was taken out of the index). One in a later file's place is passed over, as by Git.
  if !cached
    && let Some(first) = doomed.first()
    && std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(first))).is_ok_and(|meta| meta.is_dir())
  {
    if !quiet(args) {
      for path in &doomed {
        say(path);
      }
    }
    return fatal(128, format!("fatal: git rm: '{}': Is a directory", String::from_utf8_lossy(first)));
  }
  // What a forced removal takes from the disk that nothing recorded is recorded first, as by
  // `reset --hard`: nv removes only what it can give back (forty-third round: `rm -f` of a file
  // with edits left them in no state).
  if !cached {
    let kept: Vec<(Vec<u8>, workspace::Kept)> = discarded(&states).into_iter().filter(|(path, _)| doomed.contains(path)).collect();
    workspace::keep_aside(&mut repo.store, &repo.ws, kept, crate::AUTHOR, "what was on disk before `git rm`")?;
  }
  if repo.notes_unmerged() {
    let mut unmerged = repo.unmerged();
    unmerged.retain(|path| !doomed.contains(path));
    repo.set_unmerged(&unmerged)?;
  }
  let index = repo.ws.load_index();
  for path in &doomed {
    let full = repo.ws.root.join(std::ffi::OsStr::from_bytes(path));
    if cached {
      if index.get(path).is_some() {
        staged.insert(path.clone(), None);
      } else {
        staged.remove(path);
      }
      if !quiet(args) {
        say(path);
      }
      continue;
    }
    let _ = std::fs::remove_file(&full);
    // Directories this empties go too, as with Git: except the one the command was run in,
    // which is someone's place to stand.
    let standing = repo.ws.root.join(std::ffi::OsStr::from_bytes(&repo.prefix));
    let mut dir = full.parent();
    while let Some(d) = dir.filter(|d| *d != repo.ws.root && *d != standing) {
      if std::fs::remove_dir(d).is_err() {
        break;
      }
      dir = d.parent();
    }
    if index.get(path).is_some() {
      staged.insert(path.clone(), None);
    } else {
      staged.remove(path);
    }
    if !quiet(args) {
      say(path);
    }
  }
  repo.set_staged(&staged)?;
  repo.index_written(false)?;
  Ok(0)
}

/// How many times Git says each of `doomed` as it removes it: once for each entry its index has
/// of a file a stopped merge left unmerged (the common ancestor's, ours and theirs, where each has
/// it), when the file was named by a directory above it; once otherwise.
fn said_as_by_git(
  repo: &mut Repo,
  doomed: &[Vec<u8>],
  by_dir: &std::collections::HashSet<Vec<u8>>,
) -> Res<std::collections::HashMap<Vec<u8>, usize>> {
  let mut said = std::collections::HashMap::new();
  let unmerged: Vec<Vec<u8>> = repo.unmerged().into_iter().filter(|p| by_dir.contains(p) && doomed.contains(p)).collect();
  let (Some(head), Some((theirs, _))) = (repo.ws.head, repo.merging()) else { return Ok(said) };
  if unmerged.is_empty() {
    return Ok(said);
  }
  let (ours_all, theirs_all) = (ancestors(&mut repo.store, head)?, ancestors(&mut repo.store, theirs)?);
  let base = best_common(&mut repo.store, &ours_all, &theirs_all)?.first().copied();
  let mut roots = vec![root_of(&mut repo.store, &head)?, root_of(&mut repo.store, &theirs)?];
  if let Some(base) = base {
    roots.push(root_of(&mut repo.store, &base)?);
  }
  for path in unmerged {
    let mut stages = 0;
    for root in roots.iter().flatten() {
      if crate::manifest::lookup(&mut repo.store, *root, &path)?.is_some_and(|e| !e.is_dir()) {
        stages += 1;
      }
    }
    said.insert(path, stages.max(1));
  }
  Ok(said)
}

fn mv(repo: Repo, args: &[&str]) -> Res<i32> {
  let [from_arg, to_arg] = positional("mv", args)[..] else { return unsupported("mv` without exactly a source and a destination") };
  let (from, mut to) = (repo.inside_unnamed(from_arg)?, repo.inside_unnamed(to_arg)?);
  let shown = |path: &[u8]| String::from_utf8_lossy(path).into_owned();
  // The top of the tree is no source; nor, to Git, the directory the command is run from.
  if from.is_empty() {
    return fatal(128, format!("fatal: bad source, source=, destination={}", shown(&to)));
  }
  if !repo.prefix.is_empty() && from.as_slice() == repo.prefix.strip_suffix(b"/").unwrap_or(&repo.prefix) {
    return fatal(128, format!("fatal: source directory is empty, source={}/, destination={}", shown(&from), shown(&to)));
  }
  for (path, arg) in [(&from, from_arg), (&to, to_arg)] {
    if workspace::link_on_the_way(&repo.ws.root, path).is_some() {
      return unsupported(format_args!("mv {arg}` (a path beyond a symbolic link)"));
    }
  }
  if own_place(&to) || own_place(&from) {
    return unsupported(format_args!("mv {from_arg} {to_arg}` (into or out of nv's own directory)"));
  }
  // Said by their paths from the top of the tree, the destination in a directory that is there
  // as the name it would have in it (thirty-first round: said as typed, from a subdirectory).
  let said_to = || {
    let into = std::fs::metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(&to))).is_ok_and(|m| m.is_dir());
    let base = from.rsplit(|b| *b == b'/').next().unwrap_or_default();
    if into && !to.is_empty() {
      shown(&[to.as_slice(), b"/", base].concat())
    } else if into {
      shown(base)
    } else {
      shown(&to)
    }
  };
  if repo.unmerged().iter().any(|path| under(std::slice::from_ref(&from), path)) {
    return fatal(128, format!("fatal: conflicted, source={}, destination={}", shown(&from), said_to()));
  }
  let mut staged = repo.staged();
  let index = repo.ws.load_index();
  // The index's entry for each file that moves: what was added, or what HEAD has.
  let moving: Vec<(Vec<u8>, Entry)> = index
    .entries()
    .into_iter()
    .map(|(path, known)| (path, Some(known.entry)))
    .chain(staged.iter().map(|(p, e)| (p.clone(), *e)))
    .filter(|(path, _)| under(std::slice::from_ref(&from), path))
    .collect::<std::collections::BTreeMap<_, _>>()
    .into_iter()
    .filter_map(|(path, entry)| Some((path, entry?)))
    .collect();
  if moving.is_empty() {
    // What is not there at all is no source; what is there and not tracked is not Git's to move.
    // A directory is a source with nothing in it, unless where it would go is taken first, as Git
    // asks (thirty-second round: "not under version control").
    let there = |path: &[u8]| std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path)));
    let dest = said_to();
    let onto_itself = dest.as_bytes().starts_with(&from) && (dest.len() == from.len() || dest.as_bytes().get(from.len()) == Some(&b'/'));
    let why = match there(&from) {
      Err(_) => "bad source",
      // Onto or under itself is asked before whether it is tracked (the twin, after the
      // thirty-second round's fixes).
      Ok(_) if onto_itself => "can not move directory into itself",
      Ok(meta) if meta.is_dir() => {
        if there(dest.as_bytes()).is_ok() {
          "destination already exists"
        } else {
          "source directory is empty"
        }
      }
      Ok(_) => "not under version control",
    };
    return fatal(128, format!("fatal: {why}, source={}, destination={}", shown(&from), said_to()));
  }
  let full = |path: &[u8]| repo.ws.root.join(std::ffi::OsStr::from_bytes(path));
  // As Git looks: a link is what stands at its name, never what it leads to. A link to a
  // directory is no directory to move into, and a link that leads nowhere is still in the way.
  let here = |path: &[u8]| std::fs::symlink_metadata(full(path)).ok();
  let a_directory = |path: &[u8]| here(path).is_some_and(|m| m.is_dir());
  let into = a_directory(&to);
  // Into a directory that is there, under its own name.
  if into {
    let name = from.rsplit(|&b| b == b'/').next().unwrap_or(&from).to_vec();
    // The top of the tree is the empty path: its entries are their names alone. Joined with a
    // `/`, the name was a path from the root of the file system, and the file went there.
    to = if to.is_empty() { name } else { [to.as_slice(), b"/", &name].concat() };
  }
  // A source that is not there at all, and then one moved onto itself or under itself, file or
  // directory, as Git asks first (thirty-second round's twin: a directory gone was named by a file
  // of it, and a file moved to its own name was said to be in its own way).
  if here(&from).is_none() {
    return fatal(128, format!("fatal: bad source, source={}, destination={}", shown(&from), shown(&to)));
  }
  if to.starts_with(&from) && (to.len() == from.len() || to[from.len()] == b'/') {
    return fatal(128, format!("fatal: can not move directory into itself, source={}, destination={}", shown(&from), shown(&to)));
  }
  // A directory moved to a name that ends in a slash and is not there takes that name (twenty-second
  // round: refused); a file has to go into a directory that is.
  if to_arg.ends_with('/') && !into && !a_directory(&from) {
    return fatal(128, format!("fatal: destination directory does not exist, source={from_arg}, destination={to_arg}"));
  }
  // A file the index has and the directory does not is no source, alone or among the files of a
  // directory: Git moves nothing then, where a rename of the directory would have taken the
  // entry along to a name with no file.
  if let Some((path, _)) = moving.iter().find(|(path, _)| !here(path).is_some_and(|m| !m.is_dir())) {
    let dest = [to.as_slice(), &path[from.len()..]].concat();
    return fatal(128, format!("fatal: bad source, source={}, destination={}", shown(path), shown(&dest)));
  }
  // Where the file system takes names differing in case for one, a name moved to another case
  // of itself is not in its own way, as Git (`core.ignorecase`) compares the two.
  let case_only = workspace::names_fold(&repo.ws) && from.eq_ignore_ascii_case(&to) && from != to;
  // Named from the top, where they are, as Git names them; a directory's in words of its own
  // (thirty-second round: as typed, and the directory moved into for where it would go).
  if here(&to).is_some() && !case_only {
    let what = if a_directory(&from) { "destination already exists" } else { "destination exists" };
    return fatal(128, format!("fatal: {what}, source={}, destination={}", shown(&from), shown(&to)));
  }
  // Where it would go is no directory: in Git 2.56's words (2.43 tried, and said what rename said).
  if full(&to).parent().is_some_and(|parent| !parent.is_dir()) {
    return fatal(128, format!("fatal: destination directory does not exist, source={}, destination={}", shown(&from), shown(&to)));
  }
  // Both ends inside the workspace, whatever was made of the names above.
  if from.starts_with(b"/") || to.starts_with(b"/") || !full(&to).starts_with(&repo.ws.root) {
    return unsupported(format_args!("mv {from_arg} {to_arg}` (a destination outside the workspace)"));
  }
  // What Git's index knows of each file that moves, by its stat data: what `add` read it as, or
  // the index's note of a file of HEAD's still as it was. Git carries that over to the new name,
  // and refreshes it there (`rename_index_entry_at`).
  let mut read_as = repo.read_as();
  let known_clean: Vec<Option<crate::index::Indexed>> = moving
    .iter()
    .map(|(path, entry)| {
      let noted = match staged.get(path) {
        Some(_) => read_as.get(path).copied(),
        None => index.get(path).filter(|known| known.mtime != 0),
      };
      noted.filter(|known| known.entry == *entry && workspace::still_as(&repo.ws.root, &full(path), known))
    })
    .collect();
  std::fs::rename(full(&from), full(&to)).map_err(|e| format!("renaming '{}' failed: {e}", shown(&from)))?;
  // What the index had in the moved files' way, a tracked file gone from disk, is gone from the
  // index: the moved files take its place. Git replaces only an entry that one of them would
  // stand on or under, and keeps others under the destination's name (eighteenth round: a file
  // staged under a directory removed from disk was dropped).
  let arriving: Vec<Vec<u8>> = moving.iter().map(|(path, _)| [to.as_slice(), &path[from.len()..]].concat()).collect();
  let in_the_way = |path: &[u8]| {
    arriving
      .iter()
      .any(|moved| under(std::slice::from_ref(moved), path) || (moved.starts_with(path) && moved.get(path.len()) == Some(&b'/')))
  };
  for path in in_index(&repo) {
    if in_the_way(&path) && !under(std::slice::from_ref(&from), &path) {
      if index.get(&path).is_some() {
        staged.insert(path, None);
      } else {
        staged.remove(&path);
      }
    }
  }
  // The index entry moves with the file; edits not yet added stay not added, under the new name.
  // A file that was as its entry says stays so under the new name, as Git refreshes it there: by
  // its stat data where the move left them (a directory moved), or else by its content under the
  // rules of line endings of the new name, as they are now. A rule that comes later does not make
  // it modified (thirtieth round: nv read it again under such a rule, and `commit -a` stored
  // other bytes).
  let mut eols: Option<crate::eol::Eols> = None;
  for ((path, entry), known) in moving.into_iter().zip(known_clean) {
    let moved = [to.as_slice(), &path[from.len()..]].concat();
    read_as.remove(&path);
    if let Some(known) = known {
      let began = workspace::now_nanos();
      if workspace::still_as(&repo.ws.root, &full(&moved), &known) {
        read_as.insert(moved.clone(), known);
        repo.noted_now.borrow_mut().insert(moved.clone());
      } else if let Some((mode, bytes)) = on_disk_as_is(&repo.ws.root, &moved)
        && crate::manifest::same_mode(mode, entry.mode)
      {
        let stored = match mode {
          MODE_LINK => None,
          _ => eols.get_or_insert_with(|| crate::eol::Eols::of_workspace(&repo.ws.root, &repo.store.dir)).to_store_at(
            &moved,
            &bytes,
            Some(entry.id),
          ),
        };
        if crate::store::object_id(Kind::Blob, stored.as_deref().unwrap_or(&bytes)) == entry.id {
          read_as.insert(moved.clone(), workspace::noted_as_read(&full(&moved), entry, began));
          repo.noted_now.borrow_mut().insert(moved.clone());
        }
      }
    }
    if index.get(&path).is_some() {
      staged.insert(path, None);
    } else {
      staged.remove(&path);
    }
    staged.insert(moved, Some(entry));
  }
  read_as.retain(|path, _| staged.contains_key(path));
  repo.set_read_as(&read_as)?;
  repo.set_staged(&staged)?;
  repo.index_written(false)?;
  Ok(0)
}

/// Take these paths out of the index: back to what HEAD has for them.
/// The index back to HEAD for these paths. In a merge that stopped, a path unstaged is no longer
/// unmerged either: its index entry is HEAD's, and what the merge left is an edit in the file.
fn unstage(repo: &Repo, paths: &[Vec<u8>]) -> Res<()> {
  let mut staged = repo.staged();
  staged.retain(|path, _| !under(paths, path));
  // A file of HEAD's back in the index takes the place of a file added where one of its
  // directories is: the index holds a name as a file or as a directory, not both.
  if staged.values().any(|entry| entry.is_some()) {
    for (path, _) in repo.ws.load_index().entries() {
      if under(paths, &path) {
        for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
          if staged.get(&path[..at]).is_some_and(|entry| entry.is_some()) {
            staged.remove(&path[..at]);
          }
        }
      }
    }
  }
  repo.set_staged(&staged)?;
  if repo.notes_unmerged() {
    let mut unmerged = repo.unmerged();
    unmerged.retain(|path| !under(paths, path));
    repo.set_unmerged(&unmerged)?;
  }
  Ok(())
}

fn restore(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let given = positional("restore", args);
  paths_as_written("restore", &given)?;
  let paths: Vec<Vec<u8>> = given.iter().map(|a| repo.inside(a)).collect::<Res<_>>()?;
  if paths.is_empty() {
    return fatal(128, "fatal: you must specify path(s) to restore");
  }
  if has(args, "--staged") {
    // From HEAD, which a branch with no commits does not have.
    if repo.ws.head.is_none() {
      return fatal(128, "fatal: could not resolve HEAD");
    }
    let known: Vec<Vec<u8>> = repo.ws.load_index().entries().into_iter().map(|(p, _)| p).chain(repo.staged().into_keys()).collect();
    // The top as well, where there is nothing at all (twentieth round: exit 0). Each that
    // matched nothing is named, as Git names them (twenty-eighth round: the first only).
    let unmatched: Vec<String> = paths
      .iter()
      .zip(&given)
      .filter(|(path, _)| !known.iter().any(|k| path.is_empty() || under(std::slice::from_ref(*path), k)))
      .map(|(_, arg)| format!("error: pathspec '{arg}' did not match any file(s) known to git"))
      .collect();
    if !unmatched.is_empty() {
      return fatal(1, unmatched.join("\n"));
    }
    unstage(&repo, &paths)?;
    repo.index_written(true)?;
    return Ok(0);
  }
  put_back(&mut repo, &given, &paths, "restore")?;
  repo.index_written(true)?;
  Ok(0)
}

/// The paths the index has now: HEAD's files and what was added, less what was taken out. A path
/// whose removal is staged is not among them, as to Git it matches nothing.
fn in_index(repo: &Repo) -> Vec<Vec<u8>> {
  let staged = repo.staged();
  let mut known: Vec<Vec<u8>> =
    repo.ws.load_index().entries().into_iter().map(|(p, _)| p).filter(|p| staged.get(p) != Some(&None)).collect();
  known.extend(staged.into_iter().filter(|(_, e)| e.is_some()).map(|(p, _)| p));
  known
}

/// Files back to what the index has for them: what was added, or else what HEAD has. Says how
/// many there were to write: the tree is looked over once, for the count and for the writing.
fn put_back(repo: &mut Repo, given: &[&str], paths: &[Vec<u8>], verb: &str) -> Res<usize> {
  let known = in_index(repo);
  // Each that matched nothing is named, as Git names them (twenty-eighth round: the first only).
  let unmatched: Vec<String> = paths
    .iter()
    .zip(given)
    .filter(|(path, _)| !known.iter().any(|k| under(std::slice::from_ref(*path), k)))
    .map(|(_, arg)| format!("error: pathspec '{arg}' did not match any file(s) known to git"))
    .collect();
  if !unmatched.is_empty() {
    return fatal(1, unmatched.join("\n"));
  }
  let states = repo.states()?;
  let wanted: Vec<(Vec<u8>, Entry)> = states
    .iter()
    .filter(|(path, state)| under(paths, path) && !state.disk_is_index)
    .filter_map(|(path, state)| Some((path.clone(), state.index?)))
    .collect();
  // A file named that is still unmerged is the merge's to settle, as Git has it, whether or not
  // it differs from what it would be put back to (twenty-third round: a binary file left as ours
  // was passed over, exit 0).
  let unmerged = repo.unmerged();
  if let Some(path) = unmerged.iter().find(|path| under(paths, path)) {
    return fatal(1, format!("error: path '{}' is unmerged", String::from_utf8_lossy(&repo.shown(path))));
  }
  let changes: Vec<Change> = wanted.iter().map(|(path, entry)| (path.clone(), Some(*entry))).collect();
  // What stands at a path being put back is the file the index has there, tracked: only what
  // stands where one of its directories has to be is in the way.
  let mut blocking = workspace::blocked(&mut repo.store, &repo.ws, &changes)?;
  blocking.retain(|path| !wanted.iter().any(|(want, _)| want.as_slice() == path.as_bytes()));
  // And a file where one of their directories has to be that Git's index does not have: one the
  // commit has and the index let go of is not tracked either (eighteenth round: the files before
  // it were written, and the rest stopped at the system's error).
  for (path, _) in &wanted {
    for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
      let dir = &path[..at];
      let stands = std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(dir))).is_ok_and(|meta| !meta.is_dir());
      if stands && !known.iter().any(|k| k.as_slice() == dir) {
        blocking.push(String::from_utf8_lossy(dir).into_owned());
      }
    }
  }
  blocking.sort();
  blocking.dedup();
  if !blocking.is_empty() {
    return fatal(1, format!("error: these are not tracked, and stand where a tracked file has to be written: {}", blocking.join(", ")));
  }
  // What is on disk and goes, recorded first as a state beside the commit (twenty-first round:
  // an edit put back was had back from nowhere).
  let edited: Vec<(Vec<u8>, workspace::Kept)> =
    wanted.iter().filter_map(|(path, _)| Some((path.clone(), kept(states.get(path)?)?))).collect();
  // What each path held when it was looked at: what reaches it after that is kept as it is written over.
  let looked = |states: &std::collections::BTreeMap<Vec<u8>, State>, path: &[u8]| {
    states.get(path).and_then(|state| match &state.disk {
      _ if state.disk_is_index => state.index,
      Some((mode, bytes)) => Some(Entry { mode: *mode, id: crate::store::object_id(Kind::Blob, bytes) }),
      None => None,
    })
  };
  workspace::keep_aside(&mut repo.store, &repo.ws, edited, crate::AUTHOR, &format!("what was on disk before `git {verb}`"))?;
  workspace::write_entries(&mut repo.store, &repo.ws, &wanted, |path| looked(&states, path), verb)?;
  // An attributes file put back says anew what the others are: Git writes it before the files
  // after it and judges them by it (thirty-eighth round: a file the replaced rules called clean
  // was left as it was, and nv's own status then called it modified). Looked at again, once.
  let attributes = |path: &[u8]| path.rsplit(|b| *b == b'/').next() == Some(b".gitattributes".as_slice());
  if !wanted.iter().any(|(path, _)| attributes(path)) {
    return Ok(wanted.len());
  }
  let states = repo.states()?;
  let again: Vec<(Vec<u8>, Entry)> = states
    .iter()
    .filter(|(path, state)| under(paths, path) && !state.disk_is_index && !wanted.iter().any(|(done, _)| done == *path))
    .filter_map(|(path, state)| Some((path.clone(), state.index?)))
    .collect();
  let edited: Vec<(Vec<u8>, workspace::Kept)> =
    again.iter().filter_map(|(path, _)| Some((path.clone(), kept(states.get(path)?)?))).collect();
  if !again.is_empty() {
    workspace::keep_aside(&mut repo.store, &repo.ws, edited, crate::AUTHOR, &format!("what was on disk before `git {verb}`"))?;
    workspace::write_entries(&mut repo.store, &repo.ws, &again, |path| looked(&states, path), verb)?;
  }
  Ok(wanted.len() + again.len())
}

/// What a file put back as the index has loses of what the disk had: its bytes, or that it is
/// gone (sixtieth round: the state kept had the edits and brought the removed files back).
fn kept(state: &State) -> Option<workspace::Kept> {
  match &state.disk {
    Some((mode, bytes)) => Some(workspace::Kept::Bytes(*mode, bytes.clone())),
    None if !state.disk_is_index && state.index.is_some() => Some(workspace::Kept::Gone),
    None => None,
  }
}

/// Of the tracked files, what is on disk and is not what the index has, what is gone from the
/// disk, and what the index has and the last commit does not: what a command that puts files
/// back as committed discards. A file the index let go of is not among them.
fn discarded(states: &std::collections::BTreeMap<Vec<u8>, State>) -> Vec<(Vec<u8>, workspace::Kept)> {
  states
    .iter()
    .filter(|(_, state)| state.index.is_some())
    .filter_map(|(path, state)| match (&state.disk, state.index) {
      (Some((mode, bytes)), _) => Some((path.clone(), workspace::Kept::Bytes(*mode, bytes.clone()))),
      (None, Some(index)) if state.disk_is_index && state.head != Some(index) => Some((path.clone(), workspace::Kept::Stored(index))),
      (None, Some(_)) if !state.disk_is_index => Some((path.clone(), workspace::Kept::Gone)),
      _ => None,
    })
    .collect()
}

/// Of the commits a move to `tip` would make this workspace's own, not yet pushed, those it did
/// not make: another workspace of the store made them, or took them in from the ref. Gone to, a
/// push, a rebuild or a sync would take them for this workspace's work (fifty-seventh round, by
/// `switch`; fifty-ninth, by `reset --hard origin/main` and by `merge` of another's branch).
fn made_elsewhere(repo: &mut Repo, tip: Id) -> Res<Vec<String>> {
  if repo.ws.remote.is_none() || Some(tip) == repo.ws.base {
    return Ok(Vec::new());
  }
  // In a fork, the commits its parent made before the fork are the parent's: none of them is on
  // the fork's line and not pushed (a fork of such a line is outside the safe range), so one
  // that a move would make so is one the parent kept on another branch, set aside or reset away
  // (sixty-second round: the fork went to it, and its amend put back what the parent took off
  // the ref).
  let operations = repo.ws.operations();
  let forked_at = operations.iter().rposition(|(_, what, _)| what == "fork").map_or(0, |at| at + 1);
  let made: std::collections::HashSet<String> =
    operations[forked_at..].iter().filter(|(_, what, _)| what == "commit").map(|(_, _, id)| id.clone()).collect();
  // Nor are those the workspace stands on now as its own, not yet pushed: the move makes them
  // nothing they were not (seventy-fifth round: on a ref not there yet, going back to its own
  // commit was refused for the commit the clone began at).
  let already: std::collections::HashSet<Id> =
    workspace::pending_of(&mut repo.store, repo.ws.base, repo.ws.pushed, repo.ws.start)?.into_iter().map(|(id, _)| id).collect();
  Ok(
    workspace::pending_of(&mut repo.store, Some(tip), repo.ws.pushed, repo.ws.start)?
      .into_iter()
      .filter(|(id, _)| !made.contains(&hex(id)) && !already.contains(id))
      .map(|(id, _)| hex(&id)[..12].to_string())
      .collect(),
  )
}

fn made_elsewhere_said(name: &str, others: &[String]) -> String {
  format!(
    "fatal: '{name}' is at commits this workspace did not make ({}): another workspace of this store made them, or took them in from the ref. Gone to, they would be taken for this workspace's own, not yet pushed.\n`nv sync` takes in what the ref has, as this workspace's own sync.",
    others.join(", ")
  )
}

fn reset(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let mode = args.iter().rev().find(|a| ["--hard", "--soft", "--mixed"].contains(a)).copied().unwrap_or("--mixed");
  // A first argument that names a commit is the commit; the rest, or all after `--`, are paths.
  let mut given = positional("reset", args);
  let explicit = args.iter().position(|a| *a == "--");
  let mut before_dashes = explicit.map_or(given.len(), |at| positional("reset", &args[..at]).len());
  // Before the first commit `HEAD` names nothing, and Git's reset takes it for a commit with no
  // files: paths are taken out of the index (twelfth round: refused as an unknown revision).
  // With no paths after it, `HEAD` is a revision Git cannot find (eighteenth round: taken as one).
  // Only where `--` follows it: `reset HEAD a` asks whether `HEAD` is a tree, and with none it is
  // a name Git cannot find, exit 128, with the index as it was (forty-third round).
  if repo.ws.head.is_none() && explicit.is_some() && before_dashes == 1 && given.len() > 1 && given.first() == Some(&"HEAD") {
    given.remove(0);
    before_dashes -= 1;
  }
  if let Some(Err(refusal)) = given.first().filter(|_| before_dashes > 0).map(|spec| repo.resolve(spec))
    && refusal.code == UNSUPPORTED
  {
    return Err(refusal);
  }
  let given_name: Option<&str> = given.first().filter(|_| before_dashes > 0).copied();
  let target = match given.first().filter(|_| before_dashes > 0) {
    // With no `--` it must not be a file's name too.
    Some(spec) if explicit.is_none() && repo.resolve(spec).is_ok() && repo.names_on_disk(spec) => {
      return both_revision_and_file(spec);
    }
    Some(spec) if repo.resolve(spec).is_ok() => Some(repo.resolve(given.remove(0))?),
    // A name that looks like a pattern is one to Git, and patterns are not spoken (twenty-fifth
    // round: `reset '*gone'` was an ambiguous argument).
    Some(spec) if explicit.is_none() && mode == "--mixed" && looks_like_pathspec(spec) => {
      return unsupported(format_args!("reset {spec}` (a pattern: paths here are names of files and directories"));
    }
    Some(spec) if explicit.is_some() || mode != "--mixed" || !repo.names_on_disk(spec) => {
      return fatal(128, unknown_revision(spec));
    }
    _ => None,
  };
  paths_as_written("reset", &given)?;
  let paths: Vec<Vec<u8>> = given.iter().map(|a| repo.inside(a)).collect::<Res<_>>()?;
  if !paths.is_empty() {
    if mode != "--mixed" || target.is_some_and(|t| Some(t) != repo.ws.head) {
      return unsupported("reset` of paths to another commit, or with --hard or --soft");
    }
    // Said however quiet it was asked to be, as Git says it (twentieth round: not said).
    if has(args, "--mixed") {
      eprintln!("warning: --mixed with paths is deprecated; use 'git reset -- <paths>' instead.");
    }
    unstage(&repo, &paths)?;
    report_unstaged(&repo, quiet(args))?;
    repo.index_written(true)?;
    return Ok(0);
  }
  let before = repo.ws.head;
  let target = target.or(before);
  if let Some(to) = target {
    let others = made_elsewhere(&mut repo, to)?;
    if !others.is_empty() {
      let name = given_name.unwrap_or("HEAD");
      return fatal(128, made_elsewhere_said(name, &others));
    }
  }
  let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  // In a view, what is outside it is on no disk: a reset that keeps the files keeps no file there
  // to hold what the commit moved from had, and the commit after it would take that back, or
  // remove it (thirty-fourth round, F2: a soft reset, and the commit made next removed `d2/g`).
  // Refused where the move changes anything outside the view; `--hard` takes the commit's.
  if mode != "--hard" && !repo.ws.prefixes.is_empty() {
    let (from, to) = (root(&mut repo.store, target)?, root(&mut repo.store, before)?);
    let view = repo.ws.prefixes.clone();
    if let Some((outside, _)) = diff(&mut repo.store, from, to)?.into_iter().find(|(path, _)| !crate::manifest::in_view(&view, path, false))
    {
      return unsupported(format_args!(
        "reset {mode}` in a view, to a commit that has `{}` otherwise, outside the view: what is outside has no file here to keep it. `git reset --hard` there, or a reset where the whole tree is checked out",
        String::from_utf8_lossy(&outside)
      ));
    }
  }
  match mode {
    "--hard" => {
      // Nothing is discarded before it is known that the whole of it can be done. The files are
      // looked at once for all of it: nothing is written before the move, which is the last step
      // (five looks at every file made this 1.9 times Git's on 5,000 files).
      let (found, _) = workspace::status(&repo.ws, workspace::Look::Everywhere)?;
      let states = repo.states_of(found.clone(), &[Vec::new()])?;
      let going: Vec<Vec<u8>> =
        states.iter().filter(|(_, state)| state.head.is_none() && state.staged().is_some()).map(|(path, _)| path.clone()).collect();
      let mut blocking = workspace::hard_reset_blocked(&mut repo.store, &repo.ws, target, &going, &found)?;
      // A file of HEAD's the index let go of (`rm --cached`) is not tracked: where the commit has
      // none it is left as it is, and where the commit has another, nv does not write over it.
      let target_root = root(&mut repo.store, target)?;
      let mut let_go: Vec<(Vec<u8>, u32, std::sync::Arc<Vec<u8>>)> = Vec::new();
      let mut let_go_under_a_file: Vec<(Vec<u8>, u32, std::sync::Arc<Vec<u8>>)> = Vec::new();
      let (mut checkout_eols, mut written_again): (Option<crate::eol::Eols>, Vec<(Vec<u8>, Entry)>) = (None, Vec::new());
      for (path, state) in &states {
        let (Some(_), None) = (state.head, state.index) else { continue };
        // One the rules leave out is not in the look's answer, and is on disk all the same
        // (seventeenth round: it was removed). Files let go of are few.
        let Some((mode, bytes)) = state.disk.clone().or_else(|| on_disk_as_is(&repo.ws.root, path)) else { continue };
        let path = path.clone();
        let in_target = match target_root {
          Some(root) => lookup(&mut repo.store, root, &path)?,
          None => None,
        };
        let at = in_target.filter(|e| !e.is_dir());
        // One whose directory the commit has as a file goes, as Git removes it to write that file
        // (eighty-seventh round: nv wrote half the commit and stopped at the directory). It is
        // kept first, with what else the reset discards.
        let under_a_file = match target_root {
          Some(root) => {
            let mut under = false;
            for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
              if lookup(&mut repo.store, root, &path[..at])?.is_some_and(|e| !e.is_dir()) {
                under = true;
                break;
              }
            }
            under
          }
          None => false,
        };
        // So does one where the commit has a directory, as Git removes an untracked file in the way
        // of a tracked one (ninety-second round: it was left in the way, the reset stopped at it,
        // and the next command that wrote carried out the reset that had been refused).
        let over_a_directory = in_target.is_some_and(|e| e.is_dir());
        match at {
          None if under_a_file || over_a_directory => let_go_under_a_file.push((path, mode, bytes)),
          None => let_go.push((path, mode, bytes)),
          // The commit's content: Git checks it out all the same, by the rules as they are, which
          // may write it otherwise (fortieth round: nv left it with LF where Git writes CRLF).
          Some(e) if e.mode == mode && e.id == crate::store::object_id(Kind::Blob, &bytes) => {
            let eols =
              checkout_eols.get_or_insert_with(|| crate::eol::Eols::of_checkout(&repo.ws.root, &repo.store.dir, Default::default()));
            if mode != MODE_LINK && crate::eol::to_worktree(eols.how(&path), &bytes).is_some_and(|written| written != *bytes) {
              written_again.push((path, e));
            }
          }
          Some(_) => blocking.push(String::from_utf8_lossy(&path).into_owned()),
        }
      }
      blocking.sort();
      if let Some(first) = blocking.first() {
        return fatal(
          128,
          format!(
            "error: Untracked working tree file '{first}' would be overwritten by merge.\nfatal: Could not reset index file to revision '{}'.",
            args.iter().rev().find(|a| !a.starts_with('-')).copied().unwrap_or("HEAD")
          ),
        );
      }
      // What the reset discards, recorded first as a state beside the commit: an edit, and what
      // was staged and is in no commit (twenty-first round: nothing could give them back).
      let mut discarded = discarded(&states);
      // And a link that took the place of a tracked directory, which the reset removes to put
      // the directory back, as Git does: nothing else has recorded it.
      for (path, new, old) in &found {
        let (Some((mode, bytes)), None) = (new, old) else { continue };
        let below = |k: &Vec<u8>| k.len() > path.len() && k.starts_with(path) && k[path.len()] == b'/';
        if *mode == MODE_LINK && states.iter().any(|(k, state)| state.index.is_some() && below(k)) {
          discarded.push((path.clone(), workspace::Kept::Bytes(*mode, std::sync::Arc::new(bytes.clone()))));
        }
      }
      // The index and the files both become the commit, as one move noted before it starts. What
      // was added and is in no commit goes, with the directories it leaves empty, as Git removes
      // them; what was never added stays where it is; a file the index let go of stays as it is.
      let going: Vec<(Vec<u8>, workspace::Was)> = states
        .into_iter()
        .filter(|(_, state)| state.head.is_none() && state.staged().is_some())
        .map(|(path, state)| {
          let was = match &state.disk {
            _ if state.disk_is_index => state.index.map(|e| (e.mode, e.id)),
            Some((mode, bytes)) => Some((*mode, crate::store::object_id(Kind::Blob, bytes))),
            None => None,
          };
          (path, was)
        })
        .collect();
      let mut going = going;
      for (path, mode, bytes) in let_go_under_a_file {
        going.push((path.clone(), Some((mode, crate::store::object_id(Kind::Blob, &bytes)))));
        discarded.push((path, workspace::Kept::Bytes(mode, bytes)));
      }
      let let_go: Vec<Vec<u8>> = let_go.into_iter().map(|(path, ..)| path).collect();
      let mut planned = workspace::reset_plan(&mut repo.store, &repo.ws, target.filter(|t| Some(*t) != before), &going, &let_go, &found)?;
      for (path, entry) in written_again {
        if !planned.files.iter().any(|(p, ..)| *p == path) {
          planned.files.push((path, Some((entry.mode, entry.id)), workspace::Becomes::File(entry)));
        }
      }
      if let Some(here) = written_where_run(&repo, &planned) {
        return fatal(
          128,
          format!(
            "error: Refusing to remove '{here}' since it is the current working directory.\nfatal: Could not reset index file to revision '{}'.",
            args.iter().rev().find(|a| !a.starts_with('-')).copied().unwrap_or("HEAD")
          ),
        );
      }
      workspace::keep_aside(&mut repo.store, &repo.ws, discarded, crate::AUTHOR, "what was on disk before `git reset --hard`")?;
      planned.meta =
        vec![("git-staged".to_string(), Some(Vec::new())), ("git-merge".to_string(), None), ("git-unmerged".to_string(), None)];
      if let (Some(name), Some(target)) = (repo.branch(), target) {
        planned.refs.push((format!("heads/{name}"), None, target));
      }
      carry(&mut repo, planned)?;
    }
    "--soft" if repo.merging().is_some() => return fatal(128, "fatal: Cannot do a soft reset in the middle of a merge."),
    "--soft" => {
      // Only HEAD moves. The index keeps saying what it said, which is now a difference from HEAD.
      let mut staged = repo.staged();
      let (from, to) = (root(&mut repo.store, target)?, root(&mut repo.store, before)?);
      let mut moving = std::collections::BTreeSet::new();
      for (path, entry) in diff(&mut repo.store, from, to)? {
        moving.insert(path.clone());
        staged.entry(path).or_insert(entry);
      }
      // An entry the new HEAD agrees with is no longer a difference: what the new HEAD has where
      // it moves, what the index has elsewhere.
      let now = repo.ws.load_index();
      let mut agreed = Vec::new();
      for (path, entry) in &staged {
        let at_head = match moving.contains(path) {
          true => from.map_or(Ok(None), |at| crate::manifest::lookup(&mut repo.store, at, path))?,
          false => now.get(path).map(|known| known.entry),
        };
        if at_head == *entry {
          agreed.push(path.clone());
        }
      }
      for path in agreed {
        staged.remove(&path);
      }
      let staged = repo.one_kind_per_name(&staged);
      repo.note_reset("soft", before, target, &staged)?;
      repo.finish_reset()?;
    }
    _ => {
      repo.note_reset("mixed", before, target, &Staged::new())?;
      repo.finish_reset()?;
    }
  }
  if let (Some(name), Some(target)) = (repo.branch(), target) {
    repo.store.set_ref(&format!("heads/{name}"), target)?;
  }
  if quiet(args) && mode == "--mixed" {
    report_unstaged(&repo, true)?;
  }
  if !quiet(args) {
    match (mode, target) {
      ("--hard", Some(target)) => {
        let message = told(&Commit::load(&mut repo.store, &target)?.rest).message;
        let subject = message.lines().take_while(|l| !l.trim_matches(GIT_BLANK).is_empty()).collect::<Vec<_>>().join(" ");
        println!("HEAD is now at {} {subject}", &repo.git_oid(&target)?[..abbrev()]);
      }
      ("--mixed", _) => report_unstaged(&repo, false)?,
      _ => {}
    }
  }
  // `--soft` leaves Git's index as it was.
  if mode != "--soft" {
    repo.index_written(true)?;
  }
  Ok(0)
}

/// After the index is reset, what the working tree still has that it does not.
///
/// Asked to be quiet, Git still names what is not merged, its own way (twenty-seventh round).
fn report_unstaged(repo: &Repo, quiet: bool) -> Res<()> {
  let left: Vec<(Vec<u8>, char)> = repo.states()?.into_iter().filter_map(|(path, state)| Some((path, state.unstaged()?))).collect();
  if quiet {
    for (path, what) in &left {
      if *what == 'U' {
        out(&[path.as_slice(), b": needs merge\n"].concat());
      }
    }
    return Ok(());
  }
  if !left.is_empty() {
    println!("Unstaged changes after reset:");
    for (path, what) in left {
      // A directory where the index has a file is a change of type to the look that refreshes
      // the index, where `status` calls it gone (sixteenth round: `D`).
      let what = match what {
        'D' if std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(&path))).is_ok_and(|meta| meta.is_dir()) => 'T',
        other => other,
      };
      // The one list of paths Git writes as they are, unquoted.
      out(&[format!("{what}\t").as_bytes(), &path, b"\n"].concat());
    }
  }
  Ok(())
}

/// The note a `commit -a` leaves while what it staged is where the index is and no commit has
/// been made of it: the commit the workspace was on, and the notes of the staging as they were.
/// Taken away when the command ends, whatever came of it; found by the next command to hold the
/// workspace, it says the commit was killed, and the staging is put back unless the commit was made.
struct CommitAll(PathBuf);

const COMMIT_ALL: &str = "git-commit-all";

impl CommitAll {
  fn note(repo: &Repo, notes: &[(PathBuf, Option<Vec<u8>>)]) -> Res<CommitAll> {
    let mut text = format!("head {}\n", repo.ws.head.map(|head| hex(&head)).unwrap_or_else(|| "-".into())).into_bytes();
    for (path, was) in notes {
      let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
      match was {
        Some(bytes) => {
          text.extend(format!("{name} {}\n", bytes.len()).as_bytes());
          text.extend(bytes);
        }
        None => text.extend(format!("{name} -\n").as_bytes()),
      }
    }
    let path = repo.meta(COMMIT_ALL);
    crate::write_whole(&path, &text)?;
    Ok(CommitAll(path))
  }
}

impl Drop for CommitAll {
  fn drop(&mut self) {
    let _ = std::fs::remove_file(&self.0);
  }
}

/// A `commit -a` killed before its commit was made: the staging put back as it was before it.
/// Run by every command that takes the workspace, once it holds it.
pub(crate) fn put_back_a_killed_commit_all(root: &Path) -> Result<(), String> {
  let meta = root.join(".nv");
  let path = meta.join(COMMIT_ALL);
  let Ok(text) = std::fs::read(&path) else { return Ok(()) };
  let line = |at: usize| -> Option<(String, usize)> {
    let end = text[at..].iter().position(|b| *b == b'\n')? + at;
    Some((String::from_utf8_lossy(&text[at..end]).into_owned(), end + 1))
  };
  let mut notes = Vec::new();
  let mut whole = false;
  let head = line(0).and_then(|(head, mut at)| {
    let head = head.strip_prefix("head ")?.to_string();
    while at < text.len() {
      let (said, after) = line(at)?;
      let (name, len) = said.split_once(' ')?;
      if !["git-staged", "git-unmerged", "git-settled", "git-read-as"].contains(&name) {
        return None;
      }
      if len == "-" {
        notes.push((name.to_string(), None));
        at = after;
      } else {
        let len: usize = len.parse().ok()?;
        notes.push((name.to_string(), Some(text.get(after..after + len)?.to_vec())));
        at = after + len;
      }
    }
    whole = true;
    Some(head)
  });
  // A note cut short by a machine that went down says nothing to go by: what is staged stays.
  if let (Some(head), true) = (head, whole) {
    let now = Workspace::open(root)?.head.map(|head| hex(&head)).unwrap_or_else(|| "-".into());
    if now == head {
      for (name, was) in &notes {
        match was {
          Some(bytes) => crate::write_whole(&meta.join(name), bytes)?,
          None => {
            let _ = std::fs::remove_file(meta.join(name));
          }
        }
      }
    }
  }
  std::fs::remove_file(&path).map_err(|e| format!("cannot remove {}: {e}", path.display()))
}

fn commit(mut repo: Repo, args: &[&str]) -> Res<i32> {
  // The options as Git parses them, each value taken by the option before it: a message is a
  // message whatever it looks like (thirtieth round: one of three letters or more ending in "m",
  // "Fix the form", was taken for `-am`, and the argument after it went into the message too).
  let given = options_given("commit", args);
  let flag = |name: &str| given.iter().any(|(option, _)| *option == name);
  let combined = given.iter().map(|(option, _)| *option).find(|o| o.len() > 2 && !o.starts_with("--") && o.ends_with('m')).unwrap_or("");
  let all = flag("-a") || flag("--all") || combined.contains('a');
  let silent = flag("-q") || flag("--quiet") || combined.contains('q');
  let (amend, allow_empty) = (flag("--amend"), flag("--allow-empty"));
  let messages: Vec<&str> = given
    .iter()
    .filter(|(option, _)| *option == "-m" || (option.len() > 2 && !option.starts_with("--") && option.ends_with('m')))
    .filter_map(|(_, v)| *v)
    .collect();
  // Workspaces that share a store share its branches. A branch another of them has moved is not
  // one this workspace's commit can go on: said before the commit is made, not after.
  // A branch behind this workspace's commit on its own line, left there by a command killed before
  // it took the branch along (second pass), is taken along now: it is behind, not elsewhere.
  if let Some(name) = repo.branch()
    && let Some(tip) = repo.branch_tip(&name)
    && let Some(head) = repo.ws.head.filter(|head| *head != tip)
  {
    let mut at = Some(head);
    let mut walked = 0;
    while let Some(id) = at.filter(|id| *id != tip && walked < 1_000) {
      at = Commit::parents_of(&mut repo.store, &id)?.first().copied();
      walked += 1;
    }
    // Or a commit this workspace itself was on, which only it could have left the branch at.
    let was_here = || repo.ws.operations().iter().any(|(_, _, id)| *id == hex(&tip));
    if at == Some(tip) || was_here() {
      repo.store.compare_and_set_ref(&format!("heads/{name}"), Some(tip), head)?;
    }
  }
  if let Some(name) = repo.branch()
    && let Some(tip) = repo.branch_tip(&name)
    && repo.ws.head.is_some_and(|head| head != tip)
  {
    return fatal(
      128,
      format!(
        "fatal: branch '{name}' is at another commit than this workspace: another workspace on the same store moved it. Nothing was committed.\nGo on under a name of this workspace's own: nv git switch -c <name>"
      ),
    );
  }
  // A message from a file, or from standard input with `-`: as it is, but for the blank lines
  // and comments Git cleans off, as off one given with -m.
  let from_file = given.iter().find_map(|(option, v)| if matches!(*option, "-F" | "--file") { *v } else { option.strip_prefix("--file=") });
  if from_file.is_some() && !messages.is_empty() {
    return fatal(128, "fatal: options '-m' and '-F' cannot be used together");
  }
  let not_utf8 = || unsupported("commit` with a message that is not UTF-8");
  // Read now, and what could not be read said once the files are known to be merged, as Git says
  // it (thirty-second round: a file not there was said where Git says a file is unmerged).
  let file_read = (|| -> Res<Option<String>> {
    Ok(match from_file {
      Some("-") => {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut bytes)
          .map_err(|e| format!("fatal: could not read log from standard input: {e}"))?;
        match String::from_utf8(bytes) {
          Ok(text) => Some(text),
          Err(_) => return not_utf8(),
        }
      }
      Some(file) => {
        let path = Path::new(file);
        let path =
          if path.is_absolute() { path.to_path_buf() } else { repo.ws.root.join(std::ffi::OsStr::from_bytes(&repo.prefix)).join(path) };
        match std::fs::read(&path) {
          Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => Some(text),
            // As a message given in the command line that is not UTF-8 (twenty-third round: a
            // fatal 128 where Git commits, with a warning).
            Err(_) => return not_utf8(),
          },
          // Named from the top, as Git names it (twenty-eighth round).
          Err(e) => {
            let prefix = String::from_utf8_lossy(&repo.prefix);
            let prefix = prefix.trim_end_matches('/');
            let named = if Path::new(file).is_absolute() || prefix.is_empty() { file.to_string() } else { format!("{prefix}/{file}") };
            return fatal(128, format!("fatal: could not read log file '{named}': {}", os_words(&e)));
          }
        }
      }
      None => None,
    })
  })();
  if !positional("commit", args).is_empty() {
    return unsupported("commit` of named paths");
  }
  read_cleanup(&repo, "commit")?;
  let merging = repo.merging();
  // Refused before anything is staged (second pass: the markers were staged, and the next commit
  // took them for the merge's result).
  if merging.is_some() && amend {
    return fatal(128, "fatal: You are in the middle of a merge -- cannot amend.");
  }
  // Who makes the commit, and when, is settled before anything is staged: a commit refused for
  // it leaves the index as it was (fifth pass: `commit -a` refused for an empty name left every
  // file staged, and the next commit of others published them).
  // The author first, as Git asks (twenty-ninth round: an empty name was said of the committer).
  if !amend {
    identity(&repo, "AUTHOR")?;
  }
  identity(&repo, "COMMITTER")?;
  // With -a every tracked file goes in as it is on disk, which settles the ones a merge left unsettled.
  // What -a changes in the notes of a stop, and in what `add` noted of the files it read, is put
  // back should no commit come of it (review of the pull request: a message refused after `-a`
  // kept what the staging had read).
  let notes_before: Vec<(PathBuf, Option<Vec<u8>>)> = ["git-staged", "git-unmerged", "git-settled", "git-read-as"]
    .iter()
    .map(|name| (repo.meta(name), std::fs::read(repo.meta(name)).ok()))
    .collect();
  let notes_back = |notes: &[(PathBuf, Option<Vec<u8>>)]| -> Res<()> {
    for (path, was) in notes {
      match was {
        Some(bytes) => crate::write_whole(path, bytes)?,
        None => {
          let _ = std::fs::remove_file(path);
        }
      }
    }
    Ok(())
  };
  // Git stages -a's files in an index of its own, which a kill leaves behind; here they are staged
  // where the index is, so what it was is noted first, with the commit it was on, for the next
  // command to put back should the commit not have been made (forty-fifth round: killed in
  // between, they stayed staged, and the next commit of something else published them).
  let _noted = if all { Some(CommitAll::note(&repo, &notes_before)?) } else { None };
  // So are files a merge left unmerged when it was left behind by `checkout -b` (fortieth round:
  // refused as unmerged, where Git stages them and commits).
  if all && (merging.is_some() || workspace::stopped_at(&repo.ws.root).is_some() || !repo.unmerged().is_empty()) {
    let states = repo.states_of_tracked()?;
    stage(&mut repo, &states, &|_, state| state.index.is_some() || state.unmerged)?;
  }
  let unmerged = repo.unmerged();
  if !unmerged.is_empty() {
    for path in &unmerged {
      // As it is, not quoted, as Git lists it here (twenty-seventh round).
      out(&[b"U\t".as_slice(), path, b"\n"].concat());
    }
    return fatal(
      128,
      "error: Committing is not possible because you have unmerged files.\nhint: Fix them up in the work tree, and then use 'git add/rm <file>'\nhint: as appropriate to mark resolution and make a commit.\nfatal: Exiting because of an unresolved conflict.",
    );
  }
  if merging.is_some() && amend {
    return fatal(128, "fatal: You are in the middle of a merge -- cannot amend.");
  }
  let file_message = match file_read {
    Ok(read) => read,
    Err(failed) => {
      notes_back(&notes_before)?;
      return Err(failed);
    }
  };
  // Each -m a paragraph of its own, as Git puts them.
  let joined = (messages.len() > 1).then(|| messages.iter().map(|m| m.trim_end_matches(GIT_BLANK)).collect::<Vec<_>>().join("\n\n"));
  let messages: Vec<&str> = match (&file_message, &joined) {
    (Some(text), _) => vec![text.as_str()],
    (None, Some(joined)) => vec![joined.as_str()],
    (None, None) => messages,
  };
  // A pull with --rebase that stopped at a commit of this workspace's own, whose files it held
  // out of it until they are settled: as at Git's rebase stopped there, a commit is that commit,
  // with the settling, under the message given or else its own; those after it go on top.
  if workspace::settles_into(&repo.ws.root).is_some() {
    if amend {
      return fatal(
        128,
        "fatal: You are in the middle of a pull --rebase that stopped -- cannot amend.\nSettle the files, `git add` them, and `git rebase --continue`, or `git commit -m <message>`.",
      );
    }
    let committer = identity(&repo, "COMMITTER")?;
    let message = messages.first().map(|m| cleaned_message(m));
    let reword = message.as_deref().map(|m| (m, committer.as_str()));
    // Those after it are made again one for one: what it became is as far from the end.
    let chain = workspace::pending(&mut repo.store, &repo.ws)?;
    let after =
      workspace::settles_into(&repo.ws.root).and_then(|into| chain.iter().position(|(id, _)| *id == into)).map(|at| chain.len() - 1 - at);
    // What the index has against the commit: the settled files added, and whatever else was.
    let known = repo.ws.load_index();
    let staged: Vec<Change> = repo.staged().into_iter().filter(|(path, entry)| known.get(path).map(|k| k.entry) != *entry).collect();
    // Settled to what the commit below has, with nothing else: the commit would be empty. Git's
    // `commit` there has nothing to commit; `rebase --continue` (given no message) drops it.
    if message.is_some() && workspace::settling_empties(&mut repo.store, &repo.ws, &staged)? {
      notes_back(&notes_before)?;
      let (lines, untracked) = status_lines(&mut repo)?;
      out(as_commit_says(long_status(&mut repo, &lines, &untracked)?).as_bytes());
      return Ok(1);
    }
    // A message given is held to what any commit's is before anything is made of it, as below
    // (twenty-eighth round: `-F` of a file with a NUL in it, or of nothing at all, completed the
    // settling, the second with nothing but its trailer for a message).
    if let Some(refusal) = message.as_deref().and_then(message_refused) {
      notes_back(&notes_before)?;
      return Err(refusal);
    }
    if let Some(refusal) = markers_refused(&mut repo, &staged)? {
      notes_back(&notes_before)?;
      return Err(refusal);
    }
    let completed = match workspace::complete_settling_staged(&mut repo.store, &mut repo.ws, staged, &committer, reword) {
      Ok(done) => done,
      Err(why) => return fatal(128, format!("fatal: {why}")),
    };
    if completed.is_some() {
      repo.set_staged(&Staged::new())?;
      if !silent {
        let chain = workspace::pending(&mut repo.store, &repo.ws)?;
        let made = after.and_then(|after| chain.len().checked_sub(after + 1)).and_then(|at| chain.get(at)).or(chain.last());
        if let Some((id, made)) = made {
          let branch = repo.branch().unwrap_or_else(|| "detached HEAD".into());
          let oid = repo.git_oid(id)?;
          println!("[{branch} {}] {}", &oid[..abbrev()], told(&made.rest).message.lines().next().unwrap_or_default());
        }
      }
      return Ok(0);
    }
  }
  // A ref only goes forward: a commit it has is not made again. After a sync that could not
  // merge, that is someone else's commit, with this workspace's work on top as changes to commit;
  // after a push, this workspace's own, which the next push could not put anywhere.
  // Nor below its tip, gone back to by a reset: a commit of the ref's that is not one of this
  // workspace's not pushed (fifty-seventh round: the ref's first commit was amended after a reset,
  // and every push and sync after was refused).
  if amend
    && let Some(head) = repo.ws.head
    && repo.ws.pushed.is_some()
    && (repo.ws.pushed == Some(head)
      || repo
        .ws
        .base
        .is_some_and(|base| !workspace::pending(&mut repo.store, &repo.ws).is_ok_and(|chain| chain.iter().any(|(id, _)| *id == base))))
  {
    return fatal(128, "fatal: HEAD is on the ref -- cannot amend: the ref only goes forward.\nCommit the change as a new commit on top.");
  }
  // Nor is the commit the workspace was made at (a checkout of a store, a clone): other
  // workspaces have it, and it may be on a ref this one has not heard from yet (fifty-second
  // round: a checkout amended the ref's first commit, and stood on a history no ref reaches).
  if amend && repo.ws.head.is_some() && repo.ws.start == repo.ws.head {
    return fatal(
      128,
      "fatal: HEAD is the commit this workspace was made at, which other workspaces have and a ref may have -- cannot amend.\nCommit the change as a new commit on top.",
    );
  }
  // And a commit a push carried may be on the ref without this workspace having heard.
  if amend && workspace::unheard_push(&repo.ws).is_some() {
    return fatal(
      128,
      "fatal: the last push from this workspace was not heard back from, and may have landed with HEAD -- cannot amend.\n`nv sync` finds out where the workspace stands, or `nv push` again.",
    );
  }
  let before = repo.ws.head;
  let previous = match (amend, before) {
    (true, Some(head)) => Some(Commit::load(&mut repo.store, &head)?),
    (true, None) => return fatal(128, "fatal: You have nothing to amend."),
    _ => None,
  };
  let message = match (messages.first(), &previous) {
    (Some(message), _) => cleaned_message(message),
    (None, Some(previous)) if flag("--no-edit") => cleaned_again(told(&previous.rest).message.trim_end_matches(GIT_BLANK).to_string()),
    (None, None) if flag("--no-edit") && merging.is_some() => {
      cleaned_again(merging.as_ref().map(|(_, message)| message.trim_end_matches(GIT_BLANK).to_string()).unwrap_or_default())
    }
    _ => return unsupported("commit` without -m (there is no editor)"),
  };
  // With -a, every file the index has goes in as it is on disk first. Git does that in an index
  // of its own and keeps it only for a commit: should none come of it, the staging is as it was.
  let staged_before = repo.staged();
  if all {
    let states = repo.states_of_tracked()?;
    stage(&mut repo, &states, &|_, state| state.index.is_some())?;
    crate::limits::die_at("commit-all-staged");
  }
  // What the index has that the last commit does not say: read off the index, with no look at the files.
  let known = repo.ws.load_index();
  let changes: Vec<Change> = repo.staged().into_iter().filter(|(path, entry)| known.get(path).map(|k| k.entry) != *entry).collect();
  // A file holding both versions between the markers a sync writes is not published, as `nv
  // commit` does not publish it (the oracle of formal/stop: `commit -a` published them).
  if let Some(refusal) = markers_refused(&mut repo, &changes)? {
    repo.set_staged(&staged_before)?;
    notes_back(&notes_before)?;
    return Err(refusal);
  }
  if changes.is_empty() && !allow_empty && !amend && merging.is_none() {
    // There is nothing to commit, and why is what status says: of the index as the commit
    // would have had it (with `-a`, a file added and then removed is in it no more), which is
    // then put back as it was (twelfth round: said of the index as it was before).
    let (mut lines, mut untracked) = status_lines(&mut repo)?;
    // Told from where the command is run, as `status` tells them.
    for line in &mut lines {
      line.path = repo.shown(&line.path);
      line.from = line.from.take().map(|from| repo.shown(&from));
    }
    for path in &mut untracked {
      *path = repo.shown(path);
    }
    // What `status` calls "No commits yet", a commit that finds nothing calls the commit it is not,
    // after a comment's mark too (thirty-first round: under status.displayCommentPrefix it did
    // not). The first such words are the heading's: a branch's name has no space.
    let said = as_commit_says(long_status(&mut repo, &lines, &untracked)?).replacen("No commits yet\n", "Initial commit\n", 1);
    repo.set_staged(&staged_before)?;
    notes_back(&notes_before)?;
    // Git's commit has refreshed its index and written it, unless it staged with `-a` in an index
    // of its own, which it lets go of.
    if all {
      repo.noted_now.take();
      repo.refreshed.take();
      repo.found_as_indexed.take();
    } else {
      repo.index_written(false)?;
    }
    out(said.as_bytes());
    return Ok(1);
  }
  // An amend whose commit would change nothing against its parent is refused as Git refuses it,
  // a merge's aside (eighty-seventh round: nv made the empty commit). What status then says is
  // of the index against that parent, which is nothing staged.
  if amend
    && !allow_empty
    && merging.is_none()
    && let Some(previous) = previous.as_ref().filter(|previous| previous.parents.len() < 2)
    && amended_to_nothing(&mut repo, previous, &changes)?
  {
    let (lines, mut untracked) = status_lines(&mut repo)?;
    let mut lines: Vec<Line> = lines
      .into_iter()
      .filter(|l| l.unstaged != ' ')
      .map(|mut l| {
        l.staged = ' ';
        l.path = repo.shown(&l.path);
        l.from = None;
        l
      })
      .collect();
    lines.retain(|l| l.unstaged != 'U');
    for path in &mut untracked {
      *path = repo.shown(path);
    }
    let said = as_commit_says(long_status(&mut repo, &lines, &untracked)?);
    // Its last line is what there is to commit, which is "No changes" to an amend; a root commit
    // amended is an initial one.
    let mut said: Vec<&str> = said.lines().collect();
    said.pop();
    let mut said = said.iter().map(|line| format!("{line}\n")).collect::<String>();
    if previous.parents.is_empty()
      && let Some(at) = said.find('\n')
    {
      said.insert_str(at + 1, "\nInitial commit\n\n");
    }
    said.push_str("No changes\n");
    repo.set_staged(&staged_before)?;
    notes_back(&notes_before)?;
    if all {
      repo.noted_now.take();
      repo.refreshed.take();
      repo.found_as_indexed.take();
    } else {
      repo.index_written(false)?;
    }
    eprint!(
      "You asked to amend the most recent commit, but doing so would make\nit empty. You can repeat your command with --allow-empty, or you can\nremove the commit entirely with \"git reset HEAD^\".\n"
    );
    out(said.as_bytes());
    return Ok(1);
  }
  if let Some(refusal) = message_refused(&message) {
    repo.set_staged(&staged_before)?;
    notes_back(&notes_before)?;
    return Err(refusal);
  }
  // An amended commit keeps who wrote it and when; who commits it is whoever is here now.
  let author = match &previous {
    Some(previous) => told(&previous.rest).author,
    None => identity(&repo, "AUTHOR")?,
  };
  let committer = identity(&repo, "COMMITTER")?;
  // As Git's commit holds what it writes to UTF-8: a character it does not take is bytes as Latin-1.
  let (message, message_fixed) = crate::gitconfig::latin1_fixed(message.as_bytes());
  let rest = format!("author {author}\ncommitter {committer}\n\n{message}\n").into_bytes();
  // An amend is one commit in place of the one before, made and named in one step.
  // Git's commit refreshes its index as it writes it: a staged file its index does not believe by
  // its times (noted in the second the index was written, say) is read, and noted anew where it is
  // still what was staged (thirty-first round: nv carried the note of a file added in the second it
  // was written as one not believed, and an attribute changed after the commit made it modified,
  // where Git had it as committed).
  // A name that is not UTF-8: Git commits it, and the server refuses every push of the commit
  // and of those after it (fifty-sixth round). Refused, and left staged, as `nv commit` leaves it
  // recorded.
  if let Some((path, _)) = changes.iter().find(|(path, entry)| entry.is_some() && std::str::from_utf8(path).is_err()) {
    return unsupported(format!(
      "commit` of {}, a name that is not UTF-8: the server refuses a commit that has it",
      String::from_utf8_lossy(&quoted(path, false))
    ));
  }
  let began = workspace::now_nanos();
  let notes = repo.notes();
  let mut eols = None;
  for (path, entry) in &changes {
    if let Some(entry) = *entry
      && notes.0.get(path).is_some_and(|k| k.entry == entry)
      && !repo.believes(&notes, path, entry)
      && repo.reads_as(path, entry, &mut eols)
    {
      let full = repo.ws.root.join(std::ffi::OsStr::from_bytes(path));
      repo.refreshed.borrow_mut().insert(path.clone(), workspace::noted_as_read(&full, entry, began));
    }
  }
  let id = {
    // Of the notes, those Git's index believed as it was written, and those read again now and
    // found as staged: a note read again and found otherwise is not believed for being older
    // than now (a review of the thirty-first round's pull request: it went to the workspace's
    // index, and a file Git called modified was clean to nv).
    let written = notes.1;
    let mut read_as = notes.0;
    read_as.retain(|_, known| settled_by(known, written));
    read_as.extend(repo.refreshed.borrow().iter().map(|(path, known)| (path.clone(), *known)));
    let root = repo.ws.root.clone();
    let now = seconds(workspace::now_nanos());
    // Believed by Git's index once it is written now: what changed in this very second is not.
    let believed = |path: &[u8], entry: Entry| {
      read_as
        .get(path)
        .filter(|k| k.entry == entry && settled_by(k, now) && workspace::still_as(&root, &root.join(std::ffi::OsStr::from_bytes(path)), k))
        .copied()
    };
    workspace::commit_entries_as(
      &mut repo.store,
      &mut repo.ws,
      rest,
      changes,
      merging.map(|(theirs, _)| theirs),
      previous.as_ref(),
      &believed,
    )?
  };
  utf8_warning(message_fixed);
  repo.end_merge();
  crate::limits::die_at("commit-all-made");
  repo.set_staged(&Staged::new())?;
  repo.advance(before, id)?;
  crate::limits::die_at("commit-staging-spent");
  workspace::ahead_let_go(&repo.ws);
  repo.index_written(false)?;
  let oid = repo.git_oid(&id)?;
  if !silent {
    let made = Commit::load(&mut repo.store, &id)?;
    let branch = repo.branch().unwrap_or_else(|| "detached HEAD".into());
    println!(
      "[{branch}{} {}] {}",
      if made.parents.is_empty() && !amend { " (root-commit)" } else { "" },
      &oid[..abbrev()],
      message.lines().take_while(|l| !l.trim_matches(GIT_BLANK).is_empty()).collect::<Vec<_>>().join(" ")
    );
    // Who wrote it, when that is not who commits it; and when, when the commit is one being redone.
    let said = told(&made.rest);
    let (author, committer) = (who(&said.author), who(&said.committer));
    if (author.0, author.1) != (committer.0, committer.1) {
      println!(" Author: {} <{}>", author.0, author.1);
    }
    if amend {
      println!(" Date: {}", date(author.2, author.3));
    }
    // Who commits it, where nobody said what their address is, and how to say it (thirtieth
    // round: nv said neither).
    if !committer_mail_given(&repo) {
      println!(" Committer: {} <{}>", committer.0, committer.1);
      if advised(&repo, "implicitIdentity") {
        println!("{}", implicit_identity_advice());
      }
    }
    let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
    let (from, to) = (root(&mut repo.store, made.parents.first().copied())?, root(&mut repo.store, Some(id))?);
    let changed = between(&mut repo, from, to)?;
    // A merge's commit is announced and no more.
    if !changed.is_empty() && made.parents.len() < 2 {
      out(summary(&changed).as_bytes());
      out(file_notes(&changed).as_bytes());
    }
  }
  Ok(0)
}

/// What `status` has to say about one path.
struct Line {
  path: Vec<u8>,
  /// For a rename, where it came from.
  from: Option<Vec<u8>>,
  /// The index against the last commit, and the working tree against the index: `A`, `M`, `D`, `R` or a space.
  staged: char,
  unstaged: char,
}

/// The differences as Git's status would list them: tracked paths in
/// order, then what is untracked. In the index, a file gone and a file new
/// that are mostly one content are one rename.
fn status_lines(repo: &mut Repo) -> Res<(Vec<Line>, Vec<Vec<u8>>)> {
  // What Git tracks, looked at as `--tracked` looks; what it does not, by a look of its own that
  // reads no file (mizchi/newvcs#13).
  // What Git has in its index: the files of HEAD and what was added, less what was taken out.
  // Known from the staging alone, so that what is not tracked is looked for while what is
  // tracked is looked at, each on threads of its own.
  let staged = repo.staged();
  let index = repo.ws.load_index();
  let mut tracked: Vec<&[u8]> = index.entries_borrowed().into_iter().map(|(p, _)| p).collect();
  if staged.values().any(|entry| entry.is_none()) {
    tracked.retain(|p| !matches!(staged.get(*p), Some(None)));
  }
  tracked.extend(staged.iter().filter(|(_, entry)| entry.is_some()).map(|(p, _)| p.as_slice()));
  let (states, untracked) = {
    let repo: &Repo = repo;
    let tracked = &tracked;
    std::thread::scope(|scope| {
      let ws = &repo.ws;
      let looking = scope.spawn(move || workspace::untracked_shown(ws, tracked));
      let states = repo.states_of_tracked();
      (states, looking.join().unwrap_or_else(|_| Err("the look for files not tracked stopped".to_string())))
    })
  };
  let states = states?;
  let mut untracked: std::collections::BTreeSet<Vec<u8>> = untracked?.into_iter().collect();
  // The directories that hold something tracked, asked about only for an untracked file the
  // look at what is tracked came across: made the first time, and only then.
  let holding = std::cell::OnceCell::new();
  let holds_tracked = |dir: &[u8]| {
    holding
      .get_or_init(|| {
        let mut holding = workspace::PathSet::default();
        for path in &tracked {
          workspace::holding_dirs(&mut holding, path, Into::into);
        }
        holding
      })
      .contains(dir)
  };
  let mut lines: Vec<Line> = Vec::new();
  for (path, state) in &states {
    if state.untracked() {
      // An untracked file is shown as the outermost directory that holds nothing tracked.
      let mut shown = path.clone();
      for (i, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
        if !holds_tracked(&path[..i]) {
          shown = path[..=i].to_vec();
          break;
        }
      }
      untracked.insert(shown);
    }
    let (staged, unstaged) = (state.staged().unwrap_or(' '), state.unstaged().unwrap_or(' '));
    if (staged, unstaged) != (' ', ' ') {
      lines.push(Line { path: path.clone(), from: None, staged, unstaged });
    }
  }
  // A directory under the name of a file the index has is not listed, as Git, which asks the
  // index about the name without its `/`, lists nothing for it: one found by the walk, or below a
  // file staged and now a directory (sixteenth round: listed). Known only where a directory is listed.
  if untracked.iter().any(|shown| shown.ends_with(b"/")) {
    let files: workspace::PathSet = tracked.iter().map(|p| (*p).into()).collect();
    untracked.retain(|shown| shown.strip_suffix(b"/").is_none_or(|name| !files.contains(name)));
  }
  let gone: Vec<(Vec<u8>, Entry)> =
    states.iter().filter(|(_, s)| s.staged() == Some('D')).filter_map(|(p, s)| Some((p.clone(), s.head?))).collect();
  let came: Vec<(Vec<u8>, Entry)> =
    states.iter().filter(|(_, s)| s.staged() == Some('A')).filter_map(|(p, s)| Some((p.clone(), s.index?))).collect();
  let (mut before, mut after) = (Vec::new(), Vec::new());
  for (_, entry) in &gone {
    before.push(repo.content(entry)?);
  }
  for (_, entry) in &came {
    after.push(repo.content(entry)?);
  }
  // As a diff reads them, the attributes of each side's path, where there can be a pair.
  let marked = match gone.is_empty() || came.is_empty() {
    true => Default::default(),
    false => crate::drivers::not_diffed(&repo.ws.root, &repo.store.dir, gone.iter().chain(&came).map(|(path, _)| path.as_slice())),
  };
  type Marked = std::collections::HashSet<Vec<u8>>;
  fn moved<'a>(sides: &'a [(Vec<u8>, Entry)], bytes: &'a [std::sync::Arc<Vec<u8>>], marked: &Marked) -> Vec<Moved<'a>> {
    sides
      .iter()
      .zip(bytes)
      .map(|((path, entry), bytes)| Moved {
        path,
        mode: entry.mode,
        content: &entry.id,
        bytes,
        binary: entry.mode != MODE_LINK && marked.contains(path),
      })
      .collect()
  }
  let pairs = rename_pairs(&moved(&gone, &before, &marked), &moved(&came, &after, &marked));
  for (i, j, _) in pairs {
    let (from, to) = (&gone[i].0, &came[j].0);
    lines.retain(|l| l.path != *from);
    if let Some(line) = lines.iter_mut().find(|l| l.path == *to) {
      (line.staged, line.from) = ('R', Some(from.clone()));
    }
  }
  lines.sort_by(|a, b| a.path.cmp(&b.path));
  Ok((lines, untracked.into_iter().collect()))
}

fn status(mut repo: Repo, args: &[&str]) -> Res<i32> {
  if !positional("status", args).is_empty() {
    return unsupported("status` of named paths");
  }
  let (mut lines, mut untracked) = status_lines(&mut repo)?;
  // Git's `status` writes what it refreshed into its index where it may take the index's lock, and
  // `GIT_OPTIONAL_LOCKS=0` says it may not (thirty-first round: nv noted the files' times anew
  // there too, and a rule changed afterwards left as staged what Git found modified).
  if optional_locks()? {
    repo.index_written(true)?;
  }
  // What a workspace of part of the tree cannot record is said, as `nv status` says it, on the
  // errors (twenty-seventh round: "working tree clean" beside a new file outside the view).
  let outside = workspace::outside_view(&repo.ws);
  if !outside.is_empty() {
    eprintln!("nv: outside this workspace's view, and so not recorded: {}", outside.join(", "));
  }
  // To someone in a subdirectory paths are told from there, except in the format meant for programs
  // and where `status.relativePaths` is false (thirty-first round: nv told them from there).
  let relative =
    crate::git::config_value(&repo.ws.root, "status", "relativepaths").is_none_or(|value| crate::git::config_bool(&value) != Some(false));
  if !has(args, "--porcelain") && relative {
    for line in &mut lines {
      line.path = repo.shown(&line.path);
      line.from = line.from.take().map(|from| repo.shown(&from));
    }
    for path in &mut untracked {
      *path = repo.shown(path);
    }
  }
  // `-b` by itself is the long format, which says where the branch stands anyway. `status.short`
  // and `status.branch` are as `-s` and `-b`, and the format for programs takes neither.
  let porcelain = has(args, "--porcelain");
  let configured =
    |key: &str| crate::git::config_value(&repo.ws.root, "status", key).and_then(|v| crate::git::config_bool(&v)) == Some(true);
  let short = args.iter().any(|a| matches!(*a, "--short" | "-s" | "-sb" | "-bs")) || (!porcelain && configured("short"));
  if !untracked_listed(&repo.ws.root) {
    untracked.clear();
  }
  if porcelain || short {
    if args.iter().any(|a| matches!(*a, "-b" | "--branch" | "-sb" | "-bs")) || (!porcelain && configured("branch")) {
      out(branch_line(&mut repo)?.as_bytes());
    }
    for line in &lines {
      let from = line.from.as_ref().map(|f| [quoted(f, true).as_slice(), b" -> "].concat()).unwrap_or_default();
      out(&[[line.staged as u8, line.unstaged as u8, b' '].as_slice(), &from, &quoted(&line.path, true), b"\n"].concat());
    }
    for path in &untracked {
      out(&[b"?? ".as_slice(), &quoted(path, true), b"\n"].concat());
    }
    return Ok(0);
  }
  out(long_status(&mut repo, &lines, &untracked)?.as_bytes());
  Ok(0)
}

/// What the branch publishes to, as Git names it, and how far apart the two are.
struct Upstream {
  name: String,
  /// The server, where it is a ref of nv's.
  server: Option<String>,
  ahead: usize,
  behind: usize,
}

/// The ref `nv remote` set, as this workspace last saw it, or else the branch it was cloned from.
fn upstream(repo: &mut Repo) -> Res<Option<Upstream>> {
  if let (Some(ours), Some(url), Some(name)) = (repo.ws.base, repo.ws.remote.clone(), repo.ws.remote_ref.clone()) {
    let (ahead, behind) = match crate::workspace::ref_as_seen(&repo.ws) {
      Some(theirs) => apart(&mut repo.store, ours, theirs)?,
      None => (crate::workspace::pending(&mut repo.store, &repo.ws)?.len(), 0),
    };
    return Ok(Some(Upstream { name: format!("origin/{name}"), server: Some(url), ahead, behind }));
  }
  if let (Some(branch), Some(ours)) = (repo.branch(), repo.ws.head)
    && let Some(followed) = repo.followed(&branch)
    && let Some(theirs) = repo.store.read_ref(&format!("remotes/origin/{followed}"))
  {
    let (ahead, behind) = apart(&mut repo.store, ours, theirs)?;
    return Ok(Some(Upstream { name: format!("origin/{followed}"), server: None, ahead, behind }));
  }
  Ok(None)
}

/// The first line `git status -b` prints in the short formats.
fn branch_line(repo: &mut Repo) -> Res<String> {
  let Some(branch) = repo.branch() else { return Ok("## HEAD (no branch)\n".to_string()) };
  if repo.ws.head.is_none() {
    return Ok(format!("## No commits yet on {branch}\n"));
  }
  Ok(match upstream(repo)? {
    None => format!("## {branch}\n"),
    Some(Upstream { name, ahead, behind, .. }) => {
      let apart = match (ahead, behind) {
        (0, 0) => String::new(),
        (ahead, 0) => format!(" [ahead {ahead}]"),
        (0, behind) => format!(" [behind {behind}]"),
        (ahead, behind) => format!(" [ahead {ahead}, behind {behind}]"),
      };
      format!("## {branch}...{name}{apart}\n")
    }
  })
}

/// Whether HEAD amended with `changes` (the index against HEAD) would have the tree of HEAD's
/// first parent, or none where it has no parent: every path HEAD changed taken back, and nothing
/// else changed.
fn amended_to_nothing(repo: &mut Repo, head: &Commit, changes: &[Change]) -> Res<bool> {
  let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let parent = root(&mut repo.store, head.parents.first().copied())?;
  let at = root(&mut repo.store, repo.ws.head)?;
  let in_parent = |store: &mut Store, path: &[u8]| -> Res<Option<Entry>> {
    Ok(match parent {
      Some(root) => lookup(store, root, path)?.filter(|e| !e.is_dir()),
      None => None,
    })
  };
  for (path, entry) in changes {
    if in_parent(&mut repo.store, path)? != *entry {
      return Ok(false);
    }
  }
  let changed: std::collections::HashSet<&[u8]> = changes.iter().map(|(path, _)| path.as_slice()).collect();
  Ok(diff(&mut repo.store, parent, at)?.iter().all(|(path, _)| changed.contains(path.as_slice())))
}

/// What `status` says, as a commit that finds nothing to commit says it: of a branch that has
/// gone apart from the one it follows, without the advice to pull, which Git gives in `status`
/// alone (case 74).
fn as_commit_says(status: String) -> String {
  status.replacen("  (use \"git pull\" if you want to integrate the remote branch with yours)\n", "", 1)
}

/// `git status` in full, in Git's words.
fn long_status(repo: &mut Repo, lines: &[Line], untracked: &[Vec<u8>]) -> Res<String> {
  // `status.showUntrackedFiles=no` and `advice.statusHints=false`, as Git words what it says
  // with them (twenty-ninth round: both were passed over).
  let listing = untracked_listed(&repo.ws.root);
  let untracked = if listing { untracked } else { &[] };
  let hints = advised(repo, "statusHints");
  let mut text = match repo.branch() {
    Some(branch) => format!("On branch {branch}\n"),
    None => "Not currently on any branch.\n".to_string(),
  };
  let unborn = repo.ws.head.is_none();
  if unborn {
    text.push_str("\nNo commits yet\n\n");
  }
  let commits = |n: usize| if n == 1 { "1 commit".to_string() } else { format!("{n} commits") };
  // On no branch, Git says nothing of one followed.
  let followed = if repo.branch().is_some() { upstream(repo)? } else { None };
  match followed {
    Some(Upstream { ahead, behind, server: Some(url), name }) => {
      let name = name.strip_prefix("origin/").unwrap_or(&name);
      let there = format!("'{name}' at {url}");
      text.push_str(&match (ahead, behind) {
        (0, 0) => format!("Your branch is up to date with {there}, as last seen.\n"),
        (ahead, 0) => format!("Your branch is ahead of {there} by {}, as last seen.\n  (use \"nv push\" to publish your local commits)\n", commits(ahead)),
        (0, behind) => format!("Your branch is behind {there} by {}, as last seen.\n  (use \"nv sync\" to update your local branch)\n", commits(behind)),
        (ahead, behind) => format!(
          "Your branch and {there} have diverged, as last seen,\nand have {ahead} and {behind} different commits each, respectively.\n  (use \"nv sync\" to integrate the remote branch with yours)\n"
        ),
      });
      text.push('\n');
    }
    Some(Upstream { ahead, behind, server: None, name }) => {
      text.push_str(&match (ahead, behind) {
        (0, 0) => format!("Your branch is up to date with '{name}'.\n"),
        (ahead, 0) => format!("Your branch is ahead of '{name}' by {}.\n  (use \"git push\" to publish your local commits)\n", commits(ahead)),
        (0, behind) => format!("Your branch is behind '{name}' by {}, and can be fast-forwarded.\n  (use \"git pull\" to update your local branch)\n", commits(behind)),
        (ahead, behind) => format!(
          "Your branch and '{name}' have diverged,\nand have {ahead} and {behind} different commits each, respectively.\n  (use \"git pull\" if you want to integrate the remote branch with yours)\n"
        ),
      });
      text.push('\n');
    }
    None => {}
  }
  let label = |what: char| match what {
    'A' => "new file:   ",
    'M' => "modified:   ",
    'T' => "typechange: ",
    'D' => "deleted:    ",
    _ => "renamed:    ",
  };
  let listed = |what: char, l: &Line| {
    let from =
      l.from.as_ref().filter(|_| what == 'R').map(|f| format!("{} -> ", String::from_utf8_lossy(&quoted(f, false)))).unwrap_or_default();
    format!("\t{}{from}{}\n", label(what), String::from_utf8_lossy(&quoted(&l.path, false)))
  };
  let staged: Vec<&Line> = lines.iter().filter(|l| l.staged != ' ' && l.staged != 'U').collect();
  let unstaged: Vec<&Line> = lines.iter().filter(|l| l.unstaged != ' ' && l.unstaged != 'U').collect();
  let unmerged: Vec<&Line> = lines.iter().filter(|l| l.staged == 'U').collect();
  let merging = repo.merging().is_some();
  // Files a merge left unmerged when it was left behind (by `checkout -b`) are no merge to Git.
  if !unmerged.is_empty() && merging {
    text
      .push_str("You have unmerged paths.\n  (fix conflicts and run \"git commit\")\n  (use \"git merge --abort\" to abort the merge)\n\n");
  } else if merging {
    text.push_str("All conflicts fixed but you are still merging.\n  (use \"git commit\" to conclude merge)\n\n");
  }
  if !staged.is_empty() {
    text.push_str("Changes to be committed:\n");
    // In a merge there is nothing to tell about unstaging.
    text.push_str(match (merging, unborn) {
      (true, _) => "",
      (_, true) => "  (use \"git rm --cached <file>...\" to unstage)\n",
      _ => "  (use \"git restore --staged <file>...\" to unstage)\n",
    });
    text.extend(staged.iter().map(|l| listed(l.staged, l)));
    text.push('\n');
  }
  if !unmerged.is_empty() {
    text.push_str("Unmerged paths:\n");
    // Out of a merge they can be unstaged as any other change, and Git says so (thirty-second
    // round: nv said they were a merge's to abort).
    if !merging {
      text.push_str("  (use \"git restore --staged <file>...\" to unstage)\n");
    }
    text.push_str("  (use \"git add <file>...\" to mark resolution)\n");
    text.extend(unmerged.iter().map(|l| format!("\tboth modified:   {}\n", String::from_utf8_lossy(&quoted(&l.path, false)))));
    text.push('\n');
  }
  if !unstaged.is_empty() {
    let rm = if unstaged.iter().any(|l| l.unstaged == 'D') { "/rm" } else { "" };
    text.push_str(&format!("Changes not staged for commit:\n  (use \"git add{rm} <file>...\" to update what will be committed)\n  (use \"git restore <file>...\" to discard changes in working directory)\n"));
    text.extend(unstaged.iter().map(|l| listed(l.unstaged, l)));
    text.push('\n');
  }
  if !untracked.is_empty() {
    text.push_str("Untracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n");
    text.extend(untracked.iter().map(|p| format!("\t{}\n", String::from_utf8_lossy(&quoted(p, false)))));
    text.push('\n');
  } else if !listing && !staged.is_empty() {
    text.push_str("Untracked files not listed (use -u option to show untracked files)\n");
  }
  // A merge whose conflicts are settled can be committed whatever the index holds, and Git says
  // nothing of what there is to commit (twenty-seventh round: nv called the tree clean).
  if staged.is_empty() && !(merging && unmerged.is_empty()) {
    // A path not merged is a change in the files too: not a clean tree (fifteenth round).
    text.push_str(match (unstaged.is_empty() && unmerged.is_empty(), untracked.is_empty(), unborn) {
      (false, _, _) => "no changes added to commit (use \"git add\" and/or \"git commit -a\")\n",
      (true, false, _) => "nothing added to commit but untracked files present (use \"git add\" to track)\n",
      (true, true, true) => "nothing to commit (create/copy files and use \"git add\" to track)\n",
      (true, true, false) if !listing => "nothing to commit (use -u to show untracked files)\n",
      (true, true, false) => "nothing to commit, working tree clean\n",
    });
  }
  if !hints {
    // Every hint is in brackets: on a line of its own, indented, or at the end of a line.
    text = text
      .lines()
      .filter(|line| !(line.starts_with("  (") && line.ends_with(')')))
      .map(|line| match line.find(" (use ").or_else(|| line.find(" (create/copy")) {
        Some(at) if line.ends_with(')') && !line.starts_with('\t') => format!("{}\n", &line[..at]),
        _ => format!("{line}\n"),
      })
      .collect();
  }
  // Untracked files Git would lay out in columns (`column.status`, `column.ui`) are not.
  if !untracked.is_empty()
    && let Some(key) = in_columns(&repo.ws.root, "status")
  {
    return unsupported(format_args!("status` ({key} lays untracked files out in columns, and nv lists them one to a line)"));
  }
  // `status.displayCommentPrefix`: each line a comment, as in the message an editor is given, but
  // what is said last of what there is to commit (thirtieth round: passed over).
  let prefixed = crate::git::config_value(&repo.ws.root, "status", "displaycommentprefix");
  if prefixed.and_then(|value| crate::git::config_bool(&value)) == Some(true) {
    let mark = comment_string(&repo.ws.root);
    text = text
      .lines()
      .map(|line| match line {
        "" => format!("{mark}\n"),
        _ if line.starts_with("nothing ") || line.starts_with("no changes added to commit") => format!("{line}\n"),
        _ if line.starts_with('\t') => format!("{mark}{line}\n"),
        _ => format!("{mark} {line}\n"),
      })
      .collect();
  }
  Ok(text)
}

/// Whether `status` lists what is not tracked, as `status.showUntrackedFiles` says: `no` is the
/// one value other than the default that is spoken (`unspoken_output` refuses the others).
fn untracked_listed(root: &Path) -> bool {
  untracked_mode(root).is_none_or(|mode| mode != "no")
}

/// `status.showUntrackedFiles` as Git 2.46 and later read it: a boolean is `no` (false) or
/// `normal` (true), and `NO`, `0` and `true` with it (thirtieth round: Git 2.43 died of them, and
/// nv refused them).
fn untracked_mode(root: &Path) -> Option<String> {
  let value = crate::git::config_value(root, "status", "showuntrackedfiles")?;
  Some(match crate::git::config_bool(&value) {
    Some(false) => "no".to_string(),
    Some(true) => "normal".to_string(),
    None => value,
  })
}

/// Configuration and variables that change what Git prints, and nv does not speak: where one is
/// set to what would change what the command prints, the command is refused before it runs
/// (twenty-ninth round: each was passed over, and what was printed was not what Git prints). Those
/// spoken are `core.quotePath`, `diff.noprefix`, `status.short`, `status.branch`,
/// `status.showUntrackedFiles=no` and `advice.statusHints`.
fn unspoken_output(at: &Path, command: &str, args: &[&str]) -> Res<()> {
  let top = workspace::top_of(at).and_then(|top| std::fs::canonicalize(top).ok());
  let root = top.unwrap_or_else(|| at.to_path_buf());
  let value = |section: &str, key: &str| crate::git::config_value(&root, section, key);
  let bool_of = |section: &str, key: &str| value(section, key).map(|v| crate::git::config_bool(&v));
  let given = |names: &[&str]| args.iter().any(|a| names.iter().any(|name| a == name || a.starts_with(&format!("{name}="))));
  let patches = matches!(command, "diff" | "show" | "log");
  let logs = matches!(command, "show" | "log");
  let statuses = matches!(command, "status" | "commit");
  let formatted = given(&["--format", "--pretty", "--oneline"]);
  let refuse = |what: String| unsupported(format_args!("{command}` ({what}, and nv prints what Git prints without it)"));
  for env in ["GIT_DIFF_OPTS", "GIT_EXTERNAL_DIFF"] {
    let applies = if env == "GIT_DIFF_OPTS" { patches } else { command == "diff" };
    if applies && std::env::var_os(env).is_some_and(|v| !v.is_empty()) {
      return refuse(format!("{env} is set"));
    }
  }
  if command == "diff" && value("diff", "external").is_some() {
    return refuse("diff.external is set".into());
  }
  if statuses && let Some(mode) = untracked_mode(&root).filter(|mode| mode != "no" && mode != "normal") {
    return refuse(format!("status.showUntrackedFiles is {mode}"));
  }
  let renames = patches || statuses || matches!(command, "merge" | "pull");
  if renames && bool_of("diff", "renames").is_some_and(|on| on != Some(true)) {
    return refuse("diff.renames is not true".into());
  }
  if statuses && bool_of("status", "renames").is_some_and(|on| on != Some(true)) {
    return refuse("status.renames is not true".into());
  }
  // `merge.stat=compact` asks Git 2.56 for a stat that says what was made and removed beside each
  // name, which nv does not draw.
  let compact = crate::git::config_last(&root, &["merge.stat", "merge.diffstat"]).is_some_and(|v| v == "compact");
  if matches!(command, "merge" | "pull") && compact {
    return refuse("merge.stat is compact".into());
  }
  if matches!(command, "merge" | "pull") && bool_of("merge", "renames").is_some_and(|on| on != Some(true)) {
    return refuse("merge.renames is not true".into());
  }
  if patches && bool_of("diff", "mnemonicprefix") == Some(Some(true)) {
    return refuse("diff.mnemonicPrefix is set".into());
  }
  let abbreviates =
    patches || matches!(command, "commit" | "merge" | "pull" | "rev-parse" | "checkout" | "switch" | "reset" | "branch" | "tag" | "blame");
  if abbreviates && let Some(length) = value("core", "abbrev").filter(|length| !length.eq_ignore_ascii_case("auto")) {
    return refuse(format!("core.abbrev is {length}"));
  }
  if logs && !formatted && bool_of("log", "abbrevcommit") == Some(Some(true)) {
    return refuse("log.abbrevCommit is set".into());
  }
  if logs && !formatted && value("format", "pretty").is_some() {
    return refuse("format.pretty is set".into());
  }
  if logs && value("log", "date").is_some_and(|date| date != "default") {
    return refuse("log.date is set".into());
  }
  let decorates = |v: &String| !matches!(v.to_ascii_lowercase().as_str(), "no" | "false" | "off" | "0" | "auto" | "");
  if logs && !given(&["--format", "--pretty"]) && value("log", "decorate").is_some_and(|v| decorates(&v)) {
    return refuse("log.decorate is set".into());
  }
  if logs && bool_of("log", "showroot") == Some(Some(false)) {
    return refuse("log.showRoot is false".into());
  }
  if patches && value("diff", "statgraphwidth").is_some() {
    return refuse("diff.statGraphWidth is set".into());
  }
  if (patches || matches!(command, "merge" | "pull")) && value("diff", "statnamewidth").is_some() {
    return refuse("diff.statNameWidth is set".into());
  }
  if patches && value("diff", "orderfile").is_some() {
    return refuse("diff.orderFile is set".into());
  }
  let always = |section: &str, key: &str| value(section, key).is_some_and(|v| v.eq_ignore_ascii_case("always"));
  let colours = patches || statuses || matches!(command, "branch" | "blame" | "merge" | "pull");
  if colours && always("color", "ui") {
    return refuse("color.ui is always".into());
  }
  if (patches || matches!(command, "merge" | "pull")) && always("color", "diff") {
    return refuse("color.diff is always".into());
  }
  if statuses && always("color", "status") {
    return refuse("color.status is always".into());
  }
  // Git sets GIT_PAGER_IN_USE for the pager it starts, and what it prints there it colours, and
  // decorates, as it would on a terminal (thirtieth round: nv printed plain text).
  let own = match command {
    "status" | "commit" => "status",
    "branch" => "branch",
    _ => "diff",
  };
  let plain =
    |key: &str| value("color", key).is_some_and(|v| matches!(crate::git::config_bool(&v), Some(false)) || v.eq_ignore_ascii_case("never"));
  let porcelain = statuses && given(&["--porcelain", "-z"]);
  if colours && !porcelain && crate::git::env_true("GIT_PAGER_IN_USE") && !plain(own) && (value("color", own).is_some() || !plain("ui")) {
    return refuse("GIT_PAGER_IN_USE is set, which colours what Git prints".into());
  }
  let undecorated = value("log", "decorate").is_some_and(|v| !decorates(&v) && !v.eq_ignore_ascii_case("auto"));
  if logs && !given(&["--format", "--pretty"]) && !undecorated && crate::git::env_true("GIT_PAGER_IN_USE") {
    return refuse("GIT_PAGER_IN_USE is set, which has Git decorate what it shows".into());
  }
  // What lists branches or tags (thirtieth round: each of these was passed over).
  let names = positional(command, args);
  let lists = match command {
    "branch" => names.is_empty() && !["-d", "-D", "--show-current"].iter().any(|option| has(args, option)),
    "tag" => !has(args, "-d") && (names.is_empty() || has(args, "-l") || has(args, "--list")),
    _ => false,
  };
  if lists {
    // Sorted otherwise than by name.
    for value in crate::git::config_values(&root, command, "sort").into_iter().flatten() {
      if value != "refname" {
        return refuse(format!("{command}.sort is {value}"));
      }
    }
    if command == "branch" && always("color", "branch") {
      return refuse("color.branch is always".into());
    }
    if let Some(key) = in_columns(&root, command) {
      return refuse(format!("{key} lays the list out in columns"));
    }
  }
  Ok(())
}

/// Which of `column.ui` and `column.<command>` (`branch`, `tag`, `status`) may lay a listing out in
/// columns, as Git's `column.c` reads them: any word but `never`, `dense` and `nodense` (`always`,
/// `auto` on a terminal, and a layout, which turns them on by itself), in any of the values set.
fn in_columns(root: &Path, command: &str) -> Option<String> {
  let own = if command == "commit" { "status" } else { command };
  ["ui", own].into_iter().find_map(|key| {
    let laid_out = crate::git::config_values(root, "column", key).into_iter().any(|value| {
      // A key given without a value is an error to Git's parser of it, refused here.
      value.is_none_or(|value| value.split([' ', ',']).any(|word| !matches!(word, "" | "never" | "dense" | "nodense")))
    });
    laid_out.then(|| format!("column.{key}"))
  })
}

fn rev_parse(mut repo: Repo, args: &[&str]) -> Res<i32> {
  match args {
    ["--show-toplevel"] => println!("{}", std::fs::canonicalize(&repo.ws.root).map_err(|e| e.to_string())?.display()),
    ["--abbrev-ref", "HEAD"] => match (repo.ws.head, repo.branch()) {
      // Git prints the name it was given before it finds there is nothing there (eighteenth round).
      (None, _) => {
        println!("HEAD");
        return fatal(128, unknown_revision("HEAD"));
      }
      // Shortened as Git shortens it: by a name that finds the branch and nothing else (fourth pass).
      (_, Some(name)) => println!("{}", repo.short_branch(&name)),
      (_, None) => println!("HEAD"),
    },
    ["--short", spec] => {
      if let Some(oid) = repo.gitlink_named(spec) {
        println!("{}", &oid[..abbrev()]);
        return Ok(0);
      }
      let id = repo.resolve_any(spec)?;
      println!("{}", &repo.git_oid(&id)?[..abbrev()]);
    }
    // Each revision on a line of its own, in the order given (dogfooding: more than one was
    // refused); one that is nothing stops the rest.
    // From the first that is no revision but a file, Git takes each for a file and says it as it
    // was given (twentieth round: `rev-parse HEAD a` was refused as ambiguous with `a` a file).
    specs if !specs.is_empty() && specs.iter().all(|spec| !spec.starts_with('-')) => {
      let mut files = false;
      for spec in specs {
        if files {
          println!("{spec}");
          if !repo.names_on_disk(spec) && !looks_like_pathspec(spec) {
            return fatal(128, unknown_revision(spec));
          }
          continue;
        }
        // A name that looks like a pattern is a path to Git whether or not anything is there
        // (twenty-fifth round: `nope:*star` was an ambiguous argument).
        match rev_parse_one(&mut repo, spec) {
          Err(refusal) if refusal.code == 128 && (repo.names_on_disk(spec) || looks_like_pathspec(spec)) => files = true,
          other => other?,
        }
      }
    }
    other => return unsupported(format_args!("rev-parse {}", other.join(" "))),
  }
  Ok(0)
}

/// What `rev-parse` prints for one revision.
fn rev_parse_one(repo: &mut Repo, spec: &str) -> Res<()> {
  if is_empty_tree(spec) {
    println!("{EMPTY_TREE}");
    return Ok(());
  }
  match spec.strip_suffix("^{tree}") {
    Some(commit) => {
      // A name that is nothing is said again on the output, as for any other.
      let id = repo.resolve(commit).inspect_err(|refusal| {
        if refusal.code == 128 {
          println!("{spec}");
        }
      })?;
      let root = root_of(&mut repo.store, &id)?;
      println!("{}", repo.tree_oid(root)?);
    }
    None => {
      if let Some(oid) = repo.gitlink_named(spec) {
        println!("{oid}");
        return Ok(());
      }
      let id = repo.resolve_any(spec).inspect_err(|refusal| {
        if refusal.code == 128 {
          println!("{spec}");
        }
      })?;
      println!("{}", repo.object_oid(&id)?);
    }
  }
  Ok(())
}

/// One commit as `log` and `show` print it: in the given format, or Git's default.
fn described(repo: &mut Repo, id: &Id, format: Option<&str>) -> Res<String> {
  // What a commit says, its changes unread: a line of a log costs nothing for what it changed.
  let (its_parents, rest) = Commit::told(&mut repo.store, id)?;
  let said = told(&rest);
  let oid = repo.git_oid(id)?;
  let mut parents = Vec::new();
  for p in &its_parents {
    parents.push(repo.git_oid(p)?);
  }
  let short = |oids: &[String]| oids.iter().map(|p| &p[..abbrev()]).collect::<Vec<_>>().join(" ");
  let (author, committer) = (who(&said.author), who(&said.committer));
  let Some(format) = format else {
    let mut text = format!("commit {oid}\n");
    if parents.len() > 1 {
      text.push_str(&format!("Merge: {}\n", short(&parents)));
    }
    let (name, email) = mapped(author.0, author.1);
    text.push_str(&format!("Author: {name} <{email}>\nDate:   {}\n\n", date(author.2, author.3)));
    // Each line of the message indented, with its tabs to every eighth column of it, as Git's
    // default format shows them (sixteenth round: printed as they were).
    for line in said.message.trim_end_matches(GIT_BLANK).lines() {
      text.push_str(&format!("    {}\n", tabs_expanded(line)));
    }
    return Ok(text);
  };
  let root = root_of(&mut repo.store, id)?;
  let mut line = String::new();
  let mut chars = format.chars();
  while let Some(c) = chars.next() {
    if c != '%' {
      line.push(c);
      continue;
    }
    match chars.next() {
      Some('H') => line.push_str(&oid),
      Some('h') => line.push_str(&oid[..abbrev()]),
      Some('T') => line.push_str(&repo.tree_oid(root)?),
      Some('t') => line.push_str(&repo.tree_oid(root)?[..abbrev()]),
      Some('P') => line.push_str(&parents.join(" ")),
      Some('p') => line.push_str(&short(&parents)),
      // The subject is the first paragraph, on one line; the body is what follows it.
      Some('s') => line.push_str(&said.message.lines().take_while(|l| !l.trim_matches(GIT_BLANK).is_empty()).collect::<Vec<_>>().join(" ")),
      Some('B') => line.push_str(&(said.message.trim_end_matches(GIT_BLANK).to_string() + "\n")),
      Some('b') => {
        let body: Vec<&str> = said
          .message
          .lines()
          .skip_while(|l| !l.trim_matches(GIT_BLANK).is_empty())
          .skip_while(|l| l.trim_matches(GIT_BLANK).is_empty())
          .collect();
        if !body.is_empty() {
          line.push_str(&(body.join("\n").trim_end_matches(GIT_BLANK).to_string() + "\n"));
        }
      }
      Some('n') => line.push('\n'),
      Some('%') => line.push('%'),
      Some(role @ ('a' | 'c')) => {
        let of = if role == 'a' { author } else { committer };
        match chars.next() {
          Some('n') => line.push_str(of.0),
          Some('e') => line.push_str(of.1),
          Some('t') => line.push_str(&of.2.to_string()),
          other => return unsupported(format_args!("log --format` with `%{role}{}", other.unwrap_or(' '))),
        }
      }
      other => return unsupported(format_args!("log --format` with `%{}", other.unwrap_or(' '))),
    }
  }
  Ok(line)
}

/// A line with each tab made the spaces up to the next eighth column, counted in characters from
/// the line's start, as Git's `log` and `show` lay out a message by default.
fn tabs_expanded(line: &str) -> std::borrow::Cow<'_, str> {
  if !line.contains('\t') {
    return line.into();
  }
  let mut out = String::with_capacity(line.len() + 8);
  let mut column = 0;
  for c in line.chars() {
    if c == '\t' {
      let to = (column / 8 + 1) * 8;
      out.extend(std::iter::repeat_n(' ', to - column));
      column = to;
    } else {
      out.push(c);
      column += 1;
    }
  }
  out.into()
}

fn format_of<'a>(args: &[&'a str]) -> Option<&'a str> {
  // The last one given is the one that counts, `--oneline` among them.
  args.iter().rev().find_map(|a| {
    if *a == "--oneline" {
      return Some("%h %s");
    }
    let given = a.strip_prefix("--format=").or_else(|| a.strip_prefix("--pretty="))?;
    Some(given.strip_prefix("format:").or_else(|| given.strip_prefix("tformat:")).unwrap_or(given))
  })
}

/// `format:` puts a newline between commits; every other way of giving a format ends each with one.
fn format_separates(args: &[&str]) -> bool {
  args
    .iter()
    .rev()
    .find(|a| **a == "--oneline" || a.starts_with("--format=") || a.starts_with("--pretty="))
    .is_some_and(|a| a.contains("=format:"))
}

/// The formats Git has names for are not spoken: taken as a format they would be printed as they
/// stand. Git takes the beginning of a name for the name, and a name of the user's (`pretty.<name>`)
/// too; a word that is none of these, with no `%` in it, is no format to Git (twenty-second round:
/// `--format=ref` and `--format=hello` were printed as they stand). And the names of what changed
/// are listed one way: `--name-only` and `--name-status` together are refused, as Git refuses them,
/// before anything is shown.
fn format_spoken(root: &Path, args: &[&str]) -> Res<()> {
  const NAMED: &[&str] = &["oneline", "short", "medium", "full", "fuller", "reference", "email", "mboxrd", "raw"];
  for given in args.iter().filter_map(|a| a.strip_prefix("--format=")) {
    if given.contains('%') || given.starts_with("format:") || given.starts_with("tformat:") {
      continue;
    }
    if given.is_empty() {
      continue;
    }
    if NAMED.iter().any(|name| name.starts_with(given)) || crate::git::config_value(root, "pretty", given).is_some() {
      return unsupported(format_args!("log --format={given}"));
    }
    return fatal(128, format!("fatal: invalid --pretty format: {given}"));
  }
  if has(args, "--name-only") && has(args, "--name-status") {
    return fatal(128, "fatal: options '--name-only', '--name-status', '--check', and '-s' cannot be used together");
  }
  Ok(())
}

/// What is given before `--`: the options, and the revisions. What comes after it is paths, however
/// it looks (twenty-eighth round: a path `--format=hello` was taken for a format, and refused).
fn before_dashes<'a, 'b>(args: &'b [&'a str]) -> &'b [&'a str] {
  &args[..args.iter().position(|a| *a == "--").unwrap_or(args.len())]
}

fn log(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let all = args;
  let args = before_dashes(all);
  format_spoken(&repo.ws.root, args)?;
  read_mailmap(&repo.ws.root, "log")?;
  let format = format_of(args);
  let separates = format_separates(args);
  // As newer Git reads a count (`strtol_i`, mizchi/newvcs#16): a whole number that fits an int,
  // after blanks and a sign, and nothing else; below zero there is no limit (twenty-second round:
  // `-n -1` was refused). Git 2.43 took what `atoi` made of anything.
  let count = |text: &str| -> Res<usize> {
    let not = || Fail { code: 128, message: format!("fatal: '{text}': not an integer") };
    let value = text.trim_start().parse::<i32>().map_err(|_| not())?;
    Ok(usize::try_from(value).unwrap_or(usize::MAX))
  };
  let mut limit = usize::MAX;
  for (i, arg) in args.iter().enumerate() {
    if *arg == "-n" {
      limit = count(args.get(i + 1).copied().unwrap_or(""))?;
    } else if i > 0 && args[i - 1] == "-n" {
      // The count of the `-n` before it, whatever it looks like.
    } else if arg.len() > 1
      && arg.starts_with('-')
      && arg.trim_start_matches("-n").trim_start_matches('-').bytes().all(|b| b.is_ascii_digit())
      && arg.bytes().any(|b| b.is_ascii_digit())
    {
      limit = count(arg.trim_start_matches("-n").trim_start_matches('-'))?;
    }
  }
  // What each commit shows of what it changed: nothing, or a diff, a stat or the names.
  let patched = has(args, "-p") || has(args, "--patch");
  let listing = ["--stat", "--name-only", "--name-status"].iter().any(|o| has(args, o));
  if patched && listing {
    return unsupported("log -p` with a stat or names (two ways of listing at once)");
  }
  let showing = patched || listing;
  // `-S <text>`: only commits where the times the text is in a file changed, as Git's pickaxe.
  let pickaxe: Option<Vec<u8>> = args.iter().enumerate().find_map(|(i, a)| match *a {
    "-S" => args.get(i + 1).map(|t| t.as_bytes().to_vec()),
    a => a.strip_prefix("-S").filter(|t| !t.is_empty()).map(|t| t.as_bytes().to_vec()),
  });
  // An empty text is a bug in Git 2.43 (it aborts): refused here, not answered.
  if pickaxe.as_ref().is_some_and(|t| t.is_empty()) {
    return unsupported("log -S` of an empty text");
  }
  // Revisions, then paths: after `--`, or else names that are files and not revisions.
  let (revisions, within) = match all.iter().position(|a| *a == "--") {
    Some(_) => revisions_and_paths(&repo, "log", all)?,
    None => revisions_then_paths(&mut repo, positional("log", args))?,
  };
  follows_unspoken(&repo, "log", within.as_deref())?;
  let from = match revisions[..] {
    [] => None,
    [from] => Some(from),
    _ => return unsupported("log` of more than one revision"),
  };
  if repo.ws.head.is_none() && from.is_none() {
    let branch = repo.branch().unwrap_or_default();
    return fatal(128, format!("fatal: your current branch '{branch}' does not have any commits yet"));
  }
  let dashes = has(all, "--");
  let start = repo.resolve(from.unwrap_or("HEAD")).map_err(|f| match (dashes, from) {
    (true, Some(from)) => bad_revision(from, f),
    _ => f,
  })?;
  // From here on only the store is read, and a history may be long: the workspace is let go of.
  repo.let_go();
  let within = within.as_deref();
  // Whether two trees have the same at every path given: a directory's id says all below it.
  let same_at = |store: &mut Store, a: Option<Id>, b: Option<Id>, paths: &[Vec<u8>]| -> Res<bool> {
    for path in paths {
      let at = |store: &mut Store, root: Option<Id>| -> Res<Option<(u32, Id)>> {
        // Written as a directory, a file of its name is not there.
        let (name, directory) = match path.strip_suffix(b"/") {
          Some(name) => (name, true),
          None => (path.as_slice(), false),
        };
        Ok(match root {
          Some(root) => lookup(store, root, name)?.filter(|e| !directory || e.is_dir()).map(|e| (e.mode, e.id)),
          None => None,
        })
      };
      if at(store, a)? != at(store, b)? {
        return Ok(false);
      }
    }
    Ok(true)
  };
  // Newest first by committer date; of two made at the same second, the one reached first.
  let mut queue: std::collections::BinaryHeap<(i64, std::cmp::Reverse<usize>, Id)> = Default::default();
  let mut seen = std::collections::HashSet::new();
  let mut reached = 0;
  let mut push = |store: &mut Store, queue: &mut std::collections::BinaryHeap<_>, id: Id| -> Res<()> {
    if seen.insert(id) {
      let (_, rest) = Commit::told(store, &id)?;
      queue.push((who(&told(&rest).committer).2, std::cmp::Reverse(reached), id));
      reached += 1;
    }
    Ok(())
  };
  push(&mut repo.store, &mut queue, start)?;
  let oneline =
    args.iter().rev().find(|a| **a == "--oneline" || a.starts_with("--format=") || a.starts_with("--pretty=")) == Some(&"--oneline");
  let mut shown = 0;
  while let Some((_, _, id)) = queue.pop() {
    if shown == limit {
      break;
    }
    let parents = Commit::parents_of(&mut repo.store, &id)?;
    let root = root_of(&mut repo.store, &id)?;
    // Kept to paths, as Git simplifies a history by default: a commit with the same at those
    // paths as a parent is not shown, and a merge with the same as one of its parents is
    // followed down that parent alone.
    let mut follow = parents.clone();
    let mut relevant = true;
    if let Some(paths) = within {
      let mut roots = Vec::with_capacity(parents.len());
      for p in &parents {
        roots.push(root_of(&mut repo.store, p)?);
      }
      if parents.is_empty() {
        relevant = !same_at(&mut repo.store, None, root, paths)?;
      } else {
        for (p, parent_root) in parents.iter().zip(&roots) {
          if same_at(&mut repo.store, *parent_root, root, paths)? {
            relevant = false;
            follow = vec![*p];
            break;
          }
        }
      }
    }
    for p in follow {
      push(&mut repo.store, &mut queue, p)?;
    }
    if !relevant {
      continue;
    }
    // What it changed against its first parent, where that is shown or searched; a merge shows
    // nothing of its own, and is not searched.
    let mut changes = Vec::new();
    if (showing || pickaxe.is_some()) && parents.len() <= 1 {
      let from = match parents.first() {
        Some(p) => root_of(&mut repo.store, p)?,
        None => None,
      };
      changes = between_within(&mut repo, from, root, within)?;
    }
    if let Some(text) = &pickaxe {
      let count = |side: &Option<Side>| side.as_ref().map_or(0, |s| s.bytes.windows(text.len()).filter(|w| *w == text.as_slice()).count());
      changes.retain(|c| count(&c.old) != count(&c.new));
      if changes.is_empty() {
        continue;
      }
    }
    // As Git's log does it: `format:` puts a newline between commits, empty or not (twenty-fourth
    // round: none between empty ones, which `log --pretty=format: --name-only` lists by); every
    // other format ends each commit with one, unless it is empty.
    let empty = format == Some("");
    if shown > 0 && (format.is_none() || separates) {
      println!();
    }
    let text = described(&mut repo, &id, format)?;
    out(text.as_bytes());
    if format.is_some() && !separates && !empty {
      println!();
    }
    if showing && !changes.is_empty() {
      // Before what it changed, a newline, except after `--oneline` or a format that is empty:
      // after a format that separates, the one that ends its line; after any other, an empty line.
      if !empty && !oneline {
        println!();
      }
      out(&rendered(args, &changes)?);
    }
    shown += 1;
  }
  Ok(0)
}

/// Files among `changes` that hold the markers a sync writes, refused as what `nv git commit`
/// does not do (Git commits them): with exit 125 and nv's words, not Git's. Files the last sync
/// left with both versions are said to be so; others only have lines that look like markers.
fn markers_refused(repo: &mut Repo, changes: &[Change]) -> Res<Option<Fail>> {
  let mut marked = Vec::new();
  for (path, entry) in changes {
    let Some(entry) = entry.filter(|e| e.mode != crate::manifest::MODE_LINK && !e.is_dir()) else { continue };
    let Some(bytes) = repo.store.get(&entry.id)? else { continue };
    if crate::drivers::holds_both(&repo.ws.root, path, &bytes) {
      marked.push(String::from_utf8_lossy(path).into_owned());
    }
  }
  if marked.is_empty() {
    return Ok(None);
  }
  let unsettled = workspace::unsettled(&repo.ws);
  let message = if marked.iter().any(|path| unsettled.contains(path)) {
    format!(
      "nv: `git commit` of files the last sync left with both versions in them, between <<<<<<< and >>>>>>> markers, is not supported: {}\nEdit them to what they should be, then commit.",
      marked.join(", ")
    )
  } else {
    let said = crate::drivers::marked_said(&marked.join(", "));
    format!(
      "nv: `git commit` of files with a sync's markers in them is not supported: {}\n{}",
      marked.join(", "),
      said.split_once('\n').map_or("", |(_, rest)| rest)
    )
  };
  Ok(Some(Fail { code: UNSUPPORTED, message }))
}

/// What `blame` reads of the configuration before it blames anything: a date format Git does not
/// know, and a list of commits to pass over that it cannot open, are died of as Git dies of them
/// (`parse_date_format`, `build_ignorelist`); a format other than the one nv writes, commits to
/// pass over, or the root commits blamed as any other, are refused (thirty-first round: nv blamed
/// as though none was set). What it gives back is whether the author is shown by the address
/// (`blame.showEmail`), and whether a boundary commit's name is left blank (`blame.blankBoundary`).
fn blame_configured(root: &Path) -> Res<(bool, bool)> {
  if let Some(given) = crate::git::config_value(root, "blame", "date") {
    // `auto:` is its format where the output is a terminal, and the default where it is not.
    let format = match given.strip_prefix("auto:") {
      Some(format) if std::io::IsTerminal::is_terminal(&std::io::stdout()) => format,
      Some(_) => "default",
      None if given == "local" => "default-local",
      None => given.as_str(),
    };
    let types = [
      "relative",
      "iso8601-strict",
      "iso-strict",
      "iso8601",
      "iso",
      "rfc2822",
      "rfc",
      "short",
      "default",
      "human",
      "raw",
      "unix",
      "format",
    ];
    let Some(kind) = types.into_iter().find(|kind| format.starts_with(kind)) else {
      return fatal(128, format!("fatal: unknown date format {format}"));
    };
    let rest = &format[kind.len()..];
    let rest = rest.strip_prefix("-local").unwrap_or(rest);
    if kind == "format" && !rest.starts_with(':') {
      return fatal(128, format!("fatal: date format missing colon separator: {format}"));
    }
    if kind != "format" && !rest.is_empty() {
      return fatal(128, format!("fatal: unknown date format {format}"));
    }
    if !matches!(format, "iso" | "iso8601") {
      return unsupported(format_args!("blame` (blame.date is {given}, and nv writes the date as Git does without it)"));
    }
  }
  // An empty value forgets the files named before it, which Git keeps in the order of their
  // names: it comes first, and forgets none.
  let mut listing = false;
  for name in crate::git::config_values(root, "blame", "ignorerevsfile").into_iter().flatten() {
    if name.is_empty() {
      continue;
    }
    let path = crate::git::expand_user(&name).map(|path| root.join(path));
    let Some(text) = path.and_then(|path| std::fs::read(path).ok()) else {
      return fatal(128, format!("fatal: could not open object name list: {name}"));
    };
    listing |= text.split(|b| *b == b'\n').any(|line| {
      let line = line.split(|b| *b == b'#').next().unwrap_or_default();
      !line.trim_ascii().is_empty()
    });
  }
  if listing {
    return unsupported("blame` (blame.ignoreRevsFile names commits to pass over, and nv passes over none)");
  }
  if switched_on(root, "blame", "showroot") {
    return unsupported("blame` (blame.showRoot is set, and nv marks a root commit's lines as a boundary's)");
  }
  let on = |key: &str| crate::git::config_value(root, "blame", key).and_then(|value| crate::git::config_bool(&value)) == Some(true);
  Ok((on("showemail"), on("blankboundary")))
}

/// `blame [-L <range>]... <file>`, `blame [-L <range>]... <rev> [--] <file>`: for each line (of the
/// ranges, with `-L`), the commit that last changed it. As Git does without `-M` or `-C`: a
/// commit's lines that a parent has, by a diff of the two, are that parent's to answer for, the
/// first parent first; a parent with the very same file takes them all. A parent without the file
/// answers under the name it had there when the commit moved it (`moved_to`), as Git's default
/// does for a whole file, and a line from another name is shown with that name. What no parent
/// has is the commit's. The diff is Git's choice among equally short ones, without the common
/// tail Git leaves out of a diff with no context (`textdiff::changed_without_context`).
fn blame(mut repo: Repo, args: &[&str]) -> Res<i32> {
  read_mailmap(&repo.ws.root, "blame")?;
  let (by_address, blank_boundary) = blame_configured(&repo.ws.root)?;
  let mut ranges = Vec::new();
  let mut it = args.iter();
  while let Some(&arg) = it.next() {
    match arg {
      "--" => break,
      "-L" => ranges.extend(it.next().copied()),
      _ => {}
    }
  }
  let (revisions, paths) = if has(args, "--") {
    revisions_and_paths(&repo, "blame", args)?
  } else {
    match positional("blame", args)[..] {
      [file] => (vec![], Some(vec![repo.inside_unnamed(file)?])),
      // `<file> <revision>` too, the order Git still takes where the first is no revision and the
      // second is one (twenty-fourth round: refused as a bad revision).
      [file, rev] if repo.resolve(file).is_err() && repo.resolve(rev).is_ok() => (vec![rev], Some(vec![repo.inside_unnamed(file)?])),
      [rev, file] => (vec![rev], Some(vec![repo.inside_unnamed(file)?])),
      _ => return unsupported("blame` of other than one file"),
    }
  };
  let path = match (revisions.len(), paths.as_deref()) {
    (0 | 1, Some([path])) => path.clone(),
    _ => return unsupported("blame` of other than one file, at one revision"),
  };
  let named = revisions.first().copied();
  // With no revision Git blames the file as it is on disk, lines not committed among them:
  // nv answers only for a file as it was committed.
  if named.is_none()
    && let Some(state) = repo.states_at(false, std::slice::from_ref(&path))?.get(&path)
    && (state.index.map(|e| e.id) != state.head.map(|e| e.id) || !state.disk_is_index)
  {
    return unsupported("blame` of a file with changes not committed (`git blame HEAD -- <file>` blames it as committed)");
  }
  let start = repo.resolve(named.unwrap_or("HEAD")).map_err(|f| match named {
    Some(named) => bad_revision(named, f),
    None => f,
  })?;
  repo.let_go();
  let file_at = |store: &mut Store, commit: &Id, path: &[u8]| -> Res<Option<Id>> {
    Ok(match root_of(store, commit)? {
      Some(root) => lookup(store, root, path)?.filter(|e| !e.is_dir() && e.mode != MODE_GITLINK).map(|e| e.id),
      None => None,
    })
  };
  let shown_path = String::from_utf8_lossy(&path).into_owned();
  // Blamed as it is on disk, a gitlink is a directory there, which Git does not blame
  // (thirty-second round: "no such path").
  if named.is_none()
    && let Some(root) = root_of(&mut repo.store, &start)?
    && lookup(&mut repo.store, root, &path)?.is_some_and(|e| e.mode == MODE_GITLINK)
  {
    return fatal(128, format!("fatal: unsupported file type {shown_path}"));
  }
  let Some(blob) = file_at(&mut repo.store, &start, &path)? else {
    return fatal(128, format!("fatal: no such path '{shown_path}' in {}", named.unwrap_or("HEAD")));
  };
  let read = |store: &mut Store, blob: &Id| -> Res<std::sync::Arc<Vec<u8>>> {
    Ok(store.get(blob)?.ok_or_else(|| "a file is missing from the store".to_string())?)
  };
  let text = read(&mut repo.store, &blob)?;
  let count = textdiff::lines(&text).len();
  // The lines shown, from 0, the last not included: all of them, or those each `-L` names, in the
  // order of the file and once each. Git reads the ranges once it has the file, so a file that is
  // not there is said before a range that is wrong.
  let ranges = blame_ranges(&repo, &ranges, &text, &path, &shown_path)?;
  let end = ranges.last().map_or(0, |range| range.1);
  // Each commit and name still to answer: its file, and its lines as (line of the file blamed,
  // line here).
  let mut pending: Suspects = Default::default();
  let mut queue: Queue = Default::default();
  let mut reached = 0;
  // Each line's commit, the name the file had there, and whether the commit is a root.
  let mut blamed: Vec<Option<(Id, Vec<u8>, bool)>> = vec![None; count];
  let mut hand = |store: &mut Store,
                  queue: &mut Queue,
                  pending: &mut Suspects,
                  suspect: (Id, Vec<u8>),
                  blob: Id,
                  lines: Vec<(usize, usize)>|
   -> Res<()> {
    match pending.entry(suspect) {
      std::collections::hash_map::Entry::Occupied(mut was) => was.get_mut().1.extend(lines),
      std::collections::hash_map::Entry::Vacant(slot) => {
        let (commit, file) = slot.key().clone();
        slot.insert((blob, lines));
        let (_, rest) = Commit::told(store, &commit)?;
        queue.push((who(&told(&rest).committer).2, std::cmp::Reverse(reached), commit, file));
        reached += 1;
      }
    }
    Ok(())
  };
  hand(&mut repo.store, &mut queue, &mut pending, (start, path.clone()), blob, shown_lines(&ranges).map(|n| (n, n)).collect())?;
  while let Some((_, _, commit, file)) = queue.pop() {
    let Some((blob, mut lines)) = pending.remove(&(commit, file.clone())) else { continue };
    let parents = Commit::parents_of(&mut repo.store, &commit)?;
    // What each parent has of the file, and under which name: its own, or, where no parent has
    // the very same content under it, the name a parent without it had for what this commit
    // moved there. A parent whose file moved here as it was takes every line, the first such.
    let mut theirs: Vec<Option<(Vec<u8>, Id)>> = Vec::with_capacity(parents.len());
    for parent in &parents {
      theirs.push(file_at(&mut repo.store, parent, &file)?.map(|their| (file.clone(), their)));
    }
    let same = |theirs: &[Option<(Vec<u8>, Id)>]| theirs.iter().position(|their| their.as_ref().is_some_and(|(_, b)| *b == blob));
    if same(&theirs).is_none() {
      for (parent, their) in parents.iter().zip(theirs.iter_mut()) {
        if their.is_none() {
          *their = moved_to(&mut repo, parent, &commit, &file)?;
          if their.as_ref().is_some_and(|(_, b)| *b == blob) {
            break;
          }
        }
      }
    }
    if let Some(at) = same(&theirs)
      && let Some((name, their_blob)) = theirs[at].clone()
    {
      hand(&mut repo.store, &mut queue, &mut pending, (parents[at], name), their_blob, lines)?;
      continue;
    }
    let mine_bytes = read(&mut repo.store, &blob)?;
    let mine = textdiff::lines(&mine_bytes);
    for (parent, their) in parents.iter().zip(&theirs) {
      let Some((their_file, their_blob)) = their else { continue };
      if lines.is_empty() {
        break;
      }
      let their_bytes = read(&mut repo.store, their_blob)?;
      let their_lines = textdiff::lines(&their_bytes);
      let (removed, added) = textdiff::changed_without_context(&their_bytes, &their_lines, &mine_bytes, &mine);
      // Which line of the parent's each unchanged line of this commit's is.
      let mut kept = vec![None; mine.len()];
      let (mut i, mut j) = (0, 0);
      while i < their_lines.len() && j < mine.len() {
        if removed[i] {
          i += 1;
        } else if added[j] {
          j += 1;
        } else {
          kept[j] = Some(i);
          i += 1;
          j += 1;
        }
      }
      let (passed, stays): (Vec<_>, Vec<_>) = lines.into_iter().partition(|(_, here)| kept[*here].is_some());
      lines = stays;
      if !passed.is_empty() {
        let passed = passed.into_iter().map(|(line, here)| (line, kept[here].unwrap_or(here))).collect();
        hand(&mut repo.store, &mut queue, &mut pending, (*parent, their_file.clone()), *their_blob, passed)?;
      }
    }
    for (line, _) in lines {
      blamed[line] = Some((commit, file.clone(), parents.is_empty()));
    }
  }
  // Written as Git writes it: the commit (a root one marked `^`), the name the file had there
  // where any line came from another name, the author, when, the line.
  let mut said: std::collections::HashMap<Id, (String, String, String)> = Default::default();
  for (id, _, _) in blamed.iter().flatten() {
    if said.contains_key(id) {
      continue;
    }
    let oid = repo.git_oid(id)?;
    let (_, rest) = Commit::told(&mut repo.store, id)?;
    let author = told(&rest).author;
    let (name, email, seconds, zone) = who(&author);
    let (name, email) = mapped(name, email);
    let shown = if by_address { format!("<{email}>") } else { name.to_string() };
    said.insert(*id, (oid, shown, iso_date(seconds, zone)));
  }
  let widest = said.values().map(|(_, name, _)| crate::width::of(name)).max().unwrap_or(0);
  // Names are padded to the longest by the columns they take, as Git pads them (a mark that
  // combines takes none, a wide character two). The line number's column is as wide as the last
  // line shown needs, as the author's is as wide as the longest name shown needs.
  let names = blamed.iter().flatten().any(|(_, file, _)| *file != path);
  let longest = blamed.iter().flatten().map(|(_, file, _)| file.len()).max().unwrap_or(0);
  let digits = end.to_string().len();
  // A column for a boundary's `^` is kept only where a line shown is from one and is not left
  // blank (Git 2.56; Git 2.43 kept it always). A boundary left blank is as wide as the others.
  let marked = !blank_boundary && blamed.iter().flatten().any(|(_, _, root)| *root);
  let mut written = Vec::new();
  let all = textdiff::lines(&text);
  for n in shown_lines(&ranges) {
    let line = all[n];
    let Some((id, file, root)) = &blamed[n] else { return Err("a line was left to no commit".to_string().into()) };
    let (oid, name, when) = &said[id];
    let hash = match *root {
      true if blank_boundary => " ".repeat(abbrev()),
      true => format!("^{}", &oid[..abbrev()]),
      false => oid[..abbrev() + usize::from(marked)].to_string(),
    };
    written.extend_from_slice(hash.as_bytes());
    if names {
      written.push(b' ');
      written.extend_from_slice(file);
      written.resize(written.len() + longest - file.len(), b' ');
    }
    let pad = widest - crate::width::of(name);
    written.extend_from_slice(format!(" ({name}{:pad$} {when} {:>digits$}) ", "", n + 1).as_bytes());
    written.extend_from_slice(line);
    if !line.ends_with(b"\n") {
      written.push(b'\n');
    }
  }
  out(&written);
  Ok(0)
}

/// The lines of these ranges, each from 0 and the last not included.
fn shown_lines(ranges: &[(usize, usize)]) -> impl Iterator<Item = usize> + '_ {
  ranges.iter().flat_map(|(first, end)| *first..*end)
}

/// The file a `-L` is read against, as Git's `line-range.c` sees it: its bytes with a zero after
/// them, which is where a search ends, and where each line starts.
struct Lined {
  /// The bytes up to the first zero among them, ended by one: what a search goes over.
  text: Vec<u8>,
  /// Where each line starts, and last where the file ends.
  at: Vec<usize>,
}

impl Lined {
  fn lines(&self) -> i64 {
    self.at.len() as i64 - 1
  }

  /// What a search from this byte on goes over: up to the first zero after it.
  fn from(&self, at: usize) -> &std::ffi::CStr {
    std::ffi::CStr::from_bytes_until_nul(&self.text[at..]).unwrap_or_default()
  }

  /// Whether a line is one a function starts at, where no driver says otherwise (`match_funcname`).
  fn starts_a_function(&self, from: usize) -> bool {
    self.text[from..].first().is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b'$'))
  }
}

/// C's `strtol`: spaces, a sign, digits; and what comes after them. `None` where there are no digits.
fn strtol(text: &str) -> Option<(i64, &str)> {
  let text = text.trim_start_matches([' ', '\t', '\n', '\x0b', '\x0c', '\r']);
  let (negative, unsigned) = match text.as_bytes().first() {
    Some(b'-') => (true, &text[1..]),
    Some(b'+') => (false, &text[1..]),
    _ => (false, text),
  };
  let digits = unsigned.bytes().take_while(u8::is_ascii_digit).count();
  if digits == 0 {
    return None;
  }
  let value = unsigned[..digits].bytes().fold(0i64, |n, d| n.saturating_mul(10).saturating_add(i64::from(d - b'0')));
  Some((if negative { -value } else { value }, &unsigned[digits..]))
}

/// A pattern as the C library takes it.
fn compiled(pattern: &str) -> Result<crate::posix::Regex, String> {
  // An argument has no zero in it.
  let pattern = std::ffi::CString::new(pattern).map_err(|e| e.to_string())?;
  crate::posix::Regex::new(&pattern)
}

/// One side of a range, read as Git's `parse_loc` reads it: the line it names, from 1 (`None`
/// where it names none), and what comes after it. `begin` is, for a start, the line a search goes
/// from, below zero; for an end, the line after the start.
fn blame_side<'a>(spec: &'a str, file: &Lined, mut begin: i64) -> Res<(Option<i64>, &'a str)> {
  let mut rest = spec;
  // An end of `+<count>` or `-<count>` counts from the start.
  if begin >= 1
    && let Some(&sign @ (b'+' | b'-')) = rest.as_bytes().first()
  {
    let Some((n, after)) = strtol(&rest[1..]) else { return Ok((None, rest)) };
    if n == 0 {
      return fatal(128, "fatal: -L invalid empty range");
    }
    let n = if sign == b'-' { n.saturating_neg() } else { n };
    return Ok((Some(if n > 0 { begin.saturating_add(n) - 2 } else { begin.saturating_add(n).max(1) }), after));
  }
  if let Some((n, after)) = strtol(rest) {
    if n <= 0 {
      return fatal(128, format!("fatal: -L invalid line number: {n}"));
    }
    return Ok((Some(n), after));
  }
  if begin < 0 {
    // A `^` before the start is taken whatever follows; before a `/`, the search is from the top.
    begin = match rest.strip_prefix('^') {
      Some(after) => {
        rest = after;
        1
      }
      None => -begin,
    };
  }
  let Some(pattern) = rest.strip_prefix('/') else { return Ok((None, rest)) };
  // Up to the next `/` with no backslash before it. One that is not there is no pattern.
  let bytes = pattern.as_bytes();
  let mut end = 0;
  while end < bytes.len() && bytes[end] != b'/' {
    end += if bytes[end] == b'\\' { 2 } else { 1 };
  }
  if end >= bytes.len() {
    return Ok((None, rest));
  }
  let (pattern, after) = (&pattern[..end], &pattern[end + 1..]);
  begin -= 1;
  let from = file.at[usize::try_from(begin).unwrap_or(0).min(file.at.len() - 1)];
  let found = compiled(pattern).and_then(|regex| regex.find(file.from(from)));
  let at = match found {
    Ok((at, _)) => from + at,
    Err(why) => return fatal(128, format!("fatal: -L parameter '{pattern}' starting at line {}: {why}", begin + 1)),
  };
  // The line the match starts in; past the last line, the one after it.
  let line = file.at[1..].iter().position(|next| at < *next).map_or(file.lines() + 1, |line| line as i64 + 1);
  Ok((Some(line), after))
}

/// The lines `:<name>` names, read as Git's `parse_range_funcname` reads it: from the first line
/// that starts a function and matches, to the next that starts one. `None` where nothing is named.
fn blame_function(spec: &str, file: &Lined, mut anchor: i64) -> Res<Option<(i64, i64)>> {
  let spec = match spec.strip_prefix('^') {
    Some(after) => {
      anchor = 1;
      after
    }
    None => spec,
  };
  let pattern = spec.strip_prefix(':').unwrap_or(spec);
  let bytes = pattern.as_bytes();
  let mut end = 0;
  while end < bytes.len() && bytes[end] != b':' {
    end += if bytes[end] == b'\\' && end + 1 < bytes.len() { 2 } else { 1 };
  }
  // Nothing named, or something after a second `:`, is no range.
  if end == 0 || end < bytes.len() {
    return Ok(None);
  }
  let regex = match compiled(pattern) {
    Ok(regex) => regex,
    Err(why) => return fatal(128, format!("fatal: -L parameter '{pattern}': {why}")),
  };
  anchor -= 1;
  let mut from = file.at[usize::try_from(anchor).unwrap_or(0).min(file.at.len() - 1)];
  let begin = loop {
    let rest = file.from(from).to_bytes();
    let found = if rest.is_empty() { None } else { regex.find(file.from(from)).ok() };
    let Some((at, to)) = found else {
      return fatal(128, format!("fatal: -L parameter '{pattern}' starting at line {}: no match", anchor + 1));
    };
    // The lines the match is in: from where the first starts, to after the last.
    let start = rest[..at].iter().rposition(|&b| b == b'\n').map_or(0, |nl| nl + 1);
    let stop = rest[to..].iter().position(|&b| b == b'\n').map_or(rest.len(), |nl| to + nl + 1);
    if start < stop && file.starts_a_function(from + start) {
      break file.at.iter().position(|&line| line >= from + start).unwrap_or(file.at.len() - 1);
    }
    from += stop;
  };
  let lines = file.at.len() - 1;
  if begin >= lines {
    return fatal(128, format!("fatal: -L parameter '{pattern}' matches at EOF"));
  }
  let end = (begin + 1..lines).find(|&line| file.starts_a_function(file.at[line])).unwrap_or(lines);
  Ok(Some((begin as i64 + 1, end as i64)))
}

/// The lines the `-L`s of `blame` name in a file, each range from 0 and the last not included, in
/// the order of the file, those that meet as one: read as Git reads them (`line-range.c`,
/// `builtin/blame.c`). `<start>,<end>`, `<start>,+<count>`, `<start>,-<count>` (the lines that end
/// at `<start>`), either side left out (from the first line, to the last), an end before the start
/// (the two swapped), an end past the last line (the last line); either side a `/<pattern>/`, the
/// first line from there on that matches; and `:<name>`, a function's lines. A search goes on from
/// the line after the range before it, or from the top after a `^`. A function's lines in a file
/// the attributes give a diff driver are refused: which lines start one is the driver's to say.
fn blame_ranges(repo: &Repo, specs: &[&str], text: &[u8], path: &[u8], shown: &str) -> Res<Vec<(usize, usize)>> {
  let mut at = vec![0];
  for line in textdiff::lines(text) {
    at.push(at.last().copied().unwrap_or(0) + line.len());
  }
  let count = at.len() - 1;
  if specs.is_empty() {
    return Ok(vec![(0, count)]);
  }
  let mut file = Lined { text: text.to_vec(), at };
  file.text.push(0);
  let lines = file.lines();
  let mut ranges: Vec<(usize, usize)> = Vec::new();
  let mut anchor = 1;
  for spec in specs {
    let from = if anchor > lines { lines + 1 } else { anchor };
    let usage = || fatal(129, "usage: git blame [<options>] [<rev-opts>] [<rev>] [--] <file>");
    let (start, end) = if spec.starts_with(':') || spec.starts_with("^:") {
      if let Some(driver) = crate::drivers::diff_driver(&repo.ws.root, &repo.store.dir, path) {
        return unsupported(format_args!("blame -L {spec}` (a function's lines, in a file whose diff driver is `{driver}`)"));
      }
      match blame_function(spec, &file, from)? {
        Some((start, end)) => (start, end),
        None => return usage(),
      }
    } else {
      let (start, mut rest) = blame_side(spec, &file, -from)?;
      let mut start = start.unwrap_or(0);
      let mut end = 0;
      if let Some(after) = rest.strip_prefix(',') {
        let (found, after) = blame_side(after, &file, start.saturating_add(1))?;
        (end, rest) = (found.unwrap_or(0), after);
      }
      if !rest.is_empty() {
        return usage();
      }
      if start != 0 && end != 0 && end < start {
        std::mem::swap(&mut start, &mut end);
      }
      (start, end)
    };
    if (lines == 0 && (start != 0 || end != 0)) || lines < start {
      let plural = if lines == 1 { "" } else { "s" };
      return fatal(128, format!("fatal: file {shown} has only {lines} line{plural}"));
    }
    let last = if end < 1 || lines < end { lines } else { end };
    ranges.push(((start.max(1) - 1) as usize, last as usize));
    anchor = last + 1;
  }
  ranges.sort_unstable();
  let mut joined: Vec<(usize, usize)> = Vec::new();
  for (first, end) in ranges {
    match joined.last_mut() {
      Some(before) if first <= before.1 => before.1 = before.1.max(end),
      _ => joined.push((first, end)),
    }
  }
  Ok(joined)
}

/// Commits still to answer in a `blame`, each with the name the file had there: its content, and
/// its lines as (line of the file blamed, line in that commit's file).
type Suspects = std::collections::HashMap<(Id, Vec<u8>), (Id, Vec<(usize, usize)>)>;
/// Commits newest first by committer date; of two made at the same second, the one reached first.
type Queue = std::collections::BinaryHeap<(i64, std::cmp::Reverse<usize>, Id, Vec<u8>)>;

/// A date as `git blame` prints it: `2023-11-15 07:16:00 +0900`, in the zone it was made in.
fn iso_date(seconds: i64, zone: &str) -> String {
  let sign = if zone.starts_with('-') { -1 } else { 1 };
  let digits: i64 = zone.get(1..).and_then(|digits| digits.parse().ok()).unwrap_or(0);
  let local = seconds + sign * (digits / 100 * 3600 + digits % 100 * 60);
  let (days, secs) = (local.div_euclid(86400), local.rem_euclid(86400));
  let (year, month, day) = crate::civil(days);
  format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} {zone}", secs / 3600, secs % 3600 / 60, secs % 60)
}

/// One side of a changed file: its mode, its bytes, and Git's id for them.
#[derive(Clone)]
struct Side {
  mode: u32,
  bytes: std::sync::Arc<Vec<u8>>,
  oid: String,
  /// Read from the working tree, whose files Git's diff has no id for until it reads them.
  on_disk: bool,
}

struct FileChange {
  path: Vec<u8>,
  /// For a rename, the path it had, and how much of the content it kept (see `textdiff::similarity`).
  from: Option<Vec<u8>>,
  score: u32,
  old: Option<Side>,
  new: Option<Side>,
  /// The attributes say its changes are not shown as lines (`-diff`, `binary`), whatever it holds.
  binary: bool,
}

impl FileChange {
  fn letter(&self) -> String {
    match (&self.old, &self.new, &self.from) {
      (_, _, Some(_)) => format!("R{:03}", self.score * 100 / textdiff::SAME),
      (None, _, _) => "A".to_string(),
      (_, None, _) => "D".to_string(),
      (Some(old), Some(new), _) if kind(old.mode) != kind(new.mode) => "T".to_string(),
      _ => "M".to_string(),
    }
  }
}

fn side_of(repo: &mut Repo, entry: Entry) -> Res<Side> {
  let bytes = repo.content(&entry)?;
  // A gitlink's id is the commit's it names, Git's own.
  let oid = if entry.mode == MODE_GITLINK { hex(&entry.id[..20]) } else { repo.blob_oid(&entry.id)? };
  Ok(Side { mode: entry.mode, bytes, oid, on_disk: false })
}

/// The changes the attributes say are not shown as lines, marked so (`FileChange::binary`), as
/// Git reads them for a diff whatever the commits compared: from the files of the working tree.
fn attributed(repo: &Repo, mut changes: Vec<FileChange>) -> Vec<FileChange> {
  let marked = crate::drivers::not_diffed(&repo.ws.root, &repo.store.dir, changes.iter().map(|c| c.path.as_slice()));
  for change in &mut changes {
    // What the attributes say is about a file's bytes: a link is its target, a line, whatever its
    // name (PR 46's review). Where a link becomes a file, the file's half is binary (`patch`).
    let a_file = [&change.old, &change.new].into_iter().flatten().any(|side| side.mode != MODE_LINK);
    change.binary = a_file && marked.contains(&change.path);
  }
  changes
}

/// A file removed and a file added that are mostly the same content are one file that moved.
fn pair_renames(mut changes: Vec<FileChange>) -> Vec<FileChange> {
  let removed: Vec<(usize, Side)> =
    changes.iter().enumerate().filter(|(_, c)| c.new.is_none()).filter_map(|(i, c)| Some((i, c.old.clone()?))).collect();
  let added: Vec<(usize, Side)> =
    changes.iter().enumerate().filter(|(_, c)| c.old.is_none()).filter_map(|(i, c)| Some((i, c.new.clone()?))).collect();
  fn moved<'a>(changes: &'a [FileChange], sides: &'a [(usize, Side)]) -> Vec<Moved<'a>> {
    sides
      .iter()
      .map(|(i, side)| Moved {
        path: &changes[*i].path,
        mode: side.mode,
        content: side.oid.as_bytes(),
        bytes: &side.bytes,
        binary: changes[*i].binary,
      })
      .collect()
  }
  let pairs = rename_pairs(&moved(&changes, &removed), &moved(&changes, &added));
  let mut gone = Vec::new();
  for (i, j, score) in pairs {
    let (from, to) = (removed[i].0, added[j].0);
    let old = changes[from].old.take();
    (changes[to].from, changes[to].score, changes[to].old) = (Some(changes[from].path.clone()), score, old);
    // Either name's attributes may say so, as Git asks of each side.
    changes[to].binary |= changes[from].binary;
    gone.push(from);
  }
  gone.sort_unstable();
  for at in gone.into_iter().rev() {
    changes.remove(at);
  }
  changes
}

/// What changed between two commits' trees.
fn between(repo: &mut Repo, from: Option<Id>, to: Option<Id>) -> Res<Vec<FileChange>> {
  between_within(repo, from, to, None)
}

/// `between`, kept to the paths at or below `within` where it is given. As in Git, the paths
/// are applied before moves are paired: a move with one end outside them is the other end alone.
fn between_within(repo: &mut Repo, from: Option<Id>, to: Option<Id>, within: Option<&[Vec<u8>]>) -> Res<Vec<FileChange>> {
  let changes = unpaired(repo, from, to, within)?;
  Ok(pair_renames(attributed(repo, changes)))
}

/// `between_within` before moves are paired: each path that changed, in the order of paths.
fn unpaired(repo: &mut Repo, from: Option<Id>, to: Option<Id>, within: Option<&[Vec<u8>]>) -> Res<Vec<FileChange>> {
  let mut changes = Vec::new();
  for (path, entry) in diff(&mut repo.store, from, to)? {
    if within.is_some_and(|within| !is_within(&path, within)) {
      continue;
    }
    let before = match from {
      Some(root) => lookup(&mut repo.store, root, &path)?.filter(|e| !e.is_dir()),
      None => None,
    };
    let old = before.map(|e| side_of(repo, e)).transpose()?;
    let new = entry.map(|e| side_of(repo, e)).transpose()?;
    changes.push(FileChange { path, from: None, score: 0, old, new, binary: false });
  }
  changes.sort_by(|a, b| a.path.cmp(&b.path));
  Ok(changes)
}

/// The file a commit moved to `path`, where its parent has none there: its name and content in
/// the parent. As `git blame` asks (`find_rename`), the moves from the parent to the commit are
/// paired as a diff pairs them, with `path` the one added file looked for, so that any file the
/// commit removed may be the one, whatever else it added.
fn moved_to(repo: &mut Repo, parent: &Id, commit: &Id, path: &[u8]) -> Res<Option<(Vec<u8>, Id)>> {
  let (Some(from), to) = (root_of(&mut repo.store, parent)?, root_of(&mut repo.store, commit)?) else { return Ok(None) };
  let changes = unpaired(repo, Some(from), to, None)?;
  let Some((dest, new)) = changes.iter().find(|c| c.path == path && c.old.is_none()).and_then(|c| Some((c, c.new.as_ref()?))) else {
    return Ok(None);
  };
  let removed: Vec<(&FileChange, &Side)> = changes.iter().filter(|c| c.new.is_none()).filter_map(|c| Some((c, c.old.as_ref()?))).collect();
  if removed.is_empty() {
    return Ok(None);
  }
  // As a diff reads them, the attributes of each side's path.
  let marked = crate::drivers::not_diffed(
    &repo.ws.root,
    &repo.store.dir,
    removed.iter().map(|(change, _)| change.path.as_slice()).chain([dest.path.as_slice()]),
  );
  fn moved<'a>(change: &'a FileChange, side: &'a Side, marked: &std::collections::HashSet<Vec<u8>>) -> Moved<'a> {
    let binary = side.mode != MODE_LINK && marked.contains(&change.path);
    Moved { path: &change.path, mode: side.mode, content: side.oid.as_bytes(), bytes: &side.bytes, binary }
  }
  let gone: Vec<Moved> = removed.iter().map(|(change, side)| moved(change, side, &marked)).collect();
  let Some(&(i, _, _)) = rename_pairs(&gone, &[moved(dest, new, &marked)]).first() else { return Ok(None) };
  let old = removed[i].0.path.clone();
  let Some(entry) = lookup(&mut repo.store, from, &old)? else { return Ok(None) };
  Ok(Some((old, entry.id)))
}

/// The index against the last commit (`cached`), or the working tree against the index; kept to
/// the paths at or below `within` where it is given, and then looking at nothing but them.
fn on_disk(repo: &mut Repo, cached: bool, within: Option<&[Vec<u8>]>) -> Res<Vec<FileChange>> {
  let mut changes = Vec::new();
  // What is staged is in the index and needs no look at the files; what is not is among the files
  // Git tracks, or, given paths, among the files at them.
  let states = match within {
    _ if cached => repo.states_at(false, &[])?,
    Some(within) => repo.states_at(false, &names_of(within))?,
    None => repo.states_of_tracked()?,
  };
  for (path, state) in states {
    if within.is_some_and(|within| !is_within(&path, within)) {
      continue;
    }
    let (old, new) = if cached {
      if state.staged().is_none() {
        continue;
      }
      (state.head.map(|e| side_of(repo, e)).transpose()?, state.index.map(|e| side_of(repo, e)).transpose()?)
    } else {
      if state.unstaged().is_none() {
        continue;
      }
      let disk = state.disk.clone().map(|(mode, bytes)| Side { mode, oid: hex(&git_hash("blob", &bytes)), bytes, on_disk: true });
      (state.index.map(|e| side_of(repo, e)).transpose()?, disk)
    };
    changes.push(FileChange { path, from: None, score: 0, old, new, binary: false });
  }
  if !cached {
    warn_of_line_endings(repo, changes.iter().filter(|c| c.new.as_ref().is_some_and(|s| s.mode != MODE_LINK)).map(|c| c.path.as_slice()));
  }
  let changes = attributed(repo, changes);
  Ok(if cached { pair_renames(changes) } else { changes })
}

/// The changes as a patch, in Git's layout.
fn say(text: &mut Vec<u8>, line: &[u8]) {
  text.extend_from_slice(line);
  text.push(b'\n');
}

fn patch(changes: &[FileChange]) -> Vec<u8> {
  let mut text = Vec::new();
  for change in changes {
    // A change of kind is shown as Git shows it: the old thing removed, the new one added.
    if let (Some(old), Some(new), None) = (&change.old, &change.new, &change.from)
      && kind(old.mode) != kind(new.mode)
    {
      let half = |old: Option<&Side>, new: Option<&Side>| FileChange {
        path: change.path.clone(),
        from: None,
        score: 0,
        old: old.cloned(),
        new: new.cloned(),
        binary: change.binary && old.or(new).is_some_and(|side| side.mode != MODE_LINK),
      };
      text.extend(patch(&[half(Some(old), None), half(None, Some(new))]));
      continue;
    }
    let name = |prefix: &str, path: &[u8]| quoted(&[prefix.as_bytes(), path].concat(), false);
    let (old_prefix, new_prefix) = if NO_PREFIX.load(std::sync::atomic::Ordering::Relaxed) { ("", "") } else { ("a/", "b/") };
    let (a, b) = (name(old_prefix, change.from.as_ref().unwrap_or(&change.path)), name(new_prefix, &change.path));
    say(&mut text, &[b"diff --git ".as_slice(), &a, b" ", &b].concat());
    let none = "0000000";
    match (&change.old, &change.new) {
      (Some(old), Some(new)) => {
        // A change of mode is said first, a rename after it.
        if old.mode != new.mode {
          say(&mut text, format!("old mode {:06o}", old.mode).as_bytes());
          say(&mut text, format!("new mode {:06o}", new.mode).as_bytes());
        }
        if let Some(from) = &change.from {
          say(&mut text, format!("similarity index {}%", change.score * 100 / textdiff::SAME).as_bytes());
          say(&mut text, &[b"rename from ".as_slice(), &quoted(from, false)].concat());
          say(&mut text, &[b"rename to ".as_slice(), &quoted(&change.path, false)].concat());
        }
        if old.oid == new.oid && old.mode == new.mode {
          continue;
        }
        if old.mode != new.mode {
          if old.oid == new.oid {
            continue;
          }
          say(&mut text, format!("index {}..{}", &old.oid[..abbrev()], &new.oid[..abbrev()]).as_bytes());
        } else {
          say(&mut text, format!("index {}..{} {:06o}", &old.oid[..abbrev()], &new.oid[..abbrev()], new.mode).as_bytes());
        }
      }
      (None, Some(new)) => {
        say(&mut text, format!("new file mode {:06o}", new.mode).as_bytes());
        say(&mut text, format!("index {none}..{}", &new.oid[..abbrev()]).as_bytes());
      }
      (Some(old), None) => {
        say(&mut text, format!("deleted file mode {:06o}", old.mode).as_bytes());
        say(&mut text, format!("index {}..{none}", &old.oid[..abbrev()]).as_bytes());
      }
      (None, None) => continue,
    }
    let empty = Vec::new();
    let (before, after) = (change.old.as_ref().map_or(&empty, |s| &*s.bytes), change.new.as_ref().map_or(&empty, |s| &*s.bytes));
    if before == after {
      continue;
    }
    let (left, right) = (
      if change.old.is_some() { a.clone() } else { b"/dev/null".to_vec() },
      if change.new.is_some() { b.clone() } else { b"/dev/null".to_vec() },
    );
    if change.binary || textdiff::binary(before) || textdiff::binary(after) {
      say(&mut text, &[b"Binary files ".as_slice(), &left, b" and ", &right, b" differ"].concat());
      continue;
    }
    // A name with a space in it is followed by a tab, so that the name's end can be told.
    let ended = |name: &[u8]| if name.contains(&b' ') && name != b"/dev/null" { [name, b"\t"].concat() } else { name.to_vec() };
    say(&mut text, &[b"--- ".as_slice(), &ended(&left)].concat());
    say(&mut text, &[b"+++ ".as_slice(), &ended(&right)].concat());
    let (context, between) = (CONTEXT.load(std::sync::atomic::Ordering::Relaxed), INTER_HUNK.load(std::sync::atomic::Ordering::Relaxed));
    let hunks = textdiff::hunks_with(before, after, context, between);
    if BLANK_EMPTY.load(std::sync::atomic::Ordering::Relaxed) {
      // A line of hunks that is a space alone is an empty line of context (thirty-first round).
      for line in hunks.split_inclusive(|b| *b == b'\n') {
        text.extend_from_slice(if line == b" \n" { b"\n" } else { line });
      }
    } else {
      text.extend_from_slice(&hunks);
    }
  }
  text
}

/// A rename as Git writes it where space matters: what the two paths share, once, around what
/// differs. The shared start ends in a slash and the shared end begins with one, and the two may
/// share a slash between them, so that a directory taken out or put in leaves one side of the
/// braces empty (`d1/{s => }/b`). A name Git quotes is written whole, each side quoted for itself.
fn rename_name(from: &[u8], to: &[u8]) -> String {
  let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
  let (quoted_from, quoted_to) = (quoted(from, false), quoted(to, false));
  if quoted_from != from || quoted_to != to {
    return format!("{} => {}", text(&quoted_from), text(&quoted_to));
  }
  let mut prefix = 0;
  for (i, (a, b)) in from.iter().zip(to).enumerate() {
    if a != b {
      break;
    }
    if *a == b'/' {
      prefix = i + 1;
    }
  }
  // The end may begin with the slash the start ends with, and no further back.
  let least = prefix.saturating_sub(1);
  let mut suffix = 0;
  for (i, (a, b)) in from.iter().rev().zip(to.iter().rev()).enumerate() {
    if a != b || i >= from.len() - least || i >= to.len() - least {
      break;
    }
    if *a == b'/' {
      suffix = i + 1;
    }
  }
  let (a, b) = (&from[prefix..(from.len() - suffix).max(prefix)], &to[prefix..(to.len() - suffix).max(prefix)]);
  if prefix + suffix == 0 {
    format!("{} => {}", text(a), text(b))
  } else {
    format!("{}{{{} => {}}}{}", text(&from[..prefix]), text(a), text(b), text(&from[from.len() - suffix..]))
  }
}

impl FileChange {
  fn shown(&self) -> String {
    match &self.from {
      Some(from) => rename_name(from, &self.path),
      None => String::from_utf8_lossy(&quoted(&self.path, false)).into_owned(),
    }
  }

  /// `(lines added, lines removed)`, or `None` for content Git counts in bytes.
  fn lines(&self) -> Option<(usize, usize)> {
    let empty = Vec::new();
    let (before, after) = (self.old.as_ref().map_or(&empty, |s| &*s.bytes), self.new.as_ref().map_or(&empty, |s| &*s.bytes));
    if self.binary || textdiff::binary(before) || textdiff::binary(after) {
      return None;
    }
    let (removed, added) = textdiff::counts(before, after);
    Some((added, removed))
  }
}

/// ` 3 files changed, 5 insertions(+), 2 deletions(-)`.
fn summary(changes: &[FileChange]) -> String {
  let (added, removed) = changes.iter().filter_map(FileChange::lines).fold((0, 0), |(a, r), (x, y)| (a + x, r + y));
  let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
  let mut text = format!(" {} changed", plural(changes.len(), "file"));
  // Both are named when there is nothing of either; otherwise only what there is.
  if added > 0 || removed == 0 {
    text.push_str(&format!(", {}(+)", plural(added, "insertion")));
  }
  if removed > 0 || added == 0 {
    text.push_str(&format!(", {}(-)", plural(removed, "deletion")));
  }
  text.push('\n');
  text
}

/// What happened to files as files: created, deleted, renamed, mode changed.
fn file_notes(changes: &[FileChange]) -> String {
  let mut text = String::new();
  for change in changes {
    let name = String::from_utf8_lossy(&quoted(&change.path, false)).into_owned();
    match (&change.old, &change.new, &change.from) {
      (None, Some(new), _) => text.push_str(&format!(" create mode {:06o} {name}\n", new.mode)),
      (Some(old), None, _) => text.push_str(&format!(" delete mode {:06o} {name}\n", old.mode)),
      (Some(old), Some(new), Some(_)) => {
        text.push_str(&format!(" rename {} ({}%)\n", change.shown(), change.score * 100 / textdiff::SAME));
        if old.mode != new.mode {
          text.push_str(&format!(" mode change {:06o} => {:06o}\n", old.mode, new.mode));
        }
      }
      (Some(old), Some(new), None) if old.mode != new.mode => {
        text.push_str(&format!(" mode change {:06o} => {:06o} {name}\n", old.mode, new.mode))
      }
      _ => {}
    }
  }
  text
}

/// One line per file with a bar for its added and removed lines, as `--stat` draws it, then the summary.
fn diffstat(changes: &[FileChange]) -> String {
  if changes.is_empty() {
    return String::new();
  }
  let rows: Vec<(String, Option<(usize, usize)>)> = changes.iter().map(|c| (c.shown(), c.lines())).collect();
  let most = rows.iter().filter_map(|(_, l)| l.map(|(a, r)| a + r)).max().unwrap_or(0);
  let digits = most.to_string().len().max(if rows.iter().any(|(_, l)| l.is_none()) { 3 } else { 1 });
  // As wide as `COLUMNS` says the terminal is, as Git takes it, and 80 where it says nothing; never
  // narrower than Git lets it be (twenty-second round: `COLUMNS` was not read).
  let columns = std::env::var("COLUMNS").ok().and_then(|c| c.parse::<usize>().ok()).filter(|c| *c > 0).unwrap_or(80);
  let width = columns.max(16 + 6 + digits);
  // Names are measured in the columns Git gives them, a mark that combines none and a wide
  // character two (thirtieth round: nv counted characters, which `core.quotePath` false shows).
  let mut name_width = rows.iter().map(|(n, _)| crate::width::of(n)).max().unwrap_or(0);
  // What a binary change says in place of its bar, "Bin X -> Y bytes": the bar is at least as wide
  // as all of it past "Bin ", as Git has it (twenty-fifth round: a long name kept the room).
  let bin_width = changes
    .iter()
    .zip(&rows)
    .filter(|(_, (_, lines))| lines.is_none())
    .map(|(change, _)| {
      let (old, new) = binary_sizes(change).unwrap_or((0, 0));
      14 + old.to_string().len() + new.to_string().len()
    })
    .max()
    .unwrap_or(0);
  // The bar is as long as the largest change, unless that does not fit the line.
  let mut bar_width = if most + 4 > bin_width { most } else { bin_width - 4 };
  if name_width + digits + 6 + bar_width > width {
    bar_width = bar_width.min((width * 3 / 8).saturating_sub(digits + 6).max(6));
    if name_width > width - digits - 6 - bar_width {
      name_width = width - digits - 6 - bar_width;
    } else {
      bar_width = width - digits - 6 - name_width;
    }
  }
  // Git's rule, to the letter: a non-zero count never scales to nothing, the total is scaled, and
  // the smaller of the two shares is scaled while the larger takes what is left.
  let scaling = bar_width <= most && most > 0;
  let scaled = |n: usize| if n == 0 { 0 } else { 1 + n * (bar_width - 1) / most };
  let mut text = String::new();
  for (index, (name, lines)) in rows.iter().enumerate() {
    // A name too long for its column loses its start.
    let (prefix, shown, room) = if crate::width::of(name) > name_width {
      let room = name_width.saturating_sub(3);
      let keep = crate::width::last(name, room);
      ("...", keep.find('/').map_or(keep, |slash| &keep[slash..]), room)
    } else {
      ("", name.as_str(), name_width)
    };
    // Padded to the column by the columns the name takes of it.
    let name = format!("{prefix}{shown}{:1$}", "", room.saturating_sub(crate::width::of(shown)));
    match lines {
      Some((added, removed)) => {
        let (mut plus, mut minus) = (*added, *removed);
        if scaling {
          let mut total = scaled(plus + minus);
          if total < 2 && plus > 0 && minus > 0 {
            total = 2;
          }
          if plus < minus {
            plus = scaled(plus);
            minus = total - plus;
          } else {
            minus = scaled(minus);
            plus = total - minus;
          }
        }
        let bar = format!("{}{}", "+".repeat(plus), "-".repeat(minus));
        text.push_str(format!(" {name} | {:>digits$} {bar}", added + removed).trim_end());
        text.push('\n');
      }
      None => match binary_sizes(&changes[index]) {
        None => text.push_str(&format!(" {name} | {:>digits$}\n", "Bin")),
        Some((old, new)) => text.push_str(&format!(" {name} | {:>digits$} {old} -> {new} bytes\n", "Bin")),
      },
    }
  }
  text.push_str(&summary(changes));
  text
}

/// The sizes a stat gives a binary change, before and after; none where it says only `Bin`.
fn binary_sizes(change: &FileChange) -> Option<(usize, usize)> {
  let size = |side: &Option<Side>| side.as_ref().map_or(0, |s| s.bytes.len());
  // Bytes that are as they were (a mode changed, a file moved) are not counted; but Git knows that
  // only of ids it has, and a file of the working tree has none (twentieth round). Nor are none on
  // either side: an empty file said to be binary is `Bin` (twenty-fourth round).
  if change.old.as_ref().zip(change.new.as_ref()).is_some_and(|(old, new)| old.oid == new.oid && !new.on_disk)
    || (size(&change.old) == 0 && size(&change.new) == 0)
  {
    return None;
  }
  Some((size(&change.old), size(&change.new)))
}

fn names(changes: &[FileChange], with_status: bool) -> Vec<u8> {
  let mut text = Vec::new();
  for change in changes {
    if with_status {
      text.extend_from_slice(change.letter().as_bytes());
      text.push(b'\t');
      if let Some(from) = &change.from {
        text.extend_from_slice(&quoted(from, false));
        text.push(b'\t');
      }
    }
    text.extend_from_slice(&quoted(&change.path, false));
    text.push(b'\n');
  }
  text
}

fn rendered(args: &[&str], changes: &[FileChange]) -> Res<Vec<u8>> {
  let chosen: Vec<&str> = ["--name-status", "--name-only", "--stat"].into_iter().filter(|o| has(args, o)).collect();
  Ok(match chosen[..] {
    [] => patch(changes),
    // Names, where a stat was asked for too: Git lists them, and no stat (twenty-second round).
    ["--name-status"] | ["--name-status", "--stat"] => names(changes, true),
    ["--name-only"] | ["--name-only", "--stat"] => names(changes, false),
    ["--stat"] => diffstat(changes).into_bytes(),
    ["--name-status", "--name-only", ..] => {
      return fatal(128, "fatal: options '--name-only', '--name-status', '--check', and '-s' cannot be used together");
    }
    _ => return unsupported(format_args!("diff {} {}` (two ways of listing at once)", chosen[0], chosen[1])),
  })
}

/// Paths from the top of the tree, each a file or a directory.
type Paths = Vec<Vec<u8>>;

/// A commit's tree (`rev`) against the files as Git tracks them: what the index has, and where
/// the file on disk is not that, the file (`cached`: the index alone). A file the index does not
/// have is not among them, whatever is on disk. Only what differs from the last commit, and what
/// differs between it and `rev`, is looked at; kept to `within` where it is given.
fn against_files(repo: &mut Repo, rev: Option<Id>, cached: bool, within: Option<&[Vec<u8>]>) -> Res<Vec<FileChange>> {
  let head = match repo.ws.head {
    Some(head) => root_of(&mut repo.store, &head)?,
    None => None,
  };
  let states = match within {
    _ if cached => repo.states_at(false, &[])?,
    Some(within) => repo.states_at(false, &names_of(within))?,
    None => repo.states_of_tracked()?,
  };
  let mut paths: std::collections::BTreeSet<Vec<u8>> = diff(&mut repo.store, rev, head)?.into_iter().map(|(path, _)| path).collect();
  paths.extend(states.keys().cloned());
  let mut changes = Vec::new();
  for path in paths {
    if within.is_some_and(|within| !is_within(&path, within)) {
      continue;
    }
    let file = |store: &mut Store, root: Option<Id>| -> Res<Option<Entry>> {
      Ok(match root {
        Some(root) => lookup(store, root, &path)?.filter(|e| !e.is_dir()),
        None => None,
      })
    };
    let old = file(&mut repo.store, rev)?.map(|e| side_of(repo, e)).transpose()?;
    let new = match states.get(&path) {
      Some(state) if cached || state.index.is_none() || state.disk_is_index => state.index.map(|e| side_of(repo, e)).transpose()?,
      Some(state) => state.disk.clone().map(|(mode, bytes)| Side { mode, oid: hex(&git_hash("blob", &bytes)), bytes, on_disk: true }),
      // Not among what differs from the last commit: as it has it.
      None => file(&mut repo.store, head)?.map(|e| side_of(repo, e)).transpose()?,
    };
    let same = match (&old, &new) {
      (Some(a), Some(b)) => a.oid == b.oid && a.mode == b.mode,
      (None, None) => true,
      _ => false,
    };
    if !same {
      changes.push(FileChange { path, from: None, score: 0, old, new, binary: false });
    }
  }
  Ok(pair_renames(attributed(repo, changes)))
}

/// Whether `path` is one of `within` or below one (the empty path is everything).
fn is_within(path: &[u8], within: &[Vec<u8>]) -> bool {
  within.iter().any(|at| match at.strip_suffix(b"/") {
    // Written as a directory: only what is below it, never a file of its name.
    Some(_) => path.starts_with(at),
    None => at.is_empty() || path == at.as_slice() || (path.starts_with(at) && path.get(at.len()) == Some(&b'/')),
  })
}

/// A path as `is_within` takes it: the slash it was written with at its end kept, so that it
/// names a directory and nothing else, as Git reads `d/` (twenty-eighth round: `log -- d/` listed
/// the commits of a file named `d`).
fn written_as(path: Vec<u8>, arg: &str) -> Vec<u8> {
  if path.is_empty() || !names_a_directory(arg) { path } else { [path, b"/".to_vec()].concat() }
}

/// Whether a path as given names a directory and nothing else: written with a slash at its end,
/// or ending in `.` or `..`, which Git makes a directory's (forty-third round: `diff HEAD -- .` in
/// a directory that replaced a file `f` showed the file's removal, where Git's `f/` matches none).
fn names_a_directory(arg: &str) -> bool {
  arg.ends_with('/') || matches!(arg.rsplit('/').next(), Some("." | ".."))
}

/// The names of paths, for a look at the files: `d/` is the directory `d`.
fn names_of(within: &[Vec<u8>]) -> Vec<Vec<u8>> {
  within.iter().map(|at| at.strip_suffix(b"/").unwrap_or(at).to_vec()).collect()
}

/// What comes before `--` (the revisions) and, where there is one, the paths after it, from the
/// top of the tree. A path is a name, of a file or a directory: Git's patterns and its magic
/// (`*.txt`, `:(exclude)...`) are not spoken.
/// `log.follow` has Git follow one file given alone across its renames, as `--follow` does,
/// which nv does not speak (thirtieth round: it was passed over).
fn follows_unspoken(repo: &Repo, command: &str, within: Option<&[Vec<u8>]>) -> Res<()> {
  let follows = || crate::git::config_value(&repo.ws.root, "log", "follow").and_then(|v| crate::git::config_bool(&v)) == Some(true);
  if within.is_some_and(|paths| paths.len() == 1) && follows() {
    return unsupported(format_args!("{command}` of one file with log.follow set (following it across renames)"));
  }
  Ok(())
}

/// Of a revision not found, Git's own words when it is a path that the commit does not have.
fn path_not_there(failed: &Fail) -> bool {
  failed.code == 128 && failed.message.starts_with("fatal: path '")
}

fn revisions_and_paths<'a>(repo: &Repo, command: &str, args: &[&'a str]) -> Res<(Vec<&'a str>, Option<Paths>)> {
  let Some(at) = args.iter().position(|a| *a == "--") else { return Ok((positional(command, args), None)) };
  let mut paths = Vec::new();
  for path in &args[at + 1..] {
    if path.starts_with(':') || path.contains(['*', '?', '[']) {
      return unsupported(format_args!("{command} -- {path}` (a pattern: paths here are names of files and directories"));
    }
    paths.push(written_as(repo.inside(path)?, path));
  }
  // `--` with nothing after it keeps to no paths: it says only that what came before is a revision.
  Ok((positional(command, &args[..at]), Some(paths).filter(|paths| !paths.is_empty())))
}

/// Names given with no `--`, as Git takes them: those that are revisions first, then those that
/// are files, each a path; a name that is both, or neither, is Git's error.
fn revisions_then_paths<'a>(repo: &mut Repo, names: Vec<&'a str>) -> Res<(Vec<&'a str>, Option<Paths>)> {
  let ambiguous = |name: &str, why: &str| -> Res<(Vec<&'a str>, Option<Paths>)> {
    fatal(
      128,
      format!(
        "fatal: ambiguous argument '{name}': {why}\nUse '--' to separate paths from revisions, like this:\n'git <command> [<revision>...] -- [<file>...]'"
      ),
    )
  };
  let mut revisions = Vec::new();
  let mut paths: Paths = Vec::new();
  for name in names {
    let file = repo.names_on_disk(name);
    // A revision nv does not speak is refused, not taken for a path that is not there.
    if !file
      && !is_empty_tree(name)
      && let Err(refusal) = repo.resolve(name)
      && refusal.code == UNSUPPORTED
    {
      return Err(refusal);
    }
    if paths.is_empty() && (repo.resolve(name).is_ok() || is_empty_tree(name)) {
      if file {
        return ambiguous(name, "both revision and filename");
      }
      revisions.push(name);
    } else if file {
      paths.push(written_as(repo.rooted(name), name));
    } else if looks_like_pathspec(name) {
      // Git takes a name that looks like a pattern for a path, with no `--`: a pattern, which is not
      // spoken, rather than Git's error for a name that is nothing (twenty-second round).
      return unsupported(format_args!("{name}` (a pattern: paths here are names of files and directories"));
    } else {
      // A path of a revision that is not there is said as such: Git looks again at a name that is
      // neither, to say what is wrong with it (thirty-second round: an ambiguous argument).
      if let Err(said) = repo.resolve_any(name)
        && path_not_there(&said)
      {
        return Err(said);
      }
      return ambiguous(name, "unknown revision or path not in the working tree.");
    }
  }
  Ok((revisions, (!paths.is_empty()).then_some(paths)))
}

fn diff_command(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let cached = has(args, "--cached") || has(args, "--staged");
  let root = |repo: &mut Repo, spec: &str| -> Res<Option<Id>> {
    if is_empty_tree(spec) {
      return Ok(None);
    }
    // Before `--`, a name is a revision or Git's "bad revision".
    let id = repo.resolve(spec).map_err(|f| if has(args, "--") { bad_revision(spec, f) } else { f })?;
    Ok(root_of(&mut repo.store, &id)?)
  };
  let (revisions, within) = revisions_and_paths(&repo, "diff", args)?;
  let (revisions, within) = match within {
    Some(within) => (revisions, Some(within)),
    None if has(args, "--") => (revisions, None),
    None => revisions_then_paths(&mut repo, revisions)?,
  };
  let within = within.as_deref();
  // `--diff-filter=<letters>`: only the changes of those kinds. `U`, the files a merge left
  // unmerged, or a sync left with both versions, is a list of names, not of changes.
  let filter = args.iter().find_map(|a| a.strip_prefix("--diff-filter="));
  if let Some(letters) = filter {
    if letters.is_empty() || !letters.bytes().all(|b| b"ACDMRTU".contains(&b)) {
      return unsupported(format_args!("diff --diff-filter={letters}` (only the upper-case letters ACDMRTU are spoken)"));
    }
    if letters.contains('U') {
      if letters != "U" || !(has(args, "--name-only") || has(args, "--name-status")) {
        return unsupported("diff --diff-filter=U` but alone and with --name-only or --name-status");
      }
      let mut unmerged: Vec<Vec<u8>> = repo.unmerged().into_iter().collect();
      unmerged.extend(workspace::unsettled(&repo.ws).into_iter().map(String::into_bytes));
      unmerged.sort();
      unmerged.dedup();
      for path in unmerged.iter().filter(|p| within.is_none_or(|w| is_within(p, w))) {
        let shown = quoted(path, false);
        out(&[if has(args, "--name-status") { b"U\t".as_slice() } else { b"" }, &shown, b"\n"].concat());
      }
      return Ok(0);
    }
  }
  let changes = match revisions[..] {
    [a, b] if !cached => {
      for named in [a, b] {
        if within.is_none() && repo.names_on_disk(named) {
          return unsupported(format_args!("diff {named}` (a name that is a revision and a file)"));
        }
      }
      let (from, to) = (root(&mut repo, a)?, root(&mut repo, b)?);
      between_within(&mut repo, from, to, within)?
    }
    // With conflicts in the tree Git shows both sides against the result, which is not spoken.
    [] | [_] if !repo.unmerged().is_empty() => return unsupported("diff` while a merge has conflicts"),
    // One revision: that commit against the files, or with `--cached` against the index.
    [a] => {
      if within.is_none() && repo.names_on_disk(a) {
        return unsupported(format_args!("diff {a}` (a name that is a revision or a file)"));
      }
      let rev = root(&mut repo, a)?;
      against_files(&mut repo, rev, cached, within)?
    }
    [] => on_disk(&mut repo, cached, within)?,
    _ => return unsupported("diff` with this combination of revisions and paths"),
  };
  // Against the files, Git's `diff` refreshes its index and writes it only where it found a file
  // whose times its index had and that is as it has it all the same (`skip_stat_unmatch`); a file
  // its index merely does not believe yet is read, and left so (thirty-first round: nv noted it
  // anew, and a rule changed afterwards left it as staged where Git found it modified).
  if revisions.len() <= 1 && !cached && repo.stale.get() {
    repo.index_written(true)?;
  }
  let changes: Vec<FileChange> = match filter {
    Some(letters) => changes.into_iter().filter(|c| c.letter().chars().next().is_some_and(|l| letters.contains(l))).collect(),
    None => changes,
  };
  out(&rendered(args, &changes)?);
  Ok(0)
}

fn show(mut repo: Repo, all: &[&str]) -> Res<i32> {
  // Options before `--`, and before anything is looked up: Git refuses a format or a listing it
  // does not take whatever it is to show (twenty-eighth round: a commit the paths prune, or a
  // tag, was shown under one).
  let args = before_dashes(all);
  format_spoken(&repo.ws.root, args)?;
  read_mailmap(&repo.ws.root, "show")?;
  // With no `--`, a name that is no revision but a file is a path (twentieth round: `show a`).
  // Otherwise a name is taken for a revision, so that what is wrong with it is said as it is.
  let names = positional("show", all);
  // A name that looks like a pattern is a path to Git, there or not (twenty-fifth round).
  let a_file = |repo: &mut Repo, name: &str| (repo.names_on_disk(name) || looks_like_pathspec(name)) && repo.resolve_any(name).is_err();
  // A name that is nothing beside commits is Git's error for it, as `log` says it (twenty-eighth
  // round: `show HEAD d/`, `d` a file, was refused as two things to show).
  let nothing = |repo: &mut Repo, name: &str| !repo.names_on_disk(name) && !looks_like_pathspec(name) && repo.resolve_any(name).is_err();
  let unknown_among_commits = names.len() > 1
    && names.iter().any(|name| nothing(&mut repo, name))
    && names.iter().all(|name| repo.resolve(name).is_ok() || nothing(&mut repo, name));
  let (revisions, within) = match !has(all, "--") && (unknown_among_commits || names.iter().any(|name| a_file(&mut repo, name))) {
    true => revisions_then_paths(&mut repo, names)?,
    false => revisions_and_paths(&repo, "show", all)?,
  };
  follows_unspoken(&repo, "show", within.as_deref())?;
  let spec = match revisions[..] {
    [] => "HEAD",
    [spec] => spec,
    _ => return unsupported("show` of more than one thing"),
  };
  // Named with no `--`, a revision must not be a file's name too (thirteenth round).
  if !has(all, "--") && !revisions.is_empty() && repo.names_on_disk(spec) && repo.resolve_any(spec).is_ok() {
    return both_revision_and_file(spec);
  }
  if within.is_some() && (spec.contains(':') || spec.ends_with("^{tree}")) {
    return unsupported("show` of a file or directory, kept to paths");
  }
  if is_empty_tree(spec) {
    println!("tree {spec}\n");
    return Ok(0);
  }
  // `<rev>:<path>` is the file as that commit has it.
  if spec.contains(':') {
    let id = repo.resolve_any(spec)?;
    return match repo.store.kind_of(&id)? {
      Some(Kind::Blob) => {
        out(&repo.store.get(&id)?.ok_or_else(|| "a file is missing from the store".to_string())?);
        Ok(0)
      }
      _ => unsupported("show` of a directory"),
    };
  }
  if spec.ends_with("^{tree}") {
    return unsupported("show` of a directory");
  }
  let named = repo.resolve_any(spec).map_err(|f| if has(all, "--") { bad_revision(spec, f) } else { f })?;
  // A file named by its id is shown as it is; a directory is not something nv shows (third
  // pass: both were read as a commit, and found "cut short").
  match repo.store.kind_of(&named)? {
    Some(Kind::Blob) if within.is_none() => {
      out(&repo.store.get(&named)?.ok_or_else(|| "a file is missing from the store".to_string())?);
      return Ok(0);
    }
    Some(Kind::Blob) => return unsupported("show` of a file, kept to paths"),
    Some(Kind::Tree) => return unsupported("show` of a directory"),
    _ => {}
  }
  let tag = repo.store.kind_of(&named)? == Some(Kind::Tag);
  if within.is_some() && tag {
    return unsupported("show` of a tag, kept to paths");
  }
  // Kept to paths, a commit that changes none of them is not shown at all, as Git leaves out a
  // commit its paths prune.
  let mut limited = None;
  if let Some(within) = within.as_deref() {
    let id = crate::git::peel(&mut repo.store, named)?;
    let commit = Commit::load(&mut repo.store, &id)?;
    if commit.parents.len() > 1 {
      return unsupported("show` of a merge, kept to paths");
    }
    let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
    let (from, to) = (root(&mut repo.store, commit.parents.first().copied())?, root(&mut repo.store, Some(id))?);
    let changes = between_within(&mut repo, from, to, Some(within))?;
    if changes.is_empty() {
      return Ok(0);
    }
    limited = Some(changes);
  }
  // What a tag names may be a file, which Git shows after the tag, or a directory, which nv does
  // not show: refused before anything is said (thirty-second round: read as a commit, "cut short").
  let peeled = if tag { Some(crate::git::peel(&mut repo.store, named)?) } else { None };
  let target = match peeled {
    Some(peeled) => repo.store.kind_of(&peeled)?,
    None => None,
  };
  if target == Some(Kind::Tree) {
    return unsupported("show` of a tag of a directory");
  }
  if tag {
    // The tag first, as Git writes one, then the commit it names.
    let bytes = repo.store.get(&named)?.ok_or_else(|| "a tag is missing from the store".to_string())?;
    let text = String::from_utf8_lossy(crate::git::tag_parts(&bytes)?.1).into_owned();
    let (headers, message) = text.split_once("\n\n").unwrap_or((&text, ""));
    let field = |name: &str| headers.lines().find_map(|l| l.strip_prefix(name)).unwrap_or("");
    let tagger = who(field("tagger "));
    // With a format of the caller's, Git leaves out the date and the line that sets the commit apart.
    let when = match format_of(args) {
      Some(_) => String::new(),
      None => format!("Date:   {}\n", date(tagger.2, tagger.3)),
    };
    println!("tag {}\nTagger: {} <{}>\n{when}", field("tag "), tagger.0, tagger.1);
    // A tag that says nothing has no line of its own (fourth pass: a blank one was printed).
    if !message.trim_end().is_empty() {
      println!("{}", message.trim_end());
    }
    // A file it names follows as it is, with no line between.
    if let (Some(Kind::Blob), Some(peeled)) = (target, peeled) {
      let file = repo.blob(&peeled)?;
      out(&file);
      return Ok(0);
    }
    // A line between the tag and its commit in Git's own format, and in one given as `format:`,
    // which puts a line between what it shows (twenty-second round: none with `format:`).
    if format_of(args).is_none() || format_separates(args) {
      println!();
    }
  }
  let id = crate::git::peel(&mut repo.store, named)?;
  let commit = Commit::load(&mut repo.store, &id)?;
  let format = format_of(args);
  // A merge whose files differ from every parent (a decision of its own) is shown by Git as a
  // combined diff, which nv does not write: its names are said, and its lines refused before
  // anything is printed (eighteenth round: nothing was shown, as for a merge that decided nothing).
  let names = has(args, "--name-only") || has(args, "--name-status");
  let decided = if commit.parents.len() > 1 { decided_by_merge(&mut repo, &id, &commit.parents)? } else { Vec::new() };
  if !decided.is_empty() && !names && !has(args, "--stat") {
    return unsupported("show` of a merge whose files differ from each of its parents (Git shows a combined diff)");
  }
  out(described(&mut repo, &id, format)?.as_bytes());
  // A format that separates (`format:`) ends its line only where something follows: a commit
  // that changed nothing is shown without a newline at its end (twelfth round).
  let ends_later = format.is_some_and(|format| !format.is_empty()) && format_separates(args) && commit.parents.len() <= 1;
  if format.is_some_and(|format| !format.is_empty()) && !ends_later {
    println!();
  }
  // A merge that needed no decisions has nothing of its own to show: an empty line stands for it.
  // Its stat is what it brought, against its first parent, as Git counts it.
  if commit.parents.len() > 1 && names && !decided.is_empty() {
    if format.is_none_or(|format| !format.is_empty() && !format_separates(args)) {
      println!();
    }
    let mut text = Vec::new();
    for (path, letters) in &decided {
      if has(args, "--name-status") {
        text.extend_from_slice(letters.as_bytes());
        text.push(b'\t');
      }
      text.extend_from_slice(&quoted(path, false));
      text.push(b'\n');
    }
    out(&text);
    return Ok(0);
  }
  if commit.parents.len() > 1 {
    println!();
    if has(args, "--stat") && !has(args, "--name-only") && !has(args, "--name-status") {
      let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
      let (from, to) = (root(&mut repo.store, commit.parents.first().copied())?, root(&mut repo.store, Some(id))?);
      let changes = between(&mut repo, from, to)?;
      out(diffstat(&changes).as_bytes());
    }
    return Ok(0);
  }
  // Before the diff: an empty line, unless the format was empty or was given as one that separates.
  let spaced = match format {
    None => true,
    Some(format) => !format.is_empty() && !format_separates(args),
  };
  let changes = match limited {
    Some(changes) => changes,
    None => {
      let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
      let (from, to) = (root(&mut repo.store, commit.parents.first().copied())?, root(&mut repo.store, Some(id))?);
      between(&mut repo, from, to)?
    }
  };
  if !changes.is_empty() {
    if ends_later {
      println!();
    }
    if spaced {
      println!();
    }
    out(&rendered(args, &changes)?);
  }
  Ok(0)
}

/// The files a merge has as none of its parents has them, each with how it differs from each
/// parent in turn (`M`, `A`, `D`), as Git's combined diff names them.
fn decided_by_merge(repo: &mut Repo, id: &Id, parents: &[Id]) -> Res<Vec<(Vec<u8>, String)>> {
  let to = root_of(&mut repo.store, id)?;
  let mut decided: Option<std::collections::BTreeMap<Vec<u8>, String>> = None;
  for parent in parents {
    let from = root_of(&mut repo.store, parent)?;
    let mut here = std::collections::BTreeMap::new();
    for (path, entry) in diff(&mut repo.store, from, to)? {
      let had = match from {
        Some(root) => lookup(&mut repo.store, root, &path)?,
        None => None,
      };
      let letter = match (had, entry) {
        (None, _) => 'A',
        (_, None) => 'D',
        _ => 'M',
      };
      here.insert(path, letter);
    }
    decided = Some(match decided {
      None => here.into_iter().map(|(path, letter)| (path, letter.to_string())).collect(),
      Some(mut so_far) => {
        so_far.retain(|path, _| here.contains_key(path));
        for (path, letters) in so_far.iter_mut() {
          letters.push(here[path]);
        }
        so_far
      }
    });
  }
  Ok(decided.unwrap_or_default().into_iter().collect())
}

/// What `listing` hands each entry to, with its path.
type EachEntry<'a> = dyn FnMut(&mut Repo, &[u8], &Entry) -> Res<()> + 'a;

/// Each entry of a directory in Git's order, and with `recursive` each below it, handed to `each`
/// with its path as it is reached. A directory is read for this and not kept: a listing reads
/// each once, and keeping them all only to free them at the end was a tenth of `ls-tree -r`.
fn listing(repo: &mut Repo, dir: &Id, at: &mut Vec<u8>, recursive: bool, each: &mut EachEntry) -> Res<()> {
  let dir = crate::manifest::load(&mut repo.store, dir)?;
  for (name, entry) in in_git_order(&dir) {
    let len = at.len();
    if len > 0 {
      at.push(b'/');
    }
    at.extend_from_slice(name);
    if entry.is_dir() && recursive {
      listing(repo, &entry.id, at, recursive, each)?;
    } else {
      each(repo, at, &entry)?;
    }
    at.truncate(len);
  }
  Ok(())
}

/// A line of `ls-tree`, put at the end of `lines`: written where it goes, digit by digit. Made
/// by `format!` and copied, a line of a large tree cost five allocations and a third of the
/// command.
fn entry_line(repo: &mut Repo, lines: &mut Vec<u8>, path: &[u8], entry: &Entry) -> Res<()> {
  fn hexed(lines: &mut Vec<u8>, bytes: &[u8]) {
    for &b in bytes {
      lines.extend_from_slice(&[b"0123456789abcdef"[(b >> 4) as usize], b"0123456789abcdef"[(b & 15) as usize]]);
    }
  }
  // Six octal digits: no mode of a tree's entry has more.
  lines.extend((0..6).rev().map(|digit| b'0' + ((entry.mode >> (digit * 3)) & 7) as u8));
  lines.push(b' ');
  lines.extend_from_slice(kind_name(entry).as_bytes());
  lines.push(b' ');
  match entry.mode {
    m if m == crate::manifest::MODE_DIR => {
      let oid = repo.tree_oid(Some(entry.id))?;
      lines.extend_from_slice(oid.as_bytes());
    }
    MODE_GITLINK => hexed(lines, &entry.id[..20]),
    _ => {
      let oid = repo.blob_id(&entry.id)?;
      hexed(lines, &oid);
    }
  }
  lines.push(b'\t');
  if path.iter().all(|&b| printed_bare(b)) {
    lines.extend_from_slice(path);
  } else {
    lines.extend_from_slice(&quoted(path, false));
  }
  lines.push(b'\n');
  Ok(())
}

fn ls_tree(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let (recursive, names) = (has(args, "-r"), has(args, "--name-only"));
  let plain = positional("ls-tree", args);
  let (spec, only) = match plain[..] {
    [spec] => (spec, None),
    [spec, path] => (spec, Some(repo.inside(path)?)),
    _ => return unsupported("ls-tree` without exactly one revision and at most one path"),
  };
  // What is listed is a commit's tree, or the directory `<rev>:<path>` names.
  let by_path = (spec.contains(':') || spec.ends_with("^{tree}")) && !is_empty_tree(spec);
  if !repo.prefix.is_empty() && (by_path || plain.get(1).is_some_and(|path| path.split('/').any(|part| part == ".."))) {
    return unsupported("ls-tree` of a path above where it is run, or of `<rev>:<path>` from below the top");
  }
  // `.` is the directory the command was run in, listed: the same as no path at all.
  let only = only.filter(|_| !plain.get(1).is_some_and(|path| path.trim_end_matches('/') == "."));
  let top = if by_path {
    if repo.gitlink_named(spec).is_some() {
      return fatal(128, "fatal: not a tree object");
    }
    let id = repo.resolve_any(spec).map_err(|f| no_such_object(spec, f))?;
    if repo.store.kind_of(&id)? != Some(Kind::Tree) {
      return fatal(128, "fatal: not a tree object");
    }
    Some(id)
  } else if is_empty_tree(spec) {
    None
  } else {
    let commit = repo.resolve(spec).map_err(|f| no_such_object(spec, f))?;
    root_of(&mut repo.store, &commit)?
  };
  // Run below the top with no path given, Git lists where it was run, with names from there.
  let here = (only.is_none() && !by_path && !repo.prefix.is_empty()).then(|| repo.prefix.clone());
  // Written in pieces of some size: a write for each line of a large tree took as long as reading it.
  let mut lines = Vec::new();
  let line = |repo: &mut Repo, lines: &mut Vec<u8>, path: &[u8], entry: &Entry| -> Res<()> {
    if names {
      lines.extend_from_slice(&quoted(path, false));
      lines.push(b'\n');
    } else {
      entry_line(repo, lines, path, entry)?;
    }
    if lines.len() >= 64 << 10 {
      out(lines);
      lines.clear();
    }
    Ok(())
  };
  // No path given: each line is written as the walk reaches it.
  if only.is_none() {
    if let Some(root) = top {
      let start = match &here {
        Some(dir) => crate::manifest::lookup(&mut repo.store, root, dir)?.filter(Entry::is_dir).map(|entry| entry.id),
        None => Some(root),
      };
      if let Some(start) = start {
        listing(&mut repo, &start, &mut Vec::new(), recursive, &mut |repo, path, entry| line(repo, &mut lines, path, entry))?;
      }
    }
    out(&lines);
    return Ok(0);
  }
  let mut entries: Vec<(Vec<u8>, Entry)> = Vec::new();
  let mut kept = |_: &mut Repo, path: &[u8], entry: &Entry| -> Res<()> {
    entries.push((path.to_vec(), *entry));
    Ok(())
  };
  if let Some(root) = top {
    listing(&mut repo, &root, &mut Vec::new(), recursive, &mut kept)?;
  }
  // A path names itself, and with `-r` or a `/` after it what is below it.
  let below = recursive || plain.get(1).is_some_and(|path| path.ends_with('/'));
  if !recursive
    && below
    && let (Some(root), Some(dir)) = (top, &only)
  {
    entries.clear();
    if let Some(entry) = crate::manifest::lookup(&mut repo.store, root, dir)?.filter(Entry::is_dir) {
      listing(&mut repo, &entry.id, &mut dir.clone(), false, &mut |_, path, entry| {
        entries.push((path.to_vec(), *entry));
        Ok(())
      })?;
    }
  }
  // One path, not listed recursively: the entry at that path, wherever in the tree it is.
  if !below && let (Some(root), Some(path)) = (top, &only) {
    entries.clear();
    if let Some(entry) = crate::manifest::lookup(&mut repo.store, root, path)? {
      entries.push((path.clone(), entry));
    }
  }
  let wanted = |path: &Vec<u8>| match &only {
    None => true,
    Some(only) => path == only || (below && path.len() > only.len() && path.starts_with(only) && path[only.len()] == b'/'),
  };
  for (path, entry) in entries.iter().filter(|(p, _)| wanted(p)) {
    // A path that was asked for by name is told from where the command was run, as Git tells it.
    let path = if !by_path { repo.shown(path) } else { path.clone() };
    line(&mut repo, &mut lines, &path, entry)?;
  }
  out(&lines);
  Ok(0)
}

fn cat_file(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let [mode @ ("-t" | "-p" | "-e"), spec] = args else { return unsupported(format_args!("cat-file {}", args.join(" "))) };
  // Asked only whether it is there, a well-formed id that names nothing is quietly not there.
  let missing = || match *mode {
    "-e" if spec.len() == 40 && spec.bytes().all(|b| b.is_ascii_hexdigit()) => Fail { code: 1, message: String::new() },
    _ => Fail { code: 128, message: format!("fatal: Not a valid object name {spec}") },
  };
  let empty = match spec.strip_suffix("^{tree}") {
    Some(commit) => {
      let commit = repo.resolve(commit)?;
      root_of(&mut repo.store, &commit)?.is_none()
    }
    None => spec.eq_ignore_ascii_case(EMPTY_TREE),
  };
  if empty {
    if *mode == "-t" {
      println!("tree");
    }
    return Ok(0);
  }
  // A commit by name, a tree as `<commit>^{tree}`, or any object by its full Git id.
  let id = if let Some(commit) = spec.strip_suffix("^{tree}") {
    let commit = repo.resolve(commit)?;
    root_of(&mut repo.store, &commit)?.ok_or_else(missing)?
  } else {
    match repo.resolve_any(spec) {
      Ok(named) => named,
      // What nv does not look for is refused here as everywhere (second pass).
      Err(refusal) if refusal.code == UNSUPPORTED => return Err(refusal),
      // Another repository's commit, which Git names and has not (thirty-second round).
      Err(_) if repo.gitlink_named(spec).is_some() => {
        return match *mode {
          "-e" => fatal(1, ""),
          "-t" => fatal(128, "fatal: git cat-file: could not get object info"),
          _ => Err(missing()),
        };
      }
      // A path the commit does not have, in Git's words (thirty-second round: "Not a valid
      // object name").
      Err(failed) if path_not_there(&failed) => return Err(failed),
      Err(_) => unhex(spec).and_then(|b| <[u8; 20]>::try_from(b).ok()).and_then(|oid| repo.store.of_git(&oid)).ok_or_else(missing)?,
    }
  };
  let kind = repo.store.kind_of(&id)?.ok_or_else(missing)?;
  match (*mode, kind) {
    ("-e", _) => {}
    ("-t", Kind::Commit) => println!("commit"),
    ("-t", Kind::Tree) => println!("tree"),
    ("-t", Kind::Blob) => println!("blob"),
    ("-t", Kind::Tag) => println!("tag"),
    (_, Kind::Tag) => {
      let bytes = repo.store.get(&id)?.ok_or_else(missing)?;
      let (target, rest) = crate::git::tag_parts(&bytes)?;
      out(&crate::git::git_tag_bytes(&crate::git::git_id_of(&mut repo.store, &target)?, rest));
    }
    (_, Kind::Blob) => out(&repo.store.get(&id)?.ok_or_else(missing)?),
    (_, Kind::Tree) => {
      let mut lines = Vec::new();
      for (name, entry) in git_ordered(&mut repo.store, &id)? {
        entry_line(&mut repo, &mut lines, &name, &entry)?;
      }
      out(&lines);
    }
    (_, Kind::Commit) => {
      let commit = Commit::load(&mut repo.store, &id)?;
      let mut memo = TreeMemo::default();
      let mut parents = Vec::new();
      for p in &commit.parents {
        parents.push(git_commit_of(&mut repo.store, p, &mut memo, &mut |_, _| Ok(()))?);
      }
      let root = root_of(&mut repo.store, &id)?;
      let tree = git_tree_of(&mut repo.store, root, &mut memo, &mut |_, _| Ok(()))?;
      out(&git_commit_bytes(&tree, &parents, &commit.rest));
    }
  }
  Ok(0)
}

/// Every commit reachable from `id`, itself included.
/// How many commits each of two has that the other has not. Where one is behind the other, which
/// is nearly always, only the commits between them are read; all of history only when they have
/// truly gone apart.
fn apart(store: &mut Store, ours: Id, theirs: Id) -> crate::Result<(usize, usize)> {
  if ours == theirs {
    return Ok((0, 0));
  }
  // From `from` back, not going past `until`: the count, if every way back ends at `until`.
  let mut ahead_of = |from: Id, until: Id| -> crate::Result<Option<usize>> {
    let mut seen = std::collections::HashSet::from([from]);
    let mut todo = vec![from];
    while let Some(at) = todo.pop() {
      if seen.len() > 20_000 {
        return Ok(None);
      }
      let parents = Commit::parents_of(store, &at)?;
      if parents.is_empty() {
        return Ok(None);
      }
      for parent in parents {
        if parent != until && seen.insert(parent) {
          todo.push(parent);
        }
      }
    }
    Ok(Some(seen.len()))
  };
  if let Some(ahead) = ahead_of(ours, theirs)? {
    return Ok((ahead, 0));
  }
  if let Some(behind) = ahead_of(theirs, ours)? {
    return Ok((0, behind));
  }
  let (mine, upstream) = (ancestors(store, ours)?, ancestors(store, theirs)?);
  Ok((mine.difference(&upstream).count(), upstream.difference(&mine).count()))
}

/// Of the commits both sides have (each side's `ancestors`, itself included), the ones no other of
/// them descends from, sorted: Git's merge bases.
fn best_common(store: &mut Store, ours: &std::collections::HashSet<Id>, theirs: &std::collections::HashSet<Id>) -> crate::Result<Vec<Id>> {
  let common: std::collections::HashSet<Id> = ours.intersection(theirs).copied().collect();
  // Everything below a common commit is not best: walked once from all their parents.
  let mut below = std::collections::HashSet::new();
  let mut todo = Vec::new();
  for id in &common {
    todo.extend(Commit::parents_of(store, id)?);
  }
  while let Some(id) = todo.pop() {
    if below.insert(id) {
      todo.extend(Commit::parents_of(store, &id)?);
    }
  }
  let mut best: Vec<Id> = common.into_iter().filter(|id| !below.contains(id)).collect();
  best.sort_unstable();
  Ok(best)
}

fn ancestors(store: &mut Store, id: Id) -> crate::Result<std::collections::HashSet<Id>> {
  let mut seen = std::collections::HashSet::from([id]);
  let mut todo = vec![id];
  while let Some(at) = todo.pop() {
    for parent in Commit::parents_of(store, &at)? {
      if seen.insert(parent) {
        todo.push(parent);
      }
    }
  }
  Ok(seen)
}

fn branch(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let names = positional("branch", args);
  if has(args, "-") {
    return fatal(128, format!("fatal: '-' is not a valid branch name{}", repo.ref_syntax_hint()));
  }
  let delete = if has(args, "-D") { Some(true) } else { has(args, "-d").then_some(false) };
  // `--show-current` is a mode of its own: with another, Git prints its usage and does nothing;
  // with names, it says the current branch and leaves them be.
  if has(args, "--show-current") && delete.is_some() {
    return unsupported(format_args!("branch {}` (options Git does not take together)", args.join(" ")));
  }
  match (delete, &names[..]) {
    (None, _) if has(args, "--show-current") => println!("{}", repo.branch().unwrap_or_default()),
    (None, []) => {
      let current = repo.branch();
      // On no branch, the commit is listed first as Git lists it where it cannot say where HEAD
      // was detached (dogfooding: nothing was printed).
      if current.is_none() && repo.ws.head.is_some() {
        println!("* (no branch)");
      }
      for name in repo.branches() {
        println!("{} {name}", if Some(&name) == current.as_ref() { '*' } else { ' ' });
      }
    }
    (None, [name]) | (None, [name, _]) => {
      repo.new_ref("heads", name)?;
      // Where it starts: the commit named, or the branch HEAD is on, by its name. A name that
      // is a tag's and a branch's both is refused, the current branch's too (fourth pass).
      let current = repo.branch();
      let from = names.get(1).copied().or(current.as_deref()).filter(|from| *from != "HEAD");
      if let Some(from) = from
        && repo.all_named(from).len() > 1
      {
        eprintln!("warning: refname '{from}' is ambiguous.");
        return fatal(128, format!("fatal: ambiguous object name: '{from}'"));
      }
      // Made from one of origin's branches it follows that branch, as Git sets it up. One of
      // another remote's, or origin's by a name that does not say so, is not made here.
      let tracked = names.get(1).and_then(|start| repo.origins_branch(start));
      if let Some(start) = names.get(1)
        && tracked.is_none()
        && matches!(repo.all_named(start).first(), Some((Named::Remote, _)))
      {
        return unsupported(format_args!("branch {name} {start}` (a branch that follows one a remote has, not named as origin's)"));
      }
      let head = match names.get(1) {
        // A start that names nothing is Git's words for an object, not for a revision or a path.
        Some(start) => repo.resolve(start).map_err(|f| {
          match f.message.starts_with(&format!("fatal: ambiguous argument '{start}': unknown revision")) {
            true => Fail { code: 128, message: format!("fatal: not a valid object name: '{start}'") },
            false => f,
          }
        })?,
        // Before the first commit, Git names the branch HEAD is on (twenty-seventh round).
        None if repo.ws.head.is_none() => {
          let on = repo.branch().unwrap_or_else(|| "HEAD".to_string());
          return fatal(128, format!("fatal: not a valid object name: '{on}'"));
        }
        None => repo.resolve("HEAD")?,
      };
      if !repo.store.compare_and_set_ref(&format!("heads/{name}"), None, head)? {
        return fatal(128, format!("fatal: a branch named '{name}' already exists"));
      }
      if let Some(theirs) = tracked {
        repo.set_follows_as(name, &theirs)?;
        println!("branch '{name}' set up to track 'origin/{theirs}'.");
      }
    }
    (Some(force), [name]) => {
      // The branch checked out is not deleted, whether or not it has a commit yet (thirty-first
      // round: one with none was said not to be found).
      if repo.branch().as_deref() == Some(*name) {
        return fatal(1, format!("error: cannot delete branch '{name}' used by worktree at '{}'", repo.ws.root.display()));
      }
      let Some(tip) = repo.branch_tip(name) else { return fatal(1, format!("error: branch '{name}' not found")) };
      let merged = match repo.ws.head {
        Some(head) => ancestors(&mut repo.store, head)?.contains(&tip),
        None => false,
      };
      // A branch that follows one of origin's is merged when that branch has it, as Git asks:
      // merged to HEAD is not enough while origin lacks its commits (third pass), and merged to
      // origin's is enough without HEAD having them.
      let followed = repo.followed(name);
      let upstream = followed.as_ref().and_then(|theirs| repo.store.read_ref(&format!("remotes/origin/{theirs}")).map(|id| (theirs, id)));
      let merged = match upstream {
        Some((followed, theirs)) if !force => {
          let to_upstream = ancestors(&mut repo.store, theirs)?.contains(&tip);
          // Named as the branch it follows, whatever its own name (thirty-second round: nv named
          // origin's branch of its own name).
          if to_upstream && !merged {
            eprintln!(
              "warning: deleting branch '{name}' that has been merged to\n         'refs/remotes/origin/{followed}', but not yet merged to HEAD"
            );
          } else if !to_upstream && merged {
            eprintln!(
              "warning: not deleting branch '{name}' that is not yet merged to\n         'refs/remotes/origin/{followed}', even though it is merged to HEAD"
            );
          }
          to_upstream
        }
        _ => merged,
      };
      if !force && !merged {
        return fatal(
          1,
          format!(
            "error: the branch '{name}' is not fully merged\nhint: If you are sure you want to delete it, run 'git branch -D {name}'"
          ),
        );
      }
      // What it followed goes with it, and first: a branch made again under the name is a new
      // one and follows nothing (thirteenth round: it pushed to origin's, as the old one had).
      repo.unfollow(name)?;
      repo.store.delete_ref(&format!("heads/{name}"))?;
      println!("Deleted branch {name} (was {}).", &repo.git_oid(&tip)?[..abbrev()]);
    }
    _ => return unsupported(format_args!("branch {}", args.join(" "))),
  }
  Ok(0)
}

fn tag(mut repo: Repo, args: &[&str]) -> Res<i32> {
  let names = positional("tag", args);
  // Listing and deleting are modes of their own: Git takes one, and refuses two with the first
  // named second, and a mode with a tag's message or `-a` with its usage. Nothing is done.
  let modes: Vec<&str> = args.iter().take_while(|a| **a != "--").copied().filter(|a| matches!(*a, "-l" | "--list" | "-d")).collect();
  if let Some(second) = modes.iter().find(|mode| (**mode == "-d") != (modes[0] == "-d")) {
    return fatal(129, format!("error: {second} is incompatible with {}", modes[0]));
  }
  if !modes.is_empty() && (has(args, "-a") || value(args, &["-m"]).is_some()) {
    return unsupported(format_args!("tag {}` (options Git does not take together)", args.join(" ")));
  }
  if names.is_empty() && (value(args, &["-m"]).is_some() || has(args, "-a")) {
    return unsupported("tag -m` with no name");
  }
  match (has(args, "-d"), &names[..]) {
    (false, []) => {
      for (name, _) in repo.store.refs_under("tags") {
        println!("{name}");
      }
    }
    (false, [name, rest @ ..]) if rest.len() <= 1 && !has(args, "-l") && !has(args, "--list") => {
      repo.new_ref("tags", name)?;
      if let Some(named) = rest.first()
        && repo.resolve_any(named).is_ok_and(|id| matches!(repo.store.kind_of(&id), Ok(Some(Kind::Tag))))
        && value(args, &["-m"]).is_some()
      {
        return unsupported(format_args!("tag -a {name} {named}` (a tag of a tag)"));
      }
      let target = rest.first().copied().unwrap_or("HEAD");
      let lightweight = !has(args, "-a") && value(args, &["-m"]).is_none();
      // A tag with no message names what it is given as it is, an annotated tag included (fifth
      // pass: it named the commit under it).
      let named_as = repo.resolve_any(target)?;
      let mut at =
        if lightweight && matches!(repo.store.kind_of(&named_as)?, Some(Kind::Tag)) { named_as } else { repo.resolve(target)? };
      if repo.store.read_ref(&format!("tags/{name}")).is_some() {
        return fatal(128, format!("fatal: tag '{name}' already exists"));
      }
      // With a message it is an object of its own, naming the commit.
      // Every -m, a paragraph each, as Git joins them; and Git's `strip` clean-up of a tag's
      // message, which takes out lines that begin with `#` (second pass of the thirteenth round).
      let given: Vec<&str> = args.iter().enumerate().filter(|(_, a)| **a == "-m").filter_map(|(i, _)| args.get(i + 1).copied()).collect();
      let joined = (!given.is_empty()).then(|| given.iter().map(|m| m.trim_end_matches(GIT_BLANK)).collect::<Vec<_>>().join("\n\n"));
      // Only a commit is tagged here: a tag says what it tags, and this one would say it wrongly.
      if joined.is_some() && !matches!(repo.store.kind_of(&at)?, Some(Kind::Commit)) {
        return unsupported(format_args!("tag -a {name} <a tree or a file>` (a tag of what is not a commit)"));
      }
      match joined.as_deref() {
        Some(message) => {
          // Cleaned up as a commit's is, and nothing at all where that leaves nothing (thirteenth
          // round: a blank message or runs of empty lines made another tag object than Git's).
          // A comment is a line that begins with `core.commentChar` (twenty-ninth round: `#`
          // whatever it was).
          let mark = comment_string(&repo.ws.root);
          let stripped: String = message.lines().filter(|line| !line.starts_with(mark.as_str())).map(|line| format!("{line}\n")).collect();
          let message = cleaned(&stripped);
          let message = if message.is_empty() { String::new() } else { format!("{message}\n") };
          let tagger = identity(&repo, "COMMITTER")?;
          // Git writes a tag's bytes as they are, where its commit makes them UTF-8.
          if IDENTITY_NOT_UTF8.load(std::sync::atomic::Ordering::Relaxed) {
            return unsupported(format_args!("tag -a {name}` (the tagger's name or address is not UTF-8, and Git writes it as it is)"));
          }
          let rest = format!("type commit\ntag {name}\ntagger {tagger}\n\n{message}");
          at = crate::git::put_tag(&mut repo.store, &at, rest.as_bytes())?;
          repo.store.flush()?;
        }
        None if has(args, "-a") => return unsupported("tag -a` without -m (there is no editor)"),
        None => {}
      }
      // Made by another workspace on the store since it was looked for: that one stays.
      if !repo.store.compare_and_set_ref(&format!("tags/{name}"), None, at)? {
        return fatal(128, format!("fatal: tag '{name}' already exists"));
      }
    }
    (true, [name]) => {
      let Some(at) = repo.store.read_ref(&format!("tags/{name}")) else { return fatal(1, format!("error: tag '{name}' not found.")) };
      repo.store.delete_ref(&format!("tags/{name}"))?;
      unpacked(&repo, &format!("tags/{name}"))?;
      println!("Deleted tag '{name}' (was {})", &repo.git_oid(&at)?[..abbrev()]);
    }
    _ => return unsupported(format_args!("tag {}", args.join(" "))),
  }
  Ok(0)
}

/// `git checkout <branch>` and `git switch <branch>`, their `-b`/`-c` to make one first, and `checkout -- <paths>`.
/// Paths whose index differs from HEAD where the commit gone to differs from HEAD too, and has
/// not what the index has: Git will not move over them, whatever is on disk (third pass: a file
/// staged as new and gone from disk was written over, as the other branch has it).
fn staged_in_the_way(repo: &mut Repo, target: Id) -> Res<Vec<String>> {
  let staged = repo.staged();
  if staged.is_empty() {
    return Ok(Vec::new());
  }
  let from = match repo.ws.head {
    Some(head) => root_of(&mut repo.store, &head)?,
    None => None,
  };
  let to = root_of(&mut repo.store, &target)?;
  let mut in_the_way = Vec::new();
  for (path, entry) in staged {
    let ours = match from {
      Some(root) => crate::manifest::lookup(&mut repo.store, root, &path)?,
      None => None,
    };
    let theirs = match to {
      Some(root) => crate::manifest::lookup(&mut repo.store, root, &path)?,
      None => None,
    };
    if entry != ours && ours != theirs && entry != theirs {
      in_the_way.push(String::from_utf8_lossy(&path).into_owned());
    }
  }
  Ok(in_the_way)
}

/// Files taken out of the index and still on disk, so untracked, that the commit gone to has not:
/// moving would remove them, and Git will not (fourth pass: nv removed them).
fn untracked_removed(repo: &mut Repo, target: Id) -> Res<Vec<String>> {
  let to = root_of(&mut repo.store, &target)?;
  let mut removed = Vec::new();
  for (path, entry) in repo.staged() {
    // A directory there now is not removed by going where the file is not: whether it holds
    // something to lose is the move's to say.
    if entry.is_some()
      || std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(&path))).map_or(true, |meta| meta.is_dir())
    {
      continue;
    }
    // One the rules leave out is Git's to lose, and the switch goes on and leaves it where it is
    // (twenty-fourth round: refused).
    if crate::ignore::is_ignored(&repo.ws.root, &path) {
      continue;
    }
    let theirs = match to {
      Some(root) => crate::manifest::lookup(&mut repo.store, root, &path)?,
      None => None,
    };
    if theirs.is_none() {
      removed.push(String::from_utf8_lossy(&path).into_owned());
    }
  }
  Ok(removed)
}

/// Make a move worked out whole: noted, done, and the note let go.
/// The directory the command was run from, or one above it, where a move writes a file: Git
/// will not take the directory someone stands in from under them (seventeenth round: nv did).
fn written_where_run(repo: &Repo, planned: &workspace::Move) -> Option<String> {
  if repo.prefix.is_empty() {
    return None;
  }
  let here = repo.prefix.strip_suffix(b"/").unwrap_or(&repo.prefix);
  // A path that goes is the directory run from only where it is another repository's commit,
  // whose directory it is (a review of the thirty-second round's pull request: it was removed).
  planned
    .files
    .iter()
    .filter(|(path, _, becomes)| match becomes {
      workspace::Becomes::Untracked => false,
      workspace::Becomes::Gone => here == path.as_slice(),
      _ => true,
    })
    .map(|(path, ..)| path)
    .find(|path| here == path.as_slice() || (here.starts_with(path) && here[path.len()] == b'/'))
    .map(|path| String::from_utf8_lossy(path).into_owned())
}

fn carry(repo: &mut Repo, planned: workspace::Move) -> Res<()> {
  workspace::carry_out(&mut repo.store, &mut repo.ws, &planned)?;
  Ok(())
}

/// `workspace::switch_plan`, refused first where the index is in the way, as Git refuses it: the
/// move, to which the branch it goes to is added.
fn switch_planned(repo: &mut Repo, target: Id, command: &str) -> Res<workspace::Move> {
  let in_the_way = staged_in_the_way(repo, target)?;
  if !in_the_way.is_empty() {
    return fatal(
      1,
      format!(
        "error: Your local changes to the following files would be overwritten by checkout:\n\t{}\nPlease commit your changes or stash them before you switch branches.\nAborting",
        in_the_way.join("\n\t")
      ),
    );
  }
  let removed = untracked_removed(repo, target)?;
  if !removed.is_empty() {
    return fatal(
      1,
      format!(
        "error: The following untracked working tree files would be removed by checkout:\n\t{}\nPlease move or remove them before you switch branches.\nAborting",
        removed.join("\n\t")
      ),
    );
  }
  // Where the index has what the commit gone to has, and HEAD has not, Git goes by its index:
  // the file is left as it is, and once there nothing of it is staged (thirteenth round).
  let kept = staged_as(repo, target)?;
  match workspace::switch_plan(&mut repo.store, &repo.ws, target, &[], &kept, command) {
    Ok(mut planned) => {
      if let Some(here) = written_where_run(repo, &planned) {
        return fatal(1, format!("error: Refusing to remove the current working directory:\n\t{here}\n\nAborting"));
      }
      if !kept.is_empty() {
        let mut staged = repo.staged();
        staged.retain(|path, _| !kept.contains(path));
        planned.meta.push(Repo::staged_noted(&staged));
      }
      Ok(planned)
    }
    Err(refusal) => fatal(1, format!("error: {refusal}\nAborting")),
  }
}

/// The paths staged as `target` has them, where HEAD has something else or nothing: a file there,
/// or nothing there where HEAD has a file whose removal is staged. Once there, neither is a
/// difference from HEAD (fifteenth round: a removal carried to a commit without the file stayed
/// staged, and coming back to one with the file it was written and left out of the index).
fn staged_as(repo: &mut Repo, target: Id) -> Res<Vec<Vec<u8>>> {
  let staged = repo.staged();
  if staged.is_empty() {
    return Ok(Vec::new());
  }
  let from = match repo.ws.head {
    Some(head) => root_of(&mut repo.store, &head)?,
    None => None,
  };
  let to = root_of(&mut repo.store, &target)?;
  let mut kept = Vec::new();
  for (path, entry) in staged {
    let lookup = |store: &mut Store, root: Option<Id>| root.map_or(Ok(None), |root| crate::manifest::lookup(store, root, &path));
    let (ours, theirs) = (lookup(&mut repo.store, from)?, lookup(&mut repo.store, to)?);
    if entry == theirs && ours != theirs {
      kept.push(path);
    }
  }
  Ok(kept)
}

fn checkout(mut repo: Repo, args: &[&str], create_flag: &str, command: &str) -> Res<i32> {
  let plain = positional(command, args);
  let say = |text: String| {
    if !quiet(args) {
      eprintln!("{text}");
    }
  };
  // Files put back as the index has them: after `--`, or, for `checkout`, when what is named is no branch.
  // A name only origin has a branch of, and no file has, is that branch, made here (thirteenth round).
  let only_origins = |repo: &Repo, name: &str| {
    repo.store.read_ref(&format!("remotes/origin/{name}")).is_some() && std::fs::symlink_metadata(repo.ws.root.join(name)).is_err()
  };
  // One name before `--` and nothing after is a branch and no path, said so.
  let before_dashes = args.iter().position(|a| *a == "--").map(|at| positional(command, &args[..at]).len());
  let said_a_branch = before_dashes == Some(1) && plain.len() == 1;
  // A name origin has a branch of and the directory a file of, with no branch of it here, is
  // not guessed at: Git asks for `--`.
  if command == "checkout"
    && before_dashes.is_none()
    && plain.len() == 1
    && value(args, &[create_flag]).is_none()
    && repo.resolve_any(plain[0]).is_err()
    && repo.store.read_ref(&format!("remotes/origin/{}", plain[0])).is_some()
    && std::fs::symlink_metadata(repo.ws.root.join(plain[0])).is_ok()
  {
    return fatal(
      128,
      format!(
        "fatal: '{}' could be both a local file and a tracking branch.\nPlease use -- (and optionally --no-guess) to disambiguate",
        plain[0]
      ),
    );
  }
  let paths_meant = (has(args, "--") && !said_a_branch)
    || (command == "checkout"
      && !plain.is_empty()
      && before_dashes.is_none()
      && value(args, &[create_flag]).is_none()
      && repo.resolve_any(plain[0]).is_err()
      && !(plain.len() == 1 && only_origins(&repo, plain[0])));
  if before_dashes == Some(1) && !said_a_branch {
    return unsupported(format_args!("{command} <revision> -- <paths>` (files as another commit has them)"));
  }
  if paths_meant {
    // No paths after `--`: Git lists what differs, as a bare `checkout` does, and that is not
    // spoken (twenty-second round: nothing said, exit 0, and exit 0 where Git has no branch yet).
    if plain.is_empty() {
      return unsupported(format_args!("{command} --` with no paths"));
    }
    paths_as_written(command, &plain)?;
    let paths: Vec<Vec<u8>> = plain.iter().map(|a| repo.inside(a)).collect::<Res<_>>()?;
    let before = put_back(&mut repo, &plain, &paths, "checkout --")?;
    if !has(args, "--") {
      say(format!("Updated {before} path{} from the index", if before == 1 { "" } else { "s" }));
    }
    repo.index_written(true)?;
    return Ok(0);
  }
  // A branch is not gone to, or made, in the middle of a merge; but `checkout -b <name>` makes one
  // where HEAD is, as Git does (fifth pass): refused while a file is unmerged, and otherwise the
  // merge is left behind, what was added staying added.
  // A branch to be made that is there already is said before anything of a merge, once where it
  // would start is known (thirty-second round's twin: nv said the merge was in the way).
  if let Some(name) = value(args, &[create_flag])
    && plain.len() <= 1
  {
    if let Some(start) = plain.first()
      && let Err(refusal) = repo.resolve(start)
    {
      return Err(match refusal.code {
        UNSUPPORTED => refusal,
        _ if command == "switch" => Fail { code: 128, message: format!("fatal: invalid reference: {start}") },
        _ => Fail { code: 128, message: format!("fatal: '{start}' is not a commit and a branch '{name}' cannot be created from it") },
      });
    }
    if repo.branch_tip(name).is_some() {
      return fatal(128, format!("fatal: a branch named '{name}' already exists"));
    }
  }
  let here = command == "checkout" && value(args, &[create_flag]).is_some() && plain.is_empty();
  // `checkout` goes, where every file of the merge is settled: what is staged comes along, and the
  // merge is left behind as HEAD moves (fortieth round: refused in `switch`'s words, and the next
  // commit was a merge). `switch` does not.
  let leaving = command == "checkout" && repo.merging().is_some() && repo.unmerged().is_empty();
  let merge_left = |planned: &mut workspace::Move| {
    if leaving {
      planned.meta.push(("git-merge".to_string(), None));
    }
  };
  if repo.merging().is_some() && !here && !leaving {
    // `checkout` asks first whether the index is merged, as Git does; `switch` whether a merge is
    // under way (twenty-third round: exit 128 where Git says which file needs merging, exit 1).
    let unmerged = if command == "checkout" { repo.unmerged() } else { Default::default() };
    if !unmerged.is_empty() {
      for path in &unmerged {
        out(&[path.as_slice(), b": needs merge\n"].concat());
      }
      return fatal(1, "error: you need to resolve your current index first");
    }
    return fatal(128, "fatal: cannot switch branch while merging\nConsider \"git merge --quit\" or \"git worktree add\".");
  }
  let leaves_merge = repo.merging().is_some() && here;
  if leaves_merge {
    let unmerged = repo.unmerged();
    // Git refuses it while a file is unmerged only when told to be quiet; otherwise it makes the
    // branch and leaves the files unmerged there (sixth pass).
    if !unmerged.is_empty() && quiet(args) {
      // Git says which on its output, and that it will not on its errors.
      for path in &unmerged {
        out(&[path.as_slice(), b": needs merge\n"].concat());
      }
      return fatal(1, "error: you need to resolve your current index first");
    }
    if let Some(name) = value(args, &[create_flag]) {
      repo.new_ref("heads", name)?;
      if repo.branch_tip(name).is_some() {
        return fatal(128, format!("fatal: a branch named '{name}' already exists"));
      }
    }
    // The merge is left behind once the branch is made and HEAD is on it (below); what is
    // unmerged stays unmerged.
  } else if !repo.unmerged().is_empty()
    && !(value(args, &[create_flag]).is_some() && plain.is_empty() && !(command == "checkout" && quiet(args)))
  {
    // Files left unmerged by a merge that was left behind: no branch is gone to over them. A
    // branch made where HEAD is moves nothing and is made, as Git makes it, except by a quiet
    // `checkout -b` (thirty-second round: nv refused it).
    for path in repo.unmerged() {
      out(&[path.as_slice(), b": needs merge\n"].concat());
    }
    return fatal(1, "error: you need to resolve your current index first");
  }
  // Files that differ from the commit come along to wherever HEAD goes, and Git names them.
  let carried = |repo: &mut Repo| -> Res<()> {
    if quiet(args) {
      return Ok(());
    }
    // Of what is tracked alone: what is not is not named, and is not looked for.
    for (path, state) in repo.states_of_tracked()? {
      // As the last commit and the files differ, the index between them: a file that is now a
      // link, or a link now a file, is a change of type. Named from the top, as Git names them
      // there (sixteenth round: from where the command was run, and no `T`).
      let on_disk = state.disk.as_ref().map(|(mode, _)| *mode).or(state.index.filter(|_| state.disk_is_index).map(|e| e.mode));
      let retyped = state.head.zip(on_disk).is_some_and(|(head, disk)| kind(head.mode) != kind(disk));
      let mark = match (state.staged(), state.unstaged()) {
        // Added and gone again: neither the commit nor the files have it, and Git names nothing
        // (twenty-second round: named as removed).
        (Some('A'), Some('D')) => continue,
        (Some('D'), _) | (_, Some('D')) => 'D',
        (Some('A'), _) => 'A',
        _ if retyped => 'T',
        (Some('M' | 'T'), _) | (_, Some('M' | 'T')) => 'M',
        _ => continue,
      };
      out(&[format!("{mark}\t").as_bytes(), &quoted(&path, false), b"\n"].concat());
    }
    Ok(())
  };
  if let Some(name) = value(args, &[create_flag]) {
    // From where HEAD is, or from the commit named after it: that it names one is said first,
    // before anything of the name, in Git's words for each command (twenty-eighth round).
    let start = match plain[..] {
      [] => repo.ws.head,
      [start] => Some(repo.resolve(start).map_err(|refusal| match refusal.code {
        UNSUPPORTED => refusal,
        _ if command == "switch" => Fail { code: 128, message: format!("fatal: invalid reference: {start}") },
        _ => Fail { code: 128, message: format!("fatal: '{start}' is not a commit and a branch '{name}' cannot be created from it") },
      })?),
      _ => return unsupported(format_args!("{command} {}", args.join(" "))),
    };
    // A name that another branch's stands in the way of is found by Git only as it writes the
    // branch, after it has gone to where it starts and named the files that differ: from where
    // HEAD is, that is the files named and no more (thirtieth round: nv named none). From
    // elsewhere Git has moved the files by then, and nv moves nothing.
    if let Err(refusal) = repo.new_ref("heads", name) {
      if !plain.is_empty() && start == repo.ws.head && ref_name_ok(name) && name != "HEAD" && repo.branch_tip(name).is_none() {
        carried(&mut repo)?;
      }
      return Err(refusal);
    }
    if repo.branch_tip(name).is_some() {
      return fatal(128, format!("fatal: a branch named '{name}' already exists"));
    }
    // Made at commits another workspace made or took in from the ref, a branch would make them
    // this workspace's own, not yet pushed, as a reset to them would (sixtieth round: `switch -c
    // t origin/main` after a fetch, and its commits rebuilt and pushed as this workspace's).
    if let (Some(at), [from]) = (start, &plain[..])
      && Some(at) != repo.ws.head
    {
      let others = made_elsewhere(&mut repo, at)?;
      if !others.is_empty() {
        return fatal(128, made_elsewhere_said(from, &others));
      }
    }
    crate::limits::pause_at("branch-looked");
    // Made from one of origin's branches, it follows that branch, as Git sets it up, whatever
    // its own name (second pass: it followed nothing, and `pull` was refused on it).
    let tracked = match plain[..] {
      [from] => repo.origins_branch(from),
      _ => None,
    };
    match start {
      Some(start) if Some(start) != repo.ws.head => {
        let mut planned = switch_planned(&mut repo, start, command)?;
        merge_left(&mut planned);
        // Made before anything moves, where there is still none: one another workspace made
        // since the look, at this commit or another, is not taken for this one's, and HEAD and
        // the files stay (a review of the thirty-first round's pull request: one at the same
        // commit was taken, and one elsewhere was found once HEAD was on it). Killed before the
        // move is noted, the branch is there and nothing else moved, which `checkout -b` again says.
        if !repo.store.compare_and_set_ref(&format!("heads/{name}"), None, start)? {
          return fatal(128, format!("fatal: a branch named '{name}' already exists"));
        }
        planned.refs.push((format!("heads/{name}"), Some(Some(start)), start));
        planned.meta.push(Repo::branch_noted(name));
        planned.meta.extend(tracked.as_ref().and_then(|theirs| repo.follows_noted_as(name, theirs)));
        carry(&mut repo, planned)?;
      }
      _ => {
        // Made by another workspace on the store since it was looked for: not taken for this one.
        if let Some(start) = start
          && !repo.store.compare_and_set_ref(&format!("heads/{name}"), None, start)?
        {
          return fatal(128, format!("fatal: a branch named '{name}' already exists"));
        }
        repo.set_branch(name)?;
        if let Some(theirs) = &tracked {
          repo.set_follows_as(name, theirs)?;
        }
        // Only now that HEAD is on the branch: a branch that could not be made leaves the merge
        // under way, and one killed in between finds it under way on the branch, at the commit
        // it stopped at (a review of the thirty-first round's pull request: it was forgotten
        // first, and a refusal left HEAD where it was with no merge).
        if leaves_merge || leaving {
          let _ = std::fs::remove_file(repo.meta("git-merge"));
        }
      }
    }
    // A branch made where HEAD is, with nothing named to start from, moves no file, and Git
    // does not go over the files to name those that differ.
    if !plain.is_empty() {
      carried(&mut repo)?;
    }
    // After the files, as Git says it (thirty-second round: before them).
    if let Some(theirs) = tracked.filter(|_| !quiet(args)) {
      println!("branch '{name}' set up to track 'origin/{theirs}'.");
    }
    say(format!("Switched to a new branch '{name}'"));
    repo.index_written(true)?;
    return Ok(0);
  }
  let [name] = plain[..] else { return unsupported(format_args!("{command} {}", args.join(" "))) };
  // A tag of that name, with no branch of it here, is the tag to Git, not origin's branch: `switch`
  // wants a branch, and `checkout` would leave HEAD on none (fourth pass).
  if repo.branch_tip(name).is_none() && repo.store.read_ref(&format!("tags/{name}")).is_some() {
    if command == "switch" {
      let hint = if advised(&repo, "suggestDetachingHead") {
        "\nhint: If you want to detach HEAD at the commit, try again with the --detach option."
      } else {
        ""
      };
      return fatal(128, format!("fatal: a branch is expected, got tag '{name}'{hint}"));
    }
    return unsupported(format_args!("{command} {name}` (a tag: HEAD on no branch)"));
  }
  // Only a branch: a commit would leave HEAD on none.
  // A branch only the remote has is made here, following it, as Git does.
  if repo.branch_tip(name).is_none()
    && let Some(theirs) = repo.store.read_ref(&format!("remotes/origin/{name}"))
  {
    crate::limits::pause_at("branch-looked");
    let mut planned = switch_planned(&mut repo, theirs, command)?;
    merge_left(&mut planned);
    // Made before anything moves, where there is still none, as `checkout -b` makes one: a branch
    // another workspace made under the name since the look is neither written over nor taken
    // for this one's (a review of the thirty-first round's pull request: it was written over).
    if !repo.store.compare_and_set_ref(&format!("heads/{name}"), None, theirs)? {
      return fatal(128, format!("fatal: a branch named '{name}' already exists"));
    }
    planned.refs.push((format!("heads/{name}"), Some(Some(theirs)), theirs));
    planned.meta.push(Repo::branch_noted(name));
    planned.meta.extend(repo.follows_noted(name));
    carry(&mut repo, planned)?;
    carried(&mut repo)?;
    if !quiet(args) {
      println!("branch '{name}' set up to track 'origin/{name}'.");
    }
    say(format!("Switched to a new branch '{name}'"));
    repo.index_written(true)?;
    return Ok(0);
  }
  let Some(tip) = repo.branch_tip(name) else {
    if repo.resolve(name).is_ok() {
      return unsupported(format_args!("{command} {name}` (a commit, not a branch)"));
    }
    // A name before `--` is a revision to Git, whatever file there is of that name (twenty-fourth
    // round: `checkout nosuch --` was taken for a path that matched nothing).
    return match command {
      _ if command == "switch" || said_a_branch => fatal(128, format!("fatal: invalid reference: {name}")),
      _ => fatal(1, format!("error: pathspec '{name}' did not match any file(s) known to git")),
    };
  };
  let already = repo.branch().as_deref() == Some(name);
  // A branch another workspace of the store moved, to commits it made or took in from the ref:
  // gone to, they would be this workspace's commits not pushed, and its own to rebuild, take
  // back and push (fifty-seventh round: another writer's file, taken in by the other workspace,
  // was taken off the ref by this one's commits, and nothing said whose it was). Git does not
  // check out a branch another worktree has; nor is this one gone to.
  let others = made_elsewhere(&mut repo, tip)?;
  if !others.is_empty() {
    return fatal(128, made_elsewhere_said(name, &others));
  }
  let mut planned = switch_planned(&mut repo, tip, command)?;
  merge_left(&mut planned);
  planned.meta.push(Repo::branch_noted(name));
  carry(&mut repo, planned)?;
  carried(&mut repo)?;
  say(if already { format!("Already on '{name}'") } else { format!("Switched to branch '{name}'") });
  repo.index_written(true)?;
  Ok(0)
}

/// What `-m` says, every one of them, as Git takes it: each a paragraph, then cleaned (fifth pass:
/// all but the first were dropped, and nothing was cleaned).
fn given_message(args: &[&str]) -> Option<String> {
  let given: Vec<&str> = args.iter().enumerate().filter(|(_, a)| **a == "-m").filter_map(|(i, _)| args.get(i + 1).copied()).collect();
  (!given.is_empty()).then(|| cleaned_message(&given.join("\n\n")))
}

fn merge(repo: Repo, args: &[&str]) -> Res<i32> {
  if has(args, "--abort") {
    // Alone or not at all: Git refuses anything beside it with its usage, and aborts nothing.
    if args.len() != 1 {
      return unsupported(format_args!("merge {}` (--abort with anything beside it, which Git refuses)", args.join(" ")));
    }
    if repo.merging().is_none() && !workspace::aborting(&repo.ws).exists() {
      return fatal(128, "fatal: There is no merge to abort (MERGE_HEAD missing).");
    }
    return abort_merge(repo);
  }
  let mut repo = repo;
  merge_in(&mut repo, args)
}

/// `merge`, but for `--abort`: on a repository its caller keeps, as `pull` keeps it to say where
/// origin's branches are once it knows whether the merge was refused.
fn merge_in(repo: &mut Repo, args: &[&str]) -> Res<i32> {
  // Settled or not, in Git's words for each (twenty-seventh round); files a merge left unmerged
  // when it was left behind by `checkout -b` are as unsettled, before anything named is looked
  // for (thirty-second round: nv merged, or said it was up to date).
  if repo.merging().is_some() || !repo.unmerged().is_empty() {
    if repo.unmerged().is_empty() {
      return fatal(128, "fatal: You have not concluded your merge (MERGE_HEAD exists).\nPlease, commit your changes before you merge.");
    }
    return fatal(
      128,
      "error: Merging is not possible because you have unmerged files.\nhint: Fix them up in the work tree, and then use 'git add/rm <file>'\nhint: as appropriate to mark resolution and make a commit.\nfatal: Exiting because of an unresolved conflict.",
    );
  }
  read_cleanup(repo, "merge")?;
  // `merge.ff` as Git reads it, unless `--no-ff` or `--ff-only` is given: false is `--no-ff`,
  // `only` is `--ff-only`, true and a value Git does not know change nothing (twenty-eighth
  // round: it was not read, and the branch moved where Git made a merge commit).
  let mut with_configured: Vec<&str> = args.to_vec();
  // (`--ff` is not typed here, but a pull hands it on from `pull.ff`.)
  if !["--ff", "--no-ff", "--ff-only"].iter().any(|typed| has(args, typed)) {
    match crate::git::config_value(&repo.ws.root, "merge", "ff") {
      Some(value) if crate::git::config_bool(&value) == Some(false) => with_configured.push("--no-ff"),
      Some(value) if value == "only" => with_configured.push("--ff-only"),
      _ => {}
    }
  }
  // Of `--ff`, `--no-ff` and `--ff-only`, the last given is the one that holds, as Git parses them
  // (forty-third round: `--no-ff --ff-only` made a merge commit where Git fast-forwards).
  if let Some(last) = with_configured.iter().rev().find(|a| matches!(**a, "--ff" | "--no-ff" | "--ff-only")).copied() {
    with_configured.retain(|a| !matches!(*a, "--ff" | "--no-ff" | "--ff-only") || *a == last);
  }
  let args = &with_configured[..];
  let [name] = positional("merge", args)[..] else { return unsupported("merge` of anything but one branch") };
  // Into a branch with no commit there is nothing to merge with, as Git says before it looks for
  // what was named (eighteenth round).
  if repo.ws.head.is_none() && has(args, "--no-ff") {
    return fatal(128, "fatal: Non-fast-forward commit does not make sense into an empty head");
  }
  // What nv does not look for is refused as everywhere else (third pass: `merge origin` was Git's
  // "not something we can merge"); only what is nothing at all is Git's answer.
  let theirs = match repo.resolve(name) {
    Ok(theirs) => theirs,
    Err(fail) if fail.code == UNSUPPORTED => return Err(fail),
    Err(_) => return fatal(1, format!("merge: {name} - not something we can merge")),
  };
  let Some(ours) = repo.ws.head else { return unsupported("merge` into a branch with no commits") };
  let behind = ancestors(&mut repo.store, ours)?;
  if behind.contains(&theirs) {
    if !quiet(args) {
      println!("Already up to date.");
    }
    return Ok(0);
  }
  let ahead = ancestors(&mut repo.store, theirs)?;
  // Commits of the ref this workspace has not taken in are not merged in here: to its sync,
  // push and rebuild they would be its own, not yet pushed, and made again on the ref's tip
  // (fifty-eighth round: `merge origin/main`, then a sync, took back another writer's removal
  // pushed since). A sync is how the ref's commits come in, as the ref's.
  if repo.ws.remote.is_some()
    && let Some(seen) = workspace::ref_as_seen(&repo.ws)
    && Some(seen) != repo.ws.pushed
  {
    let taken = match repo.ws.pushed.or(repo.ws.start) {
      Some(id) => ancestors(&mut repo.store, id)?,
      None => Default::default(),
    };
    let refs = ancestors(&mut repo.store, seen)?;
    if refs.iter().any(|id| ahead.contains(id) && !behind.contains(id) && !taken.contains(id)) {
      return unsupported(format_args!(
        "merge {name}` (it brings in commits of the ref this workspace has not taken in, which would be taken for its own; `nv sync` takes them in as the ref's)"
      ));
    }
  }
  // Nor commits another workspace of the store made or took in from the ref (fifty-ninth round:
  // `merge main` of a checkout's branch whose `main` another workspace had synced; its commits
  // were this one's to rebuild, and another writer's removal came back with them).
  if repo.ws.remote.is_some() {
    let taken = match repo.ws.pushed.or(repo.ws.start) {
      Some(id) => ancestors(&mut repo.store, id)?,
      None => Default::default(),
    };
    // In a fork, what the parent committed before the fork is the parent's, as for `made_elsewhere`
    // (sixty-third round: a fork's `merge` of the parent's branch took the parent's commit for the
    // fork's own, and the fork's amend put back what the parent had taken off the ref).
    let operations = repo.ws.operations();
    let forked_at = operations.iter().rposition(|(_, what, _)| what == "fork").map_or(0, |at| at + 1);
    let made: std::collections::HashSet<String> =
      operations[forked_at..].iter().filter(|(_, what, _)| what == "commit").map(|(_, _, id)| id.clone()).collect();
    let mut others: Vec<String> = ahead
      .iter()
      .filter(|id| !behind.contains(*id) && !taken.contains(*id) && !made.contains(&hex(id.as_slice())))
      .map(|id| hex(id.as_slice())[..12].to_string())
      .collect();
    if !others.is_empty() {
      others.sort();
      return fatal(128, made_elsewhere_said(name, &others));
    }
  }
  let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  // The base is the best common ancestor: one both have that no other they both have comes after
  // (twenty-third round: the first met walking back from theirs was taken, the root where the
  // best was behind a merge's second parent, and main's revert of a line lost in a clean merge).
  // Where there are several and their trees differ, Git merges them into one first; that is
  // not done here.
  let bases = best_common(&mut repo.store, &behind, &ahead)?;
  let base = match bases.as_slice() {
    [] => None,
    [one] => Some(*one),
    [first, rest @ ..] => {
      let tree = root_of(&mut repo.store, first)?;
      for other in rest {
        if root_of(&mut repo.store, other)? != tree {
          return unsupported("merge` of histories with more than one merge base (a criss-cross merge)");
        }
      }
      Some(*first)
    }
  };
  // A history with nothing in common is refused for that before anything else is looked at, as
  // Git refuses it: before what is staged, and with nothing written (fifteenth round: refused for
  // a staged file, and the one staged as new and then removed written back).
  if base.is_none() {
    return fatal(128, "fatal: refusing to merge unrelated histories");
  }
  // Nor is what is staged looked at where only a fast-forward is asked for and none can be had
  // (eighteenth round: refused for the staged files, with exit 2).
  if has(args, "--ff-only") && !ahead.contains(&ours) {
    return no_fast_forward(repo);
  }
  // `merge.autoStash` has Git set aside what is not committed, merge, and put it back, which nv
  // does not speak: refused where there is anything to set aside, before anything is written
  // (thirtieth round: refused as Git's own refusal of local changes, with exit 2).
  if switched_on(&repo.ws.root, "merge", "autostash") {
    let states = repo.states_of_tracked()?;
    if states.values().any(|state| state.staged().is_some() || state.unstaged().is_some()) {
      return unsupported(format_args!(
        "merge {name}` (merge.autoStash is set and there are changes not committed: Git would set them aside and put them back)"
      ));
    }
  }
  // A fast-forward is a checkout: what is staged stays staged, unless the move has to write it.
  // There, what is staged has to be what the move brings, or Git will not move.
  let mut brought_as_staged: Vec<Vec<u8>> = Vec::new();
  if ahead.contains(&ours) && !has(args, "--no-ff") && !repo.staged().is_empty() {
    let (from, to) = (root(&mut repo.store, Some(ours))?, root(&mut repo.store, Some(theirs))?);
    let moved = diff(&mut repo.store, from, to)?;
    let staged = repo.staged();
    let nested =
      |a: &[u8], b: &[u8]| a != b && (under(std::slice::from_ref(&a.to_vec()), b) || under(std::slice::from_ref(&b.to_vec()), a));
    if moved.iter().any(|(path, _)| staged.keys().any(|s| nested(s, path))) {
      return unsupported("merge` that only moves the branch forward, over a staged file where it has a directory, or the other way");
    }
    let mut in_the_way = Vec::new();
    for (path, entry) in &moved {
      match staged.get(path) {
        Some(staged) if staged == entry => brought_as_staged.push(path.clone()),
        Some(_) => in_the_way.push(String::from_utf8_lossy(path).into_owned()),
        None => {}
      }
    }
    // A file the move takes away whose removal is staged, and that is still on disk, is a file
    // Git does not track, and Git will not remove it (thirty-second round's twin: nv moved, and
    // left it untracked where Git refuses).
    let untracked_removed: Vec<String> = moved
      .iter()
      .filter(|(path, entry)| entry.is_none() && staged.get(path) == Some(&None))
      .filter(|(path, _)| std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path))).is_ok())
      // What the rules leave out Git takes away without a word.
      .filter(|(path, _)| !crate::ignore::is_ignored(&repo.ws.root, path))
      .map(|(path, _)| String::from_utf8_lossy(path).into_owned())
      .collect();
    if in_the_way.is_empty() && !untracked_removed.is_empty() {
      if !quiet(args) {
        println!("Updating {}..{}", &repo.git_oid(&ours)?[..abbrev()], &repo.git_oid(&theirs)?[..abbrev()]);
      }
      return fatal(
        1,
        format!(
          "error: The following untracked working tree files would be removed by merge:\n\t{}\nPlease move or remove them before you merge.\nAborting",
          untracked_removed.join("\n\t")
        ),
      );
    }
    if !in_the_way.is_empty() {
      if !quiet(args) {
        println!("Updating {}..{}", &repo.git_oid(&ours)?[..abbrev()], &repo.git_oid(&theirs)?[..abbrev()]);
      }
      return fatal(
        1,
        format!(
          "error: Your local changes to the following files would be overwritten by merge:\n\t{}\nPlease commit your changes or stash them before you merge.\nAborting",
          in_the_way.join("\n\t")
        ),
      );
    }
  }
  // Git merges into the last commit, not into what has been added since: with anything staged it will not start.
  let staged: Vec<String> = repo.staged().keys().map(|path| String::from_utf8_lossy(path).into_owned()).collect();
  if !staged.is_empty() && !(ahead.contains(&ours) && !has(args, "--no-ff")) {
    // Git sets the state aside before it tries and puts it back after, and putting it back
    // writes a file the index alone has: one staged as new and then removed is there again.
    let back: Vec<(Vec<u8>, Entry)> = repo
      .states()?
      .into_iter()
      .filter(|(_, state)| state.staged() == Some('A') && state.unstaged() == Some('D'))
      .filter_map(|(path, state)| Some((path, state.index?)))
      .collect();
    let changes: Vec<Change> = back.iter().map(|(path, entry)| (path.clone(), Some(*entry))).collect();
    if !back.is_empty() && workspace::blocked(&mut repo.store, &repo.ws, &changes)?.is_empty() {
      workspace::write_entries(&mut repo.store, &repo.ws, &back, |_| None, "merge")?;
    }
    // Named as the changes to the index are, a rename by where it went (thirty-second round: by
    // both of its paths).
    let (lines, _) = status_lines(repo)?;
    let named: Vec<String> = lines
      .iter()
      .filter(|line| line.staged != ' ' && line.staged != 'U')
      .map(|line| String::from_utf8_lossy(&line.path).into_owned())
      .collect();
    // Putting the files back where the last commit has them and then as they were removes the
    // directories that a file gone from them leaves empty, as Git's does.
    for (path, state) in repo.states()? {
      let gone = state.disk.is_none() && (!state.disk_is_index || state.index.is_none());
      if state.head.is_some() && gone && workspace::link_on_the_way(&repo.ws.root, &path).is_none() {
        let mut dir = std::path::Path::new(std::ffi::OsStr::from_bytes(&path)).parent();
        while let Some(at) = dir.filter(|at| !at.as_os_str().is_empty()) {
          if std::fs::remove_dir(repo.ws.root.join(at)).is_err() {
            break;
          }
          dir = at.parent();
        }
      }
    }
    return fatal(
      2,
      format!(
        "error: Your local changes to the following files would be overwritten by merge:\n  {}\nMerge with strategy ort failed.",
        named.join(" ")
      ),
    );
  }
  // Git moves the files and not the branch for an empty message given to a merge that would
  // only move it forward: not done here.
  if ahead.contains(&ours) && !has(args, "--no-ff") && given_message(args).is_some_and(|given| given.is_empty()) {
    return unsupported("merge -m ''` that only moves the branch forward (Git moves the files and not the branch)");
  }
  if ahead.contains(&ours) && !has(args, "--no-ff") {
    // Nothing of ours that they lack: the branch just moves to where they are. What was staged
    // as they have it is, once there, no longer a difference from HEAD, and is left on disk as
    // it is, edited or not, as by a switch (twenty-first round: an edit on top was refused as a
    // change in the way).
    let mut planned = match workspace::switch_plan(&mut repo.store, &repo.ws, theirs, &[], &brought_as_staged, "merge") {
      Ok(planned) => planned,
      Err(refusal) => {
        // Git says where it is going before it finds what is in the way.
        if !quiet(args) {
          println!("Updating {}..{}", &repo.git_oid(&ours)?[..abbrev()], &repo.git_oid(&theirs)?[..abbrev()]);
        }
        // In merge's words, which a checkout's are written in (seventy-first round).
        let untracked = (
          "The following untracked working tree files would be overwritten by checkout:",
          "\nPlease move or remove them before you switch branches.",
        );
        let refusal = if let Some(paths) =
          refusal.strip_prefix("Your local changes to the following files would be overwritten by checkout:")
        {
          format!(
            "Your local changes to the following files would be overwritten by merge:{paths}\nPlease commit your changes or stash them before you merge."
          )
        } else if let Some(paths) = refusal.strip_prefix(untracked.0).and_then(|rest| rest.strip_suffix(untracked.1)) {
          format!(
            "The following untracked working tree files would be overwritten by merge:{paths}\nPlease move or remove them before you merge."
          )
        } else {
          refusal
        };
        return fatal(1, format!("error: {refusal}\nAborting"));
      }
    };
    // Nor does it take away the directory it was run in (twenty-seventh round).
    if let Some(here) = written_where_run(repo, &planned) {
      if !quiet(args) {
        println!("Updating {}..{}", &repo.git_oid(&ours)?[..abbrev()], &repo.git_oid(&theirs)?[..abbrev()]);
      }
      return fatal(1, format!("error: Refusing to remove the current working directory:\n\t{here}\n\nAborting"));
    }
    if !brought_as_staged.is_empty() {
      let mut staged = repo.staged();
      staged.retain(|path, _| !brought_as_staged.contains(path));
      planned.meta.push(Repo::staged_noted(&staged));
    }
    planned.refs.extend(repo.advance_noted(Some(ours), theirs)?);
    carry(repo, planned)?;
    if !quiet(args) {
      // A message given for a commit that is not made is said to have been ignored.
      let pulled = PULLING.load(std::sync::atomic::Ordering::Relaxed);
      let ignored = if given_message(args).is_some() && !pulled { " (no commit created; -m option ignored)" } else { "" };
      println!("Updating {}..{}\nFast-forward{ignored}", &repo.git_oid(&ours)?[..abbrev()], &repo.git_oid(&theirs)?[..abbrev()]);
      brought(repo, ours, theirs)?;
    }
    repo.index_written(false)?;
    return Ok(0);
  }
  if has(args, "--ff-only") {
    return no_fast_forward(repo);
  }
  // A merge commit is to be made, or a merge to stop for someone to settle: what the
  // configuration says of either and nv does not speak is refused here, with nothing written.
  if let Some(message) = crate::git::merge_options_failure(&repo.ws.root) {
    return Err(Fail { code: 128, message });
  }
  unspoken_in_a_merge(repo, name)?;
  let (from, our_root, their_root) =
    (root(&mut repo.store, base)?, root(&mut repo.store, Some(ours))?, root(&mut repo.store, Some(theirs))?);
  let our_changes = diff(&mut repo.store, from, our_root)?;
  let mut their_changes: Vec<Change> = diff(&mut repo.store, from, their_root)?;
  // A file gone on both sides is one thing done alike, unless one side moved it and the other did
  // not move it there: Git stops with a conflict (rename/delete, rename/rename) whose entries in
  // the index nv does not keep. Refused, before anything is written (fifteenth round: the merge
  // was made, and the removal or one of the moves was lost). Moves are looked for only then.
  let they_removed: std::collections::HashSet<&Vec<u8>> = their_changes.iter().filter(|(_, e)| e.is_none()).map(|(p, _)| p).collect();
  let gone_on_both: Vec<&Vec<u8>> = our_changes.iter().filter(|(p, e)| e.is_none() && they_removed.contains(p)).map(|(p, _)| p).collect();
  if !gone_on_both.is_empty() {
    let moves = |repo: &mut Repo, to: Option<Id>| -> Res<std::collections::HashMap<Vec<u8>, Vec<u8>>> {
      Ok(between(repo, from, to)?.into_iter().filter_map(|change| Some((change.from?, change.path))).collect())
    };
    let (ours_moved, theirs_moved) = (moves(repo, our_root)?, moves(repo, their_root)?);
    let conflicting = gone_on_both.iter().find(|path| {
      let (ours, theirs) = (ours_moved.get(**path), theirs_moved.get(**path));
      (ours.is_some() || theirs.is_some()) && ours != theirs
    });
    if let Some(path) = conflicting {
      return unsupported(format_args!(
        "merge {name}` (a file moved on one side and removed or moved elsewhere on the other, a conflict nv does not keep: {})",
        String::from_utf8_lossy(path)
      ));
    }
  }
  // A file added on one side to a directory the other side no longer has, having moved files of
  // it elsewhere: Git takes the directory for renamed and stops with a conflict (file location)
  // whose entries in the index nv does not keep. Refused, before anything is written
  // (twenty-fourth round: merged, the file left where the other side had no directory). A
  // directory only removed is no rename, and moves are looked for only where one could be.
  if let Some(base_root) = from {
    for (adding, other, other_root) in [(&their_changes, &our_changes, our_root), (&our_changes, &their_changes, their_root)] {
      let mut moved: Option<Vec<(Vec<u8>, Vec<u8>)>> = None;
      for (path, entry) in adding.iter() {
        if entry.is_none() || crate::manifest::lookup(&mut repo.store, base_root, path)?.is_some() {
          continue;
        }
        let mut dir = path.as_slice();
        while let Some(cut) = dir.iter().rposition(|&b| b == b'/') {
          dir = &dir[..cut];
          let was_dir = crate::manifest::lookup(&mut repo.store, base_root, dir)?.is_some_and(|e| e.is_dir());
          let gone = match other_root {
            Some(root) => crate::manifest::lookup(&mut repo.store, root, dir)?.is_none(),
            None => true,
          };
          let below = |p: &[u8]| p.len() > dir.len() && p.starts_with(dir) && p[dir.len()] == b'/';
          if !was_dir || !gone || !other.iter().any(|(p, e)| e.is_none() && below(p)) {
            continue;
          }
          if moved.is_none() {
            moved = Some(between(repo, from, other_root)?.into_iter().filter_map(|change| Some((change.from?, change.path))).collect());
          }
          if moved.as_ref().is_some_and(|moved| moved.iter().any(|(was, now)| below(was) && !below(now))) {
            return unsupported(format_args!(
              "merge {name}` (a file added on one side to a directory the other side moved, a conflict nv does not keep: {})",
              String::from_utf8_lossy(path)
            ));
          }
        }
      }
    }
  }
  // What both did alike needs doing once.
  their_changes.retain(|change| !our_changes.contains(change));
  let nested = |a: &[u8], b: &[u8]| {
    (a.len() > b.len() && a.starts_with(b) && a[b.len()] == b'/') || (b.len() > a.len() && b.starts_with(a) && b[a.len()] == b'/')
  };
  if let Some((path, _)) = their_changes.iter().find(|(theirs, _)| our_changes.iter().any(|(ours, _)| nested(ours, theirs))) {
    return unsupported(format_args!("merge {name}` (a file on one side is a directory on the other: {})", String::from_utf8_lossy(path)));
  }
  // What both did differently to one file is merged within the file, where the changes are clear of each other.
  // `marked`: files whose changes met, with both sides' lines left in them.
  let (mut conflicts, mut merged_within) = (Vec::new(), Vec::new());
  let mut marked: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
  // The mode each of them is written with: the one the merge gives the file, as Git writes it.
  let mut marked_mode: std::collections::HashMap<Vec<u8>, u32> = std::collections::HashMap::new();
  // Files not merged line by line, changed on both sides: ours stays, and the file is to settle.
  let mut kept_whole: Vec<Vec<u8>> = Vec::new();
  // What merged cleanly, stored only once nothing is left to refuse the merge for (thirty-first
  // round: a merge refused for a conflict nv does not keep had appended the merged files).
  let mut merged_bytes: Vec<(Vec<u8>, Id)> = Vec::new();
  for (path, theirs) in &mut their_changes {
    let Some((_, ours)) = our_changes.iter().find(|(p, _)| p == path) else { continue };
    let base = match from {
      Some(root) => crate::manifest::lookup(&mut repo.store, root, path)?,
      None => None,
    };
    let regular = |e: &Entry| e.mode == 0o100644 || e.mode == 0o100755;
    let merged = match (base, *ours, *theirs) {
      (Some(base), Some(ours), Some(theirs)) if regular(&base) && regular(&ours) && regular(&theirs) => {
        let (b, o, t) = (repo.blob(&base.id)?, repo.blob(&ours.id)?, repo.blob(&theirs.id)?);
        let binary = textdiff::binary(&b) || textdiff::binary(&o) || textdiff::binary(&t);
        // The mode goes with whichever side changed it.
        let mode = if ours.mode != base.mode { ours.mode } else { theirs.mode };
        // A driver the configuration defines is given the file whatever it holds, as Git gives it.
        let how = crate::drivers::merge_of(&repo.ws.root, path);
        let driven = matches!(how, crate::union::Merge::Driver(ref d) if crate::drivers::command(&repo.ws.root, d).is_some());
        // A side that changed the mode alone takes the other's content, as Git's merge does
        // before it looks at what a file holds: nothing to merge and nothing said (twentieth round:
        // a binary file conflicted).
        let content = if ours.id == theirs.id || base.id == ours.id {
          Some(t.to_vec())
        } else if base.id == theirs.id {
          Some(o.to_vec())
        } else if let Some(message) = crate::git::merge_driver_failure(&repo.ws.root) {
          // Git reads what its merge drivers are when it first merges a file's content, and dies
          // there of one set without a value, before anything of the merge is written
          // (twenty-ninth round: nv merged).
          return Err(Fail { code: 128, message });
        } else if (binary && !driven) || how == crate::union::Merge::Binary {
          // What holds no lines, or is said not to be merged (`-merge`, `binary`, `merge=binary`):
          // Git keeps ours in the file and leaves the path to be settled.
          merged_within.push(path.clone());
          kept_whole.push(path.clone());
          marked.push((path.clone(), o.to_vec()));
          marked_mode.insert(path.clone(), mode);
          continue;
        } else {
          merged_within.push(path.clone());
          // A driver that was killed said nothing of the file, and Git's merge fails as a whole:
          // exit 2, with nothing of the merge left (thirteenth round: 128 here).
          let merged = crate::drivers::merge_file(&repo.ws.root, path, &b, &o, &t, ["merged common ancestors", "HEAD", name]);
          let (bytes, settled) = match merged {
            Err(why) if crate::drivers::was_killed(&why) => {
              return Err(Fail {
                code: 2,
                message: format!("error: {why}\nerror: failed to execute internal merge\nMerge with strategy ort failed."),
              });
            }
            other => other?,
          };
          if !settled {
            marked.push((path.clone(), bytes));
            marked_mode.insert(path.clone(), mode);
            continue;
          }
          Some(bytes)
        };
        match content {
          Some(bytes) => {
            let id = crate::store::object_id(Kind::Blob, &bytes);
            merged_bytes.push((bytes, ours.id));
            Some(Entry { mode, id })
          }
          None => None,
        }
      }
      _ => None,
    };
    match merged {
      Some(entry) => *theirs = Some(entry),
      None => conflicts.push(String::from_utf8_lossy(path).into_owned()),
    }
  }
  if !conflicts.is_empty() {
    // Only lines that met within a text file can be left for someone to settle.
    return unsupported(format_args!("merge {name}` (a conflict that is not between lines of text: {})", conflicts.join(", ")));
  }
  // Git records what met and settles it as it was settled before (`rerere`), which nv does not:
  // a merge that stops is refused there, before anything is written.
  if !marked.is_empty() && rerere_enabled(&repo.ws.root) {
    return unsupported(format_args!("merge {name}` (rerere.enabled is set: Git would record the conflict, or settle it as before)"));
  }
  // Stored where the merge writes its first file, past the last refusal: a merge refused for a
  // change here in the way stored them all the same (a review of the thirty-first round's pull
  // request), and a store keeps what it was handed once it is let go.
  let mut merged_bytes = Some(merged_bytes);
  let mut store_merged = |store: &mut Store| -> Res<()> {
    for (bytes, like) in merged_bytes.take().unwrap_or_default() {
      store.put(Kind::Blob, &bytes, Some(like))?;
    }
    Ok(())
  };
  // Git says so for each file it had to merge, whether or not it was asked to be quiet; once it
  // knows the merge can be made, and not when it refuses to start.
  let say_merged = || {
    for path in &merged_within {
      if kept_whole.contains(path) {
        out(&[b"warning: Cannot merge binary files: ".as_slice(), path.as_slice(), format!(" (HEAD vs. {name})\n").as_bytes()].concat());
      }
      // The names as they are: Git quotes none of them here (thirteenth round).
      out(&[b"Auto-merging ".as_slice(), path.as_slice(), b"\n"].concat());
      if marked.iter().any(|(p, _)| p == path) {
        out(&[b"CONFLICT (content): Merge conflict in ".as_slice(), path.as_slice(), b"\n"].concat());
      }
    }
  };
  // What came out as ours already is no change to us.
  their_changes.retain(|change| !our_changes.contains(change));
  let into = into_branch(&repo.ws.root, repo.branch().as_deref());
  // A name is merged as what Git finds it to be: a tag (an annotated one brings its message), a
  // branch, a branch of origin's as fetched; anything else, an id or a step back, is a commit
  // (third pass: `tags/v1` and `remotes/origin/dev` were commits).
  let found = if name.contains(['^', '~']) { None } else { repo.named(name) };
  let as_tag = match found {
    Some((Named::Tag, tag)) => match tag {
      tag if repo.store.kind_of(&tag)? == Some(Kind::Tag) => {
        let bytes = repo.store.get(&tag)?.ok_or_else(|| "a tag is missing from the store".to_string())?;
        let text = String::from_utf8_lossy(crate::git::tag_parts(&bytes)?.1).into_owned();
        let said = text.split_once("\n\n").map_or("", |(_, message)| message).trim_end_matches(GIT_BLANK).to_string();
        Some(if said.is_empty() { format!("Merge tag '{name}'{into}") } else { format!("Merge tag '{name}'{into}\n\n{said}") })
      }
      _ => Some(format!("Merge tag '{name}'{into}")),
    },
    _ => None,
  };
  let kind = match found {
    Some((Named::Remote, _)) => "remote-tracking branch",
    Some((Named::Branch, _)) => "branch",
    _ => "commit",
  };
  // `<branch>^…` or `<branch>~<n>` of a branch here is that branch, as Git names it: its "early
  // part" where the steps go back at all (twenty-second round: "Merge commit 'side~1'").
  let early = || -> Option<String> {
    let carets = name.len() - name.trim_end_matches('^').len();
    let (cut, early) = if carets > 0 {
      (carets, true)
    } else {
      let at = name.rfind('~')?;
      let digits = &name[at + 1..];
      if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
      }
      (name.len() - at, digits.is_empty() || digits.bytes().any(|b| b != b'0'))
    };
    let stem = &name[..name.len() - cut];
    matches!(repo.named(stem), Some((Named::Branch, _)))
      .then(|| format!("Merge branch '{stem}'{}{into}", if early { " (early part)" } else { "" }))
  };
  let message = given_message(args)
    .or(as_tag)
    .or_else(|| if found.is_none() { early() } else { None })
    .unwrap_or_else(|| format!("Merge {kind} '{name}'{into}"));
  if !marked.is_empty() {
    // The merge stops here: what could be merged is in the files and in the index, and the
    // rest is in the files for someone to settle, add and commit.
    their_changes.retain(|(path, _)| !marked.iter().any(|(p, _)| p == path));
    // A file that keeps ours whole (binary, `-merge`) is no file to write: Git leaves what is on
    // disk as it was, a removal not staged included (fortieth round: nv wrote ours back over it,
    // or by rules that would write it otherwise now).
    let index = repo.ws.load_index();
    let unwritten: std::collections::HashSet<&Vec<u8>> = marked
      .iter()
      .filter(|(path, bytes)| {
        let mode = marked_mode.get(path).copied().unwrap_or(0o100644);
        kept_whole.contains(path)
          && index.get(path).is_some_and(|known| known.entry == Entry { mode, id: crate::store::object_id(Kind::Blob, bytes) })
      })
      .map(|(path, _)| path)
      .collect();
    drop(index);
    let written = || marked.iter().filter(|(path, _)| !unwritten.contains(path));
    let states = repo.states_of_tracked()?;
    let touched = their_changes.iter().map(|(p, _)| p).chain(written().map(|(p, _)| p));
    let in_the_way: Vec<String> =
      touched.filter(|p| overwrites_in(&repo.ws.root, &states, p)).map(|p| String::from_utf8_lossy(p).into_owned()).collect();
    if !in_the_way.is_empty() {
      return fatal(
        2,
        format!(
          "error: Your local changes to the following files would be overwritten by merge:\n\t{}\nPlease commit your changes or stash them before you merge.\nAborting\nMerge with strategy ort failed.",
          in_the_way.join("\n\t")
        ),
      );
    }
    // What nv does not track, in the way of their files and of the ones with both versions in
    // them alike: found before the first is written.
    let mut writes = their_changes.clone();
    writes.extend(written().map(|(path, bytes)| {
      let mode = marked_mode.get(path).copied().unwrap_or(0o100644);
      (path.clone(), Some(Entry { mode, id: crate::store::object_id(Kind::Blob, bytes) }))
    }));
    let blocking = workspace::blocked(&mut repo.store, &repo.ws, &writes)?;
    if !blocking.is_empty() {
      return untracked_stop_a_merge(&blocking);
    }
    say_merged();
    store_merged(&mut repo.store)?;
    // Their files, the ones with both versions in them, and Git's state of a merge that stopped:
    // one move, the workspace's commit and its index left where they are.
    let mut planned = stopped_merge(repo, &their_changes)?;
    for (path, bytes) in written() {
      let id = repo.store.put(Kind::Blob, bytes, None)?;
      let was = repo.ws.load_index().get(path).map(|known| (known.entry.mode, known.entry.id));
      let mode = marked_mode.get(path).copied().unwrap_or(0o100644);
      planned.files.push((path.clone(), was, workspace::Becomes::Bytes(Entry { mode, id })));
    }
    repo.store.flush()?;
    // The message its commit will carry, should nobody give another: Git notes what conflicted.
    // Each name as it is, every line of it commented, as Git comments what it adds
    // (twenty-seventh round: a name with a newline in it was left half uncommented).
    // By `core.commentChar`, and after Git's scissors where `commit.cleanup` is `scissors` and the
    // merge was not told to leave the editor out (Git asks as if it might run one: twenty-ninth
    // round, neither was followed).
    let mark = comment_string(&repo.ws.root);
    let mut noted = Vec::new();
    for (path, _) in &marked {
      let mut line = b"\t".to_vec();
      line.extend_from_slice(path);
      for part in line.split(|&byte| byte == b'\n') {
        noted.extend_from_slice(mark.as_bytes());
        if !part.is_empty() && part[0] != b'\t' {
          noted.push(b' ');
        }
        noted.extend_from_slice(part);
        noted.push(b'\n');
      }
    }
    let said = if message.is_empty() { String::new() } else { format!("{}\n", message.trim_end_matches(GIT_BLANK)) };
    let scissors = !has(args, "--no-edit")
      && crate::git::configured(&repo.ws.root, "commit", "cleanup", || repo.config("commit.cleanup")).as_deref() == Some("scissors");
    let cut = if scissors {
      let m = &mark;
      format!(
        "\n{m} ------------------------ >8 ------------------------\n{m} Do not modify or remove the line above.\n{m} Everything below it will be ignored.\n{m}"
      )
    } else {
      String::new()
    };
    let gap = if said.is_empty() && cut.is_empty() { "" } else { "\n" };
    let mut merging = format!("{}\n{said}{cut}{gap}{mark} Conflicts:\n", hex(&theirs)).into_bytes();
    merging.extend_from_slice(&noted);
    planned.meta.push(("git-merge".to_string(), Some(merging)));
    planned.meta.extend(repo.unmerged_noted(&marked.iter().map(|(path, _)| path.clone()).collect()));
    carry(repo, planned)?;
    println!("Automatic merge failed; fix conflicts and then commit the result.");
    repo.index_written(false)?;
    return Ok(1);
  }
  // A tracked file the merge has to write that was changed here and not committed: Git will not
  // start. An untracked one in the way is the next check's.
  let states = repo.states_of_tracked()?;
  // And one that may not be read, that the file system says was changed (fifty-seventh round: it
  // was left out of the look and written over).
  let index = repo.ws.load_index();
  let in_the_way: Vec<String> = their_changes
    .iter()
    .map(|(p, _)| p)
    .filter(|p| overwrites_in(&repo.ws.root, &states, p) || workspace::unreadable_and_changed(&repo.ws, &index, p))
    .map(|p| String::from_utf8_lossy(p).into_owned())
    .collect();
  if !in_the_way.is_empty() {
    return fatal(
      2,
      format!(
        "error: Your local changes to the following files would be overwritten by merge:\n\t{}\nPlease commit your changes or stash them before you merge.\nAborting\nMerge with strategy ort failed.",
        in_the_way.join("\n\t")
      ),
    );
  }
  // A message given that is nothing once cleaned: the merge is made in the files and the index,
  // and left for a commit to complete, as Git leaves it (fourth pass: it was committed empty).
  if given_message(args).is_some_and(|given| given.is_empty()) {
    let blocking = workspace::blocked(&mut repo.store, &repo.ws, &their_changes)?;
    if !blocking.is_empty() {
      return untracked_stop_a_merge(&blocking);
    }
    say_merged();
    store_merged(&mut repo.store)?;
    let mut planned = stopped_merge(repo, &their_changes)?;
    planned.meta.push(("git-merge".to_string(), Some(format!("{}\n\n", hex(&theirs)).into_bytes())));
    carry(repo, planned)?;
    return fatal(1, "error: Empty commit message.\nNot committing merge; use 'git commit' to complete the merge.");
  }
  let blocking = workspace::blocked(&mut repo.store, &repo.ws, &their_changes)?;
  if !blocking.is_empty() {
    return untracked_stop_a_merge(&blocking);
  }
  let mut planned = match workspace::apply_plan(&mut repo.store, &repo.ws, &their_changes, "merge", true) {
    Ok(planned) => planned,
    Err(refusal) => return fatal(1, format!("error: {refusal}\nAborting")),
  };
  if let Some(here) = written_where_run(repo, &planned) {
    return fatal(
      2,
      format!("error: Refusing to remove the current working directory:\n\t{here}\n\nAborting\nMerge with strategy ort failed."),
    );
  }
  say_merged();
  let rest = format!(
    "author {}\ncommitter {}\n\n{}\n",
    identity(repo, "AUTHOR")?,
    identity(repo, "COMMITTER")?,
    message.trim_end_matches(GIT_BLANK)
  )
  .into_bytes();
  store_merged(&mut repo.store)?;
  let id = Commit { parents: vec![ours, theirs], rest, changes: their_changes }.store(&mut repo.store)?;
  utf8_warning(false);
  root_of(&mut repo.store, &id)?;
  repo.store.flush()?;
  // This workspace's own, as every commit it makes is said to be before anything names it
  // (fifty-eighth round: going back to the branch was refused as at a commit it did not make).
  repo.ws.log_commits(&mut repo.store, &[id])?;
  // The commit is stored before the move that names it is noted.
  planned.head = Some(id);
  planned.refs.extend(repo.advance_noted(Some(ours), id)?);
  carry(repo, planned)?;
  if !quiet(args) {
    println!("Merge made by the 'ort' strategy.");
    brought(repo, ours, id)?;
  }
  repo.index_written(false)?;
  Ok(0)
}

/// A merge that stops, as a move: their files written (what goes, first), and staged as they have
/// them; the workspace's commit and its index stay where they are.
fn stopped_merge(repo: &mut Repo, their_changes: &[Change]) -> Res<workspace::Move> {
  let mut staged = repo.staged();
  let index = repo.ws.load_index();
  let mut planned = workspace::Move { command: "merge".to_string(), keep_index: true, ..workspace::Move::default() };
  for (path, entry) in their_changes {
    staged.insert(path.clone(), *entry);
    let was = index.get(path).map(|known| (known.entry.mode, known.entry.id));
    planned.files.push((path.clone(), was, entry.map_or(workspace::Becomes::Gone, workspace::Becomes::File)));
  }
  planned.meta.push(Repo::staged_noted(&staged));
  Ok(planned)
}

/// `git merge --abort`, which is Git's `reset --merge`: the files the merge wrote, and what was
/// added since, go back to HEAD. A file the merge did not touch keeps what was done to it and not
/// added: the merge would not have started over an edit to a file it had to write.
fn abort_merge(mut repo: Repo) -> Res<i32> {
  let staged = repo.staged();
  // An abort cut short is finished: what it was putting back, and what it was removing, are
  // what it noted, whatever of the merge's state it had let go of (ninety-first round).
  let noted = std::fs::read_to_string(workspace::aborting(&repo.ws)).unwrap_or_default();
  let noted_as = |kind: &str| -> Vec<Vec<u8>> { noted.lines().filter_map(|line| line.strip_prefix(kind)).filter_map(unhex).collect() };
  let mut paths: Vec<Vec<u8>> = staged.keys().cloned().chain(repo.unmerged()).chain(noted_as("p ")).collect();
  paths.sort();
  paths.dedup();
  let (found, _) = workspace::status(&repo.ws, workspace::Look::Everywhere)?;
  let states = repo.states_of(found.clone(), &[Vec::new()])?;
  // A file the merge staged and that was edited since: Git's `reset --merge` will not write over
  // it, and names the first of the last commit's files, else the first of the others (twentieth
  // round: nv put them back and the edits were gone). One the merge left both sides in is the
  // merge's to put back, whatever it holds; one that is gone has nothing to lose.
  // So is one a file now stands in the place of a directory of: Git cannot tell what it holds
  // (twenty-seventh round: nv went on and the merge was gone).
  let unlookable = |path: &[u8]| {
    std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path)))
      .is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound)
  };
  let edited = |in_head: bool| {
    paths.iter().find(|path| {
      states.get(*path).is_some_and(|state| {
        !state.unmerged
          && state.head.is_some() == in_head
          && state.staged().is_some()
          && (matches!(state.unstaged(), Some('M' | 'T')) || (state.index.is_some() && unlookable(path)))
      })
    })
  };
  if let Some(path) = edited(true).or_else(|| edited(false)) {
    return fatal(
      128,
      format!(
        "error: Entry '{}' not uptodate. Cannot merge.\nfatal: Could not reset index file to revision 'HEAD'.",
        String::from_utf8_lossy(path)
      ),
    );
  }
  let mut going: Vec<Vec<u8>> =
    paths.iter().filter(|path| states.get(*path).is_some_and(|state| state.head.is_none() && state.staged().is_some())).cloned().collect();
  going.extend(noted_as("g ").into_iter().filter(|path| states.get(path).is_some_and(|state| state.head.is_none())));
  going.sort();
  going.dedup();
  // Only what the abort puts back is written: a file the merge did not touch is left as it is on
  // disk, gone or not (twenty-seventh round: a directory of one, made a file, was taken to be in
  // the way of writing it back).
  let written: Vec<_> = found.iter().filter(|(path, ..)| paths.binary_search(path).is_ok()).cloned().collect();
  let mut blocking = workspace::hard_reset_blocked(&mut repo.store, &repo.ws, repo.ws.head, &going, &written)?;
  // A file the index let go of and the commit has, on disk now: Git takes it for the user's, not the
  // merge's, and will not write the commit's over it whatever it holds.
  for path in &paths {
    let let_go = states.get(path).is_some_and(|state| state.head.is_some() && state.index.is_none() && !state.unmerged);
    if let_go && std::fs::symlink_metadata(repo.ws.root.join(std::ffi::OsStr::from_bytes(path))).is_ok() {
      blocking.push(String::from_utf8_lossy(path).into_owned());
    }
  }
  blocking.sort();
  if let Some(first) = blocking.first() {
    return fatal(
      128,
      format!(
        "error: Untracked working tree file '{first}' would be overwritten by merge.\nfatal: Could not reset index file to revision 'HEAD'."
      ),
    );
  }
  // What the abort writes over or removes is recorded first, settling work and all: nv removes
  // only what it can give back (forty-third round: a file being settled was put back as the last
  // commit has it, and the settling was in no state).
  let kept: Vec<(Vec<u8>, workspace::Kept)> = paths
    .iter()
    .filter_map(|path| {
      states.get(path).and_then(|state| state.disk.clone()).map(|(mode, bytes)| (path.clone(), workspace::Kept::Bytes(mode, bytes)))
    })
    .collect();
  workspace::keep_aside(&mut repo.store, &repo.ws, kept, crate::AUTHOR, "what was on disk before `git merge --abort`")?;
  let note: String =
    paths.iter().map(|path| format!("p {}\n", hex(path))).chain(going.iter().map(|path| format!("g {}\n", hex(path)))).collect();
  crate::write_whole(&workspace::aborting(&repo.ws), note)?;
  crate::limits::die_at("abort-noted");
  for path in &going {
    workspace::unplace(&repo.ws.root, path);
  }
  repo.set_staged(&Staged::new())?;
  crate::limits::die_at("abort-staging-let-go");
  repo.end_merge();
  crate::limits::die_at("abort-merge-ended");
  if !paths.is_empty() {
    workspace::restore(&mut repo.store, &repo.ws, &paths)?;
  }
  let _ = std::fs::remove_file(workspace::aborting(&repo.ws));
  Ok(0)
}

/// What a merge brought into the branch: the files that changed between where it was and where it is.
fn brought(repo: &mut Repo, was: Id, now: Id) -> Res<()> {
  // Not with `merge.stat` (or its older name `merge.diffstat`) false (thirtieth round: printed),
  // read as Git 2.56 reads it: a word of a boolean, and anything else is the stat (`0k` too).
  let stat = crate::git::config_last(&repo.ws.root, &["merge.stat", "merge.diffstat"]);
  if stat.is_some_and(|value| crate::gitconfig::bool_text(Some(value.as_bytes())) == Some(false)) {
    return Ok(());
  }
  let (from, to) = (root_of(&mut repo.store, &was)?, root_of(&mut repo.store, &now)?);
  let changed = between(repo, from, to)?;
  out(diffstat(&changed).as_bytes());
  out(file_notes(&changed).as_bytes());
  Ok(())
}

/// Git's warning of a name that is more than one thing, once for a name however often a command
/// looks it up (fourth pass: `diff` said it three times). Whether this was the first time.
fn ambiguous(name: &str) -> bool {
  static SAID: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
  let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
  let first = !said.iter().any(|n| n == name);
  if first {
    eprintln!("warning: refname '{name}' is ambiguous.");
    said.push(name.to_string());
  }
  first
}

/// What Git says after that warning where the name is forty hex digits.
const REF_NAMED_AS_AN_ID: &str = "Git normally never creates a ref that ends with 40 hex characters
because it will be ignored when you just specify 40-hex. These refs
may be created by mistake. For example,

  git switch -c $br $(git rev-parse ...)

where \"$br\" is somehow empty and a 40-hex ref is created. Please
examine these refs and maybe delete them. Turn this message off by
running \"git config advice.objectNameWarning false\"";

/// The keys `nv git config` sets: who commits, and Git's merge drivers (`merge.<name>.name`,
/// `merge.<name>.driver`), which a merge of a path whose attributes name one runs.
impl Repo {
  /// What Git 2.56 adds to its refusal of a branch's name, unless `advice.refSyntax` is off.
  fn ref_syntax_hint(&self) -> &'static str {
    match advised(self, "refSyntax") {
      true => "\nhint: See 'git help check-ref-format'\nhint: Disable this message with \"git config set advice.refSyntax false\"",
      false => "",
    }
  }
}

/// Whether Git's configuration leaves a hint on (`advice.<name>`, on unless set to false).
fn advised(repo: &Repo, name: &str) -> bool {
  let key = format!("advice.{name}");
  let value = crate::git::configured(&repo.ws.root, "advice", name, || repo.config(&key));
  // As Git reads a boolean: `0k` is false too (thirtieth round).
  !value.is_some_and(|value| crate::git::config_bool(&value) == Some(false))
}

fn settable(key: &str) -> bool {
  matches!(key, "user.name" | "user.email")
    || key.eq_ignore_ascii_case("core.hooksPath")
    || key.split_once('.').is_some_and(|(section, name)| {
      section.eq_ignore_ascii_case("advice") && !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric())
    })
    || key.strip_prefix("alias.").is_some_and(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
    || key
      .strip_prefix("merge.")
      .and_then(|rest| rest.rsplit_once('.'))
      .is_some_and(|(name, field)| !name.is_empty() && !name.contains(['\n', '=']) && matches!(field, "name" | "driver"))
}

/// Whether two keys of Git's configuration are one: a section's name and a variable's are the
/// same in any case, the name between them (`merge.<name>.driver`) only as it is written.
fn same_key(a: &str, b: &str) -> bool {
  let parts = |key: &str| {
    let (section, rest) = key.split_once('.').unwrap_or((key, ""));
    let (middle, name) = rest.rsplit_once('.').map_or(("", rest), |(middle, name)| (middle, name));
    (section.to_string(), middle.to_string(), name.to_string())
  };
  let ((sa, ma, na), (sb, mb, nb)) = (parts(a), parts(b));
  sa.eq_ignore_ascii_case(&sb) && ma == mb && na.eq_ignore_ascii_case(&nb)
}

/// `config --unset <key>`: the key taken out of the workspace's own configuration, however often
/// it was set there. Git's exit 5 where it is not set, and then the file is not written.
fn unset(repo: &Repo, args: &[&str]) -> Res<i32> {
  if has(args, "--get") {
    return fatal(129, "error: only one action at a time");
  }
  let key = match positional("config", args)[..] {
    [key] if settable(key) => key,
    [key] => return unsupported(format_args!("config --unset {key}")),
    [_, _] => return unsupported("config --unset` of the values that match a pattern"),
    _ => return fatal(129, "error: wrong number of arguments, should be from 1 to 2"),
  };
  let path = repo.meta("git-config");
  let text = std::fs::read_to_string(&path).unwrap_or_default();
  let kept: Vec<&str> = text.lines().filter(|l| !l.split_once('=').is_some_and(|(k, _)| same_key(k, key))).collect();
  if kept.len() == text.lines().count() {
    return Ok(5);
  }
  crate::write_whole(&path, kept.iter().map(|l| format!("{l}\n")).collect::<String>())?;
  Ok(0)
}

fn config(repo: Repo, args: &[&str]) -> Res<i32> {
  // The forms a Git later than 2.43 names in its hints (`config set <key> <value>`, `config get
  // <key>`, `config unset <key>`) are the older ones under other words: no key is one word, so
  // none of the three is ever a key. Mixed with the older actions, they are not spoken.
  if let Some(verb) = positional("config", args).first().copied().filter(|v| matches!(*v, "set" | "get" | "unset")) {
    if has(args, "--get") || has(args, "--unset") {
      return unsupported(format_args!("config {}", args.join(" ")));
    }
    let mut rest: Vec<&str> = Vec::with_capacity(args.len());
    let mut taken = false;
    for arg in args {
      if !taken && *arg == verb {
        taken = true;
        continue;
      }
      rest.push(arg);
    }
    let keys = positional("config", &rest).len();
    return match (verb, keys) {
      ("set", 2) | ("get", 1) => config(repo, &rest),
      ("unset", 1) => {
        rest.insert(0, "--unset");
        unset(&repo, &rest)
      }
      _ => unsupported(format_args!("config {}", args.join(" "))),
    };
  }
  if has(args, "--unset") {
    return unset(&repo, args);
  }
  match positional("config", args)[..] {
    // What is set here, or where Git would look next: the environment above it, the user's below.
    // A key given without a value is an empty line, as Git prints it.
    [key] => match crate::git::config_key(key).and_then(|(section, name)| {
      crate::git::configured_as_given(&repo.ws.root, &section, name, || repo.config(key).or_else(|| written_by_init(key)))
    }) {
      Some(value) => println!("{}", value.unwrap_or_default()),
      None => return Ok(1),
    },
    // A value is kept as one line of `key=value`: a line break in it would end that line and
    // begin another key's (dogfooding: an alias set `user.email`, and could set a driver).
    [key, value] if !has(args, "--get") && settable(key) && value.contains(['\n', '\r']) => {
      return unsupported(format_args!("config {key}` of a value of more than one line"));
    }
    [key, value] if !has(args, "--get") && settable(key) => {
      let mut file = std::fs::File::options().append(true).create(true).open(repo.meta("git-config")).map_err(|e| e.to_string())?;
      crate::append_whole(&mut file, format!("{key}={value}\n").as_bytes()).map_err(|e| e.to_string())?;
    }
    [key, _] => {
      return unsupported(format_args!(
        "config {key}` (only user.name, user.email, core.hooksPath, an alias, a merge driver's name and driver, and whether a hint is given (advice.<name>) can be set)"
      ));
    }
    _ => return unsupported(format_args!("config {}", args.join(" "))),
  }
  Ok(0)
}

/// What `git init` writes into a repository's configuration, which a workspace with no Git beside
/// it has as if written (forty-third round: nv answered nothing for each, exit 1).
fn written_by_init(key: &str) -> Option<String> {
  let value = match key.to_ascii_lowercase().as_str() {
    "core.repositoryformatversion" => "0",
    "core.filemode" | "core.logallrefupdates" => "true",
    "core.bare" => "false",
    _ => return None,
  };
  Some(value.to_string())
}

/// Read every object and check it is what its name says; then walk from
/// every ref and check that each commit's parents, trees and files are
/// there. Like Git's, it says nothing when nothing is wrong.
fn fsck(mut repo: Repo) -> Res<i32> {
  let (_, mut wrong) = repo.store.check()?;
  let mut tips: Vec<Id> = Vec::new();
  // A branch names a commit, and one that names anything else is said to, as Git says it, with
  // Git's exit for a wrong ref (a review of the thirty-second round's pull request: once a tag
  // could name a file, a branch that did passed).
  let mut wrong_refs = 0;
  for prefix in ["heads", "tags", "remotes/origin"] {
    for (name, id) in repo.store.refs_under(prefix) {
      if prefix == "heads" && repo.store.kind_of(&id)?.is_some_and(|kind| kind != Kind::Commit) {
        wrong.push(format!("refs/heads/{name}: not a commit"));
        wrong_refs += 1;
      }
      tips.push(id);
    }
  }
  tips.extend(repo.ws.head);
  // A ref, or a tag, may name a tree or a file, as Git's may (thirty-second round: read as a
  // commit, and a sound store called corrupt): its directories are looked through as a commit's.
  let mut dirs: Vec<Id> = Vec::new();
  let mut todo = Vec::new();
  for tip in tips {
    match crate::git::peel(&mut repo.store, tip) {
      Ok(named) => match repo.store.kind_of(&named)? {
        Some(Kind::Tree) => dirs.push(named),
        Some(Kind::Blob) => {}
        _ => todo.push(named),
      },
      Err(e) => wrong.push(format!("tag {}: {e}", hex(&tip))),
    }
  }
  let mut commits = std::collections::HashSet::new();
  let mut trees = std::collections::HashSet::new();
  // Directories first, those of a tree a ref names and then those of each commit in turn, each
  // once however many commits share it.
  loop {
    while let Some(dir) = dirs.pop() {
      if !trees.insert(dir) {
        continue;
      }
      match load(&mut repo.store, &dir) {
        Ok(entries) => {
          for (name, entry) in entries {
            if entry.is_dir() {
              dirs.push(entry.id);
            } else if entry.mode != MODE_GITLINK && !repo.store.contains(&entry.id) {
              wrong.push(format!("missing blob {} ({})", hex(&entry.id), String::from_utf8_lossy(&name)));
            } else if entry.mode == MODE_LINK && repo.store.kind_of(&entry.id)? != Some(Kind::Blob) {
              wrong.push(format!("link {} is not a blob", String::from_utf8_lossy(&name)));
            }
          }
        }
        Err(e) => wrong.push(format!("tree {}: {e}", hex(&dir))),
      }
    }
    let Some(id) = todo.pop() else { break };
    if !commits.insert(id) {
      continue;
    }
    let commit = match Commit::load(&mut repo.store, &id) {
      Ok(commit) => commit,
      Err(e) => {
        wrong.push(format!("commit {}: {e}", hex(&id)));
        continue;
      }
    };
    todo.extend(commit.parents.iter().copied());
    match root_of(&mut repo.store, &id) {
      Ok(root) => dirs.extend(root),
      Err(e) => wrong.push(format!("commit {}: its tree cannot be derived: {e}", hex(&id))),
    }
  }
  for problem in &wrong {
    eprintln!("error: {problem}");
  }
  // As Git's, an exit of 8 says a ref is wrong, 1 anything else, and 9 both.
  Ok(if wrong_refs > 0 { 8 } else { 0 } | if wrong.len() > wrong_refs { 1 } else { 0 })
}

#[cfg(test)]
mod tests {
  use super::*;

  fn check(line: &str) -> std::result::Result<(), i32> {
    let mut words = line.split(' ');
    let command = words.next().unwrap();
    permitted(command, &words.collect::<Vec<_>>()).map_err(|fail| fail.code)
  }

  #[test]
  fn short_options_run_together_are_taken_apart() {
    let split = |command: &str, line: &str| unbundled(command, &line.split(' ').collect::<Vec<_>>()).join(" ");
    assert_eq!(split("commit", "-qa -F -"), "-q -a -F -");
    assert_eq!(split("commit", "-qaF file"), "-q -a -F file");
    assert_eq!(split("commit", "-qmtext"), "-q -m text");
    // As the table has it, and the value after an option that takes one, stay as written.
    assert_eq!(split("commit", "-qam -qa"), "-qam -qa");
    assert_eq!(split("commit", "-m -qa"), "-m -qa");
    assert_eq!(split("log", "-n3 -5 -10"), "-n3 -5 -10");
    // A letter the command does not take leaves the word whole, to be refused as it was written.
    assert_eq!(split("commit", "-qS -m x"), "-qS -m x");
    assert_eq!(split("rm", "-rq -- -qa"), "-r -q -- -qa");
  }

  #[test]
  fn what_is_in_the_table_passes_and_nothing_else_does() {
    for spoken in [
      "init -q -b main repo",
      "init --initial-branch=main",
      "add -A",
      "add -- -a-file-named-like-an-option",
      "commit -q -am message",
      "commit -m -q",
      "log --oneline -n 3",
      "log -n3 --format=%H",
      "log -5",
      "log --pretty=format:%s main",
      "checkout -q -b topic main",
      "checkout -- path",
      "reset --hard HEAD~1",
      "merge --no-ff -m message side",
      "rm -r -q dir",
      "status",
    ] {
      assert_eq!(check(spoken), Ok(()), "{spoken}");
    }
    for refused in [
      "rebase main",
      "frobnicate",
      "status --ignored",
      "log --graph",
      "log --formatted",
      "log -n",
      "log -x5",
      "commit --amend=yes",
      "commit -S",
      "add -p",
      "init --bare",
      "merge --squash side",
      "checkout -B topic",
      "push --force",
      "-C",
    ] {
      assert!(check(refused).is_err(), "{refused}");
    }
    // An option that needs a value and has none is Git's usage error, not ours.
    assert_eq!(check("commit -m"), Err(129));
    assert_eq!(check("rebase"), Err(UNSUPPORTED));
    assert_eq!(check("log --graph"), Err(UNSUPPORTED));
  }

  #[test]
  fn every_spoken_command_is_dispatched() {
    // A command in the table that `run` does not know would be refused only after passing the check.
    // Run where no Git repository is: inside one, Git itself would answer.
    let nowhere = std::env::temp_dir().to_string_lossy().into_owned();
    let at = |args: &[&str]| run(&["-C", &nowhere].iter().chain(args).map(|a| a.to_string()).collect::<Vec<_>>());
    for (name, _) in SPOKEN {
      assert_eq!(at(&[name, "--no-such-option"]), UNSUPPORTED, "{name}");
    }
    assert_eq!(at(&["not-a-command"]), UNSUPPORTED);
  }

  #[test]
  fn paths_are_quoted_as_git_quotes_them() {
    assert_eq!(quoted(b"plain/path.txt", true), b"plain/path.txt");
    assert_eq!(quoted(b"a b", false), b"a b");
    assert_eq!(quoted(b"a b", true), b"\"a b\"");
    assert_eq!(quoted("名".as_bytes(), false), b"\"\\345\\220\\215\"");
    assert_eq!(quoted(b"q\"t\tn\n", false), b"\"q\\\"t\\tn\\n\"");
    assert_eq!(quoted(b"\x07\x08\x0b\x0c\r\x01", false), b"\"\\a\\b\\v\\f\\r\\001\"");
  }
  /// As Git's `repo_find_unique_abbrev_r` reckons it: `msb(count) + 1` bits, halved and rounded up.
  #[test]
  fn ids_are_as_short_as_git_makes_them() {
    for (objects, len) in [(0, 7), (1, 7), (8_191, 7), (16_383, 7), (16_384, 8), (65_535, 8), (65_536, 9), (1 << 20, 11)] {
      assert_eq!(abbrev_for(objects), len, "{objects} objects");
    }
  }

  #[test]
  fn dates_are_written_in_the_zone_they_were_made_in() {
    assert_eq!(date(1_700_000_000, "+0900"), "Wed Nov 15 07:13:20 2023 +0900");
    assert_eq!(date(1_700_000_000, "-0500"), "Tue Nov 14 17:13:20 2023 -0500");
    assert_eq!(date(0, "+0000"), "Thu Jan 1 00:00:00 1970 +0000");
    assert_eq!(date(951_782_400, "+0000"), "Tue Feb 29 00:00:00 2000 +0000");
  }
}
