//! How long nv waits for anything before it gives up. Nothing nv does waits without end: a lock
//! another process holds, a server that does not answer, a Git hook that does not return, a
//! command as a whole. Each wait has a limit, from the environment or a default, and when it is
//! reached nv says what it was waiting for and stops.
//!
//! Stopping part-way is safe: every command leaves what was, or what was meant, when it is killed
//! at any moment (see AGENTS.md), and giving up is a kill nv does to itself.

use std::os::fd::AsRawFd;
use std::time::{Duration, Instant};

use crate::Result;

/// A limit in seconds from the environment, or the default; `0` means no limit.
fn seconds(name: &str, default: u64) -> Option<Duration> {
  let value = std::env::var(name).ok().and_then(|text| text.trim().parse::<u64>().ok()).unwrap_or(default);
  (value > 0).then(|| Duration::from_secs(value))
}

/// The limits the environment gives that are not limits: a variable set to something that is not
/// a whole number (`NV_TIMEOUT=5m`). Taken as not given, a limit somebody set would silently be
/// the default; the command says which, and does nothing. Empty is not given.
pub fn given_wrongly() -> Option<String> {
  let names = ["NV_TIMEOUT", "NV_LOCK_TIMEOUT", "NV_HTTP_TIMEOUT", "NV_GIT_TIMEOUT", "NV_MERGE_DRIVER_TIMEOUT", "NV_ANSWER_MB"];
  let wrong: Vec<String> = names
    .iter()
    .filter_map(|name| {
      let value = std::env::var_os(name)?;
      let text = value.to_string_lossy();
      (!text.trim().is_empty() && text.trim().parse::<u64>().is_err()).then(|| format!("{name}={text}"))
    })
    .collect();
  (!wrong.is_empty()).then(|| {
    format!(
      "{} is not a limit: a whole number is (of seconds, or of megabytes for NV_ANSWER_MB; 0 is no limit), and nothing was done",
      wrong.join(", ")
    )
  })
}

/// How long a command waits for a lock another nv command holds (`NV_LOCK_TIMEOUT`, 60 s).
pub fn lock_wait() -> Option<Duration> {
  seconds("NV_LOCK_TIMEOUT", 60)
}

/// How long a request to a server may go without a byte moving (`NV_HTTP_TIMEOUT`, 60 s), and
/// how long making the connection may take (10 s, or that if it is shorter).
pub fn http_quiet() -> Option<Duration> {
  seconds("NV_HTTP_TIMEOUT", 60)
}

/// How much of one answer from a server is read (`NV_ANSWER_MB`, 1024 MB): an answer is held
/// whole, and a server that does not stop sending would otherwise take all the memory there is.
pub fn answer_bytes() -> u64 {
  std::env::var("NV_ANSWER_MB").ok().and_then(|text| text.trim().parse::<u64>().ok()).filter(|mb| *mb > 0).unwrap_or(1024) << 20
}

/// How long a commit Git makes for nv may take, its hooks included (`NV_GIT_TIMEOUT`, 300 s).
pub fn git_commit() -> Option<Duration> {
  seconds("NV_GIT_TIMEOUT", 300)
}

/// How many times `nv commit` beside Git prepares its commit again because Git's index changed
/// between nv reading what is staged and nv taking Git's lock on it: a user's `git add` now and
/// then is ordinary, a tool staging all the while is not waited out.
pub const PREPARE_TRIES: u32 = 8;

/// How many times a command may be handed from `nv git` to Git, one inside the other: Git runs
/// a hook, the hook runs `git`, and that is nv again where nv stands in for it. A few deep is
/// ordinary. A `git` that is nv itself, with nothing saying where the real one is, hands the
/// command back for ever, each time a new process with limits of its own: this is the limit that
/// outlives them. The count so far is in `NV_GIT_HANDED_ON`; what comes back is the next.
pub fn handed_on() -> Result<String> {
  const DEEPEST: u32 = 32;
  let so_far = std::env::var("NV_GIT_HANDED_ON").ok().and_then(|text| text.trim().parse::<u32>().ok()).unwrap_or(0);
  if so_far >= DEEPEST {
    return Err(format!(
      "the `git` this command is handed to is nv itself: it came back {so_far} times. Set NV_REAL_GIT to where the real Git is (as `tools/git-shim/bin/git` does), or take nv's `git` off PATH."
    ));
  }
  Ok((so_far + 1).to_string())
}

/// How long a merge driver may take on one file (`NV_MERGE_DRIVER_TIMEOUT`, 120 s).
pub fn merge_driver() -> Option<Duration> {
  seconds("NV_MERGE_DRIVER_TIMEOUT", 120)
}

/// How long one command may run in all (`NV_TIMEOUT`, 1800 s). A watcher is not one command.
pub fn command() -> Option<Duration> {
  seconds("NV_TIMEOUT", 1800)
}

/// Take an exclusive `flock` on `file`, waiting at most `lock_wait()`. `what` names the lock for
/// the message when the wait is given up.
pub fn lock(file: &std::fs::File, what: &str) -> Result<()> {
  lock_within(file, what, lock_wait(), "NV_LOCK_TIMEOUT sets how long to wait; 0 waits for ever")
}

/// The same, waiting at most `limit` (none: for ever); `how` says in the message what sets it.
pub fn lock_within(file: &std::fs::File, what: &str, limit: Option<Duration>, how: &str) -> Result<()> {
  let fd = file.as_raw_fd();
  let Some(limit) = limit else {
    // SAFETY: the descriptor is open for as long as `file` is.
    return match unsafe { libc::flock(fd, libc::LOCK_EX) } {
      0 => Ok(()),
      _ => Err(format!("cannot lock {what}: {}", std::io::Error::last_os_error())),
    };
  };
  let started = Instant::now();
  let mut pause = Duration::from_millis(1);
  loop {
    // SAFETY: as above.
    if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } == 0 {
      return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() != Some(libc::EWOULDBLOCK) {
      return Err(format!("cannot lock {what}: {error}"));
    }
    if started.elapsed() >= limit {
      return Err(format!(
        "{what} has been held by another nv command for {} s, and this one gave up waiting. If nothing of nv's is running, a process that hangs holds it: find it with `lsof` on the lock file. ({how}.)",
        limit.as_secs()
      ));
    }
    std::thread::sleep(pause);
    pause = (pause * 2).min(Duration::from_millis(50));
  }
}

/// How long a workspace that is read without its lock is read again for while it is being recorded:
/// between the two files that say so are some milliseconds. After that it is taken as it was read.
pub const PEER_SETTLES: Duration = Duration::from_secs(5);

/// Whether a process holds the lock of this file, which is neither made nor written: held shared, for
/// no longer than it takes to ask.
pub fn is_locked(path: &std::path::Path) -> bool {
  let Ok(file) = crate::store::open_regular(path) else { return false };
  // SAFETY: the descriptor is open for as long as `file` is, and closing it lets go.
  let got = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) } == 0;
  !got && std::io::Error::last_os_error().raw_os_error() == Some(libc::EWOULDBLOCK)
}

/// Run a child to its end, at most `limit`; past it, the child and everything it started (its
/// process group) is stopped and an error says so. The child is put in a process group of its
/// own for that, so it must not need the terminal's.
pub fn run(command: &mut std::process::Command, limit: Option<Duration>, what: &str) -> Result<std::process::ExitStatus> {
  run_noting(command, limit, what, |_| {})
}

/// `run`, of a child nothing of which goes on once it has ended: what it left running, in its
/// process group or in a session of its own, is stopped with it.
pub fn run_whole(command: &mut std::process::Command, limit: Option<Duration>, what: &str) -> Result<std::process::ExitStatus> {
  run_as(command, limit, what, |_| {}, true)
}

/// `run`, telling `started` the child's process id once it is started.
pub fn run_noting(
  command: &mut std::process::Command,
  limit: Option<Duration>,
  what: &str,
  started: impl FnOnce(u32),
) -> Result<std::process::ExitStatus> {
  run_as(command, limit, what, started, false)
}

fn run_as(
  command: &mut std::process::Command,
  limit: Option<Duration>,
  what: &str,
  started: impl FnOnce(u32),
  whole: bool,
) -> Result<std::process::ExitStatus> {
  use std::os::unix::process::CommandExt;
  command.process_group(0);
  // What the child starts in a session of its own is out of its process group: it comes back to
  // this process when its parent ends, and is stopped with the rest (second pass: a driver's
  // `setsid` child wrote into the workspace after the sync had stopped it).
  adopt_orphans();
  stop_with_this_process();
  let before = children();
  // Started and made known in one hold of the list a stop reads, and not started once a stop has
  // read it: a child is stopped with the command, or never runs (the time ran out between a merge
  // driver starting and its being known, and it went on and wrote into the workspace after the
  // sync had ended).
  let mut child = {
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if STOPPED.load(std::sync::atomic::Ordering::SeqCst) {
      drop(running);
      wait_to_be_stopped();
    }
    // A step whose signal came before this child was known has handed it to nothing: the child is
    // not started, as Git interrupted before it began makes nothing (a reviewer of the pull
    // request: the commit was made all the same). One that comes once the child is in the list
    // reaches it.
    let signal = STOPPING.load(std::sync::atomic::Ordering::SeqCst);
    if signal != 0 && GENTLE.load(std::sync::atomic::Ordering::SeqCst) {
      return Err(format!("{what} was not started: interrupted (signal {signal})"));
    }
    let child = command.spawn().map_err(|e| format!("cannot start {what}: {e}"))?;
    running.push((child.id() as i32, before.clone()));
    child
  };
  started(child.id());
  // A test's hold comes once the child is known: a stop meanwhile stops it (mizchi/newvcs#8: held
  // before, the stop waited for the list, and the child ran to its end).
  pause_at("child-started");
  let group = child.id() as i32;
  let done = (|| {
    let Some(limit) = limit else { return child.wait().map_err(|e| e.to_string()) };
    // The end is waited for, not looked for every few milliseconds (mizchi/newvcs#56: a Git
    // commit was found ended 2.5 ms late on average). A watchdog stops the child's group once the
    // time is up; the child's end is waited for without taking it in (`WNOWAIT`), so that until
    // the watchdog has been told, the group it may signal is still this child's and nobody else's.
    let gate = std::sync::Arc::new((std::sync::Mutex::new((false, false)), std::sync::Condvar::new()));
    let watchdog = {
      let gate = gate.clone();
      std::thread::spawn(move || {
        let (lock, told) = &*gate;
        let held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let (mut held, _) = told.wait_timeout_while(held, limit, |(ended, _)| !*ended).unwrap_or_else(|e| e.into_inner());
        if !held.0 {
          // SAFETY: a signal to the process group the child leads, made for it above; the child
          // has not been taken in, so the group is not another's.
          unsafe { libc::kill(-group, libc::SIGKILL) };
          held.1 = true;
        }
      })
    };
    loop {
      // SAFETY: a wait for the child started above, into a zeroed record on this stack.
      let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
      if unsafe { libc::waitid(libc::P_PID, group as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) } == 0
        || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted
      {
        break;
      }
    }
    let stopped = {
      let (lock, told) = &*gate;
      let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
      held.0 = true;
      told.notify_all();
      held.1
    };
    // Told once the end has come, it signals nothing after it.
    let _ = watchdog.join();
    if whole {
      // SAFETY: as the watchdog's: the child has not been taken in, and the group is still its.
      unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if whole && !stopped {
      // And what it started in a session of its own, which is this process's by now.
      if !stop_new_children(&before) {
        return Err(format!("{what} ended, and what it had started goes on starting more: it could not all be stopped"));
      }
    }
    if stopped {
      stop_new_children(&before);
      return Err(format!("{what} did not finish in {} s and was stopped, with what it had started", limit.as_secs()));
    }
    Ok(status)
  })();
  RUNNING.lock().unwrap_or_else(|e| e.into_inner()).retain(|(g, _)| *g != group);
  // Stopped meanwhile: nothing goes on from what the child left (a driver killed with the command
  // is no result to merge as text and write), while the thread stopping it ends the process.
  // A step that a signal interrupts the children of is not ended by it: it goes on from what Git did.
  let gentle = GENTLE.load(std::sync::atomic::Ordering::SeqCst);
  if !gentle && (STOPPING.load(std::sync::atomic::Ordering::SeqCst) != 0 || STOPPED.load(std::sync::atomic::Ordering::SeqCst)) {
    wait_to_be_stopped();
  }
  done
}

/// Where a signal has come, the thread acting on it ends the process, by that signal: the command,
/// done meanwhile or failed for being interrupted, does not end it first with a code of its own
/// (the thirteenth round's fourth pass: a sync stopped by SIGHUP exited 2).
pub fn yield_to_a_signal() {
  if !GENTLE.load(std::sync::atomic::Ordering::SeqCst) && STOPPING.load(std::sync::atomic::Ordering::SeqCst) != 0 {
    wait_to_be_stopped();
  }
}

/// The command is being stopped by another thread, which ends the process: this one does nothing
/// more (an error of its own would end it first, with another code and message).
fn wait_to_be_stopped() -> ! {
  loop {
    std::thread::sleep(Duration::from_millis(50));
  }
}

/// The signal that is stopping this process, once one has come.
static STOPPING: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// Where the handler says a signal came, for the thread that acts on it.
static SIGNALLED: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

extern "C" fn on_stop(signal: libc::c_int) {
  STOPPING.store(signal, std::sync::atomic::Ordering::SeqCst);
  let fd = SIGNALLED.load(std::sync::atomic::Ordering::SeqCst);
  let byte = signal as u8;
  // SAFETY: write(2) is async-signal-safe, of one byte from the stack to a pipe made for it.
  unsafe { libc::write(fd, (&byte as *const u8).cast(), 1) };
}

/// Stopped by a signal (SIGTERM from `timeout(1)` or a supervisor, SIGINT from a Ctrl-C, SIGHUP),
/// this process stops what `run` started first, and then itself as the signal would have: a driver
/// is in a process group of its own, which a Ctrl-C does not reach (third pass: a driver went on and
/// wrote into the workspace after nv had been stopped, as Git's never does).
fn stop_with_this_process() {
  static ONCE: std::sync::Once = std::sync::Once::new();
  ONCE.call_once(|| {
    let mut fds = [0; 2];
    // SAFETY: a pipe into an array of two descriptors.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
      return;
    }
    // Neither end goes to what this process starts: a program given the end this one writes to
    // could stop it, and what it was running, with nothing said (fifty-fourth round: a candidate's
    // test wrote a byte to it and its check ended with no outcome recorded).
    for fd in fds {
      // SAFETY: a flag on a descriptor made just above.
      unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    SIGNALLED.store(fds[1], std::sync::atomic::Ordering::SeqCst);
    let reading = fds[0];
    std::thread::spawn(move || {
      let mut byte = 0u8;
      // SAFETY: a read of one byte into a byte on this stack, from the pipe made above.
      while unsafe { libc::read(reading, (&mut byte as *mut u8).cast(), 1) } != 1 {}
      let signal = STOPPING.load(std::sync::atomic::Ordering::SeqCst);
      // The step that makes a commit beside Git: Git and its hooks are interrupted, as a Ctrl-C at
      // a terminal interrupts them, and the step goes on to take in whatever Git did.
      if GENTLE.load(std::sync::atomic::Ordering::SeqCst) {
        loop {
          for (group, _) in RUNNING.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            // SAFETY: a signal to a process group `run` made for a child it has not yet reaped.
            unsafe { libc::kill(-group, libc::SIGINT) };
          }
          // SAFETY: as above, for the next signal.
          while unsafe { libc::read(reading, (&mut byte as *mut u8).cast(), 1) } != 1 {}
        }
      }
      // A command whose step is making a commit hands the signal on, and ends once the step has
      // (twenty-fourth round: an interrupted `nv commit` went on, or ended, and the commit was made
      // all the same, where an interrupted `git commit` makes none).
      // A step about to be started is waited for: started, it has the signal; failed to start, there
      // is none (a reviewer of the pull request: a signal between the two let go of Git's index lock
      // while the step went on to commit under it).
      while HANDED_TO.load(std::sync::atomic::Ordering::SeqCst) == STARTING {
        std::thread::sleep(Duration::from_millis(5));
      }
      let step = HANDED_TO.load(std::sync::atomic::Ordering::SeqCst);
      if step > 0 {
        // SAFETY: a signal to the step this process started and has not yet reaped.
        unsafe { libc::kill(step, signal) };
        while HANDED_TO.load(std::sync::atomic::Ordering::SeqCst) != 0 {
          std::thread::sleep(Duration::from_millis(5));
        }
      }
      let running = stopping_now();
      for (group, _) in &running {
        // SAFETY: a signal to a process group `run` made for a child it has not yet reaped.
        unsafe { libc::kill(-group, libc::SIGKILL) };
      }
      if let Some((_, before)) = running.first() {
        stop_new_children(before);
      }
      clean_up();
      // A lock this process took of another program's (Git's index), and holds: let go of, as the
      // one it was taken from lets go of it when interrupted (twenty-fifth round: a commit stopped
      // by SIGTERM a few milliseconds in left Git's index locked for every Git after it). Only
      // while it still says it is this process's; a step it was handed to has ended by now.
      if let Some((lock, said)) = RELEASE_ON_STOP.lock().unwrap_or_else(|e| e.into_inner()).take()
        && std::fs::read(&lock).is_ok_and(|now| now == said)
      {
        let _ = std::fs::remove_file(&lock);
      }
      pause_at("signal-stopping");
      // SAFETY: the signal's own handling put back, and the signal raised again, to end as it would have.
      unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
      }
      std::process::exit(128 + signal);
    });
    for signal in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
      // SAFETY: a handler that only stores a number and writes a byte, both async-signal-safe.
      unsafe { libc::signal(signal, on_stop as *const () as libc::sighandler_t) };
    }
  });
}

/// A directory this process made for the time it runs, and what removes it.
type Made = (std::path::PathBuf, fn(&std::path::Path));
static REMOVE_ON_STOP: std::sync::Mutex<Option<Made>> = std::sync::Mutex::new(None);

/// A signal or the command's own limit, from here on, has this removed before the process ends;
/// or nothing, once it is removed.
pub fn remove_on_stop(made: Option<Made>) {
  stop_with_this_process();
  *REMOVE_ON_STOP.lock().unwrap_or_else(|e| e.into_inner()) = made;
}

/// What the process made for its own time goes with it.
fn clean_up() {
  if let Some((made, remove)) = REMOVE_ON_STOP.lock().unwrap_or_else(|e| e.into_inner()).take() {
    remove(&made);
  }
}

/// A lock file this process holds, and what it says while it does: removed if a signal stops the
/// process.
static RELEASE_ON_STOP: std::sync::Mutex<Option<(std::path::PathBuf, &'static [u8])>> = std::sync::Mutex::new(None);

/// A signal stops this process as it would, from here on, once it has let go of `lock` (a file and
/// what it says while it is this process's), or of none.
pub fn release_on_stop(lock: Option<(std::path::PathBuf, &'static [u8])>) {
  stop_with_this_process();
  *RELEASE_ON_STOP.lock().unwrap_or_else(|e| e.into_inner()) = lock;
}

/// Take a lock with `take`, and have a signal let go of it, as one: a signal that comes while it is
/// taken waits for it to be noted, and one that came before has it not taken (a reviewer of the
/// pull request: between the two, a signal left Git's index locked for every Git after it).
pub fn take_released_on_stop(
  take: impl FnOnce() -> std::io::Result<()>,
  lock: std::path::PathBuf,
  said: &'static [u8],
) -> std::io::Result<()> {
  stop_with_this_process();
  let mut noted = RELEASE_ON_STOP.lock().unwrap_or_else(|e| e.into_inner());
  if STOPPING.load(std::sync::atomic::Ordering::SeqCst) != 0 {
    return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "stopped by a signal"));
  }
  take()?;
  *noted = Some((lock, said));
  Ok(())
}

/// A signal to this process is handed on to the children `run` started, as SIGINT to their
/// groups, and this process goes on: for the step that makes a commit beside Git.
static GENTLE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The step a command is waiting for, which a signal to the command is handed to.
static HANDED_TO: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
/// What `HANDED_TO` says while the step is being started.
const STARTING: i32 = -1;

/// A step is about to be started: a signal from here on waits for `hand_signals_to`, or for
/// `let_step_go` should it not start.
pub fn starting_step() {
  stop_with_this_process();
  HANDED_TO.store(STARTING, std::sync::atomic::Ordering::SeqCst);
}

/// This process is a step that a signal interrupts the children of, and does not end.
pub fn interrupt_children_on_signals() {
  GENTLE.store(true, std::sync::atomic::Ordering::SeqCst);
  stop_with_this_process();
}

/// A signal to this process, from here on, is handed to `step`, and this process ends by it once
/// `let_step_go` says the step has ended. One that came before is handed on now.
pub fn hand_signals_to(step: u32) {
  stop_with_this_process();
  HANDED_TO.store(step as i32, std::sync::atomic::Ordering::SeqCst);
  let signal = STOPPING.load(std::sync::atomic::Ordering::SeqCst);
  if signal != 0 {
    // SAFETY: a signal to the step this process has just started.
    unsafe { libc::kill(step as i32, signal) };
  }
}

/// The signal that came to this process, if one has.
pub fn signal_came() -> Option<i32> {
  Some(STOPPING.load(std::sync::atomic::Ordering::SeqCst)).filter(|signal| *signal != 0)
}

/// The step has ended: a signal that came while it ran ends this process now.
pub fn let_step_go() {
  HANDED_TO.store(0, std::sync::atomic::Ordering::SeqCst);
}

/// Have orphans of this process's descendants come back to it (Linux), so that a limit reached can
/// find them.
pub(crate) fn adopt_orphans() {
  #[cfg(target_os = "linux")]
  {
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: a flag on this process, with no pointer passed.
    ONCE.call_once(|| unsafe {
      libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
    });
  }
}

/// This process's children now, by the parent each process names in `/proc`.
fn children() -> Vec<i32> {
  let me = std::process::id().to_string();
  let mut out = Vec::new();
  for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
    let Ok(pid) = entry.file_name().to_string_lossy().parse::<i32>() else { continue };
    let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else { continue };
    // The fields after the name, which is in parentheses and may hold anything.
    let Some(after) = stat.rfind(')').map(|at| &stat[at + 1..]) else { continue };
    if after.split_whitespace().nth(1) == Some(me.as_str()) {
      out.push(pid);
    }
  }
  out
}

/// Stop every child this process has, and theirs.
pub(crate) fn stop_all_started() {
  stop_new_children(&[]);
}

/// Stop the children this process has that it did not have `before`, and theirs as they come back
/// to it, one round for each that started another in a session of its own; whether none is left.
/// What starts others faster than they are stopped is given five seconds.
fn stop_new_children(before: &[i32]) -> bool {
  let start = std::time::Instant::now();
  loop {
    let new: Vec<i32> = children().into_iter().filter(|pid| !before.contains(pid)).collect();
    if new.is_empty() {
      return true;
    }
    if start.elapsed() > Duration::from_secs(5) {
      return false;
    }
    for pid in new {
      // SAFETY: signals to a process this one is the parent of, and its group; then reaping it.
      unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
        libc::waitpid(pid, std::ptr::null_mut(), 0);
      }
    }
  }
}

/// The process groups of the children `run` is waiting on: stopped with the command, should the
/// command's own limit stop it (thirteenth round: a merge driver that never returned went on,
/// after the sync that started it was stopped, and wrote into the workspace without its lock).
static RUNNING: std::sync::Mutex<Vec<(i32, Vec<i32>)>> = std::sync::Mutex::new(Vec::new());

/// Set, in a hold of `RUNNING`, once the command is being stopped: nothing is started after.
static STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The children `run` is waiting on, as the command is stopped: none is started after this.
fn stopping_now() -> Vec<(i32, Vec<i32>)> {
  let running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
  STOPPED.store(true, std::sync::atomic::Ordering::SeqCst);
  running.clone()
}

/// Give the whole command `command()` to run, then stop it with a message and exit code 124, as
/// `timeout(1)` does. Called once, at the start of a command.
pub fn watch_the_clock(what: &str) {
  let Some(limit) = command() else { return };
  let what = what.to_string();
  std::thread::spawn(move || {
    std::thread::sleep(limit);
    // A command that only looks keeps what it found until it lets go of its workspace: stopped
    // before that, it has written none of it, and part of an answer is not written as one.
    let found = if crate::output::unwritten() { " What it had found was not written: it was not all of an answer." } else { "" };
    eprintln!(
      "nv: `{what}` was still running after {} s and was stopped. What it had done is kept as far as it went, as for any command stopped part-way.{found} (NV_TIMEOUT sets the limit; 0 is none.)",
      limit.as_secs()
    );
    let running = stopping_now();
    for (group, _) in &running {
      // SAFETY: a signal to a process group `run` made for a child it has not yet reaped.
      unsafe { libc::kill(-group, libc::SIGKILL) };
    }
    // And what they started elsewhere: children this process did not have before the first of them.
    if let Some((_, before)) = running.first() {
      stop_new_children(before);
    }
    clean_up();
    pause_at("stopping");
    std::process::exit(124);
  });
}

/// Kill this process at a named point of a command, where `NV_DIE_AT` names it: the points of
/// `formal/stop/StopConnect.tla` (`arrive-noted`, `arrive-written`, `arrive-head`, `undo-noted`,
/// `undo-written`, `undo-head`), so that the implementation can be run to each place the design
/// says a kill may come, and held to what the design says is left. Nothing else reads it.
pub fn die_at(point: &str) {
  use std::sync::atomic::{AtomicU32, Ordering};
  static MET: AtomicU32 = AtomicU32::new(0);
  let Some(at) = std::env::var("NV_DIE_AT").ok() else { return };
  // `point:3`: the third time it is met.
  let (name, nth) = at.rsplit_once(':').and_then(|(name, n)| Some((name, n.parse::<u32>().ok()?))).unwrap_or((&at, 1));
  if name == point && MET.fetch_add(1, Ordering::Relaxed) + 1 == nth {
    // SAFETY: a signal to this process itself.
    unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
  }
}

/// Add a line to the file `NV_TRACE_STEP` names, where it names one: what the step of a
/// publishing beside Git and the bringing up of Git's index did, for a test to print when it
/// fails where it cannot be watched (macOS in CI). Nothing else reads it.
pub fn trace_step(line: &str) {
  let Some(path) = std::env::var_os("NV_TRACE_STEP") else { return };
  if let Ok(mut file) = std::fs::File::options().create(true).append(true).open(path) {
    use std::io::Write;
    let _ = writeln!(file, "{} {line}", std::process::id());
  }
}

/// Wait two seconds at a named point, where `NV_PAUSE_AT` names it: for a test to have something
/// else happen there (`child-started`: a child of `run` started and not yet known to be stopped
/// with the command; `stopping`: the command's time run out, its children stopped, and the
/// process not yet ended; `signal-stopping`, the same for a signal; `runner-letting-go`, a runner
/// of the conditions done with its rounds and about to let go of its lock; `branch-looked`,
/// `checkout -b`, or `checkout` of a branch only origin has, sure the branch is not there and not
/// yet making it; `snapshot-logged`, a snapshot said in the log and not yet where the workspace is;
/// `take-other-opened`, a taking that knows where the other is and not yet its log;
/// `restore-stands`, a restore that has written its files and not yet said where it went). Several,
/// between commas, are each paused at. Nothing else reads it.
pub fn pause_at(point: &str) {
  if std::env::var("NV_PAUSE_AT").is_ok_and(|at| at.split(',').any(|at| at == point)) {
    std::thread::sleep(Duration::from_secs(2));
  }
}

/// Whether a fork's store is to be a copy where it would be the same files under a second name, where
/// `NV_COPY_STORE` is set: for a test to have, on a file system with no clones, what a fork is on one
/// that makes them (what is recorded in the one is not in the other). Nothing else reads it.
#[cfg(target_os = "linux")]
pub fn store_copied() -> bool {
  std::env::var_os("NV_COPY_STORE").is_some()
}

/// Wait while `busy` says so, for a process that is not this one's child and so cannot be waited
/// for, looking every 10 ms: as long as `limit`, and then an error that says what was waited for.
pub fn wait_while(what: &str, limit: Option<Duration>, mut busy: impl FnMut() -> bool) -> Result<()> {
  let start = std::time::Instant::now();
  while busy() {
    if let Some(limit) = limit.filter(|limit| start.elapsed() > *limit) {
      return Err(format!("gave up waiting for {what} after {} s", limit.as_secs()));
    }
    std::thread::sleep(Duration::from_millis(10));
  }
  Ok(())
}
