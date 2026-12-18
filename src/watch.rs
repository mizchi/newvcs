//! A watcher: the operating system says which files were written, by
//! whatever wrote them, and each burst of writes becomes a snapshot.
//!
//! A hook covers the tools that report their writes. A shell command, a
//! formatter, a build, an editor report nothing; without a watcher the only
//! way to find what they wrote is to walk the tree. With one, every write
//! is reported, and the commands that take `--recorded` need no walk.

use std::collections::BTreeSet;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};

use crate::store::Store;
use crate::workspace::{self, Look, Workspace};
use crate::{Result, hex};

/// Writes this close together are one snapshot.
const QUIET: Duration = Duration::from_millis(25);
/// However long a burst goes on, it is recorded at least this often.
const AT_MOST: Duration = Duration::from_millis(250);
/// Whether the events of writes arrive in the order the writes were made (inotify keeps one
/// queue for every directory it watches; FSEvents does not keep the order).
const ORDERED: bool = cfg!(target_os = "linux");

/// Watch a workspace until killed. Prints `watching <dir>` once events are
/// being received, then a line for every snapshot taken.
/// The lock a watcher holds for as long as it lives. Whether it is held is
/// whether a watcher is alive: a process id in a file can outlive its
/// process and be given to another.
fn watch_lock(root: &Path, wait: bool) -> Option<std::fs::File> {
  use std::os::fd::AsRawFd;
  let file = std::fs::File::options().create(true).append(true).open(root.join(".nv").join("watch.lock")).ok()?;
  let how = libc::LOCK_EX | if wait { 0 } else { libc::LOCK_NB };
  // SAFETY: the descriptor is open for as long as `file` is.
  (unsafe { libc::flock(file.as_raw_fd(), how) } == 0).then_some(file)
}

/// Whether a watcher lives: whether its lock is held. Asked with a lock that others who ask can
/// hold at the same time, so that two commands asking at once do not take each other for a
/// watcher; only a watcher holds it alone.
pub fn alive(root: &Path) -> bool {
  use std::os::fd::AsRawFd;
  let Ok(file) = std::fs::File::options().append(true).open(root.join(".nv").join("watch.lock")) else { return false };
  // SAFETY: the descriptor is open for as long as `file` is.
  unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) != 0 }
}

/// Whether the workspace is meant to be watched: someone started a watcher
/// with `--start` and nobody has stopped it with `--stop`.
pub fn expected(root: &Path) -> bool {
  root.join(".nv").join("watch.expected").exists()
}

/// Whether a watcher is meant to be running and writes are going unreported all the same: none
/// is running, or the one running watches where the workspace used to be.
pub fn unwatched(root: &Path) -> bool {
  if alive(root) { elsewhere(root) } else { expected(root) }
}

/// The notes of a watcher in a workspace's own directory, which say nothing of a copy of it.
pub const NOTES: &[&str] = &["watch.expected", "watch.pid", "watch.root", "watch.log"];

/// One line on how the workspace is watched.
pub fn status(root: &Path) -> String {
  let pid = std::fs::read_to_string(root.join(".nv").join("watch.pid")).unwrap_or_default();
  match (alive(root), expected(root)) {
    (true, _) if elsewhere(root) => format!(
      "watched by process {}, which was started where the workspace used to be: writes here are going unreported until a hook or a command with --recorded starts it again",
      pid.trim()
    ),
    (true, _) => format!("watched by process {}", pid.trim()),
    (false, true) => {
      "the watcher is not running: writes are going unreported until `nv watch <dir> --start`, a hook or a command with --recorded starts it again"
        .into()
    }
    (false, false) => "not watched".into(),
  }
}

/// Start a watcher that outlives this command, and return once it is ready:
/// it has looked at every file once and is receiving events.
pub fn start(root: &Path) -> Result<String> {
  use std::os::unix::process::CommandExt;
  let meta = root.join(".nv");
  if !meta.join("workspace").is_file() {
    return Err(format!("{} is not a workspace", root.display()));
  }
  std::fs::write(meta.join("watch.expected"), b"").map_err(|e| e.to_string())?;
  if alive(root) {
    return Ok(format!("already {}", status(root)));
  }
  let _ = std::fs::remove_file(meta.join("watch.pid"));
  let log = std::fs::File::options().create(true).append(true).open(meta.join("watch.log")).map_err(|e| e.to_string())?;
  let mut command = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
  command.arg("watch").arg(root).stdin(std::process::Stdio::null()).stdout(log.try_clone().map_err(|e| e.to_string())?).stderr(log);
  // A session of its own: closing the terminal it was started from does not stop it.
  // SAFETY: `setsid` is safe to call between fork and exec.
  unsafe { command.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
  let mut child = command.spawn().map_err(|e| format!("cannot start a watcher: {e}"))?;
  let asked = Instant::now();
  let id = child.id().to_string();
  let ready = || std::fs::read_to_string(meta.join("watch.pid")).is_ok_and(|pid| pid.trim() == id);
  while !ready() {
    if asked.elapsed() > Duration::from_secs(30) {
      return Err(format!("the watcher did not come up; see {}", meta.join("watch.log").display()));
    }
    // One that ended before it was ready never will be (fifteenth round: waited for all the same).
    if let Ok(Some(ended)) = child.try_wait() {
      return Err(format!("the watcher ended as it started ({ended}); see {}", meta.join("watch.log").display()));
    }
    std::thread::sleep(Duration::from_millis(2));
  }
  Ok(status(root))
}

/// Stop the watcher and no longer expect one. Where writes may be going unreported (the watcher
/// meant to run had died, watches where the workspace used to be, or does not say it has caught
/// up), every file is looked at once first, as a watcher does when it starts: once nobody expects a watcher, a command given
/// `--recorded` takes what was reported for all that was written (thirty-first round: stopped
/// after it died, a commit of nothing, and a restore that left the edit).
pub fn stop(root: &Path, author: &str) -> Result<String> {
  // A watcher that lives may be in the middle of a burst, its writes not yet recorded: stopped
  // then, they would go unreported. It is asked to catch up first, and where it does not say it
  // has, every file is looked at (thirty-first round: a write just before `--stop` was missing
  // from the mark given `--recorded` after it).
  let behind = alive(root) && !elsewhere(root) && caught_up(root, Duration::from_secs(2)) != Caught::Yes;
  if behind || unwatched(root) {
    let looked = (|| {
      let _lock = workspace::lock(root)?;
      let mut ws = Workspace::open(root)?;
      let mut store = Store::open(&ws.store)?;
      // On where the files are: Git may have moved on its own (a review of the thirty-first
      // round: a commit of Git's with `t/.NV` in it, and the look refused the file as new).
      workspace::unfold(&mut store, &mut ws)?;
      if let Some(done) = crate::colocated::follow(&mut store, &mut ws)? {
        eprintln!("nv: {done}");
      }
      workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere)
    })();
    if let Err(why) = looked {
      return Err(format!(
        "writes here were going unreported, and what was written meanwhile could not be looked at: {why}\nNothing was stopped, and a command given --recorded looks at every file; `nv watch <dir> --stop` again once that is settled"
      ));
    }
  }
  forget(root)
}

/// Stop the watcher and no longer expect one, without looking at what it may have missed: for a
/// workspace that is going away.
pub fn forget(root: &Path) -> Result<String> {
  let meta = root.join(".nv");
  let pid = std::fs::read_to_string(meta.join("watch.pid")).unwrap_or_default();
  let was = alive(root);
  halt(root);
  if alive(root) {
    return Err(format!("the watcher (process {}) did not stop: {}", pid.trim(), status(root)));
  }
  crate::limits::die_at("watch-halted");
  // Nobody expects a watcher once it is gone, not before: killed between the two, the next command
  // given `--recorded` starts it again, and it looks at every file (fifty-first round: removed
  // first, a stop killed after the signal left no watcher and none expected, and a write made then
  // was missing from a mark given `--recorded`).
  let _ = std::fs::remove_file(meta.join("watch.expected"));
  Ok(if was {
    format!("stopped the watcher (process {}); not watched", pid.trim())
  } else {
    "no watcher was running; not watched".to_string()
  })
}

/// Whether the watcher that is alive was started on another path than the workspace is at now:
/// the directory was moved, and what the watcher hears of is the place it left.
fn elsewhere(root: &Path) -> bool {
  let now = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
  std::fs::read(root.join(".nv").join("watch.root")).is_ok_and(|was| was != now.as_os_str().as_bytes())
}

/// Stop the watcher that is alive, if any, and wait for it to be gone.
fn halt(root: &Path) {
  let meta = root.join(".nv");
  if alive(root)
    && let Some(pid) = std::fs::read_to_string(meta.join("watch.pid")).ok().and_then(|text| text.trim().parse::<i32>().ok())
  {
    // SAFETY: a signal to a process id read from the watcher's own file, which is known to be alive.
    unsafe { libc::kill(pid, libc::SIGTERM) };
    let asked = Instant::now();
    while alive(root) && asked.elapsed() < Duration::from_secs(5) {
      std::thread::sleep(Duration::from_millis(2));
    }
  }
  let _ = std::fs::remove_file(meta.join("watch.pid"));
}

/// Start the watcher again if the workspace is meant to have one and it is
/// gone. What was written meanwhile is found by the look at every file a
/// watcher takes as it starts.
pub fn ensure(root: &Path) {
  // A watcher started where the workspace used to be is told of writes there, not here.
  if alive(root) && elsewhere(root) {
    halt(root);
    let _ = std::fs::write(root.join(".nv").join("watch.expected"), b"");
  }
  if expected(root) && !alive(root) {
    match start(root) {
      Ok(_) => eprintln!("nv: the watcher was not running; it was started again and has looked at every file"),
      Err(why) => eprintln!("nv: the watcher is not running and could not be started: {why}"),
    }
  }
}

/// Wait until a watcher of this workspace, if one is running, has recorded
/// every write made so far. Without this a command that trusts reported
/// writes could run in the moment between a write and its being reported.
/// A watcher that should be running and is not is started first. Returns at
/// once when nothing is watching and nothing is meant to.
///
/// False when a watcher is there and did not say it has caught up: what is recorded may then
/// lack a write, and the caller looks at every file instead of trusting it.
pub fn settle(root: &Path) -> bool {
  match caught_up(root, Duration::from_secs(2)) {
    Caught::Behind => {
      eprintln!("nv: the watcher has not caught up with what was written; looking at every file instead of trusting what was reported");
      false
    }
    // `ensure` said why it could not be started.
    Caught::Down => false,
    Caught::Unwatched | Caught::Yes => true,
  }
}

/// Where a watcher stands against the writes made so far.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Caught {
  /// Nothing watches this workspace, and nothing is meant to.
  Unwatched,
  /// The watcher said it has recorded every write made before it was asked.
  Yes,
  /// A watcher is there and did not say so within the time given: writes are still coming, or it
  /// is slow.
  Behind,
  /// A watcher is meant to be running, is not, and could not be started: nobody has reported
  /// what was written, and asking again will not change that.
  Down,
}

/// Ask the watcher, if one is running (and start one that should be), whether it has recorded
/// every write made so far, waiting at most `within` for its answer. Says nothing.
pub fn caught_up(root: &Path, within: Duration) -> Caught {
  ensure(root);
  let meta = root.join(".nv");
  if !alive(root) {
    // Meant to be running and not: nobody has reported what was written since it stopped
    // (fifteenth round: taken for a workspace nobody watches, and every write believed reported).
    return if expected(root) { Caught::Down } else { Caught::Unwatched };
  }
  // A name no later question of this process takes: the watcher removes a question by its name,
  // and one asked again after a time-out must not be removed as the old one (a review of
  // mizchi/newvcs#44).
  static ASKED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
  let n = ASKED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
  let question = meta.join(format!("asked-{}-{n}", std::process::id()));
  if std::fs::write(&question, b"").is_err() {
    return Caught::Behind;
  }
  let asked = Instant::now();
  while question.exists() && asked.elapsed() < within {
    std::thread::sleep(Duration::from_millis(2));
  }
  if question.exists() {
    let _ = std::fs::remove_file(&question);
    return Caught::Behind;
  }
  Caught::Yes
}

/// Where Git moved on its own, that first, as the hook after a tool's write does: what is recorded
/// is recorded on where the files are, and a restore cut short that Git has moved past is given
/// up (a review of the thirty-first round: the watcher looked against where nv stood before Git's
/// commit, did not give the restore up, and ended). What cannot be followed is said, and the
/// snapshot refuses what it would have refused.
fn follow_git(store: &mut Store, ws: &mut Workspace) {
  match crate::colocated::follow_gits_moves(store, ws) {
    Ok(Some(done)) => println!("nv: {done}"),
    Ok(None) => {}
    Err(why) => eprintln!("nv: could not follow Git: {why}"),
  }
}

pub fn watch(root: &Path, author: &str) -> Result<()> {
  let root = std::fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
  Workspace::open(&root)?;
  // One watcher to a workspace, and the lock is how others know it lives. A command that is
  // asking whether one lives holds the lock for a moment, with others: tried again for a while,
  // since only another watcher holds it for longer.
  let asked = Instant::now();
  let _alive = loop {
    match watch_lock(&root, false) {
      Some(lock) => break lock,
      None if asked.elapsed() < Duration::from_millis(300) => std::thread::sleep(Duration::from_millis(3)),
      None => return Err(format!("{} is watched already", root.display())),
    }
  };
  // The number an earlier watcher left is nobody's to signal from here on: that watcher is gone
  // (this one has its lock), and the number may be any process's by now. Until this watcher has
  // written its own, stopping it finds none.
  let _ = std::fs::remove_file(root.join(".nv").join("watch.pid"));
  // Whoever started the watcher may stop reading what it says. That is no reason to stop watching.
  // SAFETY: set once, before anything is written.
  unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };
  let (sender, events) = channel();
  // A link is watched as a link, never followed: followed, the directory it leads to was watched
  // under a second name, and the link's removal took the directory's watch with it (twenty-third
  // round); and what is beyond a link is not the workspace's.
  let mut watcher = notify::RecommendedWatcher::new(sender, notify::Config::default().with_follow_symlinks(false))
    .map_err(|e| format!("cannot watch: {e}"))?;
  watcher.watch(&root, RecursiveMode::Recursive).map_err(|e| format!("cannot watch {}: {e}", root.display()))?;
  // What was written while nobody watched: one look at every file. Events are already being
  // received, so nothing falls between this look and the first of them.
  {
    let _lock = workspace::lock(&root)?;
    let mut ws = Workspace::open(&root)?;
    let mut store = Store::open(&ws.store)?;
    workspace::unfold(&mut store, &mut ws)?;
    follow_git(&mut store, &mut ws);
    workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere)?;
  }
  std::fs::write(root.join(".nv").join("watch.root"), root.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
  let pid_file = root.join(".nv").join("watch.pid");
  std::fs::write(&pid_file, std::process::id().to_string()).map_err(|e| format!("cannot write {}: {e}", pid_file.display()))?;
  let say = |line: String| {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
  };
  say(format!("watching {}", root.display()));

  let mut paths: BTreeSet<Vec<u8>> = BTreeSet::new();
  let mut asked: Vec<std::path::PathBuf> = Vec::new();
  // Set when the system says it dropped events, or gave an error in place of one: which files
  // were written is then not known, and the next snapshot looks at all of them.
  let missed = std::cell::Cell::new(false);
  let take = |paths: &mut BTreeSet<Vec<u8>>, asked: &mut Vec<std::path::PathBuf>, event: notify::Result<notify::Event>| {
    if event.as_ref().map_or(true, |event| event.need_rescan()) {
      missed.set(true);
    }
    // A file opened, read or closed unwritten is not a write. On Linux these are reported too,
    // and recording opens files itself (a `.gitignore`, the directories it lists): taken for
    // writes, each recording would bring on the next, for ever. A file closed after it was
    // written is kept, though the write itself is reported as well.
    let written = |event: &notify::Event| match event.kind {
      notify::EventKind::Access(notify::event::AccessKind::Close(notify::event::AccessMode::Write)) => true,
      notify::EventKind::Access(_) => false,
      _ => true,
    };
    for path in event.ok().filter(written).map(|e| e.paths).unwrap_or_default() {
      // A file someone made to ask whether every write before it has been recorded.
      if path.parent() == Some(&root.join(".nv")) && path.file_name().is_some_and(|name| name.as_bytes().starts_with(b"asked-")) {
        asked.push(path);
        continue;
      }
      // Not nv's own files, which it writes while recording, nor Git's.
      if let Ok(relative) = path.strip_prefix(&root)
        && relative.components().next().is_some_and(|first| first.as_os_str() != ".nv" && first.as_os_str() != ".git")
      {
        paths.insert(relative.as_os_str().as_bytes().to_vec());
      }
    }
  };
  loop {
    // With a question waiting, the next event is waited for only as long as a burst may pause.
    let mut quiet = false;
    if asked.is_empty() {
      let Ok(first) = events.recv() else { return Ok(()) };
      take(&mut paths, &mut asked, first);
    }
    let started = Instant::now();
    while started.elapsed() < AT_MOST {
      // On Linux inotify queues the events of every directory watched in the order the writes
      // were made, and they are handed on in that order: once a question's own event is here,
      // so is that of every write made before it was asked. What is queued is taken, and the
      // question answered, without waiting for the writes to pause (dogfooding: a command given
      // `--recorded` waited 25 ms for every answer, and to its limit while a file was written
      // every few milliseconds). Elsewhere (FSEvents) the order is not kept: a pause is waited for.
      if ORDERED && !asked.is_empty() {
        loop {
          match events.try_recv() {
            Ok(event) => take(&mut paths, &mut asked, event),
            Err(std::sync::mpsc::TryRecvError::Empty) => break,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => return Ok(()),
          }
        }
        quiet = true;
        break;
      }
      match events.recv_timeout(QUIET) {
        Ok(event) => take(&mut paths, &mut asked, event),
        Err(RecvTimeoutError::Timeout) => {
          quiet = true;
          break;
        }
        Err(RecvTimeoutError::Disconnected) => return Ok(()),
      }
    }
    // A workspace that is gone has nothing left to watch.
    if !root.join(".nv").join("workspace").is_file() {
      return Ok(());
    }
    if !paths.is_empty() || missed.get() {
      let recorded = {
        // Someone else may be at the workspace: a hook, a commit, a restore.
        let _lock = workspace::lock(&root)?;
        let mut ws = Workspace::open(&root)?;
        let mut store = Store::open(&ws.store)?;
        workspace::unfold(&mut store, &mut ws)?;
        follow_git(&mut store, &mut ws);
        let reported = workspace::record_events(&ws, &std::mem::take(&mut paths))?;
        let look = if missed.replace(false) { Look::Everywhere } else { Look::Recorded };
        let id = workspace::snapshot(&mut store, &mut ws, author, look)?;
        if let Some(id) = id {
          say(format!("{} from {reported} paths", hex(&id)));
        }
        id.is_some()
      };
      // Where the repository asks for it, the conditions are run behind the write, as behind a
      // hook's: the writer need not know there is a watcher, nor conditions.
      if recorded {
        crate::checks::start_behind(&root);
      }
    }
    // A question is answered when the events have stopped coming, not when a burst was cut to
    // record what there was of it: events of writes made before the question may still be on
    // their way. Whoever asked waits, and looks for itself if that takes too long.
    if quiet {
      for question in asked.drain(..) {
        let _ = std::fs::remove_file(question);
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Asking whether a watcher lives is not being one: commands that ask at the same moment do
  /// not find each other. (Each took the watcher's own lock to ask, and so each could be taken
  /// by another for a watcher: one that was gone was then not started again, and `--stop` sent
  /// its signal to whatever process had the number a dead watcher left in `watch.pid`.)
  #[test]
  fn asking_whether_a_watcher_lives_is_not_taken_for_one() {
    let root = crate::test_dir("nv-watch-asking");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(".nv")).unwrap();
    std::fs::write(root.join(".nv").join("watch.lock"), b"").unwrap();
    let found: Vec<usize> = std::thread::scope(|scope| {
      let asking: Vec<_> = (0..8).map(|_| scope.spawn(|| (0..4000).filter(|_| alive(&root)).count())).collect();
      asking.into_iter().map(|thread| thread.join().unwrap()).collect()
    });
    assert_eq!(found.iter().sum::<usize>(), 0, "{found:?}");
    // And a watcher that lives is found by all of them. A process another test forks in the
    // meantime holds the asking locks it was handed until it runs what it was forked for: tried
    // again for a while, not taken for one that stays.
    let started = std::time::Instant::now();
    let held = loop {
      match watch_lock(&root, false) {
        Some(held) => break held,
        None if started.elapsed() < std::time::Duration::from_secs(10) => std::thread::sleep(std::time::Duration::from_millis(10)),
        None => panic!("nobody holds it, and it cannot be had"),
      }
    };
    assert!(alive(&root));
    drop(held);
    assert!(!alive(&root));
    let _ = std::fs::remove_dir_all(&root);
  }
}
