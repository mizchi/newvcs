//! Working copies: a view of one commit on disk.
//!
//! A workspace holds the files under a set of path prefixes and nothing
//! else. Because a directory's id says everything about what is below it,
//! checking out `packages/core` reads the directories on that path and the
//! files under it, and never looks at the rest of the tree. Because a commit
//! is a list of changes, a workspace can commit without the rest either.
//!
//! Files are not written per workspace. Each blob is materialised once, in
//! the store's `files/` directory, and a workspace gets a copy-on-write
//! clone of it (APFS `clonefile`; a plain copy where that is not available).
//! Ten workspaces of one commit cost the disk of one. `fork` clones a whole
//! workspace the same way, untracked build output included, so a new
//! workspace starts with the caches of the one it came from.
//!
//! Recording and publishing are two things. A `snapshot` records what is on
//! disk as a commit on top of the last one, and is meant to be taken after
//! every step of work; nobody else sees it. A `commit` folds the snapshots
//! since the last published commit into one commit with one message. The
//! snapshots stay in the store, listed in the workspace's operation log.
//!
//! Finding what changed does not read files. The workspace keeps an index of
//! each file's size, modification time and id (`index.rs`); a file whose
//! size and time are as recorded is taken as unchanged. A writer that goes
//! through `record` (an agent's file tool, say) names what it wrote, and a
//! snapshot can then look at those paths alone.

use crate::commit::{Commit, root_of};
use crate::eol::Eols;
pub use crate::index::{Index, Indexed};
use crate::manifest::{Change, Entry, MODE_GITLINK, MODE_LINK, in_view, walk};
use crate::store::{Kind, Store, object_id};
use crate::{Id, Result, hex, unhex};
use std::borrow::Cow;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(crate) const META: &str = ".nv";
/// In a directory's `.nv` while a checkout writes its files there one by one, and until the
/// directory is a workspace.
const CHECKING_OUT: &str = "checking-out";
/// Never tracked: this tool's and Git's own directories, and the usual build output.
/// Never part of a workspace, whatever the ignore rules say.
const SKIPPED: &[&str] = &[META, ".git"];

pub struct Workspace {
  /// A commit was logged since the workspace's file was last written: the next write of it is
  /// durable (`log_commits`).
  pub(crate) published: std::sync::atomic::AtomicBool,
  /// Taken from the copy kept at the last commit, push or sync: the index was written for a
  /// head this workspace no longer names, and vouches for nothing until it is written again.
  pub fell_back: bool,
  pub root: PathBuf,
  pub store: PathBuf,
  /// The last published commit.
  pub base: Option<Id>,
  /// The commit the disk was last recorded as: `base`, or a snapshot on top of it.
  pub head: Option<Id>,
  pub prefixes: Vec<Vec<u8>>,
  /// The server and repository this workspace pushes to, as a URL, and the ref there.
  pub remote: Option<String>,
  pub remote_ref: Option<String>,
  /// The ref's tip when this workspace last looked, and its position in the ref's history.
  pub pushed: Option<Id>,
  pub seq: u64,
  /// The commit the workspace was made at: what it has in common with every
  /// other workspace made from the same history. A ref it starts on a
  /// server holds the commits made since.
  pub start: Option<Id>,
  /// Where a sync found the workspace's commits stand on the ref, below where it last saw the ref
  /// (after a reset below what a sync brought), with where it last saw it and its position. The
  /// sync works from the place found, and while `pushed` is that place, what is written down is
  /// where the workspace last saw the ref: that is what a restore must not go back past
  /// (seventy-first round: a sync stopped after a snapshot of its own wrote the lower place, and
  /// a state from before the sync was gone back to). Never written itself.
  pub(crate) seen_above: Option<(Id, Id, u64)>,
  /// The files an arrival cut short had written, each as it last wrote it, when this command
  /// finished it: a commit made with Git in the window took them in as nv wrote them, and the
  /// arrival that comes after the finish in the same command is not to take them for the
  /// workspace's own work (seventy-eighth round). Never written itself.
  pub(crate) cut_wrote: std::collections::HashMap<Vec<u8>, Option<(u32, Id)>>,
  /// Of that arrival, the tip it was going to and where the workspace stood on the ref before
  /// it (`before-sync`): what it wrote is what that tip has, and what it wrote over is what was
  /// there. Once it had moved the workspace, where the two last agree is its tip, and the version
  /// it wrote over is known from here alone (eightieth round). Never written itself.
  pub(crate) cut_around: Option<(Id, Option<Id>)>,
}

/// A modification time this close to now may be followed by another write
/// in the same tick, which would leave size and time looking unchanged.
const RACY_NANOS: u128 = 20_000_000;

/// How long a time a file system keeps in whole seconds may stand for: the second it names, and on
/// FAT, which keeps times to two seconds, the next one too.
const COARSE_NANOS: u128 = 2_000_000_000;

/// Whether a time is one a file system that keeps whole seconds would give: what it says is only
/// that the moment was somewhere in the `COARSE_NANOS` from it (sixty-sixth round: on ext3 an edit
/// of the same size in the second nv looked was taken as unchanged, and restored over). A time of
/// a finer file system that falls on the second is taken as coarse too: it is only looked at
/// again. Asked of the time a file last changed (`ctime`), which nobody sets: a modification time
/// is set to the second by `touch` and `utime`, and Git judges it as it is.
fn coarse(nanos: u128) -> bool {
  nanos.is_multiple_of(1_000_000_000)
}

/// How long after `nanos` a change may still be given that time, by the file system's clock.
fn tick(nanos: u128) -> u128 {
  if coarse(nanos) { COARSE_NANOS } else { 0 }
}

/// Whether a file last changed at `changed` may change again, by now, with nothing to tell it by:
/// `RACY_NANOS`, and the rest of the tick on a file system that keeps whole seconds (`coarse`,
/// judged by the file's `ctime`).
fn racy(changed: u128, now: u128, coarse: bool) -> bool {
  now.saturating_sub(changed) < RACY_NANOS + if coarse { COARSE_NANOS } else { 0 }
}

/// Whether a change the file system dates `changed` was made by the moment `by`. On a file system
/// that keeps whole seconds, only one dated a whole tick before is.
fn changed_by(changed: u128, by: u128) -> bool {
  changed + tick(changed) <= by
}

/// When a file's bytes or attributes last changed, as the file system keeps it and nobody can set it.
fn ctime_of(meta: &std::fs::Metadata) -> u64 {
  use std::os::unix::fs::MetadataExt;
  (meta.ctime().max(0) as u64).saturating_mul(1_000_000_000).saturating_add(meta.ctime_nsec().max(0) as u64)
}

fn mtime_of(meta: &std::fs::Metadata) -> u128 {
  meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos())
}

pub(crate) fn now_nanos() -> u128 {
  std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

/// `indexed`, for a command of Git's that read the file and staged it as `entry`: noted then, and
/// believed at the commit only where the file is still as noted (`still_as`). Read in a look that
/// began at `began`: a file changed since then may not be what was read, and is looked at again
/// (a reviewer of the pull request: an edit made while `git add` ran was taken as staged, and lost
/// at the commit). No look known (`0`): always in doubt.
pub(crate) fn noted_as_read(path: &Path, entry: Entry, began: u128) -> Indexed {
  let mut known = indexed(path, entry);
  let ctime = u128::from(known.ctime);
  // Changed once the look began; or, on a file system that keeps whole seconds only, in the second
  // it began, which is all such a time can say. A file written just before is what was read.
  if ctime + tick(ctime) >= began {
    known.mtime = 0;
  }
  known
}

/// Whether the file at `path` of the workspace at `root` is, by its size and times, as `known`
/// notes it.
pub(crate) fn still_as(root: &Path, path: &Path, known: &Indexed) -> bool {
  std::fs::symlink_metadata(path).is_ok_and(|meta| unchanged(known, &meta, Ctimes::Noted, modes_trusted(root)))
}

/// The index entry for a file as it is on disk now, known to have this entry.
fn indexed(path: &Path, entry: Entry) -> Indexed {
  match std::fs::symlink_metadata(path) {
    Ok(meta) => indexed_as(&meta, entry),
    Err(_) => Indexed { entry, size: 0, mtime: 0, ctime: 0 },
  }
}

/// `indexed`, from what the file system said of the file at some moment.
fn indexed_as(meta: &std::fs::Metadata, entry: Entry) -> Indexed {
  let (mtime, ctime) = (mtime_of(meta), ctime_of(meta));
  Indexed { entry, size: meta.len(), mtime: noted_mtime(mtime, u128::from(ctime), now_nanos()), ctime }
}

/// The modification time a look notes for a file, or 0 where it is not to be believed: one so
/// recent that another write could have it too, and, on a file system that keeps whole seconds,
/// any time of a file that changed in any way within its tick (sixty-seventh round: a `chmod`
/// moved the ctime to the second and left the mtime old, and an edit of the same size in that
/// second with its mtime put back had all three as noted).
fn noted_mtime(mtime: u128, ctime: u128, now: u128) -> u128 {
  let whole = coarse(ctime);
  if racy(mtime, now, whole) || (whole && racy(ctime, now, true)) { 0 } else { mtime }
}

/// `indexed`, for a file read at or after `began` (nanoseconds since 1970): one the file system says
/// changed since then may have changed after it was read, so its time is not believed and the next
/// look reads it again (twenty-third round: a file saved while a snapshot looked was noted with the
/// time of the save and the bytes from before it, and taken as unchanged from then on).
fn indexed_after(path: &Path, entry: Entry, began: u128) -> Indexed {
  let mut known = indexed(path, entry);
  let ctime = u128::from(known.ctime);
  if ctime + RACY_NANOS + tick(ctime) >= began {
    known.mtime = 0;
  }
  known
}

/// `known`, in doubt where the file changed while it was read (`Looked::in_flux`).
fn noted_unless_in_flux(known: Indexed, in_flux: &std::collections::HashSet<&[u8]>, path: &[u8]) -> Indexed {
  if in_flux.contains(path) { Indexed { mtime: 0, ..known } } else { known }
}

/// A name with its characters composed (NFC): how Git spells a name on a
/// file system that hands names back decomposed.
pub(crate) fn composed(name: &str) -> String {
  use unicode_normalization::UnicodeNormalization;
  name.nfc().collect()
}

pub(crate) fn to_path(bytes: &[u8]) -> PathBuf {
  PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec()))
}

/// Remove a directory that holds nothing but directories that hold nothing.
fn remove_empty(dir: &Path) -> std::io::Result<()> {
  for entry in std::fs::read_dir(dir)? {
    let entry = entry?;
    if !entry.file_type()?.is_dir() {
      return Err(std::io::Error::other(format!("{} is in the way and is not nv's to remove", entry.path().display())));
    }
    remove_empty(&entry.path())?;
  }
  std::fs::remove_dir(dir)
}

/// What stands, in a directory where a file is about to be written, that is not among the files
/// about to be removed: files nv does not track, which no recorded state could give back.
fn in_the_way(root: &Path, changes: &[(Vec<u8>, Option<Entry>)]) -> Vec<Vec<u8>> {
  let leaving: std::collections::HashSet<&[u8]> =
    changes.iter().filter(|(_, entry)| entry.is_none()).map(|(path, _)| path.as_slice()).collect();
  let mut found = Vec::new();
  for (path, _) in changes.iter().filter(|(_, entry)| entry.is_some()) {
    // Seen through a link, it is not in the workspace: the link is what stands there, and the
    // callers judge it. Nothing beyond it is listed (fifty-first round: a restore named the files
    // of a directory outside the workspace as ones to move away).
    if link_on_the_way(root, path).is_some() {
      continue;
    }
    let mut todo = vec![root.join(to_path(path))];
    while let Some(dir) = todo.pop() {
      if !std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
        continue;
      }
      let Ok(listing) = std::fs::read_dir(&dir) else {
        // What cannot be listed cannot be shown to hold nothing.
        found.push(dir.strip_prefix(root).unwrap_or(&dir).as_os_str().as_bytes().to_vec());
        continue;
      };
      for entry in listing.flatten() {
        let full = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
          todo.push(full);
        } else if let Ok(relative) = full.strip_prefix(root)
          && !leaving.contains(relative.as_os_str().as_bytes())
        {
          found.push(relative.as_os_str().as_bytes().to_vec());
        }
      }
    }
  }
  found.sort();
  found
}

/// A path as a message names it: as it is where it is UTF-8, and otherwise quoted with its bytes
/// escaped, as Git prints it, so that the file can be found by what is said (fifty-second round:
/// a byte that is not UTF-8 was replaced by one that is not in the name).
pub(crate) fn shown(path: &[u8]) -> String {
  match std::str::from_utf8(path) {
    Ok(path) => path.to_string(),
    Err(_) => String::from_utf8_lossy(&crate::gitcli::quoted(path, false)).into_owned(),
  }
}

fn shown_all(paths: &[Vec<u8>]) -> Vec<String> {
  paths.iter().map(|path| shown(path)).collect()
}

/// The name of the file the file system is asked with, before the number of the process asking.
const CASE_PROBE: &str = ".nv-case-probe-";

/// Whether the file system `dir` is on takes names that differ in case for one name. Asked of
/// the file system itself, with a file made and looked for under another case.
pub fn folds_names(dir: &Path) -> bool {
  let probe = dir.join(format!("{CASE_PROBE}{}", std::process::id()));
  if std::fs::write(&probe, b"").is_err() {
    return cfg!(target_os = "macos");
  }
  let other = dir.join(format!(".NV-CASE-PROBE-{}", std::process::id()));
  let folds = std::fs::symlink_metadata(&other).is_ok();
  let _ = std::fs::remove_file(&probe);
  folds
}

/// A copy of `from` at `to` that shares its blocks until one of them is
/// written. Whatever is at `to` is replaced.
fn clone_file(from: &Path, to: &Path) -> std::io::Result<()> {
  #[cfg(target_os = "macos")]
  {
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| std::io::Error::other("a path with a NUL byte"));
    let (from_c, to_c) = (c(from)?, c(to)?);
    // SAFETY: both arguments are NUL-terminated paths that outlive the call.
    let clone = || unsafe { libc::clonefile(from_c.as_ptr(), to_c.as_ptr(), 0) } == 0;
    if clone() {
      return Ok(());
    }
    // In a fresh workspace nothing is in the way, so nothing is removed first:
    // only a clone that found something there pays for removing it.
    if std::io::Error::last_os_error().kind() == std::io::ErrorKind::AlreadyExists {
      if std::fs::symlink_metadata(to).is_ok_and(|m| m.is_dir()) {
        // A directory with something in it is somebody's files, and not this function's to remove.
        remove_empty(to)?;
      } else {
        std::fs::remove_file(to)?;
      }
      if clone() {
        return Ok(());
      }
    }
  }
  std::fs::copy(from, to).map(|_| ())
}

/// A copy of a directory and all below it, sharing blocks until either side
/// writes. On APFS this is one call whatever the size of the tree, and far
/// cheaper per file than cloning files one at a time: those calls take
/// turns inside the kernel, about 75 microseconds each.
/// A copy ends with the command that asked for it: one that went on after a kill wrote into a
/// directory the next command was removing, or had taken for its own (twenty-seventh round: the
/// copy of a workspace with its store inside it was not told, and filled the fork to its end).
fn ends_with_us(cp: &mut std::process::Command) {
  #[cfg(target_os = "linux")]
  {
    use std::os::unix::process::CommandExt;
    // A command killed before its child had asked to be told is not told: the child looks,
    // once it has asked, whether the command is still its parent, and does not start the copy
    // for one that is gone (a reviewer of the pull request).
    let asked_by = std::process::id();
    // SAFETY: `prctl` and `getppid` are safe to call between fork and exec, and nothing is
    // allocated there.
    unsafe {
      cp.pre_exec(move || {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 || libc::getppid() as u32 != asked_by {
          return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
        }
        Ok(())
      })
    };
  }
  #[cfg(not(target_os = "linux"))]
  let _ = cp;
}

fn clone_tree(from: &Path, to: &Path) -> std::io::Result<()> {
  #[cfg(target_os = "macos")]
  {
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(|_| std::io::Error::other("a path with a NUL byte"));
    // SAFETY: both arguments are NUL-terminated paths that outlive the call.
    if unsafe { libc::clonefile(c(from)?.as_ptr(), c(to)?.as_ptr(), 0) } == 0 {
      return Ok(());
    }
  }
  // Elsewhere a copy, keeping the times the files were written: the index that comes with the
  // tree knows each file by them, and a copy that changed them would have every file read again.
  // Sharing blocks where the file system can (Btrfs, XFS), as APFS does.
  let mut cp = std::process::Command::new("cp");
  if cfg!(target_os = "linux") {
    cp.args(["-R", "--preserve=mode,timestamps", "--reflink=auto"]);
  } else {
    cp.arg("-Rp");
  }
  cp.arg(from).arg(to);
  copy_with(cp)
}

/// Run `cp`, and where it fails say what it said: one file it may not read is most of what it
/// fails for, and "cp failed" does not say which.
fn copy_with(mut cp: std::process::Command) -> std::io::Result<()> {
  ends_with_us(&mut cp);
  cp.env("LC_ALL", "C");
  let done = cp.stdin(std::process::Stdio::null()).output()?;
  if done.status.success() {
    return Ok(());
  }
  let said = String::from_utf8_lossy(&done.stderr);
  let mut lines = said.lines().filter(|line| !line.trim().is_empty());
  let first = lines.next().unwrap_or("cp failed").to_string();
  let more = lines.count();
  Err(std::io::Error::other(if more > 0 { format!("{first} (and {more} more)") } else { first }))
}

/// The store's files that are only ever appended to, and the indexes of them, which are replaced
/// whole and never written in place: what two stores can have as one file under two names. The
/// segment is last, so that where they are copied none of the others names what it lacks.
#[cfg(target_os = "linux")]
const STORE_LOGS: [&str; 6] = ["objects.idx", "git.idx", "roots.idx", "git.map", "roots.map", "objects.seg"];
/// The store's ready copies of files and trees: made again when they are next needed.
#[cfg(target_os = "linux")]
const STORE_READY: [&str; 2] = ["files", "trees"];

/// One of the store's logs for a fork: a clone where the file system makes them (`true`); else
/// the same file under a second name, which costs nothing and which an append-only file allows
/// (each store takes in what the other appended, as two workspaces on one store do); else a copy.
#[cfg(target_os = "linux")]
fn share_log(from: &Path, to: &Path) -> std::io::Result<bool> {
  use std::os::fd::AsRawFd;
  let cloned = {
    let source = std::fs::File::open(from)?;
    let copy = std::fs::File::options().write(true).create_new(true).open(to)?;
    // SAFETY: both are open files, and the call reads nothing of this process's memory.
    let cloned = unsafe { libc::ioctl(copy.as_raw_fd(), libc::FICLONE as _, source.as_raw_fd()) } == 0;
    if cloned {
      copy.set_permissions(source.metadata()?.permissions())?;
    }
    cloned
  };
  if cloned {
    return Ok(true);
  }
  std::fs::remove_file(to)?;
  if crate::limits::store_copied() {
    return std::fs::copy(from, to).map(|_| false);
  }
  std::fs::hard_link(from, to).or_else(|_| std::fs::copy(from, to).map(|_| ()))?;
  Ok(false)
}

/// `clone_tree` of a workspace that has its store inside it (`.nv/store`), on a file system that
/// may have no clones (mizchi/newvcs#35): everything but the store as before, and of the store
/// its refs copied, its logs shared, and its ready copies only where a copy of them is a clone.
#[cfg(target_os = "linux")]
fn clone_around_store(from: &Path, to: &Path) -> std::io::Result<()> {
  // A directory made here, with the mode of the one it is a copy of; its times are given it
  // once it is filled.
  let made = |from: &Path, to: &Path| -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    std::fs::set_permissions(to, std::fs::metadata(from)?.permissions())
  };
  let timed = |from: &Path, to: &Path| -> std::io::Result<()> {
    let meta = std::fs::metadata(from)?;
    std::fs::File::open(to)?.set_times(std::fs::FileTimes::new().set_accessed(meta.accessed()?).set_modified(meta.modified()?))
  };
  // What is in a directory and passes, copied as `clone_tree` copies: links as links, modes and
  // times kept, blocks shared where they can be.
  let copied = |from: &Path, to: &Path, pass: &dyn Fn(&[u8]) -> bool| -> std::io::Result<()> {
    let mut names: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(from)? {
      let entry = entry?;
      if pass(entry.file_name().as_bytes()) {
        names.push(entry.path());
      }
    }
    for some in names.chunks(256) {
      let mut cp = std::process::Command::new("cp");
      cp.args(["-R", "-P", "--preserve=mode,timestamps", "--reflink=auto", "--"]).args(some).arg(to);
      copy_with(cp)?;
    }
    Ok(())
  };
  let is = |names: &'static [&'static str]| move |name: &[u8]| names.iter().any(|known| name == known.as_bytes());
  let (log, ready) = (is(&STORE_LOGS), is(&STORE_READY));
  let (meta, store) = (Path::new(META), Path::new(META).join("store"));
  made(from, to)?;
  copied(from, to, &|name| name != META.as_bytes())?;
  made(&from.join(meta), &to.join(meta))?;
  copied(&from.join(meta), &to.join(meta), &|name| name != b"store")?;
  made(&from.join(&store), &to.join(&store))?;
  // The refs, and whatever else a store comes to hold, before the logs they name things in.
  copied(&from.join(&store), &to.join(&store), &|name| !log(name) && !ready(name))?;
  let mut clones = false;
  for name in STORE_LOGS {
    let (theirs, ours) = (from.join(&store).join(name), to.join(&store).join(name));
    match std::fs::symlink_metadata(&theirs) {
      Ok(found) if found.is_file() => clones = share_log(&theirs, &ours)?,
      Ok(_) => copied(&from.join(&store), &to.join(&store), &|other| other == name.as_bytes())?,
      Err(_) => {}
    }
  }
  if clones {
    copied(&from.join(&store), &to.join(&store), &ready)?;
  }
  timed(&from.join(&store), &to.join(&store))?;
  timed(&from.join(meta), &to.join(meta))?;
  timed(from, to)
}

/// The top of the workspace a directory is in: itself, as it was given, if
/// it is one; else the nearest directory above that is.
pub fn top_of(dir: &Path) -> Option<PathBuf> {
  if dir.join(META).join("workspace").is_file() {
    return Some(dir.to_path_buf());
  }
  let whole = std::fs::canonicalize(dir).ok()?;
  whole.ancestors().skip(1).find(|above| above.join(META).join("workspace").is_file()).map(Path::to_path_buf)
}

/// The copy of the workspace's file its last durable write left.
const KEPT_WORKSPACE: &str = "workspace.kept";

impl Workspace {
  /// The workspace `dir` is the top of, or is somewhere inside.
  pub fn open(dir: &Path) -> Result<Workspace> {
    let Some(found) = top_of(dir) else { return Err(format!("{} is not a workspace, nor inside one", dir.display())) };
    // Where the workspace is, whatever the directory the command runs in becomes: a command given
    // `.` followed the directory when it was moved for its files and kept the old path for its
    // store, and wrote that path into the moved workspace's file (sixty-fifth round). Named in
    // full, a move is found before anything more is written (`placing`).
    let found = if found.is_relative() { std::path::absolute(&found).map_err(|e| e.to_string())? } else { found };
    let root = found.as_path();
    let mut text =
      crate::taken::read_note(&root.join(META).join("workspace")).ok_or_else(|| format!("{} is not a workspace", root.display()))?;
    // Left empty or cut short by a machine that went down: the copy its last durable write left.
    // The next command finds the head that copy names, or goes back to its last commit kept.
    let mut fell_back = false;
    if !text.lines().any(|line| line.starts_with("store "))
      && let Ok(kept) = std::fs::read_to_string(root.join(META).join(KEPT_WORKSPACE))
      && kept.lines().any(|line| line.starts_with("store "))
    {
      eprintln!(
        "nv: {} was left empty by a machine that went down: the workspace is as it was at its last commit, push or sync",
        root.join(META).join("workspace").display()
      );
      text = kept;
      fell_back = true;
    }
    let mut ws = Workspace {
      published: Default::default(),
      fell_back: false,
      root: root.to_path_buf(),
      store: PathBuf::new(),
      base: None,
      head: None,
      prefixes: Vec::new(),
      remote: None,
      remote_ref: None,
      pushed: None,
      start: None,
      seq: 0,
      seen_above: None,
      cut_wrote: Default::default(),
      cut_around: None,
    };
    ws.fell_back = fell_back;
    for line in text.lines() {
      match line.split_once(' ') {
        // A store inside the workspace is named from the workspace, so that the directory can be moved.
        Some(("store", v)) if Path::new(v).is_relative() => ws.store = std::fs::canonicalize(root).map_err(|e| e.to_string())?.join(v),
        Some(("store", v)) => ws.store = PathBuf::from(v),
        Some(("base", v)) => ws.base = unhex(v).and_then(|b| b.try_into().ok()),
        Some(("head", v)) => ws.head = unhex(v).and_then(|b| b.try_into().ok()),
        Some(("remote", v)) => ws.remote = Some(v.to_string()),
        Some(("ref", v)) => ws.remote_ref = Some(v.to_string()),
        Some(("pushed", v)) => ws.pushed = unhex(v).and_then(|b| b.try_into().ok()),
        Some(("seq", v)) => ws.seq = v.parse().unwrap_or(0),
        Some(("start", v)) => ws.start = unhex(v).and_then(|b| b.try_into().ok()),
        Some(("prefix", v)) => ws.prefixes.push(unhex(v).ok_or("a damaged workspace file")?),
        _ => {}
      }
    }
    if ws.store.as_os_str().is_empty() {
      return Err(format!("{} is damaged: it does not say where the store is", root.join(META).join("workspace").display()));
    }
    Ok(ws)
  }

  /// Point the workspace at a server's repository and ref.
  /// Make a workspace that has no commit yet one of these directories alone: what it takes from
  /// a ref is what is under them (`nv clone` given paths).
  pub fn set_view(&mut self, prefixes: Vec<Vec<u8>>) -> Result<()> {
    if self.base.is_some() || self.head.is_some() {
      return Err("a workspace that has commits keeps the view it was made with".into());
    }
    self.prefixes = prefixes;
    self.save()
  }

  pub fn set_remote(&mut self, url: &str, name: &str) -> Result<()> {
    let elsewhere = self.remote.as_deref() != Some(url) || self.remote_ref.as_deref() != Some(name);
    // A push not heard back from is asked after, and withdrawn, where it was sent: followed
    // elsewhere first, the question went to the new ref, and the sending held on its way landed
    // on the old one, though its commit had been taken back (seventy-fifth round).
    if elsewhere && unheard_sending(self).is_some() {
      not_unheard(self, "following another ref")?;
    }
    // What a push landed on the ref this workspace followed is nothing of another's: taken for the
    // new ref's, it would hide the commit from `pending` and stand for where the workspace is
    // there (a review of the pull request). The note names the ref it is of, and is read only
    // while that is the workspace's; one from before notes named it is made to name it before
    // the workspace moves, so that a kill between leaves a note of the ref it was on.
    if elsewhere && let Some(id) = landed_apart_commit(self) {
      note_landed_apart(self, &id)?;
    }
    // Where it stood on the ref it leaves is kept, and where it last stood on the ref it goes to
    // is where it stands there again, if its commit still stands on that (`remote::find_place`
    // asks anew where it does not). Twenty-ninth round: back from another ref, the workspace
    // asked where it stood as if it had never seen the ref, and took what it had fetched from
    // either ref for commits made here.
    let mut seen = refs_seen(self);
    // The ref it already follows, given again: where it stands there stays (fifty-ninth round: it
    // was forgotten, an amend of a commit the ref had went through, and `restore pushed` said
    // the workspace had never pushed).
    let mut back = if elsewhere { (None, 0) } else { (self.pushed, self.seq) };
    if elsewhere {
      if let (Some(old_url), Some(old_name), Some(pushed)) = (&self.remote, &self.remote_ref, self.pushed) {
        seen.retain(|(u, n, _, _)| (u, n) != (old_url, old_name));
        seen.push((old_url.clone(), old_name.clone(), pushed, self.seq));
      }
      if let Some((_, _, pushed, seq)) = seen.iter().find(|(u, n, _, _)| (u.as_str(), n.as_str()) == (url, name)) {
        back = (Some(*pushed), *seq);
      }
      if seen.iter().all(|(u, n, _, _)| !u.contains(char::is_whitespace) && !n.contains(char::is_whitespace)) {
        let text: String = seen.iter().map(|(u, n, id, seq)| format!("{} {seq} {u} {n}\n", hex(id))).collect();
        crate::write_whole(&self.root.join(META).join(REFS_SEEN), text)?;
      }
    }
    (self.remote, self.remote_ref, self.pushed, self.seq) = (Some(url.to_string()), Some(name.to_string()), back.0, back.1);
    self.save()?;
    crate::limits::die_at("remote-set");
    if elsewhere {
      let _ = std::fs::remove_file(landed_apart(self));
    }
    Ok(())
  }

  /// Forget where the workspace stands on the ref it follows: the next push or sync asks the
  /// server anew (`remote::find_place`).
  pub fn forget_place(&mut self) -> Result<()> {
    (self.pushed, self.seq) = (None, 0);
    self.save()
  }

  /// Take a new state arrived at by `remote::sync`.
  pub(crate) fn adopt(&self, index: &mut Index) -> Result<()> {
    if let Some(head) = &self.head {
      self.log("sync", head)?;
    }
    self.save()?;
    crate::limits::die_at("head-saved");
    index.save()
  }

  /// Write where the workspace stands. The file is replaced whole, so a
  /// process killed at any moment leaves the old state or the new.
  ///
  /// A command also saves the index, and can be killed between the two. The
  /// order is chosen so that the index is never ahead of the head: it may
  /// fail to know that a file is what the head says, which costs a read and
  /// at worst records a change twice, but it never says a file matches when
  /// the head has something else. Where the files move with the head (a
  /// snapshot, a restore, a sync) the head is saved first. Where they do not
  /// (`move_head`) the index is.
  pub(crate) fn save(&self) -> Result<()> {
    self.save_as(self.published.swap(false, std::sync::atomic::Ordering::Relaxed))
  }

  /// `save`, and on the disk once it returns: before a note whose removal must not get ahead of
  /// it (a push heard back from), on a file system that keeps renames in no order.
  pub(crate) fn save_durable(&self) -> Result<()> {
    self.save_as(true)
  }

  /// Where the workspace stands on the ref, as it is written down: where it last saw the ref, while
  /// a sync works from a place found below that (`seen_above`).
  pub(crate) fn place_kept(&self) -> (Option<Id>, u64) {
    match self.seen_above {
      Some((found, seen, seq)) if self.pushed == Some(found) => (Some(seen), seq),
      _ => (self.pushed, self.seq),
    }
  }

  fn save_as(&self, durable: bool) -> Result<()> {
    let inside = std::fs::canonicalize(&self.root).ok().and_then(|root| self.store.strip_prefix(root).ok().map(Path::to_path_buf));
    let mut text = format!("store {}\n", inside.as_deref().unwrap_or(&self.store).display());
    if let Some(base) = &self.base {
      text.push_str(&format!("base {}\n", hex(base)));
    }
    if let Some(head) = &self.head {
      text.push_str(&format!("head {}\n", hex(head)));
    }
    let (pushed, seq) = self.place_kept();
    if let (Some(remote), Some(name)) = (&self.remote, &self.remote_ref) {
      text.push_str(&format!("remote {remote}\nref {name}\nseq {seq}\n"));
    }
    if let Some(pushed) = &pushed {
      text.push_str(&format!("pushed {}\n", hex(pushed)));
    }
    if let Some(start) = &self.start {
      text.push_str(&format!("start {}\n", hex(start)));
    }
    for p in &self.prefixes {
      text.push_str(&format!("prefix {}\n", hex(p)));
    }
    std::fs::create_dir_all(self.root.join(META)).map_err(|e| e.to_string())?;
    // After the workspace's file: the commit the log names last, noted once the workspace stands
    // on it. Moved away from after, the note stays.
    let note_done = |base: &Option<Id>| -> Result<()> {
      let Some(base) = base else { return Ok(()) };
      let done = self.root.join(META).join(COMMIT_DONE);
      if std::fs::read_to_string(&done).is_ok_and(|noted| noted.trim() == hex(base)) {
        return Ok(());
      }
      match last_operation(&self.root) {
        Some((what, id)) if what == "commit" && id == hex(base) => crate::write_whole(&done, format!("{}\n", hex(base))),
        _ => Ok(()),
      }
    };
    // Moved off the commit the log names last, that commit is done, whether or not the note was
    // written when the workspace moved onto it: noted first (eighty-eighth round: killed between
    // the workspace's file and the note, or made by a build before the note, a commit reset away
    // was finished again by the next command, and published).
    if let Ok(was) = std::fs::read_to_string(self.root.join(META).join("workspace"))
      && let Some(was) =
        was.lines().find_map(|line| line.strip_prefix("base ")).and_then(|id| unhex(id.trim())).and_then(|b| Id::try_from(b).ok())
      && self.base != Some(was)
    {
      note_done(&Some(was))?;
    }
    if durable {
      // And a copy, for the machine that goes down with the file renamed into place and its bytes
      // not on the disk (APFS, and POSIX, promise nothing of the order): the workspace as it was
      // at its last commit, push or sync is read from it (`open`). The copy first: the sync of the
      // directory that makes the workspace's file durable makes the copy's name durable with it.
      // Written after, its rename could be lost, and the copy read when a later snapshot left the
      // workspace's file empty was older than a push the server took (`formal/crash`, at four
      // objects and two edits).
      crate::write_synced(&self.root.join(META).join(KEPT_WORKSPACE), &text)?;
      crate::write_durable(&self.root.join(META).join("workspace"), &text)?;
      note_done(&self.base)
    } else {
      // A workspace that has not committed, pushed or synced yet has its copy all the same: where
      // it was made.
      let kept = self.root.join(META).join(KEPT_WORKSPACE);
      if !kept.exists() {
        crate::write_synced(&kept, &text)?;
      }
      crate::write_whole(&self.root.join(META).join("workspace"), text)?;
      note_done(&self.base)
    }
  }

  /// Whether a commit was killed once it was the head and before its index was written: what
  /// was staged for it may still be noted as staged, and is what the head has now.
  pub fn index_ahead(&self) -> bool {
    // A snapshot notes it too, and stages nothing: what was staged stays staged.
    self.head == self.base
      && std::fs::read_to_string(self.root.join(META).join(INDEX_AHEAD)).is_ok_and(|text| {
        self
          .head
          .is_some_and(|head| text.lines().next().and_then(|line| line.split(' ').next()).and_then(unhex).is_some_and(|id| id == head))
      })
  }

  pub fn load_index(&self) -> Index {
    if self.fell_back {
      return Index::empty(&self.root.join(META));
    }
    let mut index = Index::open(&self.root.join(META));
    // A commit killed after the head and before the index noted what the index is to say: taken
    // as said while the head is that commit. The entries are the commit's, whenever it is the head.
    if let Ok(text) = std::fs::read_to_string(self.root.join(META).join(INDEX_AHEAD)) {
      for line in ahead_lines(&text, self.head) {
        let mut fields = line.split(' ');
        let Some(path) = fields.next().and_then(unhex) else { continue };
        let entry = match (fields.next().and_then(|m| u32::from_str_radix(m, 8).ok()), fields.next().and_then(unhex)) {
          (Some(mode), Some(id)) => Id::try_from(id).ok().map(|id| Entry { mode, id }),
          _ => None,
        };
        match entry {
          Some(entry) if index.get(&path).map(|known| known.entry) != Some(entry) => {
            index.insert_in_tree(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 })
          }
          Some(_) => {}
          None if index.get(&path).is_some() => index.remove(&path),
          None => {}
        }
      }
    }
    index
  }

  /// Note an operation. A state is logged before anything names it (before the head moves to
  /// it), so that a kill in between leaves a state that is somewhere to go back to, never one
  /// nothing names. A record is one write; a kill can still tear the last one, and the next
  /// record then starts on a line of its own, leaving the torn one to name nothing.
  pub(crate) fn log(&self, what: &str, id: &Id) -> Result<()> {
    self.note_converted(what)?;
    log_at(&self.root, what, std::slice::from_ref(id))
  }

  /// A state of the workspace's files recorded while line endings were converted is noted, for
  /// the safe range (`eol::note_if_converted`). What came from elsewhere (a sync, a landing) was
  /// not read from these files.
  fn note_converted(&self, what: &str) -> Result<()> {
    match what {
      "sync" | "landed" | "fork" | "theirs" | "unsent" => Ok(()),
      _ => crate::eol::note_if_converted(&self.root),
    }
  }

  /// `log` of several commits at once, in one write.
  pub(crate) fn log_all(&self, what: &str, ids: &[Id]) -> Result<()> {
    if ids.is_empty() {
      return Ok(());
    }
    self.note_converted(what)?;
    log_at(&self.root, what, ids)
  }

  /// The commits this workspace sent in a push (or that landed for it under ids of the server's
  /// making) since it was forked, as its log says: what is its own on the ref, published from
  /// here. A fork's log is its parent's up to the fork, and a commit the parent made and pushed
  /// after is the parent's, not the fork's to take back (thirty-eighth round). A commit made here
  /// and never sent from here is not its own on the ref: another writer of the same identity may
  /// have made the same commit object in the same second and pushed it (ninety-eighth round: taken
  /// for this workspace's own, it was taken back off the ref, and the other writer's change with
  /// it). What a checkout of this workspace's store pushed of its commits is so too: made again
  /// here, what it took back stays on the ref, as it does when another writer pushed it (the
  /// fifty-fourth round took it for this workspace's own). Not those it set aside since
  /// (`restore pushed`): given up here, what brings them to the ref is somebody else's doing.
  /// Nor one the server said another writer landed, the same commit object made there too, where
  /// this workspace's own sending of it did not land (ninety-sixth round).
  pub fn pushed_from_here(&self) -> std::collections::HashSet<String> {
    self.sent_from_here(true)
  }

  /// The commits this workspace sent in a push, or that landed for it under ids of the server's
  /// making, since it was forked: with `heard`, not those the server said since were another
  /// sending's (on whichever ref: the log does not say). What is its own on a ref is the server's
  /// to say, of these, by the names of its sendings (`own_sendings`).
  pub fn sent_from_here(&self, heard: bool) -> std::collections::HashSet<String> {
    let operations = self.operations();
    let since = operations.iter().rposition(|(_, what, _)| what == "fork").map_or(0, |at| at + 1);
    // Where the server said so, after the workspace sent it (ninety-seventh round: the sending was
    // noted as pushed before it went, and still counted once the other writer's landing was known).
    let mut theirs: std::collections::HashMap<&String, usize> = std::collections::HashMap::new();
    for (at, (_, what, id)) in operations.iter().enumerate().skip(since) {
      if heard && (what == "theirs" || what == "unsent") {
        theirs.insert(id, at);
      }
    }
    let theirs_after = |at: usize, id: &String| theirs.get(id).is_some_and(|said| *said > at);
    operations[since..]
      .iter()
      .enumerate()
      .filter(|(at, (_, what, id))| (what == "pushed" || what == "landed") && !theirs_after(since + at, id))
      .map(|(_, (_, _, id))| id.clone())
      .collect()
  }

  /// The log on the disk, what was appended to it so far: before a file that is about to name
  /// what the log names (the workspace's commit, a restore's note). Appended lines are not
  /// ordered with a rename that comes after them (ext4 allocates them later; `formal/crash`).
  pub(crate) fn sync_log(&self) -> Result<()> {
    match std::fs::File::open(self.root.join(META).join("oplog")) {
      Ok(file) => crate::sync_file(&file).map_err(|e| e.to_string()),
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
      Err(e) => Err(e.to_string()),
    }
  }

  /// Commits this workspace made, said in its log. A commit is published: it and the line that
  /// says it is this workspace's own are on the disk before anything names it (the workspace,
  /// a ref), so that a machine that goes down keeps them, and the states below it stay ones to go
  /// back to (`formal/crash`, `tools/crash-states.py`).
  pub(crate) fn log_commits(&self, store: &mut Store, ids: &[Id]) -> Result<()> {
    store.durable()?;
    for id in ids {
      self.log("commit", id)?;
    }
    self.sync_log()?;
    self.published.store(true, std::sync::atomic::Ordering::Relaxed);
    Ok(())
  }

  /// The operations of this workspace, oldest first: `(milliseconds, what, commit)`.
  pub fn operations(&self) -> Vec<(u128, String, String)> {
    self.operations_up_to(u64::MAX).unwrap_or_default()
  }

  /// The same, of a workspace that is somebody else's: none where the log is longer than `most`.
  pub(crate) fn operations_up_to(&self, most: u64) -> Option<Vec<(u128, String, String)>> {
    let text = crate::taken::read_up_to(&self.root.join(META).join("oplog"), most)?;
    // A line torn by a kill names nothing: only whole records are read.
    let parse = |l: &str| {
      let mut f = l.split(' ');
      let record = (f.next()?.parse().ok()?, f.next()?.to_string(), f.next()?.to_string());
      (f.next().is_none() && record.2.len() == 64 && record.2.bytes().all(|b| b.is_ascii_hexdigit())).then_some(record)
    };
    Some(text.lines().filter_map(parse).collect())
  }

  /// Say that `path` (relative to the workspace) was written or removed. A
  /// snapshot taken with `Look::Recorded` looks at recorded paths and nothing else.
  /// Note that a path was written. The path is one inside the workspace:
  /// relative to its top, or absolute and below it. Anything else is
  /// refused, since what is noted here is read and committed.
  pub fn record(&self, path: &[u8]) -> Result<()> {
    self.record_all(&[path])
  }

  /// `record` for several paths, all of them or none: each is checked before any is noted.
  pub fn record_all(&self, paths: &[&[u8]]) -> Result<()> {
    // `.nv/exclude` is not a file of the tree, and a change to it is seen without a report.
    let rules = self.root.join(META).join("exclude");
    let theirs = |path: &[u8]| {
      let full = if path.first() == Some(&b'/') { to_path(path).to_path_buf() } else { self.root.join(to_path(path)) };
      full.parent().and_then(|dir| std::fs::canonicalize(dir).ok()).map(|dir| dir.join(full.file_name().unwrap_or_default()))
        == rules.parent().and_then(|dir| std::fs::canonicalize(dir).ok()).map(|dir| dir.join("exclude"))
    };
    let mut inside: Vec<Vec<u8>> = Vec::new();
    for path in paths.iter().filter(|path| !theirs(path)) {
      inside.extend(self.reported(path)?);
    }
    self.note(&inside)
  }

  /// A path as the workspace names it: from its top, with no `.` or `..` in it.
  pub fn inside(&self, path: &[u8]) -> Result<Vec<u8>> {
    let (named, link) = self.named(path)?;
    match link {
      Some(_) => Err(format!("`{}` is beyond a symbolic link", String::from_utf8_lossy(path))),
      None => Ok(named),
    }
  }

  /// `inside`, for a path reported written. One beyond a link answers for the link, which stands
  /// where a directory of the tree may have been, and for where the link leads, if that is in
  /// the workspace: the write is there (twenty-first round: refused, and the other paths of the
  /// report with it). Where it leads out of the workspace, there is nothing of the tree to look at.
  fn reported(&self, path: &[u8]) -> Result<Vec<Vec<u8>>> {
    let (named, link) = self.named(path)?;
    let Some(at) = link else { return Ok(vec![named]) };
    let mut out = vec![named[..at].to_vec()];
    // Asked as an absolute path, which is resolved through the links on its way.
    let root = std::fs::canonicalize(&self.root).map_err(|e| e.to_string())?;
    let whole = root.join(to_path(&named));
    if let Ok((led, None)) = self.named(whole.as_os_str().as_encoded_bytes()) {
      out.push(led);
    }
    Ok(out)
  }

  /// A path from the workspace's top, and where the first link on the way to it ends, if one is.
  fn named(&self, path: &[u8]) -> Result<(Vec<u8>, Option<usize>)> {
    let refused = || format!("`{}` is not a path inside the workspace", String::from_utf8_lossy(path));
    let mut relative = path.to_vec();
    if path.first() == Some(&b'/') {
      let root = std::fs::canonicalize(&self.root).map_err(|e| e.to_string())?;
      let root = root.as_os_str().as_encoded_bytes();
      // The directory may be reached through a link; the file may not exist any more, nor the
      // directories it was in (twenty-first round: a file removed with its directory was not a
      // path inside the workspace, and the whole report was dropped with it). What is gone is
      // no link: the nearest directory that is there is asked where it is, and the rest named.
      let given = to_path(path);
      given.file_name().ok_or_else(refused)?;
      let mut gone: Vec<&std::ffi::OsStr> = Vec::new();
      let mut at = given.as_path();
      let found = loop {
        gone.push(at.file_name().ok_or_else(refused)?);
        at = at.parent().ok_or_else(refused)?;
        if let Ok(found) = std::fs::canonicalize(at) {
          break found;
        }
      };
      let full = gone.iter().rev().fold(found, |dir, name| dir.join(name));
      let full = full.as_os_str().as_encoded_bytes();
      relative = full.strip_prefix(root).and_then(|rest| rest.strip_prefix(b"/")).ok_or_else(refused)?.to_vec();
    }
    // `..` takes back the name before it, and may not take back more than there is.
    let mut parts: Vec<&[u8]> = Vec::new();
    for part in relative.split(|&b| b == b'/').filter(|part| !part.is_empty() && *part != b".") {
      if part == b".." {
        parts.pop().ok_or_else(refused)?;
      } else {
        parts.push(part);
      }
    }
    // The workspace's top is not a path a writer reports: one that does not know what it wrote
    // looks at everything (eighty-fourth round: refused in words that did not say what to do).
    if parts.is_empty() {
      return Err(format!(
        "`{}` names the whole workspace, not a path in it: a writer that does not know what it wrote runs `nv snapshot <dir>`, which looks at every file",
        String::from_utf8_lossy(path)
      ));
    }
    if SKIPPED.iter().any(|skipped| parts[0] == skipped.as_bytes()) {
      return Err(refused());
    }
    // A directory on the way that is a link leads somewhere else, perhaps out of the workspace.
    let joined = parts.join(&b'/');
    for upto in 1..parts.len() {
      let dir = parts[..upto].join(&b'/');
      if std::fs::symlink_metadata(self.root.join(to_path(&dir))).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Ok((joined, Some(dir.len())));
      }
    }
    Ok((joined, None))
  }

  /// Note paths to be looked at by the next command that trusts reported writes: ones nv knows of
  /// itself (they were recorded and are no longer), which need not be paths a writer may report.
  pub(crate) fn note(&self, paths: &[Vec<u8>]) -> Result<()> {
    if paths.is_empty() {
      return Ok(());
    }
    let all: Vec<u8> = paths.iter().flat_map(|path| path.iter().copied().chain([0])).collect();
    // Under the journal's own lock, and into the file that is at its name once that is held: a
    // snapshot forgets what it read by replacing the file with what came after (`forget_reported`),
    // and an append into the file it replaced would be lost with it (sixteenth round).
    let journal = self.root.join(META).join("journal");
    still_held(&journal)?;
    loop {
      let mut file = std::fs::File::options().append(true).create(true).open(&journal).map_err(|e| e.to_string())?;
      crate::limits::lock(&file, "the reports of writes")?;
      if !same_file(&file, &journal) {
        continue;
      }
      return crate::append_whole(&mut file, &all).map_err(|e| e.to_string());
    }
  }

  /// The files last found to have more than one name.
  fn linked(&self) -> std::collections::BTreeSet<Vec<u8>> {
    let bytes = std::fs::read(self.root.join(META).join("linked")).unwrap_or_default();
    bytes.split(|&b| b == 0).filter(|p| !p.is_empty()).map(<[u8]>::to_vec).collect()
  }

  fn recorded(&self) -> Vec<Vec<u8>> {
    let bytes = std::fs::read(self.root.join(META).join("journal")).unwrap_or_default();
    let mut paths: Vec<Vec<u8>> = bytes.split(|&b| b == 0).filter(|p| !p.is_empty()).map(<[u8]>::to_vec).collect();
    paths.sort();
    paths.dedup();
    paths
  }

  /// Of the paths reported, the first directory of each that has since been made a file or a
  /// link: what now stands where the directory was is a write too, and goes with the report
  /// (sixty-fourth round: a fork that saw `d/h` go, as `d` became a file while it copied, reported
  /// `d/h` alone, and `--recorded` committed its removal and left the file out). Each directory
  /// looked at once. Not for a restore, whose own look notes what it is to write: something not
  /// recorded standing where a directory of those was is in its way, and refused.
  fn reported_made_files(&self) -> Vec<Vec<u8>> {
    let mut dirs: std::collections::HashMap<Vec<u8>, bool> = std::collections::HashMap::new();
    let mut above = Vec::new();
    for path in self.recorded() {
      for (at, _) in path.iter().enumerate().filter(|&(_, &b)| b == b'/') {
        let dir = &path[..at];
        let is_dir = *dirs
          .entry(dir.to_vec())
          .or_insert_with(|| std::fs::symlink_metadata(self.root.join(to_path(dir))).map_or(true, |meta| meta.is_dir()));
        if !is_dir {
          above.push(dir.to_vec());
          break;
        }
      }
    }
    above.sort();
    above.dedup();
    above
  }
}

/// How a snapshot finds what changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Look {
  /// Walk the view and compare each file's size and time with the index.
  Everywhere,
  /// Only at the paths `Workspace::record` was told of: for a writer that reports every write.
  Recorded,
  /// Only at the files the index knows: what changed among them, not what is new.
  Tracked,
}

fn blob(store: &mut Store, id: &Id) -> Result<std::sync::Arc<Vec<u8>>> {
  store.get(id)?.ok_or_else(|| format!("blob {} is not in the store", hex(id)))
}

/// Where the store keeps the one materialised copy of a blob that every
/// workspace clones. Spread over 256 directories: a workspace of a hundred
/// thousand files should not make one directory of a hundred thousand.
fn shared_copy(files_dir: &Path, id: &Id) -> PathBuf {
  files_dir.join(hex(&id[..1])).join(hex(id))
}

/// One file to write into a workspace. `bytes` is its content when the
/// store's shared copy does not exist yet, or when it is a link's target.
struct Job {
  path: Vec<u8>,
  entry: Entry,
  bytes: Option<std::sync::Arc<Vec<u8>>>,
  /// Write the content where it goes, with no shared copy: for a tree that
  /// is itself what workspaces are cloned from.
  direct: bool,
  /// The store's ready copy, open, and the bytes read from it and found to be the file: copied
  /// from as it stands open, so that it is opened once for the reading and the copying both.
  ready: Option<(std::fs::File, Vec<u8>)>,
}

/// The store's ready copy of a file, read and compared with its name before anything is made of
/// it: a plain file on disk is not taken on trust. `None` where there is none, or where it is no
/// longer the file (and then it is removed, to be made again from the store).
fn ready_copy(cached: &Path, id: &Id) -> Option<(std::fs::File, Vec<u8>)> {
  use std::io::Read;
  let mut file = std::fs::File::open(cached).ok()?;
  let size = file.metadata().ok().filter(|meta| meta.is_file())?.len() as usize;
  // One byte more than it is said to hold: a read that leaves room has reached the end.
  let mut bytes = vec![0; size + 1];
  let mut filled = 0;
  loop {
    match file.read(&mut bytes[filled..]) {
      Ok(0) => break,
      Ok(n) if filled + n == bytes.len() => {
        filled += n;
        bytes.resize(bytes.len() * 2, 0);
      }
      Ok(n) => {
        filled += n;
        if filled == size {
          break;
        }
      }
      Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
      Err(_) => return None,
    }
  }
  bytes.truncate(filled);
  if object_id(Kind::Blob, &bytes) != *id {
    let _ = std::fs::remove_file(cached);
    return None;
  }
  Some((file, bytes))
}

/// A new file at `to` holding `bytes`, which are what `from` was just read to hold: sharing its
/// blocks where the file system shares them, and written out where it does not.
fn copy_ready(from: &std::fs::File, bytes: &[u8], to: &Path) -> std::io::Result<()> {
  use std::io::Write;
  let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
  #[allow(unused_mut)]
  let mut done = 0;
  #[cfg(target_os = "linux")]
  {
    use std::os::fd::AsRawFd;
    let mut at: libc::off64_t = 0;
    while done < bytes.len() {
      // SAFETY: both are open files, `at` outlives the call, and no more is asked for than the
      // bytes that were read and checked.
      let n = unsafe { libc::copy_file_range(from.as_raw_fd(), &mut at, file.as_raw_fd(), std::ptr::null_mut(), bytes.len() - done, 0) };
      if n <= 0 {
        break;
      }
      done += n as usize;
    }
  }
  #[cfg(not(target_os = "linux"))]
  let _ = from;
  // What the file system would not copy, from what was read.
  file.write_all(&bytes[done..])
}

/// Write `bytes` as the file at `file` in the workspace at `root`, with the permission `bits` where
/// given and the file's own where not: a file left with both versions, written for a person to
/// settle. Put in place whole, as every file of a tree is: killed while it is written, it is what
/// it was or what it was to be (fortieth round: written over in place, a sync killed part-way left
/// it empty, and the sync that finished took the empty file for the writer's).
pub(crate) fn write_text(root: &Path, file: &Path, bytes: &[u8], bits: Option<u32>) -> Result<()> {
  let fail = |e: std::io::Error| format!("cannot write {}: {e}", file.display());
  let bits = bits.unwrap_or_else(|| {
    std::fs::symlink_metadata(file).ok().filter(|meta| meta.is_file()).map_or(0o644, |meta| meta.permissions().mode() & 0o7777)
  });
  let temp = writing_name(root, file);
  let written = (|| {
    use std::io::Write;
    let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp)?;
    out.write_all(bytes)?;
    std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(bits))?;
    crate::limits::die_at("text-writing");
    // Swapped in, where the caller looks at what comes out (sixty-first round: a sync wrote its
    // markers over a file saved after its look, by a rename that took the save away).
    if SWAPPING.with(std::cell::Cell::get) { swap_into(&temp, root, file) } else { std::fs::rename(&temp, file) }
  })();
  written.map_err(|e| {
    let _ = std::fs::remove_file(&temp);
    fail(e)
  })
}

/// Write one file. Touches the disk and nothing else, so many can run at once.
/// Returns the size and modification time the file ended up with.
fn place_one(files_dir: &Path, root: &Path, job: &Job) -> Result<(u64, u128, u128)> {
  let dest = root.join(to_path(&job.path));
  let fail = |what: &str, at: &Path, e: std::io::Error| format!("cannot {what} {}: {e}", at.display());
  // A link standing at the path is removed, never written through: where it leads is not the
  // workspace's. A directory holding nothing but directories makes way too. A file is put in
  // place by a rename, which takes the place of a link and does not follow it: only where the
  // rename finds a directory is the path looked at (a look before each of 2,000 files).
  let file = job.entry.mode != MODE_GITLINK && (job.entry.mode != MODE_LINK || SWAPPING.with(std::cell::Cell::get));
  match if file { None } else { std::fs::symlink_metadata(&dest).ok() } {
    Some(meta) if meta.file_type().is_symlink() => std::fs::remove_file(&dest).map_err(|e| fail("remove the link at", &dest, e))?,
    Some(meta) if meta.is_dir() && job.entry.mode != MODE_GITLINK => remove_empty(&dest).map_err(|e| fail("write", &dest, e))?,
    // A file where a submodule's directory is to be makes way, as one where a file is to be is
    // renamed over (a review of the thirty-second round's pull request: `reset --hard` stopped
    // half-way at "File exists").
    Some(meta) if !meta.is_dir() && job.entry.mode == MODE_GITLINK => {
      std::fs::remove_file(&dest).map_err(|e| fail("remove the file at", &dest, e))?
    }
    _ => {}
  }
  if job.entry.mode == MODE_GITLINK {
    std::fs::create_dir_all(&dest).map_err(|e| fail("create", &dest, e))?;
    return Ok((0, 0, 0));
  }
  // Swapped in, the file is looked at as it was written, before: the path, once it is in place,
  // may lead anywhere a writer has put a link since.
  let mut put_as = None;
  if job.entry.mode == MODE_LINK && SWAPPING.with(std::cell::Cell::get) {
    // Made under another name and swapped in, as a file is: what stood at the path is set aside.
    let to = to_path(job.bytes.as_deref().ok_or("a link without a target")?);
    let temp = writing_name(root, &dest);
    std::os::unix::fs::symlink(&to, &temp).map_err(|e| fail("link", &dest, e))?;
    put_as = std::fs::symlink_metadata(&temp).ok();
    swap_into(&temp, root, &dest).map_err(|e| {
      let _ = std::fs::remove_file(&temp);
      fail("link", &dest, e)
    })?;
  } else if job.entry.mode == MODE_LINK {
    let to = to_path(job.bytes.as_deref().ok_or("a link without a target")?);
    if std::os::unix::fs::symlink(&to, &dest).is_err() {
      let _ = std::fs::remove_file(&dest);
      std::os::unix::fs::symlink(&to, &dest).map_err(|e| fail("link", &dest, e))?;
    }
  } else {
    // A file of the tree is made under another name and put in place whole: killed while it is
    // written, a file is what it was or what it was to be, never half of it (fifth pass: an undo
    // finished after a kill took a half-written file for an edit, and a build saw empty files).
    let temp = writing_name(root, &dest);
    // What failed part-way (a full disk) takes its own part-written copies with it: left, the
    // next command took the one in `.nv/writing` for a writer's file and set it aside for good,
    // and the store's were never removed (sixty-ninth round).
    let made_it = (|| -> Result<()> {
      if job.direct {
        use std::io::Write;
        let bytes = job.bytes.as_deref().ok_or("a file without content")?;
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&temp).map_err(|e| fail("write", &temp, e))?;
        file.write_all(bytes).map_err(|e| fail("write", &temp, e))?;
      } else {
        let cached = shared_copy(files_dir, &job.entry.id);
        if let Some(bytes) = &job.bytes {
          // Written under another name first: a reader never sees half a file.
          let made = cached.with_extension(format!("tmp{}-{:?}", std::process::id(), std::thread::current().id()));
          // Its directory is made when it turns out not to be there, not asked after for every file;
          // another writer of the store may have made it meanwhile, which is as good (sixtieth
          // round: the second of two checkouts failed on a directory the first had just made).
          if let Err(e) = std::fs::write(&made, bytes.as_slice()) {
            let dir = cached.parent().expect("under files");
            crate::limits::pause_at("shared-copy-missing");
            if e.kind() != std::io::ErrorKind::NotFound {
              let _ = std::fs::remove_file(&made);
              return Err(fail("write", &made, e));
            }
            std::fs::create_dir_all(dir).map_err(|e| fail("create", dir, e))?;
            std::fs::write(&made, bytes.as_slice()).map_err(|e| {
              let _ = std::fs::remove_file(&made);
              fail("write", &made, e)
            })?;
          }
          std::fs::rename(&made, &cached).map_err(|e| fail("write", &cached, e))?;
        }
        match &job.ready {
          Some((ready, bytes)) => copy_ready(ready, bytes, &temp).map_err(|e| fail("write", &dest, e))?,
          None => clone_file(&cached, &temp).map_err(|e| fail("write", &dest, e))?,
        }
      }
      if job.entry.mode & 0o111 != 0 {
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755)).map_err(|e| fail("mark executable", &dest, e))?;
      }
      Ok(())
    })();
    if let Err(e) = made_it {
      let _ = std::fs::remove_file(&temp);
      return Err(e);
    }
    let put = if SWAPPING.with(std::cell::Cell::get) {
      crate::limits::pause_at("place-put");
      put_as = std::fs::symlink_metadata(&temp).ok();
      swap_into(&temp, root, &dest)
    } else {
      std::fs::rename(&temp, &dest).or_else(|e| {
        if !std::fs::symlink_metadata(&dest).is_ok_and(|meta| meta.is_dir()) {
          return Err(e);
        }
        remove_empty(&dest)?;
        std::fs::rename(&temp, &dest)
      })
    };
    if let Err(e) = put {
      let _ = std::fs::remove_file(&temp);
      return Err(fail("write", &dest, e));
    }
  }
  crate::limits::pause_at("place-placed");
  // The file is in place: a change the file system dates after this is not nv's. Dated by the
  // file system's clock, as it dated the file just now, not by nv's: the kernel dates a change by
  // a clock that may stand a tick behind, and an edit made just after nv looked at its own clock
  // was dated before it and taken for nv's (ninety-ninth round: its size kept and its time put
  // back, a sync then wrote over it). Swapped in, the file was looked at before it was.
  //
  // And only where it is what was written, read back between two looks that agree: an edit made
  // once the file was in place and before it was looked at, its size kept and its time put back,
  // is dated before the look and would be taken for what nv wrote (ninety-ninth round: a sync
  // held at its rename, and the writer's edit was written over by the next). What is not, or
  // cannot be told, is vouched for by nothing: the next look reads it.
  let now = now_nanos();
  let (meta, at) = match put_as {
    // Swapped in, what is at the path is the file written only where it is the same file, and
    // read only as that: never through a link put there since.
    Some(meta) => {
      use std::os::unix::fs::MetadataExt;
      let there = std::fs::symlink_metadata(&dest).ok().filter(|there| there.ino() == meta.ino() && there.dev() == meta.dev());
      let at = match there {
        Some(there) if job.entry.mode == MODE_LINK || still_as_written(&dest, job, &there) => u128::from(ctime_of(&there)).min(now),
        _ => DOUBTED,
      };
      (meta, at)
    }
    None => {
      let meta = std::fs::symlink_metadata(&dest).map_err(|e| fail("look at", &dest, e))?;
      let at =
        if job.entry.mode == MODE_LINK || still_as_written(&dest, job, &meta) { u128::from(ctime_of(&meta)).min(now) } else { DOUBTED };
      (meta, at)
    }
  };
  Ok((meta.len(), mtime_of(&meta), at))
}

/// The moment a file is said to have been written by, where nv cannot tell that it was: before
/// any change the file system dates, so that the next look reads it. Not 0, which `Placed` takes
/// for a file placed with no moment of its own.
const DOUBTED: u128 = 1;

/// Whether the file just put at `dest` holds what `job` wrote there, and is as it was when it was
/// looked at (`seen`): read back, and looked at again.
fn still_as_written(dest: &Path, job: &Job, seen: &std::fs::Metadata) -> bool {
  use std::io::Read;
  use std::os::unix::fs::MetadataExt;
  use std::os::unix::fs::OpenOptionsExt;
  if !seen.is_file() {
    return false;
  }
  let Ok(mut file) = std::fs::File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(dest) else { return false };
  if !file.metadata().is_ok_and(|opened| opened.ino() == seen.ino() && opened.dev() == seen.dev()) {
    return false;
  }
  let mut read = Vec::with_capacity(seen.len() as usize);
  if file.read_to_end(&mut read).is_err() {
    return false;
  }
  let written = match (&job.ready, &job.bytes) {
    (Some((_, bytes)), _) => read == **bytes,
    (None, Some(bytes)) => read == **bytes,
    (None, None) => object_id(Kind::Blob, &read) == job.entry.id,
  };
  let again = std::fs::symlink_metadata(dest);
  written
    && again.is_ok_and(|again| {
      again.ino() == seen.ino() && again.len() == seen.len() && mtime_of(&again) == mtime_of(seen) && ctime_of(&again) == ctime_of(seen)
    })
}

thread_local! {
  /// Whether `place_one` swaps what it wrote in for what is at the path, on this thread, and sets
  /// that aside (`swapping`).
  static SWAPPING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
  /// What the swaps set aside, under names of nv's: each path, and the file or link that stood at
  /// it at that moment.
  static DISPLACED: std::cell::RefCell<Vec<(PathBuf, PathBuf)>> = const { std::cell::RefCell::new(Vec::new()) };
  /// What was set aside and looked at, to be removed once the command has written its files.
  /// With each, how it stood when it was read (size, time written, inode).
  static LEFT_ASIDE: std::cell::RefCell<Vec<(PathBuf, Option<Stood>)>> = const { std::cell::RefCell::new(Vec::new()) };
  /// The directories a write made where a link stood (`place_as`), relative to the workspace:
  /// each holds only what was written into it until `fill_made_way` gives it the rest.
  static MADE_WAY: std::cell::RefCell<Vec<Vec<u8>>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Forget the directories made where links stood: a command begins to write.
pub(crate) fn made_way_begin() {
  MADE_WAY.with(|made| made.borrow_mut().clear());
}

/// What `fill_made_way` wrote, and what it could not.
#[derive(Default)]
pub(crate) struct Filled {
  pub(crate) placed: Vec<(Vec<u8>, Indexed)>,
  pub(crate) unwritten: Vec<(Vec<u8>, String)>,
  /// What a swap took out of a path as it was filled: nothing was there a moment before.
  pub(crate) displaced: Vec<(PathBuf, PathBuf)>,
}

/// Give each directory a write made where a link stood (since `made_way_begin`) every file the
/// index has under it that is not on disk, and that the command neither wrote nor removed (`own`).
/// A link put on the way since the command looked makes way for the directory, and the directory
/// so made held only what the command had to write: the rest of it was not on disk, the command
/// said it was done, and the next commit published their removal (hundredth round: a restore with
/// a removal under it, the link made a moment before the file was looked at, a sync, a push
/// catching up, `nv git switch`, `reset --hard`). The index has what the workspace held there
/// when it was last looked at, and the link that stood there is kept by the command, as it keeps
/// anything that was put where it writes.
pub(crate) fn fill_made_way(store: &mut Store, root: &Path, index: &Index, own: &dyn Fn(&[u8]) -> bool) -> Result<Filled> {
  let mut filled = Filled::default();
  let mut done: Vec<Vec<u8>> = Vec::new();
  loop {
    let dirs: Vec<Vec<u8>> = MADE_WAY.with(|made| std::mem::take(&mut *made.borrow_mut()));
    if dirs.is_empty() {
      break;
    }
    for dir in dirs {
      if done.contains(&dir) {
        continue;
      }
      done.push(dir.clone());
      for path in index.paths_under(&dir) {
        if own(&path) || filled.placed.iter().any(|(at, _)| *at == path) {
          continue;
        }
        let Some(known) = index.get(&path) else { continue };
        // Made a link again: the writer's, and nothing is written beyond it.
        if link_on_the_way(root, &path).is_some() {
          filled.unwritten.push((path, "a link stands where its directory is: nothing is written beyond it".to_string()));
          continue;
        }
        if std::fs::symlink_metadata(root.join(to_path(&path))).is_ok() {
          continue;
        }
        let (result, displaced) = swapping(|| place(store, root, &path, known.entry));
        filled.displaced.extend(displaced);
        match result {
          Ok(indexed) => filled.placed.push((path, indexed)),
          Err(e) => filled.unwritten.push((path, e)),
        }
      }
    }
  }
  Ok(filled)
}

/// While it is held, what is set aside and looked at is removed only when it is let go of, after
/// the files are written: removed one by one between the writes, each removal went into what the
/// next file's sync waited for, and a restore of 2,000 files took 11% longer. Left behind by a
/// kill, they are under `.nv/writing`, which the next command clears of what the store has
/// (`rescue_aside`).
pub(crate) struct SetAside(());

impl SetAside {
  pub(crate) fn hold() -> SetAside {
    SetAside(())
  }
}

impl Drop for SetAside {
  fn drop(&mut self) {
    for (aside, read) in LEFT_ASIDE.with(|left| std::mem::take(&mut *left.borrow_mut())) {
      // Written to since it was read, by a writer that opened it before it was swapped out and
      // wrote after (`echo > file`: truncated first, written after): what reached it is in no
      // state, and it is kept, not removed (sixty-third round: removed with the bytes in it).
      if let Some(read) = read
        && std::fs::symlink_metadata(&aside).is_ok_and(|meta| meta.is_file() && stood(&meta) != read)
      {
        keep_written_late(&aside);
        continue;
      }
      if std::fs::remove_file(&aside).is_err() {
        let _ = std::fs::remove_dir(&aside);
      }
    }
  }
}

thread_local! {}

/// Run `place` with what it writes swapped in for what is at the path at that moment, which is
/// handed back, set aside under a name of nv's, for the caller to look at and remove (sixtieth
/// round: a file renamed over the path after the last look, a file made where there was none, a
/// link put in its place, were taken away by the rename and in no state; holding the file open
/// kept only what was written into that file). Where the file system cannot swap two names at
/// once, the rename takes what is there, as before.
pub(crate) fn swapping<T>(place: impl FnOnce() -> Result<T>) -> (Result<T>, Vec<(PathBuf, PathBuf)>) {
  SWAPPING.with(|on| on.set(true));
  DISPLACED.with(|at| at.borrow_mut().clear());
  let out = place();
  SWAPPING.with(|on| on.set(false));
  (out, DISPLACED.with(|at| std::mem::take(&mut *at.borrow_mut())))
}

/// Put `temp` at `dest`, what is at `dest` that moment set aside at `temp` (`DISPLACED`). A
/// directory with something in it is never set aside: swapped back, and refused as a rename
/// over it is.
fn swap_into(temp: &Path, root: &Path, dest: &Path) -> std::io::Result<()> {
  use std::os::unix::fs::MetadataExt;
  let ours = std::fs::symlink_metadata(temp).ok().map(|meta| (meta.dev(), meta.ino()));
  // Put into the directory as it is held open, never through a link put on the way since the
  // command looked.
  let rel = dest.strip_prefix(root).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
  let at = under(root, rel.as_os_str().as_bytes(), true)?;
  for _ in 0..8 {
    match exchange_at(temp, &at) {
      Ok(()) => {
        let out = std::fs::symlink_metadata(temp);
        if out.as_ref().is_ok_and(|meta| meta.is_dir()) && !remove_empty_dirs(temp) {
          let back = exchange_at(temp, &at);
          // What comes back is the file written here, unless a writer renamed theirs over the path
          // in between: that one stays where it is, under a name the next command moves to
          // `.nv/aside` (sixty-second round: it was removed as the file written here).
          let came_back = std::fs::symlink_metadata(temp).ok().map(|meta| (meta.dev(), meta.ino()));
          if came_back.is_some() && came_back == ours {
            let _ = std::fs::remove_file(temp);
          } else if came_back.is_some() {
            // Out of the way of the caller, which removes what it wrote when the write fails.
            let mut kept = temp.as_os_str().to_os_string();
            kept.push("-back");
            let _ = rename_new(temp, Path::new(&kept));
          }
          back?;
          return Err(std::io::Error::from_raw_os_error(libc::EISDIR));
        }
        if out.is_ok_and(|meta| !meta.is_dir()) {
          DISPLACED.with(|at| at.borrow_mut().push((dest.to_path_buf(), temp.to_path_buf())));
        }
        return Ok(());
      }
      // Nothing at the path: put there only where still nothing is.
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => match rename_new_at(temp, &at) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
        Err(e) if cannot_swap(&e) => break,
        Err(e) => return Err(e),
      },
      Err(e) if cannot_swap(&e) => break,
      Err(e) => return Err(e),
    }
  }
  rename_at(temp, &at)
}

/// Remove a directory that holds nothing but directories that hold nothing, as a plain write
/// there makes way for them: whether it is gone. One with a file or a link in it stays whole.
fn remove_empty_dirs(dir: &Path) -> bool {
  let Ok(entries) = std::fs::read_dir(dir) else { return false };
  for entry in entries {
    let Ok(entry) = entry else { return false };
    if !entry.file_type().is_ok_and(|kind| kind.is_dir()) || !remove_empty_dirs(&entry.path()) {
      return false;
    }
  }
  std::fs::remove_dir(dir).is_ok()
}

fn cannot_swap(e: &std::io::Error) -> bool {
  matches!(e.raw_os_error(), Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP))
}

fn c_path(path: &Path) -> std::io::Result<std::ffi::CString> {
  std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))
}

/// A name in a directory of the workspace, the directory held open: what is done to it is done
/// there, wherever a writer moves things meanwhile, and never beyond a link put on the way.
struct Under {
  dir: std::os::fd::OwnedFd,
  name: std::ffi::CString,
}

/// `path` of the workspace at `root`, its directory opened one name at a time from `root`, none
/// of them followed where it is a link (sixty-fifth round: a link to a directory outside, put
/// where one of the workspace's was between a restore's look for links and its write, had the
/// file written there, over one of the same name). A directory not there is made where `make`.
/// A link or a file on the way is an error that names it.
fn under(root: &Path, path: &[u8], make: bool) -> std::io::Result<Under> {
  use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
  let open = |at: libc::c_int, name: &std::ffi::CStr, follow: bool| -> std::io::Result<OwnedFd> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | if follow { 0 } else { libc::O_NOFOLLOW };
    // SAFETY: a NUL-terminated name, and a descriptor that is open or AT_FDCWD.
    let fd = unsafe { libc::openat(at, name.as_ptr(), flags) };
    if fd < 0 { Err(std::io::Error::last_os_error()) } else { Ok(unsafe { OwnedFd::from_raw_fd(fd) }) }
  };
  let mut dir = open(libc::AT_FDCWD, &c_path(root)?, true)?;
  let mut parts: Vec<&[u8]> = path.split(|&b| b == b'/').collect();
  let name = parts.pop().unwrap_or_default();
  let mut upto = 0;
  for part in parts {
    upto += part.len() + 1;
    let part = std::ffi::CString::new(part).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))?;
    let next = match open(dir.as_raw_fd(), &part, false) {
      Err(e) if make && e.kind() == std::io::ErrorKind::NotFound => {
        // SAFETY: as above.
        if unsafe { libc::mkdirat(dir.as_raw_fd(), part.as_ptr(), 0o777) } != 0 {
          let e = std::io::Error::last_os_error();
          if e.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(e);
          }
        }
        open(dir.as_raw_fd(), &part, false)
      }
      other => other,
    };
    dir = next.map_err(|e| match e.raw_os_error() {
      Some(libc::ELOOP | libc::ENOTDIR) => std::io::Error::other(format!(
        "{} is not a directory now (a link or a file was put there): nothing is written or removed beyond it",
        String::from_utf8_lossy(&path[..upto - 1])
      )),
      _ => e,
    })?;
  }
  Ok(Under { dir, name: std::ffi::CString::new(name).map_err(|_| std::io::Error::from_raw_os_error(libc::EINVAL))? })
}

/// Rename where nothing is at the new name.
#[cfg(target_os = "linux")]
fn rename_new(a: &Path, b: &Path) -> std::io::Result<()> {
  let (a, b) = (c_path(a)?, c_path(b)?);
  // SAFETY: both are NUL-terminated paths that live across the call.
  let done = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn rename_new(a: &Path, b: &Path) -> std::io::Result<()> {
  let (a, b) = (c_path(a)?, c_path(b)?);
  // SAFETY: both are NUL-terminated paths that live across the call.
  let done = unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_EXCL) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Swap two names at once, the second in a directory held open.
#[cfg(target_os = "linux")]
fn exchange_at(a: &Path, b: &Under) -> std::io::Result<()> {
  use std::os::fd::AsRawFd;
  let a = c_path(a)?;
  // SAFETY: NUL-terminated names that live across the call, and an open descriptor.
  let done = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), b.dir.as_raw_fd(), b.name.as_ptr(), libc::RENAME_EXCHANGE) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// `rename_new`, the second name in a directory held open.
#[cfg(target_os = "linux")]
fn rename_new_at(a: &Path, b: &Under) -> std::io::Result<()> {
  use std::os::fd::AsRawFd;
  let a = c_path(a)?;
  // SAFETY: as above.
  let done = unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), b.dir.as_raw_fd(), b.name.as_ptr(), libc::RENAME_NOREPLACE) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn exchange_at(a: &Path, b: &Under) -> std::io::Result<()> {
  use std::os::fd::AsRawFd;
  let a = c_path(a)?;
  // SAFETY: as above.
  let done = unsafe { libc::renameatx_np(libc::AT_FDCWD, a.as_ptr(), b.dir.as_raw_fd(), b.name.as_ptr(), libc::RENAME_SWAP) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn rename_new_at(a: &Path, b: &Under) -> std::io::Result<()> {
  use std::os::fd::AsRawFd;
  let a = c_path(a)?;
  // SAFETY: as above.
  let done = unsafe { libc::renameatx_np(libc::AT_FDCWD, a.as_ptr(), b.dir.as_raw_fd(), b.name.as_ptr(), libc::RENAME_EXCL) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn exchange_at(_: &Path, _: &Under) -> std::io::Result<()> {
  Err(std::io::Error::from_raw_os_error(libc::ENOSYS))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rename_new_at(_: &Path, _: &Under) -> std::io::Result<()> {
  Err(std::io::Error::from_raw_os_error(libc::ENOSYS))
}

/// A rename from `a` to the name in a directory held open, over what is there.
fn rename_at(a: &Path, b: &Under) -> std::io::Result<()> {
  use std::os::fd::AsRawFd;
  let a = c_path(a)?;
  // SAFETY: as above.
  let done = unsafe { libc::renameat(libc::AT_FDCWD, a.as_ptr(), b.dir.as_raw_fd(), b.name.as_ptr()) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// A rename of the name in a directory held open to `b`.
fn rename_from(a: &Under, b: &Path) -> std::io::Result<()> {
  use std::os::fd::AsRawFd;
  let b = c_path(b)?;
  // SAFETY: as above.
  let done = unsafe { libc::renameat(a.dir.as_raw_fd(), a.name.as_ptr(), libc::AT_FDCWD, b.as_ptr()) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Remove the name in a directory held open: a file or a link, or with `dir` an empty directory.
fn remove_at(a: &Under, dir: bool) -> std::io::Result<()> {
  use std::os::fd::AsRawFd;
  // SAFETY: as above.
  let done = unsafe { libc::unlinkat(a.dir.as_raw_fd(), a.name.as_ptr(), if dir { libc::AT_REMOVEDIR } else { 0 }) };
  if done == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn rename_new(_: &Path, _: &Path) -> std::io::Result<()> {
  Err(std::io::Error::from_raw_os_error(libc::ENOSYS))
}

/// Remove a file of the workspace by setting it aside first, under a name of nv's: what stood at
/// the path at that moment is handed back for the caller to look at and remove, and the
/// directories it leaves empty go. A directory at the path is removed as `unplace` removes it.
pub(crate) fn unplace_setting_aside(root: &Path, path: &[u8]) -> (bool, Option<PathBuf>) {
  if link_on_the_way(root, path).is_some() {
    return (true, None);
  }
  let dest = root.join(to_path(path));
  match std::fs::symlink_metadata(&dest) {
    Ok(meta) if !meta.is_dir() => {}
    _ => return (unplace(root, path), None),
  }
  let aside = writing_name_as(root, &dest, ASIDE_PREFIX);
  // Taken from the directory as it is held open: a link put on the way since is not followed.
  let Ok(at) = under(root, path, false) else { return (true, None) };
  if rename_from(&at, &aside).is_err() {
    return (unplace(root, path), None);
  }
  // The file is out of the path: what stands there now a writer put there since, and it stays
  // (sixty-second round: it was removed as the file, and was in no state). Only the directories
  // left empty go.
  (unplace_dirs(root, path), Some(aside))
}

/// The directories a file removed from `path` left empty, removed as `unplace` removes them: the
/// file itself is not touched.
fn unplace_dirs(root: &Path, path: &[u8]) -> bool {
  let dest = root.join(to_path(path));
  let standing = std::env::current_dir().ok();
  let stood_in = |d: &Path| standing.as_ref().is_some_and(|cwd| std::fs::canonicalize(d).is_ok_and(|d| cwd.starts_with(d)));
  crate::limits::die_at("unplace-file");
  let mut dir = dest.parent();
  while let Some(d) = dir.filter(|d| *d != root) {
    if stood_in(d) || std::fs::remove_dir(d).is_err() {
      break;
    }
    dir = d.parent();
  }
  true
}

/// What was set aside from a path, as it stood: stored and handed back where it is not `looked`
/// (what the command last saw there), and removed either way.
/// `held` is the file looked at, held open since, and how it stood then: where what was set aside
/// is that file, and nothing about it changed since, it is not read again.
pub(crate) fn set_aside_kept(
  store: &mut Store,
  aside: &Path,
  looked: Option<Entry>,
  held: Option<(&std::fs::File, Option<Moment>)>,
) -> Result<Option<Entry>> {
  let meta = std::fs::symlink_metadata(aside).ok();
  let read = meta.as_ref().filter(|meta| meta.is_file()).map(stood);
  // The file held open, as it was last looked at: its moment names it (device and inode), so
  // the name it was set aside under is all that is looked at again.
  let unchanged = match (&meta, held) {
    (Some(meta), Some((_, Some(mark)))) => same_but_renamed(moment_in(meta), mark),
    _ => false,
  };
  // What is no file and no link (a pipe, say) is not opened, and what may not be read is not
  // taken for nothing: neither is removed, both are kept as they are (sixty-first round: a pipe
  // put at the path in the window had the restore wait on it for ever; a file it could not read
  // was removed, and the restore said nothing).
  let found = match meta {
    Some(meta) if !meta.is_dir() && !unchanged => {
      let readable = (meta.is_file() || meta.file_type().is_symlink()).then(|| read_content(aside, &meta).ok()).flatten();
      if readable.is_none() {
        keep_unread(aside);
        return Ok(None);
      }
      readable
    }
    _ => None,
  };
  let kept = match found {
    Some((mode, bytes)) => {
      let id = object_id(Kind::Blob, &bytes);
      if looked.is_some_and(|looked| looked.mode == mode && looked.id == id) {
        None
      } else {
        // Stored now, and in a state only when the command records one: until then it goes by a
        // name the next command keeps whatever the store has, should this one be killed first.
        // Only what a writer put at the path in the window is renamed: one file in a race.
        let kept = Some(Entry { mode, id: store.put(Kind::Blob, &bytes, looked.map(|looked| looked.id))? });
        // In the store's segment before it goes by a name that says so: a small content waits in
        // memory, and a write that failed after (a full disk) left it nowhere, its file removed
        // with what was looked at (sixty-second round). Failing here, it keeps its name, and the
        // next command moves it to `.nv/aside`.
        store.flush()?;
        if let Some(name) = aside.file_name().and_then(|name| name.to_str()).and_then(|name| name.strip_prefix(ASIDE_PREFIX)) {
          let pending = aside.with_file_name(format!("{KEPT_PREFIX}{name}"));
          if std::fs::rename(aside, &pending).is_ok() {
            LEFT_ASIDE.with(|left| left.borrow_mut().push((pending, read)));
            return Ok(kept);
          }
        }
        kept
      }
    }
    None => None,
  };
  LEFT_ASIDE.with(|left| left.borrow_mut().push((aside.to_path_buf(), read)));
  Ok(kept)
}

/// How a file set aside stood when it was read, as a rename leaves it: size, time written, inode.
type Stood = (u64, i64, i64, u64);

fn stood(meta: &std::fs::Metadata) -> Stood {
  use std::os::unix::fs::MetadataExt;
  (meta.len(), meta.mtime(), meta.mtime_nsec(), meta.ino())
}

/// Move `from` into `.nv/aside` (`to`) under `name`, or under `name` and a number where that is
/// taken: never over what is kept there (sixty-second round: process numbers come round, and a
/// later process's file of the same name replaced the earlier one's). Where it went.
fn move_aside(from: &Path, to: &Path, name: &str) -> std::io::Result<PathBuf> {
  std::fs::create_dir_all(to)?;
  for n in 0..10_000u32 {
    let at = if n == 0 { to.join(name) } else { to.join(format!("{name}.{n}")) };
    match rename_new(from, &at) {
      Ok(()) => return Ok(at),
      Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
      Err(e) if cannot_swap(&e) => {
        if std::fs::symlink_metadata(&at).is_ok() {
          continue;
        }
        return std::fs::rename(from, &at).map(|()| at);
      }
      Err(e) => return Err(e),
    }
  }
  Err(std::io::Error::from_raw_os_error(libc::EEXIST))
}

/// Move what was taken out of a path, read, and written to after, to `.nv/aside`, and say where.
fn keep_written_late(aside: &Path) {
  let Some(to) = aside.parent().and_then(aside_dir) else { return };
  let tag = aside.parent().and_then(|dir| dir.file_name()).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
  let name = format!("{tag}-{}", aside.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default());
  match move_aside(aside, &to, &name) {
    Ok(at) => eprintln!(
      "nv: a file nv wrote over was written to after nv had read it, by a writer that had it open: what it holds now is in no state, and is kept as it is, at {}. Nothing removes it",
      at.display()
    ),
    Err(e) => eprintln!("nv: a file nv wrote over was written to after nv had read it, and is left at {}: {e}", aside.display()),
  }
}

/// Move what was taken out of a path and cannot be read to `.nv/aside`, and say where.
fn keep_unread(aside: &Path) {
  let Some(to) = aside.parent().and_then(aside_dir) else { return };
  let tag = aside.parent().and_then(|dir| dir.file_name()).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
  let name = format!("{tag}-{}", aside.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default());
  match move_aside(aside, &to, &name) {
    Ok(at) => eprintln!(
      "nv: what was put at a path while nv wrote there is no file it can read (a pipe, or one it may not read): it is kept as it was, at {}. Nothing removes it",
      at.display()
    ),
    Err(e) => eprintln!("nv: what was put at a path while nv wrote there cannot be read, and is left at {}: {e}", aside.display()),
  }
}

/// A name for a file of the tree while it is made, on the file system the tree is on, so that it
/// is put in place by a rename. In a workspace it is under `.nv/writing`, in a directory of each
/// thread's own (one directory for all made a checkout's threads queue for it): never in the
/// tree, where a kill would leave it to be committed, never as long as a name of the tree can
/// be, and never over anything (sixth pass: a name beside the file was too long for a name of 245
/// bytes, was left in the tree by a kill, and wrote over an untracked file of that name). Outside
/// a workspace, a short name beside the file, made only where nothing is.
fn writing_name(root: &Path, dest: &Path) -> PathBuf {
  let prefix = if SWAPPING.with(std::cell::Cell::get) { ASIDE_PREFIX } else { "" };
  writing_name_as(root, dest, prefix)
}

/// What names a file under `.nv/writing` that is, or once swapped in is, what stood at a path of
/// the tree: a writer's, and never removed unread (`rescue_aside`).
const ASIDE_PREFIX: &str = "s";

/// What names a file under `.nv/writing` that was set aside, differed from what the command looked
/// at, and is stored but not yet in a state: kept by the next command whatever the store has.
const KEPT_PREFIX: &str = "k";

/// `writing_name`, the name starting with `prefix`.
fn writing_name_as(root: &Path, dest: &Path, prefix: &str) -> PathBuf {
  static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  static THREADS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  thread_local! {
    static THREAD: u64 = THREADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  }
  thread_local! {
    /// The workspace this thread last wrote into, and its directory there: made once, not for
    /// every file. (Nothing removes it while a command runs; were it gone, the name is found
    /// free, and the write that fails says so.)
    static MADE: std::cell::RefCell<Option<(PathBuf, Option<PathBuf>)>> = const { std::cell::RefCell::new(None) };
  }
  static PID: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
  let pid = *PID.get_or_init(std::process::id);
  let dir = MADE.with(|made| {
    let mut made = made.borrow_mut();
    if let Some((at, dir)) = made.as_ref().filter(|(at, _)| at == root) {
      let _ = at;
      return dir.clone();
    }
    let meta = root.join(META);
    let dir = if meta.is_dir() {
      let writing = meta.join("writing");
      sweep_writing(root);
      // Emptied as it is made: what is in it is from a process that had this number before, or
      // what this thread wrote and put in place. Then nothing is there but what this thread
      // makes, and a name is not asked after before each file (a look for each of 2,000 files).
      let mut dir = writing.join(format!("{pid}-{}", THREAD.with(|t| *t)));
      if rescue_aside(&dir) {
        let _ = std::fs::remove_dir_all(&dir);
      } else {
        // What could not be moved stays, and this thread writes beside it.
        let mut n = 0;
        while std::fs::symlink_metadata(&dir).is_ok() {
          n += 1;
          dir = writing.join(format!("{pid}-{}-{n}", THREAD.with(|t| *t)));
        }
      }
      if std::fs::create_dir_all(&dir).is_ok() {
        MADE_HERE.lock().unwrap_or_else(|e| e.into_inner()).push(dir.clone());
      }
      Some(dir)
    } else {
      None
    };
    *made = Some((root.to_path_buf(), dir.clone()));
    dir
  });
  loop {
    let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = match &dir {
      Some(dir) => return dir.join(format!("{prefix}{n}")),
      None => dest.with_file_name(format!(".nv-{pid}-{n}")),
    };
    if std::fs::symlink_metadata(&name).is_err() {
      return name;
    }
  }
}

/// The directories of `.nv/writing` this process made (`writing_name_as`).
static MADE_HERE: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

/// Remove the directories of `.nv/writing` this process made and left empty, as it ends: what is
/// in one is kept for the next command to deal with (seventy-second round: every command that
/// wrote a file left its empty directory there until the next one that wrote).
pub fn writing_finished() {
  for dir in MADE_HERE.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
    let _ = std::fs::remove_dir(dir);
  }
}

/// What a command that was killed left in `.nv/writing`, half written or taken out of a path:
/// kept in `.nv/aside` where it may be a writer's, and the rest removed, by the first write of the
/// next command, once (thirteenth round: left for good), or first thing by a command that finishes
/// one cut short, which may have nothing left to write (sixty-fourth round: a finished sync wrote
/// nothing, and a save a killed one had taken out of its path stayed there unnamed). A directory
/// is named for the process that made it; one whose process still lives is its own to remove.
pub(crate) fn sweep_writing(root: &Path) {
  // Once for each workspace: `nv take` writes in a copy before it writes here.
  static SWEPT: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());
  let mut swept = SWEPT.lock().unwrap_or_else(|held| held.into_inner());
  if swept.iter().any(|at| at == root) {
    return;
  }
  swept.push(root.to_path_buf());
  let writing = root.join(META).join("writing");
  for entry in std::fs::read_dir(&writing).into_iter().flatten().flatten() {
    let name = entry.file_name().to_string_lossy().into_owned();
    let owner = name.split_once('-').and_then(|(pid, _)| pid.parse::<u32>().ok());
    if owner.is_some_and(process_gone) && rescue_aside(&entry.path()) {
      let _ = std::fs::remove_dir_all(entry.path());
    }
  }
}

/// Clear a workspace's `.nv` of the files a command killed between writing one whole and renaming
/// it left there, under a name of its process (`.workspace.tmp<pid>`, `index.tmp<pid>`), once a
/// process, before its first such write (twelfth round: one was left for every kill, and nothing
/// took them away). One listing of `.nv`, which holds a few dozen names.
pub(crate) fn clear_meta_once(meta: &Path) {
  static SWEPT: std::sync::Once = std::sync::Once::new();
  SWEPT.call_once(|| {
    for entry in std::fs::read_dir(meta).into_iter().flatten().flatten() {
      let name = entry.file_name();
      let owner = name.to_str().and_then(|name| name.rsplit_once(".tmp")).and_then(|(_, pid)| pid.parse::<u32>().ok());
      if owner.is_some_and(process_gone) && entry.file_type().is_ok_and(|kind| kind.is_file()) {
        let _ = std::fs::remove_file(entry.path());
      }
    }
  });
}

/// Where what a swap took out of a path is kept when nothing could read it, or a command stopped
/// before it was kept in a state: `.nv/aside`, which nothing removes.
fn aside_dir(writing_dir: &Path) -> Option<PathBuf> {
  // `<workspace>/.nv/writing/<pid>-<thread>`
  Some(writing_dir.parent()?.parent()?.join("aside"))
}

/// Move what a swap took out of the workspace's paths, left in a directory of `.nv/writing` by a
/// command that stopped before it kept it (killed, out of space, out of time), to `.nv/aside`,
/// and say so: it may be a writer's save and is in no state (sixty-first round: the next command
/// removed it with the rest of what the stopped one left). A file of this kind not yet swapped
/// in is the stopped command's own, and moved too: which of the two it is, nothing says.
/// Whether everything of this kind is out of `dir`: where something could not be moved, `dir` is
/// not to be removed (sixty-second round: with no inode left to make `.nv/aside`, the sweep
/// removed what it could not move).
#[must_use]
fn rescue_aside(dir: &Path) -> bool {
  let Some(to) = aside_dir(dir) else { return true };
  let mut all = true;
  let tag = dir.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
  let mut moved = Vec::new();
  // The store is opened only where something was left.
  let mut store: Option<Option<Store>> = None;
  for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
    let name = entry.file_name();
    let name_said = name.to_string_lossy();
    if !name_said.starts_with(ASIDE_PREFIX) && !name_said.starts_with(KEPT_PREFIX) {
      continue;
    }
    // Set aside and not differing from anything the store has: the stopped command's own file,
    // not yet swapped in, or what stood at the path and was recorded before it was written over
    // (a writer's save the command took out and did not look at is in no state, and is kept).
    if name_said.starts_with(ASIDE_PREFIX) {
      let store = store.get_or_insert_with(|| {
        let root = dir.parent()?.parent()?.parent()?;
        Store::open(&Workspace::open(root).ok()?.store).ok()
      });
      let known = std::fs::symlink_metadata(entry.path())
        .ok()
        .filter(|meta| meta.is_file() || meta.file_type().is_symlink())
        .and_then(|meta| read_content(&entry.path(), &meta).ok())
        .is_some_and(|(_, bytes)| store.as_ref().is_some_and(|store| store.contains(&object_id(Kind::Blob, &bytes))));
      if known {
        continue;
      }
    }
    match move_aside(&entry.path(), &to, &format!("{tag}-{}", name.to_string_lossy())) {
      Ok(at) => moved.push(at),
      Err(e) => {
        all = false;
        eprintln!(
          "nv: what a command that stopped took out of a path, and may be a writer's, cannot be moved to {}: {e}. It is left at {}",
          to.display(),
          entry.path().display()
        );
      }
    }
  }
  if !moved.is_empty() {
    eprintln!(
      "nv: a command that stopped while it wrote files here had taken {} out of their paths and not yet kept them: they may be what a writer put there, and are kept, unread, in {} ({}). Nothing removes them",
      if moved.len() == 1 { "one".to_string() } else { format!("{}", moved.len()) },
      to.display(),
      moved.iter().filter_map(|at| at.file_name()).map(|name| name.to_string_lossy().into_owned()).collect::<Vec<_>>().join(", ")
    );
  }
  all
}

/// Whether the process of that number is another than this one and is not there any more: what
/// it left under its number is nobody's.
pub(crate) fn process_gone(pid: u32) -> bool {
  // SAFETY: signal 0 sends nothing; it asks whether the process is there.
  pid != std::process::id()
    && i32::try_from(pid).is_ok_and(|pid| {
      pid > 0
        && ((unsafe { libc::kill(pid, 0) } == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH))
          || process_ended(pid))
    })
}

/// Whether a process that is still there has ended, and waits only to be reaped: a zombie holds
/// nothing and does nothing more (thirtieth round: forks killed with their parent, orphans nothing
/// on the machine reaped, kept what they left beside their target for ever). Read from `/proc`
/// on Linux, and from the kernel's word on the process on macOS; elsewhere a process that is
/// there is taken to be running.
#[cfg(target_os = "macos")]
fn process_ended(pid: i32) -> bool {
  // SAFETY: a zeroed `proc_bsdinfo` is a valid one, and the kernel writes at most its size. The
  // kernel looks among processes that have ended only when asked to (`arg` 1); without it a
  // zombie is not found at all.
  let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
  let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
  let got = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 1, (&raw mut info).cast(), size) };
  got == size && info.pbi_status == libc::SZOMB
}

#[cfg(not(target_os = "macos"))]
fn process_ended(pid: i32) -> bool {
  let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
  // The state follows the name, which is in parentheses and may hold anything, the last `)` ends it.
  stat.rsplit_once(") ").is_some_and(|(_, rest)| rest.starts_with(['Z', 'X']))
}

fn shared_dirs(files_dir: &Path) -> Result<()> {
  for byte in 0..=255u8 {
    let dir = files_dir.join(hex(&[byte]));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
  }
  Ok(())
}

/// An index entry for a file placed with this size and time, nv having put it in place by `at`.
/// A time too close to `now` is not trusted: see `RACY_NANOS`.
fn vouch(entry: Entry, size: u64, mtime: u128, at: u128, now: u128) -> Indexed {
  // nv had written the file by `at`: a change the file system dates later is somebody else's. The
  // moment itself is noted the first time it is looked at. Not the end of the command: a file
  // edited while the command went on writing others, its time put back, was taken as nv's own
  // (sixty-sixth round: a restore wrote over the edit, a sync's commit left it out).
  // nv wrote it: the kernel gave it its time, and that time says how fine the file system keeps one.
  Indexed { entry, size, mtime: if racy(mtime, now, coarse(mtime)) { 0 } else { mtime }, ctime: NOT_AFTER | at as u64 }
}

/// The time by the file system's own clock, which dates every change to the files beside `dir`:
/// the change time of a file written there just now, less a nanosecond, so that a change dated
/// the same is not taken for one made before. A change made after this is dated after it.
fn fs_clock(dir: &Path) -> Result<u128> {
  let probe = dir.join(format!("clock-{}", std::process::id()));
  let written = std::fs::write(&probe, b"").and_then(|()| std::fs::symlink_metadata(&probe));
  let _ = std::fs::remove_file(&probe);
  let meta = written.map_err(|e| format!("cannot write {}: {e}", probe.display()))?;
  Ok(u128::from(ctime_of(&meta)).saturating_sub(1).min(now_nanos()))
}

/// The files one command wrote, and what the index should hold for each.
/// Whether a file's time can be trusted is judged when the command is done
/// writing, not as each file lands: judged at once, every file is younger
/// than `RACY_NANOS` and the next look would read them all again.
#[derive(Default)]
pub(crate) struct Placed(Vec<(Vec<u8>, Indexed)>);

impl Placed {
  pub(crate) fn add(&mut self, path: Vec<u8>, placed: Indexed) {
    self.0.push((path, placed));
  }
  pub(crate) fn into_index(self, index: &mut Index) {
    let now = now_nanos();
    for (path, placed) in self.0 {
      // When it was put in place, as `place` says; or, for one placed otherwise, the end.
      let at = if placed.ctime == 0 { now } else { u128::from(placed.ctime) };
      index.insert(path, vouch(placed.entry, placed.size, placed.mtime, at, now));
    }
  }
}

/// Write one file of a commit into a workspace, from the store's shared
/// copy, and say what it is on disk: its entry, size and time as they are,
/// for `Placed` to judge.
pub(crate) fn place(store: &mut Store, root: &Path, path: &[u8], entry: Entry) -> Result<Indexed> {
  place_with(store, root, path, entry, &mut Eols::of_worktree(root))
}

fn is_attributes(path: &[u8]) -> bool {
  path.rsplit(|&b| b == b'/').next() == Some(b".gitattributes")
}

/// The content of a regular file as its rules want it in a workspace, when
/// that is not the content stored: the file is then written as it is, and
/// shares nothing with the store's copy.
fn converted(store: &mut Store, eols: &mut Eols, path: &[u8], entry: Entry) -> Result<Option<std::sync::Arc<Vec<u8>>>> {
  if eols.none() || (entry.mode != 0o100644 && entry.mode != 0o100755) {
    return Ok(None);
  }
  let how = eols.how(path);
  if !matches!(how, crate::eol::How::Text { crlf: true, .. }) {
    return Ok(None);
  }
  Ok(crate::eol::to_worktree(how, &blob(store, &entry.id)?).map(std::sync::Arc::new))
}

/// The line-ending rules of a tree about to be written: the `.gitattributes`
/// among `found`, and for a view of part of the tree, those above the view.
fn tree_eols(store: &mut Store, root: Id, found: &[(Vec<u8>, Entry)], prefixes: &[Vec<u8>]) -> Result<Eols> {
  let mut files: Vec<(Vec<u8>, Entry)> =
    found.iter().filter(|(path, entry)| is_attributes(path) && entry.mode & 0o170000 == 0o100000).cloned().collect();
  for prefix in prefixes {
    let mut dir = prefix.as_slice();
    loop {
      dir = dir.iter().rposition(|&b| b == b'/').map_or(&dir[..0], |at| &dir[..at]);
      let path = if dir.is_empty() { b".gitattributes".to_vec() } else { [dir, b"/.gitattributes"].concat() };
      if !files.iter().any(|(p, _)| *p == path)
        && let Some(entry) = crate::manifest::lookup(store, root, &path)?
        && entry.mode & 0o170000 == 0o100000
      {
        files.push((path, entry));
      }
      if dir.is_empty() {
        break;
      }
    }
  }
  let mut read = Vec::with_capacity(files.len());
  for (path, entry) in files {
    let dir = path.len().saturating_sub(".gitattributes".len() + 1);
    read.push((path[..dir].to_vec(), blob(store, &entry.id)?));
  }
  Ok(Eols::of_files(read))
}

/// `place`, for many files of one workspace: the rules are read once.
pub(crate) fn place_with(store: &mut Store, root: &Path, path: &[u8], entry: Entry, eols: &mut Eols) -> Result<Indexed> {
  place_as(store, root, path, entry, eols, None, &mut Ways::default())
}

/// The directories one command has made, or seen to be directories with no link on the way to
/// them, while it writes one file after another: a directory is asked after once, not once for
/// every file in it (mizchi/newvcs#34: a switch of 30,000 files asked 190,000 times). It holds
/// only while nothing takes a directory away again, so it is forgotten when a link is written,
/// when a file is written where one of them stood, and by whoever removes files in between.
#[derive(Default)]
pub(crate) struct Ways(std::collections::HashSet<PathBuf>);

impl Ways {
  pub(crate) fn forget(&mut self) {
    self.0.clear();
  }
}

/// The first of the directories on the way to `dir` that is not one: a file, or a link to one,
/// as a path of the tree.
fn file_in_the_way(root: &Path, dir: &Path) -> Option<Vec<u8>> {
  let below = dir.strip_prefix(root).ok()?;
  let mut at = root.to_path_buf();
  for part in below.components() {
    at.push(part);
    match std::fs::metadata(&at) {
      Ok(meta) if !meta.is_dir() => return Some(below_root(root, &at)),
      Ok(_) => {}
      Err(_) => return None,
    }
  }
  None
}

fn below_root(root: &Path, at: &Path) -> Vec<u8> {
  at.strip_prefix(root).unwrap_or(at).as_os_str().as_encoded_bytes().to_vec()
}

/// Note the directory made where `link` stood (`fill_made_way`).
fn made_way(root: &Path, link: &Path) {
  let rel = link.strip_prefix(root).unwrap_or(link).as_os_str().as_bytes().to_vec();
  MADE_WAY.with(|made| {
    let mut made = made.borrow_mut();
    if !made.contains(&rel) {
      made.push(rel);
    }
  });
}

/// `place_with`, writing `written` (bytes that are `entry` once stored) where it is given, in
/// place of what the line-ending rules would write.
fn place_as(
  store: &mut Store,
  root: &Path,
  path: &[u8],
  entry: Entry,
  eols: &mut Eols,
  written: Option<std::sync::Arc<Vec<u8>>>,
  ways: &mut Ways,
) -> Result<Indexed> {
  let files_dir = store.dir.join("files");
  let cached = shared_copy(&files_dir, &entry.id);
  let fail = |at: &Path, e: std::io::Error| format!("cannot create {}: {e}", at.display());
  let dest = root.join(to_path(path));
  let parent = dest.parent().expect("under the workspace");
  // What is written now may take a directory away: a link, or a file where a directory stood.
  if entry.mode == MODE_LINK || entry.mode == MODE_GITLINK || ways.0.contains(&dest) {
    ways.forget();
  }
  // Swapping, a writer may be at work in the workspace: its directories are looked at for each
  // file, not taken for directories once one of their files is written (sixty-first round: a
  // directory made a link between two of its files had the second written through the link).
  if SWAPPING.with(std::cell::Cell::get) || !ways.0.contains(parent) {
    // A link where a directory of the tree has to be makes way for the directory: the file is
    // written in the workspace, never wherever the link leads.
    while let Some(link) = link_on_the_way(root, path) {
      // Set aside, where the caller looks at what it takes away: a link made there after its last
      // look is the writer's, and kept (sixtieth round).
      if SWAPPING.with(std::cell::Cell::get) {
        let aside = writing_name(root, &link);
        std::fs::rename(&link, &aside).map_err(|e| fail(&link, e))?;
        DISPLACED.with(|at| at.borrow_mut().push((link.clone(), aside)));
        made_way(root, &link);
        continue;
      }
      std::fs::remove_file(&link).map_err(|e| fail(&link, e))?;
      made_way(root, &link);
    }
    std::fs::create_dir_all(parent).map_err(|e| match file_in_the_way(root, parent) {
      // Named, with what to do with it: the system's words name the file to be written, not the
      // one in its way (eighty-third round: every sync after one cut short said "File exists").
      Some(file) => format!(
        "`{}` is a file where `{}` needs a directory: nv did not write over it. Move it aside; what it holds can be put back after.",
        String::from_utf8_lossy(&file),
        String::from_utf8_lossy(path)
      ),
      None => fail(&dest, e),
    })?;
    let mut at = Some(parent);
    while let Some(dir) = at.filter(|dir| dir.starts_with(root) && *dir != root) {
      if !ways.0.insert(dir.to_path_buf()) {
        break;
      }
      at = dir.parent();
    }
  }
  let bytes = match written {
    Some(bytes) => Some(bytes),
    None => converted(store, eols, path, entry)?,
  };
  if let Some(bytes) = bytes {
    // Whatever is there, a link included, makes way: the bytes go into a file of this name, put
    // in place by a rename, so that there is no moment with no file there for a writer to make
    // one that the rename then takes away (fifty-ninth round).
    let (size, mtime, at) =
      place_one(&files_dir, root, &Job { path: path.to_vec(), entry, bytes: Some(bytes), direct: true, ready: None })?;
    return Ok(Indexed { entry, size, mtime, ctime: at as u64 });
  }
  // The store's ready copy of the file is a plain file on disk: before it is cloned it is read and
  // compared with its name, and one that is no longer the file is made again from the store.
  let ready = match entry.mode {
    MODE_GITLINK | MODE_LINK => None,
    _ => ready_copy(&cached, &entry.id),
  };
  let needs_bytes = entry.mode != MODE_GITLINK && (entry.mode == MODE_LINK || ready.is_none());
  let bytes = if needs_bytes { Some(blob(store, &entry.id)?) } else { None };
  // Where one call clones a file (macOS), that call is the copy; elsewhere the copy is made from
  // the file as it stands open.
  let ready = ready.filter(|_| cfg!(not(target_os = "macos")));
  let (size, mtime, at) = place_one(&files_dir, root, &Job { path: path.to_vec(), entry, bytes, direct: false, ready })?;
  if is_attributes(path) {
    eols.forget();
  }
  // In `ctime`, for `Placed` alone: when the file was in place.
  Ok(Indexed { entry, size, mtime, ctime: at as u64 })
}

/// Remove a file from a workspace, and the directories that leaves empty.
/// Changes in the order to make them on disk: what goes, then what comes.
/// Where two names are one file to the file system, a change may remove one
/// and write the other; written first, the file would then be removed.
pub(crate) fn removals_first(mut changes: Vec<Change>) -> Vec<Change> {
  changes.sort_by_key(|(_, entry)| entry.is_some());
  changes
}

/// The first directory on the way to `path` that is a symbolic link. What is beyond it is not
/// the workspace's: it may be anywhere on the machine.
pub(crate) fn link_on_the_way(root: &Path, path: &[u8]) -> Option<PathBuf> {
  let mut at = root.to_path_buf();
  let mut parts = path.split(|&b| b == b'/').peekable();
  while let Some(part) = parts.next() {
    if parts.peek().is_none() {
      break;
    }
    at.push(to_path(part));
    if std::fs::symlink_metadata(&at).is_ok_and(|meta| meta.file_type().is_symlink()) {
      return Some(at);
    }
  }
  None
}

pub(crate) fn unplace(root: &Path, path: &[u8]) -> bool {
  unplace_as(root, path, false)
}

/// `unplace` of a file a killed command removed before the directories it left empty: those go
/// now, the file being gone already.
pub(crate) fn unplace_left(root: &Path, path: &[u8]) -> bool {
  unplace_as(root, path, true)
}

fn unplace_as(root: &Path, path: &[u8], finishing: bool) -> bool {
  // Beyond a link there is no file of this workspace to remove: the file is gone already.
  if link_on_the_way(root, path).is_some() {
    return true;
  }
  let dest = root.join(to_path(path));
  // The directories it leaves empty go too, but not the one the command was run from, nor one
  // above it: someone stands there, and Git leaves it (twelfth round: the caller's next command
  // found its own directory gone).
  let standing = std::env::current_dir().ok();
  let stood_in = |d: &Path| standing.as_ref().is_some_and(|cwd| std::fs::canonicalize(d).is_ok_and(|d| cwd.starts_with(d)));
  // Gone already is as good as removed; still there afterwards is not. A submodule's directory
  // goes where nothing is in it, as Git removes it (`rmdir_or_warn`), and stays where something
  // is, or where someone stands (a review of the thirty-second round's pull request: a reset run
  // from inside it removed it).
  let was_there = std::fs::symlink_metadata(&dest).is_ok();
  // Removed from the directory as it is held open: a link put on the way since the look above
  // is not followed, and what is beyond it is not the workspace's.
  let Ok(at) = under(root, path, false) else { return true };
  if remove_at(&at, false).is_err() && !stood_in(&dest) {
    let _ = remove_at(&at, true);
  }
  let removed = std::fs::symlink_metadata(&dest).is_err();
  crate::limits::die_at("unplace-file");
  // A file gone already leaves its directories as they are, empty or not, as Git leaves them: it
  // removes the directories a removal of its own emptied (thirty-eighth round: `reset --hard`
  // took away a directory the user's `rm` had left empty).
  if !was_there && !finishing {
    return removed;
  }
  let mut dir = dest.parent();
  while let Some(d) = dir.filter(|d| *d != root) {
    if stood_in(d) || std::fs::remove_dir(d).is_err() {
      break;
    }
    dir = d.parent();
  }
  removed
}

/// A workspace's own unpublished changes as one commit on `onto`.
pub(crate) fn carry(store: &mut Store, onto: Id, changes: Vec<Change>, author: &str) -> Result<Id> {
  let changes = crate::manifest::in_order(changes);
  let id = Commit { parents: vec![onto], rest: rest_of(author, "snapshot"), changes }.store(store)?;
  root_of(store, &id)?;
  Ok(id)
}

#[derive(Default, Debug)]
pub struct CheckedOut {
  pub files: usize,
  pub bytes: u64,
  /// Blobs that had to be read from the store; the rest were already materialised.
  pub materialised: usize,
  /// Where the checkout finished one that was stopped: how many of the files were there.
  pub finished: Option<usize>,
}

/// Content read from the store and waiting to be written is kept below this.
const BATCH_BYTES: usize = 64 << 20;

/// Write a batch of files on every core. The files are independent, and what
/// each costs is system calls, which is where the time of a checkout goes.
fn place_all(files_dir: &Path, root: &Path, jobs: &[Job]) -> Result<Vec<(u64, u128, u128)>> {
  let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(jobs.len().div_ceil(64)).max(1);
  let chunk = jobs.len().div_ceil(threads).max(1);
  let placed: Vec<Result<Vec<(u64, u128, u128)>>> = std::thread::scope(|scope| {
    let handles: Vec<_> =
      jobs.chunks(chunk).map(|part| scope.spawn(move || part.iter().map(|job| place_one(files_dir, root, job)).collect())).collect();
    handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("a checkout thread panicked".to_string()))).collect()
  });
  let mut out = Vec::with_capacity(jobs.len());
  for part in placed {
    out.extend(part?);
  }
  Ok(out)
}

/// What stands, untracked, where the changes would write: a file under the name of one to be
/// written (to the file system's mind: on one that folds case, `WAY` is where `way` goes), or a
/// file where a directory has to be made. A link where a directory has to be is counted too,
/// unless the commit left tracks a file at that very path.
fn untracked_in_the_way(
  store: &mut Store,
  root: &Path,
  from: Option<Id>,
  changes: &[Change],
  links_make_way: bool,
  over_tracked: bool,
) -> Result<Vec<Vec<u8>>> {
  // A file removed is the one standing under another spelling only where the file system takes
  // the two for one (fifty-fifth round: with `q` leaving, an untracked file `Q` where a directory
  // `Q` had to be was not found on a file system that tells them apart, and the restore failed
  // half-way).
  let folds = root.join(META.to_ascii_uppercase()).join("workspace").is_file();
  let key = |path: &[u8]| if folds { Names::fold(path) } else { path.to_vec() };
  let leaving: std::collections::HashSet<Vec<u8>> =
    changes.iter().filter(|(_, entry)| entry.is_none()).map(|(path, _)| key(path)).collect();
  let tracked = |store: &mut Store, path: &[u8]| -> Result<bool> {
    Ok(match from {
      // As a file: a directory the commit has is not a file it has at that path.
      Some(root) => crate::manifest::lookup(store, root, path)?.is_some_and(|entry| !entry.is_dir()),
      None => false,
    })
  };
  let mut found = std::collections::BTreeSet::new();
  // Directories seen to be directories, with nothing but directories on the way to them: the
  // next file in one is not asked about them again. (Nothing is written here, so what was seen
  // holds for as long as this looks.)
  let mut plain: std::collections::HashSet<&[u8]> = Default::default();
  for (path, arriving) in changes.iter().filter(|(_, entry)| entry.is_some()) {
    let dir = path.iter().rposition(|&b| b == b'/').map_or(&path[..0], |slash| &path[..slash]);
    let known = dir.is_empty() || plain.contains(dir);
    // The directories on the way.
    let (mut upto, mut all_plain) = (0, true);
    while let Some(slash) = path[upto..].iter().position(|&b| b == b'/').filter(|_| !known) {
      let parent = &path[..upto + slash];
      upto += slash + 1;
      let Ok(meta) = std::fs::symlink_metadata(root.join(to_path(parent))) else {
        all_plain = false;
        continue;
      };
      if meta.is_dir() {
        continue;
      }
      all_plain = false;
      // Whatever stands here, file or link, nothing below it is in the workspace: what a link
      // leads to is not looked at (forty-sixth round: a file of that name in a directory outside
      // was taken for one in the way).
      if leaving.contains(&key(parent)) || tracked(store, parent)? {
        break;
      }
      // A link standing where the commit left has a directory is that directory replaced: to a
      // hard reset, which puts the directory back as Git does, it makes way (and is recorded
      // first, by the reset). To anything else it is somebody's, as a file there is: Git's
      // switch and merge refuse (twenty-first round: it was removed without a word).
      let was_dir = match from {
        Some(root) => crate::manifest::lookup(store, root, parent)?.is_some_and(|entry| entry.is_dir()),
        None => false,
      };
      if !(links_make_way && meta.file_type().is_symlink() && was_dir) {
        found.insert(parent.to_vec());
      }
      break;
    }
    // The file itself, where the commit left has none of that name. (Seen through a link, it is
    // not in the workspace at all: the link is what stands there.)
    if !known && all_plain {
      plain.insert(dir);
    }
    // What the commit tracks or the changes remove is asked first: only for the rest is the file
    // looked at (a hard reset looked at each of the 2,000 files it wrote, all of them tracked).
    if !leaving.contains(&key(path))
      && !tracked(store, path)?
      && (known || all_plain || link_on_the_way(root, path).is_none())
      && std::fs::symlink_metadata(root.join(to_path(path))).is_ok_and(|meta| !meta.is_dir())
    {
      found.insert(path.clone());
    }
    // A directory standing where a file is to be written: what is in it that the commit left does
    // not track is in the way, and so is the directory itself where nothing removes it (sixty-third
    // round: a directory Git was told to leave out, where the ref brought a file, stopped a sync
    // half-way on "Is a directory", the files before it written).
    // Another repository's commit (a gitlink) is a directory on disk, its own.
    // A tracked file made a directory since nv last looked is that directory, for a command that
    // does not look first (sixty-fourth round: a sync finishing one cut short went past what was in
    // it, left out, and the next commit removed the ref's file).
    if arriving.is_some_and(|entry| entry.mode != MODE_GITLINK && !entry.is_dir())
      && (over_tracked || !tracked(store, path)?)
      && (known || all_plain || link_on_the_way(root, path).is_none())
      && std::fs::symlink_metadata(root.join(to_path(path))).is_ok_and(|meta| meta.is_dir())
    {
      let before = found.len();
      let mut dirs = vec![path.clone()];
      while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(root.join(to_path(&dir))) else {
          found.insert(dir);
          continue;
        };
        for entry in entries {
          let Ok(entry) = entry else {
            found.insert(dir.clone());
            continue;
          };
          let below = [dir.as_slice(), b"/", entry.file_name().as_encoded_bytes()].concat();
          if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            dirs.push(below);
          } else if !leaving.contains(&key(&below)) && !tracked(store, &below)? {
            found.insert(below);
          }
        }
      }
      let was_dir = match from {
        Some(root) => crate::manifest::lookup(store, root, path)?.is_some_and(|entry| entry.is_dir()),
        None => false,
      };
      if found.len() == before && !was_dir {
        found.insert(path.clone());
      }
    }
  }
  Ok(found.into_iter().collect())
}

/// Refused, before a commit is made of what is recorded: files holding the markers a sync writes
/// where both sides changed the same lines (put back, say, by a restore after the sync's own note
/// was cleared). Called once what is on disk is recorded, so only what is recorded is read: the
/// files that differ from the last commit, as the commit would publish them.
pub(crate) fn refuse_sync_markers(store: &mut Store, ws: &Workspace) -> Result<()> {
  refuse_sync_markers_in(store, ws, ws.head)
}

/// With no Git beside the workspace no filter is run (mizchi/newvcs#37): a commit that would
/// publish a file as it is on disk, at a path `.gitattributes` puts under one, is refused and the
/// path named. A removal publishes nothing of the file; a link is not filtered by Git either; a
/// directory set whole holds what another repository committed.
fn refuse_filtered(ws: &Workspace, changes: &[Change]) -> Result<()> {
  if crate::colocated::shared(&ws.root) {
    return Ok(());
  }
  let files = changes
    .iter()
    .filter(|(_, entry)| entry.is_some_and(|e| !e.is_dir() && e.mode != MODE_LINK && e.mode != MODE_GITLINK))
    .map(|(path, _)| path.as_slice());
  let found = crate::drivers::filtered(&ws.root, files);
  if found.is_empty() {
    return Ok(());
  }
  let (paths, why) = crate::drivers::filtered_said(&found);
  Err(format!("not committed: {paths}: {why}"))
}

/// `refuse_sync_markers`, for the change from the last commit to `state`.
fn refuse_sync_markers_in(store: &mut Store, ws: &Workspace, state: Option<Id>) -> Result<()> {
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to) = (tree(store, ws.base)?, tree(store, state)?);
  let mut found = Vec::new();
  // A file the index says is still what was recorded is read from the disk, which costs less
  // than taking its content out of the store; what the index cannot vouch for is read from the store.
  let index = ws.load_index();
  let ctimes = ctimes_here(ws).0;
  for (path, entry) in crate::manifest::diff(store, from, to)? {
    let Some(entry) = entry.filter(|e| !e.is_dir() && e.mode != crate::manifest::MODE_GITLINK && e.mode != MODE_LINK) else { continue };
    let full = ws.root.join(to_path(&path));
    let on_disk = index.get(&path).filter(|known| known.entry == entry).and_then(|known| {
      let meta = std::fs::symlink_metadata(&full).ok().filter(|meta| meta.is_file())?;
      if !unchanged(&known, &meta, ctimes, modes_trusted(&ws.root)) || link_on_the_way(&ws.root, &path).is_some() {
        return None;
      }
      read_regular(&full).filter(|bytes| bytes.len() as u64 == meta.len())
    });
    let bytes = match on_disk {
      Some(bytes) => std::sync::Arc::new(bytes),
      None => match store.get(&entry.id)? {
        Some(bytes) => bytes,
        None => continue,
      },
    };
    if crate::drivers::holds_both(&ws.root, &path, &bytes) {
      found.push(String::from_utf8_lossy(&path).into_owned());
    }
  }
  if found.is_empty() {
    return Ok(());
  }
  // Files the last sync left with both versions are said to be so; others only have lines that
  // look like its markers (dogfooding: an example quoting them was said to hold both versions).
  let unsettled = unsettled(ws);
  if found.iter().any(|path| unsettled.contains(path)) {
    return Err(format!(
      "these still hold both versions between <<<<<<< and >>>>>>> markers, from the last sync: {}\nEdit them to what they should be, then commit.",
      found.join(", ")
    ));
  }
  Err(crate::drivers::marked_said(&found.join(", ")))
}

/// The bytes of a regular file at `path` itself: `None` for a link (not followed), a pipe or a
/// device (not waited on), or anything that cannot be read. What is opened is what is checked,
/// so a file replaced by a pipe in between is not read either. This is how a rules file
/// (`.gitignore`, `.gitattributes`) is read: one that is a link is no rules file, to Git as to
/// nv, and what it leads to may be outside the workspace.
pub(crate) fn read_regular(path: &Path) -> Option<Vec<u8>> {
  use std::io::Read;
  use std::os::unix::fs::OpenOptionsExt;
  let mut file = std::fs::File::options().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path).ok()?;
  if !file.metadata().ok()?.is_file() {
    return None;
  }
  let mut bytes = Vec::new();
  file.read_to_end(&mut bytes).ok()?;
  Some(bytes)
}

/// The store's ready copies, each compared with what it is a copy of: single files under
/// `files/`, and whole trees under `trees/`. They are plain files that a checkout clones without
/// reading; this reads them all. One that differs is removed, to be made again when next needed,
/// and named in what is returned.
pub fn check_copies(store: &mut Store) -> Result<Vec<String>> {
  let mut wrong = Vec::new();
  let files = store.dir.join("files");
  for dir in std::fs::read_dir(&files).into_iter().flatten().flatten() {
    for entry in std::fs::read_dir(dir.path()).into_iter().flatten().flatten() {
      let path = entry.path();
      let named = entry.file_name().to_str().and_then(crate::unhex).and_then(|bytes| Id::try_from(bytes).ok());
      let (Some(id), Ok(bytes)) = (named, std::fs::read(&path)) else { continue };
      if object_id(Kind::Blob, &bytes) != id {
        let _ = std::fs::remove_file(&path);
        wrong.push(format!("{}: the ready copy of this file had other bytes, and was removed", path.display()));
      }
    }
  }
  let trees = store.dir.join("trees");
  for entry in std::fs::read_dir(&trees).into_iter().flatten().flatten() {
    let dir = entry.path();
    let named = entry.file_name().to_str().and_then(crate::unhex).and_then(|bytes| Id::try_from(bytes).ok());
    let Some(root) = named.filter(|_| dir.is_dir()) else { continue };
    let meta_dir = trees.join(format!("{}.meta", hex(&root)));
    let was = which_dir(&dir);
    crate::limits::pause_at("copies-checking");
    let mut expected: Vec<(Vec<u8>, Entry)> = Vec::new();
    let walked = crate::manifest::walk(store, root, &[], &mut |path, file| {
      expected.push((path.to_vec(), file));
      Ok(())
    });
    // A copy of a tree the store does not have names nothing (forty-seventh round: a checkout
    // killed between the two left one, and `verify` stopped at it).
    if walked.is_err() && !store.contains(&root) {
      retire_tree(&trees, &hex(&root));
      wrong.push(format!("{}: the ready copy of a tree the store does not have, and was removed", dir.display()));
      continue;
    }
    walked?;
    let mut eols = Eols::of_worktree(&dir);
    let differs = expected.iter().filter(|(_, file)| file.mode != MODE_GITLINK).any(|(path, file)| {
      let full = dir.join(to_path(path));
      let Ok(meta) = std::fs::symlink_metadata(&full) else { return true };
      let Ok((_, bytes)) = read_content(&full, &meta) else { return true };
      object_id(Kind::Blob, &bytes) != file.id
        && crate::eol::to_store(eols.how(path), &bytes).is_none_or(|stored| object_id(Kind::Blob, &stored) != file.id)
    });
    // The index lists paths in their order as bytes; a tree walk gives `foo/bar.rs` before
    // `foo.rs` (fifty-first round: every copy of a tree with a file beside a directory of the same
    // stem was taken for damaged, and removed).
    expected.sort_by(|(a, _), (b, _)| a.cmp(b));
    let listed = Index::open(&meta_dir).entries();
    let index_differs = listed.len() != expected.len()
      || listed.iter().zip(&expected).any(|((path, known), (wanted, file))| path != wanted || known.entry != *file);
    // A copy a checkout took away, or put in place again, while it was read is not damage
    // (forty-ninth round: `verify` beside checkouts of other states removed good copies, and
    // exited 2 on a whole store).
    if (differs || index_differs) && !still_ready(&dir, &meta_dir, was) {
      continue;
    }
    if differs || index_differs {
      retire_tree(&trees, &hex(&root));
      wrong.push(format!("{}: the ready copy of this tree had a file with other bytes, and was removed", dir.display()));
    }
  }
  Ok(wrong)
}

/// Whole trees kept in the store, ready to be cloned.
const TREES_KEPT: usize = 2;

/// Take the store's ready copy of a tree out of use, and away. The index that goes with it is
/// moved aside first, then the tree, and only what is aside is removed: a tree with no index is
/// never cloned, so a kill at any point leaves no copy with some of its files under its name, and a
/// checkout that chose it before finds, after its clone, that it is not there (forty-sixth round:
/// removed where it stood, a tree killed half-way stayed, with its index, and every checkout of it
/// after had some of its files).
fn retire_tree(trees: &Path, name: &str) {
  let me = std::process::id();
  let (tree, meta) = (trees.join(name), trees.join(format!("{name}.meta")));
  // One a checkout is cloning is passed over, and the store keeps a tree more for a while
  // (fifty-first round: checkouts at once took each other's tree away, three times over, and
  // failed). Held, it is held until it is gone, so that no clone begins on it meanwhile.
  let _held = match std::fs::File::open(&tree) {
    Ok(dir) if !flocked(&dir, libc::LOCK_EX) => return,
    opened => opened.ok(),
  };
  let (tree_aside, meta_aside) = (trees.join(format!("{name}.gone.tmp{me}")), trees.join(format!("{name}.meta.gone.tmp{me}")));
  let _ = (std::fs::remove_dir_all(&tree_aside), std::fs::remove_dir_all(&meta_aside));
  if std::fs::rename(&meta, &meta_aside).is_err() && std::fs::symlink_metadata(&meta).is_ok() {
    return;
  }
  crate::limits::die_at("tree-retiring");
  if std::fs::rename(&tree, &tree_aside).is_ok() {
    let _ = std::fs::remove_dir_all(&tree_aside);
  }
  let _ = std::fs::remove_dir_all(&meta_aside);
}

/// A lock on an open file or directory, if it can be had now.
fn flocked(file: &std::fs::File, how: i32) -> bool {
  use std::os::fd::AsRawFd;
  // SAFETY: a lock on a descriptor this function borrows, with no pointer passed.
  unsafe { libc::flock(file.as_raw_fd(), how | libc::LOCK_NB) == 0 }
}

/// Hold the ready tree at `tree` while it is cloned, so that `retire_tree` passes over it: `None`
/// where it is gone, or being taken away.
fn hold_tree(tree: &Path) -> Option<std::fs::File> {
  std::fs::File::open(tree).ok().filter(|dir| flocked(dir, libc::LOCK_SH))
}

/// Which directory is at `path`, to tell, after it was cloned, that it was there all along.
fn which_dir(path: &Path) -> Option<(u64, u64)> {
  use std::os::unix::fs::MetadataExt;
  std::fs::symlink_metadata(path).ok().filter(|meta| meta.is_dir()).map(|meta| (meta.dev(), meta.ino()))
}

/// Whether the ready tree at `tree`, which was `was` before it was cloned, is still that tree with
/// its index: if it was taken away meanwhile, the clone may have some of its files.
fn still_ready(tree: &Path, meta: &Path, was: Option<(u64, u64)>) -> bool {
  was.is_some() && which_dir(tree) == was && meta.join("index").is_file()
}

/// The store's own copy of the tree `root`, complete on disk, and the index
/// that goes with it: `(tree, directory holding the index, files written)`.
///
/// A workspace of everything is one clone of this. If the tree is not there
/// but another is, that one is cloned and the difference applied, so a
/// commit near one already seen costs its changes. Only the first tree of a
/// store is written file by file.
fn whole_tree(store: &mut Store, root: Id) -> Result<(PathBuf, PathBuf, usize)> {
  let trees = store.dir.join("trees");
  let fail = |what: &str, path: &Path, e: std::io::Error| format!("cannot {what} {}: {e}", path.display());
  std::fs::create_dir_all(&trees).map_err(|e| fail("create", &trees, e))?;
  let (tree, meta) = (trees.join(hex(&root)), trees.join(format!("{}.meta", hex(&root))));
  if tree.is_dir() && meta.join("index").exists() {
    return Ok((tree, meta, 0));
  }
  // A tree there without its index is one whose retiring was cut short: away with it first, or
  // the one built here would not take its place.
  if std::fs::symlink_metadata(&tree).is_ok() {
    retire_tree(&trees, &hex(&root));
  }
  // The trees there are, newest first. And what a command killed while it built one left
  // under its own name (`<id>.tmp<pid>`, `<id>.meta.tmp<pid>`): removed here, where the next
  // tree is built, once its process is gone. Nothing else took them away, and a store kept one
  // for every kill.
  let mut others: Vec<(std::time::SystemTime, Id)> = Vec::new();
  for entry in std::fs::read_dir(&trees).map_err(|e| fail("list", &trees, e))?.flatten() {
    let name = entry.file_name();
    let id = name.to_str().and_then(unhex).and_then(|b| Id::try_from(b).ok());
    if let (Some(id), Ok(meta)) = (id, entry.metadata()) {
      others.push((meta.modified().unwrap_or(std::time::UNIX_EPOCH), id));
    } else if let Some(owner) = name.to_str().and_then(|name| name.rsplit_once(".tmp")).and_then(|(_, pid)| pid.parse::<u32>().ok())
      && process_gone(owner)
    {
      let _ = std::fs::remove_dir_all(entry.path());
    }
  }
  others.sort_by_key(|a| std::cmp::Reverse(a.0));
  let unique = format!("tmp{}", std::process::id());
  let (tree_tmp, meta_tmp) = (trees.join(format!("{}.{unique}", hex(&root))), trees.join(format!("{}.meta.{unique}", hex(&root))));
  let _ = (std::fs::remove_dir_all(&tree_tmp), std::fs::remove_dir_all(&meta_tmp));
  let mut written = 0;

  let near = others.first().map(|(_, id)| *id).filter(|id| trees.join(format!("{}.meta", hex(id))).join("index").exists());
  let mut built = false;
  // A copy whose tree the store does not have (left by a build before the forty-seventh round) is
  // not built on: the tree is written afresh.
  if let Some((from, changes)) =
    near.and_then(|from| crate::manifest::diff(store, Some(from), Some(root)).ok().map(|changes| (from, changes)))
  {
    let mut entries: std::collections::BTreeMap<Vec<u8>, Indexed> =
      Index::open(&trees.join(format!("{}.meta", hex(&from)))).entries().into_iter().collect();
    // Past a point, writing afresh is cheaper than cloning and undoing. And a change of
    // line-ending rules changes files that did not change: then too, afresh.
    if changes.len() <= entries.len() / 2 + 64 && !changes.iter().any(|(path, _)| is_attributes(path)) {
      let (from_tree, from_meta) = (trees.join(hex(&from)), trees.join(format!("{}.meta", hex(&from))));
      let hold = hold_tree(&from_tree);
      let was = which_dir(&from_tree).filter(|_| hold.is_some());
      // Taken away while it was cloned, it is not built on: the tree is written afresh.
      built = was.is_some() && clone_tree(&from_tree, &tree_tmp).is_ok() && still_ready(&from_tree, &from_meta, was);
      drop(hold);
    }
    if !built {
      let _ = std::fs::remove_dir_all(&tree_tmp);
    } else {
      let mut eols = Eols::of_worktree(&tree_tmp);
      // What goes, first: a file may be written where a directory of files that go stood.
      for (path, entry) in &removals_first(changes.clone()) {
        match entry {
          Some(entry) => {
            // The time as it is: a tree in the store is never written again,
            // so whether a time can be trusted is for each workspace to judge.
            let placed = place_with(store, &tree_tmp, path, *entry, &mut eols)?;
            let mtime = std::fs::symlink_metadata(tree_tmp.join(to_path(path))).map_or(0, |m| mtime_of(&m));
            entries.insert(path.clone(), Indexed { mtime, ctime: 0, ..placed });
            written += 1;
          }
          None => {
            unplace(&tree_tmp, path);
            entries.remove(path);
          }
        }
      }
      Index::create(&meta_tmp, entries.into_iter().collect())?;
    }
  }
  if !built {
    std::fs::create_dir_all(&tree_tmp).map_err(|e| fail("create", &tree_tmp, e))?;
    let mut found: Vec<(Vec<u8>, Entry)> = Vec::new();
    walk(store, root, &[], &mut |path, entry| {
      found.push((path.to_vec(), entry));
      Ok(())
    })?;
    make_dirs(&tree_tmp, &found)?;
    let mut eols = tree_eols(store, root, &found, &[])?;
    let mut index: Vec<(Vec<u8>, Entry, u64, u128)> = Vec::with_capacity(found.len());
    let files_dir = store.dir.join("files");
    let mut jobs: Vec<Job> = Vec::new();
    let mut held = 0usize;
    let mut flush = |jobs: &mut Vec<Job>| -> Result<()> {
      for (job, (size, mtime, _)) in jobs.iter().zip(place_all(&files_dir, &tree_tmp, jobs)?) {
        index.push((job.path.clone(), job.entry, size, mtime));
      }
      jobs.clear();
      Ok(())
    };
    for (path, entry) in found {
      let bytes = match converted(store, &mut eols, &path, entry)? {
        Some(bytes) => Some(bytes),
        None if entry.mode == MODE_GITLINK => None,
        None => Some(blob(store, &entry.id)?),
      };
      held += bytes.as_ref().map_or(0, |b| b.len());
      written += (entry.mode != MODE_GITLINK && entry.mode != MODE_LINK) as usize;
      jobs.push(Job { path, entry, bytes, direct: true, ready: None });
      if held >= BATCH_BYTES {
        flush(&mut jobs)?;
        held = 0;
      }
    }
    flush(&mut jobs)?;
    Index::create(
      &meta_tmp,
      index.into_iter().map(|(path, entry, size, mtime)| (path, Indexed { entry, size, mtime, ctime: 0 })).collect(),
    )?;
  }
  // (For a test to have the command killed here, with the tree built and under no name but its own.)
  crate::limits::pause_at("tree-built");
  // The trees are kept newest first by the time of their directory, which a tree cloned from
  // another has from that one: it is made the time the tree was built (forty-sixth round: the
  // tree just built, or the one a checkout was about to clone, was the one taken away).
  let _ = std::fs::File::open(&tree_tmp).and_then(|dir| dir.set_modified(std::time::SystemTime::now()));
  // The tree is in the store before a copy is named by it: a copy put in place first, and the
  // command killed before the store was written, named a tree no store had, and every checkout
  // built from it said so (forty-seventh round).
  store.flush()?;
  // Into place under its name. If another process got there first, its tree is as good.
  if std::fs::rename(&tree_tmp, &tree).is_ok() {
    let _ = std::fs::remove_dir_all(&meta);
    std::fs::rename(&meta_tmp, &meta).map_err(|e| fail("write", &meta, e))?;
  } else {
    let _ = (std::fs::remove_dir_all(&tree_tmp), std::fs::remove_dir_all(&meta_tmp));
  }
  crate::limits::die_at("tree-placed");
  // Keep the newest few. A tree shares its blocks with the workspaces cloned
  // from it, so what an old one holds on to is mostly names.
  for (_, id) in others.iter().skip(TREES_KEPT - 1) {
    retire_tree(&trees, &hex(id));
  }
  Ok((tree, meta, written))
}

/// Create the directories a list of files needs: each once, not once per file in it.
fn make_dirs(root: &Path, files: &[(Vec<u8>, Entry)]) -> Result<()> {
  let mut dirs: std::collections::BTreeSet<&[u8]> = std::collections::BTreeSet::new();
  for (path, _) in files {
    if let Some(slash) = path.iter().rposition(|&b| b == b'/') {
      dirs.insert(&path[..slash]);
    }
  }
  for dir in dirs {
    let dir = root.join(to_path(dir));
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
  }
  Ok(())
}

/// The `.nv` of a workspace, or the store, that `target` would be made in, if any: its nearest
/// directory that is there, as the file system has it, and what is below it as named.
fn inside_nv_own(target: &Path, store: &Path) -> Option<PathBuf> {
  let mut there = if target.is_absolute() { target.to_path_buf() } else { std::env::current_dir().ok()?.join(target) };
  let mut below: Vec<std::ffi::OsString> = Vec::new();
  let found = loop {
    if let Ok(real) = std::fs::canonicalize(&there) {
      break real;
    }
    below.push(there.file_name()?.to_os_string());
    there = there.parent()?.to_path_buf();
  };
  let whole: PathBuf = below.iter().rev().fold(found, |path, name| path.join(name));
  if let Ok(store) = std::fs::canonicalize(store)
    && whole.starts_with(&store)
  {
    return Some(store);
  }
  let mut at = PathBuf::new();
  for part in whole.components() {
    at.push(part);
    let named_nv = part.as_os_str().to_str().is_some_and(|name| name.eq_ignore_ascii_case(META));
    if named_nv && at != whole && at.is_dir() {
      return Some(at);
    }
  }
  None
}

/// Write the files of `commit` under `prefixes` (all of it when empty) to `target`.
///
/// A workspace of everything is cloned in one call from the store's copy of
/// that tree (`whole_tree`). A workspace of some prefixes is small by
/// intent and is written file by file, each cloned from the store's shared
/// copy of its content.
pub fn checkout(store: &mut Store, commit: Id, target: &Path, prefixes: Vec<Vec<u8>>) -> Result<CheckedOut> {
  let fail = |what: &str, path: &Path, e: std::io::Error| format!("cannot {what} {}: {e}", path.display());
  // Nothing is listed, and nothing removed, beyond a link: this is said before the directory is looked into.
  if std::fs::symlink_metadata(target).is_ok_and(|meta| meta.file_type().is_symlink()) {
    return Err(format!("{} is a symbolic link: a checkout makes a workspace in a directory, not through a link to one", target.display()));
  }
  // Not in a workspace's own directory, nor in the store (sixty-seventh round: a checkout was
  // made inside another workspace's `.nv`, even inside its store, where a fork is refused).
  if let Some(within) = inside_nv_own(target, &store.dir) {
    return Err(format!(
      "{} is inside {}, which is nv's own: a checkout makes a workspace in a directory of its own. Nothing was made",
      target.display(),
      within.display()
    ));
  }
  // Empty, or with nothing in it but the file an earlier checkout asked the file system about
  // names with, which a kill kept it from removing: that is nobody's file, and goes. It is a
  // file with nothing in it; one by its name that holds something is not it, and is not removed
  // for its name.
  let probe_left = |entry: &std::fs::DirEntry| {
    let left = entry.file_name().to_str().and_then(|name| name.strip_prefix(CASE_PROBE)?.parse::<u32>().ok()).is_some_and(process_gone);
    left && entry.metadata().is_ok_and(|meta| meta.is_file() && meta.len() == 0) && std::fs::remove_file(entry.path()).is_ok()
  };
  let vacant = match std::fs::read_dir(target) {
    Ok(entries) => entries.flatten().all(|entry| probe_left(&entry)),
    Err(_) => !target.exists(),
  };
  crate::limits::pause_at("checkout-looked");
  // On a file system that takes `Link` and `link` for one name, a tree that has both cannot be
  // written as it is: one would be written through the other.
  if let Some(root) = root_of(store, &commit)? {
    std::fs::create_dir_all(target).map_err(|e| fail("create", target, e))?;
    // A tree is looked over once: that it has no such names is noted beside the store's copy of it.
    let noted = store.dir.join("trees").join(format!("{}.names-checked", hex(&root)));
    if !noted.exists() && folds_names(target) {
      if let Some((a, b)) = crate::manifest::folded_twins(store, root, b"")? {
        return Err(format!(
          "the commit has both `{}` and `{}`, which this file system takes for one name: it cannot be checked out here",
          String::from_utf8_lossy(&a),
          String::from_utf8_lossy(&b)
        ));
      }
      if std::fs::create_dir_all(store.dir.join("trees")).is_ok() {
        let _ = std::fs::write(&noted, b"");
      }
    }
  }
  // The directory is held while a workspace is made of it, as a workspace is while it is changed:
  // a second checkout of it waits, and then finds a workspace.
  let mut held: Option<std::fs::File> = None;
  let taken = || {
    format!(
      "{} is there already and is not empty: a checkout makes a workspace, it does not write over files. To go to another commit in a workspace, use `nv restore` or `nv git switch` there; or check out into a new directory.",
      target.display()
    )
  };
  // What a checkout that was stopped left: its files as far as it came, a note of the commit, and
  // no workspace. The next checkout of that commit finishes it (fourth pass of the thirteenth
  // round: it was refused, and had to be removed by hand).
  // What the directory is, asked while it is held, and acted on while it is still held: `true`
  // where it is a checkout of this commit that was stopped, to be finished; `false` where
  // nothing is in it but what a checkout makes before it has said what it is. Anything else is
  // not this checkout's to write into.
  let stopped_here = || -> Result<bool> {
    let meta = target.join(META);
    if meta.join("workspace").exists() {
      return Err(taken());
    }
    match std::fs::read(meta.join(CHECKING_OUT)) {
      Ok(of) if of == hex(&commit).as_bytes() => Ok(true),
      // Stopped before it had said anything, or while it said it: a note that is not all there
      // is the last thing in a directory that has nothing else.
      Err(_) if barely_begun(target) => Ok(false),
      Ok(of) if of.len() < 64 && of.iter().all(u8::is_ascii_hexdigit) && barely_begun(target) => Ok(false),
      Ok(of) if of.len() == 64 && of.iter().all(u8::is_ascii_hexdigit) => Err(format!(
        "{} holds a checkout of another commit that was stopped before it was done ({}). Check that commit out there again to finish it, or remove the directory and check out again.",
        target.display(),
        String::from_utf8_lossy(&of[..12])
      )),
      Ok(_) => Err(format!(
        "{} holds a checkout that was stopped before it was done, and is not a workspace: some of its files are there and nothing says of which commit. Remove the directory and check out again.",
        target.display()
      )),
      Err(_) => Err(taken()),
    }
  };
  let mut finishing = false;
  if !vacant {
    // Said without waiting for anybody, where nothing of a checkout is there.
    let meta = target.join(META);
    if meta.join("workspace").exists() || !(meta.join(CHECKING_OUT).is_file() || barely_begun(target)) {
      return Err(taken());
    }
    held = Some(lock(target)?);
    finishing = stopped_here()?;
  }
  if let (true, true, Some(root)) = (prefixes.is_empty(), vacant, root_of(store, &commit)?) {
    let (mut tree, mut meta, written) = whole_tree(store, root)?;
    // The clone is made in a directory of this process's own beside the target, and put in the
    // target's place whole, with a note of the checkout in it: a kill leaves no directory, an
    // empty one, or one that says what it is, and not some of the files with nothing of nv's
    // (fourth pass of the thirteenth round). The directory beside says what it is before
    // anything is cloned into it (`checking-out`, the commit), and the clone is `files` in it.
    // What a process that is gone left there is removed here, where the next checkout of the
    // target is made: the two things a checkout puts in such a directory, where it says it is
    // one, and the directory if nothing else is in it. A directory that only has the name is
    // somebody's, and so is anything else in one: nv removes what it made.
    let (parent, name) = match (target.parent(), target.file_name()) {
      (Some(parent), Some(name)) => {
        (if parent.as_os_str().is_empty() { Path::new(".") } else { parent }.to_path_buf(), name.to_os_string())
      }
      _ => {
        let whole = std::fs::canonicalize(target).map_err(|e| fail("find", target, e))?;
        match (whole.parent(), whole.file_name()) {
          (Some(parent), Some(name)) => (parent.to_path_buf(), name.to_os_string()),
          _ => return Err(format!("{} is no directory a checkout can be made in", target.display())),
        }
      }
    };
    std::fs::create_dir_all(&parent).map_err(|e| fail("create", &parent, e))?;
    // Named for the target while that leaves room for the rest of the name, and for a hash of
    // its name where it does not: a name as long as a name may be is a directory to check out
    // into, as it was when the clone was made straight into it (a reviewer of the pull request).
    // And only where it is text: written out as text, each byte that is none is three.
    let own = match name.to_str() {
      Some(text) if text.len() <= 200 => format!(".{text}.nv-checkout-"),
      _ => format!(".nv-checkout-{}-", &blake3::hash(name.as_encoded_bytes()).to_hex()[..16]),
    };
    let clear = |beside: &Path| {
      let says = beside.join(CHECKING_OUT);
      let is_one = std::fs::symlink_metadata(beside).is_ok_and(|meta| meta.is_dir())
        && std::fs::symlink_metadata(&says).is_ok_and(|meta| meta.is_file())
        && std::fs::read(&says).is_ok_and(|id| id.len() == 64 && id.iter().all(u8::is_ascii_hexdigit));
      if is_one {
        // The note last: killed here, what is left still says what it is.
        let _ = std::fs::remove_dir_all(beside.join("files"));
        let _ = std::fs::remove_file(&says);
      }
      // Only where nothing is in it, which is all `remove_dir` removes.
      let _ = std::fs::remove_dir(beside);
    };
    let me = std::process::id();
    for entry in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
      let left = entry.file_name();
      let whose = left.to_str().and_then(|left| left.strip_prefix(own.as_str())).and_then(|pid| pid.parse::<u32>().ok());
      if whose.is_some_and(|pid| pid == me || process_gone(pid)) {
        clear(&entry.path());
      }
    }
    let beside = parent.join(format!("{own}{me}"));
    let making = beside.join("files");
    std::fs::create_dir(&beside).map_err(|e| fail("create", &beside, e))?;
    std::fs::write(beside.join(CHECKING_OUT), hex(&commit)).map_err(|e| fail("write", &beside.join(CHECKING_OUT), e))?;
    // The store's copy is cloned, and is then still the copy it was, with its index: one taken
    // away while it was cloned may have given some of its files, and is chosen again.
    let mut listed = Err("the store's copy of the tree was taken away each time it was cloned".to_string());
    for _ in 0..3 {
      let hold = hold_tree(&tree);
      let was = which_dir(&tree).filter(|_| hold.is_some());
      crate::limits::pause_at("tree-chosen");
      let cloned = if was.is_some() { clone_tree(&tree, &making) } else { Ok(()) };
      drop(hold);
      let entries = Index::open(&meta).entries();
      if still_ready(&tree, &meta, was) {
        listed = cloned.map(|()| entries).map_err(|e| fail("clone into", &making, e));
        break;
      }
      let _ = std::fs::remove_dir_all(&making);
      match whole_tree(store, root) {
        Ok((again, its_meta, _)) => (tree, meta) = (again, its_meta),
        Err(e) => {
          listed = Err(e);
          break;
        }
      }
    }
    let placed = listed.and_then(|entries| {
      let noted = making.join(META);
      std::fs::create_dir_all(&noted).map_err(|e| fail("create", &noted, e))?;
      held = Some(lock(&making)?);
      std::fs::write(noted.join(CHECKING_OUT), hex(&commit)).map_err(|e| fail("write", &noted.join(CHECKING_OUT), e))?;
      // What the file system's clock says before anyone can see the files: a change it dates
      // later is somebody else's (ninety-ninth round: dated by nv's clock once the tree was in
      // place, an edit made in between, its size kept and its time put back, was vouched for,
      // and a sync wrote over it).
      let at = fs_clock(&noted)?;
      let _ = std::fs::remove_dir(target);
      std::fs::rename(&making, target).map_err(|e| fail("put the files at", target, e)).map(|()| (entries, at))
    });
    clear(&beside);
    let (entries, at) = placed?;
    crate::limits::die_at("checkout-placed");
    crate::limits::pause_at("checkout-placed");
    // The clone keeps each file's time, so the tree's index describes the
    // workspace too. Only the times of files written a moment ago are not
    // taken on trust, and those there are only in a tree just built.
    let now = now_nanos();
    Index::create(&target.join(META), entries.into_iter().map(|(path, i)| (path, vouch(i.entry, i.size, i.mtime, at, now))).collect())?;
    note_here(target)?;
    let store_dir = std::fs::canonicalize(&store.dir).map_err(|e| e.to_string())?;
    note_standing(&store_dir, target)?;
    let ws = Workspace {
      published: Default::default(),
      fell_back: false,
      root: target.to_path_buf(),
      store: store_dir,
      base: Some(commit),
      head: Some(commit),
      prefixes,
      remote: None,
      remote_ref: None,
      pushed: None,
      start: Some(commit),
      seq: 0,
      seen_above: None,
      cut_wrote: Default::default(),
      cut_around: None,
    };
    ws.save()?;
    rules_unnoted(&ws);
    crate::limits::die_at("checkout-saved");
    let _ = std::fs::remove_file(target.join(META).join(CHECKING_OUT));
    let mut done = CheckedOut { materialised: written, ..CheckedOut::default() };
    for (_, indexed) in ws.load_index().entries() {
      if indexed.entry.mode != MODE_GITLINK {
        done.files += 1;
        done.bytes += if indexed.entry.mode == MODE_LINK { 0 } else { indexed.size };
      }
    }
    return Ok(done);
  }
  let files_dir = store.dir.join("files");
  shared_dirs(&files_dir)?;
  // The directory's `.nv` before any file, and in it a note of what is being made: a file is
  // then made under `.nv/writing` as in a workspace, never under a name of its own among the
  // files, and a directory left half made by a kill says what it is (fourth pass of the
  // thirteenth round: `.nv-<pid>-<n>` beside the files, in a directory that said nothing).
  let meta_dir = target.join(META);
  std::fs::create_dir_all(&meta_dir).map_err(|e| fail("create", &meta_dir, e))?;
  if held.is_none() {
    held = Some(lock(target)?);
    // The directory was empty when it was looked at, and that was before it was held: another
    // checkout may have made it a workspace since, or been stopped half-way through one, of
    // this commit or of another. What it is now is what is acted on (a reviewer of the pull
    // request: the second of two wrote its files over what the first, killed, had left).
    finishing = stopped_here()?;
  }
  // Said once: a note that says it already is not written again, where a kill could leave half of it.
  if !finishing {
    std::fs::write(meta_dir.join(CHECKING_OUT), hex(&commit)).map_err(|e| fail("write", &meta_dir.join(CHECKING_OUT), e))?;
  }
  crate::limits::die_at("checkout-noted");
  crate::limits::pause_at("checkout-noted");
  let mut found: Vec<(Vec<u8>, Entry)> = Vec::new();
  if let Some(root) = root_of(store, &commit)? {
    walk(store, root, &prefixes, &mut |path, entry| {
      found.push((path.to_vec(), entry));
      Ok(())
    })?;
  }
  let mut eols = match root_of(store, &commit)? {
    Some(root) => tree_eols(store, root, &found, &prefixes)?,
    None => Eols::of_files([]),
  };
  // Finishing: what is there is what the commit has there, or the checkout is not this one to
  // finish. Found out before a directory is made or a file written.
  let looked = now_nanos();
  let there = if finishing {
    let (there, wrong) = left_by_a_checkout(store, target, &found, &mut eols)?;
    if !wrong.is_empty() {
      let shown: Vec<String> = wrong.iter().take(5).map(|path| format!("`{path}`")).collect();
      let more = if wrong.len() > shown.len() { format!(" and {} more", wrong.len() - shown.len()) } else { String::new() };
      return Err(format!(
        "{} holds a checkout that was stopped before it was done, and it cannot be finished as it is: {}{more} {} not what the commit has there. Nothing was written. Remove what is not the commit's, or the directory, and check out again.",
        target.display(),
        shown.join(", "),
        if wrong.len() == 1 { "is" } else { "are" }
      ));
    }
    there
  } else {
    Default::default()
  };
  make_dirs(target, &found)?;
  // Which shared copies exist already: one listing, not a question per file.
  let mut have: std::collections::HashSet<Id> = std::collections::HashSet::new();
  for fan in std::fs::read_dir(&files_dir).map_err(|e| fail("list", &files_dir, e))?.flatten() {
    for file in std::fs::read_dir(fan.path()).into_iter().flatten().flatten() {
      if let Some(id) = file.file_name().to_str().and_then(unhex).and_then(|b| Id::try_from(b).ok()) {
        have.insert(id);
      }
    }
  }

  let mut done = CheckedOut::default();
  let mut index: Vec<(Vec<u8>, Entry, u64, u128, u128)> = Vec::with_capacity(found.len());
  let mut jobs: Vec<Job> = Vec::new();
  let mut waiting = 0usize;
  let mut flush = |jobs: &mut Vec<Job>, done: &mut CheckedOut| -> Result<()> {
    for (job, (size, mtime, at)) in jobs.iter().zip(place_all(&files_dir, target, jobs)?) {
      if job.entry.mode != MODE_GITLINK {
        done.files += 1;
        done.bytes += if job.entry.mode == MODE_LINK { 0 } else { size };
      }
      index.push((job.path.clone(), job.entry, size, mtime, at));
    }
    jobs.clear();
    Ok(())
  };
  // What was there and is the commit's is left as it is, and known by the time it had before it
  // was read.
  let mut kept: Vec<(Vec<u8>, Indexed)> = Vec::new();
  let mut were_there = 0usize;
  for (path, entry) in found {
    if let Some(&(size, mtime)) = there.get(&path) {
      if entry.mode != MODE_GITLINK {
        done.files += 1;
        done.bytes += if entry.mode == MODE_LINK { 0 } else { size };
        were_there += 1;
      }
      kept.push((path, vouch(entry, size, mtime, looked, looked)));
      continue;
    }
    let regular = entry.mode != MODE_GITLINK && entry.mode != MODE_LINK;
    if let Some(bytes) = converted(store, &mut eols, &path, entry)? {
      waiting += bytes.len();
      done.materialised += 1;
      jobs.push(Job { path, entry, bytes: Some(bytes), direct: true, ready: None });
      continue;
    }
    // Two files of one content: the first writes the shared copy, the second finds it there.
    let bytes = if entry.mode == MODE_LINK || (regular && have.insert(entry.id)) {
      let bytes = blob(store, &entry.id)?;
      waiting += bytes.len();
      done.materialised += regular as usize;
      Some(bytes)
    } else {
      None
    };
    jobs.push(Job { path, entry, bytes, direct: false, ready: None });
    if waiting >= BATCH_BYTES {
      flush(&mut jobs, &mut done)?;
      waiting = 0;
    }
  }
  flush(&mut jobs, &mut done)?;
  crate::limits::die_at("checkout-written");
  done.finished = finishing.then_some(were_there);

  // The index, and then the workspace: a directory is a workspace once it knows its files.
  // Killed between the two it is still a checkout that was stopped, which the next finishes;
  // said to be a workspace first, a kill left one with no index, to which nothing it tracked
  // had changed and every file was new (a reviewer of the pull request). Whether a time is too
  // fresh to trust is judged now, with the last file written, not as each one was: only the
  // files of the last moments are.
  let now = now_nanos();
  // Each by when the file system dated it in place, as `place_one` says.
  let written = index.into_iter().map(|(path, entry, size, mtime, at)| (path, vouch(entry, size, mtime, at, now)));
  Index::create(&target.join(META), kept.into_iter().chain(written).collect())?;
  note_here(target)?;
  crate::limits::die_at("checkout-indexed");
  let store_dir = std::fs::canonicalize(&store.dir).map_err(|e| e.to_string())?;
  note_standing(&store_dir, target)?;
  let ws = Workspace {
    published: Default::default(),
    fell_back: false,
    root: target.to_path_buf(),
    store: store_dir,
    base: Some(commit),
    head: Some(commit),
    prefixes,
    remote: None,
    remote_ref: None,
    pushed: None,
    start: Some(commit),
    seq: 0,
    seen_above: None,
    cut_wrote: Default::default(),
    cut_around: None,
  };
  ws.save()?;
  rules_unnoted(&ws);
  crate::limits::die_at("checkout-saved");
  // A workspace from here on: the note of its making goes.
  let _ = std::fs::remove_file(target.join(META).join(CHECKING_OUT));
  let _ = std::fs::remove_file(target.join(META).join("journal"));
  drop(held);
  Ok(done)
}

/// Whether nothing is in `target` but what a checkout makes before it has said what it is: its
/// `.nv`, with nothing in it but the file it is held by and the note it was writing. (A kill
/// before either, or between the two, leaves that.)
fn barely_begun(target: &Path) -> bool {
  let only = |dir: &Path, names: &[&str]| {
    std::fs::read_dir(dir)
      .is_ok_and(|entries| entries.flatten().all(|entry| entry.file_name().to_str().is_some_and(|name| names.contains(&name))))
  };
  let meta = target.join(META);
  std::fs::symlink_metadata(&meta).is_ok_and(|at| at.is_dir())
    && only(target, &[META])
    && only(&meta, &["lock", CHECKING_OUT])
    && std::fs::symlink_metadata(meta.join("lock")).map_or(true, |lock| lock.is_file() && lock.len() == 0)
}

/// What a checkout that was stopped left in `target`, held against `found`, the files the commit
/// has there: the paths that are as the commit has them, each with the size and the time it had
/// before it was read, and the paths that are not (another content or mode, a link or a file
/// where the commit has the other, anything the commit does not have). Links are looked at and
/// not followed; nothing is written. The file a killed checkout asked the file system about
/// names with is nobody's, and goes.
#[allow(clippy::type_complexity)]
fn left_by_a_checkout(
  store: &mut Store,
  target: &Path,
  found: &[(Vec<u8>, Entry)],
  eols: &mut Eols,
) -> Result<(std::collections::HashMap<Vec<u8>, (u64, u128)>, std::collections::BTreeSet<String>)> {
  use std::os::unix::ffi::OsStrExt;
  let expected: std::collections::HashMap<&[u8], Entry> = found.iter().map(|(path, entry)| (path.as_slice(), *entry)).collect();
  let mut there = std::collections::HashMap::new();
  let mut wrong = std::collections::BTreeSet::new();
  let mut dirs = vec![(target.to_path_buf(), Vec::<u8>::new())];
  while let Some((dir, rel)) = dirs.pop() {
    let fail = |at: &Path, e: std::io::Error| format!("cannot look at {}: {e}", at.display());
    for entry in std::fs::read_dir(&dir).map_err(|e| fail(&dir, e))? {
      let entry = entry.map_err(|e| fail(&dir, e))?;
      let name = entry.file_name();
      if rel.is_empty() && name.as_bytes() == META.as_bytes() {
        continue;
      }
      let mut path = rel.clone();
      if !path.is_empty() {
        path.push(b'/');
      }
      path.extend_from_slice(name.as_bytes());
      let at = entry.path();
      let meta = std::fs::symlink_metadata(&at).map_err(|e| fail(&at, e))?;
      let wanted = expected.get(path.as_slice()).copied();
      if meta.is_dir() {
        if wanted.is_some_and(|entry| entry.mode == MODE_GITLINK) {
          there.insert(path.clone(), (0, 0));
        }
        dirs.push((at, path));
        continue;
      }
      let probe =
        rel.is_empty() && name.to_str().and_then(|name| name.strip_prefix(CASE_PROBE)?.parse::<u32>().ok()).is_some_and(process_gone);
      if probe && meta.is_file() && meta.len() == 0 && std::fs::remove_file(&at).is_ok() {
        continue;
      }
      let same = match wanted {
        Some(entry) if entry.mode == MODE_LINK => {
          meta.file_type().is_symlink()
            && std::fs::read_link(&at).is_ok_and(|to| blob(store, &entry.id).is_ok_and(|want| to.as_os_str().as_bytes() == want.as_slice()))
        }
        Some(entry)
          if entry.mode != MODE_GITLINK
            && meta.is_file()
            && (meta.permissions().mode() & crate::manifest::OWNER_RUNS != 0) == (entry.mode & 0o111 != 0) =>
        {
          let bytes = std::fs::read(&at).map_err(|e| fail(&at, e))?;
          match converted(store, eols, &path, entry)? {
            Some(want) => *want == bytes,
            None => object_id(Kind::Blob, &bytes) == entry.id,
          }
        }
        _ => false,
      };
      if same {
        there.insert(path, (meta.len(), mtime_of(&meta)));
      } else {
        wrong.insert(String::from_utf8_lossy(&path).into_owned());
      }
    }
  }
  Ok((there, wrong))
}

/// A file on disk: its mode and bytes.
pub type Content = (u32, Vec<u8>);
/// `(path, what is on disk now, the entry last recorded)`.
pub type Difference = (Vec<u8>, Option<Content>, Option<Entry>);

#[derive(Default, Debug, Clone)]
pub struct Looked {
  /// Files whose size and time were looked at, and files that had to be read.
  pub stats: usize,
  pub reads: usize,
  /// Files that had to be read and may not be: left out of what is recorded.
  pub unreadable: Vec<Vec<u8>>,
  /// Files looked at that have more than one name (hard links): a write through another of their
  /// names is reported, if at all, under that name.
  pub linked: Vec<Vec<u8>>,
  /// Of those, one that the workspace did not know had another name: its other names are not
  /// known, and only a look at everything finds what was written through them.
  pub newly_linked: bool,
  /// Files read whose line endings what is stored of them would not give back, with Git's words
  /// for it (`eol::round_trip_warning`): for a command that stores or compares them to warn of.
  pub line_endings: Vec<(Vec<u8>, &'static str)>,
  /// Of a look that leaves the index as it was (`status_at_unsaved`), the files it read and found
  /// as the index has them, with their size and times then, and whether the index had believed
  /// times of them that no longer held (where it had none, the file was merely too new to be
  /// believed): what a command that writes Git's index refreshes, and `nv git diff` only where
  /// one held times that no longer did, as Git's `diff` refreshes its index only then.
  pub unsaved: Vec<(Vec<u8>, crate::index::Indexed, bool)>,
  /// A look that left the index unsaved found it not yet noted as about this directory
  /// (`index.root`): noted by `note_place` where the caller writes what it found.
  pub unnoted: bool,
  /// Beside Git, files whose name no tree of nv's may have that Git's index has (staged after a
  /// `git reset --soft`): Git's, left out of what was found (`colocated::in_gits_index`).
  pub left_to_git: Vec<Vec<u8>>,
  /// Beside Git, the other files found of such a name: what a snapshot refuses, for a look to say.
  pub unnameable: Vec<Vec<u8>>,
  /// Files that changed while they were read: what was read may be part of a write, and the
  /// index notes them in doubt, so that the next look reads them again.
  pub in_flux: Vec<Vec<u8>>,
}

/// Why what is at a path is not known.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Unknown {
  /// Beyond a link: no file of this workspace's is there.
  BeyondLink,
  /// Something is there that is neither a file nor a link (a pipe, a device), or cannot be read.
  Unreadable,
}

/// What is at `path` in the workspace: a file or a link, read; `None` where nothing is, or a
/// directory. Nothing else is read: a pipe would be waited on for ever.
pub(crate) fn content_at(root: &Path, path: &[u8]) -> std::result::Result<Option<Content>, Unknown> {
  if link_on_the_way(root, path).is_some() {
    return Err(Unknown::BeyondLink);
  }
  let full = root.join(to_path(path));
  match std::fs::symlink_metadata(&full) {
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
    // One of its directories is a file: nothing is there (round 20: under a directory a sync made
    // a file before a kill, every path was unreadable, and the sync could never be finished).
    Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => Ok(None),
    Err(_) => Err(Unknown::Unreadable),
    Ok(meta) if meta.is_dir() => Ok(None),
    Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => read_content(&full, &meta).map(Some).map_err(|_| Unknown::Unreadable),
    Ok(_) => Err(Unknown::Unreadable),
  }
}

/// `content_at`, as it would be recorded: a file its rules store with LF and write with CRLF is
/// what the store has of it, not its bytes on disk. What is compared to an id of the store, or
/// merged with what one names, is read so (mizchi/newvcs#59: a CRLF file saved just before a sync
/// was taken for one saved while the sync wrote, and left out of the merge).
pub(crate) fn stored_at(ws: &Workspace, path: &[u8]) -> std::result::Result<Option<Content>, Unknown> {
  let found = content_at(&ws.root, path)?;
  Ok(found.map(|(mode, bytes)| {
    if mode == MODE_LINK || !bytes.windows(2).any(|two| two == b"\r\n") {
      return (mode, bytes);
    }
    let known = Index::open(&ws.root.join(".nv")).get(path).map(|known| known.entry.id);
    let stored = Eols::of_workspace(&ws.root, &ws.store).to_store_at(path, &bytes, known);
    (mode, stored.unwrap_or(bytes))
  }))
}

/// The bytes of a regular file at `path` in the workspace, read neither through a link at its own
/// path nor beyond one on the way to it: anything else is `None` (a review of mizchi/newvcs#46: a
/// file a sync said was conflicted, made a link to a FIFO before the sync was finished, was
/// read through it, and the sync waited on the FIFO).
pub fn regular_file_at(root: &Path, path: &[u8]) -> Option<Vec<u8>> {
  match content_at(root, path) {
    Ok(Some((mode, bytes))) if mode != MODE_LINK && mode != MODE_GITLINK => Some(bytes),
    _ => None,
  }
}

fn read_content(path: &Path, meta: &std::fs::Metadata) -> Result<Content> {
  if meta.file_type().is_symlink() {
    let to = std::fs::read_link(path).map_err(|e| e.to_string())?;
    return Ok((MODE_LINK, to.into_os_string().into_vec()));
  }
  let mode = if meta.permissions().mode() & crate::manifest::OWNER_RUNS != 0 { 0o100755 } else { 0o100644 };
  // It was a file when it was looked at. A pipe put there since is not waited on, and a link not
  // followed.
  let read = || {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(path)?;
    let now = file.metadata()?;
    if !now.is_file() {
      return Err(std::io::Error::other("it is no file any more"));
    }
    let mut bytes = Vec::with_capacity(now.len() as usize);
    std::io::Read::read_to_end(&mut file, &mut bytes)?;
    Ok(bytes)
  };
  Ok((mode, read().map_err(|e| format!("cannot read {}: {e}", path.display()))?))
}

/// Whether a file was the same, by its size and times, before and after `read` bytes were read of
/// it, and those bytes all there was.
fn settled_while_read(before: &std::fs::Metadata, read: usize, path: &Path) -> bool {
  read as u64 == before.len()
    && std::fs::symlink_metadata(path)
      .is_ok_and(|after| after.len() == before.len() && mtime_of(&after) == mtime_of(before) && ctime_of(&after) == ctime_of(before))
}

/// Does the file's size, time and kind still match what the index recorded?
/// In an entry's `ctime`: not the moment the file last changed, but a moment it had not changed
/// after. nv notes this for a file it wrote itself, so that the file need not be looked at again
/// just to learn the first; a change made later than this is a change.
pub(crate) const NOT_AFTER: u64 = 1 << 63;

/// What the index's notes of when files last changed are worth here.
#[derive(Clone, Copy)]
enum Ctimes {
  /// They are about these files.
  Noted,
  /// This is a copy of the workspace they were noted in. Its files all changed, to the file
  /// system, when the copy was made: by this moment. One changed later was changed in the copy.
  CopiedBy(u64),
}

/// Whether what is at `path` is still what the index has for it, going by what the file system
/// says: the file unchanged since it was noted, or nothing there where the index has nothing.
/// For a move made without writing the files (`git reset --soft`): a path the move changed whose
/// file is still as noted is now a difference from where the head is.
pub(crate) fn still_as_indexed(ws: &Workspace, index: &Index, path: &[u8]) -> bool {
  let meta = std::fs::symlink_metadata(ws.root.join(to_path(path)));
  match index.get(path) {
    // Where the file system does not say so (on one that keeps whole seconds, a file written in
    // the tick the index was saved in is in doubt), what is in it does: the bytes and the mode the
    // index has (sixty-eighth round: a file a restore wrote two seconds before a follow was taken
    // for changed since, and left as the restore wrote it over Git's commit). So too where it was
    // noted too lately to be sure of (`RACY_NANOS`): taken to be as indexed unread, a writer's
    // edit since was written over (seventy-second round).
    Some(known) => meta.is_ok_and(|meta| {
      (known.mtime != 0 && unchanged(&known, &meta, Ctimes::Noted, modes_trusted(&ws.root)))
        || ((meta.is_file() || meta.file_type().is_symlink())
          && link_on_the_way(&ws.root, path).is_none()
          && stored_at(ws, path).is_ok_and(|found| {
            found.is_some_and(|(mode, bytes)| mode == known.entry.mode && object_id(Kind::Blob, &bytes) == known.entry.id)
          }))
    }),
    None => meta.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
  }
}

/// Whether a file at `path` may not be read, and the file system says it is not as the index has
/// it: a change nobody can record, that nothing may write over.
pub(crate) fn unreadable_and_changed(ws: &Workspace, index: &Index, path: &[u8]) -> bool {
  let full = ws.root.join(to_path(path));
  link_on_the_way(&ws.root, path).is_none()
    && std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_file())
    && std::fs::File::open(&full).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
    && (index.get(path).is_none_or(|known| known.mtime == 0) || !still_as_indexed(ws, index, path))
}

/// Whether a file is, going by what the file system says of it, still what the index has.
/// `ctimes` is whether the index's notes of when files last changed are about these files:
/// they are not in a copy of the workspace, where every file is a new file.
fn unchanged(known: &Indexed, meta: &std::fs::Metadata, ctimes: Ctimes, modes: bool) -> bool {
  let link = known.entry.mode == MODE_LINK;
  let changed = ctime_of(meta);
  let as_noted = match ctimes {
    // The index's own note: the moment itself, or a moment nv had finished writing the file by.
    Ctimes::Noted if known.ctime & NOT_AFTER != 0 => changed_by(u128::from(changed), u128::from(known.ctime & !NOT_AFTER)),
    Ctimes::Noted => known.ctime != 0 && known.ctime == changed,
    // A copy: every file was last changed when it was copied, and not since.
    Ctimes::CopiedBy(when) => changed_by(u128::from(changed), u128::from(when)),
  };
  known.mtime != 0
    && as_noted
    && known.size == meta.len()
    && known.mtime == mtime_of(meta)
    && link == meta.file_type().is_symlink()
    && (link || !modes || (known.entry.mode & 0o111 != 0) == (meta.permissions().mode() & crate::manifest::OWNER_RUNS != 0))
}

/// Whether the executable bit of a file on disk says what its mode is: Git's `core.fileMode`,
/// where Git shares the directory, which is true unless it is set false. Where it is false, Git
/// keeps the mode its index has for a file, and gives one new to it no executable bit; so does
/// a look of nv's (sixteenth round: a file made executable was a change to nv alone, recorded,
/// and never published). Read once a look: a watcher, which lives for many, reads it again for
/// each (`forget_modes`, PR 46's review: it kept the value it first read).
///
/// With no Git beside it, a workspace `nv git` made is a repository whose own file `git init` or
/// `git clone` wrote `core.fileMode` true in: only the environment (`GIT_CONFIG_COUNT`,
/// `GIT_CONFIG_PARAMETERS`) says over that, and there it is read too (twenty-eighth round: a
/// `chmod` that Git took for no change was committed).
pub(crate) fn modes_trusted(root: &Path) -> bool {
  let shared = crate::colocated::shared(root);
  if !shared && !crate::colocated::as_git(root) {
    return true;
  }
  let mut known = MODES_KNOWN.get_or_init(Default::default).lock().unwrap_or_else(|poisoned| poisoned.into_inner());
  *known.entry(root.to_path_buf()).or_insert_with(|| {
    let value = if shared {
      crate::git::config_value(root, "core", "filemode")
    } else {
      crate::git::configured(root, "core", "filemode", || Some("true".to_string()))
    };
    value.and_then(|value| crate::git::config_bool(&value)) != Some(false)
  })
}

static MODES_KNOWN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, bool>>> = std::sync::OnceLock::new();

/// A new look is about to begin: `core.fileMode` is read again for the workspace at `root`.
pub(crate) fn forget_modes(root: &Path) {
  if let Some(known) = MODES_KNOWN.get() {
    known.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(root);
  }
}

/// The mode Git gives a file found on disk with `mode`, where the index has `known` for it:
/// `mode` itself, unless the executable bit is not to be trusted (`modes`), when a file keeps
/// the mode it is known with, and one that is not known as a file is not executable.
fn as_git_mode(mode: u32, known: Option<u32>, modes: bool) -> u32 {
  // A file Git once wrote as 100664 is 100644 to Git now, and its file, not executable, is no
  // change of mode (sixty-first round: every clone of such a tree said the file had changed, and
  // the next commit published a mode nobody changed). The tree keeps the mode it has: its Git id
  // is the one Git gave it.
  if mode == 0o100644 && known == Some(0o100664) {
    return 0o100664;
  }
  if modes || mode == MODE_LINK {
    return mode;
  }
  known.filter(|known| matches!(known, 0o100644 | 0o100755)).unwrap_or(0o100644)
}

/// Files that were read and found to be what the index says, with the size
/// and time they have now: the index can vouch for them from here on. With each, whether it
/// was read: a file believed by its times, whose time of last change the index knew only a
/// bound of, was not.
type Refreshed = Vec<(Vec<u8>, Indexed, bool)>;

/// Compare one path on disk with what the index has for it.
/// What comparing files with the index comes to: how many were looked at and read, the
/// differences, and the index entries to bring up to date.
#[derive(Default)]
struct Compared {
  looked: Looked,
  out: Vec<Difference>,
  refreshed: Refreshed,
  /// For each directory asked about: whether it, or one above it, is a symbolic link.
  links: crate::store::PathMap<bool>,
  /// The directory asked about last, and the answer.
  last_dir: (Vec<u8>, bool),
  /// Where the whole path of the file being compared is put together.
  full: PathBuf,
  /// Whether a file's executable bit says what its mode is: `modes_trusted`.
  modes: bool,
}

/// Whether a path lies beyond a symbolic link: one of the directories on the way to it is a
/// link, and what is found there is somewhere else's file. Asked once for each directory.
fn beyond_link(root: &Path, path: &[u8], known: &mut crate::store::PathMap<bool>) -> bool {
  let Some(slash) = path.iter().rposition(|&b| b == b'/') else { return false };
  let dir = &path[..slash];
  if let Some(answer) = known.get(dir) {
    return *answer;
  }
  let answer =
    std::fs::symlink_metadata(root.join(to_path(dir))).is_ok_and(|meta| meta.file_type().is_symlink()) || beyond_link(root, dir, known);
  known.insert(dir.to_vec(), answer);
  answer
}

fn compare(ws: &Workspace, path: &[u8], known: Option<&Indexed>, found: &mut Compared, eols: &mut Eols, ctimes: Ctimes) -> Result<()> {
  if let Some(k) = known.filter(|k| k.entry.mode == MODE_GITLINK) {
    // A submodule's directory is not ours to track; nothing at all at its name is the submodule
    // gone, as Git has it (thirty-second round: nv saw no change). A file or a link there is a
    // change of type, read as any other file is (a review of the thirty-second round's pull
    // request: it was taken for the submodule, and `commit -a` recorded the submodule again).
    match std::fs::symlink_metadata(ws.root.join(to_path(path))) {
      Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => {}
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
        found.looked.stats += 1;
        found.out.push((path.to_vec(), None, Some(k.entry)));
        return Ok(());
      }
      _ => {
        found.looked.stats += 1;
        return Ok(());
      }
    }
  }
  // The file's whole path, in a buffer the thread keeps from one file to the next: nothing is
  // allocated for a file that turns out to be as the index has it.
  let mut full = std::mem::take(&mut found.full);
  full.as_mut_os_string().clear();
  full.push(&ws.root);
  full.push(to_path(path));
  let done = compare_at(ws, path, known, found, eols, ctimes, &full);
  found.full = full;
  done
}

fn compare_at(
  ws: &Workspace,
  path: &[u8],
  known: Option<&Indexed>,
  found: &mut Compared,
  eols: &mut Eols,
  ctimes: Ctimes,
  full: &Path,
) -> Result<()> {
  found.looked.stats += 1;
  // Files come a directory at a time: the directory just asked about is the next one's, nearly always.
  let dir = path.iter().rposition(|&b| b == b'/').map_or(&path[..0], |slash| &path[..slash]);
  let beyond = if found.last_dir.0 == dir {
    found.last_dir.1
  } else {
    let answer = beyond_link(&ws.root, path, &mut found.links);
    found.last_dir = (dir.to_vec(), answer);
    answer
  };
  let there = if beyond { Err(std::io::Error::from(std::io::ErrorKind::NotFound)) } else { std::fs::symlink_metadata(full) };
  let meta = match there {
    // A pipe, a socket, a device: nothing a tree holds, and reading one could wait for ever.
    Ok(meta) if meta.is_file() || meta.file_type().is_symlink() => meta,
    // Not allowed to look is not the same as not there: the file is left as it is known.
    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Ok(()),
    _ => {
      if let Some(k) = known {
        found.out.push((path.to_vec(), None, Some(k.entry)));
      }
      return Ok(());
    }
  };
  if meta.is_file() && std::os::unix::fs::MetadataExt::nlink(&meta) > 1 {
    found.looked.linked.push(path.to_vec());
  }
  if let Some(k) = known.filter(|k| unchanged(k, &meta, ctimes, found.modes)) {
    // When it last changed, by the file system's account, is noted now if only a bound was known.
    if k.ctime != ctime_of(&meta) {
      found.refreshed.push((path.to_vec(), Indexed { ctime: ctime_of(&meta), ..*k }, false));
    }
    return Ok(());
  }
  found.looked.reads += 1;
  // A link is read as a link, and what it leads to is never opened: a pipe there would wait for ever.
  let opened = if meta.is_file() { std::fs::File::open(full).map(drop) } else { Ok(()) };
  let (mode, mut bytes) = match opened {
    // One file that may not be read is not a reason to record nothing of the others.
    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
      eprintln!("nv: {} may not be read ({e}): it is left out of this look, and of what is recorded", full.display());
      found.looked.unreadable.push(path.to_vec());
      return Ok(());
    }
    // Gone between being listed and being read (its directory taken away by a build, say): gone,
    // as one found gone when it was looked at (fifty-first round, under load: the snapshot failed).
    Err(e) if vanished(&e) => {
      if let Some(k) = known {
        found.out.push((path.to_vec(), None, Some(k.entry)));
      }
      return Ok(());
    }
    _ => match read_content(full, &meta) {
      Ok(content) => content,
      // Or made something else since it was looked at: a directory, say.
      Err(_)
        if match std::fs::symlink_metadata(full) {
          Err(e) => vanished(&e),
          Ok(now) => now.file_type() != meta.file_type(),
        } =>
      {
        if let Some(k) = known {
          found.out.push((path.to_vec(), None, Some(k.entry)));
        }
        return Ok(());
      }
      Err(e) => return Err(e),
    },
  };
  // A write of one call sets the file's times as it begins, and its size grows as it goes on: read
  // part way through, the file is noted by its times from before the look and its size once the
  // write is done, and taken as unchanged from then on (forty-eighth round: a file of 17 MB was
  // recorded as its first 6 MB, and a restore later wrote over the rest).
  if meta.is_file() && !settled_while_read(&meta, bytes.len(), full) {
    found.looked.in_flux.push(path.to_vec());
  }
  let mode = as_git_mode(mode, known.map(|k| k.entry.mode), found.modes);
  // As it is first: most files are stored as they are on disk. Then as its rules say it is stored,
  // even where the bytes are the very ones stored: rules that came since may store them otherwise,
  // and then the file is changed, as Git has it once it reads the file again (twenty-second round:
  // a file stored with CRLF and since said to be `text` was taken as clean, and committed so).
  let mut same = known.is_some_and(|k| k.entry.mode == mode && k.entry.id == object_id(Kind::Blob, &bytes));
  if (!same || !eols.none()) && mode != MODE_LINK {
    let how = eols.how(path);
    let stored = eols.to_store_at(path, &bytes, known.map(|k| k.entry.id));
    if let Some(warning) = crate::eol::round_trip_warning(how, &bytes, stored.as_deref()) {
      found.looked.line_endings.push((path.to_vec(), warning));
    }
    if let Some(stored) = stored {
      bytes = stored;
      same = known.is_some_and(|k| k.entry.mode == mode && k.entry.id == object_id(Kind::Blob, &bytes));
    }
  }
  if let Some(k) = known.filter(|_| same) {
    // Read and found the same, whether or not its times can be trusted yet (one of no time is
    // not put in the index): a note of other bytes it was recorded from is of another moment.
    // Its size and times as they were before it was read: a write since is a change to the next look.
    found.refreshed.push((path.to_vec(), indexed_as(&meta, k.entry), true));
    return Ok(());
  }
  found.out.push((path.to_vec(), Some((mode, bytes)), known.map(|k| k.entry)));
  Ok(())
}

struct Walk<'a> {
  ignores: crate::ignore::Ignores,
  /// The directories the walk is inside, outermost first: how long each one's
  /// path is, and whether the rules ignore it. A directory that holds known
  /// files is entered whatever the rules say, so for those the rules are only
  /// asked when a file that is not known turns up.
  inside: Vec<(usize, Option<bool>)>,
  ws: &'a Workspace,
  index: &'a Index,
  names: &'a Names<'a>,
  seen: crate::index::Seen,
  /// The files to compare with the index, found by the walk and looked at after it, several at a time.
  todo: Vec<(Vec<u8>, Option<Indexed>)>,
  /// When set, a directory to go into is noted here and not gone into: for others to walk at the same time.
  later: Option<Vec<Below>>,
  /// When set, each file is compared with the index where the walk comes to it, and nothing is
  /// put in `todo`: what one walk of one directory finds has each path once.
  inline: Option<Inline>,
}

/// What a thread of a walk compares files with as it comes to them.
struct Inline {
  found: Compared,
  eols: Eols,
  ctimes: Ctimes,
}

impl Inline {
  fn new(ws: &Workspace, ctimes: Ctimes) -> Inline {
    Inline {
      found: Compared { modes: modes_trusted(&ws.root), ..Compared::default() },
      eols: Eols::of_workspace(&ws.root, &ws.store),
      ctimes,
    }
  }

  fn part(self) -> Part {
    Ok((self.found.looked, self.found.out, self.found.refreshed))
  }
}

/// A directory still to be walked, and all a walk needs to know on arriving there.
struct Below {
  dir: PathBuf,
  rel: Vec<u8>,
  inside: Vec<(usize, Option<bool>)>,
  ignores: crate::ignore::Ignores,
}

impl Walk<'_> {
  /// A file the walk came to: compared now, or noted to be.
  fn take(&mut self, path: &[u8], known: Option<Indexed>) -> Result<()> {
    match &mut self.inline {
      Some(inline) => compare(self.ws, path, known.as_ref(), &mut inline.found, &mut inline.eols, inline.ctimes),
      None => {
        self.todo.push((path.to_vec(), known));
        Ok(())
      }
    }
  }

  /// Whether the directory being walked is ignored, or is inside one that is.
  fn here_ignored(&mut self, rel: &[u8]) -> bool {
    let mut ignored = false;
    for at in 0..self.inside.len() {
      let (len, known) = self.inside[at];
      ignored = known.unwrap_or_else(|| ignored || self.ignores.ignored(&rel[..len], true));
      self.inside[at].1 = Some(ignored);
    }
    ignored
  }

  fn dir(&mut self, dir: &Path, rel: &mut Vec<u8>) -> Result<()> {
    let listed = match Listing::of(dir) {
      // One directory that may not be looked into is not a reason to look at nothing.
      Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && !rel.is_empty() => {
        eprintln!("nv: {} may not be listed ({e}): what is in it is left out of this look, and of what is recorded", dir.display());
        return Ok(());
      }
      // Gone while the walk went on, as a build or a formatter takes a directory away: what was in
      // it is gone, as Git's own walk takes it (fifty-first round: the snapshot failed).
      Err(e) if vanished(&e) && !rel.is_empty() => return Ok(()),
      listed => listed.map_err(|e| format!("cannot list {}: {e}", dir.display()))?,
    };
    // The listing says whether the directory has rules of its own: no file is opened to find out.
    let mut has_rules = false;
    for (name, _) in listed.iter() {
      // A directory with a repository of its own in it is that repository's, not this one's.
      if name == b".git" && !rel.is_empty() && own_repository(dir) {
        return Ok(());
      }
      // Likewise a directory that is an nv workspace of its own.
      if name == META.as_bytes() && !rel.is_empty() && dir.join(META).join("workspace").is_file() {
        return Ok(());
      }
      has_rules |= name == b".gitignore";
    }
    let own_rules = has_rules && self.ignores.enter(rel);
    for (name, is_dir) in listed.iter() {
      // nv's own directory is the one at the top: deeper, the name is a name. `.git` is passed
      // over wherever it is, as Git passes it over.
      if (rel.is_empty() && SKIPPED.iter().any(|s| name == s.as_bytes())) || name == b".git" || passed_over(name, self.names.folds) {
        continue;
      }
      let len = rel.len();
      if len > 0 {
        rel.push(b'/');
      }
      rel.extend_from_slice(name);
      let name = std::ffi::OsStr::from_bytes(name);
      if in_view(&self.ws.prefixes, rel, is_dir) {
        if !is_dir {
          // A known file is looked at whatever the rules say; they are for what is not known.
          let known = self.index.get_noting(&mut self.seen, rel);
          if known.is_some() {
            self.take(rel, known)?;
          } else if !(self.here_ignored(rel) || self.ignores.ignored(rel, false)) {
            // Not known by this name; perhaps by another spelling of it.
            let path = self.names.path_of(rel);
            let known = if path == *rel { None } else { self.index.get_noting(&mut self.seen, &path) };
            self.take(&path, known)?;
          }
        } else if self.index.get(rel).is_none_or(|k| k.entry.mode != MODE_GITLINK) {
          // Asking the index is cheaper than asking the rules, and most directories hold known files.
          let enter = if self.index.has_under(rel) {
            Some(None)
          } else if self.here_ignored(rel) || self.ignores.ignored(rel, true) {
            None
          } else {
            Some(Some(false))
          };
          if let Some(ignored) = enter {
            self.inside.push((rel.len(), ignored));
            match &mut self.later {
              Some(later) => {
                later.push(Below { dir: dir.join(name), rel: rel.clone(), inside: self.inside.clone(), ignores: self.ignores.clone() })
              }
              None => self.dir(&dir.join(name), rel)?,
            }
            self.inside.pop();
          }
        }
      }
      rel.truncate(len);
    }
    if own_rules {
      self.ignores.leave();
    }
    Ok(())
  }
}

/// The paths a look that trusts what it was told looks at: those reported, and those `nv git`
/// staged apart from the last commit.
fn reported_or_staged(ws: &Workspace) -> Vec<Vec<u8>> {
  let mut paths = ws.recorded();
  let staged = staged_paths(&ws.root);
  if !staged.is_empty() {
    paths.extend(staged);
    paths.sort();
    paths.dedup();
  }
  paths
}

/// How the workspace differs from the commit it was last recorded as.
///
/// A file whose time the index could not trust is read once; if it is what
/// the index says, the index is brought up to date so that it is not read
/// again. That is the one thing this writes.
pub fn status(ws: &Workspace, look: Look) -> Result<(Vec<Difference>, Looked)> {
  status_also(ws, look, &[])
}

/// `status`, where a look that trusts what it was told looks at `also` besides.
fn status_also(ws: &Workspace, look: Look, also: &[Vec<u8>]) -> Result<(Vec<Difference>, Looked)> {
  let reported_or_staged = |ws: &Workspace| {
    let mut paths = reported_or_staged(ws);
    if !also.is_empty() {
      paths.extend(also.iter().cloned());
      paths.sort();
      paths.dedup();
    }
    paths
  };
  match look {
    Look::Everywhere => status_at(ws, false, &[Vec::new()]),
    // What the index knows, and besides it what was reported: a file recorded once and since made
    // "not tracked" again (by a look that shows snapshots as changes) is among the reported.
    // So is what `nv git` staged (`add`, `mv`, `rm`): a write nobody reported, which a walk
    // would find (forty-sixth round: a rename staged was committed as its removal alone, and the
    // staging thrown away).
    Look::Tracked => status_at(ws, true, &reported_or_staged(ws)),
    Look::Recorded => {
      let index = ws.load_index();
      let mut rules = crate::ignore::Checker::new(&ws.root);
      let mut todo = Vec::new();
      let reported = reported_or_staged(ws);
      // A change to the rules of what is left out changes which files there are to record, anywhere
      // below it: no list of reported paths says which, so every file is looked at.
      // Nor does any list say what a restore or a sync cut short wrote before it was killed: until
      // it is finished, every file is looked at (seventy-fourth round: `since --recorded` answered
      // as if the restore had not begun).
      if reported.iter().any(|path| path.rsplit(|&b| b == b'/').next().is_some_and(|name| name == b".gitignore"))
        || rules_outside_changed(ws)
        || restoring(ws).exists()
        || undoing(ws).exists()
        || arriving(ws).exists()
      {
        return status(ws, Look::Everywhere);
      }
      // Each path as the index spells it, where the file system takes other spellings for one.
      let names = Names::of(ws, &index);
      let reported: Vec<Vec<u8>> = if names.folds { reported.into_iter().map(|path| names.known(path).0).collect() } else { reported };
      // A path that was a directory and is now a file takes the files it held with it; a path that
      // was a file and is now a directory, or is now below one that was a file, takes that file.
      let mut also: Vec<Vec<u8>> = Vec::new();
      for path in &reported {
        let now = std::fs::symlink_metadata(ws.root.join(to_path(path)));
        if !now.as_ref().is_ok_and(|meta| meta.is_dir()) {
          // Asked of the index in place: a reported write costs nothing in the size of the tree.
          if index.has_under(path) {
            let below = [path.as_slice(), b"/"].concat();
            also.extend(index.entries().into_iter().map(|(known, _)| known).filter(|known| known.starts_with(&below)));
          }
        } else {
          // Everything in it is new to nv, reported file by file or not.
          let (found, _) = status_at(ws, false, std::slice::from_ref(path))?;
          also.extend(found.into_iter().map(|(found, _, _)| found));
        }
        let mut upto = 0;
        while let Some(slash) = path[upto..].iter().position(|&b| b == b'/') {
          let parent = &path[..upto + slash];
          upto += slash + 1;
          let parent = if names.folds { Cow::Owned(names.path_of(parent)) } else { Cow::Borrowed(parent) };
          if index.get(&parent).is_some() {
            also.push(parent.into_owned());
          }
        }
        if now.is_ok_and(|meta| meta.is_dir()) && index.get(path).is_some() {
          also.push(path.clone());
        }
      }
      let mut reported = reported;
      reported.extend(also);
      // A file with another name may have been written through it: that write was reported, if
      // at all, under the other name. Each such file is looked at.
      reported.extend(ws.linked());
      reported.sort();
      reported.dedup();
      {
        let mut left_out = Vec::new();
        for path in reported {
          let ignored = rules.ignored(&path);
          let (path, known) = names.known(path);
          // A reported write to a file the rules ignore is not a file to track, as with a walk.
          if in_view(&ws.prefixes, &path, false) && (known.is_some() || !ignored) {
            todo.push((path, known));
          } else if in_view(&ws.prefixes, &path, false) {
            left_out.push(path);
          }
        }
        // Unless Git's index has it: then it is tracked, to Git and so to nv (fifty-first round).
        // Asked only of what was reported and left out.
        if !left_out.is_empty() && crate::colocated::shared(&ws.root) {
          let gits = crate::colocated::in_gits_index(&ws.root, &left_out)?;
          todo.extend(left_out.into_iter().filter(|path| gits.contains(path)).map(|path| (path, None)));
        }
      }
      // Two spellings reported of one file are one path, as the index knows it: looked at once.
      todo.sort_by(|a, b| a.0.cmp(&b.0));
      todo.dedup_by(|a, b| a.0 == b.0);
      if names.folds {
        let mut seen = std::collections::HashSet::new();
        todo.retain(|(path, _)| seen.insert(Names::fold(path)));
      }
      drop(names);
      let (found, looked) = finish(ws, index, todo)?;
      // A file found with another name the workspace did not know of: which of its files that
      // name is, only a look at everything says.
      if looked.newly_linked {
        return status(ws, Look::Everywhere);
      }
      Ok((found, looked))
    }
  }
}

/// The differences among the files the index knows (`tracked`), and among
/// everything at or below each of `under` (the empty path is the whole
/// view). Nothing else is looked at: adding one file does not walk a tree.
pub fn status_at(ws: &Workspace, tracked: bool, under: &[Vec<u8>]) -> Result<(Vec<Difference>, Looked)> {
  status_looking(ws, tracked, under, true)
}

/// `status_at`, leaving the index's notes of files as they were where a file read was found as
/// the index has it: those are in `Looked::unsaved`, for the caller to note or not. A look of
/// `nv git` that writes no index of Git's believes no more of the files afterwards than Git does
/// (thirty-first round: `nv git diff` noted a file Git's `diff` had read, and an attribute changed
/// after it left the file as it was to nv and modified to Git). Notes of when a believed file last
/// changed, where only a bound was known, are kept as `status_at` keeps them.
pub fn status_at_unsaved(ws: &Workspace, tracked: bool, under: &[Vec<u8>]) -> Result<(Vec<Difference>, Looked)> {
  status_looking(ws, tracked, under, false)
}

/// Put in the index these notes of files found as it has them (`Looked::unsaved`), each only where
/// the index still has that entry for the path.
/// Say that the index is about the files of this directory, where a look that saved nothing
/// found it not yet said (`Looked::unnoted`), once what the look found is noted.
pub fn note_place(ws: &Workspace) -> Result<()> {
  note_here(&ws.root)
}

pub fn note_found(ws: &Workspace, found: &[(Vec<u8>, Indexed)]) -> Result<()> {
  if found.is_empty() {
    return Ok(());
  }
  let mut index = ws.load_index();
  let mut changed = false;
  for (path, now) in found {
    if index.get(path).is_some_and(|known| known.entry == now.entry && known != *now) {
      index.insert(path.clone(), *now);
      changed = true;
    }
  }
  if changed {
    index.save()?;
  }
  Ok(())
}

fn status_looking(ws: &Workspace, tracked: bool, under: &[Vec<u8>], save: bool) -> Result<(Vec<Difference>, Looked)> {
  let index = ws.load_index();
  let names = Names::of(ws, &index);
  let (ctimes, same_place) = ctimes_here(ws);
  // What was compared already, by a walk that compared what it came to.
  let mut compared: Vec<Part> = Vec::new();
  // The index's own paths, borrowed from it: nothing is copied for a file that is as it has it.
  let mut todo: Vec<(Cow<'_, [u8]>, Option<Indexed>)> = if tracked {
    index.entries_borrowed().into_iter().map(|(path, known)| (Cow::Borrowed(path), Some(known))).collect()
  } else {
    Vec::new()
  };
  for path in under {
    let below = |other: &[u8]| path.is_empty() || (other.len() > path.len() && other.starts_with(path) && other[path.len()] == b'/');
    let full = ws.root.join(to_path(path));
    if !path.is_empty() && !std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_dir()) {
      // A file, or nothing: itself if it is or was a file, and what the index had below it if it was a directory.
      // A file the rules ignore is not looked at unless the index has it, as in a walk.
      let (name, known) = names.known(path.clone());
      if known.is_some() || !crate::ignore::is_ignored(&ws.root, path) {
        todo.push((Cow::Owned(name), known));
      }
      // Found by a search of the index, not a pass over it: a command that names many paths (the
      // staged ones, for `status`) asks this once for each (sixteenth round: 1 ms a staged path).
      todo.extend(index.paths_under(path).into_iter().map(|below| {
        let known = index.get(&below);
        (Cow::Owned(below), known)
      }));
      continue;
    }
    // A directory where the index has a file: the file is gone, and that is a difference too.
    if !path.is_empty() && index.get(path).is_some() {
      todo.push((Cow::Owned(path.clone()), index.get(path)));
    }
    // A directory: walked, with the rules of the directories above it in force.
    let mut ignores = crate::ignore::Ignores::new(&ws.root);
    let ends: Vec<usize> =
      path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| at).chain((!path.is_empty()).then_some(path.len())).collect();
    for above in std::iter::once(0).chain(ends.iter().copied()).take(ends.len()) {
      let dir = &path[..above];
      if ws.root.join(to_path(dir)).join(".gitignore").is_file() {
        ignores.enter(dir);
      }
    }
    let start = Below { dir: full, rel: path.clone(), inside: ends.iter().map(|end| (*end, None)).collect(), ignores };
    // Where this is the one place looked at, each file is compared where the walk comes to it.
    let inline = (!tracked && under.len() == 1).then_some(ctimes);
    let ((seen, found), parts) = walk_comparing(ws, &index, &names, start, inline)?;
    compared.extend(parts);
    todo.extend(found.into_iter().map(|(path, known)| (Cow::Owned(path), known)));
    // What the index has there and the walk did not come across is gone from the disk.
    todo.extend(index.unseen(&seen).into_iter().filter(|(known, _)| below(known)).map(|(path, known)| (Cow::Owned(path), Some(known))));
  }
  // A file Git's index has and its commit does not is tracked, to Git and so to nv, where the
  // rules would leave it out (fifty-first round: an agent's write to one was in no state, and
  // `git checkout` lost it). Asked of Git only where something is staged.
  let mut gits = false;
  for path in crate::colocated::added_in_gits_index(&ws.root) {
    let within = |dir: &Vec<u8>| dir.is_empty() || path == *dir || (path.starts_with(dir) && path.get(dir.len()) == Some(&b'/'));
    if under.iter().any(within) && index.get(&path).is_none() && crate::ignore::is_ignored(&ws.root, &path) {
      let (name, known) = names.known(path);
      todo.push((Cow::Owned(name), known));
      gits = true;
    }
  }
  // One place looked at gives each path once (what the walk came across and what it did not are
  // apart): only paths from several can be there twice. What is found is put in order after.
  if gits || usize::from(tracked) + under.len() > 1 {
    todo.sort_by(|a, b| a.0.cmp(&b.0));
    todo.dedup_by(|a, b| a.0 == b.0);
  }
  compared.extend(look_at_all(ws, &todo, ctimes));
  drop(todo);
  drop(names);
  settle(ws, index, compared, same_place, save)
}

/// What `git status` lists as untracked with its defaults: each file that is not among `tracked`
/// and that the rules do not leave out, and, in place of a directory that holds nothing tracked,
/// the directory (ending in `/`) where anything in it at any depth is such a file, or a repository
/// of its own. Directories are listed and nothing is read or stat'ed: one that holds nothing
/// tracked is looked into only until the first such file (mizchi/newvcs#13: every untracked file
/// was read, 30,000 in one directory took 0.9 s where Git took 10 ms).
pub fn untracked_shown(ws: &Workspace, tracked: &[&[u8]]) -> Result<Vec<Vec<u8>>> {
  let folds = names_fold(ws);
  // The paths themselves where names are not folded: nothing is copied for a tracked file. In
  // order, so that what a directory holds is a run of them, and a name is found in that run by
  // a search: nothing is hashed or put in a set for each tracked file.
  let mut keys: Vec<Cow<'_, [u8]>> =
    tracked.iter().map(|path| if folds { Cow::Owned(Names::fold(path)) } else { Cow::Borrowed(*path) }).collect();
  keys.sort_unstable();
  keys.dedup();
  let mut look = Untracked { ws, keys: &keys, folds, ignores: crate::ignore::Ignores::new(&ws.root), out: Vec::new() };
  look.tracked_dir(&ws.root, &mut Vec::new(), false, 0..keys.len())?;
  Ok(look.out)
}

/// A set of paths, hashed as a look at the tree hashes them (`store::PathHasher`), each borrowed
/// where it can be.
pub type PathSet<'a> = std::collections::HashSet<Cow<'a, [u8]>, std::hash::BuildHasherDefault<crate::store::PathHasher>>;

/// Put in `dirs` the directories that hold `path`, as `key` names them: the deepest first, and
/// none above one that is there already, since what is above it was put there with it. A file
/// beside many others costs one look, not one for each directory it is in.
pub fn holding_dirs<'a>(dirs: &mut PathSet<'a>, path: &'a [u8], key: impl Fn(&'a [u8]) -> Cow<'a, [u8]>) {
  let mut end = path.len();
  while let Some(at) = path[..end].iter().rposition(|&b| b == b'/') {
    if !dirs.insert(key(&path[..at])) {
      break;
    }
    end = at;
  }
}

struct Untracked<'a> {
  ws: &'a Workspace,
  /// Every tracked path (folded, where names fold), in order.
  keys: &'a [Cow<'a, [u8]>],
  folds: bool,
  ignores: crate::ignore::Ignores,
  out: Vec<Vec<u8>>,
}

/// The names a directory lists, each with whether it is a directory, and whether one of them
/// is a `.gitignore`.
type Listed = (Listing, bool);

/// What a directory lists: every name in one buffer, so that a listing costs a few allocations
/// however many names it has, where `std::fs::read_dir` makes two for each (`status` lists every
/// directory of the tree).
#[derive(Default)]
struct Listing {
  bytes: Vec<u8>,
  /// Where each name ends in `bytes`, and whether it is a directory.
  ends: Vec<(u32, bool)>,
}

impl Listing {
  fn iter(&self) -> impl Iterator<Item = (&[u8], bool)> {
    let mut start = 0usize;
    self.ends.iter().map(move |&(end, is_dir)| {
      let name = &self.bytes[start..end as usize];
      start = end as usize;
      (name, is_dir)
    })
  }

  /// List `dir`, leaving out `.` and `..`. A directory is what the listing says is one, or, where
  /// it does not say, what `lstat` says: a link to one is not.
  fn of(dir: &Path) -> std::io::Result<Listing> {
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(|_| std::io::Error::other("a path with a NUL byte"))?;
    // SAFETY: a NUL-terminated path that outlives the call.
    let handle = unsafe { libc::opendir(path.as_ptr()) };
    if handle.is_null() {
      return Err(std::io::Error::last_os_error());
    }
    let mut listing = Listing::default();
    loop {
      // SAFETY: `handle` is an open directory stream, read by this thread alone and closed below;
      // the entry it returns is valid until the next call on it.
      let entry = unsafe { libc::readdir(handle) };
      if entry.is_null() {
        break;
      }
      // SAFETY: `d_name` of an entry readdir returned is a NUL-terminated name.
      let (name, kind) = unsafe { (std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()).to_bytes(), (*entry).d_type) };
      if name == b"." || name == b".." {
        continue;
      }
      let is_dir = match kind {
        libc::DT_DIR => true,
        libc::DT_UNKNOWN => std::fs::symlink_metadata(dir.join(std::ffi::OsStr::from_bytes(name))).is_ok_and(|meta| meta.is_dir()),
        _ => false,
      };
      listing.bytes.extend_from_slice(name);
      listing.ends.push((listing.bytes.len() as u32, is_dir));
    }
    // SAFETY: closed once, after its last use.
    unsafe { libc::closedir(handle) };
    Ok(listing)
  }
}

/// Whether the `.git` in `dir` makes it a repository of its own, as Git decides it
/// (`is_nonbare_repository_dir`): a directory with `objects`, `refs` and a `HEAD` that names a
/// branch or a commit, or a file that says where such a directory is. A `.git` that cannot be
/// read is taken for one, as Git takes it, to be safe. Anything else is a name Git passes over in
/// a directory that is this repository's (seventeenth round: a directory holding an empty `.git`
/// was listed as a repository, and its files were not added).
fn own_repository(dir: &Path) -> bool {
  fn git_directory(at: &Path) -> bool {
    let head = match std::fs::symlink_metadata(at.join("HEAD")) {
      Ok(meta) if meta.file_type().is_symlink() => std::fs::read_link(at.join("HEAD")).is_ok_and(|to| to.starts_with("refs")),
      Ok(_) => std::fs::read(at.join("HEAD")).is_ok_and(|bytes| {
        let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let named = line.strip_prefix(b"ref:").map(|rest| rest.trim_ascii_start());
        match named {
          Some(name) => name.starts_with(b"refs/"),
          None => matches!(line.len(), 40 | 64) && line.iter().all(u8::is_ascii_hexdigit),
        }
      }),
      Err(_) => false,
    };
    // A linked worktree's directory has its objects and refs where its `commondir` says, as Git
    // reads it (fifty-sixth round: a worktree made inside the directory was taken for its files).
    let common = match std::fs::read(at.join("commondir")) {
      Ok(said) => {
        let said = said.strip_suffix(b"\n").unwrap_or(&said);
        let said = said.strip_suffix(b"\r").unwrap_or(said);
        at.join(std::ffi::OsStr::from_bytes(said))
      }
      Err(_) => at.to_path_buf(),
    };
    head && common.join("objects").is_dir() && common.join("refs").is_dir()
  }
  let git = dir.join(".git");
  match std::fs::metadata(&git) {
    Ok(meta) if meta.is_dir() => git_directory(&git),
    Ok(_) => match std::fs::read(&git) {
      Ok(bytes) => {
        let Some(said) = bytes.strip_prefix(b"gitdir: ") else { return false };
        let said = said.strip_suffix(b"\n").unwrap_or(said);
        let said = said.strip_suffix(b"\r").unwrap_or(said);
        git_directory(&dir.join(std::ffi::OsStr::from_bytes(said)))
      }
      Err(_) => true,
    },
    Err(e) => e.kind() == std::io::ErrorKind::PermissionDenied,
  }
}

/// Whether a directory listed a moment ago is no longer one: taken away, or made a file.
fn vanished(e: &std::io::Error) -> bool {
  e.kind() == std::io::ErrorKind::NotFound || e.raw_os_error() == Some(libc::ENOTDIR)
}

/// Whether a name is one Git passes over wherever it finds it: on a file system that folds case,
/// any spelling of `.git` other than `.git` itself (which says a repository of its own), as Git
/// with `core.ignorecase` compares names to `.git` (thirteenth round: nv listed `sub/.GIT` there
/// and refused to add it, and Git added the rest of `sub` and left it out).
fn passed_over(name: &[u8], folds: bool) -> bool {
  folds && name.len() == 4 && name.eq_ignore_ascii_case(b".git")
}

/// What a directory lists, as the walk of `status` takes it: `None` for a repository or a
/// workspace of its own (below the top), and nothing of nv's or Git's own at the top.
fn listed_names(dir: &Path, rel: &[u8], folds: bool) -> Result<Option<Listed>> {
  let listing = match Listing::of(dir) {
    Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && !rel.is_empty() => {
      eprintln!("nv: {} may not be listed ({e}): what is in it is left out of this look", dir.display());
      return Ok(Some((Listing::default(), false)));
    }
    Err(e) if vanished(&e) && !rel.is_empty() => return Ok(Some((Listing::default(), false))),
    listed => listed.map_err(|e| format!("cannot list {}: {e}", dir.display()))?,
  };
  let mut has_rules = false;
  let mut skips = false;
  for (name, _) in listing.iter() {
    if !rel.is_empty()
      && ((name == b".git" && own_repository(dir)) || (name == META.as_bytes() && dir.join(META).join("workspace").is_file()))
    {
      return Ok(None);
    }
    has_rules |= name == b".gitignore";
    skips |= (rel.is_empty() && SKIPPED.iter().any(|s| name == s.as_bytes())) || name == b".git" || passed_over(name, folds);
  }
  if !skips {
    return Ok(Some((listing, has_rules)));
  }
  // At the top, nothing of nv's or Git's own; anywhere, nothing Git passes over.
  let mut kept = Listing::default();
  let skipped =
    |name: &[u8]| (rel.is_empty() && SKIPPED.iter().any(|s| name == s.as_bytes())) || name == b".git" || passed_over(name, folds);
  for (name, is_dir) in listing.iter().filter(|(name, _)| !skipped(name)) {
    kept.bytes.extend_from_slice(name);
    kept.ends.push((kept.bytes.len() as u32, is_dir));
  }
  Ok(Some((kept, has_rules)))
}

impl Untracked<'_> {
  /// A directory that holds something tracked: every entry looked at by name. `within` is the
  /// run of tracked paths below it.
  fn tracked_dir(&mut self, dir: &Path, rel: &mut Vec<u8>, inside_ignored: bool, within: std::ops::Range<usize>) -> Result<()> {
    let Some((names, has_rules)) = listed_names(dir, rel, self.folds)? else { return Ok(()) };
    let own_rules = has_rules && self.ignores.enter(rel);
    let keys = self.keys;
    for (name, is_dir) in names.iter() {
      let len = rel.len();
      if len > 0 {
        rel.push(b'/');
      }
      rel.extend_from_slice(name);
      let name = std::ffi::OsStr::from_bytes(name);
      if in_view(&self.ws.prefixes, rel, is_dir) {
        let run = &keys[within.clone()];
        let (below, is_tracked) = {
          // The path itself is the key where names are not folded: nothing is copied.
          let mut folded = self.folds.then(|| Names::fold(rel));
          let key: &mut Vec<u8> = match folded.as_mut() {
            Some(folded) => folded,
            None => rel,
          };
          if is_dir {
            // The run of tracked paths that begin with this directory and a `/`.
            key.push(b'/');
            let start = run.partition_point(|k| k.as_ref() < key.as_slice());
            let end = start + run[start..].partition_point(|k| k.starts_with(key));
            key.pop();
            (within.start + start..within.start + end, false)
          } else {
            (0..0, run.binary_search_by(|k| k.as_ref().cmp(key.as_slice())).is_ok())
          }
        };
        if is_dir && !below.is_empty() {
          let ignored = inside_ignored || self.ignores.ignored(rel, true);
          self.tracked_dir(&dir.join(name), rel, ignored, below)?;
        } else if is_dir {
          if !(inside_ignored || self.ignores.ignored(rel, true)) && self.holds_any(&dir.join(name), rel)? {
            self.out.push([rel.as_slice(), b"/"].concat());
          }
        } else if !is_tracked && !(inside_ignored || self.ignores.ignored(rel, false)) {
          self.out.push(rel.clone());
        }
      }
      rel.truncate(len);
    }
    if own_rules {
      self.ignores.leave();
    }
    Ok(())
  }

  /// Whether a directory that holds nothing tracked holds a file the rules do not leave out, or a
  /// repository of its own, at any depth: looked into only until one is found.
  fn holds_any(&mut self, dir: &Path, rel: &mut Vec<u8>) -> Result<bool> {
    let Some((names, has_rules)) = listed_names(dir, rel, self.folds)? else { return Ok(true) };
    let own_rules = has_rules && self.ignores.enter(rel);
    let mut found = false;
    for (name, is_dir) in names.iter() {
      let len = rel.len();
      rel.push(b'/');
      rel.extend_from_slice(name);
      let name = std::ffi::OsStr::from_bytes(name);
      found = in_view(&self.ws.prefixes, rel, is_dir)
        && !self.ignores.ignored(rel, is_dir)
        && (!is_dir || self.holds_any(&dir.join(name), rel)?);
      rel.truncate(len);
      if found {
        break;
      }
    }
    if own_rules {
      self.ignores.leave();
    }
    Ok(found)
  }
}

/// How files are named on a file system that does not tell `A` from `a`,
/// nor a letter with an accent from the letter followed by the accent. A
/// name the index does not have may there be a file it does have, spelt
/// another way; Git on such a file system takes it for that file, and so
/// does this.
/// Whether this workspace's file system takes names that differ in case for one name.
pub fn names_fold(ws: &Workspace) -> bool {
  ws.root.join(META.to_ascii_uppercase()).join("workspace").is_file()
}

/// The spelling `path` has on disk, where the file system takes other spellings for it: each
/// name as its directory lists it. None where something on the way is not there.
pub fn spelt_on_disk(root: &Path, path: &[u8]) -> Option<Vec<u8>> {
  let mut spelt: Vec<u8> = Vec::new();
  for name in path.split(|&b| b == b'/') {
    let dir = root.join(to_path(&spelt));
    let wanted = crate::manifest::fold_name(name);
    let mut found = None;
    for entry in std::fs::read_dir(&dir).ok()?.flatten() {
      let listed = entry.file_name().into_vec();
      if listed == name {
        found = Some(listed);
        break;
      }
      if found.is_none() && crate::manifest::fold_name(&listed) == wanted {
        found = Some(listed);
      }
    }
    if !spelt.is_empty() {
      spelt.push(b'/');
    }
    spelt.extend(found?);
  }
  Some(spelt)
}

/// Every path of the index, and every directory of them, by its folded spelling.
type Spellings = (std::collections::HashMap<Vec<u8>, Vec<u8>>, std::collections::HashMap<Vec<u8>, Vec<u8>>);

struct Names<'a> {
  index: &'a Index,
  folds: bool,
  root: PathBuf,
  known: std::sync::OnceLock<Spellings>,
}

impl<'a> Names<'a> {
  fn of(ws: &Workspace, index: &'a Index) -> Self {
    // The workspace's own directory, asked for in capitals.
    let folds = ws.root.join(META.to_ascii_uppercase()).join("workspace").is_file();
    Names { index, folds, root: ws.root.clone(), known: std::sync::OnceLock::new() }
  }

  fn fold(path: &[u8]) -> Vec<u8> {
    path.split(|&b| b == b'/').map(crate::manifest::fold_name).collect::<Vec<_>>().join(&b'/')
  }

  /// The path to know a file by, for one the index does not have under the name it was found
  /// with: the path the index has it under, or the name with its characters composed.
  /// Every path of the index is folded once, the first time this is asked.
  /// A path new to the index keeps the spelling the index has for each directory it is in: a
  /// directory renamed only in case is still one directory, as Git with `core.ignorecase` has it.
  fn path_of(&self, found: &[u8]) -> Vec<u8> {
    if !self.folds {
      return found.to_vec();
    }
    let (files, dirs) = self.known.get_or_init(|| {
      let mut files = std::collections::HashMap::new();
      let mut dirs = std::collections::HashMap::new();
      for (path, _) in self.index.entries() {
        // Each name folded once, the directories' folded spellings made from them as they go.
        let mut folded: Vec<u8> = Vec::with_capacity(path.len());
        let mut start = 0;
        for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
          if start > 0 {
            folded.push(b'/');
          }
          folded.extend(crate::manifest::fold_name(&path[start..at]));
          dirs.entry(folded.clone()).or_insert_with(|| path[..at].to_vec());
          start = at + 1;
        }
        if start > 0 {
          folded.push(b'/');
        }
        folded.extend(crate::manifest::fold_name(&path[start..]));
        files.insert(folded, path);
      }
      (files, dirs)
    });
    if let Some(path) = files.get(&Self::fold(found)) {
      return path.clone();
    }
    let found = match std::str::from_utf8(found) {
      Ok(text) if !found.is_ascii() => composed(text).into_bytes(),
      _ => found.to_vec(),
    };
    // The deepest directory the index has, as the index spells it.
    let mut end = found.len();
    while let Some(at) = found[..end].iter().rposition(|&b| b == b'/') {
      if let Some(spelt) = dirs.get(&Self::fold(&found[..at])) {
        let mut path = spelt.clone();
        path.extend_from_slice(&found[at..]);
        return path;
      }
      end = at;
    }
    found
  }

  /// A path someone named, and what the index has for it. One the index does not have is
  /// spelt as the disk has it, below the directories the index spells: a file reported in
  /// other letters than it was made with is the file that was made.
  fn known(&self, path: Vec<u8>) -> (Vec<u8>, Option<Indexed>) {
    match self.index.get(&path) {
      Some(known) => (path, Some(known)),
      None => {
        let path = if self.folds { spelt_on_disk(&self.root, &path).unwrap_or(path) } else { path };
        let path = self.path_of(&path);
        let known = self.index.get(&path);
        (path, known)
      }
    }
  }
}

type Found = (crate::index::Seen, Vec<(Vec<u8>, Option<Indexed>)>);

/// How many threads to give work that is worth `worth` of them: no more than the machine has,
/// nor than eight. The machine is not asked where one is all it is worth: on Linux the asking
/// reads three files of the control groups.
fn threads_for(worth: usize) -> usize {
  if worth <= 1 {
    return 1;
  }
  std::thread::available_parallelism().map_or(1, |n| n.get()).min(8).min(worth)
}

/// How many threads a walk is worth where the index has `files`: one for each 500, as Git's
/// preload of its index has, and as many as there are where it has none, which says nothing of
/// the size.
fn walk_worth(files: usize) -> usize {
  match files {
    0 => usize::MAX,
    files => files / 500 + 1,
  }
}

/// Walk a directory and everything below it. The top two levels are listed
/// first, and the directories found there are then walked several at a
/// time: listing a directory is a question to the operating system, and a
/// tree is thousands of them.
///
/// With `ctimes`, each file is compared with the index on the thread that came to it, and what
/// was found comes back as parts of what a look found (`Part`), with nothing in `todo`.
fn walk_comparing(ws: &Workspace, index: &Index, names: &Names, start: Below, ctimes: Option<Ctimes>) -> Result<(Found, Vec<Part>)> {
  // What a directory was handed in is given back with what was found there, to be let go of by
  // the thread that made it: freed by another, each piece waits on the allocator of the thread
  // that made it, and four threads that walk small directories quickly wait on one another there
  // (#55: 1,100 waits in a walk of 850 directories, 8 ms of 22).
  let walk_one = |below: Below, split: bool, inline: &mut Option<Inline>| -> Result<(Found, Vec<Below>, Below)> {
    let Below { dir, mut rel, inside, ignores } = below;
    let mut walk =
      Walk { ignores, inside, ws, index, names, seen: index.seen(), todo: Vec::new(), later: split.then(Vec::new), inline: inline.take() };
    let walked = walk.dir(&dir, &mut rel);
    *inline = walk.inline.take();
    walked?;
    let spent = Below { dir, rel, inside: std::mem::take(&mut walk.inside), ignores: walk.ignores };
    Ok(((walk.seen, walk.todo), walk.later.unwrap_or_default(), spent))
  };
  let new_inline = || ctimes.map(|ctimes| Inline::new(ws, ctimes));
  let mut inline = new_inline();
  let (mut found, first, _) = walk_one(start, true, &mut inline)?;
  let take = |found: &mut Found, (seen, todo): Found| {
    found.0.merge(seen);
    found.1.extend(todo);
  };
  let mut compared: Vec<Part> = Vec::new();
  // The directories of one level, walked several at a time where there are several: each taken
  // by the next number, with no lock shared by every thread. Walking a directory can take less
  // time than a lock shared by four threads costs (#55: one held for a pop made 750 of the
  // threads' waits in a walk of 850 directories). With `split`, what is below each is kept for
  // the next level. The first level is walked so too: a tree of many directories at its top and
  // none below them was walked on one thread (twenty-fifth round: 20,000 files in 200 such
  // directories took 1.5 times what `git status` takes).
  type Walked = Result<(Vec<Found>, Option<Inline>, Vec<Below>, Vec<Below>)>;
  // Starting a thread costs more than a small tree takes to walk (thirty-second round: 129 files
  // walked on eight threads made `status` slower than Git's).
  let worth = walk_worth(index.size());
  let mut level = |items: Vec<Below>, split: bool, inline: &mut Option<Inline>| -> Result<Vec<Below>> {
    let threads = threads_for(items.len().min(worth));
    let mut deeper = Vec::new();
    if threads <= 1 {
      for below in items {
        let (part, later, _) = walk_one(below, split, inline)?;
        take(&mut found, part);
        deeper.extend(later);
      }
      return Ok(deeper);
    }
    let queue: Vec<std::sync::Mutex<Option<Below>>> = items.into_iter().map(|below| std::sync::Mutex::new(Some(below))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let parts: Vec<Walked> = std::thread::scope(|scope| {
      let running: Vec<_> = (0..threads)
        .map(|_| {
          scope.spawn(|| {
            let (mut mine, mut spent, mut later) = (Vec::new(), Vec::new(), Vec::new());
            let mut inline = new_inline();
            loop {
              let Some(slot) = queue.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) else {
                return Ok((mine, inline, spent, later));
              };
              let Some(below) = slot.lock().map_err(|_| "a thread walking the tree stopped".to_string())?.take() else { continue };
              let (found, below_it, used) = walk_one(below, split, &mut inline)?;
              mine.push(found);
              spent.push(used);
              later.extend(below_it);
            }
          })
        })
        .collect();
      running.into_iter().map(|thread| thread.join().unwrap_or_else(|_| Err("a thread walking the tree stopped".to_string()))).collect()
    });
    for part in parts {
      let (walked, inline, _spent, later) = part?;
      for one in walked {
        take(&mut found, one);
      }
      compared.extend(inline.map(Inline::part));
      deeper.extend(later);
    }
    Ok(deeper)
  };
  let second = level(first, true, &mut inline)?;
  level(second, false, &mut inline)?;
  compared.extend(inline.map(Inline::part));
  Ok((found, compared))
}

/// Compare each of `todo` with the index, on as many threads as it is worth:
/// nearly all of the time is the operating system answering about one file.
/// Which directory the index's notes of when files last changed are about: the
/// workspace's top, by its number in the file system. A copy of a workspace is
/// other files, each changed (to the file system) at the moment it was copied.
fn noted_for(ws: &Workspace) -> (PathBuf, String) {
  noted_at(&ws.root)
}

fn noted_at(root: &Path) -> (PathBuf, String) {
  use std::os::unix::fs::MetadataExt;
  let here = std::fs::metadata(root).map(|meta| format!("{} {}", meta.dev(), meta.ino())).unwrap_or_default();
  (root.join(META).join("index.root"), here)
}

/// What the index's notes of when files changed are worth in this directory, and whether they
/// are about it. A fork's note says "a copy", written once its index was brought up to date and
/// its files copied: they changed, to the file system, by when the note did. A copy nv did not
/// make has the note of the directory it was copied from, and an index nobody brought up to date:
/// a file edited there with its size and time put back is the index's to the letter, and only
/// its time of change, which a copy does not keep, told it apart (fifteenth round: a `cp -a`
/// copy took it for unchanged, and a restore wrote over it). Every file there is read once, as
/// Git reads every file of a copy; so is every file where there is no note at all.
fn ctimes_here(ws: &Workspace) -> (Ctimes, bool) {
  let (noted, here) = noted_for(ws);
  match std::fs::read_to_string(&noted) {
    Ok(was) if was == here => (Ctimes::Noted, true),
    Ok(was) if was == FORKED => (Ctimes::CopiedBy(std::fs::symlink_metadata(&noted).map_or(0, |meta| ctime_of(&meta))), false),
    _ => (Ctimes::CopiedBy(0), false),
  }
}

/// What a fork's note of which directory its index is about says.
const FORKED: &str = "a copy";

/// The file in a store that lists the workspaces made on it from outside it, each path ended by a
/// NUL: a directory nv is taken out of reads it, so as not to take a store from under another
/// workspace (eighty-fifth round). Only added to, at its end.
const STANDING_ON: &str = "workspaces";

/// Note in the store that the workspace at `root` stands on it, where the store is not its own.
fn note_standing(store_dir: &Path, root: &Path) -> Result<()> {
  use std::io::Write;
  let root = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
  if store_dir == root.join(META).join("store") {
    return Ok(());
  }
  let list = store_dir.join(STANDING_ON);
  let mut line = std::os::unix::ffi::OsStringExt::into_vec(root.into_os_string());
  line.push(0);
  std::fs::OpenOptions::new()
    .create(true)
    .append(true)
    .open(&list)
    .and_then(|mut file| file.write_all(&line))
    .map_err(|e| format!("cannot write {}: {e}", list.display()))
}

/// The workspaces other than the one at `but` that stand on the store at `store_dir` (as its
/// list has them, and as each still says).
pub(crate) fn standing_on(store_dir: &Path, but: &Path) -> Vec<PathBuf> {
  let Ok(store_dir) = std::fs::canonicalize(store_dir) else { return Vec::new() };
  let but = std::fs::canonicalize(but).unwrap_or_else(|_| but.to_path_buf());
  let listed = std::fs::read(store_dir.join(STANDING_ON)).unwrap_or_default();
  let mut found: Vec<PathBuf> = Vec::new();
  for path in listed.split(|b| *b == 0).filter(|p| !p.is_empty()) {
    let path = PathBuf::from(<std::ffi::OsString as std::os::unix::ffi::OsStringExt>::from_vec(path.to_vec()));
    if path == but || found.contains(&path) || !path.join(META).join("workspace").is_file() {
      continue;
    }
    if Workspace::open(&path).is_ok_and(|ws| std::fs::canonicalize(&ws.store).is_ok_and(|s| s == store_dir)) {
      found.push(path);
    }
  }
  found
}

/// Say that the index just written is about the files of this directory: nv wrote them all.
fn note_here(root: &Path) -> Result<()> {
  let (noted, here) = noted_at(root);
  crate::write_whole(&noted, here)
}

fn finish(ws: &Workspace, index: Index, todo: Vec<(Vec<u8>, Option<Indexed>)>) -> Result<(Vec<Difference>, Looked)> {
  let (ctimes, same_place) = ctimes_here(ws);
  let parts = look_at_all(ws, &todo, ctimes);
  drop(todo);
  settle(ws, index, parts, same_place, true)
}

/// What a look at each of `todo` found, on threads of their own: its part of what differs, of
/// what was looked at, and of what the index is to be brought up to.
type Part = Result<(Looked, Vec<Difference>, Refreshed)>;

/// Look at each of `todo`, whose paths may be borrowed from the index: nothing is copied for a
/// file that turns out to be as the index has it.
fn look_at_all<P: AsRef<[u8]> + Sync>(ws: &Workspace, todo: &[(P, Option<Indexed>)], ctimes: Ctimes) -> Vec<Part> {
  let modes = modes_trusted(&ws.root);
  let part = |todo: &[(P, Option<Indexed>)]| -> Part {
    let mut found = Compared { modes, ..Compared::default() };
    let mut eols = Eols::of_workspace(&ws.root, &ws.store);
    for (path, known) in todo {
      compare(ws, path.as_ref(), known.as_ref(), &mut found, &mut eols, ctimes)?;
    }
    Ok((found.looked, found.out, found.refreshed))
  };
  let threads = threads_for(todo.len() / 256 + 1);
  if threads <= 1 {
    vec![part(todo)]
  } else {
    let size = todo.len().div_ceil(threads);
    std::thread::scope(|scope| {
      let running: Vec<_> = todo.chunks(size).map(|chunk| scope.spawn(move || part(chunk))).collect();
      running.into_iter().map(|thread| thread.join().unwrap_or_else(|_| Err("a thread looking at files stopped".to_string()))).collect()
    })
  }
}

/// Put together what the parts found, and bring the index up to what they found unchanged.
fn settle(ws: &Workspace, mut index: Index, parts: Vec<Part>, same_place: bool, save: bool) -> Result<(Vec<Difference>, Looked)> {
  let (noted, here) = noted_for(ws);
  let (mut looked, mut out, mut refreshed) = (Looked::default(), Vec::new(), Refreshed::new());
  for part in parts {
    let (l, o, r) = part?;
    looked.stats += l.stats;
    looked.reads += l.reads;
    looked.unreadable.extend(l.unreadable);
    looked.linked.extend(l.linked);
    looked.in_flux.extend(l.in_flux);
    looked.line_endings.extend(l.line_endings);
    out.extend(o);
    refreshed.extend(r);
  }
  out.sort_by(|a, b| a.0.cmp(&b.0));
  // In path order whatever order the files were looked at in.
  looked.unreadable.sort();
  looked.line_endings.sort();
  // A file that is not there because Git was told to keep it out of the tree is not a file removed.
  if out.iter().any(|(_, new, _)| new.is_none())
    && let Some(kept_out) = crate::colocated::kept_out(&ws.root)
  {
    out.retain(|(path, new, _)| new.is_some() || !kept_out.contains(path));
  }
  // Nor is what Git's cleaning put back of what a sync wrote, while Git is still to be brought
  // along: the next command that builds on the workspace puts it back as the ref has it.
  if !out.is_empty()
    && let Some(undone) = crate::colocated::undone_in_window(ws)
  {
    out.retain(|(path, new, _)| match undone.get(path) {
      Some(was) => *was != new.as_ref().map(|(mode, bytes)| (*mode, crate::store::object_id(crate::store::Kind::Blob, bytes))),
      None => true,
    });
  }
  // Nor is a file of Git's commit that nv stands on without taking it in, whose name no tree of
  // nv's may have: nv leaves it out of what it records, as it is in Git.
  if !out.is_empty()
    && let Some(left_out) = crate::colocated::left_out_of_git(ws)
  {
    out.retain(|(path, _, _)| !left_out.contains(path));
  }
  // Nor is a file of such a name that Git's index has, staged and not committed (thirty-second
  // round: after a `git reset --soft` of the commit that added `d/.NV`, every command that records
  // refused it as a new file). It is Git's, as the paths of a commit nv stands on are: left out of
  // what nv records, never written or removed by nv, and left staged when nv publishes. Git is
  // asked only where such a name was found; a new file of one that Git does not have is still
  // refused where it would be recorded.
  // Where Git cannot say, none is: recording refuses them, as it would anywhere.
  let beside_git = !out.is_empty() && crate::colocated::shared(&ws.root);
  let unnameable: Vec<Vec<u8>> = out
    .iter()
    .filter(|_| beside_git)
    .filter(|(path, new, _)| crate::manifest::unrecordable(path, new.as_ref().map(|(mode, _)| *mode)).is_some())
    .map(|(path, _, _)| path.clone())
    .collect();
  if !unnameable.is_empty() {
    // Only the paths asked about: a pathspec names what is below it too.
    let gits = crate::colocated::in_gits_index(&ws.root, &unnameable).unwrap_or_default();
    (looked.left_to_git, looked.unnameable) = unnameable.into_iter().partition(|path| gits.contains(path));
    out.retain(|(path, _, _)| !looked.left_to_git.contains(path));
  }
  if !refreshed.is_empty() {
    outlived_notes(ws, refreshed.iter().map(|(path, now, _)| (path.as_slice(), now.entry.id)));
    if !save {
      // Kept: a note of when a believed file last changed. Left to the caller: a file read, even
      // where only the time it last changed moved (a review of the thirty-first round's pull
      // request: such a file was taken for a believed one, and noted where Git notes nothing).
      let (kept, read): (Refreshed, Refreshed) = refreshed.into_iter().partition(|(_, _, read)| !read);
      looked.unsaved = read
        .into_iter()
        .map(|(path, now, _)| {
          let stale = index.get(&path).is_some_and(|was| was.mtime != 0);
          (path, now, stale)
        })
        .collect();
      refreshed = kept;
    }
    refreshed.retain(|(_, now, _)| now.mtime != 0);
  }
  if !refreshed.is_empty() {
    for (path, now, _) in refreshed {
      index.insert(path, now);
    }
    index.save()?;
  }
  if !same_place {
    if save {
      crate::write_whole(&noted, here)?;
    } else {
      looked.unnoted = true;
    }
  }
  // The files known to have another name: those found so now, and those found before that still
  // have one. A command that trusts reported writes looks at each of them (mizchi/newvcs#23).
  let listed = ws.linked();
  let mut now: std::collections::BTreeSet<Vec<u8>> = looked.linked.iter().cloned().collect();
  looked.newly_linked = now.iter().any(|path| !listed.contains(path));
  now.extend(
    listed
      .iter()
      .filter(|path| {
        std::fs::symlink_metadata(ws.root.join(to_path(path)))
          .is_ok_and(|meta| meta.is_file() && std::os::unix::fs::MetadataExt::nlink(&meta) > 1)
      })
      .cloned(),
  );
  if now != listed {
    let all: Vec<u8> = now.iter().flat_map(|path| path.iter().copied().chain([0])).collect();
    crate::write_whole(&ws.root.join(META).join("linked"), all)?;
  }
  Ok((out, looked))
}

/// What a command that discards is about to write over or remove, recorded first as a state of
/// its own on the workspace's commit: nv removes only what it can give back (twenty-first round:
/// `nv git reset --hard` and `restore .` discarded edits that nothing had recorded, as Git does).
/// The workspace does not move there; the state is in `nv log`, and `nv restore` goes to it.
/// `files` are each file's path and what it holds (mode and bytes), or an entry already stored.
pub fn keep_aside(store: &mut Store, ws: &Workspace, files: Vec<(Vec<u8>, Kept)>, author: &str, message: &str) -> Result<Option<Id>> {
  if files.is_empty() {
    return Ok(None);
  }
  let mut changes: Vec<Change> = Vec::with_capacity(files.len());
  let root = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  for (path, kept) in files {
    let entry = match kept {
      Kept::Bytes(mode, bytes) => Some(Entry { mode, id: store.put(Kind::Blob, &bytes, None)? }),
      Kept::Stored(entry) => Some(entry),
      // A removal is a change only to a path the state stands on has.
      Kept::Gone => match root {
        Some(root) if crate::manifest::lookup(store, root, &path)?.is_some_and(|e| !e.is_dir()) => None,
        _ => continue,
      },
    };
    changes.push((path, entry));
  }
  if changes.is_empty() {
    return Ok(None);
  }
  changes.sort_by(|a, b| a.0.cmp(&b.0));
  let id = Commit { parents: ws.head.into_iter().collect(), rest: rest_of(author, message), changes }.store(store)?;
  root_of(store, &id)?;
  store.durable()?;
  ws.log("snapshot", &id)?;
  ws.sync_log()?;
  Ok(Some(id))
}

/// What `keep_aside` keeps of a file: its bytes as on disk, what the store has already, or that
/// it is gone from the disk (sixtieth round: a state kept before a discard had the edits and not
/// the removals, so going to it brought the removed files back).
pub enum Kept {
  Bytes(u32, std::sync::Arc<Vec<u8>>),
  Stored(Entry),
  Gone,
}

fn rest_of(author: &str, message: &str) -> Vec<u8> {
  let now = now_nanos() / 1_000_000_000;
  format!("author {author} {now} +0000\ncommitter {author} {now} +0000\n\n{message}\n").into_bytes()
}

/// Record what is on disk as a commit on top of the last recorded one.
/// Nothing but the changed files is read, and nothing of the tree outside
/// the changed paths. `None` when nothing changed.
/// The note a sync leaves while it writes the ref's files into the workspace.
pub fn arriving(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("arriving")
}

/// The note a clone leaves from before it is told the ref until it has the ref's commit: the ref's
/// address and name. Without it, a clone killed in between left a workspace with no commit that
/// nothing said was unfinished, and a commit there started a history no sync or push would take
/// (forty-eighth round).
pub fn cloning(ws_root: &Path) -> PathBuf {
  ws_root.join(META).join("cloning")
}

/// The ref a clone cut short was taking, where one was: its address and name.
pub fn clone_cut_short(ws: &Workspace) -> Option<(String, String)> {
  if ws.base.is_some() || ws.head.is_some() {
    return None;
  }
  let text = std::fs::read_to_string(cloning(&ws.root)).ok()?;
  let (url, name) = text.trim_end().split_once('\n')?;
  Some((url.to_string(), name.to_string()))
}

/// The note a push leaves from before it is sent until its answer is heard: how many commits it
/// carried, and the last of them. A push killed or timed out may have landed all the same, and
/// until the workspace knows, nothing may go back past it or make its commits again.
pub(crate) fn unheard(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("pushing")
}

/// The note a push leaves that landed and whose catching up was refused: the last of the
/// workspace's commits that it carried. Those commits are on the ref, under the ids the ref gave
/// them, while the workspace still stands where it last saw the ref: they are not unpushed, and
/// the next push catches up first. A sync that catches up removes it.
pub(crate) fn landed_apart(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("landed-apart")
}

/// The commit `landed_apart` names, where there is a note of the ref the workspace follows. A note
/// of another names nothing here; one from before notes named their ref is of the workspace's.
pub fn landed_apart_commit(ws: &Workspace) -> Option<Id> {
  let text = std::fs::read_to_string(landed_apart(ws)).ok()?;
  let mut fields = text.split_whitespace();
  let id = fields.next().and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok())?;
  match (fields.next(), fields.next()) {
    (Some(url), Some(name)) if (url, name) != followed(ws) => None,
    _ => Some(id),
  }
}

/// Note that a push landed `id`, the last of the workspace's commits it carried, on the ref the
/// workspace follows, and that the workspace has not caught up with it (`landed_apart`).
pub(crate) fn note_landed_apart(ws: &Workspace, id: &Id) -> Result<()> {
  let (url, name) = followed(ws);
  crate::write_durable(&landed_apart(ws), format!("{} {url} {name}\n", hex(id)))
}

/// Where the workspace last stood on each ref it has left: its tip as last seen there, and its
/// position (`<id> <seq> <url> <ref>` a line).
const REFS_SEEN: &str = "refs-seen";

/// The refs the workspace has left, each with where it last stood on it.
pub fn refs_seen(ws: &Workspace) -> Vec<(String, String, Id, u64)> {
  let text = std::fs::read_to_string(ws.root.join(META).join(REFS_SEEN)).unwrap_or_default();
  text
    .lines()
    .filter_map(|line| {
      let mut words = line.split(' ');
      let id = words.next().and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok())?;
      let seq = words.next()?.parse().ok()?;
      let (url, name) = (words.next()?.to_string(), words.next()?.to_string());
      words.next().is_none().then_some((url, name, id, seq))
    })
    .collect()
}

/// Of `chain`, commits of the workspace's line oldest first, the newest that is in the history of
/// a ref the workspace followed before, as it last saw that ref, and that it did not commit
/// itself: it, and all below it, came from there and were not made here. For a workspace not yet placed on the ref it follows, which
/// otherwise takes everything since it was made for its own (thirtieth round: pointed at a ref
/// that did not exist yet, a workspace that had made nothing listed another writer's commit,
/// synced from `main`, as pending, and its push carried it to the new ref).
pub fn from_another_ref(store: &mut Store, ws: &Workspace, chain: &[Id]) -> Result<Option<usize>> {
  if chain.is_empty() {
    return Ok(None);
  }
  // What the workspace committed itself is its own wherever it was pushed before.
  let made: std::collections::HashSet<String> =
    ws.operations().into_iter().filter(|(_, what, _)| what == "commit").map(|(_, _, id)| id).collect();
  let place: std::collections::HashMap<Id, usize> =
    chain.iter().enumerate().filter(|(_, id)| !made.contains(&hex(*id))).map(|(at, id)| (*id, at)).collect();
  let current = followed(ws);
  let mut newest: Option<usize> = None;
  for (url, name, tip, _) in refs_seen(ws) {
    if (url.as_str(), name.as_str()) == current {
      continue;
    }
    // Down that ref's history, as far as the store has it, to the first commit of the line: the
    // newest the two share.
    let (mut at, mut walked) = (Some(tip), 0);
    while let Some(id) = at.filter(|_| walked < 100_000) {
      if let Some(found) = place.get(&id) {
        newest = newest.max(Some(*found));
        break;
      }
      at = if store.contains(&id) { Commit::parents_of(store, &id)?.first().copied() } else { None };
      walked += 1;
    }
  }
  Ok(newest)
}

/// The server and the ref the workspace follows, as `landed_apart` names them.
fn followed(ws: &Workspace) -> (&str, &str) {
  (ws.remote.as_deref().unwrap_or("-"), ws.remote_ref.as_deref().unwrap_or("-"))
}

/// The last commit a push landed that the workspace has not caught up with, while it is among
/// the workspace's commits since it last saw the ref.
pub fn landed_unseen(store: &mut Store, ws: &Workspace) -> Result<Option<Id>> {
  let Some(landed) = landed_apart_commit(ws) else { return Ok(None) };
  Ok(pending_of(store, ws.base, ws.pushed, ws.start)?.iter().any(|(id, _)| *id == landed).then_some(landed))
}

/// Where a fetch last found the ref: its tip and its position in the ref's history. It is only
/// something to look at (`origin/<ref>` in `nv git`); what the workspace stands on is `pushed`.
fn fetched_note(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("fetched")
}

pub fn set_fetched(ws: &Workspace, tip: Id, seq: u64) -> Result<()> {
  crate::write_whole(&fetched_note(ws), format!("{} {seq}\n", hex(&tip)))
}

/// The ref's tip as this workspace last saw it: from its last sync or push, or from a fetch
/// since, whichever is further along the ref's history.
pub fn ref_as_seen(ws: &Workspace) -> Option<Id> {
  let fetched = std::fs::read_to_string(fetched_note(ws)).ok().and_then(|text| {
    let mut fields = text.split_whitespace();
    let id = fields.next().and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok())?;
    Some((id, fields.next()?.parse::<u64>().ok()?))
  });
  match fetched {
    Some((id, seq)) if ws.pushed.is_none() || seq > ws.seq => Some(id),
    _ => ws.pushed,
  }
}

/// The commits a push carried that the workspace has not heard about: `(how many, the last)`.
pub fn unheard_push(ws: &Workspace) -> Option<(usize, Id)> {
  let text = std::fs::read_to_string(unheard(ws)).ok()?;
  let mut fields = text.split_whitespace();
  let count = fields.next()?.parse().ok()?;
  let last = fields.next().and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok())?;
  Some((count, last))
}

/// The same, with the position on the ref it was sent after, where the note says it.
pub fn unheard_sent(ws: &Workspace) -> Option<(usize, Id, Option<u64>)> {
  let (count, last) = unheard_push(ws)?;
  let text = std::fs::read_to_string(unheard(ws)).ok()?;
  Some((count, last, text.split_whitespace().nth(2).and_then(|seq| seq.parse().ok())))
}

/// Of the commits a push not heard back from carried, how many, from the first, are the history
/// the workspace stands on (imported from Git, or taken from another repository) that a ref begun
/// by it was given ahead of its own commits. Notes from before it was noted have none.
pub fn unheard_history(ws: &Workspace) -> usize {
  let text = std::fs::read_to_string(unheard(ws)).ok();
  text.and_then(|text| text.split_whitespace().nth(4).and_then(|n| n.parse().ok())).unwrap_or(0)
}

/// Where the names of this workspace's sendings are kept, a line for each: when, the name, the ref
/// and the server it went to.
fn sendings_path(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("sendings")
}

/// Keep the name a push gives its sending, before it is sent and before anything names it: what
/// the workspace asks the server about to know which commits on a ref it landed there, its own to
/// take back (ninety-ninth round: taken from its log, which says neither which ref nor which of a
/// sending's commits another writer had landed already, another writer's commit was taken back).
/// Appended at the end only, as the log is: a fork may have it as the same file.
pub fn note_sending(ws: &Workspace, url: &str, name: &str, sending: &str) -> Result<()> {
  use std::io::{Read, Seek};
  let path = sendings_path(ws);
  still_held(&path)?;
  let mut file = std::fs::File::options().read(true).append(true).create(true).open(path).map_err(|e| e.to_string())?;
  let mut record = format!("{} {sending} {name} {url}\n", now_nanos() / 1_000_000);
  let mut last = [0u8; 1];
  if file.seek(std::io::SeekFrom::End(-1)).is_ok() && file.read_exact(&mut last).is_ok() && last[0] != b'\n' {
    record.insert(0, '\n');
  }
  crate::append_whole(&mut file, record.as_bytes()).map_err(|e| e.to_string())?;
  crate::sync_file(&file).map_err(|e| e.to_string())
}

/// The names of the sendings this workspace made to `name` at `url` since it was forked, and the
/// one a push not heard back from named, whatever became of its line.
pub fn own_sendings(ws: &Workspace, url: &str, name: &str) -> Vec<String> {
  let forked = ws.operations().iter().rev().find(|(_, what, _)| what == "fork").map(|(at, _, _)| *at);
  let text = std::fs::read_to_string(sendings_path(ws)).unwrap_or_default();
  let mut found: Vec<String> = Vec::new();
  for line in text.lines() {
    let mut f = line.splitn(4, ' ');
    let (Some(at), Some(sending), Some(to), Some(at_url)) = (f.next(), f.next(), f.next(), f.next()) else { continue };
    let Ok(at) = at.parse::<u128>() else { continue };
    let named = sending.len() == 32 && sending.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    if named && to == name && at_url == url && forked.is_none_or(|forked| at > forked) && !found.iter().any(|s| s == sending) {
      found.push(sending.to_string());
    }
  }
  if let Some(sending) = unheard_sending(ws).filter(|s| !found.contains(s)) {
    found.push(sending);
  }
  found
}

/// The name the push not heard back from gave its sending, 32 hex digits: what withdraws that
/// sending and no other. Notes from before it was noted have none.
pub fn unheard_sending(ws: &Workspace) -> Option<String> {
  let text = std::fs::read_to_string(unheard(ws)).ok()?;
  text
    .split_whitespace()
    .nth(5)
    .filter(|said| said.len() == 32 && said.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
    .map(str::to_string)
}

/// The workspace's own last commit a push not heard back from carried: the one it sent, unless a
/// merge was sent flattened. Notes from before it was noted have none.
pub fn unheard_own(ws: &Workspace) -> Option<Id> {
  let text = std::fs::read_to_string(unheard(ws)).ok()?;
  text.split_whitespace().nth(3).and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok())
}

/// Refused while a push of this workspace's may have landed unheard.
pub fn not_unheard(ws: &Workspace, what: &str) -> Result<()> {
  match unheard_push(ws) {
    None => Ok(()),
    Some(_) => Err(format!(
      "{what} is refused: the last push from this workspace was not heard back from, and may have landed. `nv push <dir>` sends it again and hears back; `nv sync <dir>` finds it, where it landed as it was sent. Nothing was touched."
    )),
  }
}

/// A sync that was killed while writing left files that are half the ref's and half the
/// workspace's. Recorded as they are, they would be taken for the workspace's own changes.
pub fn interrupted(ws: &Workspace) -> Result<()> {
  adopt_finished(ws)?;
  clone_finished(ws)?;
  interrupted_writing(ws)
}

/// An adoption cut short: nothing is recorded until `nv adopt` again finishes it.
pub fn adopt_finished(ws: &Workspace) -> Result<()> {
  if crate::colocated::adopting(&ws.root).exists() {
    return Err(format!(
      "a `nv adopt` was cut short here: `nv adopt {}` again finishes it (or `nv adopt {0} --undo` takes nv out), and nothing is recorded until then",
      ws.root.display()
    ));
  }
  Ok(())
}

/// A clone cut short before it had the ref's commit: nothing is recorded until a clone or a sync
/// finishes it, and a sync is what does.
fn clone_finished(ws: &Workspace) -> Result<()> {
  if let Some((url, name)) = clone_cut_short(ws) {
    let dir = ws.root.display();
    return Err(format!(
      "a `nv clone {url} {name}` was cut short here before it had the ref's commit: `nv clone {url} {name} {dir}` again, or `nv sync {dir}`, finishes it, and nothing is recorded until then"
    ));
  }
  Ok(())
}

/// A command cut short while it wrote files here.
fn interrupted_writing(ws: &Workspace) -> Result<()> {
  if arriving(ws).exists() {
    return Err(
      "a sync was cut short while it was writing files here: `nv sync <dir>` finishes it, and nothing is recorded until then".to_string(),
    );
  }
  if undoing(ws).exists() {
    return Err(UNDO_CUT_SHORT.to_string());
  }
  if let Some(cut) = cut_short(ws) {
    // Beside Git, once Git has moved, it is not finished but given up, by the next command that
    // records (thirty-first round: `status` said `nv restore` finished it).
    let moved = matches!(crate::colocated::drift(ws), Some(crate::colocated::Drift::GitMoved(_) | crate::colocated::Drift::BothMoved(_)));
    if !cut.aside && crate::colocated::shared(&ws.root) && (moved || cut.began_on.is_some_and(|began| began != ws.base)) {
      return Err(format!(
        "a restore to {} was cut short while it was writing files here, and Git has moved since: the next command that records gives it up, and its files stay as it and Git left them",
        &hex(&cut.target)[..12]
      ));
    }
    return Err(cut_short_said(&cut));
  }
  if let Some(command) = taken_half(ws) {
    let moved = matches!(crate::colocated::drift(ws), Some(crate::colocated::Drift::GitMoved(_) | crate::colocated::Drift::BothMoved(_)));
    if crate::colocated::shared(&ws.root) && (moved || moved_past_taking(ws)) {
      return Err(format!(
        "a `nv {command}` was cut short while it was writing files here, and Git has moved since: the next command that records gives it up, and its files stay as it and Git left them"
      ));
    }
    return Err(format!(
      "a `nv {command}` was cut short while it was writing files here: `nv {command}` again (or any `nv link`, `nv unlink` or `nv links <dir> --update`) finishes it, and nothing is recorded until then"
    ));
  }
  not_moved_half(ws)
}

/// A move of `nv git` (a `reset --hard`, a `switch`) cut short while it wrote files here: until
/// it is finished, neither where the workspace stands nor its files are what either side of it
/// had, and nothing is recorded, published or sent (fifty-seventh round: a push sent the commit
/// the reset had left, and a fork took the half-written files).
pub fn not_moved_half(ws: &Workspace) -> Result<()> {
  if let Some(command) = moved_half(ws) {
    return Err(format!(
      "a `git {command}` was cut short while it was writing files here: the next `nv git` command that changes anything (`nv git {command}` again, say) finishes it, and nothing is recorded until then"
    ));
  }
  if resetting(ws).exists() {
    return Err(RESET_CUT_SHORT.to_string());
  }
  if aborting(ws).exists() {
    return Err(ABORT_CUT_SHORT.to_string());
  }
  Ok(())
}

/// The note `git merge --abort` writes once it has kept what is on disk and before it writes
/// anything: the paths it puts back as HEAD has them, and those it removes. Killed in between, the
/// merge may still be under way with what was staged let go of, and a commit would conclude it
/// with none of the other side's changes (ninety-first round). Nothing is committed or recorded
/// until `merge --abort` again finishes it.
pub fn aborting(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("git-aborting")
}

pub const ABORT_CUT_SHORT: &str = "a `git merge --abort` was cut short while it was putting files back: `nv git merge --abort` again finishes it, and nothing is committed or recorded until then";

/// The note a `git reset` that moves HEAD and leaves the files (`--soft`, `--mixed`) writes before
/// either: what HEAD was and goes to, and what is staged once it is there. Killed between its
/// writes, HEAD and the staging are of two different commits, and the staging read against the
/// wrong one stages what nobody staged or lets go of what was (ninety-first round: a mixed reset
/// kept the staging on the commit it went to, and a soft one dropped what agreed with it). The
/// next `nv git` command that changes anything finishes it from the note; nothing is recorded
/// until then.
pub fn resetting(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("git-resetting")
}

pub const RESET_CUT_SHORT: &str = "a `git reset` was cut short between moving HEAD and what is staged: the next `nv git` command that changes anything finishes it, and nothing is recorded until then";

/// The command of a move cut short, if one was.
pub fn moved_half(ws: &Workspace) -> Option<String> {
  let text = std::fs::read_to_string(moving(ws)).ok()?;
  let command = text.lines().next().and_then(unhex).and_then(|b| String::from_utf8(b).ok());
  Some(command.unwrap_or_else(|| "move".to_string()))
}

/// The note an undo of a catching-up leaves from before it writes the first file until it is
/// done: killed in between, its files are half the state gone back to and half the stop's, and
/// recorded or committed as they are they would take back another writer's work (third pass).
pub fn undoing(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("undoing")
}

/// The note a restore leaves from before it writes the first file until it says where the
/// workspace is: `<state gone to> <commit stood on then, or -> <state gone from> <aside|state>`.
/// Killed in between, the files are half the one and half the other while the workspace still
/// says it is at the state it went from: recorded as they are, they would be a change of that
/// state's that nobody made, and one that undid another writer's push once that state was the
/// ref's commit (`formal/loss`). Nothing is recorded until the restore is finished.
pub fn restoring(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("restoring")
}

/// A restore cut short: what it went to, the commit it was to stand on, what it went from,
/// whether it was `restore pushed` (`aside`) or of a state, and the commit the workspace stood on
/// when it began (`began_on`; a note written before it was kept has none).
pub struct CutShort {
  pub target: Id,
  pub stand_on: Option<Id>,
  pub from: Option<Id>,
  pub aside: bool,
  pub began_on: Option<Option<Id>>,
}

pub fn cut_short(ws: &Workspace) -> Option<CutShort> {
  let text = std::fs::read_to_string(restoring(ws)).ok()?;
  let fields: Vec<&str> = text.split_whitespace().collect();
  let id = |i: usize| fields.get(i).and_then(|f| unhex(f)).and_then(|b| Id::try_from(b).ok());
  let began_on = fields.get(4).map(|_| id(4));
  Some(CutShort { target: id(0)?, stand_on: id(1), from: id(2), aside: fields.get(3) == Some(&"aside"), began_on })
}

/// Give up a restore cut short: its note goes, and what it wrote stays as files on disk, to be
/// recorded as any edit is. Only where finishing it would undo what came since.
fn give_up_restore(ws: &Workspace) -> Result<()> {
  match std::fs::remove_file(restoring(ws)) {
    Ok(()) => crate::sync_dir(&ws.root.join(META)).map_err(|e| format!("{}: {e}", ws.root.join(META).display())),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
    Err(e) => Err(format!("{}: {e}", restoring(ws).display())),
  }
}

pub fn cut_short_said(cut: &CutShort) -> String {
  if cut.aside {
    "a `nv restore <dir> pushed` was cut short while it was writing files here: `nv restore <dir> pushed` finishes it, and nothing is recorded until then".to_string()
  } else {
    format!(
      "a restore to {} was cut short while it was writing files here: `nv restore <dir> {}` finishes it, and nothing is recorded until then",
      &hex(&cut.target)[..12],
      &hex(&cut.target)[..12]
    )
  }
}

pub const UNDO_CUT_SHORT: &str = "an undo of the last catching-up was cut short while it was writing files here: `nv restore <dir> before-sync` (or `nv git rebase --abort`, and beside Git `git rebase --abort`) finishes it, and nothing is recorded or committed until then";

/// The rules of what is left out that are not files of the tree, and so are never reported: the
/// workspace's `.nv/exclude`, and Git's `info/exclude` where Git shares the directory. Their
/// bytes, hashed: a copy of the workspace has the same.
fn rules_outside(ws: &Workspace) -> String {
  let mut hasher = blake3::Hasher::new();
  for file in [
    ws.root.join(META).join("exclude"),
    ws.root.join(".git").join("info").join("exclude"),
    ws.root.join(META).join(crate::colocated::UNTRACKED_BY_GIT),
  ] {
    match std::fs::read(file) {
      Ok(bytes) => hasher.update(&(bytes.len() as u64).to_le_bytes()).update(&bytes),
      Err(_) => hasher.update(b"-"),
    };
  }
  // The user's own file of patterns too, and which file it is (fifty-seventh round: a change to
  // it, or to `core.excludesFile`, was not a reason to look, and a file it had left out was not
  // committed once it was not). With no Git beside the workspace as well: it is held to there
  // all the same (fifty-ninth round).
  {
    match crate::git::global_excludes(&ws.root) {
      Some(file) => {
        let name = file.as_os_str().as_bytes();
        hasher.update(&(name.len() as u64).to_le_bytes()).update(name);
        match std::fs::read(&file) {
          Ok(bytes) => hasher.update(&(bytes.len() as u64).to_le_bytes()).update(&bytes),
          Err(_) => hasher.update(b"-"),
        };
      }
      None => {
        hasher.update(b"no file of the user's");
      }
    }
  }
  hasher.finalize().to_hex().to_string()
}

fn rules_seen(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("exclude.seen")
}

fn note_rules(ws: &Workspace, rules: Option<String>) {
  if let Some(rules) = rules.filter(|rules| std::fs::read_to_string(rules_seen(ws)).map_or(true, |seen| seen.trim() != rules)) {
    let _ = crate::write_whole(&rules_seen(ws), rules);
  }
}

/// Whether those rules changed since they were last noted, as far as anything says. A workspace
/// says when it is made that nothing was recorded in it yet (`rules_unnoted`), and the first
/// snapshot notes the rules as it finds them: until then nothing was kept out that a report was
/// spent on. Where nothing says anything at all (a workspace made before they were noted, which
/// may have had a rule since taken away), what that rule kept out is nobody's to report: it is a
/// reason to look at everything, once, and the look notes them.
fn rules_outside_changed(ws: &Workspace) -> bool {
  std::fs::read_to_string(rules_seen(ws)).map_or(true, |seen| !seen.trim().is_empty() && seen.trim() != rules_outside(ws))
}

/// The note that the state may hold what the rules leave out and Git does not track, beside the
/// rules not having changed: the state was moved by a restore. The next snapshot looks, and takes
/// the note away (`left_out_untracked`).
fn rules_doubt(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("rules-doubt")
}

fn doubt_rules(ws: &Workspace) {
  if crate::colocated::shared(&ws.root) {
    let _ = crate::write_whole(&rules_doubt(ws), String::new());
  }
}

/// Whether the state may hold files the rules leave out that Git does not track: the rules outside
/// the tree changed, a `.gitignore` is among what was found, or a restore moved the state. Only
/// then is each path recorded since the last commit held to the rules, which a look at what was
/// reported, or at every tracked file, does not do otherwise.
pub fn rules_may_have_moved(ws: &Workspace, found: &[Difference]) -> bool {
  rules_outside_changed(ws)
    || rules_doubt(ws).exists()
    || found.iter().any(|(path, _, _)| path.rsplit(|&b| b == b'/').next() == Some(b".gitignore".as_slice()))
}

/// Say, of a workspace just made, that no snapshot was taken in it yet.
fn rules_unnoted(ws: &Workspace) {
  let _ = crate::write_whole(&rules_seen(ws), String::new());
}

pub fn snapshot(store: &mut Store, ws: &mut Workspace, author: &str, look: Look) -> Result<Option<Id>> {
  if look != Look::Everywhere {
    ws.note(&ws.reported_made_files())?;
  }
  snapshot_looking(store, ws, author, look).map(|(id, _)| id)
}

/// `snapshot`, made by the arrival of a sync: what is on disk before the ref's files are written.
/// That is how a clone cut short is finished, and so is not refused for one.
pub(crate) fn snapshot_arriving(store: &mut Store, ws: &mut Workspace, author: &str, look: Look) -> Result<Option<Id>> {
  snapshot_on(store, ws, author, look, true).map(|(id, _)| id)
}

/// `snapshot`, saying also what its look found: which files may not be read, among others.
fn snapshot_looking(store: &mut Store, ws: &mut Workspace, author: &str, look: Look) -> Result<(Option<Id>, Looked)> {
  snapshot_on(store, ws, author, look, false)
}

/// A path a look found as a file (or link) with something found below it, set too: the look
/// crossed a change of the files.
fn crossed(found: &[Difference]) -> Option<(Vec<u8>, Vec<u8>)> {
  let set: std::collections::HashSet<&[u8]> =
    found.iter().filter(|(_, new, _)| new.is_some()).map(|(path, _, _)| path.as_slice()).collect();
  for path in &set {
    let mut at = path.len();
    while let Some(slash) = path[..at].iter().rposition(|&b| b == b'/') {
      if set.contains(&path[..slash]) {
        return Some((path[..slash].to_vec(), path.to_vec()));
      }
      at = slash;
    }
  }
  None
}

fn snapshot_on(store: &mut Store, ws: &mut Workspace, author: &str, look: Look, arriving: bool) -> Result<(Option<Id>, Looked)> {
  adopt_finished(ws)?;
  forget_modes(&ws.root);
  lost_to_a_crash(store, ws)?;
  given_up_once_git_moved(store, ws)?;
  if !arriving {
    clone_finished(ws)?;
  }
  interrupted_writing(ws)?;
  // A checkout killed after it had made this a workspace and before it took its note away left
  // the note: it is of something done, and goes with the first thing recorded here.
  let _ = std::fs::remove_file(ws.root.join(META).join(CHECKING_OUT));
  // The rules outside the tree as this look finds them, noted once what it found is recorded, when
  // it looked at every file (or there is nothing noted yet).
  let unnoted = std::fs::read_to_string(rules_seen(ws)).is_ok_and(|seen| seen.trim().is_empty());
  let rules = (look == Look::Everywhere || unnoted || rules_outside_changed(ws)).then(|| rules_outside(ws));
  // What was reported up to here is what this look takes in; what is reported after it stays.
  let seen = reported_so_far(ws)?;
  // A write reported to a file Git does not track any more is left out of the look, as Git
  // leaves it out: it is kept aside first, or it would be in no state (fifty-third round).
  // A look at every file looks at those too: a write nobody named (a shell command, one made while
  // the watcher was down) is found by it or by nothing (fifty-fourth round).
  if !arriving {
    let mut asked = ws.recorded();
    if look == Look::Everywhere {
      asked.extend(crate::colocated::untracked_by_git(&ws.root));
    }
    crate::colocated::keep_reported_untracked(store, ws, &asked)?;
  }
  // A look is not one moment: a directory made a file and back while it walked can be found as
  // both, a file and files below it, which no tree holds. Looked at again, a few times; then
  // refused, recording nothing (fifty-first round: a build's churn failed the snapshot with "a
  // commit sets `b` and something below it").
  let mut tries = 0;
  let (began, mut found, looked) = loop {
    let began = now_nanos();
    let (found, looked) = status(ws, look)?;
    tries += 1;
    match crossed(&found) {
      None => break (began, found, looked),
      Some(_) if tries < 5 => continue,
      Some((file, below)) => {
        return Err(format!(
          "files changed while they were looked at: `{}` was a file and `{}` was below it. Nothing was recorded; look again once they stand still.",
          String::from_utf8_lossy(&file),
          String::from_utf8_lossy(&below)
        ));
      }
    }
  };
  found.extend(tracked_though_left_out(store, ws, &found)?);
  found.extend(staged_though_left_out(store, ws, &found)?);
  found.extend(read_again_under_new_attributes(store, ws, &found)?);
  // Only where the rules may have changed since what was recorded: a look at everything, rules
  // outside the tree that changed, or a `.gitignore` among what was found. A file the rules left
  // out when it was written was never recorded.
  let rules_moved = unnoted || rules_may_have_moved(ws, &found);
  let untracked = if rules_moved { left_out_untracked(store, ws)? } else { Vec::new() };
  if !untracked.is_empty() {
    found.retain(|(path, _, _)| !untracked.iter().any(|(gone, _)| gone == path));
    found.extend(untracked.into_iter().map(|(path, entry)| (path, None, Some(entry))));
  }
  crate::limits::pause_at("snapshot-looked");
  // What was reported is forgotten only once it is recorded: a kill before that leaves the
  // report, and the paths are looked at again.
  if found.is_empty() {
    keep_what_is_noted_ahead(ws)?;
    forget_reported(ws, seen)?;
    note_rules(ws, rules);
    if rules_moved {
      let _ = std::fs::remove_file(rules_doubt(ws));
    }
    return Ok((None, looked));
  }
  // A file whose name no tree may have is refused before anything is recorded: recorded, it
  // would be a commit nothing reads again, and every command after it would stop there.
  let unnameable: Vec<String> =
    found.iter().filter_map(|(path, new, _)| crate::manifest::unrecordable(path, new.as_ref().map(|(mode, _)| *mode))).take(4).collect();
  if !unnameable.is_empty() {
    return Err(format!(
      "{}\nNothing was recorded. Rename or remove it, or leave it out with a line in `.gitignore` (or in `.nv/exclude`, which is this workspace's alone).",
      unnameable.join("\n")
    ));
  }
  let in_flux: std::collections::HashSet<&[u8]> = looked.in_flux.iter().map(Vec::as_slice).collect();
  let mut index = ws.load_index();
  let mut changes: Vec<Change> = Vec::with_capacity(found.len());
  let mut eols = Eols::of_workspace(&ws.root, &ws.store);
  let mut as_written: Vec<u8> = Vec::new();
  for (path, new, old) in found {
    let entry = match new {
      Some((mode, bytes)) => {
        let id = store.put(Kind::Blob, &bytes, old.map(|o| o.id)).map_err(|e| format!("{}: {e}", String::from_utf8_lossy(&path)))?;
        let entry = Entry { mode, id };
        if let Some(raw) = written_otherwise(store, ws, &mut eols, &path, entry, &bytes)? {
          let raw_id = store.put(Kind::Blob, &raw, Some(id))?;
          as_written.extend(id.iter().chain(raw_id.iter()).chain(path.iter()).chain([&0u8]));
        }
        Some(entry)
      }
      None => None,
    };
    match entry {
      Some(e) => index.insert(path.clone(), noted_unless_in_flux(indexed_after(&ws.root.join(to_path(&path)), e, began), &in_flux, &path)),
      None => index.remove(&path),
    }
    changes.push((path, entry));
  }
  let carried = carried_ahead(ws);
  let entries = carried.clone() + &index_ahead_entries(&changes);
  // In one order, however they were found and reported: the same changes are one commit.
  let changes = crate::manifest::in_order(changes);
  let id = Commit { parents: ws.head.into_iter().collect(), rest: rest_of(author, "snapshot"), changes }.store(store)?;
  store.flush()?;
  // Named only once the bytes it names are in the store.
  if !as_written.is_empty() {
    still_held(&as_written_note(ws))?;
    std::fs::File::options()
      .append(true)
      .create(true)
      .open(as_written_note(ws))
      .and_then(|mut file| crate::append_whole(&mut file, &as_written))
      .map_err(|e| e.to_string())?;
  }
  ws.log("snapshot", &id)?;
  crate::limits::pause_at("snapshot-logged");
  // The files do not move with the head: killed between the head and the index, the index would
  // not know of a file the head has, and its going would never be seen (twenty-fourth round). What
  // the index is to say is noted first, as a commit notes it (`load_index`).
  let ahead = ws.root.join(META).join(INDEX_AHEAD);
  crate::write_whole(&ahead, format!("{}{entries}", ahead_head(ws, &id, &carried)))?;
  crate::limits::die_at("snapshot-ahead-noted");
  ws.head = Some(id);
  ws.save()?;
  crate::limits::die_at("snapshot-head-saved");
  index.save()?;
  let _ = std::fs::remove_file(&ahead);
  forget_reported(ws, seen)?;
  note_rules(ws, rules);
  if rules_moved {
    let _ = std::fs::remove_file(rules_doubt(ws));
  }
  Ok((Some(id), looked))
}

/// Files the last published commit has, that a snapshot since recorded as gone, and that are on
/// disk again where the rules leave them out: to Git they are tracked all along (its index has
/// them), and the rules do not apply to them. A look leaves them out as ignored and unknown to the
/// index; here they are taken in as written again (a reviewer of the twenty-eighth round: a file
/// `git add -f` had tracked, removed and written again, was in no state, and a restore did not
/// give it back). Only what changed since the commit is looked at.
pub fn tracked_though_left_out(store: &mut Store, ws: &Workspace, found: &[Difference]) -> Result<Vec<Difference>> {
  if ws.head == ws.base {
    return Ok(Vec::new());
  }
  let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to) = (root(store, ws.base)?, root(store, ws.head)?);
  let mut back = Vec::new();
  for (path, entry) in crate::manifest::diff(store, from, to)? {
    if entry.is_some() || found.iter().any(|(found, _, _)| *found == path) || link_on_the_way(&ws.root, &path).is_some() {
      continue;
    }
    let full = ws.root.join(to_path(&path));
    let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
    if meta.is_dir() || !crate::ignore::is_ignored(&ws.root, &path) {
      continue;
    }
    if let Ok(content) = read_content(&full, &meta) {
      back.push((path, Some(content), None));
    }
  }
  Ok(back)
}

/// Where the attributes changed (a `.gitattributes` among what was found, or the rules outside the
/// tree), the files recorded since the last commit and not staged, read again: to Git they were
/// never added, and what a commit stores of them is what the attributes say now (forty-third
/// round: a file with CRLF recorded before `* text=auto` was published with CRLF). Only what
/// changed since the commit is read.
fn read_again_under_new_attributes(store: &mut Store, ws: &Workspace, found: &[Difference]) -> Result<Vec<Difference>> {
  let attributes = |path: &[u8]| path.rsplit(|&b| b == b'/').next() == Some(b".gitattributes".as_slice());
  if ws.head == ws.base || !(found.iter().any(|(path, _, _)| attributes(path)) || rules_outside_changed(ws)) {
    return Ok(Vec::new());
  }
  let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to) = (root(store, ws.base)?, root(store, ws.head)?);
  let staged = staged_apart(store, ws)?;
  let mut eols = Eols::of_workspace(&ws.root, &ws.store);
  let mut again = Vec::new();
  for (path, entry) in crate::manifest::diff(store, from, to)? {
    let Some(entry) = entry.filter(|e| !e.is_dir() && e.mode & 0o170000 == 0o100000) else { continue };
    if attributes(&path)
      || staged.contains(&path)
      || found.iter().any(|(found, _, _)| *found == path)
      || link_on_the_way(&ws.root, &path).is_some()
    {
      continue;
    }
    let full = ws.root.join(to_path(&path));
    let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
    if !meta.is_file() {
      continue;
    }
    let Ok((mode, bytes)) = read_content(&full, &meta) else { continue };
    // As the attributes say it is stored now, against what Git's index has of it: what the last
    // commit has, not what a snapshot recorded. Where that is what was recorded, nothing changed.
    let committed = match from {
      Some(root) => crate::manifest::lookup(store, root, &path)?.map(|e| e.id),
      None => None,
    };
    let bytes = eols.to_store_at(&path, &bytes, committed).unwrap_or(bytes);
    if !crate::manifest::same_mode(mode, entry.mode) || object_id(Kind::Blob, &bytes) != entry.id {
      again.push((path, Some((mode, bytes)), Some(entry)));
    }
  }
  Ok(again)
}

/// With no Git beside it, files `nv git add` staged that the rules leave out, and that the state
/// does not have as they are: to Git they are tracked, as its index has them, and a commit takes
/// them. A look leaves them out as ignored and unknown to the index; here they are taken in
/// (forty-third round: `nv commit` dropped a staged file once `.gitignore` covered it, and a
/// move staged to a name the rules leave out took the file off the branch). Only what is staged
/// is looked at.
fn staged_though_left_out(store: &mut Store, ws: &Workspace, found: &[Difference]) -> Result<Vec<Difference>> {
  if crate::colocated::shared(&ws.root) {
    return Ok(Vec::new());
  }
  let staged = staged_apart(store, ws)?;
  if staged.is_empty() {
    return Ok(Vec::new());
  }
  let head = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  let mut back = Vec::new();
  for (path, entry) in staged_entries(&ws.root, &staged) {
    if entry.is_none() || found.iter().any(|(found, _, _)| *found == path) || link_on_the_way(&ws.root, &path).is_some() {
      continue;
    }
    if !in_view(&ws.prefixes, &path, false) || !crate::ignore::is_ignored(&ws.root, &path) {
      continue;
    }
    let full = ws.root.join(to_path(&path));
    let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
    if meta.is_dir() {
      continue;
    }
    let had = match head {
      Some(root) => crate::manifest::lookup(store, root, &path)?,
      None => None,
    };
    if let Ok(content) = read_content(&full, &meta)
      && had.is_none_or(|had| had.mode != content.0 || had.id != crate::store::object_id(Kind::Blob, &content.1))
    {
      back.push((path, Some(content), had));
    }
  }
  Ok(back)
}

/// Beside Git, the paths a snapshot added that were never committed, that the rules leave out
/// now, and that Git's index does not have: files Git does not track, which no commit made there
/// will take. They are not waiting to be published, and the state lets go of them, leaving the
/// files where they are (twenty-eighth round: `nv status` said `nv commit` published one, and
/// `nv commit` said there was nothing to commit). Each with what the state has for it.
/// With no Git beside it, the same holds of what `nv git add` staged, which is its index
/// (forty-third round: a `.env` a snapshot recorded, then put in `.gitignore`, was published by
/// `nv commit`, though `nv git status` never listed it).
pub fn left_out_untracked(store: &mut Store, ws: &Workspace) -> Result<Vec<(Vec<u8>, Entry)>> {
  if ws.head == ws.base {
    return Ok(Vec::new());
  }
  let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to) = (root(store, ws.base)?, root(store, ws.head)?);
  let mut added = Vec::new();
  for (path, entry) in crate::manifest::diff(store, from, to)? {
    let Some(entry) = entry.filter(|e| !e.is_dir()) else { continue };
    if let Some(from) = from
      && crate::manifest::lookup(store, from, &path)?.is_some()
    {
      continue;
    }
    if link_on_the_way(&ws.root, &path).is_none() {
      added.push((path, entry));
    }
  }
  let paths: Vec<Vec<u8>> = added.iter().map(|(path, _)| path.clone()).collect();
  let ignored = crate::ignore::are_ignored(&ws.root, &paths);
  let mut doubted: Vec<(Vec<u8>, Entry)> = added.into_iter().zip(ignored).filter(|(_, ignored)| *ignored).map(|(added, _)| added).collect();
  if doubted.is_empty() {
    return Ok(doubted);
  }
  let paths: Vec<Vec<u8>> = doubted.iter().map(|(path, _)| path.clone()).collect();
  let tracked = if crate::colocated::shared(&ws.root) {
    crate::colocated::in_gits_index(&ws.root, &paths)?
  } else {
    staged_apart(store, ws)?.into_iter().collect()
  };
  doubted.retain(|(path, _)| !tracked.contains(path));
  Ok(doubted)
}

/// Whether `file` is the one at `path` now.
fn same_file(file: &std::fs::File, path: &Path) -> bool {
  use std::os::unix::fs::MetadataExt;
  match (file.metadata(), std::fs::metadata(path)) {
    (Ok(open), Ok(named)) => open.dev() == named.dev() && open.ino() == named.ino(),
    _ => false,
  }
}

/// How many bytes of reports there are now: a look that starts after this takes all of them in.
fn reported_so_far(ws: &Workspace) -> Result<u64> {
  let journal = ws.root.join(META).join("journal");
  let Ok(file) = std::fs::File::open(&journal) else { return Ok(0) };
  crate::limits::lock(&file, "the reports of writes")?;
  Ok(file.metadata().map(|meta| meta.len()).unwrap_or(0))
}

/// Forget the first `seen` bytes of reports, which a snapshot has taken in. What was reported
/// since is kept, in a file put in place whole: forgetting all of them lost a write a hook
/// reported while another command's snapshot was looking, and the hook found nothing left to
/// record when its turn came (sixteenth round).
fn forget_reported(ws: &Workspace, seen: u64) -> Result<()> {
  let journal = ws.root.join(META).join("journal");
  let Ok(file) = std::fs::File::open(&journal) else { return Ok(()) };
  crate::limits::lock(&file, "the reports of writes")?;
  let bytes = std::fs::read(&journal).map_err(|e| e.to_string())?;
  match bytes.get(seen as usize..).filter(|rest| !rest.is_empty()) {
    None => std::fs::remove_file(&journal)
      .or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
      .map_err(|e| e.to_string()),
    Some(rest) => crate::write_whole(&journal, rest),
  }
}

/// What is on disk, recorded as a state of its own on where the workspace is, and named in its
/// log: the workspace does not move there, and its index is left as it is. For files a command is
/// about to write over without taking them for the writer's: a sync finished after the machine
/// went down, whose files may be names without their bytes. `None` when nothing differs.
pub fn record_aside(store: &mut Store, ws: &Workspace, author: &str, what: &str) -> Result<Option<Id>> {
  let (found, _) = status(ws, Look::Everywhere)?;
  let mut changes: Vec<Change> = Vec::with_capacity(found.len());
  for (path, new, old) in found {
    // A name no tree may have stays where it is, unrecorded: nothing writes over it either.
    if crate::manifest::unrecordable(&path, new.as_ref().map(|(mode, _)| *mode)).is_some() {
      continue;
    }
    let entry = match new {
      Some((mode, bytes)) => Some(Entry { mode, id: store.put(Kind::Blob, &bytes, old.map(|o| o.id))? }),
      None => None,
    };
    changes.push((path, entry));
  }
  if changes.is_empty() {
    return Ok(None);
  }
  let id = Commit { parents: ws.head.into_iter().collect(), rest: rest_of(author, what), changes }.store(store)?;
  store.durable()?;
  ws.log("snapshot", &id)?;
  ws.sync_log()?;
  Ok(Some(id))
}

/// Where a workspace notes the bytes its files were recorded from, for those that the
/// line-ending rules would not write back as they were: for each, the entry's id, the id of the
/// bytes as they were on disk, and the path.
fn as_written_note(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("as-written")
}

/// The file at `path`, recorded as `entry` (`stored`, its bytes as stored), as it is on disk,
/// where that is not what the rules of line endings would write of `entry`: a file of LF lines
/// under `eol=crlf`, or of mixed ones. Going back to it then writes what was there, not what the
/// rules make of it (mizchi/newvcs#25). Only a file under such a rule is read again.
fn written_otherwise(
  store: &mut Store,
  ws: &Workspace,
  eols: &mut Eols,
  path: &[u8],
  entry: Entry,
  stored: &[u8],
) -> Result<Option<Vec<u8>>> {
  if eols.none() || (entry.mode != 0o100644 && entry.mode != 0o100755) {
    return Ok(None);
  }
  let how = eols.how(path);
  if !matches!(how, crate::eol::How::Text { .. }) {
    return Ok(None);
  }
  let Some(raw) = read_regular(&ws.root.join(to_path(path))) else { return Ok(None) };
  // Not the bytes this entry was made of: the file changed since, and is the next look's.
  if crate::eol::to_store(how, &raw).as_deref().unwrap_or(&raw) != stored {
    return Ok(None);
  }
  let written = converted(store, eols, path, entry)?;
  Ok((written.as_deref().map_or(stored, |w| w.as_slice()) != raw.as_slice()).then_some(raw))
}

/// What `as_written_note` holds: for a path and the entry recorded there, the bytes it was
/// recorded from. The latest note of a pair stands; one of no bytes (all zeros) says the file was
/// found since as something else, and is written as the rules say.
fn as_written(ws: &Workspace) -> std::collections::HashMap<(Vec<u8>, Id), Id> {
  let bytes = std::fs::read(as_written_note(ws)).unwrap_or_default();
  let mut out = std::collections::HashMap::new();
  let mut rest = bytes.as_slice();
  while rest.len() > 64 {
    let Some(end) = rest[64..].iter().position(|&b| b == 0) else { break };
    let (id, raw) = (Id::try_from(&rest[..32]).ok(), Id::try_from(&rest[32..64]).ok());
    if let (Some(id), Some(raw)) = (id, raw) {
      let key = (rest[64..64 + end].to_vec(), id);
      if raw == [0; 32] {
        out.remove(&key);
      } else {
        out.insert(key, raw);
      }
    }
    rest = &rest[64 + end + 1..];
  }
  out
}

/// Files found to hold, on disk, other bytes than a note says they were recorded from, for the
/// same stored content (Git wrote one again as it writes it): the note is of another moment, and
/// is taken back (seventeenth round, A7: a restore wrote the CRLF of an earlier recording over
/// the LF the state was marked with). Only a file with a note is read again.
fn outlived_notes<'a>(ws: &Workspace, found: impl IntoIterator<Item = (&'a [u8], Id)>) {
  let note = as_written_note(ws);
  if !note.exists() {
    return;
  }
  let noted = as_written(ws);
  let mut back: Vec<u8> = Vec::new();
  for (path, id) in found {
    let Some(raw) = noted.get(&(path.to_vec(), id)) else { continue };
    let now = read_regular(&ws.root.join(to_path(path)));
    if now.is_none_or(|bytes| object_id(Kind::Blob, &bytes) != *raw) {
      back.extend(id.iter().chain([0u8; 32].iter()).chain(path.iter()).chain([&0u8]));
    }
  }
  if !back.is_empty() {
    let _ = std::fs::File::options().append(true).open(&note).and_then(|mut file| crate::append_whole(&mut file, &back));
  }
}

/// Publish: one commit on the last published one, holding everything the
/// snapshots since then changed. Takes a snapshot first if the disk has
/// moved on. `None` when there is nothing to publish.
pub fn commit(store: &mut Store, ws: &mut Workspace, author: &str, message: &str, look: Look) -> Result<Option<Id>> {
  commit_made(store, ws, author, rest_of(author, message), look, false)
}

/// `commit`, with the author, committer and message as the bytes a Git commit carries them in:
/// `nv commit`, whose commit holds everything recorded, what `nv git add` set apart included.
/// That staging is spent with the commit, in the step that makes it the workspace's: killed
/// after, a staging left against the commit before was committed by the next `nv git commit`
/// (eighty-sixth round: a directory staged and then made a file went back into history).
pub fn commit_saying(store: &mut Store, ws: &mut Workspace, author: &str, rest: Vec<u8>, look: Look) -> Result<Option<Id>> {
  commit_made(store, ws, author, rest, look, true)
}

fn commit_made(store: &mut Store, ws: &mut Workspace, author: &str, rest: Vec<u8>, look: Look, spends: bool) -> Result<Option<Id>> {
  snapshot(store, ws, author, look)?;
  if ws.head == ws.base {
    return Ok(None);
  }
  refuse_sync_markers(store, ws)?;
  let from = match ws.base {
    Some(base) => root_of(store, &base)?,
    None => None,
  };
  let to = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  // A directory a snapshot put there whole, and that still is that directory, is published as one change.
  let whole = whole_since(store, ws.head, ws.base)?;
  let changes = crate::manifest::diff_keeping(store, from, to, &whole)?;
  if changes.is_empty() {
    // The snapshots undid each other.
    ws.head = ws.base;
    ws.save()?;
    return Ok(None);
  }
  refuse_filtered(ws, &changes)?;
  refuse_folded_twins(store, from, to, &changes)?;
  let (rest, settling_left) = with_settled(store, ws, rest, &changes)?;
  let id = Commit { parents: ws.base.into_iter().collect(), rest, changes }.store(store)?;
  root_of(store, &id)?;
  ws.log_commits(store, &[id])?;
  crate::limits::die_at("commit-logged");
  if spends {
    spend_staging(ws)?;
  }
  (ws.base, ws.head) = (Some(id), Some(id));
  ws.save()?;
  if let Some(left) = settling_left {
    set_settling(ws, &left)?;
  }
  Ok(Some(id))
}

/// The last commit the workspace stood on, noted as its file is written: a commit the log names
/// that the workspace stood on and moved away from after (`nv git reset`, `nv git switch`) is not
/// a commit killed before the workspace moved onto it (eighty-seventh round: it was finished, and
/// HEAD was the commit again, unsaid, and the next push published what was reset away).
const COMMIT_DONE: &str = "commit-done";

/// Names a file system that does not tell case or composed characters apart takes for one are
/// not committed side by side: the server refuses a commit that has both, and such a tree cannot
/// be checked out on macOS or Windows (twenty-third round: committed, the commit was refused by
/// every push until it was undone by hand). Only the directories a change gives a new name are
/// looked in: a commit that changes files already there looks in none.
fn refuse_folded_twins(store: &mut Store, from: Option<Id>, to: Option<Id>, changes: &[Change]) -> Result<()> {
  // A name that is not UTF-8 is recorded, so that going back gives it back, and is not committed:
  // the server refuses a commit that has one (fifty-sixth round: committed, every push after it
  // was refused until the commit was made again by hand).
  if let Some((path, _)) = changes.iter().find(|(path, entry)| entry.is_some() && std::str::from_utf8(path).is_err()) {
    return Err(not_utf8_refusal(path, "commit"));
  }
  let mut dirs: std::collections::BTreeSet<Vec<u8>> = std::collections::BTreeSet::new();
  for (path, entry) in changes {
    if entry.is_none() {
      continue;
    }
    // The directory a new name is in, and each above it the name is new to as well.
    let mut at = path.as_slice();
    loop {
      let there = match from {
        Some(root) => crate::manifest::lookup(store, root, at)?.is_some(),
        None => false,
      };
      if there {
        break;
      }
      let parent = at.iter().rposition(|&b| b == b'/').map_or(&at[..0], |slash| &at[..slash]);
      dirs.insert(parent.to_vec());
      if parent.is_empty() {
        break;
      }
      at = parent;
    }
  }
  for dir in dirs {
    if let Some((a, b)) = crate::manifest::dir_twins(store, to, &dir)? {
      return Err(folded_refusal(&a, &b, "commit"));
    }
  }
  // A directory set whole is looked in all the way down, wherever it stands: its names are
  // committed as much as a file's (a review of the pull request: a link to a directory with
  // `Case` and `case` in it was committed, and every push of it refused).
  for (path, entry) in changes {
    if let Some(entry) = entry.filter(|e| e.is_dir()) {
      refuse_folded_in_set(store, path, entry.id, "commit")?;
    }
  }
  Ok(())
}

fn not_utf8_refusal(path: &[u8], what: &str) -> String {
  format!(
    "{} is a name that is not UTF-8: the server refuses a commit that has it. The file is left on disk as it is; rename it, then {what}. Nothing was committed.",
    String::from_utf8_lossy(&crate::gitcli::quoted(path, false))
  )
}

fn folded_refusal(a: &[u8], b: &[u8], what: &str) -> String {
  format!(
    "`{}` and `{}` are names a file system that does not tell case or composed characters apart (macOS, Windows) takes for one: a commit that has both cannot be checked out there, and the server refuses it. Rename or remove one of them, then {what}. Nothing was committed.",
    String::from_utf8_lossy(a),
    String::from_utf8_lossy(b)
  )
}

/// No two names below a directory set whole at `path` that a file system which does not tell
/// case or composed characters apart takes for one. A tree is looked over once: that it has no
/// such names is noted beside the store's copy of it, as a checkout notes it.
pub fn refuse_folded_in_set(store: &mut Store, path: &[u8], id: Id, what: &str) -> Result<()> {
  let noted = store.dir.join("trees").join(format!("{}.names-checked", hex(&id)));
  if noted.exists() {
    return Ok(());
  }
  if let Some((a, b)) = crate::manifest::folded_twins(store, id, path)? {
    return Err(folded_refusal(&a, &b, what));
  }
  if let Some(name) = crate::manifest::not_utf8_within(store, id, path)? {
    return Err(not_utf8_refusal(&name, what));
  }
  if std::fs::create_dir_all(store.dir.join("trees")).is_ok() {
    let _ = std::fs::write(&noted, b"");
  }
  Ok(())
}

/// Refuse a command of nv's that makes a commit itself where Git's configuration has Git make one
/// otherwise (`commit.gpgSign`, `i18n.commitEncoding`), as `git commit` is refused there, before
/// anything is recorded (mizchi/newvcs#94: `nv commit` made unsigned the commit `nv git commit`
/// refused, and `nv push` published it). Beside Git, a commit `nv commit` or a checkpoint makes is
/// made by Git, which signs it if it signs: `by_git` says the command's commit is made so there.
pub fn refuse_unspoken_commit(dir: &Path, what: &str, by_git: bool) -> Result<()> {
  let Some(root) = top_of(dir) else { return Ok(()) };
  if by_git && crate::colocated::shared(&root) {
    return Ok(());
  }
  match crate::gitcli::commit_not_spoken(&root) {
    Some(why) => Err(format!("{what} makes a commit of nv's own, and is refused: {why}. Nothing was changed")),
    None => Ok(()),
  }
}

/// Who a commit made here is by, and when, as Git would say it: the
/// environment first, then the workspace's own `user.name` and `user.email`,
/// then the user's Git configuration; the time now, in the zone this
/// machine is in, unless the environment gives one.
pub fn signature(ws: &Workspace, role: &str) -> Result<String> {
  let config = std::fs::read_to_string(ws.root.join(".nv").join("git-config")).unwrap_or_default();
  let own =
    |key: &str| config.lines().rev().find_map(|line| line.strip_prefix(key).and_then(|rest| rest.strip_prefix('='))).map(str::to_string);
  let from_env = |key: &str| crate::git::ident_env(role, key);
  // `author.<key>` and `committer.<key>` say over `user.<key>`, as in Git.
  let set = |key: &str| {
    crate::git::config_value(&ws.root, &role.to_ascii_lowercase(), key)
      .or_else(|| crate::git::configured(&ws.root, "user", key, || own(&format!("user.{key}"))))
  };
  let name = from_env("NAME").or_else(|| set("name"));
  let email = from_env("EMAIL").or_else(|| set("email"));
  // A commit is published under somebody's name. Git refuses to make one up, and so does this.
  let (Some(name), Some(email)) = (name, email) else {
    return Err(format!(
      "nobody to sign the commit as: set `user.name` and `user.email` in your Git configuration, or for this workspace with `nv git config user.name <name>` and `nv git config user.email <address>`, or in GIT_{role}_NAME and GIT_{role}_EMAIL"
    ));
  };
  // Cleaned as Git cleans them, so that no header is made that a server refuses (third pass).
  let (name, email) = (crate::git::ident_part(&name), crate::git::ident_part(&email));
  if name.is_empty() {
    return Err(format!("the name to sign the commit as is empty, once what Git takes out of a name is taken out (for <{email}>)"));
  }
  let when = match from_env("DATE").filter(|date| !date.is_empty()) {
    Some(date) => crate::git::stamp(&date).taken().ok_or_else(|| {
      format!("GIT_{role}_DATE={date} is not a date nv reads: seconds and a zone (`1700000000 +0900`), or ISO 8601, as Git takes them")
    })?,
    None => {
      let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
      format!("{now} {}", crate::git::local_zone(now))
    }
  };
  Ok(format!("{name} <{email}> {when}"))
}

/// Publish a state recorded since the last commit, though the files have moved on: one commit on
/// the last, of what that state changed. What was recorded after it stays recorded, on top of the
/// new commit, as changes not committed. `None` when the state is the last commit's files.
///
/// For a writer that does not commit: what its conditions passed on is committed as it was, while
/// it goes on writing. Not beside Git, where a commit is made by Git, from the files.
/// Whether a state is one this workspace recorded since its last commit: on the way back from
/// where it is now.
pub fn recorded_since_commit(store: &mut Store, ws: &Workspace, state: &Id) -> Result<bool> {
  let mut at = ws.head;
  while let Some(id) = at.filter(|id| Some(*id) != ws.base) {
    if id == *state {
      return Ok(true);
    }
    at = Commit::parents_of(store, &id)?.first().copied();
  }
  Ok(false)
}

pub fn commit_state(store: &mut Store, ws: &mut Workspace, state: Id, rest: Vec<u8>, author: &str) -> Result<Option<Id>> {
  commit_state_with(store, ws, state, rest, author, None, Completion::default())
}

/// The same, where the settling of what a sync left out of a commit completes it: under a message
/// of its own (`reword`: the message, and who commits it now), as `git commit` at a rebase that
/// stopped gives the commit it stopped at.
/// How a commit completes the one a sync held files out of.
#[derive(Clone, Copy, Default)]
struct Completion {
  /// Whatever else the state changed goes into the commit completed too, as what was added with
  /// the settled files does at Git's rebase stopped there.
  with_others: bool,
  /// The files held out were settled to what the commit below has: the commit is completed (and
  /// given the message, if one was) with nothing more in it.
  as_below: bool,
}

fn commit_state_with(
  store: &mut Store,
  ws: &mut Workspace,
  state: Id,
  rest: Vec<u8>,
  author: &str,
  reword: Option<(&str, &str)>,
  Completion { with_others, as_below }: Completion,
) -> Result<Option<Id>> {
  if crate::colocated::shared(&ws.root) {
    return Err("committing a state the files have moved on from is not done beside Git, where Git commits the files".to_string());
  }
  if !recorded_since_commit(store, ws, &state)? {
    // Nothing recorded since the last commit: nothing to commit, unless that is the commit a
    // settling to what it has completes (mizchi/newvcs#4).
    if Some(state) == ws.base && !(as_below && incomplete(store, ws)?.is_some()) {
      return Ok(None);
    }
    if Some(state) != ws.base {
      return Err(format!("{} is not a state recorded here since the last commit", &hex(&state)[..12]));
    }
  }
  refuse_sync_markers_in(store, ws, Some(state))?;
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to, now) = (tree(store, ws.base)?, tree(store, Some(state))?, tree(store, ws.head)?);
  let whole = whole_since(store, Some(state), ws.base)?;
  let changes = crate::manifest::diff_keeping(store, from, to, &whole)?;
  if changes.is_empty() && !(as_below && incomplete(store, ws)?.is_some()) {
    return Ok(None);
  }
  refuse_filtered(ws, &changes)?;
  refuse_folded_twins(store, from, to, &changes)?;
  // The settling of files a sync left out of this workspace's own commit completes that commit,
  // under its message: not a commit of its own after one that falls short of what it says.
  let mut spent = Spent::default();
  let id = match incomplete(store, ws)? {
    Some((short, paths))
      if changes.iter().all(|(path, _)| paths.contains(path)) || (with_others && changes.iter().any(|(path, _)| paths.contains(path))) =>
    {
      let chain = pending(store, ws)?;
      let at_short = chain.iter().position(|(id, _)| *id == short).ok_or("the commit a settling completes is not here")?;
      // The commits before it that changed a settled file have it too: their own version of it,
      // with what the settling brought in that the last version did not have, where that merges
      // clean. As a rebase that stopped at each of them would have them settled.
      let settled: Vec<Change> = changes.iter().filter(|(path, _)| paths.contains(path)).cloned().collect();
      let (earlier, unmerged) = earlier_settled(store, ws, &chain[..at_short], short, &settled)?;
      // A commit whose own version of the files does not merge clean is not left without it: it is
      // one with the commit after it, under the lines of both, and what else it changed with it.
      // And so is every commit after it, up to the one the settling completes: the file is had only
      // there (fifty-first round: joined with the next alone, which did not change the file, its
      // line went out under a later commit's message).
      let from_unmerged = unmerged.iter().position(|&u| u).unwrap_or(at_short);
      let empty: Vec<bool> =
        (0..at_short).map(|k| (chain[k].1.changes.is_empty() && earlier[k].is_empty()) || k >= from_unmerged).collect();
      let first = (0..at_short).find(|&k| !earlier[k].is_empty() || empty[k]).unwrap_or(at_short);
      let lines = settling_lines(ws, &changes);
      let mut parents = chain[first].1.parents.clone();
      let mut made = None;
      let mut carried: Option<Vec<u8>> = None;
      let mut carried_changes: Vec<Change> = Vec::new();
      for (j, (_, c)) in chain.iter().enumerate().skip(first) {
        if j < at_short && empty[j] {
          carried = Some(match carried.take() {
            Some(before) => joined_rest(&before, &c.rest),
            None => c.rest.clone(),
          });
          // What else it changed goes with it, under what the next changes of the same paths.
          for change in c.changes.iter().chain(&earlier[j]) {
            carried_changes.retain(|(p, _)| p != &change.0);
            carried_changes.push(change.clone());
          }
          continue;
        }
        // Left with nothing in it by a settling to what the ref has, the commit goes, as Git's
        // rebase drops it; those after it go on top of the one before (mizchi/newvcs#4: kept, empty).
        if j == at_short
          && as_below
          && c.changes.is_empty()
          && !changes.iter().any(|(path, _)| paths.contains(path) || j + 1 == chain.len())
        {
          continue;
        }
        let joined = carried.is_some();
        let rest = match carried.take() {
          Some(before) => joined_rest(&before, &c.rest),
          None => c.rest.clone(),
        };
        let rest = match reword.filter(|_| j == at_short) {
          Some((message, committer)) => reworded(&rest, message, committer),
          None => rest,
        };
        let c = &Commit { parents: c.parents.clone(), rest, changes: c.changes.clone() };
        // The settled files complete the commit they were held out of; anything else added with
        // them goes on the last commit, where no commit after it puts its own version over it
        // (second pass of the thirteenth round: added to a file a later commit changed, it was
        // lost under that commit's version).
        let last = j + 1 == chain.len();
        let add: Vec<Change> = if j < at_short {
          earlier[j].clone()
        } else {
          changes.iter().filter(|(path, _)| (j == at_short && paths.contains(path)) || (last && !paths.contains(path))).cloned().collect()
        };
        let mut whole: Vec<Change> =
          std::mem::take(&mut carried_changes).into_iter().filter(|(p, _)| !c.changes.iter().any(|(q, _)| q == p)).collect();
        whole.extend(c.changes.iter().cloned());
        // A path the commit did not change, whose parent has it as settled already, is not a
        // change of this commit (twenty-third round: C2 said it changed x.txt, which C1 had
        // settled, and the server would take C2 for a writer of it).
        let parent_root = match parents.first() {
          Some(parent) => root_of(store, parent)?,
          None => None,
        };
        for (path, entry) in &add {
          let had = match parent_root {
            Some(root) => crate::manifest::lookup(store, root, path)?,
            None => None,
          };
          // Nor is one it changed back to what its parent has: a file it added and the settling
          // removed, or moved, is not a removal of a file the parent never had (thirty-second
          // round: the ref, now knowing what it holds from its first commit, refused the push).
          whole.retain(|(p, _)| p != path);
          if had != *entry {
            whole.push((path.clone(), *entry));
          }
        }
        // Joined, what the commits before it changed and it changed back is no change of the
        // joined commit: a file the first added and the second removed is not a removal of a file
        // the parent never had (fiftieth round: the server refused every push of it).
        if joined {
          let mut kept = Vec::with_capacity(whole.len());
          for (path, entry) in whole {
            let had = match parent_root {
              Some(root) => crate::manifest::lookup(store, root, &path)?,
              None => None,
            };
            if had != entry {
              kept.push((path, entry));
            }
          }
          whole = kept;
        }
        whole.sort_by(|a, b| a.0.cmp(&b.0));
        // Its own version of the settled files being what the commit below has already, and
        // nothing else in it, the commit holds nothing: it goes, as Git's rebase drops a commit
        // its settling left empty (twenty-eighth round: a copy's commit that another workspace
        // had settled and pushed was pushed again, empty, under the same message).
        if j < at_short && whole.is_empty() && !joined {
          continue;
        }
        let rest = if add.is_empty() {
          c.rest.clone()
        } else {
          let said: Vec<String> =
            lines.iter().filter(|(path, _)| add.iter().any(|(p, _)| p.as_slice() == path.as_bytes())).map(|(_, l)| l.clone()).collect();
          with_trailers(c.rest.clone(), &said)
        };
        let id = Commit { parents, rest, changes: whole }.store(store)?;
        root_of(store, &id)?;
        parents = vec![id];
        made = Some(id);
      }
      // Nothing made: the commit dropped was the last, and the workspace is on the one before it.
      let made = match made.or(parents.first().copied()) {
        Some(made) => made,
        None => return Err("nothing was made of the settling".to_string()),
      };
      // Spent: the note of what was settled against, and of what the commits were made from;
      // written once the workspace names what was made (`spent`).
      let left = unsettled(ws);
      spent.settling = Some(settling(ws).into_iter().filter(|(path, _)| left.contains(path)).collect::<Vec<_>>());
      spent.incomplete = true;
      let last_was = ws.base;
      // The settling does not answer for the message: what was said of its base still stands.
      if let Some((ids, under)) = moved_under(ws).filter(|(ids, _)| ids.iter().any(|id| Some(*id) == last_was || *id == short)) {
        let ids = ids.into_iter().map(|id| if Some(id) == last_was || id == short { made } else { id }).collect();
        spent.moved = Some((ids, under));
      }
      made
    }
    _ => {
      let (rest, settling_left) = with_settled(store, ws, rest, &changes)?;
      spent.settling = settling_left;
      Commit { parents: ws.base.into_iter().collect(), rest, changes }.store(store)?
    }
  };
  root_of(store, &id)?;
  // What came after the state, recorded again on the new commit.
  let head = if Some(state) == ws.head {
    id
  } else {
    let whole = whole_since(store, ws.head, Some(state))?;
    let later = crate::manifest::diff_keeping(store, to, now, &whole)?;
    if later.is_empty() { id } else { carry(store, id, later, author)? }
  };
  // A commit is published: on the disk before the workspace names it, so that a machine that goes
  // down keeps it, and a workspace whose snapshots were lost goes back to it (`formal/crash`).
  ws.log_commits(store, &[id])?;
  if head != id {
    ws.log("snapshot", &head)?;
  }
  let based = ws.base;
  crate::limits::die_at("commit-made");
  (ws.base, ws.head) = (Some(id), Some(head));
  ws.save()?;
  crate::limits::die_at("commit-named");
  // Only now are the notes of the stop spent: killed before the workspace named the commit, they
  // still say what the next commit is to complete (seventeenth round: removed first, a kill in
  // between forgot the stop, and an empty commit and a settling without its trailer were pushed).
  if let Some(left) = spent.settling {
    set_settling(ws, &left)?;
  }
  if spent.incomplete {
    set_incomplete(ws, None, &[])?;
  }
  if let Some((ids, under)) = spent.moved {
    set_moved(ws, &ids, &under)?;
  }
  take_branch_along(store, ws, based)?;
  Ok(Some(id))
}

/// The notes a commit spends, written once the workspace names it.
#[derive(Default)]
struct Spent {
  settling: Option<Settling>,
  incomplete: bool,
  moved: Option<(Vec<Id>, Vec<String>)>,
}

/// The commits published here and not pushed, oldest first: since the ref's tip as this workspace
/// last saw it, or, for one that never saw it, since the commit it was made at.
pub fn pending(store: &mut Store, ws: &Workspace) -> Result<Vec<(Id, Commit)>> {
  let mut chain = pending_of(store, ws.base, ws.pushed, ws.start)?;
  // Not yet placed on its ref: what came from a ref it followed before is not made here.
  if ws.pushed.is_none() {
    let ids: Vec<Id> = chain.iter().map(|(id, _)| *id).collect();
    if let Some(at) = from_another_ref(store, ws, &ids)? {
      chain.drain(..=at);
    }
  }
  // What a push landed, and the workspace has not caught up with, is pushed all the same.
  if let Some(landed) = landed_apart_commit(ws)
    && let Some(at) = chain.iter().position(|(id, _)| *id == landed)
  {
    chain.drain(..=at);
  }
  Ok(chain)
}

/// `pending` of a workspace whose last published commit, ref as last seen and commit it was made
/// at are these: what a workspace had before a command moved them.
pub fn pending_of(store: &mut Store, base: Option<Id>, pushed: Option<Id>, start: Option<Id>) -> Result<Vec<(Id, Commit)>> {
  let until = pushed.or(start);
  let mut chain = Vec::new();
  let mut at = base;
  while let Some(id) = at.filter(|id| Some(*id) != until) {
    let commit = Commit::load(store, &id)?;
    at = commit.parents.first().copied();
    chain.push((id, commit));
    if chain.len() > 100_000 {
      return Err("more than 100,000 commits since the ref: this workspace does not stand on it".to_string());
    }
  }
  // The history it ended at was not met: a commit the ref had was made again here (an amend, a
  // reset and a commit). What came before that commit is the ref's still, not made here: the
  // chain ends at the first commit the ref's history, as last seen, also has.
  if let Some(until) = until.filter(|_| at.is_none()) {
    let mut theirs = std::collections::HashSet::new();
    let mut at = Some(until);
    while let Some(id) = at.filter(|id| theirs.len() <= 100_000 && theirs.insert(*id)) {
      at = Commit::load(store, &id)?.parents.first().copied();
    }
    theirs.extend(start);
    if let Some(met) = chain.iter().position(|(id, _)| theirs.contains(id)) {
      chain.truncate(met);
    }
  }
  chain.reverse();
  Ok(chain)
}

/// A commit's subject: the first line of its message (the text after the header).
pub fn subject_of(rest: &[u8]) -> String {
  let said = String::from_utf8_lossy(rest);
  said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or_default().trim().to_string()
}

/// Whether `again` is `commit` made again on another base, as a sync makes the workspace's
/// commits on the ref's tip: one by one with what each said (author, time and message), or
/// folded into one whose subject lists each subject, joined by `; `.
pub fn made_again_as(commit: &Commit, again: &Commit) -> bool {
  if crate::commit::unsigned(&commit.rest) == crate::commit::unsigned(&again.rest) {
    return true;
  }
  let subject_of = |rest: &[u8]| {
    let said = String::from_utf8_lossy(rest).into_owned();
    said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or_default().trim().to_string()
  };
  // Made again alone, it says what it said, time included: a subject that is merely the same
  // (agents repeat theirs) is not taken for it unless the other is a fold of several.
  let (subject, folded) = (subject_of(&commit.rest), subject_of(&again.rest));
  let parts: Vec<&str> = folded.split("; ").collect();
  !subject.is_empty() && parts.len() > 1 && parts.contains(&subject.as_str())
}

/// Make the commits not pushed again, as fewer: one new commit for each `(to, rest)`, of all that
/// the commits up to and including `to` changed since the one before. Where each `to` is a
/// checkpoint, each new commit is a state the conditions passed on. Commits after the last `to`
/// are made again as they were, on top; what is recorded and not committed stays so. The files
/// are not touched: the last commit has the same files as before.
pub fn rebuild(store: &mut Store, ws: &mut Workspace, plan: &[(Id, Vec<u8>)], author: &str) -> Result<Vec<Id>> {
  not_unheard(ws, "rebuilding the commits not pushed")?;
  if crate::colocated::shared(&ws.root) {
    return Err("rebuilding commits is not done beside Git: there, Git's own commands do it".to_string());
  }
  // What a sync held out of a commit goes back into that commit when it is settled: made again
  // before then, the commit is another, the note of what it was held out of names none, and a
  // push would carry it without the files (twenty-sixth round).
  let unsettled = unsettled(ws);
  let waiting = if unsettled.is_empty() { settled_uncommitted(store, ws)? } else { Vec::new() };
  if !unsettled.is_empty() || !waiting.is_empty() {
    return Err(format!(
      "{}: {}. Nothing was changed. `nv commit <dir>` with no message puts them back into the commits the sync held them out of; then the commits can be rebuilt",
      if unsettled.is_empty() {
        "these were settled and are not yet in the commit the last sync held them out of"
      } else {
        "these still hold both versions between markers, from the last sync, and are in none of the commits not pushed"
      },
      if unsettled.is_empty() { waiting.join(", ") } else { unsettled.join(", ") }
    ));
  }
  // What is not pushed has to have an end: the ref as last seen, or the commit the workspace was
  // made at. Without either it is the whole history, and nothing is made again of that.
  if ws.pushed.or(ws.start).is_none() {
    return Err(if ws.remote.is_some() {
      "this workspace has not yet asked where it stands on its ref, and was not made at a commit: every commit it has would be made again. Nothing was changed; `nv sync <dir>` asks, and then what is not pushed can be rebuilt".to_string()
    } else {
      "this workspace has no ref it pushes to (`nv remote`), nor a commit it was made at: every commit it has would be made again. Nothing was changed".to_string()
    });
  }
  let chain = pending(store, ws)?;
  if chain.is_empty() {
    return Err("there are no commits here that are not pushed".to_string());
  }
  if let Some((id, _)) = chain.iter().find(|(_, c)| c.parents.len() > 1) {
    return Err(format!("{} is a merge: a ref holds one line of commits, and so does a rebuild", &hex(id)[..12]));
  }
  // Each `to` among them, in order.
  let mut ends = Vec::new();
  let mut from = 0;
  for (to, _) in plan {
    let Some(at) = chain[from..].iter().position(|(id, _)| id == to) else {
      return Err(if chain.iter().any(|(id, _)| id == to) {
        format!("{} comes before the commit named before it: name them oldest first", &hex(to)[..12])
      } else {
        format!("{} is not one of the commits here that are not pushed (`nv pending` lists them)", &hex(to)[..12])
      });
    };
    ends.push(from + at);
    from += at + 1;
  }
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let bottom = chain[0].1.parents.first().copied();
  let mut on = bottom;
  let mut made = Vec::new();
  let next = |store: &mut Store, on: Option<Id>, upto: Id, rest: Vec<u8>| -> Result<Option<Id>> {
    let whole = whole_since(store, Some(upto), bottom)?;
    let (a, b) = (tree(store, on)?, tree(store, Some(upto))?);
    let changes = crate::manifest::diff_keeping(store, a, b, &whole)?;
    if changes.is_empty() {
      return Ok(None);
    }
    let id = Commit { parents: on.into_iter().collect(), rest, changes }.store(store)?;
    root_of(store, &id)?;
    Ok(Some(id))
  };
  let mut start = 0;
  for ((_, rest), end) in plan.iter().zip(&ends) {
    // What the commits it is made of said they settled, it says too.
    let settled: Vec<String> = chain[start..=*end].iter().flat_map(|(_, c)| settled_lines(&c.rest)).collect();
    start = end + 1;
    let rest = with_trailers(rest.clone(), &settled);
    if let Some(id) = next(store, on, chain[*end].0, rest)? {
      made.push(id);
      on = Some(id);
    }
  }
  // After the last one named, the commits as they were.
  for (id, commit) in &chain[ends.last().map_or(0, |e| e + 1)..] {
    if let Some(again) = next(store, on, *id, commit.rest.clone())? {
      made.push(again);
      on = Some(again);
    }
  }
  if tree(store, on)? != tree(store, ws.base)? {
    return Err("the commits made again do not come to the same files: nothing was changed".to_string());
  }
  let head = if ws.head == ws.base {
    on
  } else {
    let whole = whole_since(store, ws.head, ws.base)?;
    let (a, b) = (tree(store, ws.base)?, tree(store, ws.head)?);
    let later = crate::manifest::diff_keeping(store, a, b, &whole)?;
    match (on, later.is_empty()) {
      (Some(on), false) => Some(carry(store, on, later, author)?),
      _ => on,
    }
  };
  ws.log_commits(store, &made)?;
  if head != on
    && let Some(head) = head
  {
    ws.log("snapshot", &head)?;
  }
  let based = ws.base;
  (ws.base, ws.head) = (on, head);
  ws.save()?;
  take_branch_along(store, ws, based)?;
  // Messages written again are written on the base the commits now stand on.
  set_moved(ws, &[], &[])?;
  Ok(made)
}

/// The directories set whole by the commits from `from` back to, and not
/// including, `until`, along first parents.
pub(crate) fn whole_since(store: &mut Store, from: Option<Id>, until: Option<Id>) -> Result<std::collections::HashSet<Id>> {
  let mut whole = std::collections::HashSet::new();
  let mut at = from;
  while let Some(id) = at.filter(|id| Some(*id) != until) {
    let commit = Commit::load(store, &id)?;
    whole.extend(crate::manifest::whole_dirs(&commit.changes));
    at = commit.parents.first().copied();
  }
  Ok(whole)
}

/// What is on disk outside the directories this workspace is a view of:
/// files someone wrote where the workspace does not look. They are in no
/// snapshot and no commit, so a command that records says that they are
/// there. Only the directories on the way to the view are listed, so this
/// costs a few listings whatever the size of the tree.
pub fn outside_view(ws: &Workspace) -> Vec<String> {
  if ws.prefixes.is_empty() {
    return Vec::new();
  }
  let mut found = Vec::new();
  let mut ignores = crate::ignore::Ignores::new(&ws.root);
  let mut todo: Vec<Vec<u8>> = vec![Vec::new()];
  while let Some(dir) = todo.pop() {
    let Ok(entries) = std::fs::read_dir(ws.root.join(to_path(&dir))) else { continue };
    ignores.enter(&dir);
    for entry in entries.flatten() {
      let name = entry.file_name();
      if dir.is_empty() && SKIPPED.iter().any(|skipped| name == *skipped) {
        continue;
      }
      let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
      let path = if dir.is_empty() { name.as_bytes().to_vec() } else { [dir.as_slice(), b"/", name.as_bytes()].concat() };
      let covered =
        |prefix: &Vec<u8>| path == *prefix || (path.len() > prefix.len() && path.starts_with(prefix) && path[prefix.len()] == b'/');
      if ws.prefixes.iter().any(covered) {
        continue;
      }
      // On the way to a directory of the view: look inside it too.
      if is_dir && in_view(&ws.prefixes, &path, true) {
        todo.push(path);
      } else if !ignores.ignored(&path, is_dir) {
        found.push(String::from_utf8_lossy(&path).into_owned() + if is_dir { "/" } else { "" });
      }
    }
  }
  found.sort();
  found
}

/// Hold the workspace for one writer at a time, until the returned file is
/// dropped. A hook, a watcher and a person's command can all arrive at once,
/// and each reads the workspace's state, changes it and writes it back.
pub fn lock(root: &Path) -> Result<std::fs::File> {
  let path = root.join(META).join("lock");
  // A lock file is made only in a `.nv` of nv's: one of the writer's own with a file `workspace`
  // in it is not written in (eighty-seventh round: a refused adoption left `.nv/lock` there).
  if std::fs::symlink_metadata(&path).is_err() {
    let nvs = |name: &str| std::fs::read(root.join(META).join(name)).is_ok_and(|text| text.starts_with(b"store "));
    if root.join(META).join("workspace").exists() && !nvs("workspace") && !nvs(KEPT_WORKSPACE) {
      return Err(format!("{} is not a workspace of nv's: its `.nv/workspace` is not one nv wrote", root.display()));
    }
  }
  let file = std::fs::File::options().create(true).append(true).open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
  crate::limits::lock(&file, &format!("the workspace {}", root.display()))?;
  if let Ok(meta) = file.metadata() {
    use std::os::unix::fs::MetadataExt;
    let id = (meta.dev(), meta.ino());
    let mut held = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    // The same workspace held again (a watcher holds it for each snapshot) is one entry.
    if !held.iter().any(|(r, _, i)| r == root && *i == id) {
      let whole = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
      let real = std::fs::canonicalize(root).ok();
      held.push((root.to_path_buf(), (whole, real), id));
    }
  }
  crate::gitcli::put_back_a_killed_commit_all(root)?;
  Ok(file)
}

/// The workspace at `root` is no longer one: its lock file went with `.nv`, and what is written
/// at its path after is not a workspace's (nv taken out of a Git repository's directory).
pub(crate) fn let_go(root: &Path) {
  HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|(r, _, _)| r != root);
}

/// The workspaces this process holds the lock of, each by where it was (as given, in full, and
/// with no link in it) and the lock file it holds.
type Held = (PathBuf, (PathBuf, Option<PathBuf>), (u64, u64));
static HELD: std::sync::Mutex<Vec<Held>> = std::sync::Mutex::new(Vec::new());

/// Before a file that says where a workspace or a ref stands is written at `path`: every workspace
/// this process holds whose directory `path` is under is still the one whose lock it holds. A
/// workspace moved away, or swapped with another, while a command looked at its files had what
/// the command recorded written into whatever stood at its path: another workspace's head, ref and
/// log set to commits its store did not have (sixty-fifth round).
pub(crate) fn still_held(path: &Path) -> Result<()> {
  let held: Vec<Held> = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
  if held.is_empty() {
    return Ok(());
  }
  let whole = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
  use std::os::unix::fs::MetadataExt;
  for (root, (full, real), id) in &held {
    let under = whole.starts_with(full) || real.as_ref().is_some_and(|real| whole.starts_with(real));
    if !under {
      continue;
    }
    match std::fs::metadata(full.join(META).join("lock")) {
      Ok(meta) if (meta.dev(), meta.ino()) == *id => {}
      _ => return Err(moved_from(root)),
    }
  }
  Ok(())
}

fn moved_from(root: &Path) -> String {
  format!(
    "the workspace was moved from {}, or something else was put at its path, while this command ran: nothing more is written or removed there. What the command wrote is in the workspace where it is now, and is finished by running the command again there",
    root.display()
  )
}

/// Before a file of the workspace is written over or removed, once what is there was looked at:
/// the workspace is still the one whose lock is held, at the path the command was given. Moved
/// away while the command waited, with another directory, or a link, put at its path, what the
/// command writes and removes there would be in a directory nv knows nothing of (sixty-fourth
/// round: a restore removed a file of another directory, unread, and said only "No such file").
pub(crate) fn placing(root: &Path, at: &str) -> Result<()> {
  crate::limits::pause_at(at);
  let held = HELD.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
  let found = held.iter().rev().find(|(r, _, _)| r == root).or(if held.len() == 1 { held.first() } else { None }).map(|(_, _, id)| *id);
  drop(held);
  let Some(id) = found else { return Ok(()) };
  use std::os::unix::fs::MetadataExt;
  match std::fs::metadata(root.join(META).join("lock")) {
    Ok(meta) if (meta.dev(), meta.ino()) == id => Ok(()),
    _ => Err(moved_from(root)),
  }
}

/// Report what the operating system said was written. A file is reported
/// as it is; a directory that appeared, with what is in it; a path that is
/// gone, with every known file that was under it: a directory renamed or
/// removed is one event, and says nothing of its files. Returns how many
/// paths were reported.
pub fn record_events(ws: &Workspace, events: &std::collections::BTreeSet<Vec<u8>>) -> Result<usize> {
  fn files_under(dir: &Path, rel: &mut Vec<u8>, out: &mut Vec<Vec<u8>>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
      let len = rel.len();
      rel.push(b'/');
      rel.extend_from_slice(entry.file_name().as_bytes());
      if entry.file_type().is_ok_and(|t| t.is_dir()) {
        files_under(&entry.path(), rel, out);
      } else {
        out.push(rel.clone());
      }
      rel.truncate(len);
    }
  }
  let index = ws.load_index();
  let mut rules = crate::ignore::Checker::new(&ws.root);
  let mut reported = Vec::new();
  for path in events {
    let full = ws.root.join(to_path(path));
    match std::fs::symlink_metadata(&full) {
      Ok(meta) if meta.is_dir() => {
        // A directory where a file was: the file is gone, whatever the directory holds.
        if index.get(path).is_some() {
          reported.push(path.clone());
        }
        // A directory made where one was (moved away, and another made): what the index has below
        // it and the disk does not is gone, though no event says so.
        if index.has_under(path) {
          let below = [path.as_slice(), b"/"].concat();
          for (known, _) in index.entries().into_iter().filter(|(known, _)| known.starts_with(&below)) {
            if std::fs::symlink_metadata(ws.root.join(to_path(&known))).is_err() {
              reported.push(known);
            }
          }
        }
        // Build output arrives as directories by the hundred; they are not walked.
        if !rules.ignored(&[path.as_slice(), b"/."].concat()) || index.has_under(path) {
          files_under(&full, &mut path.clone(), &mut reported);
        }
      }
      Ok(_) => reported.push(path.clone()),
      Err(_) => {
        reported.push(path.clone());
        if index.has_under(path) {
          let below = |known: &[u8]| known.len() > path.len() && known.starts_with(path) && known[path.len()] == b'/';
          reported.extend(index.entries().into_iter().map(|(known, _)| known).filter(|known| below(known)));
        }
      }
    }
  }
  for path in &reported {
    ws.record(path)?;
  }
  Ok(reported.len())
}

/// What going back to a recorded state did.
#[derive(Debug)]
pub struct Restored {
  /// The snapshot taken of what was on disk and not yet recorded, if there was any such thing.
  pub kept: Option<Id>,
  pub written: usize,
  pub removed: usize,
  /// Setting aside finished after an edit made since it was cut short: the state it set aside
  /// when it began, below `kept`, whose files are the edit's on top of what was written.
  pub began_with: Option<Id>,
  /// Whether it finished one cut short: else what is in `kept` over `began_with` was saved while
  /// it ran.
  pub finished_cut: bool,
  /// Finishing one cut short: the paths changed after it was cut short that it had nothing to
  /// write at, left as they are on top of the state (forty-first round: they were not named).
  pub left: Vec<Vec<u8>>,
  /// Files that may not be read: not recorded, and so not restored. Said as an error once the rest
  /// of what was asked is done.
  pub unread: Vec<Vec<u8>>,
}

impl Restored {
  /// A restore that left files it may not read is not one that went through: said so, with what
  /// it did, once everything else it was asked to do is done (fifty-eighth round: an undo of a sync
  /// stopped there, and held the workspace as cut short over a file it had nothing to write at).
  fn finished(self) -> Result<Restored> {
    self.finished_then("Make them readable and restore again.")
  }

  fn finished_then(self, then: &str) -> Result<Restored> {
    if self.unread.is_empty() {
      return Ok(self);
    }
    let mut left: Vec<String> = self.unread.iter().map(|path| String::from_utf8_lossy(path).into_owned()).collect();
    left.sort();
    let kept = self.kept.map(|id| format!(" What was on disk before it is kept as {}.", hex(&id))).unwrap_or_default();
    Err(format!(
      "restored, except these, which may not be read: they were not recorded, and are left as they are: {}\n{} files written, {} removed.{kept} {then}",
      left.join(", "),
      self.written,
      self.removed
    ))
  }
}

/// Whether something can neither be made in a directory nor removed from it, or it cannot be listed.
fn closed_to_writes(dir: &Path) -> bool {
  use std::os::unix::fs::PermissionsExt;
  // Listed is not gone into: one that may be read and not searched stopped a restore half-way
  // (fifteenth round). What its mode says, and what the system says this process may do.
  let may = |how| {
    std::ffi::CString::new(dir.as_os_str().as_bytes()).is_ok_and(|c| {
      // SAFETY: a path that is a C string for as long as the call.
      unsafe { libc::access(c.as_ptr(), how) == 0 }
    })
  };
  std::fs::read_dir(dir).is_err()
    || std::fs::metadata(dir).is_ok_and(|meta| meta.permissions().mode() & 0o300 != 0o300)
    || !may(libc::W_OK | libc::X_OK)
}

/// The directories of the workspace that writing these paths, or removing them, would have to
/// write in, and may not.
pub(crate) fn closed_on_the_way<'a>(ws: &Workspace, paths: impl Iterator<Item = &'a [u8]>) -> Vec<String> {
  let mut asked: std::collections::HashMap<PathBuf, bool> = Default::default();
  for path in paths {
    let full = ws.root.join(to_path(path));
    let dirs = full.ancestors().skip(1).take_while(|dir| dir.starts_with(&ws.root));
    if let Some(dir) = dirs.into_iter().find(|dir| std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir())) {
      asked.entry(dir.to_path_buf()).or_insert_with(|| closed_to_writes(dir));
    }
  }
  let mut closed: Vec<String> = asked
    .into_iter()
    .filter(|(_, closed)| *closed)
    .map(|(dir, _)| dir.strip_prefix(&ws.root).map_or_else(|_| dir.display().to_string(), |under| format!("{}/", under.display())))
    .collect();
  closed.sort();
  closed
}

/// Make the files what they were at `target`, a snapshot or a commit.
///
/// What is on disk is recorded first, so going back loses nothing: the state
/// left behind has an id and can be gone back to in turn. Only the files that
/// differ between the two states are touched, and what is published is not:
/// the next commit holds whatever lies between the last one and the files.
///
/// With `Look::Recorded` the tree is not walked: the writer is trusted to
/// have reported every write, and besides the reported paths only the files
/// about to be overwritten are looked at. A change nobody reported, to a
/// file the two states agree on, then stays as it is on disk.
pub fn restore_to(store: &mut Store, ws: &mut Workspace, target: Id, author: &str, look: Look) -> Result<Restored> {
  let aside = SetAside::hold();
  let done = restore_to_now(store, ws, target, author, look);
  drop(aside);
  let done = done?;
  // The state it went to may hold what the rules leave out now and Git does not track.
  doubt_rules(ws);
  Ok(done)
}

fn restore_to_now(store: &mut Store, ws: &mut Workspace, target: Id, author: &str, look: Look) -> Result<Restored> {
  // A restore cut short is finished first, from its note, and asked whether it may go there
  // when it began; another is not begun over it. Beside Git, Git may have moved since: asked
  // again, below, as a restore begun now would be.
  let cut = cut_short(ws);
  if let Some(cut) = &cut {
    if cut.aside || cut.target != target {
      return Err(cut_short_said(cut));
    }
    if !crate::colocated::shared(&ws.root) {
      return restore_noted(store, ws, target, author, look, Going::State, cut.stand_on).and_then(Restored::finished);
    }
    // Git moved back, or to a commit the state stands on as well: finished from the files as they
    // were when it began, it would write nothing for a file Git took away or changed since, and nv
    // would believe in a file that is not there (twenty-sixth round: every `nv commit` failed on it).
    if cut.began_on.is_some_and(|began| began != ws.base) {
      return Err(given_up_after_git(store, ws, cut)?);
    }
  }
  // While Git is in the middle of a merge or a rebase, its files are half of what Git brought in,
  // which Git's index holds and nv's states do not: written back to a state, they are what the
  // commit that ends it would undo, unsaid (forty-eighth round).
  if let Some(what) = crate::colocated::bringing_in(&ws.root) {
    return Err(format!(
      "Git is in the middle of {what}: going back to a state now would undo, in the next commit, what it brought in. To go on, {}; then restore",
      crate::colocated::how_to_end(what)
    ));
  }
  // A state is somewhere to go back to when it stands on where the workspace is, or on a commit
  // this workspace made itself and has since built on. A state that stands on anything else (what
  // the ref had before a sync, what Git had before a pull, a commit the workspace was reset away
  // from) does not have what came in between, and its files here would be those changes undone:
  // the next commit would publish the undoing of somebody else's work.
  if let Some(base) = ws.base {
    let logged = ws.operations();
    let made: std::collections::HashSet<&str> =
      logged.iter().filter(|(_, what, _)| what == "commit").map(|(_, _, id)| id.as_str()).collect();
    // A fork's log is its parent's up to the fork. What the parent made there and pushed is on the
    // ref as the parent's work, not the fork's to go back below: the floor is found through the
    // commits the fork made itself (sixty-first round: a fork went back to a mark its parent made
    // before a commit it pushed, and the fork's next push took the commit's work off the ref).
    // What the parent made and did not push is the fork's history as much as the parent's.
    let forked_at = logged.iter().rposition(|(_, what, _)| what == "fork").unwrap_or(0);
    let made_here: std::collections::HashSet<&str> =
      logged[forked_at..].iter().filter(|(_, what, _)| what == "commit").map(|(_, _, id)| id.as_str()).collect();
    // Where the workspace is, and back from there through the commits it made itself.
    let mut stands_on = std::collections::HashSet::from([base]);
    let mut at = base;
    // Whether every commit below where the workspace is was made here, down to the first: only
    // then is a state with nothing before it on nothing anyone else made.
    let mut all_made = false;
    // The newest commit on the ref, as the workspace last saw it, that it did not make itself:
    // what a state has to have behind it. Back from where the workspace is through commits made
    // here, the way down passes it, or it went beside it: a commit made again below it (a soft
    // reset and a commit) has under it what the ref had before somebody else's push, and going
    // there would take that push back (fifty-fourth round).
    let mut floor = ws.pushed;
    for _ in 0..65536 {
      let Some(id) = floor.filter(|id| made_here.contains(hex(id).as_str())) else { break };
      floor = Commit::parents_of(store, &id)?.first().copied();
    }
    while made.contains(hex(&at).as_str()) && Some(at) != floor {
      let Some(parent) = Commit::parents_of(store, &at)?.first().copied() else {
        all_made = true;
        break;
      };
      stands_on.insert(parent);
      at = parent;
    }
    // Where the workspace stands is below the floor itself, after a reset down past what a sync
    // brought: a state has to have the floor behind it, and standing on the commit the reset went
    // to is not enough (sixtieth round: a state from before the last sync, on that commit too,
    // was gone back to, and its files undid the other writer's push the sync had brought).
    let mut below_floor = false;
    if let Some(floor) = floor.filter(|floor| !stands_on.contains(floor)) {
      let mut down = Commit::parents_of(store, &floor)?.first().copied();
      for _ in 0..65536 {
        let Some(id) = down else { break };
        if id == base {
          below_floor = true;
          break;
        }
        down = Commit::parents_of(store, &id)?.first().copied();
      }
    }
    if let Some(floor) = floor.filter(|floor| !stands_on.contains(floor)) {
      all_made = false;
      if !made.contains(hex(&at).as_str()) && at != base {
        stands_on.remove(&at);
      }
      // Nor anything the ref had behind it, though this workspace made it: a commit of its own,
      // pushed before the other writer's, is from before that push all the same (fifty-fifth
      // round: a mark of it, after a soft reset below the other writer's commit and a commit made
      // again, was gone back to, and the next push took the other writer's line off the ref).
      let mut below = Commit::parents_of(store, &floor)?.first().copied();
      for _ in 0..65536 {
        // Only as far down as there is anything left to take out.
        let Some(id) = below.filter(|_| stands_on.iter().any(|on| *on != base)) else { break };
        if id != base {
          stands_on.remove(&id);
        }
        below = Commit::parents_of(store, &id)?.first().copied();
      }
    }
    // The state has to stand on one of those: be it, or have it behind it. A state that has more
    // behind it than the workspace now does, because the workspace was reset to an older commit,
    // is still somewhere to go, and the workspace goes back to standing where the state stood:
    // on the commits the reset took away, with what the state had on top of them uncommitted on
    // top of them. Left standing on the older commit, the state's files would be those commits
    // made again as changes of this workspace's own, and a file someone has removed from the ref
    // since would be added back by the next push (mizchi/newvcs#20). Beside Git, where the
    // workspace stands is Git's to say: its files come back as `git checkout <state> -- .`
    // brings them, as changes on the commit Git is on.
    // What this workspace recorded or made itself. Not what a sync arrived at: that is the ref's
    // tip, somebody else's commit (eleventh round, seen once: the writer of a ref's first commit,
    // having logged every commit below an old state, went back to it after a sync, and its files
    // undid another writer's push).
    let own: std::collections::HashSet<&str> = logged.iter().filter(|(_, what, _)| what != "sync").map(|(_, _, id)| id.as_str()).collect();
    let mut at = Some(target);
    let mut within = false;
    let mut all_own = true;
    let mut passed: Vec<Id> = Vec::new();
    for _ in 0..65536 {
      let Some(id) = at else {
        // Down to a state with nothing before it, all of them recorded here: made before the
        // first commit, on nothing anyone else made, and somewhere to go only where nothing
        // anyone else made is below the workspace either.
        within = all_own && all_made;
        passed.clear();
        break;
      };
      if Some(id) == floor {
        below_floor = false;
      }
      if stands_on.contains(&id) {
        within = !(below_floor && id == base);
        break;
      }
      all_own &= own.contains(hex(&id).as_str());
      passed.push(id);
      at = Commit::parents_of(store, &id)?.first().copied();
    }
    // In a fork, a state on a commit the parent made before the fork and did not push (kept on
    // another branch, set aside, reset away) stands on the parent's work: gone to, the commit
    // would be the fork's own as well, and either could make it again over what the other pushed
    // since (sixty-third round: a fork restored to the parent's mark of it, and its amend put
    // back what the parent had taken off the ref).
    let forked = logged.iter().any(|(_, what, _)| what == "fork");
    let mut parents: Vec<Id> = passed
      .iter()
      .filter(|id| forked && within && made.contains(hex(*id).as_str()) && !made_here.contains(hex(*id).as_str()))
      .copied()
      .collect();
    if !parents.is_empty() {
      // Less what the ref has: the parent's pushed work is the ref's.
      let mut down = ws.pushed;
      for _ in 0..65536 {
        let Some(id) = down.filter(|_| !parents.is_empty()) else { break };
        parents.retain(|p| *p != id);
        down = Commit::parents_of(store, &id)?.first().copied();
      }
      let parents: Vec<String> = parents.iter().map(|id| hex(id)[..12].to_string()).collect();
      if !parents.is_empty() {
        return Err(format!(
          "that state stands on commits this workspace's parent made before the fork and did not push ({}): gone back to, they would be taken for this workspace's own as well as the parent's. Nothing was touched.\nTo see what that state had: nv since <dir> <state>\nTo have its files as they were, in a directory of their own: nv checkout {} {} <new-dir>",
          parents.join(", "),
          store.dir.display(),
          hex(&target)
        ));
      }
    }
    if !within {
      // Its files are still to be had, in a directory of their own, and nothing else said so
      // (thirteenth round, third pass).
      let beside = format!(
        "To have its files as they were, in a directory of their own: nv checkout {} {} <new-dir>",
        store.dir.display(),
        hex(&target)
      );
      // A restore to it, cut short, and Git moved before it was finished: given up, its files
      // as the restore and Git left them, and nothing waits on it any more (twenty-second round:
      // finished, it wrote the state over what Git had committed, and the next commit undid it).
      if let Some(cut) = &cut {
        return Err(given_up_after_git(store, ws, cut)?);
      }
      return Err(if crate::colocated::shared(&ws.root) {
        format!(
          "that state is from before Git moved this directory to other commits (a pull, a merge, another branch, a commit made with Git). Going back to its files would undo, in the next commit, what those commits did.\nTo see what that state had: nv since <dir> <state>\n{beside}\nTo go back to it and what it stood on, move Git there first (git switch, git reset), then restore."
        )
      } else {
        // Offered only where there is one to undo: a push's catching-up keeps none (twenty-third
        // round: the advice was refused by the command it named).
        let undo = if Standing::kept(ws).is_some() {
          "To undo the last catching-up itself, files and all: nv restore <dir> before-sync\n"
        } else {
          ""
        };
        format!(
          "that state is from before this workspace last caught up with its ref, or stands on commits the workspace is no longer on. Going back to its files would undo, in the next commit, what others pushed since.\n{undo}To see what that state had: nv since <dir> <state>\n{beside}"
        )
      });
    }
    // A state on what a sync brought, that sync since undone, stands on commits the workspace is
    // no longer on: the ref's, and its own made again on them. Its files here would be those
    // commits' changes made again as this workspace's own, and the next commit would publish
    // another writer's work under this one's name (thirtieth round: a mark taken after the sync,
    // and `before-undo`, which the undo itself names, were both gone back to).
    if !passed.is_empty()
      && let (Some(left), Some(was)) = (Standing::left_at(ws), Standing::kept(ws))
      && ws.base != Some(left)
    {
      let mut brought: std::collections::HashSet<Id> = Default::default();
      let mut at = Some(left);
      for _ in 0..65536 {
        let Some(id) =
          at.filter(|id| Some(*id) != was.pushed && Some(*id) != was.base && Some(*id) != ws.pushed && !stands_on.contains(id))
        else {
          break;
        };
        brought.insert(id);
        at = Commit::parents_of(store, &id)?.first().copied();
      }
      // A commit of this workspace's own that the sync made again on the tip, and that a settling
      // made again in turn, is still its own: a state on it is somewhere to go.
      let committed: std::collections::HashSet<&str> =
        logged.iter().filter(|(_, what, _)| what == "commit").map(|(_, _, id)| id.as_str()).collect();
      if passed.iter().any(|id| brought.contains(id) && !committed.contains(hex(id).as_str())) {
        return Err(format!(
          "that state stands on what the last sync brought, and that sync was undone: its files here would be the ref's commits made again as changes of this workspace's own, and the next commit would publish them as yours. Nothing was touched.\nTo go back to it, take the ref's commits in again first: nv sync <dir>, then nv restore <dir> <state>. That goes while the ref is still where the sync undone left it; once the ref has gone on, the state is from before the last catching-up and is refused, and its files are to be had in a directory of their own, as below\nTo see what that state had: nv since <dir> <state>\nTo have its files as they were, in a directory of their own: nv checkout {} {} <new-dir>",
          store.dir.display(),
          hex(&target)
        ));
      }
    }
    // The commit the state stood on, of those the walk went past: the first that is published,
    // one this workspace committed or one of the ref's as the workspace last saw it. What lies
    // above it are snapshots.
    if !passed.is_empty() && !crate::colocated::shared(&ws.root) {
      let committed: std::collections::HashSet<&str> =
        logged.iter().filter(|(_, what, _)| what == "commit").map(|(_, _, id)| id.as_str()).collect();
      let mut published: std::collections::HashSet<Id> = Default::default();
      let mut at = ws.pushed;
      for _ in 0..65536 {
        let Some(id) = at.filter(|id| !stands_on.contains(id)) else { break };
        published.insert(id);
        at = Commit::parents_of(store, &id)?.first().copied();
      }
      if let Some(stood_on) = passed.iter().find(|id| published.contains(*id) || committed.contains(hex(*id).as_str())).copied() {
        // Only where what the workspace pushed is below it: one set aside by `restore pushed`, with
        // a commit pushed since, would take the workspace off that commit, and the sync after the
        // push it refuses would publish the commit's undoing (forty-first round). The workspace
        // stays on what it published, with the state's files on top of it.
        let pushed_below = match ws.pushed {
          Some(pushed) => crate::gitcli::reaches(store, stood_on, pushed)?,
          None => true,
        };
        if pushed_below {
          return restore_noted(store, ws, target, author, look, Going::State, Some(stood_on)).and_then(Restored::finished);
        }
        // Below what the workspace pushed, after a reset took it lower still: left on the reset's
        // commit, the state's files would be the commits it stood on made again as this
        // workspace's own, another writer's among them, and once that writer had taken a line of
        // its own out, the next push put it back (sixty-sixth round, seed 9914). The workspace
        // stands on what it pushed, as `pushed` puts it, with the state's files on top: what that
        // undoes is the workspace's own commits above the state, and only those.
        if let Some(pushed) = ws.pushed
          && !stands_on.contains(&pushed)
          && crate::gitcli::reaches(store, pushed, stood_on)?
        {
          let mut down = Some(pushed);
          let mut all_own = true;
          for _ in 0..65536 {
            let Some(id) = down.filter(|id| *id != stood_on) else { break };
            all_own &= committed.contains(hex(&id).as_str());
            down = Commit::parents_of(store, &id)?.first().copied();
          }
          if !all_own {
            return Err(format!(
              "that state stands below commits of the ref's this workspace has since been reset away from: going back to its files here would undo them, in the next commit, as this workspace's own. Nothing was touched.\nTo stand on the ref as this workspace last saw it first: nv restore <dir> pushed\nTo see what that state had: nv since <dir> <state>\nTo have its files as they were, in a directory of their own: nv checkout {} {} <new-dir>",
              store.dir.display(),
              hex(&target)
            ));
          }
          return restore_noted(store, ws, target, author, look, Going::State, Some(pushed)).and_then(Restored::finished);
        }
      }
    }
  }
  if let Some(cut) = cut {
    return restore_noted(store, ws, target, author, look, Going::State, cut.stand_on).and_then(Restored::finished);
  }
  restore_across(store, ws, target, author, look)
}

/// Beside Git, a restore cut short that Git has moved past since it began (the workspace, having
/// followed Git, stands elsewhere) is given up by the first command that records, as a restore
/// asked to finish it gives it up: finishing it would write the state's files over what Git's
/// move did, and waiting for that restore stopped every snapshot, commit and mark, and the
/// watcher, with advice that only gave it up (thirty-first round). Said, and recording goes on.
fn given_up_once_git_moved(store: &mut Store, ws: &mut Workspace) -> Result<()> {
  if !crate::colocated::shared(&ws.root) {
    return Ok(());
  }
  if moved_past_taking(ws) {
    give_up_taking(ws)?;
  }
  let Some(cut) = cut_short(ws) else { return Ok(()) };
  if !cut.aside && cut.began_on.is_some_and(|began| began != ws.base) {
    eprintln!("nv: {}", given_up_after_git(store, ws, &cut)?);
  }
  Ok(())
}

/// Give up a restore cut short beside Git, Git having moved since it began, and say so.
fn given_up_after_git(store: &mut Store, ws: &mut Workspace, cut: &CutShort) -> Result<String> {
  let back = match cut.began_on {
    Some(began_on) if !cut.aside => crate::colocated::put_back_over_a_cut_restore(store, ws, began_on, cut.target, cut.from)?,
    _ => Vec::new(),
  };
  give_up_restore(ws)?;
  let mut kept = cut.from.map_or(String::new(), |id| format!(" What was on disk when it began is kept as {}.", hex(&id)));
  if !back.is_empty() {
    kept.push_str(&format!(
      " What it had written over what Git's move changed is back as Git has it (the state still has it as it was): {}.",
      back.join(", ")
    ));
  }
  // Its files are still to be had, in a directory of their own (thirteenth round, third pass).
  Ok(format!(
    "a restore to {} was cut short, and Git has moved since (a commit, a reset, a pull, a merge, another branch): finishing it would write the state's files over what Git's move did. It is given up, and the files are as it and Git left them.{kept}\nTo see what that state had: nv since <dir> <state>\nTo have its files as they were, in a directory of their own: nv checkout {} {} <new-dir>",
    &hex(&cut.target)[..12],
    store.dir.display(),
    hex(&cut.target)
  ))
}

/// `restore_to` without asking whether the state knows of what the ref has.
fn restore_across(store: &mut Store, ws: &mut Workspace, target: Id, author: &str, look: Look) -> Result<Restored> {
  restore_noted(store, ws, target, author, look, Going::State, None).and_then(Restored::finished)
}

/// What a restore goes back to, as its note says it.
#[derive(Clone, Copy)]
enum Going<'a> {
  /// A state named.
  State,
  /// The ref as last seen, what the workspace had set aside (`restore pushed`).
  Aside,
  /// Where the workspace stood before it caught up, with the undo's note.
  Undo(&'a str),
}

/// `restore_across`; `Going::Undo`, for the undo of a catching-up: a note of it is left before the first
/// file is written, and where one is left already, the files are half written and not looked at:
/// what was recorded when that undo began is what it goes on from. `stand_on`, the published
/// commit the workspace stands on once it is at the state, where that is not where it stands now.
fn restore_noted(
  store: &mut Store,
  ws: &mut Workspace,
  target: Id,
  author: &str,
  look: Look,
  going: Going,
  stand_on: Option<Id>,
) -> Result<Restored> {
  let undoing_sync = matches!(going, Going::Undo(_));
  // What the swaps set aside and the restore looked at goes once the files are written, as for a
  // restore to a state (seventy-third round: after `restore pushed` and `before-sync`, it stayed
  // under `.nv/writing` for good).
  let _aside = SetAside::hold();
  restore_noted_as(store, ws, target, author, look, going, stand_on).map_err(|e| {
    // Failed once its note was written (a full disk, an I/O error): files may be the state's and
    // others as they were, and a bare error reads as a refusal that did nothing (fifty-sixth
    // round). Said, with how it is finished and which state has what was on disk.
    let note = if undoing_sync { undoing(ws) } else { restoring(ws) };
    let Ok(text) = std::fs::read_to_string(&note) else { return e };
    if e.contains("was cut short") {
      return e;
    }
    let fields: Vec<&str> = text.split_whitespace().collect();
    let kept =
      fields.get(2).filter(|id| id.len() == 64).map(|id| format!(" What was on disk before it is kept as {id}.")).unwrap_or_default();
    let finish = if undoing_sync {
      "`nv restore <dir> before-sync` finishes it".to_string()
    } else if cut_short(ws).is_some_and(|cut| cut.aside) {
      // Set aside by `restore pushed`, it is finished by the same words: a restore to the
      // state's id is refused while it is cut short (seventy-second round).
      "`nv restore <dir> pushed` finishes it".to_string()
    } else {
      format!("`nv restore <dir> {}` finishes it", &hex(&target)[..12])
    };
    format!("{e}\n{RESTORE_CUT_SHORT}: some may be the state's and others as they were. Once what stopped it is put right, {finish}.{kept}")
  })
}

/// How a restore that failed once it had begun to write says so.
pub const RESTORE_CUT_SHORT: &str = "The restore was cut short while it was writing files here";

/// Whether a restore that failed did something first: done but for some files, or cut short
/// while it wrote. Either exits 1; a refusal that did nothing exits 2.
pub fn restore_did_something(error: &str) -> bool {
  error.starts_with("restored, except") || error.contains(RESTORE_CUT_SHORT)
}

#[allow(clippy::too_many_arguments)]
fn restore_noted_as(
  store: &mut Store,
  ws: &mut Workspace,
  target: Id,
  author: &str,
  look: Look,
  going: Going,
  stand_on: Option<Id>,
) -> Result<Restored> {
  let (undo, aside) = match going {
    Going::Undo(note) => (Some(note), false),
    Going::Aside => (None, true),
    Going::State => (None, false),
  };
  // Every restore leaves a note before it writes a file: an undo of a catching-up in its own, any
  // other in `restoring`.
  let note_file = if undo.is_some() { undoing(ws) } else { restoring(ws) };
  let resuming = note_file.exists();
  if resuming {
    // What the one cut short took out of paths and did not keep is kept first.
    sweep_writing(&ws.root);
  }
  let before = ws.head;
  if look == Look::Recorded {
    let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
    let (from, to) = (root(store, ws.head)?, root(store, Some(target))?);
    let differing: Vec<Vec<u8>> = crate::manifest::diff(store, from, to)?.into_iter().map(|(path, _)| path).collect();
    ws.note(&differing)?;
  }
  // Where Git is when the files are looked at: a move of Git's after that, and before the first
  // file is written, would have the state's files put over Git's (twenty-third round: a branch
  // switched while a restore ran was undone by it, and the undoing published by the next commit).
  // Beside Git, a going back writes with Git's index lock held: a commit Git would make meanwhile
  // is refused by Git (`colocated::hold_while_going_back`, a guard until the window is closed
  // another way).
  let _git_held = if undo.is_some() || aside { Some(crate::colocated::hold_while_going_back(&ws.root)?) } else { None };
  let git_was = crate::colocated::where_git_is(&ws.root);
  // Nor one after the command took Git's moves in and before this look: what Git committed then
  // is not what the restore was asked to go back over (ninety-third round: `restore . pushed` took
  // a commit made in that window in at its end, as a commit on the files it had written, and the
  // next commit published their removal).
  if !resuming && crate::colocated::moved_since_agreed(&ws.root) {
    return Err(
      "Git moved (a commit, a reset, a switch of branch) while this restore looked at the files. Nothing was written. Restore again: it starts from where Git is now.".to_string(),
    );
  }
  let looked = if resuming { Looked::default() } else { snapshot_looking(store, ws, author, look)?.1 };
  let went_from = if resuming {
    std::fs::read_to_string(&note_file)
      .ok()
      .and_then(|text| text.split_whitespace().nth(2).and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok()))
      .filter(|id| store.get(id).is_ok_and(|bytes| bytes.is_some()))
  } else {
    None
  };
  // What was on disk and not committed, recorded now or already (a push records it too): the
  // state left behind, by its id (thirteenth round).
  let _ = before;
  // Resumed, the workspace may already stand where the undo goes back to: what it stood on when
  // the undo began is in the note (a review: a clean catching-up undone after a kill named the
  // ref's tip as kept, where the undo not killed kept nothing).
  let stood_on = match undo.filter(|_| resuming) {
    Some(_) => std::fs::read_to_string(undoing(ws))
      .ok()
      .and_then(|text| text.split_whitespace().nth(1).and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok())),
    None => ws.base,
  };
  let kept = went_from.or(ws.head).filter(|head| Some(*head) != stood_on && *head != target);
  // What the index is of: the files the workspace stood on when the restore began.
  let began_on = ws.head;
  let from = match went_from.or(ws.head) {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  let to = root_of(store, &target)?;
  let mut done = Restored { kept, written: 0, removed: 0, began_with: None, finished_cut: false, left: Vec::new(), unread: Vec::new() };
  let mut stuck: Vec<String> = Vec::new();
  let mut unwritten: Vec<String> = Vec::new();
  let mut left_as_was: Vec<Vec<u8>> = Vec::new();
  let mut index = ws.load_index();
  let mut placed = Placed::default();
  let mut eols = Eols::of_worktree(&ws.root);
  let changes: Vec<(Vec<u8>, Option<Entry>)> =
    crate::manifest::diff(store, from, to)?.into_iter().filter(|(path, _)| in_view(&ws.prefixes, path, false)).collect();
  // Before anything is written: a directory where a file must go, holding files nv does not track.
  let mut blocking = in_the_way(&ws.root, &changes);
  // Directories nothing may be made or removed in: recorded or not, said as that.
  let mut closed_dirs: Vec<Vec<u8>> = Vec::new();
  let mut unlistable: std::collections::HashMap<PathBuf, bool> = Default::default();
  for (path, entry) in &changes {
    let full = ws.root.join(to_path(path));
    // A link on the way that the state left does not have as that link was never recorded:
    // making a directory of it would lose where it led.
    if let Some(link) = link_on_the_way(&ws.root, path) {
      let rel = link.strip_prefix(&ws.root).unwrap_or(&link).as_os_str().as_bytes().to_vec();
      let recorded = match from {
        Some(root) => crate::manifest::lookup(store, root, &rel)?,
        None => None,
      };
      let is = |entry: Entry| {
        std::fs::symlink_metadata(&link).is_ok_and(|meta| {
          read_content(&link, &meta)
            .is_ok_and(|(mode, bytes)| crate::manifest::same_mode(mode, entry.mode) && object_id(Kind::Blob, &bytes) == entry.id)
        })
      };
      // Finishing one cut short, the link the state gone to has there is one the restore wrote
      // (forty-sixth round: refused as never recorded, the restore could never be finished).
      let written = resuming && entry.is_none() && to.map_or(Ok(None), |to| crate::manifest::lookup(store, to, &rel))?.is_some_and(is);
      if !recorded.is_some_and(is) && !written {
        blocking.push(rel.clone());
      }
      continue;
    }
    // A directory that may not be listed or written in, on the way to the file: found now, not
    // half-way through. The nearest one there is the one the file, or the directories it needs,
    // are made in; any above it has to be one that can be gone through.
    let blocked_before = blocking.len() + closed_dirs.len();
    let mut on_the_way = full.parent();
    while let Some(dir) = on_the_way.filter(|dir| dir.starts_with(&ws.root) && *dir != ws.root.as_path()) {
      if let Ok(meta) = std::fs::symlink_metadata(dir) {
        // A file or a link standing there is the other checks' to judge: only a directory is gone into.
        if !meta.is_dir() {
          break;
        }
        let closed = *unlistable.entry(dir.to_path_buf()).or_insert_with(|| closed_to_writes(dir));
        if closed {
          closed_dirs.push(dir.strip_prefix(&ws.root).unwrap_or(dir).as_os_str().as_bytes().to_vec());
        }
        break;
      }
      on_the_way = dir.parent();
    }
    if blocking.len() + closed_dirs.len() > blocked_before {
      continue;
    }
    let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
    // A directory where something else has to be: emptied first, so each directory in it has to
    // be one things can be removed from.
    if meta.is_dir() && entry.is_some_and(|e| !e.is_dir()) {
      use std::os::unix::fs::PermissionsExt;
      let mut todo = vec![full.clone()];
      while let Some(dir) = todo.pop() {
        let writable = std::fs::metadata(&dir).is_ok_and(|meta| meta.permissions().mode() & 0o300 == 0o300);
        match std::fs::read_dir(&dir) {
          Ok(listing) if writable => todo.extend(listing.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path())),
          _ => {
            closed_dirs.push(dir.strip_prefix(&ws.root).unwrap_or(&dir).as_os_str().as_bytes().to_vec());
            break;
          }
        }
      }
      continue;
    }
    // A directory where a file goes away: nothing of the file to remove. Finishing a restore cut
    // short, it is one the restore made for the files under it (round 20: refused as something nv
    // does not track, the restore could never be finished).
    if meta.is_dir() {
      continue;
    }
    // A pipe, a socket, a device: nothing nv tracks, so nothing it may remove.
    if !meta.is_file() && !meta.file_type().is_symlink() {
      blocking.push(path.clone());
      continue;
    }
    // A file the state left has nothing at this path of: nv did not record it (the rules leave it
    // out), so writing over it would lose it. A file that may not be read was not recorded either.
    let known = match from {
      Some(root) => crate::manifest::lookup(store, root, path)?.is_some(),
      None => false,
    };
    let unreadable = meta.is_file() && std::fs::File::open(&full).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
    // An untracked file that is, byte for byte, what would be written is not lost by writing it.
    let same = !unreadable
      && entry.is_some_and(|entry| {
        read_content(&full, &meta)
          .is_ok_and(|(mode, bytes)| crate::manifest::same_mode(mode, entry.mode) && object_id(Kind::Blob, &bytes) == entry.id)
      });
    // Finishing one cut short, a file the state gone from has nothing of was not there when the
    // restore began (it was refused then, before its note): it is one the restore wrote, edited
    // since or not, and an edit is recorded below, as kept (nineteenth round: it was refused as
    // a file nv does not track, and there was no way on but to move the writer's file away).
    if (entry.is_some() && !known && !same && !resuming) || unreadable {
      blocking.push(path.clone());
    }
  }
  // And a file where a directory has to be made for one of them.
  blocking.extend(
    untracked_in_the_way(store, &ws.root, from, &changes, true, false)?
      .into_iter()
      .filter(|path| !changes.iter().any(|(changed, _)| changed == path)),
  );
  if blocking.is_empty() && !closed_dirs.is_empty() {
    closed_dirs.sort();
    closed_dirs.dedup();
    return Err(format!(
      "these directories may not be written in, and the restore has to make or remove something in them: {}\nLet them be written in (`chmod u+w`) and restore again. Nothing was written{}",
      closed_dirs.iter().map(|path| shown(path)).collect::<Vec<_>>().join(", "),
      if resuming { "." } else { "; what was on disk and could be recorded, is." }
    ));
  }
  blocking.extend(closed_dirs);
  if !blocking.is_empty() {
    blocking.sort();
    blocking.dedup();
    // Finishing one cut short, nothing has been recorded since the cut: a file written since is in
    // no state, and saying it was would send it to be lost (forty-ninth round).
    let kept = if resuming {
      "Nothing was written. Nothing has been recorded since the restore was cut short, these included: move them out of the workspace, restore again, and put them back"
    } else {
      "Move them away and restore again. Nothing was written; what was on disk and could be recorded, is."
    };
    return Err(format!(
      "these are not recorded (nv does not track them, or may not read them), and stand where the state restored has something else: {}\n{kept}",
      blocking.iter().map(|path| shown(path)).collect::<Vec<_>>().join(", ")
    ));
  }
  // Only once nothing stands in the way: a restore refused leaves no note of one cut short. The
  // state the undo goes from, in the note: resumed, it writes all of what differs from there
  // again, and puts it in the index, wherever the kill came (the workspace may already say it is
  // at the state gone back to, with the index not yet).
  if !resuming && crate::colocated::where_git_is(&ws.root) != git_was {
    return Err(
      "Git moved (a commit, a reset, a switch of branch) while this restore looked at the files. Nothing was written; what was on disk is recorded. Restore again: it starts from where Git is now.".to_string()
    );
  }
  if !resuming {
    // What was on disk, recorded, and the note, both on the disk before the first file is written
    // over: a machine that goes down otherwise keeps the files written and loses what they were,
    // or the note that says the files are half written (`formal/crash`).
    store.durable()?;
    ws.sync_log()?;
    let from = ws.head.map_or("-".to_string(), |id| hex(&id));
    let note = match undo {
      Some(note) => note.trim_end().to_string(),
      None => format!("{} {}", hex(&target), stand_on.map_or("-".to_string(), |id| hex(&id))),
    };
    // And where the workspace stood: beside Git, a move of Git's before the restore is finished,
    // back as well as forward, means the files are not those the restore began from.
    let began_on = ws.base.map_or("-".to_string(), |id| hex(&id));
    let what = if undo.is_some() {
      String::new()
    } else if aside {
      format!(" aside {began_on}")
    } else {
      format!(" state {began_on}")
    };
    crate::write_durable(&note_file, format!("{note} {from}{what}\n"))?;
  }
  // The note there and nothing written yet, whether this restore wrote it or is finishing from it.
  crate::limits::die_at(if undo.is_some() { "undo-noted" } else { "restore-noted" });
  crate::limits::pause_at(if undo.is_some() { "undo-noted" } else { "restore-noted" });
  // An undo finished from what was recorded writes over what is on disk without looking at it
  // first. A file there that is neither what the undo went from nor what it goes to was edited
  // after the undo was cut short: recorded first, on what it went from, and named as kept (fourth
  // pass: the second run said it kept what was on disk, of a state without the edit).
  let mut seen: std::collections::HashMap<Vec<u8>, Seen> = std::collections::HashMap::new();
  if resuming {
    let mut edited: Vec<(Vec<u8>, Option<Entry>)> = Vec::new();
    for (path, entry) in &changes {
      seen.insert(path.clone(), looked_at(&ws.root.join(to_path(path))));
      // Beyond a link is not the workspace's: the link itself is a change of its own here, and
      // what it leads to is nobody's edit (twenty-second round: a file outside the workspace was
      // read through a directory made a link, and kept as what was on disk).
      if link_on_the_way(&ws.root, path).is_some() {
        continue;
      }
      let full = ws.root.join(to_path(path));
      let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
      if !meta.is_file() && !meta.file_type().is_symlink() {
        continue;
      }
      let Ok((mode, bytes)) = read_content(&full, &meta) else { continue };
      let id = object_id(Kind::Blob, &bytes);
      let had = match from {
        Some(root) => crate::manifest::lookup(store, root, path)?,
        None => None,
      };
      let is = |e: &Option<Entry>| e.is_some_and(|e| e.mode == mode && e.id == id);
      if !is(&had) && !is(entry) {
        let id = store.put(Kind::Blob, &bytes, had.map(|e| e.id))?;
        edited.push((path.clone(), Some(Entry { mode, id })));
      }
    }
    // And a file the restore has nothing to write at, edited since it was cut short: recorded as
    // well, in what is kept, and left as it is, a change on top of the state (twenty-fourth round:
    // the edit was left on disk in no state, though the restore said what was on disk was kept).
    let changing: std::collections::HashSet<&[u8]> = changes.iter().map(|(changed, _)| changed.as_slice()).collect();
    let mut links: Vec<Vec<u8>> = Vec::new();
    let found = status(ws, look)?.0;
    // The index is as the run cut short found it, or older: a file it knows that is as it knows it
    // is no change to a look, though what the restore went from has something else there (or
    // nothing). Those are looked at too (seventy-fourth round: cut short twice, a link the second
    // run found gone, made again as the index had it, was left on disk unsaid).
    let listed: std::collections::HashSet<Vec<u8>> = found.iter().map(|(path, _, _)| path.clone()).collect();
    let mut unlisted = Vec::new();
    for (path, known) in index.entries() {
      if listed.contains(&path) || changing.contains(path.as_slice()) || link_on_the_way(&ws.root, &path).is_some() {
        continue;
      }
      let had = match from {
        Some(root) => crate::manifest::lookup(store, root, &path)?,
        None => None,
      };
      if had == Some(known.entry) {
        continue;
      }
      let full = ws.root.join(to_path(&path));
      let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
      if !meta.is_file() && !meta.file_type().is_symlink() {
        continue;
      }
      let Ok(content) = read_content(&full, &meta) else { continue };
      unlisted.push((path, Some(content), had));
    }
    for (path, now, _) in found.into_iter().chain(unlisted) {
      if !in_view(&ws.prefixes, &path, false) || changing.contains(path.as_slice()) {
        continue;
      }
      // A tracked file beyond a link is gone, and the link is what stands there: an untracked
      // thing to a look that asks only about what is tracked, so taken from here (fifty-fifth
      // round: with `--tracked`, a directory made a link was neither kept nor said).
      if let Some(link) = link_on_the_way(&ws.root, &path) {
        let rel = link.strip_prefix(&ws.root).unwrap_or(&link).as_os_str().as_bytes().to_vec();
        if !changing.contains(rel.as_slice()) && !links.contains(&rel) {
          links.push(rel);
        }
        continue;
      }
      let had = match from {
        Some(root) => crate::manifest::lookup(store, root, &path)?,
        None => None,
      };
      let now = match now {
        Some((mode, bytes)) => {
          let id = object_id(Kind::Blob, &bytes);
          if had.is_some_and(|e| e.mode == mode && e.id == id) {
            continue;
          }
          Some(Entry { mode, id: store.put(Kind::Blob, &bytes, had.map(|e| e.id))? })
        }
        // A file gone where what it went from has a directory: the file was the index's, from
        // before, and what is in the directory is each file's own path (fifty-fifth round: `sub`,
        // a file once and a directory again, was taken for gone, directory and all).
        None if had.is_none_or(|e| e.is_dir()) => continue,
        None => None,
      };
      done.left.push(path.clone());
      edited.push((path, now));
    }
    for rel in links {
      if edited.iter().any(|(path, _)| *path == rel) {
        continue;
      }
      let full = ws.root.join(to_path(&rel));
      let Ok(meta) = std::fs::symlink_metadata(&full) else { continue };
      let Ok((mode, bytes)) = read_content(&full, &meta) else { continue };
      let had = match from {
        Some(root) => crate::manifest::lookup(store, root, &rel)?,
        None => None,
      };
      let id = object_id(Kind::Blob, &bytes);
      if had.is_some_and(|e| e.mode == mode && e.id == id) {
        continue;
      }
      let id = store.put(Kind::Blob, &bytes, had.filter(|e| !e.is_dir()).map(|e| e.id))?;
      done.left.push(rel.clone());
      edited.push((rel, Some(Entry { mode, id })));
    }
    if let (false, Some(went)) = (edited.is_empty(), went_from.or(ws.head)) {
      let rest = rest_of(
        author,
        if undo.is_some() {
          "what was on disk, edited after an undo was cut short, before the undo was finished"
        } else {
          "what was on disk, edited after a restore was cut short, before the restore was finished"
        },
      );
      let id = Commit { parents: vec![went], rest, changes: edited }.store(store)?;
      root_of(store, &id)?;
      store.durable()?;
      ws.log("snapshot", &id)?;
      // The undo goes on from that state now: killed again, the next run starts from it, and
      // names it (fifth pass: it named the first run's, which did not have the edit).
      name_kept_in_note(&note_file, &id)?;
      done.kept = Some(id);
    }
    // The state kept was named in the log by the first run, and the note made durable after it;
    // the line of the log was not (a machine that went down keeps the note and may lose the
    // line, `tools/crash-states.py`). Named again, or nothing names what was on disk.
    if let Some(kept) = done.kept {
      let kept_hex = hex(&kept);
      if !ws.operations().iter().any(|(_, _, id)| *id == kept_hex) {
        ws.log("snapshot", &kept)?;
      }
    }
  }
  // The rules of what is left out, when a restore changes them, change which files there are to
  // record: the next command that trusts reported writes is told, and looks at everything.
  let rules: Vec<Vec<u8>> = changes
    .iter()
    .map(|(path, _)| path.clone())
    .filter(|path| path.rsplit(|&b| b == b'/').next().is_some_and(|name| name == b".gitignore"))
    .collect();
  ws.note(&rules)?;
  // A file whose line endings alone changed since it was recorded is the same content, and no
  // look records it; written over, the state kept would give back the endings of the recording
  // before (forty-fourth round: CRLF a writer made came back LF). Its bytes are noted for the
  // content it has, before anything is written. Only a file under a rule of line endings is read.
  if !eols.none() {
    let noted = as_written(ws);
    let mut more: Vec<u8> = Vec::new();
    for (path, _) in &changes {
      let Some(known) = index.get(path).map(|known| known.entry) else { continue };
      if link_on_the_way(&ws.root, path).is_some() {
        continue;
      }
      let Some(stored) = store.get(&known.id)? else { continue };
      let note = noted.get(&(path.clone(), known.id));
      if let Some(raw) = written_otherwise(store, ws, &mut eols, path, known, &stored)? {
        let raw_id = object_id(Kind::Blob, &raw);
        if note != Some(&raw_id) {
          store.put(Kind::Blob, &raw, Some(known.id))?;
          more.extend(known.id.iter().chain(raw_id.iter()).chain(path.iter()).chain([&0u8]));
        }
      } else if let Some(note) = note
        && let Some(raw) = read_regular(&ws.root.join(to_path(path)))
        && object_id(Kind::Blob, &raw) != *note
        && crate::eol::to_store(eols.how(path), &raw).as_deref().unwrap_or(&raw) == stored.as_slice()
      {
        // The same content, written as the rules write it (Git wrote it again, and nv followed
        // without reading it): the note is of another moment, and is taken back (forty-fifth
        // round: the state kept gave back the LF of the note over the CRLF on disk).
        more.extend(known.id.iter().chain([0u8; 32].iter()).chain(path.iter()).chain([&0u8]));
      }
    }
    if !more.is_empty() {
      // Named only once the bytes it names are in the store.
      store.durable()?;
      still_held(&as_written_note(ws))?;
      std::fs::File::options()
        .append(true)
        .create(true)
        .open(as_written_note(ws))
        .and_then(|mut file| crate::append_whole(&mut file, &more))
        .map_err(|e| e.to_string())?;
    }
  }
  let as_written = as_written(ws);
  // What goes, goes first: after that no directory is taken away under the files written.
  let mut ways = Ways::default();
  let written: Vec<Vec<u8>> = changes.iter().map(|(path, _)| path.clone()).collect();
  let changing_paths: std::collections::HashSet<Vec<u8>> = written.iter().cloned().collect();
  // Files of the state written where a directory was made in place of a link (`made_way`).
  let mut filled: Vec<Vec<u8>> = Vec::new();
  // Each file is looked at once more just before it is written over or removed: one saved since the
  // files were recorded is kept, on top of what was kept, before it goes (twenty-third round: an
  // edit made while a restore ran was written over, and was in no state).
  let mut links_kept: Vec<Vec<u8>> = Vec::new();
  // Where Git was, once it had moved, just before each file was written: a commit Git had made
  // by then holds that file as Git made it, not as nv wrote it (seventy-fourth round: a
  // `git revert HEAD` made in the window, before the restore wrote the file it reverted, was taken
  // for a commit that took the restore's file in, and the file was put back as the commit
  // reverted had it). Two small reads a file, and only beside Git.
  // And what Git's index had staged there, where the index had changed since the restore began:
  // a commit Git makes of it after the file is written took nothing of it in from nv (seventy-fifth
  // round: `git revert -n HEAD` before the write and `git commit` after it, or a revert whose
  // `prepare-commit-msg` hook took its time, was taken for one that took the restore's file in).
  // A question to Git a file, and only once Git's index has changed.
  let mut git_before: std::collections::HashMap<Vec<u8>, crate::colocated::GitBefore> = std::collections::HashMap::new();
  let index_was = if git_was.is_some() { crate::colocated::gits_index_stamp(&ws.root) } else { None };
  // Every look done, nothing written yet: where a writer's save before the first file is found.
  crate::limits::pause_at(if undo.is_some() { "undo-writing" } else { "restore-writing" });
  made_way_begin();
  for (path, entry) in removals_first(changes) {
    // Something no file system copies as a file, made at the path since the files were looked at
    // (a named pipe, a socket, a device): nothing nv tracks, so nothing it may write over or
    // remove, as a restore that finds one before it begins refuses (fifty-sixth round: one made
    // while the restore ran was taken away).
    // And one saved since that may not be read: there is nothing to keep it as.
    // The file as it stands, held open: a write that reaches it after the last look, and before
    // it is written over or removed, is in it still when that is done, and is kept from it.
    let held = held_open(&ws.root, &path);
    let mut mark = held.as_ref().and_then(settled_moment);
    // Finishing one cut short, the index does not say what is at the path (the run cut short may
    // have written it): what is there as this run begins on it is what it looked at.
    let resumed_look = if resuming && link_on_the_way(&ws.root, &path).is_none() {
      let full = ws.root.join(to_path(&path));
      std::fs::symlink_metadata(&full)
        .ok()
        .filter(|meta| meta.is_file() || meta.file_type().is_symlink())
        .and_then(|meta| read_content(&full, &meta).ok())
        .map(|(mode, bytes)| Entry { mode, id: object_id(Kind::Blob, &bytes) })
    } else {
      None
    };
    let since = if link_on_the_way(&ws.root, &path).is_some() {
      Since::Same
    } else if resuming {
      let had = match from {
        Some(root) => crate::manifest::lookup(store, root, &path)?,
        None => None,
      };
      saved_since_resumed(store, &ws.root, &path, &seen, had, entry)?
    } else {
      saved_since_looked(store, ws, &index, &path, &mut eols)?
    };
    let odd = link_on_the_way(&ws.root, &path).is_none()
      && std::fs::symlink_metadata(ws.root.join(to_path(&path)))
        .is_ok_and(|meta| !meta.is_file() && !meta.is_dir() && !meta.file_type().is_symlink());
    if odd || matches!(since, Since::Unread) {
      let said = if odd {
        format!(
          "{} (made a named pipe, socket or device while the restore ran: nothing nv tracks, so nothing it may write over or remove)",
          String::from_utf8_lossy(&path)
        )
      } else {
        format!(
          "{} (changed while the restore ran, and may not be read: nothing to keep it as, so nothing to write over or remove)",
          String::from_utf8_lossy(&path)
        )
      };
      match entry {
        Some(entry) => {
          placed.add(path.clone(), Indexed { entry, size: 0, mtime: 0, ctime: 0 });
          unwritten.push(said);
        }
        None => {
          index.remove(&path);
          stuck.push(said);
        }
      }
      left_as_was.push(path.clone());
      ways.forget();
      continue;
    }
    // A link made where one of the path's directories stood, since the files were looked at, makes
    // way for the directory: kept first, as a file saved since is (fifty-sixth round: it was taken
    // away and was in no state).
    let mut saved = None;
    if let Some(link) = link_on_the_way(&ws.root, &path) {
      let rel = link.strip_prefix(&ws.root).unwrap_or(&link).as_os_str().as_bytes().to_vec();
      if !links_kept.contains(&rel) {
        links_kept.push(rel.clone());
        if let Ok(meta) = std::fs::symlink_metadata(&link)
          && let Ok((mode, bytes)) = read_content(&link, &meta)
        {
          let id = object_id(Kind::Blob, &bytes);
          let known = index.get(&rel).map(|known| known.entry);
          // Finishing one cut short, the link the state goes to has there is the one the run cut
          // short wrote, not a writer's (seventy-fifth round: kept as a save, it was the state the
          // next run went from, and that run had nothing to write there).
          let written =
            resuming && to.map_or(Ok(None), |to| crate::manifest::lookup(store, to, &rel))?.is_some_and(|e| e.mode == mode && e.id == id);
          if !written && known.is_none_or(|known| known.mode != mode || known.id != id) {
            saved = Some((rel, Entry { mode, id: store.put(Kind::Blob, &bytes, known.map(|known| known.id))? }));
          }
        }
      }
    } else if let Since::Saved(found) = since {
      saved = Some((path.clone(), found));
    }
    // Keeping takes some milliseconds (the store, the log and the note go to the disk first),
    // and a writer still at the file may save again meanwhile: it is looked at once more after,
    // and kept again, until a look finds it as it was kept, with nothing to wait for between that
    // look and the write (fifty-ninth round: a line appended every millisecond was lost about
    // once a restore). One that does not stand still is left as it was.
    let mut restless = false;
    let mut times = 0;
    let mut last_kept: Option<Id> = None;
    let mut last_kept_entry: Option<Entry> = None;
    while let Some((at, kept)) = saved.take() {
      // Named before it is written over: a kill after leaves it kept, and said.
      let on = done.kept.or(went_from).or(ws.head);
      let rest = rest_of(author, "what was on disk, saved while a restore was writing, before the restore wrote over it");
      let id = Commit { parents: on.into_iter().collect(), rest, changes: vec![(at.clone(), Some(kept))] }.store(store)?;
      root_of(store, &id)?;
      store.durable()?;
      ws.log("snapshot", &id)?;
      ws.sync_log()?;
      // And the note names it, before the file is written over: killed after, the restore
      // finished from the note says this state is what was kept, not the one before the edit (a
      // review of the pull request), as a run that finds an edit made after a kill does.
      name_kept_in_note(&note_file, &id)?;
      done.kept = Some(id);
      last_kept = Some(kept.id);
      last_kept_entry = Some(kept);
      if at != path {
        break;
      }
      let full = ws.root.join(to_path(&path));
      mark = held.as_ref().and_then(settled_moment);
      let now = std::fs::symlink_metadata(&full).ok().and_then(|meta| read_content(&full, &meta).ok());
      match now {
        Some((mode, bytes)) if mode != kept.mode || object_id(Kind::Blob, &bytes) != kept.id => {
          times += 1;
          if times >= 8 {
            restless = true;
            break;
          }
          saved = Some((at, Entry { mode, id: store.put(Kind::Blob, &bytes, Some(kept.id))? }));
        }
        _ => {}
      }
    }
    if restless {
      let said = format!(
        "{} (written again and again while the restore ran: what was there last is kept, and the file is left as it is)",
        String::from_utf8_lossy(&path)
      );
      match entry {
        Some(entry) => {
          placed.add(path.clone(), Indexed { entry, size: 0, mtime: 0, ctime: 0 });
          unwritten.push(said);
        }
        None => {
          index.remove(&path);
          stuck.push(said);
        }
      }
      left_as_was.push(path.clone());
      ways.forget();
      continue;
    }
    // What the last look saw at the path: what is set aside from it is kept where it is not that.
    let looked = last_kept_entry.or(if resuming { resumed_look } else { index.get(&path).map(|known| known.entry) });
    // The last look at this file done, and nothing written over it yet.
    placing(&ws.root, "restore-placing")?;
    if !resuming && git_was.is_some() {
      let moved_to = crate::colocated::where_git_is(&ws.root).filter(|now| Some(now) != git_was.as_ref()).and_then(|(_, oid)| oid);
      let index_moved = crate::colocated::gits_index_stamp(&ws.root) != index_was;
      let staged = if index_moved {
        crate::colocated::staged_entries_in_git(store, &ws.root, std::slice::from_ref(&path))?.pop().and_then(|(_, entry)| entry)
      } else {
        None
      };
      // Git stopped tracking it since the restore looked (`git rm`, `git rm --cached`): whether Git
      // left it on disk or took it away, it is Git's now, and the restore does not write it
      // (eighty-seventh round: written back, a file Git removed came back, and the next commit
      // took Git's removal back). The state restored to still has it.
      // Only a file Git had: one Git never tracked is no file Git stopped tracking (eighty-eighth
      // round: a file only nv recorded was left unwritten when Git's index changed for another,
      // as `git status` changes it).
      let unmerged = index_moved && staged.is_none() && crate::colocated::unmerged_in_git(&ws.root, &path)?;
      let git_had = |path: &[u8]| -> Result<bool> {
        match git_was.as_ref().and_then(|(_, oid)| oid.as_deref()) {
          Some(oid) => crate::colocated::in_git_commit(&ws.root, oid, path),
          None => Ok(false),
        }
      };
      if index_moved && staged.is_none() && index.get(&path).is_some() && (unmerged || git_had(&path)?) {
        if let Some(entry) = entry {
          placed.add(path.clone(), Indexed { entry, size: 0, mtime: 0, ctime: 0 });
        } else {
          index.remove(&path);
        }
        // Or Git is merging it, with conflicts (a merge, a squash, a cherry-pick stopped): no
        // entry to keep either, and the file is Git's merge.
        let why = if unmerged {
          "Git is merging it, with conflicts, since the restore looked"
        } else {
          "Git stopped tracking it while the restore ran"
        };
        unwritten.push(format!("{} ({why}: it is left as Git left it)", String::from_utf8_lossy(&path)));
        left_as_was.push(path.clone());
        ways.forget();
        continue;
      }
      if moved_to.is_some() || staged.is_some() {
        git_before.insert(path.clone(), (moved_to, staged));
      }
    }
    // Whether the file held open is still as it was looked at, all of it: then what the swap sets
    // aside, if it is that file and nothing more reached it, need not be read again.
    let still = held.as_ref().is_some_and(|file| moment_of(file) == mark);
    let mut displaced: Vec<(PathBuf, PathBuf)> = Vec::new();
    match entry {
      Some(entry) => {
        // As the file was when it was recorded, where the rules of line endings would write it otherwise.
        let written = match as_written.get(&(path.clone(), entry.id)) {
          Some(raw) => store.get(raw)?,
          None => None,
        };
        // One that cannot be written (a full disk, an I/O error, a file made immutable) is left as
        // it was, and the rest are written: what was there before is kept, and the restore says
        // which it could not write and where the rest went (fifty-first round: it stopped at the
        // first, and named the state kept of the files it had written over nowhere).
        // Swapped in, finishing one cut short as well: what comes out is kept where it is not what
        // was looked at (sixty-third round: a save renamed in while a restore cut short was
        // finished was written over, and was in no state).
        let (result, aside) = swapping(|| place_as(store, &ws.root, &path, entry, &mut eols, written, &mut ways));
        displaced = aside;
        crate::limits::die_at("restore-swapped");
        match result {
          Ok(indexed) => {
            placed.add(path.clone(), indexed);
            done.written += 1;
          }
          Err(e) => {
            // The index has what it held when it was recorded: given the state's entry and a time
            // not to trust, the next look reads the file and finds it differs from the state.
            placed.add(path.clone(), Indexed { entry, size: 0, mtime: 0, ctime: 0 });
            left_as_was.push(path.clone());
            ways.forget();
            unwritten.push(format!("{} ({e})", String::from_utf8_lossy(&path)));
          }
        }
      }
      None => {
        // The state gone back to does not have it, so neither does the index: if the file
        // could not be removed, the next look finds it as a file that is new.
        index.remove(&path);
        ways.forget();
        // A restore cut short may have made a directory where the file was, for files of the
        // state under it: the file is gone already, and the directory is the restore's own.
        let under: Vec<u8> = [path.as_slice(), b"/"].concat();
        let made_way = written.iter().any(|w| w.starts_with(&under))
          && link_on_the_way(&ws.root, &path).is_none()
          && std::fs::symlink_metadata(ws.root.join(to_path(&path))).is_ok_and(|meta| meta.is_dir());
        let removed = if made_way {
          true
        } else {
          let (removed, aside) = unplace_setting_aside(&ws.root, &path);
          displaced.extend(aside.map(|aside| (ws.root.join(to_path(&path)), aside)));
          removed
        };
        if removed {
          done.removed += 1;
        } else {
          // Said with why, where it is a directory now: the next run stops at it again until it is
          // moved, and a bare name left the writer guessing (sixty-fourth round).
          let full = ws.root.join(to_path(&path));
          let why = if std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_dir()) {
            " (a directory now, with what nv does not track in it, which it does not remove: move it out of the workspace, then run the restore again)"
          } else {
            ""
          };
          stuck.push(format!("{}{why}", String::from_utf8_lossy(&path)));
          left_as_was.push(path.clone());
        }
      }
    }
    // What stood at the path, or where one of its directories is, when the restore put its own in
    // place: one that is not what the last look saw was put there since, and is kept.
    for (at, aside) in displaced {
      let rel = at.strip_prefix(&ws.root).unwrap_or(&at).as_os_str().as_bytes().to_vec();
      if rel != path && links_kept.contains(&rel) {
        let _ = std::fs::remove_file(&aside);
        continue;
      }
      let (seen, open) = if rel == path {
        (looked, held.as_ref().filter(|_| still).map(|file| (file, mark)))
      } else {
        (index.get(&rel).map(|known| known.entry), None)
      };
      if let Some(found) = set_aside_kept(store, &aside, seen, open)? {
        let on = done.kept.or(went_from).or(ws.head);
        let rest = rest_of(author, "what was put at a path while a restore wrote there, after it was last looked at");
        let kept = Commit { parents: on.into_iter().collect(), rest, changes: vec![(rel.clone(), Some(found))] }.store(store)?;
        root_of(store, &kept)?;
        store.durable()?;
        ws.log("snapshot", &kept)?;
        ws.sync_log()?;
        name_kept_in_note(&note_file, &kept)?;
        done.kept = Some(kept);
        if rel == path {
          last_kept = Some(found.id);
        }
      }
    }
    // What reached the file after the last look, in the file it held as it was written over.
    if !left_as_was.contains(&path)
      && let Some(file) = held
      && moment_of(&file).is_some_and(|now| !(still && mark.is_some_and(|mark| same_but_renamed(now, mark))))
      && let Some(bytes) = read_held(&file)
    {
      let id = object_id(Kind::Blob, &bytes);
      let before = last_kept.or_else(|| index.get(&path).map(|known| known.entry.id));
      // The file held is the one looked at, and as it was then, though another was renamed over
      // its name since: nothing reached it, and a state of it on top of the one that keeps what
      // was renamed in would name the older bytes (sixty-first round: the restore named that
      // state as what was on disk, and going there gave back the version before the save).
      if before != Some(id) && looked.map(|looked| looked.id) != Some(id) {
        let mode = file.metadata().map_or(0o100644, |meta| if meta.permissions().mode() & 0o111 != 0 { 0o100755 } else { 0o100644 });
        let id = store.put(Kind::Blob, &bytes, before)?;
        let on = done.kept.or(went_from).or(ws.head);
        let rest = rest_of(author, "what was written to a file while a restore wrote over it, after it was last looked at");
        let kept =
          Commit { parents: on.into_iter().collect(), rest, changes: vec![(path.clone(), Some(Entry { mode, id }))] }.store(store)?;
        root_of(store, &kept)?;
        store.durable()?;
        ws.log("snapshot", &kept)?;
        ws.sync_log()?;
        name_kept_in_note(&note_file, &kept)?;
        done.kept = Some(kept);
      }
    }
  }
  // Each directory made where a link stood is given all the workspace had under it that the
  // restore did not write or remove (`fill_made_way`).
  let filling = fill_made_way(store, &ws.root, &index, &|path| changing_paths.contains(path))?;
  for (file, indexed) in filling.placed {
    placed.add(file.clone(), indexed);
    done.written += 1;
    filled.push(file);
  }
  for (file, e) in filling.unwritten {
    unwritten.push(format!("{} ({e})", String::from_utf8_lossy(&file)));
    left_as_was.push(file);
  }
  for (at, aside) in filling.displaced {
    let rel = at.strip_prefix(&ws.root).unwrap_or(&at).as_os_str().as_bytes().to_vec();
    if let Some(found) = set_aside_kept(store, &aside, None, None)? {
      let on = done.kept.or(went_from).or(ws.head);
      let rest = rest_of(author, "what was put at a path while a restore wrote there, after it was last looked at");
      let kept = Commit { parents: on.into_iter().collect(), rest, changes: vec![(rel, Some(found))] }.store(store)?;
      root_of(store, &kept)?;
      store.durable()?;
      ws.log("snapshot", &kept)?;
      ws.sync_log()?;
      name_kept_in_note(&note_file, &kept)?;
      done.kept = Some(kept);
    }
  }
  // What is left as it was differs from the state, and no writer reported it: the next command
  // that trusts reported writes is told to look.
  ws.note(&left_as_was)?;
  // What `nv git` staged of a file written or removed here was staged of a file that is no more
  // (forty-sixth round: a staged removal outlived the restore that put the file back, and the next
  // `git commit -a` removed it). The file as it was is in the state kept.
  let written: Vec<Vec<u8>> = written.into_iter().chain(filled).collect();
  let_go_of_staging(ws, &written)?;
  if undo.is_some() {
    crate::limits::die_at("undo-written");
  } else {
    crate::limits::die_at("restore-written");
  }
  // What it wrote, on the disk before its note goes (`crate::sync_written`). Not what it left as
  // it was: that is a writer's, and may be one it made unreadable, which nobody but root opens
  // (the restore stopped there, cut short by a file it had rightly not touched).
  let left: std::collections::HashSet<&Vec<u8>> = left_as_was.iter().collect();
  crate::sync_written(&ws.root, written.iter().filter(|path| !left.contains(path)).map(Vec::as_slice))?;
  // Git moved while the files were written (a commit made after the last look at Git): what was
  // written is noted for the follow that takes the move in, before anything says the restore is
  // done, and it puts back as Git's commit has them those Git's move changed (sixty-eighth round).
  // Going back over commits (`before-sync`, `pushed`), what it wrote is noted as that: the follow
  // puts it all back as Git's commit has it (sixty-ninth round). So too where Git started something
  // in the window that stopped without moving HEAD (a cherry-pick that conflicts, a
  // `merge --no-commit`): Git is not brought along while it is in the middle of it, and the commit
  // that concludes it is the move (seventieth round: the files written were taken for the
  // workspace's own edit on Git's commit, a revert of what the ref brought).
  // Going back beside Git, what it wrote is noted whether or not Git has moved yet, as pending:
  // Git may move after this look and before the restore brings Git along, which then finds Git
  // moved, says so, and makes the note good (ninety-second round: a `reset --soft HEAD~` and a
  // commit, or an amend, made in that window took the files written for the user's change, and
  // the next push took the ref's change off it). Bringing Git along removes it.
  let back = !matches!(going, Going::State);
  let moved = crate::colocated::where_git_is(&ws.root) != git_was || crate::colocated::bringing_in(&ws.root).is_some();
  if !resuming && (moved || (back && crate::colocated::shared(&ws.root))) {
    // With what each holds as written: what a writer wrote over one since is not put back.
    let wrote_from = root_of(store, &target)?;
    let mut wrote = Vec::with_capacity(written.len());
    for path in &written {
      let entry = match wrote_from {
        Some(root) => crate::manifest::lookup(store, root, path)?.filter(|e| !e.is_dir()),
        None => None,
      };
      wrote.push((path.clone(), entry.map(|e| e.id), git_before.remove(path).unwrap_or_default()));
    }
    crate::colocated::note_restored_over(&ws.root, &wrote, back, !moved)?;
  }
  if stand_on.is_some() {
    ws.base = stand_on;
  }
  // A state that does not stand on the commit the workspace stands on (one recorded before a
  // commit made since, or an older commit) is its files on that commit: recorded so, and the
  // workspace at that, never at the state itself (thirty-second round: at the state, the next
  // `restore pushed` set it aside again under its old id, without the commit made since).
  let (stands, made) = match going {
    Going::State => on_where_it_stands(store, ws, target, author)?,
    _ => (target, false),
  };
  ws.head = Some(stands);
  // A restore finished from a state it kept may write a file where the index still has one of
  // its directories as a file, or a file where it has files below: the state has neither, and
  // neither has the index (fifty-fifth round: `sub`, a file in the index and a directory of the
  // state's files on disk, was a file gone to every later look, and the next snapshot dropped
  // the directory).
  if resuming {
    // The index is of the files the restore began on, and a state kept by a run cut short stands
    // between: what that state already had as the state gone to is in no change of this run, and
    // the index still had it as it was before (seventy-fifth round: cut short twice, a directory
    // made again where the state has a link was in the index as the files of the state the
    // restore began on, nothing found it, and the next commit published the link). Each such path
    // is indexed as the state has it, to be looked at, or not at all.
    if let (Some(began), Some(went)) = (began_on, went_from)
      && went != began
    {
      let began = root_of(store, &began)?;
      let changing: std::collections::HashSet<&[u8]> = written.iter().map(Vec::as_slice).collect();
      for (path, entry) in crate::manifest::diff(store, began, to)? {
        if changing.contains(path.as_slice()) || !in_view(&ws.prefixes, &path, false) {
          continue;
        }
        match entry.filter(|e| !e.is_dir()) {
          Some(entry) => index.insert(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 }),
          None => {
            index.remove(&path);
            for below in index.paths_under(&path) {
              index.remove(&below);
            }
          }
        }
      }
    }
    // What is placed below goes into the index after this.
    for path in &written {
      for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
        if index.get(&path[..at]).is_some() {
          index.remove(&path[..at]);
        }
      }
      for below in index.paths_under(path) {
        index.remove(&below);
      }
    }
  }
  placed.into_index(&mut index);
  // Said last, right before the workspace is there: another that reads the two without the lock
  // takes a state said and not stood on, for long, as one gone back from.
  ws.log("restore", &target)?;
  // One made for this is logged as where a restore went, not as a state recorded: `~N` counts what
  // was recorded, and `~0` after a restore is still what was on disk when it ran.
  if made {
    ws.log("restore", &stands)?;
  }
  // On the disk before the note goes: a file system that keeps renames in no order could keep the
  // note's removal and not the workspace's file, and the files written be taken for an edit of
  // the state it stood on (`formal/crash`, the weak file system).
  ws.save_durable()?;
  index.save()?;
  // A state may have files with both versions in them, as when it was recorded: noted as to be
  // settled before the note goes, so that a kill between leaves them held (a review of the pull
  // request: noted only after, a push could go out without them). Whether or not it stands on
  // another commit (fifty-third round: a mark made while a clash with uncommitted work was on
  // disk stood, after the settling, on the commit the workspace stood on, and the next sync merged
  // the markers as text).
  if undo.is_none() {
    unsettled_again(store, ws)?;
  }
  // Where the workspace is, said: an undo of a catching-up takes its note away once the rest of
  // it is done too.
  if undo.is_none() {
    let _ = std::fs::remove_file(&note_file);
  }
  crate::limits::die_at("restore-done");
  // What was on disk is named where the restore went through only in part too (fiftieth round:
  // it exited with a refusal's code, and the state that held a removed file was named nowhere).
  let kept = done.kept.map(|id| format!(" What was on disk before it is kept as {}.", hex(&id))).unwrap_or_default();
  if !unwritten.is_empty() {
    return Err(format!(
      "restored, except that these could not be written and are left as they were: {}{}\n{} files written, {} removed.{kept}",
      unwritten.join(", "),
      if stuck.is_empty() { String::new() } else { format!("; and these could not be removed and are still there: {}", stuck.join(", ")) },
      done.written,
      done.removed
    ));
  }
  if !stuck.is_empty() {
    return Err(format!(
      "restored, except that these could not be removed and are still there: {}\n{} files written, {} removed.{kept}",
      stuck.join(", "),
      done.written,
      done.removed
    ));
  }
  // A file that may not be read was not recorded, and so was not restored: what it holds is not
  // known to be what the state has. Not a restore that went through.
  done.unread = looked.unreadable.into_iter().collect();
  Ok(done)
}

/// The state a restore to `target` leaves the workspace at: `target` where it stands on the commit
/// the workspace stands on, and otherwise a state of its own on that commit with `target`'s files,
/// and whether that was made just now.
/// What lies between is snapshots; the first commit met that this workspace published, synced to
/// or was made at, and is not that commit, is one `target` stands on instead.
fn on_where_it_stands(store: &mut Store, ws: &Workspace, target: Id, author: &str) -> Result<(Id, bool)> {
  crate::limits::pause_at("restore-stands");
  let Some(base) = ws.base.filter(|base| *base != target) else { return Ok((target, false)) };
  // Usually a few snapshots on it: found so without reading the log.
  let mut at = Some(target);
  for _ in 0..64 {
    let Some(id) = at.filter(|id| Some(*id) != ws.pushed && Some(*id) != ws.start) else { break };
    if id == base {
      return Ok((target, false));
    }
    at = Commit::parents_of(store, &id)?.first().copied();
  }
  let logged = ws.operations();
  let published: std::collections::HashSet<&str> =
    logged.iter().filter(|(_, what, _)| what == "commit" || what == "sync").map(|(_, _, id)| id.as_str()).collect();
  let mut at = Some(target);
  for _ in 0..65536 {
    let Some(id) = at else { break };
    if id == base {
      return Ok((target, false));
    }
    if Some(id) == ws.pushed || Some(id) == ws.start || published.contains(hex(&id).as_str()) {
      break;
    }
    at = Commit::parents_of(store, &id)?.first().copied();
  }
  // A directory a snapshot above that commit set whole, and that still is that directory, stays one change.
  let whole = whole_since(store, Some(target), at)?;
  let (from, to) = (root_of(store, &base)?, root_of(store, &target)?);
  let changes = crate::manifest::diff_keeping(store, from, to, &whole)?;
  if changes.is_empty() {
    return Ok((base, false));
  }
  let said = format!("the files of {}, gone back to on the commit the workspace stands on", &hex(&target)[..12]);
  let id = Commit { parents: vec![base], rest: rest_of(author, &said), changes }.store(store)?;
  root_of(store, &id)?;
  store.durable()?;
  Ok((id, true))
}

/// Where a workspace stood before it last caught up with its ref: enough to
/// stand there again, the files and what it believes of the ref alike.
pub struct Standing {
  pub head: Option<Id>,
  pub base: Option<Id>,
  pub pushed: Option<Id>,
  pub seq: u64,
}

impl Standing {
  fn file(ws: &Workspace) -> PathBuf {
    ws.root.join(META).join("before-sync")
  }

  pub(crate) fn keep(&self, ws: &Workspace) -> Result<()> {
    // What `nv git add` had staged, which undoing the catching-up gives back as it was.
    let staged = ws.root.join(META).join("git-staged");
    let kept = ws.root.join(META).join("before-sync-staged");
    match std::fs::read(&staged) {
      Ok(bytes) => crate::write_whole(&kept, bytes)?,
      Err(_) => {
        let _ = std::fs::remove_file(&kept);
      }
    }
    let _ = std::fs::remove_file(Self::pushing(ws));
    let _ = std::fs::remove_file(Self::gone(ws));
    let id = |id: Option<Id>| id.map_or("-".to_string(), |id| hex(&id));
    crate::write_whole(&Self::file(ws), format!("{} {} {} {}\n", id(self.head), id(self.base), id(self.pushed), self.seq))
  }

  /// The note of a push not heard back from, as it stood when the catching-up was kept: going back
  /// puts it back, so that what was pushed is not taken for unpushed work.
  fn pushing(ws: &Workspace) -> PathBuf {
    ws.root.join(META).join("before-sync-pushing")
  }

  /// The catching-up that was kept found the workspace's push on the ref, and that push's note is
  /// about to go. Going back to before it would leave the push's commits as unpushed work, to be
  /// amended or pushed again: the note goes with what is kept, and comes back with it (a review
  /// of mizchi/newvcs#46: the record was removed, and the undo the sync had offered refused).
  pub(crate) fn found_push_landed(ws: &Workspace) -> Result<()> {
    if !Self::file(ws).exists() {
      return Ok(());
    }
    match std::fs::read(unheard(ws)) {
      Ok(note) => crate::write_durable(&Self::pushing(ws), note),
      Err(_) => Ok(()),
    }
  }

  /// What the workspace had before the catching-up, recorded again with what was written while it
  /// was cut short (`from` then, `to` now): undoing it goes back to that. Only where the
  /// catching-up kept is the one that began at `from`.
  pub(crate) fn moved_head(ws: &Workspace, from: Id, to: Id) -> Result<()> {
    let Ok(text) = std::fs::read_to_string(Self::file(ws)) else { return Ok(()) };
    let mut fields: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    if fields.first().map(String::as_str) != Some(hex(&from).as_str()) {
      return Ok(());
    }
    fields[0] = hex(&to);
    crate::write_whole(&Self::file(ws), format!("{}\n", fields.join(" ")))
  }

  /// Note the commit the catching-up left the workspace on: undoing it is offered only while the
  /// workspace is still there.
  pub(crate) fn arrived_at(ws: &Workspace, base: Id) {
    if let Ok(text) = std::fs::read_to_string(Self::file(ws)) {
      let kept: Vec<&str> = text.split_whitespace().take(4).collect();
      let _ = crate::write_whole(&Self::file(ws), format!("{} {}\n", kept.join(" "), hex(&base)));
    }
  }

  /// The commit the catching-up left the workspace on, if that was noted.
  pub fn left_at(ws: &Workspace) -> Option<Id> {
    let text = std::fs::read_to_string(Self::file(ws)).ok()?;
    text.split_whitespace().nth(4).and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok())
  }

  /// No sync left to undo, and why, for the refusal to say (thirtieth round: after a sync that
  /// brought nothing it said "has not synced since it was made, or has pushed since it last did").
  pub(crate) fn forget(ws: &Workspace, why: &str) {
    let _ = std::fs::remove_file(Self::file(ws));
    let _ = std::fs::remove_file(ws.root.join(META).join("before-sync-staged"));
    let _ = std::fs::remove_file(Self::pushing(ws));
    let _ = crate::write_whole(&Self::gone(ws), format!("{why}\n"));
  }

  fn gone(ws: &Workspace) -> PathBuf {
    ws.root.join(META).join("before-sync-gone")
  }

  /// Why there is no catching-up to undo.
  pub fn none_to_undo(ws: &Workspace) -> String {
    let why = std::fs::read_to_string(Self::gone(ws)).ok().map(|why| why.trim().to_string()).filter(|why| !why.is_empty());
    format!("there is no catching-up to undo: {}", why.unwrap_or_else(|| "this workspace has not synced since it was made".to_string()))
  }

  pub fn kept(ws: &Workspace) -> Option<Standing> {
    let text = std::fs::read_to_string(Self::file(ws)).ok()?;
    let mut fields = text.split_whitespace();
    let mut id = || fields.next().map(|field| unhex(field).and_then(|b| Id::try_from(b).ok()));
    let (head, base, pushed) = (id()?, id()?, id()?);
    Some(Standing { head, base, pushed, seq: fields.next()?.parse().ok()? })
  }
}

/// Undo the last catching-up with the ref: the files as they were before
/// it, and the workspace on the commits it was on, so that what the ref has
/// since is again something the workspace has not seen. A push will be
/// refused as it was before, and a sync will merge again.
pub fn restore_before_sync(store: &mut Store, ws: &mut Workspace, author: &str, look: Look) -> Result<Restored> {
  let done = restore_before_sync_now(store, ws, author, look)?;
  // The state it went to may hold what the rules leave out now and Git does not track.
  doubt_rules(ws);
  Ok(done)
}

fn restore_before_sync_now(store: &mut Store, ws: &mut Workspace, author: &str, look: Look) -> Result<Restored> {
  // A push of what the sync made may have landed: undoing the sync would make its commits again.
  // An undo cut short after it put back the note of a push from before the sync is finished.
  if !undoing(ws).exists() {
    not_unheard(ws, "undoing the last sync")?;
  }
  // A sync cut short is finished first, wherever it got to: killed after it kept where the
  // workspace stood and before the workspace stood where it went, it is not undone already
  // (seventy-first round: said to be).
  if !undoing(ws).exists() && arriving(ws).exists() {
    interrupted_writing(ws)?;
  }
  let Some(was) = Standing::kept(ws) else {
    return Err(Standing::none_to_undo(ws));
  };
  let head = was.head.ok_or("before it caught up, this workspace had no commit to go back to")?;
  // Commits made since, or another branch gone to, are not part of that catching-up, and undoing
  // it would drop them without a word.
  // An undo cut short is finished, wherever it had got to.
  let resuming = undoing(ws).exists();
  if resuming {
    sweep_writing(&ws.root);
  }
  // Undone already: the workspace stands where it stood before the catching-up. Said as that,
  // with what that undo kept, which is what a writer whose undo was killed once it was done and
  // before it said so is looking for (fourth pass: it was "has committed since", and the state
  // kept was named nowhere but in `nv log`).
  if !resuming && ws.base == was.base && Standing::left_at(ws).is_some_and(|left| ws.base != Some(left)) {
    let kept =
      std::fs::read_to_string(mark_file(ws, BEFORE_UNDO)).ok().and_then(|text| unhex(text.trim())).and_then(|b| Id::try_from(b).ok());
    let kept = kept.map_or(String::new(), |id| {
      format!(
        ". What was on disk when it was undone is kept as `{BEFORE_UNDO}` ({}): once `nv sync <dir>` has taken the ref's commits in again, `nv restore <dir> {BEFORE_UNDO}` goes back to it, while the ref is still where the sync undone left it; after that, `nv checkout <store> <state> <new-dir>` writes its files out in a directory of their own",
        hex(&id)
      )
    });
    return Err(format!("the last catching-up is undone already: this workspace stands where it stood before it{kept}"));
  }
  if !resuming
    && let Some(left) = Standing::left_at(ws)
    && ws.base != Some(left)
  {
    return Err(
      "this workspace has committed, or moved to other commits, since it last caught up: undoing that catching-up now would drop what was done since.\nTo set this workspace's unpushed work aside instead: nv restore <dir> pushed".to_string(),
    );
  }
  // Where the workspace stood at the stop, for the branch to be taken back from: kept in the note,
  // as a kill may come after the workspace says it is back.
  let based = match std::fs::read_to_string(undoing(ws)) {
    Ok(text) => text.split_whitespace().nth(1).and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok()),
    Err(_) => ws.base,
  };
  // Beside Git, a commit or another move of Git's since the undo was cut short, and before it
  // moved the workspace: Git's commit has the files as the undo left them, half of a revert of
  // what the sync brought. Finished over it, the undo took Git back to before the sync and left
  // Git's commit on no branch (sixty-fourth round). Not finished: nothing is written, and the
  // note stays, which keeps commits and pushes from publishing the half-done undo.
  if resuming && crate::colocated::shared(&ws.root) && ws.base != based && ws.base != was.base {
    let named = |store: &mut Store, id: Option<Id>| match id {
      Some(id) => store.git_of(&id).map_or_else(|| format!("nv {}", &hex(&id)[..12]), |oid| hex(&oid)[..7].to_string()),
      None => "no commit".to_string(),
    };
    return Err(format!(
      "Git has moved (a commit, a reset, a switch of branch) since `nv restore <dir> before-sync` was cut short: Git is at {}, which may hold the files as the undo left them, half of a revert of what the sync brought. The undo is not finished over it, and nothing was written; commits and pushes are refused until it is finished.\nTo finish it: git reset --soft {} (Git's commit stays in its reflog; what was on disk when the undo began is kept by it), then nv restore <dir> before-sync",
      named(store, ws.base),
      based.map_or("<commit>".to_string(), |id| named(store, Some(id)))
    ));
  }
  let note = format!("{} {}\n", hex(&head), based.map_or("-".to_string(), |id| hex(&id)));
  let done = restore_noted(store, ws, head, author, look, Going::Undo(&note), None)?;
  // A push the catching-up found on the ref is, back before it, one not heard back from: noted
  // before the workspace says it is back there, so that its commits are never taken for unpushed.
  if let Ok(pushing) = std::fs::read(Standing::pushing(ws)) {
    crate::write_durable(&unheard(ws), pushing)?;
  }
  (ws.base, ws.pushed, ws.seq) = (was.base, was.pushed, was.seq);
  ws.save()?;
  take_branch_along(store, ws, based)?;
  set_unsettled(ws, &[], &Default::default())?;
  set_settling(ws, &[])?;
  set_incomplete(ws, None, &[])?;
  crate::limits::die_at("undo-head");
  // The index as it was before the catching-up, as `git rebase --abort` leaves it: what was added
  // while the pull stood stopped is not staged on the commit gone back to (thirteenth round).
  let staged = ws.root.join(META).join("git-staged");
  match std::fs::read(ws.root.join(META).join("before-sync-staged")) {
    Ok(bytes) => crate::write_whole(&staged, bytes)?,
    Err(_) => {
      let _ = std::fs::remove_file(&staged);
    }
  }
  // What was on disk and is written over, by a name, before the undo is done: killed after that
  // and before it says so, the undo run again says it. An undo that kept nothing takes the name
  // away, so that it never names what an earlier one kept as this one's.
  match done.kept {
    Some(id) => name_state(ws, BEFORE_UNDO, &id)?,
    None => match std::fs::remove_file(mark_file(ws, BEFORE_UNDO)) {
      Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
        return Err(format!(
          "cannot take the name `{BEFORE_UNDO}` from what an earlier undo kept: {e}; the undo is finished when it is run again"
        ));
      }
      _ => {}
    },
  }
  let _ = std::fs::remove_file(undoing(ws));
  crate::limits::die_at("undo-done");
  // The undo is done, and is not run again: what they hold is an edit on top of where it went.
  done.finished_then("The undo is done: once they may be read, what they hold is taken as a change made on top of it.")
}

/// In a workspace `nv git` answers for, the branch it is on is where its commit is. A command
/// that moves the workspace's commit other than through `nv git` (a sync, a push that was put on
/// a newer tip, `nv commit`) takes the branch along, if the branch was where the workspace was.
pub fn take_branch_along(store: &mut Store, ws: &Workspace, was: Option<Id>) -> Result<()> {
  let head = std::fs::read_to_string(ws.root.join(META).join("git-head")).unwrap_or_default();
  let (Some(name), Some(now)) = (head.trim().strip_prefix("ref: "), ws.base) else { return Ok(()) };
  let name = format!("heads/{name}");
  let tip = store.read_ref(&name);
  if tip != Some(now) && (tip == was || tip.is_none()) {
    store.compare_and_set_ref(&name, tip, now)?;
  }
  Ok(())
}

/// Go to the ref as this workspace last saw it, leaving behind everything it has that the ref
/// does not: commits published here and not pushed, snapshots, and what is on disk. All of it is
/// recorded first and its id handed back. For a workspace whose own work cannot go on top of
/// what the ref has since.
pub fn set_aside(store: &mut Store, ws: &mut Workspace, author: &str, look: Look) -> Result<Restored> {
  // What is set aside is what the ref does not have: not known while a push may have landed.
  not_unheard(ws, "setting aside what was not pushed")?;
  // The ref as last seen; for a workspace that never saw it, the commit the workspace was made at.
  // What a push landed, though the workspace has not caught up with it, the ref has.
  let pushed = match landed_unseen(store, ws)? {
    Some(landed) => landed,
    None => ws.pushed.or(ws.start).ok_or("this workspace has not pushed to or synced with a server, and was not made at a commit")?,
  };
  // A setting aside cut short is finished from its note: what was on disk was recorded when it
  // began, and named there. A restore of a state cut short is finished first.
  let cut = cut_short(ws);
  if let Some(cut) = cut.as_ref().filter(|cut| !cut.aside || cut.target != pushed) {
    return Err(cut_short_said(cut));
  }
  if cut.is_none() {
    snapshot(store, ws, author, look)?;
  }
  let finished_cut = cut.is_some();
  let was = cut.map_or(ws.head, |cut| cut.from).filter(|head| *head != pushed);
  let based = ws.base;
  // The workspace stands on the ref's commit in the same write that says it is at it: killed
  // between two writes, it stood on its own commits with the ref's files, and the next commit
  // undid them (`formal/loss`).
  // Gone through but for files it could not write or remove, the workspace stands on the ref's
  // commit all the same: what it set aside is noted and named as when all was written (ninety-
  // eighth round: beside Git, with nothing uncommitted, it named no state, and what Git did next
  // left Git's commit on no branch).
  let (done, partly) = match restore_noted(store, ws, pushed, author, look, Going::Aside, Some(pushed)) {
    Ok(done) => (Some(done), None),
    Err(said) if restore_did_something(&said) && !said.contains(RESTORE_CUT_SHORT) => (None, Some(said)),
    Err(said) => return Err(said),
  };
  crate::limits::die_at("set-aside-restored");
  take_branch_along(store, ws, based)?;
  set_unsettled(ws, &[], &Default::default())?;
  set_settling(ws, &[])?;
  set_incomplete(ws, None, &[])?;
  // Staged against commits the workspace is no longer on.
  let _ = std::fs::remove_file(ws.root.join(META).join("git-staged"));
  // An edit made after a kill, recorded as the setting aside was finished, is in what is set aside
  // (a review of mizchi/newvcs#44: the state from before the kill was named).
  let kept = done.as_ref().and_then(|done| done.kept).or(was);
  if let Some(kept) = kept {
    ws.log("set-aside", &kept)?;
  }
  let Some(mut done) = done else {
    let said = partly.unwrap_or_default();
    // Said as set aside whether or not the state was named as what was on disk (ninety-ninth
    // round: with an edit not committed, the state that keeps it was named as only that, and the
    // commit set aside was not said to be), and what it could not write is said to hold it still:
    // committed next, it is published under another message.
    return Err(match kept {
      Some(kept) => format!(
        "{said}\nWhat this workspace had and the ref does not is set aside as {}: `nv since <dir> {}` lists it. What could not be written still holds what was set aside: put it back as the ref has it before the next commit, or that commit publishes it.",
        hex(&kept),
        &hex(&kept)[..12]
      ),
      _ => said,
    });
  };
  done.kept = kept;
  // That state has the files as they are after the edit, over what the setting aside wrote: what
  // it was asked to set aside is the state it began with, and is named too (thirty-sixth round: only
  // a snapshot no output named held an edit not committed).
  done.began_with = was.filter(|was| Some(*was) != kept);
  done.finished_cut = finished_cut;
  done.finished()
}

/// What a sync left with both versions, and the commits of others' it met there: for the commit
/// that settles each file to say so (`Settled:`), as a history read later can find out no other way.
fn settling_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("settling")
}

fn settling(ws: &Workspace) -> Vec<(String, Vec<String>)> {
  std::fs::read_to_string(settling_file(ws))
    .unwrap_or_default()
    .lines()
    .filter_map(|line| {
      let (path, against) = line.split_once('\t')?;
      Some((unnoted(path), against.split('\t').filter(|a| !a.is_empty()).map(str::to_string).collect()))
    })
    .collect()
}

/// Beside Git, settling is Git's to commit: `git commit` with what completes the commit the files
/// were held out of (`amend`: `--amend --no-edit`, where Git is on it), and a `--trailer` for each
/// file noted as left with both versions, the `Settled:` line a commit of nv's would have
/// (dogfooding: amended as advised, the history did not say where two writers' work met).
pub fn git_settling_commit(ws: &Workspace, amend: bool) -> String {
  let mut line = if amend { "git commit --amend --no-edit".to_string() } else { "git commit".to_string() };
  for (path, against) in settling(ws) {
    let value = if against.is_empty() { format!("Settled: {path}") } else { format!("Settled: {path} with {}", against.join(", ")) };
    line.push_str(" --trailer '");
    line.push_str(&value.replace('\'', "'\\''"));
    line.push('\'');
  }
  line
}

fn set_settling(ws: &Workspace, entries: &[(String, Vec<String>)]) -> Result<()> {
  if entries.is_empty() {
    let _ = std::fs::remove_file(settling_file(ws));
    return Ok(());
  }
  let text: String = entries.iter().map(|(path, against)| format!("{}\t{}\n", noted(path), against.join("\t"))).collect();
  crate::write_whole(&settling_file(ws), text)
}

/// Note, of each of `paths` a sync left with both versions, the commits on the way back from
/// `tip` to `common` that changed it: what it was settled against, by Git's id and summary line.
/// Where a Git id cannot be had, nv's is given, and said to be nv's.
pub(crate) fn note_settling(store: &mut Store, ws: &Workspace, tip: Id, common: Option<Id>, paths: &[String]) -> Result<()> {
  if paths.is_empty() {
    return Ok(());
  }
  let mut met: Vec<(String, Vec<Id>)> = paths.iter().map(|p| (p.clone(), Vec::new())).collect();
  let (mut at, mut walked) = (Some(tip), 0);
  while let Some(id) = at.filter(|id| Some(*id) != common && walked < 100_000) {
    let commit = Commit::load(store, &id)?;
    for (path, ids) in met.iter_mut() {
      if commit.changes.iter().any(|(changed, _)| changed.as_slice() == path.as_bytes()) {
        ids.insert(0, id);
      }
    }
    at = commit.parents.first().copied();
    walked += 1;
  }
  let mut all = settling(ws);
  for (path, ids) in met {
    let mut against = Vec::new();
    for id in ids {
      let named = match crate::git::git_id_of(store, &id) {
        Ok(oid) => hex(&oid)[..7].to_string(),
        Err(_) => format!("nv {}", &hex(&id)[..12]),
      };
      let said = String::from_utf8_lossy(&Commit::load(store, &id)?.rest).into_owned();
      let subject = said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or_default().to_string();
      against.push(format!("{named} ({subject})"));
    }
    match all.iter_mut().find(|(p, _)| *p == path) {
      Some((_, known)) => known.extend(against.into_iter().filter(|a| !known.contains(a)).collect::<Vec<_>>()),
      None => all.push((path, against)),
    }
  }
  set_settling(ws, &all)
}

/// A commit's message, with a `Settled:` line for each file it holds that a sync left with both
/// versions, now settled: which, and against whose commits. Those are then no longer noted.
/// What is still to be noted comes back with the message, for the caller to write once the
/// workspace names the commit: killed before that, the note still says what the next commit is to
/// say (seventeenth round: the stop was forgotten).
fn with_settled(_store: &mut Store, ws: &Workspace, rest: Vec<u8>, changes: &[Change]) -> Result<(Vec<u8>, Option<Settling>)> {
  let all = settling(ws);
  if all.is_empty() {
    return Ok((rest, None));
  }
  let left = unsettled(ws);
  let (taken, kept): (Vec<_>, Vec<_>) =
    all.into_iter().partition(|(path, _)| !left.contains(path) && changes.iter().any(|(changed, _)| changed.as_slice() == path.as_bytes()));
  if taken.is_empty() {
    return Ok((rest, None));
  }
  let lines: Vec<String> = taken
    .iter()
    .map(
      |(path, against)| {
        if against.is_empty() { format!("Settled: {path}") } else { format!("Settled: {path} with {}", against.join(", ")) }
      },
    )
    .collect();
  Ok((with_trailers(rest, &lines), Some(kept)))
}

/// What the settling note is to say once a commit is named: each path, and what it was settled against.
type Settling = Vec<(String, Vec<String>)>;

/// The message of two commits as one: their summary lines joined by `; `, their bodies one after
/// the other, under the author and committer of the second.
fn joined_rest(first: &[u8], second: &[u8]) -> Vec<u8> {
  let split = |rest: &[u8]| -> (String, String, String) {
    let said = String::from_utf8_lossy(rest).into_owned();
    let (head, message) = said.split_once("\n\n").map_or((said.clone(), String::new()), |(h, m)| (h.to_string(), m.trim_end().to_string()));
    let (subject, body) = message.split_once("\n\n").map_or((message.clone(), String::new()), |(s, b)| (s.to_string(), b.to_string()));
    (head, subject.lines().next().unwrap_or_default().trim().to_string(), body.trim().to_string())
  };
  let ((_, s1, b1), (head, s2, b2)) = (split(first), split(second));
  let subject = if s1.is_empty() || s1 == s2 { s2 } else { format!("{s1}; {s2}") };
  let bodies: Vec<String> = [b1, b2].into_iter().filter(|b| !b.is_empty()).collect();
  let message = if bodies.is_empty() { subject } else { format!("{subject}\n\n{}", bodies.join("\n\n")) };
  format!("{head}\n\n{message}\n").into_bytes()
}

/// The commits a sync put on the tip with nothing in them until the files it held out of them
/// are settled: what a settling made a commit of its own would leave empty.
pub fn waiting_on_settling(store: &mut Store, ws: &Workspace) -> Result<Vec<String>> {
  Ok(left_empty(store, ws)?.into_iter().map(|(_, subject)| subject).collect())
}

/// The same, as each commit and its subject, oldest first.
pub fn left_empty(store: &mut Store, ws: &Workspace) -> Result<Vec<(Id, String)>> {
  let Some(into) = settles_into(&ws.root) else { return Ok(Vec::new()) };
  let from = made_from(ws);
  Ok(
    pending(store, ws)?
      .into_iter()
      .filter(|(id, c)| c.changes.is_empty() && (from.contains_key(id) || *id == into))
      .map(|(id, c)| {
        let said = String::from_utf8_lossy(&c.rest).into_owned();
        (id, said.split_once("\n\n").map_or("", |(_, m)| m).trim().lines().next().unwrap_or_default().to_string())
      })
      .collect(),
  )
}

/// The trailer of each file settled among these changes, by path: what `with_settled` would add.
fn settling_lines(ws: &Workspace, changes: &[Change]) -> Vec<(String, String)> {
  let left = unsettled(ws);
  settling(ws)
    .into_iter()
    .filter(|(path, _)| !left.contains(path) && changes.iter().any(|(changed, _)| changed.as_slice() == path.as_bytes()))
    .map(|(path, against)| {
      let line = if against.is_empty() { format!("Settled: {path}") } else { format!("Settled: {path} with {}", against.join(", ")) };
      (path, line)
    })
    .collect()
}

/// For each of the commits before the one a settling completes, the settled files it changed
/// before the sync, as it would have them settled: three-way, from the version the last of them
/// had, to this commit's own, and to the settling. A file that does not merge clean is left as
/// the tip has it, as before: those commits are what the sync made of them.
fn earlier_settled(
  store: &mut Store,
  ws: &Workspace,
  earlier: &[(Id, Commit)],
  short: Id,
  settled: &[Change],
) -> Result<(Vec<Vec<Change>>, Vec<bool>)> {
  let mut out = vec![Vec::new(); earlier.len()];
  // Which of them had a version of their own of a settled file that is not in what they get.
  let mut unmerged = vec![false; earlier.len()];
  let from = made_from(ws);
  let Some(last) = from.get(&short).copied() else { return Ok((out, unmerged)) };
  let last_root = root_of(store, &last)?;
  let content = |store: &mut Store, entry: Option<Entry>| -> Result<std::sync::Arc<Vec<u8>>> {
    match entry {
      Some(entry) => store.get(&entry.id)?.ok_or_else(|| format!("the content {} is missing", hex(&entry.id))),
      None => Ok(Default::default()),
    }
  };
  for (path, entry) in settled {
    let had = match last_root {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    };
    for (k, (id, _)) in earlier.iter().enumerate() {
      let Some(origin) = from.get(id) else { continue };
      let Some((_, own)) = Commit::load(store, origin)?.changes.into_iter().find(|(p, _)| p == path) else { continue };
      // It changed the file before the sync. Whatever it does not get of its own version here, it
      // is one with the commit after it (forty-ninth round: left with the ref's version under its
      // own message, it said it changed the file, and its version was on no commit of the ref).
      // Once one of its files is not had, it is unmerged, whatever its other files do (fiftieth
      // round: a clean one after it cleared what it said, and it went out with the ref's version).
      let kept = 'merge: {
        let (Some(own), Some(settling)) = (own, entry.filter(|e| e.mode & 0o170000 == 0o100000)) else { break 'merge None };
        if own.mode & 0o170000 != 0o100000 {
          break 'merge None;
        }
        let (base, ours, theirs) = (content(store, had)?, content(store, Some(own))?, content(store, Some(settling))?);
        if base.contains(&0)
          || ours.contains(&0)
          || theirs.contains(&0)
          || crate::drivers::merge_of(&ws.root, path) == crate::union::Merge::Binary
        {
          break 'merge None;
        }
        let (text, clean) = crate::drivers::merge_file_marked(&ws.root, path, &base, &ours, &theirs)?;
        if !clean {
          break 'merge None;
        }
        Some(Entry { mode: own.mode, id: store.put(Kind::Blob, &text, Some(own.id))? })
      };
      match kept {
        Some(kept) => out[k].push((path.clone(), Some(kept))),
        None => unmerged[k] = true,
      }
    }
  }
  Ok((out, unmerged))
}

/// `rest` with these lines at the end of its message, as Git's trailers are, those it has already
/// left out.
pub(crate) fn with_trailers(rest: Vec<u8>, lines: &[String]) -> Vec<u8> {
  let said = String::from_utf8_lossy(&rest).into_owned();
  let new: Vec<&String> = lines.iter().filter(|line| !said.lines().any(|l| l == line.as_str())).collect();
  if new.is_empty() {
    return rest;
  }
  let body = said.trim_end();
  // After a paragraph of trailers, more of them; after anything else, a paragraph of their own.
  // A trailer is a token, a colon and a value, as Git reads one; and the summary line is never
  // one, however it reads (it is the message's first paragraph).
  let message = said.split_once("\n\n").map_or("", |(_, m)| m.trim_end());
  let last = message.rsplit_once("\n\n").map_or("", |(_, last)| last);
  let trailer = |line: &str| {
    line.split_once(": ").is_some_and(|(token, _)| !token.is_empty() && token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
  };
  let trailing = !last.is_empty() && last.lines().all(trailer);
  let joined = new.iter().map(|l| l.as_str()).collect::<Vec<_>>().join("\n");
  format!("{body}{}{joined}\n", if trailing { "\n" } else { "\n\n" }).into_bytes()
}

/// The `Settled:` lines of a commit's message.
pub(crate) fn settled_lines(rest: &[u8]) -> Vec<String> {
  String::from_utf8_lossy(rest).lines().filter(|l| l.starts_with("Settled: ")).map(str::to_string).collect()
}

/// A path as one line of a note: as it is, unless a newline, a tab or the escape's own prefix
/// would make it something else; then in hex, after `x:`.
fn noted(path: &str) -> String {
  if path.contains(['\n', '\r', '\t']) || path.starts_with("x:") { format!("x:{}", hex(path.as_bytes())) } else { path.to_string() }
}

/// A path from one line of a note.
fn unnoted(line: &str) -> String {
  match line.strip_prefix("x:").and_then(unhex) {
    Some(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
    None => line.to_string(),
  }
}

fn unsettled_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("conflicts")
}

fn moved_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("moved")
}

/// Note that these commits of this workspace's own were put on commits of others that change
/// files they change, and what those say of themselves: their messages were written before them.
/// None, and the note goes.
pub(crate) fn set_moved(ws: &Workspace, commits: &[Id], under: &[String]) -> Result<()> {
  if commits.is_empty() {
    let _ = std::fs::remove_file(moved_file(ws));
    return Ok(());
  }
  let ids: Vec<String> = commits.iter().map(|id| hex(id)).collect();
  crate::write_whole(&moved_file(ws), format!("{}\n{}\n", ids.join(" "), under.join("\n")))
}

/// The commits whose messages were written before the commits of others they now stand on, and
/// those commits' summary lines.
pub fn moved_under(ws: &Workspace) -> Option<(Vec<Id>, Vec<String>)> {
  let text = std::fs::read_to_string(moved_file(ws)).ok()?;
  let mut lines = text.lines();
  let ids: Vec<Id> =
    lines.next()?.split(' ').map(|id| crate::unhex(id).and_then(|b| <Id>::try_from(b.as_slice()).ok())).collect::<Option<_>>()?;
  Some((ids, lines.filter(|l| !l.is_empty()).map(str::to_string).collect()))
}

fn incomplete_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("incomplete")
}

/// Note the commit of this workspace's own that a sync put on the ref's tip without the files it
/// left holding both versions, and which they are: the commit their settling completes.
pub(crate) fn set_incomplete(ws: &Workspace, commit: Option<Id>, paths: &[String]) -> Result<()> {
  match commit.filter(|_| !paths.is_empty()) {
    Some(id) => {
      crate::write_whole(&incomplete_file(ws), format!("{}\n{}\n", hex(&id), paths.iter().map(|p| noted(p)).collect::<Vec<_>>().join("\n")))
    }
    None => {
      let _ = std::fs::remove_file(incomplete_file(ws));
      let _ = std::fs::remove_file(made_from_file(ws));
      // What `nv git add` said of them is spent with them.
      let _ = std::fs::remove_file(ws.root.join(META).join("git-settled"));
      Ok(())
    }
  }
}

/// The commit a pull with --rebase stopped at and the files it held out of it, as the file says:
/// to `nv git`, unmerged until they are added, as at Git's rebase stopped there.
pub fn stopped_at(root: &Path) -> Option<(Id, Vec<Vec<u8>>)> {
  let text = std::fs::read_to_string(root.join(META).join("incomplete")).ok()?;
  let mut lines = text.lines();
  let id = lines.next().and_then(crate::unhex).and_then(|b| <Id>::try_from(b.as_slice()).ok())?;
  Some((id, lines.map(|l| unnoted(l).into_bytes()).collect()))
}

fn made_from_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("incomplete-from")
}

/// Note which commit of this workspace's own each commit a sync put on the tip was made from,
/// for a settling to give the earlier ones their versions of the files it settles.
pub(crate) fn set_made_from(ws: &Workspace, pairs: &[(Id, Id)]) -> Result<()> {
  if pairs.is_empty() {
    let _ = std::fs::remove_file(made_from_file(ws));
    return Ok(());
  }
  crate::write_whole(&made_from_file(ws), pairs.iter().map(|(made, from)| format!("{} {}\n", hex(made), hex(from))).collect::<String>())
}

/// For each commit not pushed that a sync put on the tip, the files it changed that the sync
/// holds out of it until they are settled.
pub fn held_out(store: &mut Store, ws: &Workspace) -> Result<std::collections::HashMap<Id, Vec<String>>> {
  let left = unsettled(ws);
  let mut out = std::collections::HashMap::new();
  if left.is_empty() {
    return Ok(out);
  }
  for (made, from) in made_from(ws) {
    let paths: Vec<String> = Commit::load(store, &from)?
      .changes
      .iter()
      .map(|(path, _)| String::from_utf8_lossy(path).into_owned())
      .filter(|path| left.contains(path))
      .collect();
    if !paths.is_empty() {
      out.insert(made, paths);
    }
  }
  Ok(out)
}

fn made_from(ws: &Workspace) -> std::collections::HashMap<Id, Id> {
  let id = |text: &str| unhex(text).and_then(|b| <Id>::try_from(b.as_slice()).ok());
  std::fs::read_to_string(made_from_file(ws))
    .unwrap_or_default()
    .lines()
    .filter_map(|line| line.split_once(' ').and_then(|(made, from)| Some((id(made)?, id(from)?))))
    .collect()
}

/// The commit a settling is noted to complete, as noted: whether it still can is `incomplete`'s.
pub fn settles_into(root: &Path) -> Option<Id> {
  let text = std::fs::read_to_string(root.join(META).join("incomplete")).ok()?;
  text.lines().next().and_then(crate::unhex).and_then(|b| <Id>::try_from(b.as_slice()).ok())
}

/// A commit's header and trailers under another message: who wrote it stays, who commits it is
/// whoever does now.
fn reworded(rest: &[u8], message: &str, committer: &str) -> Vec<u8> {
  let said = String::from_utf8_lossy(rest).into_owned();
  let head = said.split_once("\n\n").map_or(said.as_str(), |(h, _)| h);
  let author = head.lines().find(|l| l.starts_with("author ")).unwrap_or_default();
  let new = format!("{author}\ncommitter {committer}\n\n{}\n", message.trim_end()).into_bytes();
  with_trailers(new, &settled_lines(rest))
}

/// For `nv commit` given no message: where a sync left files out of a commit of this workspace's
/// own and the files now differ from that commit's only in those, they complete it, under its
/// message, as `git rebase --continue` keeps the message of the commit that stopped. `Ok(None)`
/// where there is no such commit. Where other files changed too, the settled files complete it
/// all the same and the others stay as they are, changes not committed, named in what is returned
/// (sixteenth round: refused, and refused again with a message, nothing of nv's own went on).
/// `checked` where declared conditions passed on the files as they are: then the others make it
/// an error, since the commit would be of a state the conditions never ran on.
pub fn complete_settling(
  store: &mut Store,
  ws: &mut Workspace,
  author: &str,
  look: Look,
  reword: Option<(&str, &str)>,
  checked: bool,
) -> Result<Option<(Id, Vec<String>)>> {
  let Some((short, paths)) = incomplete(store, ws)? else { return Ok(None) };
  snapshot(store, ws, author, look)?;
  let state = ws.head.ok_or("nothing to commit")?;
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to) = (tree(store, ws.base)?, tree(store, Some(state))?);
  let whole = whole_since(store, Some(state), ws.base)?;
  let changes = crate::manifest::diff_keeping(store, from, to, &whole)?;
  // Committed apart already: `nv commit <dir> <message>` made the settling a commit of its own on
  // the one it was held out of, and nothing is left to complete. The commit the workspace is on is
  // what is returned (round 18: a commit given no message after it said it completed the one held
  // out of, and changed nothing).
  // Only where the commit made since has the files otherwise than the one held out of them: where
  // it has them as that one does, they were settled to what is there, and nothing was committed
  // apart (thirty-fourth round, F4: so said, and the commit held out of them was pushed empty).
  // Edited again since (seventy-second round, H): the note is spent all the same, and what changed
  // is a commit of its own, not one folded into the commit held out of under the one made apart.
  if let Some(base) = ws.base.filter(|base| *base != short)
    && committed_apart(store, base, short, &paths)?
  {
    set_incomplete(ws, None, &[])?;
    return Ok(changes.is_empty().then_some((base, Vec::new())));
  }
  let other: Vec<String> =
    changes.iter().filter(|(path, _)| !paths.contains(path)).map(|(path, _)| String::from_utf8_lossy(path).into_owned()).collect();
  if !other.is_empty() {
    // The conditions ran on the files as they are, these with them: the commit would be of a
    // state they never ran on (PR 46's review).
    if checked {
      return Err(format!(
        "the conditions passed with {} as they are, and the commit the settling completes would be without them: a state they never ran on. Commit with `--no-checks` to complete it all the same, those staying changes not committed, or put them back as they were and commit again",
        other.join(", ")
      ));
    }
    // What was staged (`nv git add`, `mv`, `rm`) goes in with the settled files, as at Git's rebase
    // stopped there; the rest stays as it is (dogfooding: a rename staged with the settling stayed
    // out, and the commit named the new name in a file it settled).
    let staged = staged_paths(&ws.root);
    let settled: Vec<Change> = changes.into_iter().filter(|(path, _)| paths.contains(path) || staged.contains(path)).collect();
    let other: Vec<String> = other.into_iter().filter(|path| !staged.contains(&path.as_bytes().to_vec())).collect();
    return Ok(complete_settling_staged(store, ws, settled, author, reword)?.map(|id| (id, other)));
  }
  // Nothing changed against the commit the sync made: the files held out were settled to what it has.
  let made =
    commit_state_with(store, ws, state, Vec::new(), author, reword, Completion { with_others: false, as_below: changes.is_empty() })?;
  Ok(made.map(|id| (id, Vec::new())))
}

/// Whether completing the commit a pull stopped at with `staged` would leave it with nothing in
/// it, so that it goes: every file held out settled to what the commit below has, and nothing
/// else added. Git's `commit` there has nothing to commit (mizchi/newvcs#4).
pub fn settling_empties(store: &mut Store, ws: &Workspace, staged: &[Change]) -> Result<bool> {
  let Some((short, paths)) = incomplete(store, ws)? else { return Ok(false) };
  if !staged.is_empty() || !Commit::load(store, &short)?.changes.is_empty() {
    return Ok(false);
  }
  let below = ws.base.map_or(Ok(None), |id| root_of(store, &id))?;
  for path in &paths {
    let Ok(Some((mode, bytes))) = stored_at(ws, path) else { return Ok(false) };
    let there = match below {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    };
    if !there.is_some_and(|e| e.mode == mode && e.id == crate::store::object_id(Kind::Blob, &bytes)) {
      return Ok(false);
    }
  }
  Ok(true)
}

/// `complete_settling` for `nv git commit` and `git rebase --continue`: what the index has, the
/// commit's files with `staged` on them, completes the commit the sync held files out of, and
/// nothing else on disk goes in; it stays as it is, a change not committed. `Ok(None)` where there
/// is no such commit; an error that names them where a file held out of it is not among `staged`.
pub fn complete_settling_staged(
  store: &mut Store,
  ws: &mut Workspace,
  staged: Vec<Change>,
  author: &str,
  reword: Option<(&str, &str)>,
) -> Result<Option<Id>> {
  let Some((_, paths)) = incomplete(store, ws)? else { return Ok(None) };
  // Settled to what the commit below already has (the other writer's version), a file stages
  // nothing, and is settled all the same, as `git add` settles a path whatever it holds (seventh
  // pass: refused as not added, the pull could not be gone on from with Git's verbs).
  let below = ws.base.map_or(Ok(None), |id| root_of(store, &id))?;
  let mut as_below = std::collections::HashSet::new();
  let (mut eols, modes) = (Eols::of_workspace(&ws.root, &ws.store), modes_trusted(&ws.root));
  for path in &paths {
    let Ok(Some((mode, bytes))) = content_at(&ws.root, path) else { continue };
    let marked = crate::drivers::holds_a_marker(&ws.root, path, &bytes);
    let there = match below {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    };
    // As it would be recorded: a file its rules store with LF is the commit's in CRLF on disk
    // (PR 46's review: refused as not added beside another edit).
    let same = there.is_some_and(|e| {
      (e.mode == mode && e.id == crate::store::object_id(Kind::Blob, &bytes))
        || recorded_as(&ws.root.join(to_path(path)), path, None, &mut eols, modes) == Some(e)
    });
    if !marked && same {
      as_below.insert(path.clone());
    }
  }
  let missing: Vec<String> = paths
    .iter()
    .filter(|p| !staged.iter().any(|(s, _)| s == *p) && !as_below.contains(*p))
    .map(|p| String::from_utf8_lossy(p).into_owned())
    .collect();
  if !missing.is_empty() {
    return Err(format!(
      "these were held out of the commit the pull stopped at, and are not added: {}. Settle them, `git add` them, and commit again",
      missing.join(", ")
    ));
  }
  // What is on disk, recorded; then the index's state on top of it, and what is on disk again on
  // top of that, so that the state is one recorded since the last commit.
  snapshot(store, ws, author, Look::Everywhere)?;
  let head = ws.head.ok_or("nothing to commit")?;
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let indexed = Commit { parents: ws.base.into_iter().collect(), rest: rest_of(author, "snapshot"), changes: staged }.store(store)?;
  let (on_disk, wanted) = (tree(store, Some(head))?, tree(store, Some(indexed))?);
  let forth = crate::manifest::diff(store, on_disk, wanted)?;
  let state = carry(store, head, forth, author)?;
  let back = crate::manifest::diff(store, wanted, on_disk)?;
  let now = if back.is_empty() { state } else { carry(store, state, back, author)? };
  // Stored before the workspace names it (second pass: killed between the two, the workspace
  // named a commit that was never written, and nothing could open it again).
  store.flush()?;
  ws.head = Some(now);
  ws.save()?;
  // Settled to what the commit below already has, with nothing else added: the commit is as it
  // was put on the tip, under the message given if one was (eighth pass: the message was
  // dropped), and the stop is over (Git drops a commit left empty by its settling; nv keeps it,
  // empty or with the rest of its changes).
  let made =
    commit_state_with(store, ws, state, Vec::new(), author, reword, Completion { with_others: true, as_below: !as_below.is_empty() })?;
  if made.is_some() && !as_below.is_empty() {
    let left: Vec<String> = unsettled(ws).into_iter().filter(|path| !as_below.contains(path.as_bytes())).collect();
    set_unsettled(ws, &left, &Default::default())?;
  }
  Ok(made)
}

/// The commit a settling completes, and the paths it was left without, while that commit is
/// still the last made here, not pushed, and no push of it may have landed unheard.
pub fn incomplete(store: &mut Store, ws: &Workspace) -> Result<Option<(Id, Vec<Vec<u8>>)>> {
  let Ok(text) = std::fs::read_to_string(incomplete_file(ws)) else { return Ok(None) };
  let mut lines = text.lines();
  let Some(id) = lines.next().and_then(crate::unhex).and_then(|b| <Id>::try_from(b.as_slice()).ok()) else { return Ok(None) };
  // One of the commits not pushed (a sync puts them on the tip one by one, and a clash is the
  // one's that changed the file); those after it are made again on top when it is completed.
  if carried_unheard(store, ws, &id)? || !pending(store, ws)?.iter().any(|(c, _)| *c == id) {
    return Ok(None);
  }
  Ok(Some((id, lines.map(|l| unnoted(l).into_bytes()).collect())))
}

/// Whether `id` is one of the commits a push not heard back from carried, which may be on the
/// ref. One made again on top of the ref by a sync since is not (fifteenth round: the commit the
/// sync stopped at was not taken for one to complete, and its settling outlived it).
fn carried_unheard(store: &mut Store, ws: &Workspace, id: &Id) -> Result<bool> {
  let Some((count, last)) = unheard_push(ws) else { return Ok(false) };
  let mut at = Some(last);
  for _ in 0..count {
    let Some(here) = at else { break };
    if here == *id {
      return Ok(true);
    }
    at = Commit::parents_of(store, &here)?.first().copied();
  }
  Ok(false)
}

/// The files a sync held out of a commit of this workspace's own that are settled on disk and not
/// yet in it: until that commit is completed, or the sync undone, as unfinished as markers. A push
/// would carry the commit without them, and a sync would put it on the tip so. One settled to what
/// the commit below has is among them: it is not in the commit either, and completing it may drop
/// the commit (mizchi/newvcs#5: left out, a push went through and ended the stop).
/// The commit a sync held files out of, where every one of them is settled on disk to what the
/// commit the workspace is on has (the ref's version, so to speak) and that commit has nothing else
/// in it: settling leaves it empty, and only dropping it goes on from there.
pub fn settled_to_nothing(store: &mut Store, ws: &Workspace) -> Result<Option<Id>> {
  let Some((short, paths)) = incomplete(store, ws)? else { return Ok(None) };
  if !Commit::load(store, &short)?.changes.is_empty() {
    return Ok(None);
  }
  let below = ws.base.map_or(Ok(None), |id| root_of(store, &id))?;
  let (mut eols, modes) = (Eols::of_workspace(&ws.root, &ws.store), modes_trusted(&ws.root));
  for path in &paths {
    let Ok(Some((mode, bytes))) = content_at(&ws.root, path) else { return Ok(None) };
    if crate::drivers::holds_a_marker(&ws.root, path, &bytes) {
      return Ok(None);
    }
    let there = match below {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    };
    let same = there.is_some_and(|e| {
      (e.mode == mode && e.id == crate::store::object_id(Kind::Blob, &bytes))
        || recorded_as(&ws.root.join(to_path(path)), path, None, &mut eols, modes) == Some(e)
    });
    if !same {
      return Ok(None);
    }
  }
  Ok(Some(short))
}

/// Whether `base`, made since `short`, has any of `paths` otherwise than `short` has them.
fn committed_apart(store: &mut Store, base: Id, short: Id, paths: &[Vec<u8>]) -> Result<bool> {
  let (base, short) = (root_of(store, &base)?, root_of(store, &short)?);
  for path in paths {
    let at = |store: &mut Store, root: Option<Id>| match root {
      Some(root) => crate::manifest::lookup(store, root, path),
      None => Ok(None),
    };
    if at(store, base)? != at(store, short)? {
      return Ok(true);
    }
  }
  Ok(false)
}

/// Whether every file a sync held out of `short`, a commit with something else in it, is settled
/// on disk to what `short` has already (the ref's version, as the sync put the commit on the tip):
/// settling leaves nothing to put in it, and it goes as it is (thirty-sixth round: beside Git, the
/// commit advised was refused by Git as empty, every time, and only undoing the sync went on).
fn settled_as_held(store: &mut Store, ws: &Workspace, short: Id, paths: &[Vec<u8>]) -> Result<bool> {
  if Commit::load(store, &short)?.changes.is_empty() {
    return Ok(false);
  }
  let held = root_of(store, &short)?;
  let (mut eols, modes) = (Eols::of_workspace(&ws.root, &ws.store), modes_trusted(&ws.root));
  for path in paths {
    let Ok(Some((mode, bytes))) = content_at(&ws.root, path) else { return Ok(false) };
    if crate::drivers::holds_a_marker(&ws.root, path, &bytes) {
      return Ok(false);
    }
    let there = match held {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    };
    let same = there.is_some_and(|e| {
      (e.mode == mode && e.id == crate::store::object_id(Kind::Blob, &bytes))
        || recorded_as(&ws.root.join(to_path(path)), path, None, &mut eols, modes) == Some(e)
    });
    if !same {
      return Ok(false);
    }
  }
  Ok(true)
}

pub fn settled_uncommitted(store: &mut Store, ws: &Workspace) -> Result<Vec<String>> {
  let Some((short, paths)) = incomplete(store, ws)? else { return Ok(Vec::new()) };
  if settled_as_held(store, ws, short, &paths)? {
    return Ok(Vec::new());
  }
  let (base, stopped) = (ws.base.map_or(Ok(None), |id| root_of(store, &id))?, root_of(store, &short)?);
  let at = |store: &mut Store, root: Option<Id>, path: &[u8]| match root {
    Some(root) => crate::manifest::lookup(store, root, path),
    None => Ok(None),
  };
  let mut out = Vec::new();
  for path in paths {
    // Committed since, apart (`nv commit` given a message): in a commit, if not in that one.
    if at(store, base, &path)? != at(store, stopped, &path)? {
      continue;
    }
    out.push(String::from_utf8_lossy(&path).into_owned());
  }
  Ok(out)
}

/// What `nv git` staged of `paths` is no longer staged.
fn let_go_of_staging(ws: &Workspace, paths: &[Vec<u8>]) -> Result<()> {
  let file = ws.root.join(META).join("git-staged");
  let Ok(text) = std::fs::read_to_string(&file) else { return Ok(()) };
  let gone: std::collections::HashSet<&[u8]> = paths.iter().map(Vec::as_slice).collect();
  let kept: String = text
    .lines()
    .filter(|line| line.split(' ').next().and_then(unhex).is_none_or(|path| !gone.contains(path.as_slice())))
    .map(|line| format!("{line}\n"))
    .collect();
  if kept != text {
    crate::write_whole(&file, kept)?;
  }
  Ok(())
}

/// The paths `nv git add` (or `rm`) staged apart from what the last commit has.
pub fn staged_paths(root: &Path) -> Vec<Vec<u8>> {
  std::fs::read_to_string(root.join(META).join("git-staged"))
    .unwrap_or_default()
    .lines()
    .filter_map(|line| line.split(' ').next().and_then(unhex))
    .collect()
}

/// Of the paths staged apart, those the index has otherwise than the commit the workspace is on:
/// one committed already (a completion killed before it cleared the staging) is staged no more.
pub fn staged_apart(store: &mut Store, ws: &Workspace) -> Result<Vec<Vec<u8>>> {
  let text = std::fs::read_to_string(ws.root.join(META).join("git-staged")).unwrap_or_default();
  let base = match ws.base {
    Some(base) => root_of(store, &base)?,
    None => None,
  };
  let mut out = Vec::new();
  for line in text.lines() {
    let mut fields = line.split(' ');
    let Some(path) = fields.next().and_then(unhex) else { continue };
    let staged = match (fields.next().and_then(|m| u32::from_str_radix(m, 8).ok()), fields.next().and_then(unhex)) {
      (Some(mode), Some(id)) => Id::try_from(id).ok().map(|id| Entry { mode, id }),
      _ => None,
    };
    let had = match base {
      Some(root) => crate::manifest::lookup(store, root, &path)?,
      None => None,
    };
    if had != staged {
      out.push(path);
    }
  }
  Ok(out)
}

/// The entries staged for these paths, as `nv git add` left them (`None` for a removal).
pub fn staged_entries(root: &Path, paths: &[Vec<u8>]) -> Vec<(Vec<u8>, Option<Entry>)> {
  let text = std::fs::read_to_string(root.join(META).join("git-staged")).unwrap_or_default();
  text
    .lines()
    .filter_map(|line| {
      let mut fields = line.split(' ');
      let path = fields.next().and_then(unhex)?;
      if !paths.contains(&path) {
        return None;
      }
      let entry = match (fields.next().and_then(|m| u32::from_str_radix(m, 8).ok()), fields.next().and_then(unhex)) {
        (Some(mode), Some(id)) => Id::try_from(id).ok().map(|id| Entry { mode, id }),
        _ => None,
      };
      Some((path, entry))
    })
    .collect()
}

/// Take these paths out of what `nv git add` staged: they are again as the last commit has them,
/// to the index, and what is on disk is a change not staged.
pub fn unstage(root: &Path, paths: &[Vec<u8>]) -> Result<()> {
  let file = root.join(META).join("git-staged");
  let Ok(text) = std::fs::read_to_string(&file) else { return Ok(()) };
  let kept: String = text
    .lines()
    .filter(|line| line.split(' ').next().and_then(unhex).is_none_or(|path| !paths.contains(&path)))
    .map(|line| format!("{line}\n"))
    .collect();
  crate::write_whole(&file, kept)
}

/// Note the files a sync left holding both versions between markers, and of what length each
/// one's markers are: `given` for those the sync has just written, as noted before for the rest.
/// The lengths are a file of their own, written first and removed last: a list of files with no
/// length for one of them says to ask the attributes, which may have changed since.
pub(crate) fn set_unsettled(ws: &Workspace, paths: &[String], given: &std::collections::HashMap<Vec<u8>, usize>) -> Result<()> {
  let lengths = unsettled_file(ws).with_file_name("conflicts-markers");
  if paths.is_empty() {
    let _ = std::fs::remove_file(unsettled_file(ws));
    let _ = std::fs::remove_file(lengths);
    let _ = std::fs::remove_file(sides_file(ws));
    return Ok(());
  }
  let before = all_markers_noted(&ws.root);
  let known: Vec<(&String, usize)> = paths.iter().filter_map(|p| Some((p, *given.get(p.as_bytes()).or_else(|| before.get(p))?))).collect();
  let lines = |of: &mut dyn Iterator<Item = (&String, usize)>| of.map(|(p, size)| format!("{}\t{size}\n", noted(p))).collect::<String>();
  // The lengths of the files to be listed and of those listed until now, then the list, then
  // the lengths of the listed alone: killed anywhere, a file that is listed has its length.
  // (Written without the files that leave the list first, a kill before the list was written
  // left such a file listed with no length: its markers, put back, were looked for at the
  // length the rules give now. A reviewer of the pull request.)
  let leaving = before.iter().filter(|(p, _)| !paths.contains(p)).map(|(p, size)| (p, *size));
  crate::write_whole(&lengths, lines(&mut known.iter().copied().chain(leaving)))?;
  crate::limits::die_at("unsettled-noted");
  crate::write_whole(&unsettled_file(ws), paths.iter().map(|p| noted(p) + "\n").collect::<String>())?;
  crate::write_whole(&lengths, lines(&mut known.iter().copied()))?;
  // The conflicts of the files no longer listed are let go of, last.
  let sides = conflicts_noted(ws);
  if sides.keys().any(|path| !paths.contains(path)) {
    write_conflicts(ws, sides.iter().filter(|(path, _)| paths.contains(path)))?;
  }
  Ok(())
}

fn sides_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("conflicts-sides")
}

/// The conflict noted for each file a sync left with both versions, listed or about to be.
fn conflicts_noted(ws: &Workspace) -> std::collections::BTreeMap<String, Id> {
  let text = std::fs::read_to_string(sides_file(ws)).unwrap_or_default();
  text
    .lines()
    .filter_map(|line| line.rsplit_once('\t'))
    .filter_map(|(path, id)| Some((unnoted(path), Id::try_from(unhex(id)?.as_slice()).ok()?)))
    .collect()
}

fn write_conflicts<'a>(ws: &Workspace, of: impl Iterator<Item = (&'a String, &'a Id)>) -> Result<()> {
  crate::write_whole(&sides_file(ws), of.map(|(path, id)| format!("{}\t{}\n", noted(path), hex(id))).collect::<String>())
}

/// Note the conflict each of `kept` stands for, before the list of files left with both
/// versions names them: killed in between, a conflict is noted for a file not listed, and let
/// go of by the next change of the list. The conflicts are in the store already.
pub(crate) fn note_conflicts(ws: &Workspace, kept: &[(Vec<u8>, Id)]) -> Result<()> {
  let mut all = conflicts_noted(ws);
  for (path, id) in kept {
    all.insert(String::from_utf8_lossy(path).into_owned(), *id);
  }
  write_conflicts(ws, all.iter())
}

/// What the file at `path`, left by a sync with both versions and still holding them, was merged
/// from (`docs/conflicts.md`). `None` for a file not left so, or settled, or left so before the
/// versions were kept.
pub fn conflict_of(store: &mut Store, ws: &Workspace, path: &[u8]) -> Result<Option<crate::conflict::Conflict>> {
  let Ok(path) = std::str::from_utf8(path) else { return Ok(None) };
  if !unsettled(ws).iter().any(|p| p == path) {
    return Ok(None);
  }
  match conflicts_noted(ws).get(path) {
    Some(id) => crate::conflict::Conflict::load(store, id).map(Some),
    None => Ok(None),
  }
}

/// The length of the markers of each file a sync left to settle, as noted with the files.
fn all_markers_noted(root: &Path) -> std::collections::HashMap<String, usize> {
  let noted = std::fs::read_to_string(root.join(META).join("conflicts-markers")).unwrap_or_default();
  noted.lines().filter_map(|line| line.rsplit_once('\t')).filter_map(|(path, size)| Some((unnoted(path), size.parse().ok()?))).collect()
}

/// The length of the markers a sync left `path` with, while it is one of the files left to settle.
pub fn markers_noted(root: &Path, path: &[u8]) -> Option<usize> {
  let path = std::str::from_utf8(path).ok()?;
  let listed = std::fs::read_to_string(root.join(META).join("conflicts")).ok()?;
  listed.lines().any(|line| unnoted(line) == path).then(|| all_markers_noted(root).get(path).copied())?
}

/// After a restore that moved the commit the workspace stands on: a file the state has, apart from
/// that commit, with a sync's markers in it is a file left to settle again (twenty-fourth round: a
/// mark made while a sync's markers were unsettled, restored after the settling, put the markers
/// back and the commit they were held out of, and the push went ahead). The files named.
pub fn unsettled_again(store: &mut Store, ws: &Workspace) -> Result<Vec<String>> {
  let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to) = (root(store, ws.base)?, root(store, ws.head)?);
  let mut found = Vec::new();
  for (path, entry) in crate::manifest::diff(store, from, to)? {
    // A link holds no marker, and is not followed: what it points at may be endless, or never
    // answer (a reviewer of the pull request: a link to `/dev/zero` grew without bound, one to a
    // FIFO waited for ever). Nor is a file beyond one.
    if entry.is_none_or(|entry| entry.is_dir() || entry.mode == crate::manifest::MODE_LINK) || link_on_the_way(&ws.root, &path).is_some() {
      continue;
    }
    let Ok(text) = String::from_utf8(path.clone()) else { continue };
    if read_regular(&ws.root.join(to_path(&path))).is_some_and(|bytes| crate::drivers::holds_a_marker(&ws.root, &path, &bytes)) {
      found.push(text);
    }
  }
  if !found.is_empty() {
    let mut all = unsettled(ws);
    all.extend(found.iter().filter(|path| !all.contains(path)).cloned().collect::<Vec<_>>());
    set_unsettled(ws, &all, &Default::default())?;
  }
  Ok(found)
}

/// The files a sync left for someone to settle that still hold its markers.
/// A file that no longer does is settled, and forgotten here.
/// The paths noted as left with both versions, whatever their files hold now: nothing written.
pub(crate) fn unsettled_listed(ws: &Workspace) -> Vec<String> {
  std::fs::read_to_string(unsettled_file(ws)).unwrap_or_default().lines().map(unnoted).collect()
}

pub fn unsettled(ws: &Workspace) -> Vec<String> {
  let listed = std::fs::read_to_string(unsettled_file(ws)).unwrap_or_default();
  let marked = |path: &&str| {
    link_on_the_way(&ws.root, path.as_bytes()).is_none()
      && read_regular(&ws.root.join(path)).is_some_and(|bytes| crate::drivers::holds_a_marker(&ws.root, path.as_bytes(), &bytes))
  };
  let left: Vec<String> = listed.lines().map(unnoted).filter(|p| marked(&p.as_str())).collect();
  // Only where a file listed is settled: with nothing listed, what a sync cut short noted before
  // it listed its files (the markers' lengths, what each was merged from) is the finishing sync's,
  // not let go of by a look (ninety-ninth round: a commit refused for the cut sync took the notes
  // away, and the finishing sync then kept nothing of what the file was merged from).
  if left.len() != listed.lines().count() {
    let _ = set_unsettled(ws, &left, &Default::default());
  }
  left
}

fn mark_file(ws: &Workspace, name: &str) -> PathBuf {
  ws.root.join(META).join("marks").join(name)
}

/// Record what is on disk and give that state a name, taking the name from
/// whatever state had it before.
/// The name of what the last undo of a catching-up recorded of the files before it wrote over them.
pub const BEFORE_UNDO: &str = "before-undo";

pub fn mark(store: &mut Store, ws: &mut Workspace, name: &str, author: &str, look: Look) -> Result<Id> {
  mark_name(name)?;
  snapshot(store, ws, author, look)?;
  let id = ws.head.ok_or("there is nothing to name yet")?;
  let file = mark_file(ws, name);
  std::fs::create_dir_all(file.parent().expect("under .nv")).map_err(|e| e.to_string())?;
  // A name is somewhere to go back to: the state it names on the disk before the name is.
  store.durable()?;
  crate::write_whole(&file, hex(&id))?;
  ws.log(&format!("mark:{name}"), &id)?;
  Ok(id)
}

/// Whether `name` can name a state: refused before anything is noted or recorded.
pub fn mark_name(name: &str) -> Result<()> {
  let plain = !name.is_empty()
    && name.len() <= 64
    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    && !name.starts_with('.');
  // Names nv gives, in any case: a file system that folds case takes `BEFORE-UNDO` for the same file.
  // Six hex digits or more is what `restore` takes for the start of an id: as a name, it would
  // stand for a state it never named (fifty-fourth round).
  if name.len() >= 6 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
    return Err(format!("`{name}` cannot be a name: six hex digits or more is taken for the start of a state's id"));
  }
  // The states a check passed are named so (`nv check`): a mark of the name would be written over
  // by the next check that passes, unsaid (ninety-ninth round).
  if name.len() > 11 && name.as_bytes()[..11].eq_ignore_ascii_case(b"checkpoint-") {
    return Err(format!("`{name}` cannot be a name: `checkpoint-<name>` names the state a check passed, and the next check writes it"));
  }
  if !plain || ["base", "pushed", "before-sync", BEFORE_UNDO].iter().any(|kept| kept.eq_ignore_ascii_case(name)) {
    return Err(format!(
      "`{name}` cannot be a name: letters, digits, `-`, `_` and `.` only, up to 64, and it may not begin with `.`; nor `base`, `pushed`, `before-sync` or `{BEFORE_UNDO}`"
    ));
  }
  Ok(())
}

/// Give a state already recorded a name, as `mark` does for the state it records.
pub fn name_state(ws: &Workspace, name: &str, id: &Id) -> Result<()> {
  let file = mark_file(ws, name);
  std::fs::create_dir_all(file.parent().expect("under .nv")).map_err(|e| e.to_string())?;
  crate::write_whole(&file, hex(id))?;
  ws.log(&format!("mark:{name}"), id)
}

/// Whether `spec` could name a state, by what it is and the names given with `mark`, before a
/// command does anything (seventy-eighth round: `nv since <dir> nosuch` took in Git's commits,
/// made a branch in Git and wrote files, and then said the name was none). What it names is
/// `state_named`'s to say: a `~N` or an id may stand for nothing.
pub fn state_name_could_be(ws: &Workspace, spec: &str) -> Result<()> {
  if ["base", "before-sync", "pushed"].contains(&spec) || mark_file(ws, spec).is_file() {
    return Ok(());
  }
  let count = |n: &str| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && (n == "0" || !n.starts_with('0'));
  if spec.strip_prefix('~').is_some_and(count) {
    return Ok(());
  }
  if !spec.is_empty() && spec.bytes().all(|b| b.is_ascii_hexdigit()) {
    if spec.len() < 6 {
      return Err(format!("`{spec}` is too short to name a recorded state by its id: give at least six characters"));
    }
    return Ok(());
  }
  Err(format!("`{spec}` is not a name given with `nv mark`, `base`, `pushed`, `~N`, or the start of a recorded state's id"))
}

/// A recorded state by what someone would call it: a name given with
/// `mark`, `base` for the last published commit, `~N` for the Nth snapshot
/// or commit before the latest, or the start of an id.
pub fn state_named(store: &mut Store, ws: &Workspace, spec: &str) -> Result<Id> {
  let parse = |text: &str| unhex(text.trim()).and_then(|b| Id::try_from(b).ok());
  if spec == "base" {
    return ws.base.ok_or_else(|| "nothing has been published yet".to_string());
  }
  if spec == "before-sync" {
    return Standing::kept(ws).and_then(|was| was.head).ok_or_else(|| Standing::none_to_undo(ws));
  }
  if spec == "pushed" {
    // What a push landed is pushed, though the workspace has not caught up with it: setting the
    // work aside keeps it.
    if let Some(landed) = landed_unseen(store, ws)? {
      return Ok(landed);
    }
    // For a workspace that has not seen the ref, the commit it was made at: where it goes to set its work aside.
    return ws
      .pushed
      .or(ws.start)
      .ok_or_else(|| "this workspace has not pushed to or synced with a server, and was not made at a commit".to_string());
  }
  if let Some(id) = std::fs::read_to_string(mark_file(ws, spec)).ok().and_then(|text| parse(&text)) {
    return Ok(id);
  }
  let logged: Vec<(String, String)> = ws.operations().into_iter().map(|(_, what, id)| (what, id)).collect();
  // `~N`: N recorded states back from where the workspace is, snapshots and commits alike.
  // The states this workspace recorded, newest first, and behind the oldest of them the commits it was made on.
  // Digits alone, and no zero before others: `parse` takes `+1` and `01` for 1 (sixty-seventh round).
  let count = |n: &str| {
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) && (n == "0" || !n.starts_with('0'))).then(|| n.parse::<usize>().ok()).flatten()
  };
  if let Some(back) = spec.strip_prefix('~').and_then(count) {
    let states: Vec<&String> = logged.iter().filter(|(what, _)| what == "snapshot" || what == "commit").map(|(_, id)| id).collect();
    if let Some(at) = states.len().checked_sub(back + 1) {
      return parse(states[at]).ok_or_else(|| "the log of operations is damaged".to_string());
    }
    let mut at = match states.first() {
      Some(oldest) => parse(oldest).ok_or_else(|| "the log of operations is damaged".to_string())?,
      None => ws.head.ok_or_else(|| "nothing has been recorded yet".to_string())?,
    };
    for _ in 0..back + 1 - states.len().max(1) {
      at = Commit::parents_of(store, &at)?.first().copied().ok_or_else(|| format!("there are not {back} states before this one"))?;
    }
    return Ok(at);
  }
  let hexish = spec.len() >= 6 && spec.bytes().all(|b| b.is_ascii_hexdigit());
  // And what a restore cut short went to, which its refusal names.
  let cut = cut_short(ws).map(|cut| hex(&cut.target));
  // And what `base` and `pushed` name, by their ids too (fifteenth round: a checkout of part of a
  // tree refused the id of the commit it was made at, which `base` named).
  let named: Vec<String> = [ws.base, ws.pushed.or(ws.start)].iter().flatten().map(|id| hex(id)).collect();
  let mut found: Vec<&String> = logged
    .iter()
    .map(|(_, id)| id)
    .chain(cut.as_ref())
    .chain(&named)
    .filter(|id| hexish && id.starts_with(&spec.to_ascii_lowercase()))
    .collect();
  found.sort();
  found.dedup();
  match found[..] {
    [one] => parse(one).ok_or_else(|| "the log of operations is damaged".to_string()),
    [] if spec.bytes().all(|b| b.is_ascii_hexdigit()) && spec.len() < 6 => {
      Err(format!("`{spec}` is too short to name a recorded state by its id: give at least six characters"))
    }
    [] => Err(format!("`{spec}` is not a name given with `nv mark`, `base`, `pushed`, `~N`, or the start of a recorded state's id")),
    _ => Err(format!("`{spec}` is the start of {} ids", found.len())),
  }
}

/// The paths that differ between a recorded state and the files now, with
/// `A`, `M` or `D` for what happened to each since.
pub fn since(store: &mut Store, ws: &Workspace, state: Id, look: Look) -> Result<Vec<(Vec<u8>, char)>> {
  let from = root_of(store, &state)?;
  let to = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  // What that state had, for every path that has changed since: recorded changes first, then the files.
  let mut then: std::collections::BTreeMap<Vec<u8>, Option<Entry>> = std::collections::BTreeMap::new();
  let mut now: std::collections::BTreeMap<Vec<u8>, Option<Entry>> = std::collections::BTreeMap::new();
  for (path, entry) in crate::manifest::diff(store, from, to)? {
    let was = match from {
      Some(root) => crate::manifest::lookup(store, root, &path)?,
      None => None,
    };
    // A directory there is no file of that state's, unless the change sets a directory whole
    // (twentieth round: a path that was a directory at the mark and a file since was listed as
    // removed, or changed, though the mark had no file there).
    let was = was.filter(|was| !was.is_dir() || entry.is_some_and(|entry| entry.is_dir()));
    then.insert(path.clone(), was);
    now.insert(path, entry);
  }
  // With what stands where a directory of a reported path was, as a snapshot takes it (sixty-fifth
  // round: `since --recorded` listed the reported removal alone).
  let made = if look == Look::Everywhere { Vec::new() } else { ws.reported_made_files() };
  let mut found = status_also(ws, look, &made)?.0;
  // A file Git tracks all along, written again where the rules leave it out, as a snapshot takes
  // it in (eighty-fifth round: said removed, and published as changed).
  let back = tracked_though_left_out(store, ws, &found)?;
  found.extend(back);
  // What a snapshot added that Git does not track and the rules now leave out is gone from what the
  // next snapshot records, and so from here (thirty-ninth round: it was unchanged until a snapshot
  // let go of it, and removed after, with no file touched).
  let left_out = if ws.head != ws.base && rules_may_have_moved(ws, &found) { left_out_untracked(store, ws)? } else { Vec::new() };
  for (path, new, old) in found {
    then.entry(path.clone()).or_insert(old);
    now.insert(path, new.map(|(mode, bytes)| Entry { mode, id: object_id(Kind::Blob, &bytes) }));
  }
  for (path, _) in left_out {
    if !then.contains_key(&path) {
      let was = match from {
        Some(root) => crate::manifest::lookup(store, root, &path)?.filter(|was| !was.is_dir()),
        None => None,
      };
      then.insert(path.clone(), was);
    }
    now.insert(path, None);
  }
  // Against the commit, a file Git's index lets go of and its rules leave out is gone: `nv commit`
  // publishes its removal (thirty-first round: it was not listed).
  if ws.base == Some(state) {
    for path in crate::colocated::dropped_in_git(ws)? {
      let was = match from {
        Some(root) => crate::manifest::lookup(store, root, &path)?.filter(|was| !was.is_dir()),
        None => None,
      };
      if was.is_some() {
        then.entry(path.clone()).or_insert(was);
        now.insert(path, None);
      }
    }
  }
  // Against the commit, a file Git takes for the commit's (a clean filter) is not a difference.
  let same = if ws.base == Some(state) { crate::colocated::SameToGit::of(&ws.root) } else { Default::default() };
  let mut out = Vec::new();
  for (path, was) in then {
    match (was, now.get(&path).copied().flatten()) {
      (a, b) if a == b => {}
      (a, b) if same.same(&path, b, a) => {}
      (None, _) => out.push((path, 'A')),
      (_, None) => out.push((path, 'D')),
      _ => out.push((path, 'M')),
    }
  }
  Ok(out)
}

/// Turn the snapshots since the last published commit back into plain
/// differences from it. The files are not touched and the snapshots stay in
/// the store, to be gone back to by id or by name. For a view of the
/// workspace that has no notion of snapshots, such as Git's.
pub fn fold(store: &mut Store, ws: &mut Workspace) -> Result<()> {
  lost_to_a_crash(store, ws)?;
  if ws.head == ws.base {
    return half_unfolded(store, ws);
  }
  // What the snapshots held is, from here on, a difference between the files and the commit
  // like any other: a command that trusts reported writes is told of those paths again.
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  // (Not told, a commit made in Git's terms of part of them left the rest recorded nowhere, and
  // `nv commit --recorded` found nothing to commit: dogfooding.)
  let (from, to) = (tree(store, ws.base)?, tree(store, ws.head)?);
  let held: Vec<Vec<u8>> = crate::manifest::diff(store, from, to)?.into_iter().map(|(path, _)| path).collect();
  ws.note(&held)?;
  // Where the snapshots were, so that nv's own commands find them again: a look in Git's terms
  // is not to change what a later `nv commit` publishes.
  if let Some(head) = ws.head {
    let base = ws.base.map_or("-".to_string(), |base| hex(&base));
    crate::write_whole(&ws.root.join(META).join("folded"), format!("{} {base}\n", hex(&head)))?;
  }
  let base = ws.base;
  move_head(store, ws, base)
}

/// Snapshots set aside, whose taking up again (`unfold`) was killed after the index and before the
/// head: the index has the snapshots' entries of the paths they held, under a head that is the
/// commit, where a look in Git's terms takes the index for HEAD (ninetieth round: a staged file
/// showed as committed, and `commit -am` left it out and hid it). Those entries are put back as the
/// commit has them, to be looked at; the note stays, for nv's own commands to take them up again.
/// Nothing is written where the index already says what the commit has.
fn half_unfolded(store: &mut Store, ws: &Workspace) -> Result<()> {
  let Ok(text) = std::fs::read_to_string(ws.root.join(META).join("folded")) else { return Ok(()) };
  let mut words = text.split_whitespace();
  let id = |word: Option<&str>| word.and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok());
  let (aside, from) = (id(words.next()), words.next().map(|word| if word == "-" { None } else { id(Some(word)) }));
  let (Some(aside), Some(from)) = (aside, from) else { return Ok(()) };
  if from != ws.base || !store.contains(&aside) {
    return Ok(());
  }
  let base = match ws.base {
    Some(base) => root_of(store, &base)?,
    None => None,
  };
  let set_aside = root_of(store, &aside)?;
  let mut index = ws.load_index();
  let mut changed = false;
  for (path, _) in crate::manifest::diff(store, base, set_aside)? {
    if !crate::manifest::in_view(&ws.prefixes, &path, true) {
      continue;
    }
    // A file's entry, or none: the index holds files, and a directory the commit has where the
    // snapshots have a file is its files, each a path of the diff (ninety-first round: the
    // directory's own entry was put in the index under its name, and `commit -am` published the
    // file that had taken its place).
    let committed = base.map_or(Ok(None), |at| crate::manifest::lookup(store, at, &path))?.filter(|entry| !entry.is_dir());
    if index.get(&path).map(|known| known.entry) == committed {
      continue;
    }
    changed = true;
    match committed {
      Some(entry) => index.insert(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 }),
      None => index.remove(&path),
    }
  }
  if changed {
    index.save()?;
  }
  Ok(())
}

/// The last operation the workspace's log has whole, read from its end.
fn last_operation(root: &Path) -> Option<(String, String)> {
  use std::io::{Read, Seek, SeekFrom};
  let mut file = std::fs::File::open(root.join(META).join("oplog")).ok()?;
  let len = file.metadata().ok()?.len();
  file.seek(SeekFrom::Start(len.saturating_sub(512))).ok()?;
  let mut tail = String::new();
  file.read_to_string(&mut tail).ok()?;
  // A line torn by a kill names nothing; the whole one before it is the last.
  let whole = tail.strip_suffix('\n')?;
  let line = whole.rsplit('\n').next()?;
  let mut fields = line.split(' ');
  let (_, what, id) = (fields.next()?.parse::<u128>().ok()?, fields.next()?, fields.next()?);
  (fields.next().is_none() && id.len() == 64).then(|| (what.to_string(), id.to_string()))
}

/// A commit killed after its log said it was made, and before the workspace was moved onto it,
/// is finished: the log names it as this workspace's commit, and the next commit or restore took
/// it for nothing (fifty-first round: a later commit published on the old base, and the commit
/// the log named never reached history; a restore to it published it as a side effect). Only the
/// commit that was being made: one whose parent is where the workspace stands and whose files are
/// its head's, the snapshot the commit was made of. Beside Git, Git's commit says.
fn commit_killed_finished(store: &mut Store, ws: &mut Workspace) -> Result<()> {
  let Some((what, made)) = last_operation(&ws.root) else { return Ok(()) };
  let Some(made) = unhex(&made).and_then(|bytes| Id::try_from(bytes).ok()).filter(|_| what == "commit") else { return Ok(()) };
  if Some(made) == ws.base || !store.contains(&made) || crate::colocated::shared(&ws.root) {
    return Ok(());
  }
  if std::fs::read_to_string(ws.root.join(META).join(COMMIT_DONE)).is_ok_and(|done| done.trim() == hex(&made)) {
    return Ok(());
  }
  let commit = Commit::load(store, &made)?;
  if commit.parents != ws.base.into_iter().collect::<Vec<_>>() {
    return Ok(());
  }
  let head = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  // Or the snapshots a look in Git's terms set aside, as `nv git commit` sets them aside before
  // it commits: where nothing has moved since, the commit was made of them. Finished only by nv's
  // own commands, which take them up again, it was HEAD behind the back of every `nv git` command
  // after the kill, and the next push published a commit the writer had seen undone (eighty-ninth
  // round: the file unstaged and removed, then committed and published all the same).
  let noted = ws.root.join(META).join("folded");
  let set_aside = match std::fs::read_to_string(&noted) {
    Ok(text) if ws.head == ws.base => {
      let mut words = text.split_whitespace();
      let id = |word: Option<&str>| word.and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok());
      let (aside, from) = (id(words.next()), words.next().map(|word| if word == "-" { None } else { id(Some(word)) }));
      match (aside, from) {
        (Some(aside), Some(from)) if from == ws.base && store.contains(&aside) => Some(root_of(store, &aside)?),
        _ => None,
      }
    }
    _ => None,
  };
  let made_root = root_of(store, &made)?;
  if made_root != head && Some(made_root) != set_aside {
    return Ok(());
  }
  // Made of everything recorded, it took in what was staged: spent, as the commit would have
  // spent it (eighty-sixth round). A commit the conditions' runner made behind writes stages
  // nothing and spends nothing.
  if !crate::checks::committed_by_runner(&ws.root, &made) {
    spend_staging(ws)?;
  }
  // Set aside, the snapshots' files left the index with them: they come back as the commit has
  // them, the index first, as `unfold` takes them up (the files did not move).
  if set_aside.is_some() && made_root != head {
    let mut index = ws.load_index();
    for (path, entry) in crate::manifest::diff(store, head, made_root)? {
      if !crate::manifest::in_view(&ws.prefixes, &path, true) {
        continue;
      }
      match entry {
        Some(entry) => index.insert(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 }),
        None => index.remove(&path),
      }
    }
    index.save()?;
  }
  (ws.base, ws.head) = (Some(made), Some(made));
  ws.save()?;
  // What was set aside is in the commit now: nothing is to be taken up again.
  if set_aside.is_some() {
    let _ = std::fs::remove_file(&noted);
  }
  Ok(())
}

/// What `nv git` staged that neither the files nor the head have, kept as a state of its own and
/// logged, before the staging is let go: none where there is nothing such.
pub fn keep_staged(store: &mut Store, ws: &Workspace, author: &str) -> Result<Option<Id>> {
  let paths = staged_paths(&ws.root);
  if paths.is_empty() {
    return Ok(None);
  }
  let head = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  let mut only = false;
  for (path, entry) in staged_entries(&ws.root, &paths) {
    let Some(entry) = entry.filter(|e| !e.is_dir()) else { continue };
    let in_head = head.map_or(Ok(None), |at| crate::manifest::lookup(store, at, &path))?;
    let on_disk = content_at(&ws.root, &path).ok().flatten().map(|(mode, bytes)| (mode, crate::store::object_id(Kind::Blob, &bytes)));
    if in_head != Some(entry) && on_disk != Some((entry.mode, entry.id)) {
      only = true;
    }
  }
  if !only {
    return Ok(None);
  }
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
  let rest = format!(
    "author {author} {now} +0000\ncommitter {author} {now} +0000\n\nwhat was staged, let go by a commit that found nothing to commit\n"
  );
  let kept =
    Commit { parents: ws.head.into_iter().collect(), rest: rest.into_bytes(), changes: staged_entries(&ws.root, &paths) }.store(store)?;
  root_of(store, &kept)?;
  store.flush()?;
  ws.log("unstaged", &kept)?;
  Ok(Some(kept))
}

/// What `nv git` staged against the commit the workspace was on, gone with a commit that took it in.
fn spend_staging(ws: &Workspace) -> Result<()> {
  match std::fs::remove_file(ws.root.join(META).join("git-staged")) {
    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("cannot remove what was staged: {e}")),
    _ => Ok(()),
  }
}

/// A machine that went down may have kept the workspace's file and lost the store's records it
/// names: snapshots are not synced, so that recording stays cheap (`formal/crash`). Such a
/// workspace goes back to the last commit, which a commit makes durable before it is named, with
/// what is on disk a change still to be recorded: what is lost is the snapshots since, never a
/// file. So does one whose file was left empty and taken from the copy kept at its last commit.
/// The index goes first, since it may say a file is a content the store lost.
pub fn lost_to_a_crash(store: &mut Store, ws: &mut Workspace) -> Result<()> {
  commit_killed_finished(store, ws)?;
  ahead_finished(ws)?;
  let missing = |store: &Store, id: Option<Id>| id.is_some_and(|id| !store.contains(&id));
  let gone = missing(store, ws.head) || missing(store, ws.base);
  // A file system that keeps writes in no order (APFS) may have kept the index's log and lost the
  // workspace's file that named the snapshot it was written for: what the index says a file holds
  // is then not what the head has.
  if !gone && !ws.fell_back && !Index::of_another_boot(&ws.root.join(META)) {
    return Ok(());
  }
  let lost = ws.head.or(ws.base);
  // A commit is durable before anything names it: a machine that goes down loses snapshots, never
  // the commit a workspace stands on. Gone, the store was put back from a copy or cut by hand.
  let put_back = missing(store, ws.base);
  if gone {
    // The newest commit the workspace's log names that the store still has: a commit of its own,
    // one a sync or a push stood it on. Then the ref as last seen, and where it was made (sixty-sixth
    // round: a store cut back to before the second commit left the workspace at no commit, its
    // first commit there all the same).
    let logged = || {
      ws.operations()
        .into_iter()
        .rev()
        .filter(|(_, what, _)| matches!(what.as_str(), "commit" | "sync" | "landed" | "pushed"))
        .filter_map(|(_, _, id)| unhex(&id).and_then(|bytes| Id::try_from(bytes).ok()))
        .find(|id| store.contains(id))
    };
    let base = if missing(store, ws.base) {
      logged().or_else(|| [ws.pushed, ws.start].into_iter().flatten().find(|id| store.contains(id)))
    } else {
      ws.base
    };
    (ws.base, ws.head) = (base, base);
  }
  // The index was written for a head after the one the workspace is at now: what it says a file
  // holds may be a snapshot's, or a content the store lost, and a file it calls unchanged an
  // edit. It is made the head's again, every entry one to look at; what Git sees tracked is
  // what the head has.
  let mut want: std::collections::BTreeMap<Vec<u8>, Entry> = std::collections::BTreeMap::new();
  if let Some(root) = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  } {
    crate::manifest::walk(store, root, &[], &mut |path, entry| {
      want.insert(path.to_vec(), entry);
      Ok(())
    })?;
  }
  let mut index = Index::open(&ws.root.join(META));
  for (path, indexed) in index.entries() {
    match want.remove(&path) {
      Some(entry) => index.insert(path, Indexed { entry, size: indexed.size, mtime: 0, ctime: 0 }),
      None => index.remove(&path),
    }
  }
  for (path, entry) in want {
    index.insert(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 });
  }
  index.save()?;
  ws.fell_back = false;
  ws.save_durable()?;
  if gone {
    let why = if put_back {
      "the store was put back from a copy, or cut, under the workspace (a machine that goes down never loses a commit something names): what a sync wrote since is on disk as this workspace's own change, and a commit of it takes back what others did. Look at `nv status` before committing"
    } else {
      "the machine went down before what was recorded reached the disk"
    };
    eprintln!(
      "nv: this workspace stood at {}, which is not in the store: {why}. It is at {} again, the last commit kept, and what is on disk is a change still to be recorded.",
      lost.map_or("-".to_string(), |id| hex(&id)[..12].to_string()),
      ws.head.map_or("no commit".to_string(), |id| hex(&id)[..12].to_string())
    );
    // Said before anything is done with it: what the command was to publish or write over may be
    // what others did. Run again, it goes on from where the workspace now stands.
    if put_back {
      return Err("nothing was done: run the command again to go on from there".to_string());
    }
  }
  Ok(())
}

/// Undo `fold`, for a command of nv's own: the workspace is again on the snapshots it had before
/// a look in Git's terms set them aside, provided nothing was committed there in between.
pub fn unfold(store: &mut Store, ws: &mut Workspace) -> Result<()> {
  lost_to_a_crash(store, ws)?;
  let noted = ws.root.join(META).join("folded");
  let Ok(text) = std::fs::read_to_string(&noted) else { return Ok(()) };
  let mut words = text.split_whitespace();
  let id = |word: Option<&str>| word.and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok());
  let (head, base) = (id(words.next()), words.clone().next().map(|word| if word == "-" { None } else { id(Some(word)) }));
  // `base` is `Some(None)` where the snapshots were before any commit.
  if let (Some(head), Some(base)) = (head, base)
    && ws.base == base
    && ws.head == base
    && store.contains(&head)
  {
    // The index first, then where the workspace stands, in one write: the head on the snapshots,
    // the base where it was. Written as two, a kill between them left the snapshots as the
    // workspace's commit, and the next push published what nobody had committed.
    let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
    let (from, to) = (tree(store, ws.head)?, tree(store, Some(head))?);
    let mut index = ws.load_index();
    for (path, entry) in crate::manifest::diff(store, from, to)? {
      // A path outside the view has no file here, and no entry in the index: entered, the next
      // look took it for one removed (forty-third round: `nv.links`, changed by a link in a view).
      if !crate::manifest::in_view(&ws.prefixes, &path, true) {
        continue;
      }
      match entry {
        // Known to be this entry in the snapshot; whether the file still is, is for the next look to say.
        Some(entry) => index.insert(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 }),
        None => index.remove(&path),
      }
    }
    index.save()?;
    crate::limits::die_at("unfold-index-saved");
    ws.head = Some(head);
    ws.save()?;
  }
  let _ = std::fs::remove_file(noted);
  Ok(())
}

/// A workspace with no commit yet, and a store of its own inside it: what
/// `git init` makes.
pub fn init(root: &Path) -> Result<Workspace> {
  let meta = root.join(META);
  std::fs::create_dir_all(&meta).map_err(|e| format!("cannot create {}: {e}", meta.display()))?;
  drop(Store::create(&meta.join("store"))?);
  let store = std::fs::canonicalize(meta.join("store")).map_err(|e| e.to_string())?;
  let ws = Workspace {
    published: Default::default(),
    fell_back: false,
    root: root.to_path_buf(),
    store,
    base: None,
    head: None,
    prefixes: Vec::new(),
    remote: None,
    remote_ref: None,
    pushed: None,
    start: None,
    seq: 0,
    seen_above: None,
    cut_wrote: Default::default(),
    cut_around: None,
  };
  ws.save()?;
  rules_unnoted(&ws);
  Ok(ws)
}

/// Commit the differences `select` picks, and only those, with `rest` as the
/// commit's author, committer and message. The others stay differences.
/// `None` when nothing was picked and an empty commit was not asked for.
pub fn commit_selected(
  store: &mut Store,
  ws: &mut Workspace,
  rest: Vec<u8>,
  select: &dyn Fn(&Difference) -> bool,
  allow_empty: bool,
) -> Result<Option<Id>> {
  let began = now_nanos();
  let (found, looked) = status(ws, Look::Everywhere)?;
  let in_flux: std::collections::HashSet<&[u8]> = looked.in_flux.iter().map(Vec::as_slice).collect();
  let chosen: Vec<Difference> = found.into_iter().filter(|d| select(d)).collect();
  if chosen.is_empty() && !allow_empty {
    return Ok(None);
  }
  let mut index = ws.load_index();
  let mut changes: Vec<Change> = Vec::with_capacity(chosen.len());
  for (path, new, old) in chosen {
    match new {
      Some((mode, bytes)) => {
        let entry = Entry { mode, id: store.put(Kind::Blob, &bytes, old.map(|o| o.id))? };
        index.insert(path.clone(), noted_unless_in_flux(indexed_after(&ws.root.join(to_path(&path)), entry, began), &in_flux, &path));
        changes.push((path, Some(entry)));
      }
      None => {
        index.remove(&path);
        changes.push((path, None));
      }
    }
  }
  let id = Commit { parents: ws.head.into_iter().collect(), rest, changes }.store(store)?;
  root_of(store, &id)?;
  ws.log_commits(store, &[id])?;
  (ws.base, ws.head) = (Some(id), Some(id));
  ws.save()?;
  index.save()?;
  Ok(Some(id))
}

/// Commit exactly `changes`, whatever is on disk. The files stay as they
/// are, so a file that differs from what was committed shows as a
/// difference afterwards. This is what committing from an index is.
pub fn commit_entries(store: &mut Store, ws: &mut Workspace, rest: Vec<u8>, changes: Vec<Change>, merged: Option<Id>) -> Result<Id> {
  commit_entries_as(store, ws, rest, changes, merged, None, &|_, _| None)
}

/// As `commit_entries`; with `replacing`, the commit made takes the place of the workspace's
/// commit (an amend): on that one's parents, with everything since them as its changes. Either
/// way the store has the commit before the workspace names it, and the workspace is written once:
/// a kill at any moment leaves what was or what was meant.
pub fn commit_entries_as(
  store: &mut Store,
  ws: &mut Workspace,
  rest: Vec<u8>,
  changes: Vec<Change>,
  merged: Option<Id>,
  replacing: Option<&Commit>,
  read_as: &dyn Fn(&[u8], Entry) -> Option<Indexed>,
) -> Result<Id> {
  let mut index = ws.load_index();
  let index_changes: Vec<(Vec<u8>, Option<Entry>)> = changes.iter().map(|(path, entry)| (path.clone(), *entry)).collect();
  for (path, entry) in &changes {
    match entry {
      // Known to be this entry in the commit; whether the file is, the next look will say, unless
      // what staged it read the file as this entry and the file is still as it was then
      // (twenty-third round: every file committed was read again by the next look, and by rules
      // that came after it was added).
      Some(entry) => {
        index.insert_in_tree(path.clone(), read_as(path, *entry).unwrap_or(Indexed { entry: *entry, size: 0, mtime: 0, ctime: 0 }))
      }
      None => index.remove(path),
    }
  }
  // A merge being concluded has the commit merged in as a second parent.
  let mut id = Commit { parents: ws.head.into_iter().chain(merged).collect(), rest: rest.clone(), changes }.store(store)?;
  root_of(store, &id)?;
  if let Some(previous) = replacing {
    let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
    let (from, to) = (root(store, previous.parents.first().copied())?, root(store, Some(id))?);
    let changes = crate::manifest::diff(store, from, to)?;
    id = Commit { parents: previous.parents.clone(), rest, changes }.store(store)?;
    root_of(store, &id)?;
  }
  ws.log_commits(store, &[id])?;
  crate::limits::die_at("commit-staged-logged");
  // The files do not move with the head here: killed between the head and the index, the index
  // would say the commit before's entries of files that are the commit's, and they would be put
  // back as that commit's (seventeenth round). What the index is to say is noted first, and taken
  // as said by whoever opens the index while the head is this commit (`load_index`).
  let ahead = ws.root.join(META).join(INDEX_AHEAD);
  let carried = carried_ahead(ws);
  crate::write_whole(&ahead, format!("{}{carried}{}", ahead_head(ws, &id, &carried), index_ahead_entries(&index_changes)))?;
  (ws.base, ws.head) = (Some(id), Some(id));
  ws.save()?;
  crate::limits::die_at("commit-head-saved");
  index.save()?;
  // The note stays until what was staged for the commit, and the merge it concludes, are let go
  // (`ahead_let_go`): killed before, they read as the commit's own (ninety-third round: killed
  // after the index, the staging stayed staged, a `switch` carried it to another branch, and the
  // next commit there put this branch's edits on it; a merge's note stayed, and the next commit
  // was a second, empty merge).
  Ok(id)
}

/// A commit's `index-ahead` note, let go once what it was made of is: the index has its entries.
pub fn ahead_let_go(ws: &Workspace) {
  let _ = std::fs::remove_file(ws.root.join(META).join(INDEX_AHEAD));
}

/// A `nv git commit` killed once it was the head and before it let go of what it was made of:
/// before anything moves the head on (a snapshot, a mark, a commit, a restore), what is staged as
/// the commit has it is staged no more, the merge it concluded is over, and the note goes
/// (ninety-fourth round: a snapshot let the note stand for nothing, and the staging and the merge
/// came back: a `switch` carried what the commit took to another branch, and the next commit was
/// a merge again). In this order, so that a kill leaves the note to do it again.
pub fn ahead_finished(ws: &Workspace) -> Result<()> {
  if !ws.index_ahead() {
    return Ok(());
  }
  let index = ws.load_index();
  let file = ws.root.join(META).join("git-staged");
  if let Ok(text) = std::fs::read_to_string(&file) {
    let kept: String = staged_entries(&ws.root, &staged_paths(&ws.root))
      .into_iter()
      .filter(|(path, entry)| index.get(path).map(|known| known.entry) != *entry)
      .map(|(path, entry)| match entry {
        Some(entry) => format!("{} {:o} {}\n", hex(&path), entry.mode, hex(&entry.id)),
        None => format!("{} -\n", hex(&path)),
      })
      .collect();
    if kept != text {
      crate::write_whole(&file, kept)?;
    }
  }
  let _ = std::fs::remove_file(ws.root.join(META).join("git-merge"));
  let _ = std::fs::remove_file(ws.root.join(META).join("git-unmerged"));
  ahead_kept(ws)
}

/// A commit killed before it let go of its note: the index is saved as the note says, and the
/// note goes.
pub fn ahead_kept(ws: &Workspace) -> Result<()> {
  ws.load_index().save()?;
  ahead_let_go(ws);
  Ok(())
}

/// What a restore finds at a path just before it writes over it or removes it.
enum Since {
  /// As it was when the files were looked at, or gone.
  Same,
  /// Saved since by someone else: as it is now, stored.
  Saved(Entry),
  /// Changed since, and may not be read: nothing to keep it as, so nothing to write over.
  Unread,
}

/// The file at `path` as it is now, stored, where it is not what the index said of it when the
/// files were recorded: saved since by someone else. A file the index did not have and that is
/// there now was made since. One changed since that may not be read is not taken for unchanged
/// (fifty-seventh round: made unreadable while a restore ran, it was written over).
/// A tracked file as it stands, open to be read, where it is a plain file that may be read.
pub fn held_open(root: &Path, path: &[u8]) -> Option<std::fs::File> {
  use std::os::unix::fs::OpenOptionsExt;
  if link_on_the_way(root, path).is_some() {
    return None;
  }
  let full = root.join(to_path(path));
  if !std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_file()) {
    return None;
  }
  let file = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW).open(&full).ok()?;
  file.metadata().is_ok_and(|meta| meta.is_file()).then_some(file)
}

/// How long a file held open is, when it was last written to, when it last changed in any way,
/// and its mode: all of what the file system says of a change (sixtieth round: a write with its
/// time put back, and a `chmod`, were not seen).
pub type Moment = (u64, i64, i64, i64, i64, u32, (u64, u64));

/// A file's `Moment`, as it stands open.
pub fn moment_of(file: &std::fs::File) -> Option<Moment> {
  file.metadata().ok().map(|meta| moment_in(&meta))
}

/// A file's `Moment`, where it names what the file holds: not one taken while the file could still
/// be written again with nothing to tell it by, within `RACY_NANOS` of its last change and, on a
/// file system that keeps whole seconds, within the rest of its tick (sixty-seventh round: written
/// in place with the same size in the second a restore or a sync looked at it, it had every time
/// it had then, and the edit was written over). With none, what the file holds is read again.
pub fn settled_moment(file: &std::fs::File) -> Option<Moment> {
  moment_of(file).filter(|moment| settled(*moment, now_nanos()))
}

fn settled(moment: Moment, now: u128) -> bool {
  let changed = (moment.3.max(0) as u128) * 1_000_000_000 + moment.4.max(0) as u128;
  !time_in_doubt(changed, now)
}

/// Whether something the file system dates `changed` may change again by `now` with nothing to
/// tell it by: `racy`, judged coarse or fine by the time itself.
pub(crate) fn time_in_doubt(changed: u128, now: u128) -> bool {
  racy(changed, now, coarse(changed))
}

/// The same but for when the file last changed in any way, which a rename of it changes: the
/// look before the rename compares that too.
pub fn same_but_renamed(a: Moment, b: Moment) -> bool {
  (a.0, a.1, a.2, a.5, a.6) == (b.0, b.1, b.2, b.5, b.6)
}

fn moment_in(meta: &std::fs::Metadata) -> Moment {
  use std::os::unix::fs::MetadataExt;
  (meta.len(), meta.mtime(), meta.mtime_nsec(), meta.ctime(), meta.ctime_nsec(), meta.mode(), (meta.dev(), meta.ino()))
}

/// What a file held open has, where it is no longer the file at its path (written over by a
/// rename, or removed) and was written to since `mark`: what reached it after it was last looked
/// at, which is on disk nowhere else.
pub fn written_late(root: &Path, path: &[u8], file: &std::fs::File, mark: Option<Moment>) -> Option<(u32, Vec<u8>)> {
  use std::os::unix::fs::MetadataExt;
  let now = file.metadata().ok()?;
  if mark.is_some_and(|mark| same_but_renamed(moment_in(&now), mark)) {
    return None;
  }
  let there = std::fs::symlink_metadata(root.join(to_path(path))).ok();
  if there.is_some_and(|there| there.ino() == now.ino() && there.dev() == now.dev()) {
    return None;
  }
  let mode = if now.permissions().mode() & 0o111 != 0 { 0o100755 } else { 0o100644 };
  Some((mode, read_held(file)?))
}

/// Keeps what reached a file after it was looked at, as a state on `on`: the file it went into
/// was written over or removed by the command, and the state is all there is of it.
pub fn keep_late(store: &mut Store, ws: &Workspace, author: &str, on: Option<Id>, path: &[u8], mode: u32, bytes: &[u8]) -> Result<Id> {
  let id = store.put(Kind::Blob, bytes, None)?;
  let rest = rest_of(author, "what was written to a file after it was last looked at, while a command wrote over it");
  let kept = Commit { parents: on.into_iter().collect(), rest, changes: vec![(path.to_vec(), Some(Entry { mode, id }))] }.store(store)?;
  root_of(store, &kept)?;
  store.durable()?;
  ws.log("snapshot", &kept)?;
  ws.sync_log()?;
  Ok(kept)
}

/// `keep_late`, of what was set aside from a path and stored already.
pub fn keep_found(store: &mut Store, ws: &Workspace, author: &str, on: Option<Id>, path: &[u8], found: Entry) -> Result<Id> {
  let rest = rest_of(author, "what was put at a path after it was last looked at, while a command wrote there");
  let kept = Commit { parents: on.into_iter().collect(), rest, changes: vec![(path.to_vec(), Some(found))] }.store(store)?;
  root_of(store, &kept)?;
  store.durable()?;
  ws.log("snapshot", &kept)?;
  ws.sync_log()?;
  Ok(kept)
}

fn read_held(file: &std::fs::File) -> Option<Vec<u8>> {
  use std::os::unix::fs::FileExt;
  let len = file.metadata().ok()?.len();
  let mut bytes = vec![0u8; len as usize];
  let mut at = 0;
  while at < bytes.len() {
    match file.read_at(&mut bytes[at..], at as u64) {
      Ok(0) => break,
      Ok(n) => at += n,
      Err(_) => return None,
    }
  }
  bytes.truncate(at);
  Some(bytes)
}

/// Whether an error says that nothing is at a path, and not that it could not be asked.
fn is_none_there(why: &std::io::Error) -> bool {
  matches!(why.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
}

fn saved_since_looked(store: &mut Store, ws: &Workspace, index: &Index, path: &[u8], eols: &mut Eols) -> Result<Since> {
  if link_on_the_way(&ws.root, path).is_some() {
    return Ok(Since::Same);
  }
  let full = ws.root.join(to_path(path));
  let meta = match std::fs::symlink_metadata(&full) {
    Ok(meta) => meta,
    Err(why) if is_none_there(&why) => return Ok(Since::Same),
    Err(_) => return Ok(Since::Unread),
  };
  if !meta.is_file() && !meta.file_type().is_symlink() {
    return Ok(Since::Same);
  }
  let known = index.get(path);
  let modes = modes_trusted(&ws.root);
  if known.is_some_and(|k| unchanged(&k, &meta, Ctimes::Noted, modes)) {
    return Ok(Since::Same);
  }
  let Some(found) = recorded_as(&full, path, known.map(|k| k.entry), eols, modes) else { return Ok(Since::Unread) };
  if known.is_some_and(|k| k.entry == found) {
    return Ok(Since::Same);
  }
  // As it is on disk, so that going back to it writes what was there.
  let Ok((mode, bytes)) = read_content(&full, &meta) else { return Ok(Since::Unread) };
  let id = store.put(Kind::Blob, &bytes, known.map(|k| k.entry.id))?;
  Ok(Since::Saved(Entry { mode, id }))
}

/// What a file's metadata says of whether it changed: size, the time it was written and the time
/// it last changed in any way, and which file it is.
type Seen = Option<(u64, i64, i64, i64, i64, u64)>;

fn looked_at(full: &Path) -> Seen {
  use std::os::unix::fs::MetadataExt;
  std::fs::symlink_metadata(full).ok().map(|m| (m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec(), m.ino()))
}

/// `saved_since_looked`, for a restore finishing one cut short, whose index is not of the files:
/// a file whose metadata is not what this run found when it looked, and that is neither what the
/// restore went from nor what it writes, was saved since by someone else (fifty-seventh round: a
/// file saved while the finishing run wrote was written over, and was in no state).
fn saved_since_resumed(
  store: &mut Store,
  root: &Path,
  path: &[u8],
  seen: &std::collections::HashMap<Vec<u8>, Seen>,
  had: Option<Entry>,
  to: Option<Entry>,
) -> Result<Since> {
  if link_on_the_way(root, path).is_some() {
    return Ok(Since::Same);
  }
  let full = root.join(to_path(path));
  let now = looked_at(&full);
  if now.is_none() || seen.get(path).is_some_and(|was| *was == now) {
    return Ok(Since::Same);
  }
  let Ok(meta) = std::fs::symlink_metadata(&full) else { return Ok(Since::Same) };
  if !meta.is_file() && !meta.file_type().is_symlink() {
    return Ok(Since::Same);
  }
  let Ok((mode, bytes)) = read_content(&full, &meta) else { return Ok(Since::Unread) };
  let id = object_id(Kind::Blob, &bytes);
  let is = |e: Option<Entry>| e.is_some_and(|e| e.mode == mode && e.id == id);
  if is(had) || is(to) {
    return Ok(Since::Same);
  }
  Ok(Since::Saved(Entry { mode, id: store.put(Kind::Blob, &bytes, had.map(|e| e.id))? }))
}

/// The state a restore or an undo has kept of what was on disk, named in its note in place of the
/// one named there, so that a run that finishes from the note names it too.
fn name_kept_in_note(note_file: &Path, id: &Id) -> Result<()> {
  if let Ok(text) = std::fs::read_to_string(note_file) {
    let mut fields: Vec<String> = text.split_whitespace().map(str::to_string).collect();
    if fields.len() >= 3 {
      fields[2] = hex(id);
      crate::write_durable(note_file, format!("{}\n", fields.join(" ")))?;
    }
  }
  Ok(())
}

/// Where a commit notes the entries the index is to have once the head is the commit.
const INDEX_AHEAD: &str = "index-ahead";

/// The lines of an `index-ahead` note that stand while `head` is the head. The first line names
/// the commit the note is for; where the note carried lines of one that was the head's, it names
/// that head too and how many of its lines come first, which stand while the head is still that
/// one (a reviewer of the pull request: killed after the note and before the head moved, the
/// note of the head before was gone, and a file only it had was forgotten).
fn ahead_lines(text: &str, head: Option<Id>) -> Vec<&str> {
  let Some(head) = head else { return Vec::new() };
  let mut lines = text.lines();
  let first = lines.next().unwrap_or("");
  let mut fields = first.split(' ');
  if fields.next().and_then(unhex).is_some_and(|id| id == head) {
    return lines.collect();
  }
  match (fields.next().and_then(unhex), fields.next().and_then(|n| n.parse::<usize>().ok())) {
    (Some(was), Some(carried)) if was == head => lines.take(carried).collect(),
    _ => Vec::new(),
  }
}

/// A snapshot that finds nothing new, where a snapshot killed after its head and before its index
/// left a note of what the index is to say: the index is saved with it and the note goes, so that
/// a head that moves on (a commit) does not leave the index from before the killed snapshot.
/// Entries the look left in doubt are part of that: they stand only in the note until now (found
/// hunting `a_command_killed_at_any_moment_leaves_a_workspace_that_works`). A commit's note,
/// which also says what was staged, is left to what reads it as that (`index_ahead`).
fn keep_what_is_noted_ahead(ws: &Workspace) -> Result<()> {
  let ahead = ws.root.join(META).join(INDEX_AHEAD);
  let Ok(text) = std::fs::read_to_string(&ahead) else { return Ok(()) };
  if ws.index_ahead() || ahead_lines(&text, ws.head).is_empty() {
    return Ok(());
  }
  ws.load_index().save()?;
  let _ = std::fs::remove_file(&ahead);
  Ok(())
}

/// The first line of an `index-ahead` note for `id`, with what it carried of the head's.
fn ahead_head(ws: &Workspace, id: &Id, carried: &str) -> String {
  match ws.head {
    Some(was) if !carried.is_empty() => format!("{} {} {}\n", hex(id), hex(&was), carried.lines().count()),
    _ => format!("{}\n", hex(id)),
  }
}

/// The lines a new `index-ahead` note keeps of the one there, while that one is still the head's
/// and so taken as said by the index (`load_index`): its entries no look has saved to the index
/// yet (a reviewer of the pull request: a second snapshot killed as the first was noted only its
/// own, and the first's new file was forgotten). All of them, those of the paths that change now
/// too: they are what the index is to say while the head has not moved (a reviewer of the pull
/// request: the second snapshot's removal of the first's new file left the head before with no
/// note of it), and the lines after them, which say what changes now, are read after them.
fn carried_ahead(ws: &Workspace) -> String {
  let Ok(text) = std::fs::read_to_string(ws.root.join(META).join(INDEX_AHEAD)) else { return String::new() };
  let mut kept = String::new();
  for line in ahead_lines(&text, ws.head) {
    kept.push_str(line);
    kept.push('\n');
  }
  kept
}

/// The lines of an `index-ahead` note after the commit's.
fn index_ahead_entries(changes: &[(Vec<u8>, Option<Entry>)]) -> String {
  let mut text = String::new();
  for (path, entry) in changes {
    match entry {
      Some(entry) => text.push_str(&format!("{} {:o} {}\n", hex(path), entry.mode, hex(&entry.id))),
      None => text.push_str(&format!("{} -\n", hex(path))),
    }
  }
  text
}

/// Write these entries to their paths, without the workspace taking them as
/// what it is on: the files then differ from its commit by exactly this.
/// Write these files of the index, each swapped in: what is taken out of a path and is not what
/// `looked` says was there when the command looked is kept as a state, and named.
pub fn write_entries(
  store: &mut Store,
  ws: &Workspace,
  entries: &[(Vec<u8>, Entry)],
  looked: impl Fn(&[u8]) -> Option<Entry>,
  command: &str,
) -> Result<()> {
  let mut eols = Eols::of_worktree(&ws.root);
  let mut ways = Ways::default();
  let mut late = Late::of(format!("nv git {command}"));
  let _aside = SetAside::hold();
  made_way_begin();
  for (path, entry) in entries {
    placing(&ws.root, "git-move-placing")?;
    let (written, displaced) = swapping(|| place_as(store, &ws.root, path, *entry, &mut eols, None, &mut ways));
    late.keep(store, ws, displaced, &looked)?;
    written?;
  }
  // Each directory made where a link stood is given all the workspace had under it that is not
  // written here (`fill_made_way`).
  let writing: std::collections::HashSet<&[u8]> = entries.iter().map(|(path, _)| path.as_slice()).collect();
  let filling = fill_made_way(store, &ws.root, &ws.load_index(), &|path| writing.contains(path))?;
  late.keep(store, ws, filling.displaced, |_| None)?;
  drop(late);
  unfilled(ws, &filling.unwritten)?;
  Ok(())
}

/// Say which files of a directory made where a link stood could not be written, and note them
/// for the next look: they are not on disk, and no command that trusts reported writes may take
/// them for unchanged.
pub(crate) fn unfilled(ws: &Workspace, unwritten: &[(Vec<u8>, String)]) -> Result<()> {
  if unwritten.is_empty() {
    return Ok(());
  }
  let paths: Vec<Vec<u8>> = unwritten.iter().map(|(path, _)| path.clone()).collect();
  ws.note(&paths)?;
  let said: Vec<String> = unwritten.iter().map(|(path, e)| format!("{} ({e})", String::from_utf8_lossy(path))).collect();
  eprintln!(
    "nv: a directory was made where a link stood while files were written, and these of it are not on disk: {}. `nv status` shows them as gone; `nv restore <path> <state>` writes them",
    said.join(", ")
  );
  Ok(())
}

/// What a command that writes over files took out of their paths after it last looked at them:
/// the paths, and the state that keeps it.
struct Late {
  command: String,
  paths: Vec<String>,
  kept: Option<Id>,
}

impl Late {
  fn of(command: String) -> Late {
    Late { command, paths: Vec::new(), kept: None }
  }

  /// Keep each of `displaced` that is not what was looked at there, on the last state kept.
  fn keep(
    &mut self,
    store: &mut Store,
    ws: &Workspace,
    displaced: Vec<(PathBuf, PathBuf)>,
    looked: impl Fn(&[u8]) -> Option<Entry>,
  ) -> Result<()> {
    for (at, aside) in displaced {
      let rel = at.strip_prefix(&ws.root).unwrap_or(&at).as_os_str().as_encoded_bytes().to_vec();
      if let Some(found) = set_aside_kept(store, &aside, looked(&rel), None)? {
        self.found(store, ws, &rel, found)?;
      }
    }
    Ok(())
  }

  /// Keep this, found at a path, on the last state kept.
  fn found(&mut self, store: &mut Store, ws: &Workspace, rel: &[u8], found: Entry) -> Result<()> {
    self.kept = Some(keep_found(store, ws, crate::AUTHOR, self.kept.or(ws.head), rel, found)?);
    let said = String::from_utf8_lossy(rel).into_owned();
    if !self.paths.contains(&said) {
      self.paths.push(said);
    }
    Ok(())
  }
}

/// Said once it is let go of, however what writes the files ends: nothing else has the name of what
/// was kept (a review of `nv take`: stopped by a later file, it was not said).
impl Drop for Late {
  fn drop(&mut self) {
    if let Some(state) = self.kept {
      eprintln!(
        "nv: written to while `{}` wrote over them, after they were looked at: {}. What reached them then is in no file now: it is kept in state {} (`nv restore <dir> {}` goes to it)",
        self.command,
        self.paths.join(", "),
        &hex(&state)[..12],
        &hex(&state)[..12]
      );
    }
  }
}

/// Move the workspace to another commit. Refused, with nothing touched, if
/// a file it would change has been changed here, or sits here untracked.
pub fn switch(store: &mut Store, ws: &mut Workspace, target: Id) -> Result<()> {
  switch_over(store, ws, target, &[])
}

/// `switch`, where the files at `staged` are what the commit gone to has (staged as it has them,
/// for a fast-forward): those are not in the way, if on disk they are that too.
pub fn switch_over(store: &mut Store, ws: &mut Workspace, target: Id, staged: &[Vec<u8>]) -> Result<()> {
  let planned = switch_plan(store, ws, target, staged, &[], "switch")?;
  carry_out(store, ws, &planned)
}

/// What a file of a move becomes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Becomes {
  /// This file of a commit, and the index says so.
  File(Entry),
  /// No file, and the index has none.
  Gone,
  /// Left on disk as it is, and out of the index: a file the index had let go of.
  Untracked,
  /// Left on disk as it is, whatever it is, and this file of a commit to the index: one that was
  /// staged as the commit gone to has it. Git goes by its index there and writes nothing.
  Kept(Entry),
  /// These bytes (a blob in the store), as they are, with this mode, the index left as it was: a
  /// file a merge left with both versions in it, with the mode the merge gives it (twenty-fourth
  /// round: written with the mode it had here, where the other side had made it executable).
  Bytes(Entry),
}

/// A move of the workspace's files that nv's own Git commands make (`switch`, `reset --hard`,
/// `merge`), worked out whole before the first file is written: every file and what it was and
/// becomes, the commit the workspace is then on, the notes of Git's state beside it in `.nv`
/// and the branches that move. It is noted before anything is written, and the note goes when
/// all of it is done: killed in between, the next command that writes finishes it from the
/// note (mizchi/newvcs#12: the files were left half the other commit's, with nothing to say so).
#[derive(Default, Debug)]
pub struct Move {
  /// The command, as the note names it to whoever finds it.
  pub command: String,
  /// The commit the workspace is on once it is done, where it moves.
  pub head: Option<Id>,
  /// Each file: its path, what it was on disk (`None`: no file), and what it becomes.
  pub files: Vec<Moved>,
  /// Files in `.nv` written whole (or removed) once the files are: Git's state.
  pub meta: Vec<(String, Option<Vec<u8>>)>,
  /// Branches moved last: the name, what it must be before (`None`: whatever it is), and after.
  pub refs: Vec<Moving>,
  /// The index left as it is: the files are written for someone to settle, and the workspace's
  /// commit is not one that has them (a merge that stopped).
  pub keep_index: bool,
}

/// What a file of a move was on disk: its mode and the id of its content, or `None`, no file.
pub type Was = Option<(u32, Id)>;

/// A file of a move: its path, what it was, and what it becomes.
pub type Moved = (Vec<u8>, Was, Becomes);

/// A branch a move moves: its name, what it must be before (`None`: whatever it is), and after.
pub type Moving = (String, Option<Option<Id>>, Id);

/// The note of a move under way.
pub fn moving(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("git-moving")
}

fn entry_text(entry: Option<(u32, Id)>) -> String {
  entry.map_or("-".to_string(), |(mode, id)| format!("{mode:o}:{}", hex(&id)))
}

fn entry_of(text: &str) -> Option<Option<(u32, Id)>> {
  if text == "-" {
    return Some(None);
  }
  let (mode, id) = text.split_once(':')?;
  Some(Some((u32::from_str_radix(mode, 8).ok()?, unhex(id).and_then(|b| Id::try_from(b).ok())?)))
}

fn id_of(text: &str) -> Option<Id> {
  unhex(text).and_then(|b| Id::try_from(b).ok())
}

impl Move {
  fn note(&self) -> String {
    let mut text = format!("{}\n", hex(self.command.as_bytes()));
    text.push_str(&format!("head {}\n", self.head.map_or("-".to_string(), |id| hex(&id))));
    for (path, was, becomes) in &self.files {
      let after = match becomes {
        Becomes::File(entry) => entry_text(Some((entry.mode, entry.id))),
        Becomes::Gone => "-".to_string(),
        Becomes::Untracked => "u".to_string(),
        Becomes::Kept(entry) => format!("k:{}", entry_text(Some((entry.mode, entry.id)))),
        Becomes::Bytes(entry) => format!("b:{}", entry_text(Some((entry.mode, entry.id)))),
      };
      text.push_str(&format!("file {} {} {after}\n", hex(path), entry_text(*was)));
    }
    for (name, bytes) in &self.meta {
      text.push_str(&format!("meta {} {}\n", hex(name.as_bytes()), bytes.as_ref().map_or("-".to_string(), |b| format!("+{}", hex(b)))));
    }
    for (name, before, after) in &self.refs {
      let before = match before {
        None => "*".to_string(),
        Some(None) => "-".to_string(),
        Some(Some(id)) => hex(id),
      };
      text.push_str(&format!("ref {} {before} {}\n", hex(name.as_bytes()), hex(after)));
    }
    if self.keep_index {
      text.push_str("keep-index\n");
    }
    text.push_str("end\n");
    text
  }

  /// A note read back; `None` for one that is not whole (written whole, so not one of nv's).
  fn read(text: &str) -> Option<Move> {
    let mut lines = text.lines();
    let mut planned = Move { command: String::from_utf8(unhex(lines.next()?)?).ok()?, ..Move::default() };
    let mut ended = false;
    for line in lines {
      let words: Vec<&str> = line.split(' ').collect();
      match words[..] {
        ["head", "-"] => planned.head = None,
        ["head", id] => planned.head = Some(id_of(id)?),
        ["file", path, was, after] => {
          let was = entry_of(was)?;
          let becomes = match after {
            "-" => Becomes::Gone,
            "u" => Becomes::Untracked,
            // Noted by a build that wrote the bytes with the mode the file had: that mode, or a
            // file's where there was none (a review of the pull request: an executable lost its bit).
            _ if after.starts_with("b:") && !after[2..].contains(':') => {
              Becomes::Bytes(Entry { mode: was.map_or(0o100644, |(mode, _)| mode), id: id_of(&after[2..])? })
            }
            _ if after.starts_with("b:") => {
              let (mode, id) = entry_of(&after[2..])??;
              Becomes::Bytes(Entry { mode, id })
            }
            _ if after.starts_with("k:") => {
              let (mode, id) = entry_of(&after[2..])??;
              Becomes::Kept(Entry { mode, id })
            }
            _ => {
              let (mode, id) = entry_of(after)??;
              Becomes::File(Entry { mode, id })
            }
          };
          planned.files.push((unhex(path)?, was, becomes));
        }
        ["meta", name, bytes] => {
          let bytes = match bytes {
            "-" => None,
            _ => Some(unhex(bytes.strip_prefix('+')?)?),
          };
          planned.meta.push((String::from_utf8(unhex(name)?).ok()?, bytes));
        }
        ["ref", name, before, after] => {
          let before = match before {
            "*" => None,
            "-" => Some(None),
            id => Some(Some(id_of(id)?)),
          };
          planned.refs.push((String::from_utf8(unhex(name)?).ok()?, before, id_of(after)?));
        }
        ["keep-index"] => planned.keep_index = true,
        ["end"] => ended = true,
        _ => return None,
      }
    }
    ended.then_some(planned)
  }
}

/// Note a move, then make it, then let the note go.
pub fn carry_out(store: &mut Store, ws: &mut Workspace, planned: &Move) -> Result<()> {
  crate::write_whole(&moving(ws), planned.note())?;
  make_move(store, ws, planned, false)?;
  std::fs::remove_file(moving(ws)).map_err(|e| format!("cannot remove {}: {e}", moving(ws).display()))
}

/// A move cut short, finished from its note: what was to be done is done, except to a file that
/// is now neither what it was nor what it was to become, which someone changed since and which
/// is left as it is. Says which command it finished, if one was cut short.
pub fn finish_moving(store: &mut Store, ws: &mut Workspace) -> Result<Option<String>> {
  let Ok(text) = std::fs::read_to_string(moving(ws)) else { return Ok(None) };
  let Some(planned) = Move::read(&text) else {
    return Err(format!("{} is not a note nv wrote: look at it, and remove it if it is nothing", moving(ws).display()));
  };
  make_move(store, ws, &planned, true)?;
  std::fs::remove_file(moving(ws)).map_err(|e| format!("cannot remove {}: {e}", moving(ws).display()))?;
  Ok(Some(planned.command))
}

/// `on_disk_is`, by the rules of the files as they are on disk.
pub(crate) fn on_disk_as(store: &mut Store, ws: &Workspace, path: &[u8], entry: Option<Entry>) -> Result<bool> {
  on_disk_is(store, ws, &mut Eols::of_worktree(&ws.root), path, entry.map(|e| (e.mode, e.id)))
}

/// Whether the file at `path` is `entry` (`None`: no file), as written into this workspace.
fn on_disk_is(store: &mut Store, ws: &Workspace, eols: &mut Eols, path: &[u8], entry: Option<(u32, Id)>) -> Result<bool> {
  let Ok(disk) = content_at(&ws.root, path) else { return Ok(false) };
  Ok(match (disk, entry) {
    (None, None) => true,
    (Some((mode, bytes)), Some((want, id))) if crate::manifest::same_mode(mode, want) => {
      object_id(Kind::Blob, &bytes) == id
        || converted(store, eols, path, Entry { mode: want, id })?.is_some_and(|written| *written == bytes)
    }
    _ => false,
  })
}

fn make_move(store: &mut Store, ws: &mut Workspace, planned: &Move, resuming: bool) -> Result<()> {
  let mut index = ws.load_index();
  let mut placed = Placed::default();
  // The rules the files are written by are those of the index the move leaves, as Git's.
  let attributes = planned
    .files
    .iter()
    .filter(|(path, ..)| is_attributes(path))
    .map(|(path, _, becomes)| {
      let dir = path[..path.len() - ".gitattributes".len()].strip_suffix(b"/").unwrap_or(&[]).to_vec();
      let entry = match becomes {
        Becomes::File(entry) | Becomes::Bytes(entry) | Becomes::Kept(entry) => Some(*entry),
        Becomes::Gone | Becomes::Untracked => None,
      };
      (dir, entry.filter(|entry| entry.mode & 0o170000 == 0o100000).map(|entry| entry.id))
    })
    .collect();
  let mut eols = if planned.keep_index {
    Eols::of_stopped_merge(&ws.root, &ws.store, attributes)
  } else {
    Eols::of_checkout(&ws.root, &ws.store, attributes)
  };
  // What goes, first: a file may be written where a directory of files that go stood.
  let mut order: Vec<&Moved> = planned.files.iter().collect();
  order.sort_by_key(|(_, _, becomes)| matches!(becomes, Becomes::File(_) | Becomes::Bytes(_)));
  let mut kept = Vec::new();
  // Nothing is removed once the first file is written, so a directory seen then is one still.
  let mut ways = Ways::default();
  // What `nv git` staged over the index, read when a file gone from disk is first removed.
  let mut gits_index: Option<crate::gitcli::Staged> = None;
  // What a swap took out of a path, and the state that keeps what was not looked at.
  let (mut displaced, mut late) = (Vec::new(), Late::of(format!("nv git {}", planned.command)));
  let _aside = SetAside::hold();
  made_way_begin();
  for (path, was, becomes) in order {
    let after = match becomes {
      Becomes::File(entry) => Some((entry.mode, entry.id)),
      Becomes::Gone => None,
      Becomes::Untracked => {
        if !planned.keep_index {
          index.remove(path);
        }
        continue;
      }
      // Whether the file is this entry, the next look says.
      Becomes::Kept(entry) => {
        if !planned.keep_index {
          index.insert(path.clone(), Indexed { entry: *entry, size: 0, mtime: 0, ctime: 0 });
        }
        continue;
      }
      Becomes::Bytes(entry) => Some((entry.mode, entry.id)),
    };
    // Cut short and taken up again: a file already as it was to become is done, and one that is
    // neither that nor what it was has been changed since, and stays.
    let mut write = true;
    if resuming {
      if on_disk_is(store, ws, &mut eols, path, after)? {
        write = false;
        // Gone already: killed after the file and before the directories it left empty, which
        // go now (seventeenth round, C6: an empty directory stayed behind the finished move).
        if after.is_none() {
          unplace_left(&ws.root, path);
          ways.forget();
        }
      } else if !on_disk_is(store, ws, &mut eols, path, *was)? {
        write = false;
        kept.push(String::from_utf8_lossy(path).into_owned());
      }
    }
    // The look at what is on disk done, and nothing written over it yet.
    if write {
      placing(&ws.root, "git-move-placing")?;
    }
    match becomes {
      Becomes::Gone => {
        if write {
          // A file gone from disk that Git's index still has is an entry the move takes out, and
          // the directories it leaves empty go with it, as Git's removal of the entry takes them
          // (fortieth round: nv left them). One Git's index had let go of is not the move's to
          // remove, and its directories stay (thirty-eighth round).
          let in_gits_index = match gits_index.get_or_insert_with(|| crate::gitcli::staged_of(&ws.root)).get(path) {
            Some(staged) => staged.is_some(),
            None => index.get(path).is_some(),
          };
          if in_gits_index && std::fs::symlink_metadata(ws.root.join(to_path(path))).is_err() {
            unplace_left(&ws.root, path);
          } else if resuming {
            unplace(&ws.root, path);
          } else {
            let (_, aside) = unplace_setting_aside(&ws.root, path);
            displaced.extend(aside.map(|aside| (ws.root.join(to_path(path)), aside)));
          }
          ways.forget();
        }
        if !planned.keep_index {
          index.remove(path);
        }
      }
      Becomes::File(entry) if write => {
        let written = if resuming {
          place_as(store, &ws.root, path, *entry, &mut eols, None, &mut ways)?
        } else {
          let (written, aside) = swapping(|| place_as(store, &ws.root, path, *entry, &mut eols, None, &mut ways));
          displaced.extend(aside);
          written?
        };
        if !planned.keep_index {
          placed.add(path.clone(), written);
        }
      }
      // Taken as it is: the index learns its times on the next look.
      Becomes::File(_) if planned.keep_index => {}
      Becomes::File(entry) => index.insert(path.clone(), Indexed { entry: *entry, size: 0, mtime: 0, ctime: 0 }),
      Becomes::Bytes(entry) if write => {
        let file = ws.root.join(to_path(path));
        if let Some(parent) = file.parent() {
          std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        // With the line endings a checkout of the file has, as Git writes the file it leaves with
        // both versions (twenty-ninth round: under `eol=crlf` it was written with LF).
        let bytes = match converted(store, &mut eols, path, *entry)? {
          Some(bytes) => bytes,
          None => blob(store, &entry.id)?,
        };
        let mode = if entry.mode & 0o111 != 0 { 0o755 } else { 0o644 };
        if resuming {
          // A link there makes way: the bytes go into a file of this name, never where it leads.
          if std::fs::symlink_metadata(&file).is_ok_and(|meta| !meta.is_file()) {
            let _ = std::fs::remove_file(&file);
          }
          write_text(&ws.root, &file, bytes.as_slice(), Some(mode))?;
        } else {
          // Swapped in, as a file the move writes whole is: what was put at the path since the
          // look, a link among it, comes out and is kept (sixty-first round: a save made while a
          // merge wrote a file with both versions was in no file and no state).
          let (written, aside) = swapping(|| write_text(&ws.root, &file, bytes.as_slice(), Some(mode)));
          displaced.extend(aside);
          written?;
        }
      }
      Becomes::Bytes(_) | Becomes::Untracked | Becomes::Kept(_) => {}
    }
    // What was put at the path after the move looked at it, swapped out as the move's file went
    // in: kept as a state where it is not what was looked at (sixtieth round: a line appended, or
    // a file saved by renaming another over it, in that window was in no state).
    let looked =
      |rel: &[u8]| if rel == path.as_slice() { was.map(|(mode, id)| Entry { mode, id }) } else { index.get(rel).map(|known| known.entry) };
    late.keep(store, ws, std::mem::take(&mut displaced), looked)?;
    if write {
      crate::limits::die_at("git-move-file");
    }
  }
  // Each directory made where a link stood is given all the workspace had under it that the move
  // does not change (`fill_made_way`).
  let in_move: std::collections::HashSet<&[u8]> = planned.files.iter().map(|(path, _, _)| path.as_slice()).collect();
  let filling = fill_made_way(store, &ws.root, &index, &|path| in_move.contains(path))?;
  for (file, indexed) in filling.placed {
    if !planned.keep_index {
      placed.add(file, indexed);
    }
  }
  late.keep(store, ws, filling.displaced, |_| None)?;
  drop(late);
  unfilled(ws, &filling.unwritten)?;
  if !kept.is_empty() {
    eprintln!("nv: changed since the {} was cut short, and left as they are: {}", planned.command, kept.join(", "));
  }
  // The workspace's commit before its index, as files moved with it.
  if let Some(head) = planned.head {
    (ws.base, ws.head) = (Some(head), Some(head));
    ws.save()?;
    crate::limits::die_at("git-move-head");
  }
  placed.into_index(&mut index);
  index.save()?;
  for (name, bytes) in &planned.meta {
    let at = ws.root.join(META).join(name);
    match bytes {
      Some(bytes) => crate::write_whole(&at, bytes)?,
      None => {
        let _ = std::fs::remove_file(&at);
      }
    }
  }
  for (name, before, after) in &planned.refs {
    let moved = match before {
      None => {
        store.set_ref(name, *after)?;
        true
      }
      Some(before) => store.compare_and_set_ref(name, *before, *after)? || store.read_ref(name) == Some(*after),
    };
    if !moved {
      let branch = name.strip_prefix("heads/").unwrap_or(name);
      let _ = std::fs::remove_file(moving(ws));
      return Err(format!("branch '{branch}' moved while this command ran"));
    }
  }
  Ok(())
}

/// What a hard reset does to the files, as a move: every tracked file that is not as committed
/// is written again as it is, what was added (`going`, with what is on disk there) goes, and then
/// the files go to `target`, if it is another commit; a file the index let go of (`let_go`) is
/// left as it is, and only leaves the index where `target` has none.
///
/// `found` is what a look at every file found (`status`), made by the command once and handed to
/// whatever asks: on a tree of 5,000 files each look is 5,000 questions to the file system.
pub fn reset_plan(
  store: &mut Store,
  ws: &Workspace,
  target: Option<Id>,
  going: &[(Vec<u8>, Was)],
  let_go: &[Vec<u8>],
  found: &[Difference],
) -> Result<Move> {
  let mut files: std::collections::BTreeMap<Vec<u8>, (Was, Becomes)> = Default::default();
  for (path, new, old) in found {
    let Some(old) = old.filter(|_| !let_go.contains(path)) else { continue };
    files.insert(path.clone(), (new.as_ref().map(|(mode, bytes)| (*mode, object_id(Kind::Blob, bytes))), Becomes::File(old)));
  }
  for (path, was) in going {
    files.insert(path.clone(), (*was, Becomes::Gone));
  }
  if let Some(to) = target {
    let index = ws.load_index();
    let from = match ws.head {
      Some(head) => root_of(store, &head)?,
      None => None,
    };
    let to_root = root_of(store, &to)?;
    for (path, entry) in crate::manifest::diff(store, from, to_root)? {
      let was = match files.get(&path) {
        Some((was, _)) => *was,
        None => index.get(&path).map(|known| (known.entry.mode, known.entry.id)),
      };
      let becomes = match entry {
        Some(entry) => Becomes::File(entry),
        None if let_go.contains(&path) => Becomes::Untracked,
        None => Becomes::Gone,
      };
      files.insert(path, (was, becomes));
    }
  }
  let files = files.into_iter().map(|(path, (was, becomes))| (path, was, becomes)).collect();
  Ok(Move { command: "reset --hard".to_string(), head: target, files, ..Move::default() })
}

/// What `switch_over` would do, refused, with nothing touched, where it cannot be done.
///
/// The files at `kept` are those an index has as the commit gone to has them: Git goes by its
/// index, so they are left on disk as they are, whatever they are, and are not in the way. And
/// a tracked file that is gone from the disk is not a change in the way of writing it.
pub fn switch_plan(store: &mut Store, ws: &Workspace, target: Id, staged: &[Vec<u8>], kept: &[Vec<u8>], command: &str) -> Result<Move> {
  let (found, _) = status(ws, Look::Everywhere)?;
  let from = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  let to = root_of(store, &target)?;
  let changes = removals_first(crate::manifest::diff(store, from, to)?);
  // A file gone from the disk that the commit gone to does not have either is not in the way, nor
  // one staged as the commit has it that is that on disk too.
  let already = |path: &Vec<u8>, new: &Option<Content>, entry: &Option<Entry>| match (new, entry) {
    (Some((mode, bytes)), Some(entry)) => {
      staged.contains(path) && crate::manifest::same_mode(*mode, entry.mode) && object_id(Kind::Blob, bytes) == entry.id
    }
    _ => false,
  };
  // A file whose directory is a file now is not gone, to Git: its look fails with ENOTDIR, not
  // ENOENT, and it takes the file for changed here (twenty-fourth round: nv switched over it).
  let not_a_directory =
    |path: &[u8]| std::fs::symlink_metadata(ws.root.join(to_path(path))).is_err_and(|e| e.kind() == std::io::ErrorKind::NotADirectory);
  // Nor is a tracked file that is a directory now, its removal not staged: Git takes it for
  // changed, empty or holding only what the rules leave out (twenty-sixth round: nv switched
  // over it). One holding untracked files is refused below, in Git's other words.
  let holds_untracked = |path: &[u8]| {
    found
      .iter()
      .any(|(at, new, old)| old.is_none() && new.is_some() && at.len() > path.len() && at.starts_with(path) && at[path.len()] == b'/')
  };
  let made_a_directory =
    |path: &[u8]| std::fs::symlink_metadata(ws.root.join(to_path(path))).is_ok_and(|meta| meta.is_dir()) && !holds_untracked(path);
  // A file nothing tracks or stages is not a local change: it is untracked, and refused below in
  // Git's words for that (seventy-first round: called a local change).
  let untracked_file =
    |path: &Vec<u8>, new: &Option<Content>, old: &Option<Entry>| old.is_none() && new.is_some() && !staged.contains(path);
  let in_the_way: Vec<String> = found
    .iter()
    .filter(|(path, new, old)| {
      !kept.contains(path)
        && !untracked_file(path, new, old)
        && (new.is_some() || not_a_directory(path) || (old.is_some_and(|e| !e.is_dir()) && made_a_directory(path)))
    })
    .filter(|(path, new, _)| changes.iter().any(|(p, entry)| p == path && !already(path, new, entry)))
    .map(|(path, _, _)| String::from_utf8_lossy(path).into_owned())
    .collect();
  // And a tracked file the look could not read, that the file system says is not as the index
  // has it: changed, to Git, which goes by what it says (fifty-seventh round: left out of the
  // look, it was written over, and the edit in it was lost).
  let mut in_the_way = in_the_way;
  {
    let index = ws.load_index();
    for (path, _) in &changes {
      if !kept.contains(path) && unreadable_and_changed(ws, &index, path) {
        let shown = String::from_utf8_lossy(path).into_owned();
        if !in_the_way.contains(&shown) {
          in_the_way.push(shown);
        }
      }
    }
    in_the_way.sort();
  }
  if !in_the_way.is_empty() {
    return Err(format!("Your local changes to the following files would be overwritten by checkout:\n\t{}", in_the_way.join("\n\t")));
  }
  let mut blocking = self::in_the_way(&ws.root, &changes);
  // A file leaving that is a directory on disk now is not removed, and neither is anything in
  // it; Git goes unless the directory holds what is neither tracked nor left out by the rules,
  // and refuses where it does, as it would lose it (twenty-first round: nv refused a directory
  // holding only an ignored file, and went over one holding an untracked one).
  for (path, _) in changes.iter().filter(|(_, entry)| entry.is_none()) {
    let below = |found: &[u8]| found.len() > path.len() && found.starts_with(path) && found[path.len()] == b'/';
    if std::fs::symlink_metadata(ws.root.join(to_path(path))).is_ok_and(|meta| meta.is_dir())
      && found.iter().any(|(at, new, old)| old.is_none() && new.is_some() && below(at))
    {
      blocking.push(path.clone());
    }
  }
  // What is staged and not committed there is not untracked: Git goes over it and drops it; nv
  // refuses, as it cannot give it back, and says it in its own words (thirty-eighth round: called
  // untracked, in Git's words for what Git refuses).
  let added: Vec<Vec<u8>> = staged_entries(&ws.root, &blocking).into_iter().filter(|(_, e)| e.is_some()).map(|(p, _)| p).collect();
  let (staged_there, blocking): (Vec<Vec<u8>>, Vec<Vec<u8>>) =
    blocking.into_iter().partition(|path| staged.iter().chain(&added).any(|s| s == path));
  let (staged_there, blocking) = (shown_all(&staged_there), shown_all(&blocking));
  if !blocking.is_empty() {
    return Err(format!("Updating the following directories would lose untracked files in them:\n\t{}\n", blocking.join("\n\t")));
  }
  if !staged_there.is_empty() {
    return Err(format!(
      "staged and not committed, where the commit gone to has a file in their place: {}. Nothing was touched (Git would switch and drop them).\nCommit them, or unstage them (`git restore --staged <path>`) and move them aside, then switch.",
      staged_there.join(", ")
    ));
  }
  let mut untracked = untracked_in_the_way(store, &ws.root, from, &changes, false, false)?;
  untracked.retain(|path| {
    !kept.iter().any(|k| k == path)
      && !found.iter().any(|(p, new, _)| p == path && changes.iter().any(|(c, entry)| c == p && already(p, new, entry)))
  });
  let untracked = shown_all(&untracked);
  if !untracked.is_empty() {
    return Err(format!(
      "The following untracked working tree files would be overwritten by checkout:\n\t{}\nPlease move or remove them before you switch branches.",
      untracked.join("\n\t")
    ));
  }
  let index = ws.load_index();
  let files = changes
    .into_iter()
    .map(|(path, entry)| {
      let was = index.get(&path).map(|known| (known.entry.mode, known.entry.id));
      let becomes = match entry {
        Some(entry) if kept.contains(&path) => Becomes::Kept(entry),
        Some(entry) => Becomes::File(entry),
        // A removal staged that the commit gone to has too: no file of the index, and nothing
        // the move removes. Whatever is on disk there stays (twenty-fourth round: an ignored file
        // there was refused as one the switch would remove; Git leaves it).
        None if kept.contains(&path) => Becomes::Untracked,
        None => Becomes::Gone,
      };
      (path, was, becomes)
    })
    .collect();
  Ok(Move { command: command.to_string(), head: Some(target), files, ..Move::default() })
}

/// What nv does not track and that stands where these changes would write: a directory holding
/// such files where a file has to go, a file where a directory has to be made, a file under the
/// name (to the file system) of a new one. To be asked before the first of them is written.
pub fn blocked(store: &mut Store, ws: &Workspace, changes: &[Change]) -> Result<Vec<String>> {
  let from = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  let mut blocking = in_the_way(&ws.root, changes);
  blocking.extend(untracked_in_the_way(store, &ws.root, from, changes, false, false)?);
  blocking.sort();
  blocking.dedup();
  Ok(shown_all(&blocking))
}

/// What nv does not track, the workspace's state `head` having nothing at that path, and that
/// stands where `changes` would write a file or make a directory: a file it leaves out (one Git
/// is told to leave out, say). To be asked before the first of them is written.
pub fn untracked_under(store: &mut Store, ws: &Workspace, head: Option<Id>, changes: &[Change]) -> Result<Vec<String>> {
  untracked_under_as(store, ws, head, changes, false, &Default::default())
}

/// `untracked_under`, and with `left_out_only` only what the rules leave out: for a command that
/// finishes one cut short, which takes in what else it finds as the writer's (it took no snapshot).
/// `removed` is what the command cut short removed already: what stands there now was put there since.
pub fn untracked_under_as(
  store: &mut Store,
  ws: &Workspace,
  head: Option<Id>,
  changes: &[Change],
  left_out_only: bool,
  removed: &std::collections::HashSet<Vec<u8>>,
) -> Result<Vec<String>> {
  let from = match head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  let mut found = untracked_in_the_way(store, &ws.root, from, changes, false, true)?;
  if left_out_only {
    // What cannot be taken in as the writer's is in the way all the same, left out or not: a
    // directory, or what is in it, where a file has to be written, and a file where a directory
    // has to be made (seventy-second round: the finishing sync wrote other files first, then
    // stopped on "Is a directory").
    let writes: std::collections::HashSet<&[u8]> =
      changes.iter().filter(|(_, entry)| entry.is_some_and(|e| !e.is_dir())).map(|(path, _)| path.as_slice()).collect();
    let dirs: std::collections::HashSet<&[u8]> = changes
      .iter()
      .filter(|(_, entry)| entry.is_some())
      .flat_map(|(path, _)| path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| &path[..at]))
      .collect();
    // Where the state left tracks a file, what stands there now is the writer's change to that
    // file, and the sync takes it in as one and says so (thirteenth round, seventh pass). Not one
    // the command cut short had removed: a file made there since stands where the ref has a
    // directory, as one never tracked does (seventy-third round, D: the finishing sync wrote other
    // files first, then stopped on "File exists", and every sync after it did the same).
    let mut tracked: std::collections::HashSet<&[u8]> = Default::default();
    if let Some(root) = from {
      for path in writes.iter().chain(&dirs) {
        if removed.contains(*path) {
          continue;
        }
        if crate::manifest::lookup(store, root, path)?.is_some_and(|entry| !entry.is_dir()) {
          tracked.insert(path);
        }
      }
    }
    let writes: std::collections::HashSet<&[u8]> = writes.into_iter().filter(|path| !tracked.contains(path)).collect();
    let dirs: std::collections::HashSet<&[u8]> = dirs.into_iter().filter(|path| !tracked.contains(path)).collect();
    let structural = |path: &[u8]| {
      dirs.contains(path)
        || path.iter().enumerate().any(|(at, b)| *b == b'/' && writes.contains(&path[..at]))
        || (writes.contains(path) && std::fs::symlink_metadata(ws.root.join(to_path(path))).is_ok_and(|meta| meta.is_dir()))
    };
    found.retain(|path| structural(path) || crate::ignore::is_ignored(&ws.root, path));
    // A file or a link where a directory has to be made, which the look above takes for the
    // tracked file it replaced.
    for dir in &dirs {
      if std::fs::symlink_metadata(ws.root.join(to_path(dir))).is_ok_and(|meta| !meta.is_dir()) {
        found.push(dir.to_vec());
      }
    }
    // And a file made again, since the kill, under a directory the ref makes a file of, where the
    // command cut short had removed what the directory held: it is tracked by the state left, so
    // not looked for above (seventy-second round: "Is a directory", the other files written).
    let leaving: std::collections::HashSet<&[u8]> =
      changes.iter().filter(|(_, entry)| entry.is_none()).map(|(path, _)| path.as_slice()).collect();
    for write in &writes {
      let mut dirs = vec![write.to_vec()];
      while let Some(dir) = dirs.pop() {
        if !std::fs::symlink_metadata(ws.root.join(to_path(&dir))).is_ok_and(|meta| meta.is_dir()) {
          continue;
        }
        let Ok(entries) = std::fs::read_dir(ws.root.join(to_path(&dir))) else {
          found.push(dir);
          continue;
        };
        for entry in entries.flatten() {
          let below = [dir.as_slice(), b"/", entry.file_name().as_encoded_bytes()].concat();
          if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            dirs.push(below);
          } else if !leaving.contains(below.as_slice()) {
            found.push(below);
          }
        }
      }
    }
    found.sort();
    found.dedup();
  }
  Ok(shown_all(&found))
}

/// What nv does not track and that stands in the way of putting every tracked file back as the
/// workspace's commit has it and then going to `target`: found before a hard reset discards
/// anything, so that it is done whole or not begun.
/// `found` is what a look at every file found, as for `reset_plan`.
pub fn hard_reset_blocked(
  store: &mut Store,
  ws: &Workspace,
  target: Option<Id>,
  going: &[Vec<u8>],
  found: &[Difference],
) -> Result<Vec<String>> {
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to) = (tree(store, ws.head)?, tree(store, target.or(ws.head))?);
  // The tracked files that are not as committed: each is written again.
  let mut changes: Vec<Change> = found.iter().filter_map(|(path, _, old)| old.map(|old| (path.clone(), Some(old)))).collect();
  let mut blocking = untracked_in_the_way(store, &ws.root, from, &changes, true, false)?;
  blocking.extend(in_the_way(&ws.root, &changes));
  // And what going to the target writes.
  changes = crate::manifest::diff(store, from, to)?;
  blocking.extend(in_the_way(&ws.root, &changes));
  blocking.extend(untracked_in_the_way(store, &ws.root, from, &changes, true, false)?);
  // Less what the reset removes itself before it writes: files added and in no commit.
  blocking.retain(|path| !going.contains(path));
  blocking.sort();
  blocking.dedup();
  Ok(shown_all(&blocking))
}

/// The workspace's files made what `changes` say, on top of what it has, as a move (to which the
/// commit the workspace goes to is added). Refused if one of those files was changed here.
///
/// `gone_is_unchanged`: a tracked file removed from disk is not a change in the way, as Git has it
/// for a merge: there is nothing on disk to lose, and the file is written back.
pub fn apply_plan(store: &mut Store, ws: &Workspace, changes: &[Change], command: &str, gone_is_unchanged: bool) -> Result<Move> {
  let changes = applied(store, ws, changes, gone_is_unchanged, false)?;
  let index = ws.load_index();
  let files = changes
    .into_iter()
    .map(|(path, entry)| {
      let was = index.get(&path).map(|known| (known.entry.mode, known.entry.id));
      (path, was, entry.map_or(Becomes::Gone, Becomes::File))
    })
    .collect();
  Ok(Move { command: command.to_string(), files, ..Move::default() })
}

/// Write the files of changes found to be writable (`applied`), and the index that knows them. Each
/// is swapped in, and what is taken out of its path is kept where it is not what was looked at.
fn write_changes(store: &mut Store, ws: &Workspace, changes: &[Change], command: &str) -> Result<Index> {
  let mut index = ws.load_index();
  let mut placed = Placed::default();
  let mut over = Over::begin(ws, command);
  for (path, entry) in changes {
    // What is outside the view is the commit's, not the disk's: nothing there is written.
    if !in_view(&ws.prefixes, path, false) {
      continue;
    }
    match over.put(store, ws, &index, path, *entry)? {
      Some(indexed) => placed.add(path.clone(), indexed),
      None => index.remove(path),
    }
    crate::limits::die_at("take-file");
  }
  over.end(store, ws, &index, changes, &mut placed)?;
  placed.into_index(&mut index);
  Ok(index)
}

/// Files written over what is in the workspace, one after another: each swapped in, and what comes
/// out of its path kept as a state where it is not what was there when it was last looked at (a
/// review of `nv take`: a file an editor saved in that window was written over, and was in no file
/// and no state).
struct Over {
  eols: Eols,
  ways: Ways,
  late: Late,
  _aside: SetAside,
}

impl Over {
  fn begin(ws: &Workspace, command: &str) -> Over {
    made_way_begin();
    Over { eols: Eols::of_worktree(&ws.root), ways: Ways::default(), late: Late::of(format!("nv {command}")), _aside: SetAside::hold() }
  }

  /// The file at `path` becomes `entry`, or none.
  fn put(&mut self, store: &mut Store, ws: &Workspace, index: &Index, path: &[u8], entry: Option<Entry>) -> Result<Option<Indexed>> {
    // Read before it is asked whether it was saved since the look: the other way about, one saved
    // between the two is what is then compared with, and is taken for what was looked at.
    let looked = Over::looked(ws, path);
    crate::limits::pause_at("take-looked");
    // One saved since the look is kept as it is.
    match saved_since_looked(store, ws, index, path, &mut self.eols)? {
      Since::Same => {}
      Since::Saved(found) => self.late.found(store, ws, path, found)?,
      Since::Unread => {
        return Err(format!(
          "{} was changed while files were written here, and may not be read: nothing to keep it as, so it is not written over",
          String::from_utf8_lossy(path)
        ));
      }
    }
    self.put_seen(store, ws, index, path, looked, entry)
  }

  /// The file at a path, byte for byte, whatever the rules of line endings make of it.
  fn looked(ws: &Workspace, path: &[u8]) -> Option<Entry> {
    let full = ws.root.join(to_path(path));
    match link_on_the_way(&ws.root, path) {
      Some(_) => None,
      None => std::fs::symlink_metadata(&full)
        .ok()
        .filter(|meta| meta.is_file() || meta.file_type().is_symlink())
        .and_then(|meta| read_content(&full, &meta).ok())
        .map(|(mode, bytes)| Entry { mode, id: object_id(Kind::Blob, &bytes) }),
    }
  }

  /// The same, where the caller found, after `looked` was read, that nothing at the path is to be
  /// kept: what comes out of it is kept where it is not that.
  fn put_seen(
    &mut self,
    store: &mut Store,
    ws: &Workspace,
    index: &Index,
    path: &[u8],
    looked: Option<Entry>,
    entry: Option<Entry>,
  ) -> Result<Option<Indexed>> {
    let full = ws.root.join(to_path(path));
    placing(&ws.root, "take-placing")?;
    if entry.is_some_and(|entry| entry.mode != MODE_GITLINK) && link_on_the_way(&ws.root, path).is_none() {
      remove_empty_below(&ws.root, path);
    }
    let (written, displaced) = match entry {
      Some(entry) => {
        let (eols, ways) = (&mut self.eols, &mut self.ways);
        let (written, displaced) = swapping(|| place_as(store, &ws.root, path, entry, eols, None, ways));
        (written.map(Some), displaced)
      }
      None => {
        self.ways.forget();
        let (_, aside) = unplace_setting_aside(&ws.root, path);
        // Still there, in a directory that may not be written, it is not one that was removed.
        let there = || match std::fs::symlink_metadata(&full) {
          Ok(meta) => !meta.is_dir(),
          Err(why) => !is_none_there(&why),
        };
        if aside.is_none() && link_on_the_way(&ws.root, path).is_none() && there() {
          return Err(format!(
            "cannot remove {}: may the directory it is in be written?",
            String::from_utf8_lossy(&crate::gitcli::quoted(path, false))
          ));
        }
        (Ok(None), aside.map(|aside| (full, aside)).into_iter().collect())
      }
    };
    self.late.keep(store, ws, displaced, |rel| if rel == path { looked } else { index.get(rel).map(|known| known.entry) })?;
    written
  }

  /// Each directory made where a link stood is given all the workspace had under it that was not
  /// written here (`fill_made_way`), and what was kept is said.
  fn end(mut self, store: &mut Store, ws: &Workspace, index: &Index, changes: &[Change], placed: &mut Placed) -> Result<()> {
    let own: std::collections::HashSet<&[u8]> = changes.iter().map(|(path, _)| path.as_slice()).collect();
    let filling = fill_made_way(store, &ws.root, index, &|path| own.contains(path))?;
    for (file, indexed) in filling.placed {
      placed.add(file, indexed);
    }
    self.late.keep(store, ws, filling.displaced, |_| None)?;
    drop(self.late);
    unfilled(ws, &filling.unwritten)
  }
}

/// The changes to write, file by file and what goes first, refused, with nothing
/// touched, where a file was changed here or something untracked is in the way. `empty_makes_way`:
/// not a directory with no file in it, however deep.
fn applied(store: &mut Store, ws: &Workspace, changes: &[Change], gone_is_unchanged: bool, empty_makes_way: bool) -> Result<Vec<Change>> {
  // A change to a whole directory is, on disk, the files that differ.
  let root = match ws.head {
    Some(head) => root_of(store, &head)?,
    None => None,
  };
  let changes = removals_first(crate::manifest::expand(store, root, changes)?);
  let changes = &changes;
  let (found, _) = status(ws, Look::Everywhere)?;
  let in_the_way: Vec<String> = found
    .iter()
    .filter(|(_, new, old)| !(gone_is_unchanged && new.is_none() && old.is_some()))
    .filter(|(path, _, _)| changes.iter().any(|(p, _)| p == path))
    .map(|(path, _, _)| String::from_utf8_lossy(path).into_owned())
    .collect();
  if !in_the_way.is_empty() {
    return Err(format!("Your local changes to the following files would be overwritten:\n\t{}", in_the_way.join("\n\t")));
  }
  // And what nv does not track, standing where something has to be written: found before the first write.
  let mut blocking = self::in_the_way(&ws.root, changes);
  blocking.extend(untracked_in_the_way(store, &ws.root, root, changes, false, false)?);
  // Directories with nothing in them are nobody's work, where what writes takes them away first.
  blocking.retain(|path| !(empty_makes_way && ws.root.join(to_path(path)).is_dir() && !holds_a_file(&ws.root.join(to_path(path)))));
  if !blocking.is_empty() {
    blocking.sort();
    blocking.dedup();
    return Err(format!(
      "The following untracked working tree files would be overwritten by merge:\n\t{}",
      shown_all(&blocking).join("\n\t")
    ));
  }
  Ok(changes.clone())
}

/// Take changes that did not come from the files: write them into the
/// workspace and record them as a snapshot, as if they had been made here.
/// Refused, with nothing touched, if one of those files was changed here.
pub fn take_changes(store: &mut Store, ws: &mut Workspace, changes: Vec<Change>, author: &str, command: &str) -> Result<Id> {
  // In nv's words: Git's are for what `nv git` answers as Git (thirtieth round: `nv unlink` was
  // refused with "Your local changes to the following files would be overwritten").
  let verb = command.split_whitespace().next().unwrap_or("link");
  let written = applied(store, ws, &changes, false, true).map_err(|why| {
    let listed = |said: &str| said.split_once(":\n\t").map(|(_, list)| list.split("\n\t").collect::<Vec<_>>().join(", "));
    if why.starts_with("Your local changes") {
      format!(
        "`nv {verb}` would write over changes made here to: {}. Nothing was touched: commit them, or put them back, first",
        listed(&why).unwrap_or_default()
      )
    } else if why.starts_with("The following untracked") {
      format!("these are not tracked, and stand where `nv {verb}` has to write: {}. Nothing was touched", listed(&why).unwrap_or_default())
    } else {
      why
    }
  })?;
  // The files are written in the order given (a link's directory, then the list of links); the
  // commit has them in every commit's.
  let changes = crate::manifest::in_order(changes);
  let id = Commit { parents: ws.head.into_iter().collect(), rest: rest_of(author, "snapshot"), changes }.store(store)?;
  store.flush()?;
  // The state the files are going to before the first of them is written: killed in between,
  // they are half the one and half the other, and recorded as they are they would be a change
  // nobody made (twenty-seventh round: a killed `nv link` left part of the directory, which the
  // next commit published as ordinary files, the link not written down).
  let before = ws.head.map_or("-".to_string(), |head| hex(&head));
  crate::write_durable(&taking(ws), format!("{} {before} {}\n", hex(&id), hex(command.as_bytes())))?;
  let mut index = write_changes(store, ws, &written, command)?;
  ws.log("snapshot", &id)?;
  crate::limits::die_at("take-logged");
  ws.head = Some(id);
  ws.save()?;
  crate::limits::die_at("take-head");
  index.save()?;
  std::fs::remove_file(taking(ws)).map_err(|e| format!("cannot remove {}: {e}", taking(ws).display()))?;
  Ok(id)
}

/// The note `take_changes` leaves from before it writes the first file until the workspace says
/// it is at what they make: `<snapshot> <commit it was on, or -> <command>`.
pub fn taking(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("taking")
}

/// The command of a `take_changes` cut short, if one was.
pub fn taken_half(ws: &Workspace) -> Option<String> {
  let text = crate::taken::read_note(&taking(ws))?;
  let command = text.split_whitespace().nth(2).and_then(unhex).and_then(|b| String::from_utf8(b).ok());
  Some(command.unwrap_or_else(|| "link".to_string()))
}

/// Whether this is a directory with anything in it, however deep, but directories; or one that
/// cannot be looked through.
fn holds_a_file(dir: &Path) -> bool {
  if !std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()) {
    return false;
  }
  let Ok(listing) = std::fs::read_dir(dir) else { return true };
  listing.into_iter().any(|entry| match entry {
    Ok(entry) => !entry.file_type().is_ok_and(|t| t.is_dir()) || holds_a_file(&entry.path()),
    Err(_) => true,
  })
}

/// What a `take_changes` cut short left at a path.
#[derive(PartialEq, Eq)]
enum Half {
  Written,
  Not,
  /// Neither what it was to be nor what it was: someone's since.
  Other,
}

fn half_written(store: &mut Store, ws: &Workspace, eols: &mut Eols, from: Option<Id>, path: &[u8], entry: Option<Entry>) -> Result<Half> {
  if on_disk_is(store, ws, eols, path, entry.map(|entry| (entry.mode, entry.id)))? {
    return Ok(Half::Written);
  }
  let before = match from {
    // A directory was no file: gone or still there, what is at its path is no one's edit of it.
    Some(root) => crate::manifest::lookup(store, root, path)?.filter(|e| !e.is_dir()).map(|entry| (entry.mode, entry.id)),
    None => None,
  };
  // But what was written in it since is, and it stays, with the directory it is in.
  let written_in = entry.is_some_and(|e| e.mode != MODE_GITLINK) && holds_a_file(&ws.root.join(to_path(path)));
  Ok(if written_in || !on_disk_is(store, ws, eols, path, before)? { Half::Other } else { Half::Not })
}

/// Beside Git, a `take_changes` cut short that Git has moved past since is given up, as a restore
/// is (`given_up_once_git_moved`): its note goes, and what it wrote stays as files on disk.
fn give_up_taking(ws: &Workspace) -> Result<()> {
  let command = taken_half(ws).unwrap_or_default();
  std::fs::remove_file(taking(ws)).map_err(|e| format!("cannot remove {}: {e}", taking(ws).display()))?;
  crate::sync_dir(&ws.root.join(META)).map_err(|e| format!("{}: {e}", ws.root.join(META).display()))?;
  eprintln!(
    "nv: a `nv {command}` was cut short while it was writing files here, and Git has moved since: it is given up, and the files stay as it and Git left them. `nv {command}` again brings the rest"
  );
  Ok(())
}

/// Whether the workspace stands elsewhere than a `take_changes` cut short was going from and to.
fn moved_past_taking(ws: &Workspace) -> bool {
  let Some(text) = crate::taken::read_note(&taking(ws)) else { return false };
  let mut ids = text.split_whitespace().take(2).map(|field| unhex(field).and_then(|b| Id::try_from(b).ok()));
  matches!((ids.next(), ids.next()), (Some(Some(target)), Some(was)) if ws.head != Some(target) && ws.head != was)
}

/// Remove a directory where it has nothing in it but directories with nothing in them. Each is
/// removed from the directory it is in as that is held open: a link put in the place of one since
/// is not followed.
fn remove_empty_below(root: &Path, path: &[u8]) {
  let dir = root.join(to_path(path));
  if std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) && !holds_a_file(&dir) {
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
      remove_empty_below(root, &[path, b"/", entry.file_name().as_bytes()].concat());
    }
    crate::limits::pause_at("take-empty");
    if let Ok(at) = under(root, path, false) {
      let _ = remove_at(&at, true);
    }
  }
}

/// Finish a `take_changes` cut short, from its note: each file not yet what it was to become is
/// written, except one that is neither that nor what it was, which someone changed since and
/// which stays as it is, a change on top. Says whether there was one.
///
/// Another workspace's checkpoint is not finished over such a change: left as it is, the file
/// would be this writer's answer to what never came (a review of `nv take`: a file made here after
/// the kill, under the name of one still to come, was then taken for the later of the two by its
/// other writer, whose own it replaced). What was written of it is put back, and it is taken anew.
pub fn finish_taking(store: &mut Store, ws: &mut Workspace) -> Result<bool> {
  let Some(text) = crate::taken::read_note(&taking(ws)) else {
    // Nothing else is to be done while something stands there that is not read.
    return match std::fs::symlink_metadata(taking(ws)) {
      Ok(_) => Err(format!("{} is not a note nv wrote: look at it, and remove it if it is nothing", taking(ws).display())),
      Err(_) => Ok(false),
    };
  };
  let fields: Vec<&str> = text.split_whitespace().collect();
  let id = |field: Option<&&str>| field.and_then(|f| unhex(f)).and_then(|b| Id::try_from(b).ok());
  let not_ours = || format!("{} is not a note nv wrote: look at it, and remove it if it is nothing", taking(ws).display());
  let Some(target) = id(fields.first()).filter(|target| store.get(target).is_ok_and(|bytes| bytes.is_some())) else {
    return Err(not_ours());
  };
  let was = match fields.get(1) {
    Some(&"-") => None,
    field => Some(id(field).ok_or_else(not_ours)?),
  };
  // Killed once it said where the workspace is and before its index was written, the files are
  // what the change makes and the index does not know them: they are looked at again, not taken
  // for changes made here (thirtieth round: `nv link` again, as the note advised, was refused for
  // "changes made here that linking would write over", the link's own files).
  {
    if ws.head != Some(target) && ws.head != was {
      if crate::colocated::shared(&ws.root) {
        give_up_taking(ws)?;
        return Ok(false);
      }
      return Err(format!(
        "{} says a change was being written onto {}, and the workspace is on {}: look at it, and remove it to go on from the files as they are",
        taking(ws).display(),
        was.map_or("nothing".to_string(), |id| hex(&id)[..12].to_string()),
        ws.head.map_or("nothing".to_string(), |id| hex(&id)[..12].to_string())
      ));
    }
    let root = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
    let (from, to) = (root(store, was)?, root(store, Some(target))?);
    let command = taken_half(ws).unwrap_or_default();
    let mut over = Over::begin(ws, &command);
    let mut changed = Vec::new();
    if command == "take" && ws.head != Some(target) {
      for (path, entry) in crate::manifest::diff(store, from, to)?.into_iter().filter(|(path, _)| in_view(&ws.prefixes, path, false)) {
        if half_written(store, ws, &mut over.eols, from, &path, entry)? == Half::Other {
          changed.push(shown(&path));
        }
      }
    }
    let undo = !changed.is_empty();
    let (from, to) = if undo { (to, from) } else { (from, to) };
    let changes: Vec<Change> =
      crate::manifest::diff(store, from, to)?.into_iter().filter(|(path, _)| in_view(&ws.prefixes, path, false)).collect();
    let mut index = ws.load_index();
    let mut placed = Placed::default();
    let mut kept = Vec::new();
    let changes = removals_first(changes);
    for (path, entry) in &changes {
      let (path, entry) = (path.clone(), *entry);
      let looked = Over::looked(ws, &path);
      match half_written(store, ws, &mut over.eols, from, &path, entry)? {
        // Written before the kill: what it is, the next look says.
        Half::Written => {
          match entry {
            Some(entry) => index.insert(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 }),
            None => {
              unplace_left(&ws.root, &path);
              over.ways.forget();
              index.remove(&path);
            }
          }
          continue;
        }
        Half::Other => {
          kept.push(String::from_utf8_lossy(&path).into_owned());
          continue;
        }
        Half::Not => {}
      }
      match over.put_seen(store, ws, &index, &path, looked, entry)? {
        Some(indexed) => placed.add(path.clone(), indexed),
        None => index.remove(&path),
      }
    }
    over.end(store, ws, &index, &changes, &mut placed)?;
    if undo {
      placed.into_index(&mut index);
      index.save()?;
      eprintln!(
        "nv: changed since the `nv {command}` was cut short: {}. What it had written here is put back, and nothing of it is in",
        changed.join(", ")
      );
      std::fs::remove_file(taking(ws)).map_err(|e| format!("cannot remove {}: {e}", taking(ws).display()))?;
      return Ok(false);
    }
    if !kept.is_empty() {
      eprintln!(
        "nv: changed since the `nv {}` was cut short, and left as they are: {}",
        taken_half(ws).unwrap_or_default(),
        kept.join(", ")
      );
    }
    if ws.head != Some(target) {
      ws.log("snapshot", &target)?;
      ws.head = Some(target);
      ws.save()?;
    }
    placed.into_index(&mut index);
    index.save()?;
  }
  std::fs::remove_file(taking(ws)).map_err(|e| format!("cannot remove {}: {e}", taking(ws).display()))?;
  Ok(true)
}

/// Put back, from the commit the workspace is on, the files among `paths`
/// (or under them) that differ from it. Files the commit does not have are
/// left alone. Returns how many were put back.
pub fn restore(store: &mut Store, ws: &Workspace, paths: &[Vec<u8>]) -> Result<usize> {
  let under =
    |path: &[u8]| paths.iter().any(|p| p.is_empty() || p == path || (path.len() > p.len() && path.starts_with(p) && path[p.len()] == b'/'));
  let (found, _) = status(ws, Look::Everywhere)?;
  // Whole or not begun: what stands in the way of one of the files is found before any is written.
  let wanted: Vec<Change> =
    found.iter().filter(|(path, _, old)| old.is_some() && under(path)).map(|(path, _, old)| (path.clone(), *old)).collect();
  let blocking = blocked(store, ws, &wanted)?;
  if !blocking.is_empty() {
    return Err(format!("these are not tracked, and stand where a tracked file has to be written: {}", blocking.join(", ")));
  }
  let mut index = ws.load_index();
  let mut placed = Placed::default();
  let mut restored = 0;
  let mut eols = Eols::of_worktree(&ws.root);
  let mut ways = Ways::default();
  for (path, _, old) in found {
    if let Some(entry) = old.filter(|_| under(&path)) {
      placed.add(path.clone(), place_as(store, &ws.root, &path, entry, &mut eols, None, &mut ways)?);
      restored += 1;
    }
  }
  placed.into_index(&mut index);
  index.save()?;
  Ok(restored)
}

/// Say the workspace is on `target` without touching its files: what the
/// files then differ by is whatever lies between the two commits.
pub fn move_head(store: &mut Store, ws: &mut Workspace, target: Option<Id>) -> Result<()> {
  move_head_trusting(store, ws, target, &|_| false).map(drop)
}

/// A file Git takes for what the commit has, though what nv records of it is other bytes (a clean
/// filter, `ident`): its path, what a look records of the file, and what the commit has.
pub type SameToGit = (Vec<u8>, Entry, Entry);

/// `move_head`, where for some paths the caller knows Git to take the file on disk for what the
/// commit has: Git said so, having put the file through its own filters.
///
/// What nv records of a file is the file. One whose bytes are the commit's, as a look reads
/// them, is vouched for from here on; one whose bytes are not is still what the next look
/// records, from the disk, and is returned, for the caller to note that Git takes it for the
/// commit's. Recording the commit's bytes for it would make the state, and whatever went back
/// to it, the filter's output (sixteenth round: a token a clean filter keeps out of Git was
/// written over by the placeholder the filter puts in its place).
pub(crate) fn move_head_trusting(
  store: &mut Store,
  ws: &mut Workspace,
  target: Option<Id>,
  as_committed: &dyn Fn(&[u8]) -> bool,
) -> Result<Vec<SameToGit>> {
  let root = |store: &mut Store, id: Option<Id>| match id {
    Some(id) => root_of(store, &id),
    None => Ok(None),
  };
  let (from, to) = (root(store, ws.head)?, root(store, target)?);
  let mut index = ws.load_index();
  let mut eols = Eols::of_worktree(&ws.root);
  let modes = modes_trusted(&ws.root);
  let mut same = Vec::new();
  // The index of a view knows only what the view sees: what is outside it is on no disk here, and
  // known to the index it would be a file gone, and the next commit its removal (thirty-fourth
  // round, F2: a soft reset in a view, and the commit after it removed `d2/g`).
  let changed = crate::manifest::diff(store, from, to)?.into_iter().filter(|(path, _)| in_view(&ws.prefixes, path, false));
  for (path, entry) in changed {
    match entry {
      Some(entry) if as_committed(&path) => {
        let full = ws.root.join(to_path(&path));
        // Its size and times before it is read: a write after them is a change to the next look.
        let now = indexed(&full, entry);
        match recorded_as(&full, &path, Some(entry), &mut eols, modes) {
          Some(found) if found == entry => index.insert(path, now),
          found => {
            if let Some(found) = found {
              same.push((path.clone(), found, entry));
            }
            // A look that trusts reported writes is told of it: what it holds is not the commit's.
            ws.record(&path)?;
            index.insert(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 });
          }
        }
      }
      // Known to be this entry in the commit; whether the file still is, is for the next look to say.
      Some(entry) => index.insert(path, Indexed { entry, size: 0, mtime: 0, ctime: 0 }),
      None => index.remove(&path),
    }
  }
  // The files did not move with the head, so here the index goes first: see `Workspace::save`.
  // Killed after it, the workspace is still on its head, and the index would no longer know a
  // file only that head has: its going would never be seen, and the next commit would publish
  // it (seventieth round: a look in Git's terms, cut short as it set the snapshots aside, and
  // the next `nv commit` published a file that was gone). What the index says while the head
  // has not moved is noted first, as a commit notes it (`load_index`): the head's entries.
  let ahead = ws.root.join(META).join(INDEX_AHEAD);
  let noted = match ws.head {
    Some(was) if ws.head != target => {
      let carried = carried_ahead(ws);
      let held: Vec<(Vec<u8>, Option<Entry>)> =
        crate::manifest::diff(store, to, from)?.into_iter().filter(|(path, _)| in_view(&ws.prefixes, path, false)).collect();
      let lines = format!("{carried}{}", index_ahead_entries(&held));
      crate::write_whole(&ahead, format!("- {} {}\n{lines}", hex(&was), lines.lines().count()))?;
      true
    }
    _ => false,
  };
  (ws.base, ws.head) = (target, target);
  index.save()?;
  crate::limits::die_at("move-head-index-saved");
  ws.save()?;
  if noted {
    let _ = std::fs::remove_file(&ahead);
  }
  Ok(same)
}

/// What a look would record of the file at `full` now, as `compare_at` reads it: its mode, and
/// its bytes as its rules store them where they are not stored as they are. `known` is what the
/// index has of it. `None` where there is no file or link there, or it cannot be read.
fn recorded_as(full: &Path, path: &[u8], known: Option<Entry>, eols: &mut Eols, modes: bool) -> Option<Entry> {
  let meta = std::fs::symlink_metadata(full).ok().filter(|meta| meta.is_file() || meta.file_type().is_symlink())?;
  let (mode, bytes) = read_content(full, &meta).ok()?;
  let mode = as_git_mode(mode, known.map(|k| k.mode), modes);
  let as_is = Entry { mode, id: object_id(Kind::Blob, &bytes) };
  // The bytes stored are what the rules store now, or the file is not what was stored (as `compare_at`).
  if (known == Some(as_is) && eols.none()) || mode == MODE_LINK {
    return Some(as_is);
  }
  Some(eols.to_store_at(path, &bytes, known.map(|k| k.id)).map_or(as_is, |stored| Entry { mode, id: object_id(Kind::Blob, &stored) }))
}

/// The tracked files that are not, by their size and times, what the index has: one stat each,
/// on as many threads as `finish` uses, and nothing read.
fn changed_since_looked(ws: &Workspace) -> Vec<Vec<u8>> {
  let entries = ws.load_index().entries();
  let modes = modes_trusted(&ws.root);
  let part = |chunk: &[(Vec<u8>, Indexed)]| -> Vec<Vec<u8>> {
    chunk
      .iter()
      .filter(|(path, known)| {
        known.entry.mode != MODE_GITLINK
          && !std::fs::symlink_metadata(ws.root.join(to_path(path))).is_ok_and(|meta| unchanged(known, &meta, Ctimes::Noted, modes))
      })
      .map(|(path, _)| path.clone())
      .collect()
  };
  let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8).min(entries.len() / 256 + 1);
  if threads <= 1 {
    return part(&entries);
  }
  let size = entries.len().div_ceil(threads);
  std::thread::scope(|scope| {
    let running: Vec<_> = entries.chunks(size).map(|chunk| scope.spawn(move || part(chunk))).collect();
    // A thread that stopped vouches for nothing: every file of its part is looked at in the copy.
    running
      .into_iter()
      .zip(entries.chunks(size))
      .flat_map(|(thread, chunk)| thread.join().unwrap_or_else(|_| chunk.iter().map(|(p, _)| p.clone()).collect()))
      .collect()
  })
}

/// The names in the copy `to` of what is not tracked, in each directory of the workspace that
/// changed (by its file system's word: a name made, removed or renamed in it) at or after `since`:
/// files made, or renamed to, after the fork's look. Asked of each directory the index knows, one
/// stat each; only those that changed are listed. A directory nobody touched since is as the look
/// saw it, and what was not tracked there then the look found.
fn made_since_looked(ws: &Workspace, to: &Path, since: std::time::SystemTime) -> Vec<Vec<u8>> {
  use std::os::unix::fs::MetadataExt;
  let index = ws.load_index();
  let since = since.duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
  let mut dirs: std::collections::BTreeSet<&[u8]> = std::collections::BTreeSet::new();
  dirs.insert(b"");
  let entries = index.entries_borrowed();
  for (path, _) in &entries {
    let mut path = *path;
    while let Some(slash) = path.iter().rposition(|&b| b == b'/') {
      path = &path[..slash];
      if !dirs.insert(path) {
        break;
      }
    }
  }
  let mut made = Vec::new();
  for dir in dirs {
    let changed = std::fs::symlink_metadata(ws.root.join(to_path(dir)))
      .map_or(true, |meta| std::time::Duration::new(meta.ctime().max(0) as u64, meta.ctime_nsec().clamp(0, 999_999_999) as u32) >= since);
    if !changed {
      continue;
    }
    let Ok(listing) = std::fs::read_dir(to.join(to_path(dir))) else { continue };
    for entry in listing.flatten() {
      let name = entry.file_name().into_vec();
      if dir.is_empty() && (name == META.as_bytes() || name == b".git") {
        continue;
      }
      let path = if dir.is_empty() { name } else { [dir, b"/", &name].concat() };
      if index.get(&path).is_none() && !index.has_under(&path) {
        made.push(path);
      }
    }
  }
  made
}

/// A second workspace with everything the first has on disk, tracked or not,
/// sharing its blocks until either side writes.
pub fn fork(from: &Path, to: &Path) -> Result<()> {
  fork_checked(from, to, &|_| Ok(()))
}

/// `fork`, refused where `check` refuses the workspace as it is once it is held: what was made
/// there while the fork started is counted (sixty-second round: a commit made then was not).
pub fn fork_checked(from: &Path, to: &Path, check: &dyn Fn(&Workspace) -> Result<()>) -> Result<()> {
  fork_as(from, to, check, true)
}

/// A fork that something is tried in and that is removed after: it is not put on the store's list
/// of the workspaces that stand on it, which is only ever added to.
pub(crate) fn fork_to_try(from: &Path, to: &Path) -> Result<()> {
  fork_as(from, to, &|_| Ok(()), false)
}

fn fork_as(from: &Path, to: &Path, check: &dyn Fn(&Workspace) -> Result<()>, stays: bool) -> Result<()> {
  let opened = Workspace::open(from)?;
  if to.exists() {
    // A fork cut short leaves nothing under the name (it copies beside it), so what is there is
    // something else, and is said as that (thirtieth round: it was said to be what a killed fork
    // leaves, which no fork leaves since the twenty-ninth).
    let workspace = to.join(META).join("index.root").is_file();
    return Err(match workspace {
      true => format!("{} already exists, and is a workspace. Nothing was touched; fork to a name nothing has", to.display()),
      false => format!("{} already exists. Nothing was touched; fork to a name nothing has", to.display()),
    });
  }
  // A copy inside what it is a copy of would be files of the original, and copied into itself.
  let inside = |dir: &Path| std::fs::canonicalize(dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))).ok();
  if let (Some(whole), Some(parent)) = (std::fs::canonicalize(from).ok(), inside(to))
    && parent.starts_with(&whole)
  {
    return Err(format!("{} is inside {}: a fork goes beside the workspace, not in it", to.display(), from.display()));
  }
  // The copy is made in a directory of this process's own beside the target, which says what it
  // is before anything is copied into it, and is put in the target's place whole once it is a
  // workspace: a kill leaves no target, and what it left beside it is removed by the next fork
  // made there (twenty-ninth round: killed while it linked the store's files, a fork left a
  // workspace whose store was not one, and the next fork said only that it existed).
  let (parent, name) = match (to.parent(), to.file_name()) {
    (Some(parent), Some(name)) => (if parent.as_os_str().is_empty() { Path::new(".") } else { parent }.to_path_buf(), name.to_os_string()),
    _ => return Err(format!("{} is no directory a fork can be made in", to.display())),
  };
  let own = match name.to_str() {
    Some(text) if text.len() <= 200 => format!(".{text}.nv-fork-"),
    _ => format!(".nv-fork-{}-", &blake3::hash(name.as_encoded_bytes()).to_hex()[..16]),
  };
  let clear = |beside: &Path| {
    let says = beside.join(FORKING);
    if std::fs::symlink_metadata(beside).is_ok_and(|meta| meta.is_dir())
      && std::fs::symlink_metadata(&says).is_ok_and(|meta| meta.is_file())
    {
      remove_copied(&beside.join("files"));
      // The note last: killed here, what is left still says what it is.
      let _ = std::fs::remove_file(&says);
    }
    // Only where nothing is in it, which is all `remove_dir` removes.
    let _ = std::fs::remove_dir(beside);
  };
  let me = std::process::id();
  for entry in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
    let left = entry.file_name();
    let whose = left.to_str().and_then(|left| left.strip_prefix(own.as_str())).and_then(|pid| pid.parse::<u32>().ok());
    if whose.is_some_and(|pid| pid == me || process_gone(pid)) {
      clear(&entry.path());
    }
  }
  let beside = parent.join(format!("{own}{me}"));
  std::fs::create_dir(&beside).map_err(|e| format!("cannot create {}: {e}", beside.display()))?;
  let made = std::fs::write(beside.join(FORKING), format!("a fork of {}\n", from.display()))
    .map_err(|e| format!("cannot write {}: {e}", beside.join(FORKING).display()))
    .and_then(|()| fork_into(from, &opened, &beside.join("files"), check))
    .and_then(|()| match stays {
      true => Ok(()),
      false => crate::write_whole(&beside.join("files").join(META).join(TRYING), format!("a copy of {}\n", from.display())),
    })
    .and_then(|()| {
      crate::limits::die_at("fork-made");
      if std::fs::symlink_metadata(to).is_ok() {
        return Err(format!("{} already exists", to.display()));
      }
      std::fs::rename(beside.join("files"), to).map_err(|e| format!("cannot put the fork at {}: {e}", to.display()))
    })
    // A fork of a workspace that stands on another's store stands on it too (eighty-sixth round:
    // not on the store's list, it was not found when nv was taken out of the directory it is in).
    .and_then(|()| match Workspace::open(to).ok().and_then(|ws| std::fs::canonicalize(ws.store).ok()) {
      Some(store) if stays => note_standing(&store, to),
      Some(_) => Ok(()),
      None => Ok(()),
    });
  clear(&beside);
  made
}

/// Append records of `what` to the log of the workspace at `root`, in one write. A kill can tear
/// the last record; the next then starts on a line of its own, leaving the torn one to name nothing.
fn log_at(root: &Path, what: &str, ids: &[Id]) -> Result<()> {
  use std::io::{Read, Seek};
  let path = root.join(META).join("oplog");
  still_held(&path)?;
  let mut file = std::fs::File::options().read(true).append(true).create(true).open(path).map_err(|e| e.to_string())?;
  let at = now_nanos() / 1_000_000;
  let mut record: String = ids.iter().map(|id| format!("{at} {what} {}\n", hex(id))).collect();
  let mut last = [0u8; 1];
  if file.seek(std::io::SeekFrom::End(-1)).is_ok() && file.read_exact(&mut last).is_ok() && last[0] != b'\n' {
    record.insert(0, '\n');
  }
  crate::append_whole(&mut file, record.as_bytes()).map_err(|e| e.to_string())
}

/// Remove a directory that was copied, whatever modes were copied with it: only the directories
/// are given modes that let it, because a file in it may be one with a name outside as well (a
/// review of `nv take`: `chmod -R` changed the modes of the store's logs, which a fork has as the
/// same files, and of what a build had linked in from its cache). No link is followed.
pub(crate) fn remove_copied(dir: &Path) {
  if !std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()) {
    return;
  }
  if std::fs::remove_dir_all(dir).is_ok() {
    return;
  }
  let mut within = vec![dir.to_path_buf()];
  while let Some(at) = within.pop() {
    let Ok(meta) = std::fs::symlink_metadata(&at) else { continue };
    if meta.permissions().mode() & 0o700 != 0o700 {
      let _ = std::fs::set_permissions(&at, std::fs::Permissions::from_mode(meta.permissions().mode() | 0o700));
    }
    for entry in std::fs::read_dir(&at).into_iter().flatten().flatten() {
      if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
        within.push(entry.path());
      }
    }
  }
  let _ = std::fs::remove_dir_all(dir);
}

/// Where a fork is being made: a note of it in the directory beside the target the copy is made in.
pub(crate) const FORKING: &str = "forking";

/// What says, in its `.nv`, that a workspace is a copy something is tried in (`fork_to_try`), held
/// by the process that tries it.
pub(crate) const TRYING: &str = "trying";

/// `fork`'s copy of `from`, made at `to`, which is not there yet, and made a workspace.
fn fork_into(from: &Path, opened: &Workspace, to: &Path, check: &dyn Fn(&Workspace) -> Result<()>) -> Result<()> {
  // The index goes along with the files. It is brought up to date first, with nobody else at the
  // workspace: an edit the index has not seen would otherwise be, in the fork, an edit nobody can see.
  // Where the workspace stands is read with the lock held, as the files are copied: a restore that
  // ran before it was taken would otherwise leave the fork's log naming a state its files are not
  // (forty-sixth round).
  let (differing, head) = {
    crate::limits::pause_at("fork-opened");
    let _lock = lock(from)?;
    let now = Workspace::open(from)?;
    check(&now)?;
    // Files half written by a command cut short are neither state: not copied as either. Looked
    // for once the workspace is the fork's: a command still at work is not one cut short
    // (sixtieth round: a fork during a restore said the restore was cut short).
    interrupted(&now)?;
    let head = now.head;
    // Before the look, and a second earlier: the file system's clock may lag the one asked here.
    let looked_at = std::time::SystemTime::now() - std::time::Duration::from_secs(1);
    let (found, _) = status(&now, Look::Everywhere)?;
    crate::limits::pause_at("fork-looked");
    // A store inside the workspace is not copied with it byte for byte where it need not be.
    #[cfg(target_os = "linux")]
    let cloned = {
      let inside = from.join(META).join("store");
      let store_inside = std::fs::symlink_metadata(&inside).is_ok_and(|m| m.is_dir())
        && std::fs::symlink_metadata(from.join(META)).is_ok_and(|m| m.is_dir())
        && std::fs::canonicalize(&inside).is_ok_and(|inside| inside == opened.store);
      if store_inside { clone_around_store(from, to) } else { clone_tree(from, to) }
    };
    #[cfg(not(target_os = "linux"))]
    let cloned = {
      let _ = opened;
      clone_tree(from, to)
    };
    // Half a copy is taken away with the directory it was made in.
    if let Err(e) = cloned {
      return Err(format!("cannot copy {}: {e}", from.display()));
    }
    // What was copied is of the workspace whose lock this is only while that workspace is still
    // where it was: one put in its place while the copy was made gave its files and its `.nv`
    // to a fork that said it was of the first (sixty-sixth round: the fork's push took the other
    // workspace's work off the ref).
    still_held(&from.join(META).join("lock"))?;
    // A file changed in the original after that look, while the copy was being made, by a writer
    // that does not wait for nv's lock, may have been given back its size and its time: in the
    // copy its new bytes would pass for what the index has (mizchi/newvcs#24). When it last
    // changed, by the original's file system, is what says so; looked at once more, now.
    let after = Workspace::open(from)?;
    let mut moved = changed_since_looked(&after);
    // Nor is a file made, or renamed to, in that time, which no index vouches for and no look found
    // (fifty-eighth round: a `commit --recorded` in the fork left it out, or published the file
    // renamed as removed).
    moved.extend(made_since_looked(&after, to, looked_at));
    moved.extend(found.into_iter().map(|(path, _, _)| path));
    (moved, head)
  };
  // The watcher of the workspace forked from is not the fork's, nor is one meant to run there
  // (seventeenth round: a fresh fork said its watcher was not running).
  for note in crate::watch::NOTES {
    let _ = std::fs::remove_file(to.join(META).join(note));
  }
  // Nor is what a command that was killed there left in the middle of writing: that is where it was
  // written, and is found there (a review of `nv take`: a line saved as it was killed was said to be
  // kept in the copy the next one made, which was gone when it said so).
  let writing = to.join(META).join("writing");
  if std::fs::symlink_metadata(&writing).is_ok_and(|meta| meta.is_dir()) {
    let _ = std::fs::remove_dir_all(&writing);
  }
  // What differed from the index, or changed after the look, is not taken on its word in the copy.
  // Nor is it left out of what was reported there: a write the watcher of the original had not yet
  // reported when the copy was made is one nobody will report in the fork, and a command given
  // `--recorded` there would take the state without it (thirty-first round: a commit of nothing,
  // and a restore that left the edit and said it had gone to the state).
  if !differing.is_empty() {
    let all: Vec<u8> = differing.iter().flat_map(|path| path.iter().copied().chain([0])).collect();
    let journal = to.join(META).join("journal");
    let mut file = std::fs::File::options().append(true).create(true).open(&journal).map_err(|e| format!("{}: {e}", journal.display()))?;
    crate::append_whole(&mut file, &all).map_err(|e| format!("{}: {e}", journal.display()))?;
    let mut index = Index::open(&to.join(META));
    for path in &differing {
      if let Some(known) = index.get(path) {
        index.insert(path.clone(), Indexed { mtime: 0, ..known });
      }
    }
    index.save()?;
  }
  // A push of the parent's not heard back from is the parent's to withdraw: the fork's copy of
  // the note does not name the sending, so the fork sends it again, or finds it landed, and never
  // takes back what the parent sent (seventy-fifth round).
  let pushing = to.join(META).join("pushing");
  if let Ok(text) = std::fs::read_to_string(&pushing) {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() > 5 {
      crate::write_whole(&pushing, words[..5].join(" "))?;
    }
  }
  // Where the fork's own log begins: what the parent pushed before it is not the fork's.
  log_at(to, "fork", &[head.unwrap_or([0; 32])])?;
  // The note of which directory the index is about, written last and saying "a copy": every file
  // of the fork changed, to the file system, before this did, and one that changes later is an edit.
  crate::write_whole(&to.join(META).join("index.root"), FORKED)
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Sixty-ninth round: a restore cut short half-way by a full disk (the files of directories
  /// that had become files removed, the state's not yet written) exited 2, which an agent reads as
  /// a refusal that did nothing. It did something, in part, and says how to finish: 1, as a restore
  /// done but for some files. A refusal before it wrote is still 2.
  #[test]
  fn a_restore_cut_short_is_one_that_did_something() {
    let cut = format!("cannot write here: No space left on device (os error 28)\n{RESTORE_CUT_SHORT}: some may be the state's");
    assert!(restore_did_something(&cut));
    assert!(restore_did_something("restored, except that these could not be written: a.txt"));
    assert!(!restore_did_something("these directories may not be written in, and the restore has to make or remove something in them: d"));
  }

  /// Sixty-sixth round: on a file system that keeps whole seconds (ext3, ext4 with small inodes,
  /// HFS+, FAT), a time on the second says only that the change was in that tick. A change in
  /// the same tick as a look, or as nv's own write, is not taken for one made before it.
  #[test]
  fn a_time_kept_in_whole_seconds_is_doubted_for_its_whole_tick() {
    let second = 1_797_000_000u128 * 1_000_000_000;
    // Fine times: only `RACY_NANOS`.
    assert!(racy(second + 1, second + 1 + RACY_NANOS - 1, false));
    assert!(!racy(second + 1, second + 1 + RACY_NANOS, false));
    // Whole seconds: the tick too, two seconds for FAT.
    assert!(racy(second, second + 900_000_000, true));
    assert!(racy(second, second + COARSE_NANOS, true));
    assert!(!racy(second, second + COARSE_NANOS + RACY_NANOS, true));
    // A modification time set to the second on a fine file system is judged as Git judges it.
    assert!(!racy(second, second + RACY_NANOS, false));
    // Written by a moment: a fine time at or before it; a whole second only a tick before.
    assert!(changed_by(second + 5, second + 5));
    assert!(!changed_by(second + 6, second + 5));
    assert!(!changed_by(second, second + 400_000_000));
    assert!(changed_by(second, second + COARSE_NANOS));
  }

  /// Sixty-seventh round: on a file system that keeps whole seconds, a `chmod` (or a hard link, or
  /// nv's own fork) moved a file's ctime to the second and left its mtime old; a look noted both,
  /// and an edit of the same size in that second with its mtime put back had all three as noted.
  /// The edit was in no state, and a commit published the bytes before it. A file whose ctime is
  /// within its tick is noted as one to read again, whatever its mtime.
  #[test]
  fn a_file_changed_in_any_way_within_its_tick_is_read_again() {
    let second = 1_797_000_000u128 * 1_000_000_000;
    let old = second - 3_600 * 1_000_000_000;
    assert_eq!(noted_mtime(old, second, second + 400_000_000), 0);
    assert_eq!(noted_mtime(old, second, second + COARSE_NANOS + RACY_NANOS), old);
    // A fine ctime is Git's rule: the mtime is judged as it is.
    assert_eq!(noted_mtime(old, second + 3, second + 3 + 1_000), old);
    assert_eq!(noted_mtime(second + 1, second + 3, second + 3 + 1_000), 0);
  }

  /// Sixty-seventh round: a file looked at, then written in place with the same size in the same
  /// second, on a file system that keeps whole seconds, had every time it had when it was looked
  /// at, and a restore or a sync wrote over the edit. A moment taken while the file could still
  /// change with nothing to tell it by does not say what the file holds.
  #[test]
  fn a_moment_taken_within_the_files_tick_does_not_name_what_it_holds() {
    let second = 1_797_000_000i64;
    let at = |s: i64, n: i64| -> Moment { (5, s, n, s, n, 0o100644, (1, 2)) };
    let nanos = |s: i64, n: i64| s as u128 * 1_000_000_000 + n as u128;
    // Whole seconds: not before the tick is over.
    assert!(!settled(at(second, 0), nanos(second, 900_000_000)));
    assert!(!settled(at(second, 0), nanos(second + 1, 999_000_000)));
    assert!(settled(at(second, 0), nanos(second + 2, RACY_NANOS as i64)));
    // Fine times: past `RACY_NANOS`.
    assert!(!settled(at(second, 7), nanos(second, 7 + RACY_NANOS as i64 - 1)));
    assert!(settled(at(second, 7), nanos(second, 7 + RACY_NANOS as i64)));
  }

  /// A review of the pull request: a note of a move written by a build that noted bytes to write
  /// without their mode (`b:<id>`) was read back with a plain file's mode, and the finishing of the
  /// move took away an executable's bit. The mode is the one the file had.
  #[test]
  fn a_note_of_bytes_without_a_mode_keeps_the_mode_the_file_had() {
    let id = hex(&[7u8; 32]);
    let text = format!("{}\nfile {} 100755:{id} b:{id}\nfile {} - b:{id}\nend\n", hex(b"merge"), hex(b"run.sh"), hex(b"new.txt"));
    let planned = Move::read(&text).expect("a whole note");
    let modes: Vec<Becomes> = planned.files.iter().map(|(_, _, becomes)| *becomes).collect();
    assert_eq!(modes, [Becomes::Bytes(Entry { mode: 0o100755, id: [7; 32] }), Becomes::Bytes(Entry { mode: 0o100644, id: [7; 32] })]);
  }

  /// Forty-eighth round: a file read while one long write to it went on was noted by its size once
  /// the write was done, and its times from before the look, with the bytes read part way: taken as
  /// unchanged from then on. A file whose size or times moved while it was read, or that held more
  /// than was read, is in doubt.
  #[test]
  fn a_file_that_moved_while_it_was_read_is_in_doubt() {
    let dir = crate::test_dir("nv-in-flux");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a");
    std::fs::write(&file, b"0123456789").unwrap();
    let before = std::fs::symlink_metadata(&file).unwrap();
    assert!(settled_while_read(&before, 10, &file), "read whole, and the same after");
    assert!(!settled_while_read(&before, 4, &file), "less read than the file held");
    std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&file).unwrap(), b"more").unwrap();
    assert!(!settled_while_read(&before, 10, &file), "grown while it was read");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A reviewer of the pull request: a file `git add` read, then changed before it was staged, was
  /// noted as read by the times it had when staged, and the commit took the old bytes for it.
  #[test]
  fn a_file_changed_after_the_look_began_is_noted_in_doubt() {
    let dir = crate::test_dir("nv-noted-as-read");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (old, new) = (dir.join("old"), dir.join("new"));
    std::fs::write(&old, b"old").unwrap();
    let entry = Entry { mode: 0o100644, id: [0; 32] };
    std::thread::sleep(std::time::Duration::from_millis(50));
    let began = now_nanos();
    std::fs::write(&new, b"changed after the look began").unwrap();
    assert_eq!(noted_as_read(&new, entry, began).mtime, 0, "a file changed after the look is in doubt");
    assert_ne!(noted_as_read(&old, entry, began).mtime, 0, "a file settled before the look is believed");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Dogfooding: a `Settled:` line after a message's own trailers (`Co-Authored-By:`) went into
  /// a paragraph of its own, and Git reads only the last paragraph as trailers. It joins them; a
  /// message whose last paragraph is prose, or is its summary line, gets a paragraph for it.
  #[test]
  fn a_settled_line_joins_the_trailers_a_message_has() {
    let rest = |message: &str| format!("tree x\nauthor a <a> 1 +0000\n\n{message}").into_bytes();
    let settled = ["Settled: a.txt with 1234567".to_string()];
    let said = |message: &str| String::from_utf8(with_trailers(rest(message), &settled)).unwrap();
    assert!(
      said("Fix it\n\nWhy.\n\nCo-Authored-By: A <a@example.com>\nSession: x\n")
        .ends_with("\n\nCo-Authored-By: A <a@example.com>\nSession: x\nSettled: a.txt with 1234567\n")
    );
    assert!(said("Fix it\n\nWhy it is so.\n").ends_with("Why it is so.\n\nSettled: a.txt with 1234567\n"));
    assert!(said("Fix: a summary that reads as one\n").ends_with("one\n\nSettled: a.txt with 1234567\n"));
    assert!(said("Fix it\n\nSettled: b.txt\n").ends_with("\n\nSettled: b.txt\nSettled: a.txt with 1234567\n"));
  }

  /// The thirty-second round's practicality evaluation (mizchi/newvcs#95): `status` of 129 files
  /// walked them on eight threads, and starting them made it slower than `git status`. A walk has
  /// a thread for each 500 files the index has, and an empty index says nothing of the size.
  #[test]
  fn a_small_tree_is_walked_on_one_thread() {
    assert_eq!(walk_worth(129), 1);
    assert_eq!(threads_for(walk_worth(129)), 1);
    assert_eq!(walk_worth(1_200), 3);
    assert_eq!(walk_worth(17_640), 36);
    assert_eq!(walk_worth(0), usize::MAX);
    assert_eq!(threads_for(1), 1);
    assert!(threads_for(usize::MAX) <= 8);
  }

  /// `core.fileMode` is read once a look, not once a process: a watcher sees it changed.
  #[test]
  fn git_s_file_mode_setting_is_read_again_for_each_look() {
    let root = crate::test_dir("nv-modes");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".git/config"), "[core]\n\tfilemode = false\n").unwrap();
    assert!(!modes_trusted(&root));
    std::fs::write(root.join(".git/config"), "[core]\n\tfilemode = true\n").unwrap();
    assert!(!modes_trusted(&root), "read once a look");
    forget_modes(&root);
    assert!(modes_trusted(&root), "the next look reads it again");
    let _ = std::fs::remove_dir_all(&root);
  }

  /// The markers of a stop are read from a regular file at the path, never through a link.
  #[test]
  fn a_regular_file_is_read_and_nothing_through_a_link() {
    let root = crate::test_dir("nv-regular-at");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("d")).unwrap();
    std::fs::write(root.join("f"), b"text").unwrap();
    std::fs::write(root.join("d/g"), b"g").unwrap();
    let fifo = std::ffi::CString::new(root.join("p").as_os_str().as_bytes()).unwrap();
    // SAFETY: a path the test owns.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
    std::os::unix::fs::symlink("p", root.join("to-fifo")).unwrap();
    std::os::unix::fs::symlink("f", root.join("to-file")).unwrap();
    std::os::unix::fs::symlink("d", root.join("e")).unwrap();
    assert_eq!(regular_file_at(&root, b"f").as_deref(), Some(&b"text"[..]));
    for path in [&b"p"[..], b"to-fifo", b"to-file", b"e/g", b"d", b"missing"] {
      assert_eq!(regular_file_at(&root, path), None, "{}", String::from_utf8_lossy(path));
    }
    let _ = std::fs::remove_dir_all(&root);
  }

  /// What is at a path, for finishing an arrival: a file or a link is read, nothing else is (a
  /// pipe would be waited on for ever), and what cannot be read is said apart from what is not
  /// there (reviewed with the twelfth round's fixes).
  #[test]
  fn content_at_reads_files_and_links_and_nothing_else() {
    let root = crate::test_dir("nv-content-at");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("d")).unwrap();
    std::fs::write(root.join("f"), b"text").unwrap();
    std::os::unix::fs::symlink("f", root.join("l")).unwrap();
    let fifo = std::ffi::CString::new(root.join("p").as_os_str().as_bytes()).unwrap();
    // SAFETY: a path the test owns.
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o644) }, 0);
    assert_eq!(content_at(&root, b"f"), Ok(Some((0o100644, b"text".to_vec()))));
    assert_eq!(content_at(&root, b"l"), Ok(Some((MODE_LINK, b"f".to_vec()))));
    assert_eq!(content_at(&root, b"gone"), Ok(None));
    assert_eq!(content_at(&root, b"d"), Ok(None));
    assert_eq!(content_at(&root, b"p"), Err(Unknown::Unreadable));
    let _ = std::fs::remove_dir_all(&root);
  }
}
