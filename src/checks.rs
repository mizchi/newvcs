//! Checkpoints: the states of a workspace that passed what `nv.toml` asks of them.
//!
//! A writer does not commit. It writes, nv records, and the acceptance conditions the
//! repository declares (tests, and stages of a pipeline after them) are run against what was
//! recorded. A state is a checkpoint of each condition it passed, under the name
//! `checkpoint-<name>`. A state that passed them all is one to publish, and a hook drafts its
//! commit message from what changed, so that the commit, when it is made, needs nothing from
//! the writer. A commit can still be made by hand, with a message or without one; it is not
//! made of a state the conditions did not pass, unless that is asked for.
//!
//! ```toml
//! auto = true                 # run the conditions behind every recorded write
//!
//! [checks.unit]
//! run = "cargo test --lib"    # a command; it passes when it exits 0
//! timeout = 600               # seconds; it fails when it takes longer
//!
//! [checks.e2e]
//! run = "pnpm test:e2e"
//! after = ["unit"]            # run only once these passed
//!
//! [message]
//! run = "claude -p 'Write a commit message for this change'"   # the change on stdin, the message on stdout
//! timeout = 120
//! ```
//!
//! The conditions run in the workspace itself. A run whose files changed under it (the writer
//! went on writing) proves nothing about the state it began on: none of its results are kept.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::commit::{Commit, root_of};
use crate::store::Store;
use crate::workspace::{self, Look, Workspace};
use crate::{Id, Result, hex};

// What a runner says goes to a file (`runner.log`) that may be full: written through `output`,
// where a write that fails ends nothing half-way, as the standard macros, which panic, would
// (thirtieth round).
macro_rules! println {
  ($($arg:tt)*) => {{
    let mut line = format!($($arg)*);
    line.push('\n');
    crate::output::say(line.as_bytes())
  }};
}
macro_rules! eprintln {
  ($($arg:tt)*) => {{
    let mut line = format!($($arg)*);
    line.push('\n');
    crate::output::say_aside(line.as_bytes())
  }};
}

/// The file a repository declares its conditions in, at its top.
pub const FILE: &str = "nv.toml";

/// One acceptance condition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
  pub name: String,
  pub run: String,
  pub after: Vec<String>,
  pub timeout: Duration,
}

/// A command run with what changed on its input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hook {
  pub run: String,
  pub timeout: Duration,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
  /// In the order they are run: each after those it waits for.
  pub checks: Vec<Check>,
  pub message: Option<Hook>,
  /// What `nv publish` asks for the body of each commit it makes (`[body]`): the change on
  /// stdin, the commit's summary line (its note) in `NV_SUBJECT`, the body on stdout.
  pub body: Option<Hook>,
  /// Whether a recorded write starts a run behind it.
  pub auto: bool,
  /// Whether each state that passes every condition is committed then and there (`[commit]
  /// each = true`), under its drafted message or a provisional one: commits made to be made
  /// again, fewer and better said, before they are pushed (`nv rebuild`).
  pub commit_each: bool,
}

/// What became of one condition on one state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
  Passed,
  Failed,
  /// Stopped at its limit.
  TimedOut,
  /// A condition it waits for did not pass.
  NotRun,
}

impl Outcome {
  pub fn word(self) -> &'static str {
    match self {
      Outcome::Passed => "passed",
      Outcome::Failed => "failed",
      Outcome::TimedOut => "did not finish",
      Outcome::NotRun => "not run",
    }
  }
}

/// A run of the conditions on one recorded state.
#[derive(Clone, Debug)]
pub struct Run {
  pub state: Id,
  /// The conditions it ran: those the files declared when the state was recorded, which may
  /// not be those the caller read before.
  pub config: Config,
  pub results: Vec<(String, Outcome, Duration)>,
  /// The files changed while it ran: what it found is about no recorded state.
  pub moved: bool,
}

impl Run {
  pub fn passed(&self) -> bool {
    !self.moved && self.results.iter().all(|(_, outcome, _)| *outcome == Outcome::Passed)
  }

  /// One line for each condition, as a person reads it.
  pub fn said(&self) -> String {
    let mut text = String::new();
    for (name, outcome, took) in &self.results {
      text.push_str(&format!("{name}: {}", outcome.word()));
      if *outcome != Outcome::NotRun {
        text.push_str(&format!(" in {:.1} s", took.as_secs_f64()));
      }
      text.push('\n');
    }
    if self.moved {
      text.push_str(
        "the files changed while the conditions ran: what they found is not about any recorded state, and no checkpoint was made\n",
      );
    }
    text
  }
}

/// The conditions of the workspace at `root`, or `None` where it declares none. An `nv.toml`
/// that came from a server with commands in it, and that the writer has not said they trust
/// (`nv trust`), is an error: what another writer pushed does not run in this one's workspace
/// unread (round 18).
pub fn load(root: &Path) -> Result<Option<Config>> {
  let Ok(text) = std::fs::read_to_string(root.join(FILE)) else { return Ok(None) };
  trusted(root, parse(&text)?, text.as_bytes()).map(Some)
}

/// The note that `nv.toml` came from a server, and says where from: while it is there, nothing
/// of what the file declares runs.
fn arrived_note(root: &Path) -> PathBuf {
  root.join(workspace::META).join("config-arrived")
}

/// Whether a config runs anything: conditions, or a command that writes a message.
fn runs_commands(config: &Config) -> bool {
  !config.checks.is_empty() || config.message.is_some() || config.body.is_some()
}

/// `config`, as `text` declares it, if it may run.
fn trusted(root: &Path, config: Config, text: &[u8]) -> Result<Config> {
  if !runs_commands(&config) {
    return Ok(config);
  }
  match held_note(root, text) {
    Some((from, _)) => Err(format!(
      "{FILE} came from {from} with commands in it, and nothing of it runs until it is read: read it, then `nv trust {}`",
      root.display()
    )),
    None => Ok(config),
  }
}

/// Before an arrival from `url` writes `nv.toml`: the file is held until the writer trusts it.
/// Noted before the file is written, so that a kill in between errs towards holding it.
pub fn hold_arriving(root: &Path, url: &str) -> Result<()> {
  // What was here and ran is this writer's still, should they go back to it. Held already, it is
  // what was here before that arrival.
  let now = std::fs::read(root.join(FILE)).ok();
  let before =
    held_note(root, now.as_deref().unwrap_or_default()).map_or_else(|| now.map(|text| blake3::hash(&text)), |(_, before)| before);
  let before = before.map(|id| format!("{}\n", id.to_hex())).unwrap_or_default();
  // On one line whatever it is named: the next line is what lets a file run.
  crate::write_whole(&arrived_note(root), format!("{}\n{before}", crate::visible(url)))
}

/// Where the `nv.toml` that is held came from, and the one that was here before it; none where
/// nothing is held, or where `text` is that one again (gone back to).
fn held_note(root: &Path, text: &[u8]) -> Option<(String, Option<blake3::Hash>)> {
  let note = std::fs::read_to_string(arrived_note(root)).ok()?;
  let mut lines = note.lines();
  let from = crate::visible(lines.next().unwrap_or_default());
  let before = lines.next().and_then(|line| blake3::Hash::from_hex(line).ok());
  if before.is_some_and(|before| blake3::hash(text) == before) {
    return None;
  }
  Some((from, before))
}

/// What was to arrive did not, and nothing of it was written.
pub(crate) fn let_go_of_arriving(root: &Path) {
  let _ = std::fs::remove_file(arrived_note(root));
}

/// After an arrival wrote `nv.toml`: held only if it runs something. What it says to the writer,
/// if anything.
pub fn arrived(root: &Path) -> Option<String> {
  let text = std::fs::read(root.join(FILE)).unwrap_or_default();
  let (from, _) = held_note(root, &text)?;
  let runs = std::str::from_utf8(&text).is_ok_and(|text| parse(text).map_or(true, |c| runs_commands(&c)));
  if !runs {
    let _ = std::fs::remove_file(arrived_note(root));
    return None;
  }
  Some(format!(
    "{FILE} came from {from} with commands in it: nothing of it runs until you have read it and said `nv trust {}`",
    root.display()
  ))
}

/// The writer has read `nv.toml` and lets it run: the commands it declares, one per line.
pub fn trust(root: &Path) -> Result<Vec<String>> {
  let text = std::fs::read_to_string(root.join(FILE)).unwrap_or_default();
  let config = parse(&text)?;
  match std::fs::remove_file(arrived_note(root)) {
    Ok(()) => {}
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
    Err(e) => return Err(format!("cannot remove {}: {e}", arrived_note(root).display())),
  }
  let mut commands: Vec<String> = config.checks.iter().map(|c| format!("checks.{}: {}", c.name, c.run)).collect();
  commands.extend(config.message.iter().map(|h| format!("message: {}", h.run)));
  commands.extend(config.body.iter().map(|h| format!("body: {}", h.run)));
  // As they are, whatever a terminal would make of them: what is read here is what will run.
  Ok(commands.iter().map(|command| crate::visible(command)).collect())
}

/// The conditions a recorded state declares: its own `nv.toml`, as the store has it; where it has
/// none, one the workspace keeps out of what it records (ignored), as it is on disk. Without
/// either, none, and no commits either.
pub(crate) fn declared_by(root: &Path, store: &mut Store, state: &Id) -> Result<Config> {
  let unrecorded = || Ok(load(root)?.unwrap_or_default());
  let Some(tree) = root_of(store, state)? else { return unrecorded() };
  let Some(entry) = crate::manifest::lookup(store, tree, FILE.as_bytes())?.filter(|e| !e.is_dir()) else { return unrecorded() };
  let bytes = store.get(&entry.id)?.ok_or_else(|| format!("{FILE} of the state is not in the store"))?;
  trusted(root, parse(&String::from_utf8_lossy(&bytes))?, &bytes)
}

pub fn parse(text: &str) -> Result<Config> {
  let doc: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{FILE}: {e}"))?;
  // A key nv does not know is a mistake, not nothing: a misspelt `after` would run a condition
  // before the one it waits for, and a misspelt `each` would commit nothing, both silently.
  let known = |table: &dyn toml_edit::TableLike, place: &str, keys: &[&str]| -> Result<()> {
    match table.iter().map(|(key, _)| key).find(|key| !keys.contains(key)) {
      Some(key) => Err(format!(
        "{FILE}: `{key}` is nothing {place} has: it takes {}",
        keys.iter().map(|k| format!("`{k}`")).collect::<Vec<_>>().join(", ")
      )),
      None => Ok(()),
    }
  };
  fn table<'a>(item: &'a toml_edit::Item, place: &str) -> Result<&'a dyn toml_edit::TableLike> {
    item.as_table_like().ok_or_else(|| format!("{FILE}: `{place}` is a table"))
  }
  known(doc.as_table(), "the file", &["auto", "checks", "message", "body", "commit"])?;
  let seconds = |item: Option<&toml_edit::Item>, place: &str, default: u64| -> Result<Duration> {
    match item {
      None => Ok(Duration::from_secs(default)),
      Some(item) => item
        .as_integer()
        .filter(|n| *n > 0)
        .map(|n| Duration::from_secs(n as u64))
        .ok_or_else(|| format!("{FILE}: `timeout` of `{place}` is a whole number of seconds, more than 0")),
    }
  };
  let command = |table: &dyn toml_edit::TableLike, place: &str, what: &str| -> Result<String> {
    let run = table.get("run").ok_or_else(|| format!("{FILE}: `{place}` has no `run`, {what}"))?;
    let run = run.as_str().ok_or_else(|| format!("{FILE}: `run` of `{place}` is a command, in quotes"))?;
    if run.trim().is_empty() {
      return Err(format!("{FILE}: `run` of `{place}` is empty: a command that does nothing passes nothing"));
    }
    Ok(run.to_string())
  };
  let mut checks = Vec::new();
  if let Some(item) = doc.get("checks") {
    for (name, item) in table(item, "checks")?.iter() {
      if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)) || name.is_empty() {
        return Err(format!("{FILE}: `{name}` cannot name a condition: letters, digits, `-` and `_` only"));
      }
      let place = format!("checks.{name}");
      let condition =
        item.as_table_like().ok_or_else(|| format!("{FILE}: the condition `{name}` is a table, `[checks.{name}]`, with `run` in it"))?;
      known(condition, &format!("`[{place}]`"), &["run", "after", "timeout"])?;
      let run = command(condition, &place, "the command the condition is")?;
      let after = match condition.get("after") {
        None => Vec::new(),
        Some(after) => after
          .as_array()
          .ok_or_else(|| format!("{FILE}: `after` of `{name}` is a list of conditions"))?
          .iter()
          .map(|v| v.as_str().map(str::to_string).ok_or_else(|| format!("{FILE}: `after` of `{name}` names conditions")))
          .collect::<Result<Vec<_>>>()?,
      };
      checks.push(Check { name: name.to_string(), run, after, timeout: seconds(condition.get("timeout"), &place, 600)? });
    }
  }
  let hook = |name: &str| -> Result<Option<Hook>> {
    let Some(item) = doc.get(name) else { return Ok(None) };
    let hook = table(item, name)?;
    known(hook, &format!("`[{name}]`"), &["run", "timeout"])?;
    Ok(Some(Hook { run: command(hook, name, "the command that writes it")?, timeout: seconds(hook.get("timeout"), name, 120)? }))
  };
  let (message, body) = (hook("message")?, hook("body")?);
  let auto = match doc.get("auto") {
    None => false,
    Some(auto) => auto.as_bool().ok_or_else(|| format!("{FILE}: `auto` is true or false, without quotes"))?,
  };
  let commit_each = match doc.get("commit") {
    None => false,
    Some(item) => {
      let commit = table(item, "commit")?;
      known(commit, "`[commit]`", &["each"])?;
      match commit.get("each") {
        None => false,
        Some(each) => each.as_bool().ok_or_else(|| format!("{FILE}: `each` of `commit` is true or false, without quotes"))?,
      }
    }
  };
  Ok(Config { checks: in_order(checks)?, message, body, auto, commit_each })
}

/// Each condition after those it waits for, in the order declared otherwise.
fn in_order(checks: Vec<Check>) -> Result<Vec<Check>> {
  for check in &checks {
    if let Some(unknown) = check.after.iter().find(|name| !checks.iter().any(|c| &c.name == *name)) {
      return Err(format!("{FILE}: `{}` waits for `{unknown}`, which is no condition here", check.name));
    }
  }
  let mut done: Vec<Check> = Vec::new();
  let mut left = checks;
  while !left.is_empty() {
    let ready = left.iter().position(|check| check.after.iter().all(|name| done.iter().any(|d| &d.name == name)));
    let Some(ready) = ready else {
      let names: Vec<&str> = left.iter().map(|c| c.name.as_str()).collect();
      return Err(format!("{FILE}: the conditions {} wait for each other in a circle", names.join(", ")));
    };
    done.push(left.remove(ready));
  }
  Ok(done)
}

fn runs_dir(root: &Path) -> PathBuf {
  root.join(workspace::META).join("checks")
}

/// Run the conditions of `config` in `dir`, which is no workspace of a writer's (a clean checkout
/// of a candidate, mizchi/newvcs#98): each as `run` runs it, its output in `logs`, nothing
/// recorded. `NV_STATE` is the commit checked. What runs is what the candidate holds (its own
/// tests), so it is given none of the checker's keys: no `NV_TOKEN`, no `NV_KEYS`, and a home and
/// configuration directory of its own, empty (fiftieth round: a worker's test copied `NV_TOKEN`,
/// and recorded a pass with it on a candidate that had failed).
pub fn run_in(dir: &Path, logs: &Path, state: &str, config: &Config) -> Result<Vec<(String, Outcome, Duration)>> {
  std::fs::create_dir_all(logs).map_err(|e| format!("cannot create {}: {e}", logs.display()))?;
  let home = logs.with_file_name("home");
  std::fs::create_dir_all(home.join(".config")).map_err(|e| format!("cannot create {}: {e}", home.display()))?;
  // Run by root, what runs is not root: root reads the memory and environment of any process,
  // not dumpable or not, and the key is in this one (fifty-second round: a test walked up to
  // `nv team check`, read `NV_TOKEN` from its `/proc/<pid>/environ`, and recorded a pass). It runs
  // as nobody, in a tree and a home that are nobody's.
  // And not a user another check runs as (fifty-third round: two checks at once both ran as
  // nobody, and one candidate's code wrote over the other's tree and passed it): a user of its
  // own, whose tree and home nobody else may enter.
  let nobody = (unsafe { libc::geteuid() } == 0).then(own_user);
  if let Some(id) = nobody {
    // Whatever runs as that user now is left from a check that was itself killed: it goes first.
    stop_all_of(id)?;
    for at in [dir, home.as_path()] {
      given_to(at, id)?;
      std::fs::set_permissions(at, std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .map_err(|e| format!("cannot keep {} to the check: {e}", at.display()))?;
    }
  }
  let mut results: Vec<(String, Outcome, Duration)> = Vec::new();
  for check in &config.checks {
    let waited_on = check.after.iter().all(|name| results.iter().any(|(n, o, _)| n == name && *o == Outcome::Passed));
    if !waited_on {
      results.push((check.name.clone(), Outcome::NotRun, Duration::ZERO));
      continue;
    }
    let log = std::fs::File::create(logs.join(format!("{}.log", check.name))).map_err(|e| e.to_string())?;
    let mut command = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    command
      .arg("condition-step")
      .arg(std::process::id().to_string())
      .arg(&check.run)
      .current_dir(dir)
      // The checker's environment is the checker's: its keys under whatever name (fifty-third
      // round: `NV_ADMIN` reached the candidate's code), its configuration, its temporary files.
      // What runs is given where to find programs, the language, and its own home.
      .env_clear()
      .envs(
        std::env::vars_os()
          .filter(|(name, _)| name.to_str().is_some_and(|name| matches!(name, "PATH" | "LANG" | "TZ" | "TERM") || name.starts_with("LC_"))),
      )
      .env("NV_STATE", state)
      .env("HOME", &home)
      .env("XDG_CONFIG_HOME", home.join(".config"))
      .env("USER", if nobody.is_some() { "nobody" } else { "" })
      .stdin(std::process::Stdio::null())
      .stdout(log.try_clone().map_err(|e| e.to_string())?)
      .stderr(log);
    if let Some(id) = nobody {
      use std::os::unix::process::CommandExt;
      // Supplementary groups are dropped with the user (the standard library does so for root).
      command.uid(id).gid(id);
    }
    let started = Instant::now();
    let ran = crate::limits::run(&mut command, Some(check.timeout), &format!("the condition `{}`", check.name));
    // What it left running (a process put in a session of its own) goes with it: left, it would
    // write into the next check that runs as the same user, of whatever repository (fifty-fourth
    // round: a candidate's leftover wrote `good` into another repository's check, which passed).
    if let Some(id) = nobody {
      stop_all_of(id)?;
    }
    let outcome = match ran {
      Ok(status) if status.success() => Outcome::Passed,
      Ok(_) => Outcome::Failed,
      Err(why) if why.contains("did not finish") => Outcome::TimedOut,
      Err(why) => return Err(why),
    };
    results.push((check.name.clone(), outcome, started.elapsed()));
  }
  Ok(results)
}

/// Stop every process that runs as `id`, the user of a check: from a process of that user, which
/// may signal those and no other, until there is none (`kill(-1)` passes over the one sending).
fn stop_all_of(id: u32) -> Result<()> {
  let mut command = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
  command.arg("stop-all-of-this-user").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).env_clear();
  {
    use std::os::unix::process::CommandExt;
    command.uid(id).gid(id);
  }
  for _ in 0..3 {
    let status = crate::limits::run(&mut command, Some(Duration::from_secs(30)), "the stop of what a check left running")?;
    // Asked again from here, where every process is seen.
    if status.success() && !running_as(id, std::process::id()) {
      return Ok(());
    }
  }
  Err(format!("what a check left running, as user {id}, could not be stopped: nothing is recorded"))
}

/// The program that `stop_all_of` runs as the check's user: everything else that user runs is
/// stopped, then killed, again until nothing is left to signal.
pub fn stop_all_of_this_user() -> i32 {
  // Stopped first, nothing forks; a second pass reaches what forked before the first. Then
  // killed, and looked for until none is left that runs, three looks in a row: a process forked
  // while a signal went round can be passed over by it, and one killed is gone once it is
  // reaped, and until then signalled as if it were there. Where there is no `/proc` to look in,
  // the signals are sent until none is taken.
  let looks = std::path::Path::new("/proc/self/status").exists();
  let mut none_seen = 0;
  for _ in 0..3000 {
    // SAFETY: kill(2) of every process this user may signal, which passes over this one.
    let taken = unsafe {
      libc::kill(-1, libc::SIGSTOP);
      libc::kill(-1, libc::SIGSTOP);
      libc::kill(-1, libc::SIGKILL) == 0
    };
    let running = if looks { running_as(unsafe { libc::getuid() }, std::process::id()) } else { taken };
    none_seen = if running { 0 } else { none_seen + 1 };
    if none_seen == 3 {
      return 0;
    }
    std::thread::sleep(Duration::from_millis(10));
  }
  1
}

/// Whether a process of user `uid` other than `but` is there and not dead (a zombie, waiting to
/// be reaped, runs nothing).
fn running_as(uid: u32, but: u32) -> bool {
  let Ok(all) = std::fs::read_dir("/proc") else { return false };
  all.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.parse::<u32>().ok())).filter(|pid| *pid != but).any(|pid| {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else { return false };
    let field = |name: &str| status.lines().find_map(|l| l.strip_prefix(name)).map(str::trim).unwrap_or_default().to_string();
    let real = field("Uid:").split_whitespace().next().and_then(|u| u.parse::<u32>().ok());
    real == Some(uid) && !matches!(field("State:").chars().next(), Some('Z' | 'X'))
  })
}

/// The user and group a check run by root runs the candidate's code as: one no account has and
/// no other check running at once has, for a process id is not shared by two living processes.
fn own_user() -> u32 {
  0x7F00_0000 | (std::process::id() & 0x00FF_FFFF)
}

/// Make everything under `dir` belong to `id`, links themselves and not what they lead to.
fn given_to(dir: &Path, id: u32) -> Result<()> {
  let mut todo = vec![dir.to_path_buf()];
  while let Some(at) = todo.pop() {
    std::os::unix::fs::lchown(&at, Some(id), Some(id))
      .map_err(|e| format!("cannot give {} to the user the check runs as: {e}", at.display()))?;
    if std::fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_dir()) {
      todo.extend(std::fs::read_dir(&at).map_err(|e| format!("cannot list {}: {e}", at.display()))?.flatten().map(|e| e.path()));
    }
  }
  Ok(())
}

/// Record what is on disk, run the conditions against it, and make checkpoints of what passed.
/// The workspace is held only to record and to name: never while a condition runs, which can
/// take minutes while the writer goes on writing.
pub fn run(root: &Path, config: &Config, author: &str) -> Result<Run> {
  // The conditions are the state's own, as it was recorded: the writer may have changed them
  // since the caller read them. Changed again while they run, the files are no longer the
  // state, and what is found is kept for none.
  let _ = config;
  run_as(root, None, author)
}

/// `run` of conditions that are not the ones the files at `root` declare, saying in `logs` what
/// they said: a workspace's own, on a copy of it with somebody else's work in it.
pub(crate) fn run_given(root: &Path, config: &Config, logs: &Path, author: &str) -> Result<Run> {
  run_as(root, Some((config, logs)), author)
}

fn run_as(root: &Path, given: Option<(&Config, &Path)>, author: &str) -> Result<Run> {
  let recorded = |look: Look, first: bool| -> Result<(Workspace, Store)> {
    let mut ws = Workspace::open(root)?;
    let mut store = Store::open(&ws.store)?;
    workspace::unfold(&mut store, &mut ws)?;
    // Where Git moved on its own, that first: a state recorded below Git's commit would have the
    // commit's changes in it as changes of its own, to whoever takes the checkpoint in. Not once
    // the conditions have run: what they ran on is the state they began with.
    if first
      && given.is_none()
      && let Some(done) = crate::colocated::follow_gits_moves(&mut store, &mut ws)?
    {
      eprintln!("nv: {done}");
    }
    workspace::snapshot(&mut store, &mut ws, author, look)?;
    Ok((ws, store))
  };
  let (state, config, stamped) = {
    let _held = workspace::lock(root)?;
    let (ws, mut store) = recorded(Look::Everywhere, true)?;
    let state = ws.head.ok_or("there is nothing recorded to run the conditions on")?;
    let config = match given {
      Some((config, _)) => config.clone(),
      None => declared_by(root, &mut store, &state)?,
    };
    // A state they passed on before passes still: they are about the files, and the files are
    // the same.
    if given.is_none() && passed_on(root, &config, &state) {
      note_passed(root, &config, &state)?;
      let results = config.checks.iter().map(|c| (c.name.clone(), Outcome::Passed, Duration::ZERO)).collect();
      return Ok(Run { state, config, results, moved: false });
    }
    // And what the file system says of each file the state tracks, taken as it is recorded: a
    // file written while the conditions run and put back before they end is the same state at
    // the end, and the conditions saw something else.
    (state, config, stamps(&ws))
  };
  let config = &config;
  let dir = runs_dir(root);
  let logs = given.map_or(dir.as_path(), |(_, logs)| logs);
  for dir in [&dir, logs] {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
  }
  let mut results: Vec<(String, Outcome, Duration)> = Vec::new();
  for check in &config.checks {
    let waited_on = check.after.iter().all(|name| results.iter().any(|(n, o, _)| n == name && *o == Outcome::Passed));
    if !waited_on {
      results.push((check.name.clone(), Outcome::NotRun, Duration::ZERO));
      continue;
    }
    let log = std::fs::File::create(logs.join(format!("{}.log", check.name))).map_err(|e| e.to_string())?;
    // Through a guard of its own, in the condition's process group: a runner killed outright
    // (SIGKILL, which it cannot act on) leaves nothing of the condition running behind it.
    let mut command = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
    command
      .arg("condition-step")
      .arg(std::process::id().to_string())
      .arg(&check.run)
      .current_dir(root)
      .env("NV_STATE", hex(&state))
      .stdin(std::process::Stdio::null())
      .stdout(log.try_clone().map_err(|e| e.to_string())?)
      .stderr(log);
    let started = Instant::now();
    let what = format!("the condition `{}`", check.name);
    // In a copy that is removed after, nothing a condition left running goes on: it would write
    // in a directory that is gone, and make it again.
    let ran = match given {
      Some(_) => crate::limits::run_whole(&mut command, Some(check.timeout), &what),
      None => crate::limits::run(&mut command, Some(check.timeout), &what),
    };
    let outcome = match ran {
      Ok(status) if status.success() => Outcome::Passed,
      Ok(_) => Outcome::Failed,
      Err(why) if why.contains("did not finish") => Outcome::TimedOut,
      Err(why) => return Err(why),
    };
    results.push((check.name.clone(), outcome, started.elapsed()));
  }
  // What the run found is about the state it began on only if the files were that state all the
  // while. The files, not the state's id: a runner behind this one may have committed that state
  // meanwhile, which moves the head and leaves the files as they were. Every state recorded
  // since is one the conditions may have seen, and a file written since, though it reads the
  // same now, was something else while they ran.
  let (after, now, mut store) = {
    let _held = workspace::lock(root)?;
    let (ws, store) = recorded(Look::Everywhere, false)?;
    (ws.head, stamps(&ws), store)
  };
  let moved = match after {
    None => true,
    Some(after) => stamped.iter().any(|(path, was)| now.get(path).is_some_and(|is| is != was)) || left(&mut store, &state, &after)?,
  };
  let run = Run { state, config: config.clone(), results, moved };
  if !run.moved {
    let _held = workspace::lock(root)?;
    let ws = Workspace::open(root)?;
    for (name, outcome, _) in &run.results {
      if *outcome == Outcome::Passed {
        workspace::name_state(&ws, &format!("checkpoint-{name}"), &state)?;
      }
    }
    let line = |(name, outcome, _): &(String, Outcome, Duration)| format!("{name} {outcome:?}\n");
    let said: String = run.results.iter().map(line).collect();
    // Under its files first: a commit of the same files, made again, passed as well. What a
    // commit trusts, to run nothing again, is written last, so that a run killed between the two
    // is run again rather than taken for passed where nothing else says so.
    let mut store = Store::open(&ws.store)?;
    if let Some(tree) = root_of(&mut store, &state)? {
      crate::write_whole(&dir.join(format!("tree-{}", hex(&tree))), &said)?;
    }
    crate::limits::die_at("run-said");
    crate::write_whole(&dir.join(hex(&state)), said)?;
    if run.passed() {
      note_passed(root, config, &state)?;
    }
  }
  Ok(run)
}

/// The last state every condition passed on: what another workspace takes in (`nv take`).
pub fn last_passed(root: &Path) -> Option<Id> {
  let text = crate::taken::read_note(&runs_dir(root).join("passed"))?;
  crate::unhex(text.trim()).and_then(|bytes| Id::try_from(bytes).ok())
}

/// Where conditions are none, they passed on nothing.
fn note_passed(root: &Path, config: &Config, state: &Id) -> Result<()> {
  if config.checks.is_empty() || last_passed(root) == Some(*state) {
    return Ok(());
  }
  crate::write_whole(&runs_dir(root).join("passed"), hex(state))
}

/// Where what the conditions said of states taken in from other workspaces is kept, in a directory
/// for each taking, by its process.
pub(crate) fn logs_of_takes(root: &Path) -> PathBuf {
  runs_dir(root).join("take")
}

/// What the file system says of a tracked file: its size, its inode, when it was written and when
/// it last changed in any way. None where there is nothing to say it of.
type Stamps = HashMap<Vec<u8>, Option<(u64, u64, u128, u64)>>;

fn stamps(ws: &Workspace) -> Stamps {
  use std::os::unix::fs::MetadataExt;
  let index = ws.load_index();
  index
    .entries_borrowed()
    .into_iter()
    .map(|(path, _)| {
      let meta = std::fs::symlink_metadata(ws.root.join(workspace::to_path(path))).ok();
      let stamp = meta.map(|m| {
        (
          m.len(),
          m.ino(),
          (m.mtime() as i128 * 1_000_000_000 + m.mtime_nsec() as i128) as u128,
          (m.ctime() as i128 * 1_000_000_000 + m.ctime_nsec() as i128) as u64,
        )
      });
      (path.to_vec(), stamp)
    })
    .collect()
}

/// Whether the files left `state` on the way to `after`: a state recorded between them, by a
/// hook or a watcher, holds other files, or `after` does. Followed back along first parents as
/// far as the states recorded in one run go; a line that does not come back to `state` (a commit
/// was made of it meanwhile) is judged by `after` alone. A walk that goes further than that
/// without coming back says nothing of what the files were on the way: they are taken to have
/// moved, and the run is kept for no state.
fn left(store: &mut Store, state: &Id, after: &Id) -> Result<bool> {
  const RECORDED_IN_A_RUN: usize = 256;
  let was = root_of(store, state)?;
  let mut at = *after;
  let mut seen = Vec::new();
  loop {
    if at == *state {
      for id in &seen {
        if root_of(store, id)? != was {
          return Ok(true);
        }
      }
      return Ok(false);
    }
    if seen.len() == RECORDED_IN_A_RUN {
      return Ok(true);
    }
    seen.push(at);
    match Commit::parents_of(store, &at)?.first() {
      Some(parent) => at = *parent,
      None => return Ok(root_of(store, after)? != was),
    }
  }
}

/// The conditions that passed on these files, by the id of their tree.
pub fn passed_on_tree(root: &Path, tree: &Id) -> Vec<String> {
  let text = std::fs::read_to_string(runs_dir(root).join(format!("tree-{}", hex(tree)))).unwrap_or_default();
  text.lines().filter_map(|line| line.strip_suffix(" Passed")).map(str::to_string).collect()
}

/// Commit a state every condition passed on, as `[commit] each` asks: under the message drafted
/// for it, or a provisional one that says what passed. The writer may have gone on writing; what
/// it wrote since stays recorded on top.
pub fn commit_checkpoint(root: &Path, config: &Config, state: &Id, author: &str) -> Result<Option<Id>> {
  let names: Vec<&str> = config.checks.iter().map(|c| c.name.as_str()).collect();
  workspace::refuse_unspoken_commit(root, "the conditions' runner", true)?;
  let _held = workspace::lock(root)?;
  let mut ws = Workspace::open(root)?;
  let mut store = Store::open(&ws.store)?;
  workspace::unfold(&mut store, &mut ws)?;
  // The writer's own word for these files first (`nv note`), then a drafted message, then one
  // that says only what passed.
  let (noted, taken) = notes_for(root, &mut store, &ws, state)?;
  let message = noted.or_else(|| draft(root, state)).unwrap_or_else(|| format!("{PROVISIONAL}{} passed", names.join(", ")));
  // Signed as any commit made here is: nv does not make a name up.
  let signed = |role: &str| workspace::signature(&ws, role).map_err(|why| format!("not committed: {why}"));
  let rest = format!("author {}\ncommitter {}\n\n{}\n", signed("AUTHOR")?, signed("COMMITTER")?, message.trim_end()).into_bytes();
  // The same files recorded again above history made again meanwhile (`nv rebuild`): what
  // passed is what the files are, and it is committed as they are now.
  // Or committed already, by another runner or by hand: there is nothing left to commit.
  let files = match ws.head {
    Some(head)
      if !workspace::recorded_since_commit(&mut store, &ws, state)? && root_of(&mut store, &head)? == root_of(&mut store, state)? =>
    {
      if ws.head == ws.base {
        return Ok(None);
      }
      head
    }
    _ => *state,
  };
  // Beside a Git repository it is Git that commits, from the files: only a state that is still
  // what they are can be committed there, and it is, by Git's rules as any commit made there is.
  let made = if crate::colocated::shared(root) {
    let now = match ws.head {
      Some(head) => root_of(&mut store, &head)? == root_of(&mut store, state)?,
      None => false,
    };
    if !now {
      return Err(
        "the files have changed since it passed, and beside Git a commit is made from the files: the next state that passes is committed"
          .to_string(),
      );
    }
    match crate::colocated::commit(&mut store, &mut ws, author, &message, workspace::Look::Recorded)? {
      Some(_) => ws.base,
      None => None,
    }
  } else {
    workspace::commit_state(&mut store, &mut ws, files, rest, author)?
  };
  // Which commit was the runner's own, for a command to say so: a note, nothing depends on it.
  if let Some(id) = made {
    let _ = crate::write_whole(&runs_dir(root).join("committed"), hex(&id).as_bytes());
    forget_notes(root, &taken)?;
  }
  Ok(made)
}

/// How a message the runner made up begins: `nv publish` knows such a commit for one to fold.
pub const PROVISIONAL: &str = "checkpoint: ";

fn notes_file(root: &Path) -> PathBuf {
  runs_dir(root).join("notes")
}

/// The notes waiting for a commit: the state each was made on, and its line.
fn notes(root: &Path) -> Vec<(String, String)> {
  std::fs::read_to_string(notes_file(root))
    .unwrap_or_default()
    .lines()
    .filter_map(|line| line.split_once('\t').map(|(state, text)| (state.to_string(), text.to_string())))
    .collect()
}

fn forget_notes(root: &Path, taken: &[String]) -> Result<()> {
  if taken.is_empty() {
    return Ok(());
  }
  let left: String =
    notes(root).into_iter().filter(|(state, _)| !taken.contains(state)).map(|(state, text)| format!("{state}\t{text}\n")).collect();
  crate::write_whole(&notes_file(root), left.as_bytes())
}

/// The notes waiting for a commit of `state`, as one line, and which they were: those made on it
/// or on a state recorded before it since the last commit, the last commit included (a note
/// given before anything was written); and those made on a state the workspace no longer stands
/// on at all (the commits below it were made again since), which nothing else will take. Not
/// those on work recorded after `state`: they wait for the commit of that work.
fn notes_for(root: &Path, store: &mut Store, ws: &Workspace, state: &Id) -> Result<(Option<String>, Vec<String>)> {
  let waiting = notes(root);
  if waiting.is_empty() {
    return Ok((None, Vec::new()));
  }
  // Back from `from` until `stop`, or until every note is found: the states met that are noted.
  let chain = |store: &mut Store, from: Option<Id>, stop: Option<Id>| -> Result<std::collections::HashSet<String>> {
    let mut left: std::collections::HashSet<&str> = waiting.iter().map(|(noted, _)| noted.as_str()).collect();
    let mut found = std::collections::HashSet::new();
    let (mut at, mut walked) = (from, 0);
    while let Some(id) = at {
      let id_hex = hex(&id);
      if left.remove(id_hex.as_str()) {
        found.insert(id_hex);
      }
      walked += 1;
      if Some(id) == stop || walked > 100_000 || left.is_empty() {
        break;
      }
      at = crate::commit::Commit::parents_of(store, &id)?.first().copied();
    }
    Ok(found)
  };
  let mine = chain(store, Some(*state), ws.base)?;
  let stood_on = chain(store, ws.head, None)?;
  let taken: Vec<(String, String)> = waiting.into_iter().filter(|(noted, _)| mine.contains(noted) || !stood_on.contains(noted)).collect();
  if taken.is_empty() {
    return Ok((None, Vec::new()));
  }
  // One line: a body is the `[body]` hook's to write, and written again, a body loses what was in it.
  let message = taken.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join("; ");
  Ok((Some(message), taken.into_iter().map(|(state, _)| state).collect()))
}

/// A writer's line for what is on disk (`nv note`), to be the message of the next commit the
/// conditions pass on, of these files or of files written after them. Where the runner has
/// committed these files already, under a message it made up, that commit takes the line. Run
/// with the workspace held.
pub fn note(root: &Path, text: &str, author: &str) -> Result<String> {
  let text = text.trim();
  if text.is_empty() || text.contains('\n') {
    return Err("a note is one line that says what was done".to_string());
  }
  let mut ws = Workspace::open(root)?;
  let mut store = Store::open(&ws.store)?;
  workspace::unfold(&mut store, &mut ws)?;
  workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere)?;
  let state = ws.head.ok_or("there is nothing recorded to note")?;
  // Committed already, by the runner, under a message of its own making: that commit is renamed.
  // Under a note already: this line joins it, as notes that wait together do.
  if let Some(id) = rename_runner_commit(root, &mut store, &mut ws, author, |was| {
    let (subject, body) = was.split_once('\n').unwrap_or((was, ""));
    if subject.starts_with(PROVISIONAL) {
      text.to_string()
    } else {
      format!("{subject}; {text}{}", if body.is_empty() { String::new() } else { format!("\n{body}") })
    }
  })? {
    let subject = crate::commit::Commit::load(&mut store, &id)?;
    let said = String::from_utf8_lossy(&subject.rest).into_owned();
    let line = said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or(text).to_string();
    return Ok(format!("the commit of these files, made already, is now \"{line}\""));
  }
  std::fs::create_dir_all(runs_dir(root)).map_err(|e| e.to_string())?;
  // A line given at a state that has one already joins it, as it would the commit's.
  let mut all = notes(root);
  let at = hex(&state);
  match all.iter_mut().find(|(noted, _)| *noted == at) {
    Some((_, line)) => *line = format!("{line}; {text}"),
    None => all.push((at, text.to_string())),
  }
  let lines: String = all.iter().map(|(state, text)| format!("{state}\t{text}\n")).collect();
  crate::write_whole(&notes_file(root), lines.as_bytes())?;
  let line = all.iter().filter(|(noted, _)| *noted == hex(&state)).map(|(_, line)| line.as_str()).next().unwrap_or(text);
  Ok(format!("noted: the next commit the conditions pass on, of these files or later ones, is \"{line}\""))
}

/// Where the files are, as recorded, a commit the runner made under its provisional message and
/// the last not pushed: give it `message` (a summary line, and a body if there is one), keeping
/// everything else of it. The commit made again, or `None` where there is no such commit.
pub fn rename_provisional(root: &Path, store: &mut Store, ws: &mut Workspace, message: &str, author: &str) -> Result<Option<Id>> {
  let Some(base) = ws.base else { return Ok(None) };
  let provisional = workspace::pending(store, ws)?
    .last()
    .is_some_and(|(id, c)| *id == base && String::from_utf8_lossy(&c.rest).contains(&format!("\n\n{PROVISIONAL}")));
  if !provisional {
    return Ok(None);
  }
  rename_runner_commit(root, store, ws, author, |_| message.to_string())
}

/// Where the files are, as recorded, the commit the runner made of them, the last not pushed: give
/// it the message `message` makes of the one it has, keeping everything else of it.
fn rename_runner_commit(
  root: &Path,
  store: &mut Store,
  ws: &mut Workspace,
  author: &str,
  message: impl Fn(&str) -> String,
) -> Result<Option<Id>> {
  let Some(base) = ws.base.filter(|base| ws.head == Some(*base) && committed_by_runner(root, base)) else { return Ok(None) };
  // Made again only where what is not pushed has an end, and not beside Git, where Git's own
  // commands do that: elsewhere the commit keeps its message, and the caller says so.
  if ws.pushed.or(ws.start).is_none() || crate::colocated::shared(&ws.root) {
    return Ok(None);
  }
  let chain = workspace::pending(store, ws)?;
  let Some((last, _)) = chain.last() else { return Ok(None) };
  if *last != base {
    return Ok(None);
  }
  let plan: Vec<(Id, Vec<u8>)> = chain
    .iter()
    .map(|(id, commit)| {
      if *id == base {
        let said = String::from_utf8_lossy(&commit.rest).into_owned();
        let (head, was) = said.split_once("\n\n").unwrap_or((said.as_str(), ""));
        (*id, format!("{head}\n\n{}\n", message(was.trim_end()).trim_end()).into_bytes())
      } else {
        (*id, commit.rest.clone())
      }
    })
    .collect();
  let made = workspace::rebuild(store, ws, &plan, author)?;
  let renamed = made.last().copied();
  if let Some(id) = renamed {
    let _ = crate::write_whole(&runs_dir(root).join("committed"), hex(&id).as_bytes());
  }
  Ok(renamed)
}

/// A supervisor's lines for the writer of this workspace (`nv tell`), waiting to be read.
fn inbox_file(root: &Path) -> PathBuf {
  root.join(".nv").join("inbox")
}

/// Leave a line for the writer of this workspace: it is given the next time `nv inbox`, `nv note`
/// or the hook behind its tool calls speaks to it there. Run with the workspace held.
pub fn tell(root: &Path, text: &str) -> Result<()> {
  let text = text.trim();
  if text.is_empty() || text.contains('\n') {
    return Err("what is told is one line that says something".to_string());
  }
  let mut lines = std::fs::read_to_string(inbox_file(root)).unwrap_or_default();
  lines.push_str(text);
  lines.push('\n');
  crate::write_whole(&inbox_file(root), lines.as_bytes())
}

/// The lines told here and not yet read, which are read now: given once. Run with the workspace held.
pub fn take_told(root: &Path) -> Vec<String> {
  let Ok(text) = std::fs::read_to_string(inbox_file(root)) else { return Vec::new() };
  let _ = std::fs::remove_file(inbox_file(root));
  text.lines().filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// Whether this commit is one the conditions' runner made (`[commit] each`), as far as its note says.
pub fn committed_by_runner(root: &Path, id: &Id) -> bool {
  std::fs::read_to_string(runs_dir(root).join("committed")).is_ok_and(|said| said.trim() == hex(id))
}

/// Whether the conditions are known to have passed on this state.
pub fn passed_on(root: &Path, config: &Config, state: &Id) -> bool {
  let Ok(text) = std::fs::read_to_string(runs_dir(root).join(hex(state))) else { return false };
  config.checks.iter().all(|check| text.lines().any(|line| line == format!("{} Passed", check.name)))
}

/// The change from the workspace's last commit to `state`, as `git diff` writes one: what the
/// message hook reads.
pub fn change(store: &mut Store, ws: &Workspace, state: &Id) -> Result<Vec<u8>> {
  change_between(store, ws.base, state)
}

/// The change from one commit or state to another, as `git diff` writes one.
pub fn change_between(store: &mut Store, from: Option<Id>, state: &Id) -> Result<Vec<u8>> {
  let tree = |store: &mut Store, id: Option<Id>| id.map_or(Ok(None), |id| root_of(store, &id));
  let (from, to) = (tree(store, from)?, tree(store, Some(*state))?);
  let mut out = Vec::new();
  let changes = crate::manifest::diff(store, from, to)?;
  for (path, entry) in crate::manifest::expand(store, from, &changes)? {
    let before = match from {
      Some(root) => crate::manifest::lookup(store, root, &path)?,
      None => None,
    };
    let bytes = |store: &mut Store, entry: Option<crate::manifest::Entry>| -> Result<Vec<u8>> {
      Ok(match entry.filter(|e| !e.is_dir()) {
        Some(entry) => store.get(&entry.id)?.map(|b| b.to_vec()).unwrap_or_default(),
        None => Vec::new(),
      })
    };
    let (old, new) = (bytes(store, before)?, bytes(store, entry)?);
    let name = String::from_utf8_lossy(&path);
    out.extend_from_slice(format!("diff --git a/{name} b/{name}\n").as_bytes());
    if crate::textdiff::binary(&old) || crate::textdiff::binary(&new) {
      out.extend_from_slice(b"Binary files differ\n");
      continue;
    }
    let (a, b) = (
      if before.is_some() { format!("a/{name}") } else { "/dev/null".into() },
      if entry.is_some() { format!("b/{name}") } else { "/dev/null".into() },
    );
    out.extend_from_slice(format!("--- {a}\n+++ {b}\n").as_bytes());
    out.extend_from_slice(&crate::textdiff::hunks(&old, &new));
  }
  Ok(out)
}

fn draft_file(root: &Path, state: &Id) -> PathBuf {
  runs_dir(root).join(format!("{}.message", hex(state)))
}

/// The message drafted for this state, if one was.
pub fn draft(root: &Path, state: &Id) -> Option<String> {
  std::fs::read_to_string(draft_file(root, state)).ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
}

/// Have the message hook write a message for `state`, from the change since the last commit,
/// and keep it as that state's draft.
pub fn write_draft(root: &Path, hook: &Hook, state: &Id) -> Result<String> {
  let change = {
    let ws = Workspace::open(root)?;
    let mut store = Store::open(&ws.store)?;
    change(&mut store, &ws, state)?
  };
  let message = run_hook(root, hook, &hex(state), &change, &[("NV_STATE", &hex(state))], "message")?;
  crate::write_whole(&draft_file(root, state), format!("{message}\n"))?;
  Ok(message)
}

/// Have the body hook write the body of a commit `nv publish` makes: `change` on its stdin, the
/// summary line in `NV_SUBJECT`.
pub fn write_body(root: &Path, hook: &Hook, commit: &Id, subject: &str, change: &[u8]) -> Result<String> {
  run_hook(root, hook, &hex(commit), change, &[("NV_SUBJECT", subject)], "body")
}

/// Run a hook on `input`, in the workspace, within its limit: what it printed, trimmed.
fn run_hook(root: &Path, hook: &Hook, name: &str, input: &[u8], env: &[(&str, &str)], what: &str) -> Result<String> {
  let dir = runs_dir(root);
  std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
  let (given, output) = (dir.join(format!("{name}.{what}-in")), dir.join(format!("{name}.{what}-out")));
  std::fs::write(&given, input).map_err(|e| e.to_string())?;
  let mut command = std::process::Command::new("sh");
  command
    .arg("-c")
    .arg(&hook.run)
    .current_dir(root)
    .stdin(std::fs::File::open(&given).map_err(|e| e.to_string())?)
    .stdout(std::fs::File::create(&output).map_err(|e| e.to_string())?)
    .stderr(std::process::Stdio::null());
  for (key, value) in env {
    command.env(key, value);
  }
  let status = crate::limits::run(&mut command, Some(hook.timeout), &format!("the {what} hook"));
  let _ = std::fs::remove_file(&given);
  let status = status?;
  let said = std::fs::read_to_string(&output).unwrap_or_default().trim().to_string();
  let _ = std::fs::remove_file(&output);
  if !status.success() || said.is_empty() {
    return Err(format!("the {what} hook gave nothing (exit {})", status.code().unwrap_or(-1)));
  }
  Ok(said)
}

/// The lock the one runner of a workspace holds while it lives.
/// `Ok(None)` where another holds it; an error where it cannot be had at all (a full disk, a file
/// where its directory goes), which is not a runner at work (seventieth round: a wait for one to
/// finish asked again every 50 ms until the command's limit, and said nothing).
fn runner_lock(root: &Path) -> Result<Option<std::fs::File>> {
  use std::os::fd::AsRawFd;
  let dir = runs_dir(root);
  std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
  let path = dir.join("runner.lock");
  let file = std::fs::File::options().create(true).append(true).open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
  // SAFETY: the descriptor is open for as long as `file` is.
  Ok((unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then_some(file))
}

/// Run the conditions once, as a command asks (`nv checkpoint`, `nv commit`): after a runner
/// behind writes that is running, never beside it, so that the conditions are never run twice
/// at once. What that runner found is not found again. A write recorded while this held the
/// runners' place is taken in by a runner started behind it.
pub fn run_alone(root: &Path, config: &Config, author: &str) -> Result<Run> {
  let dir = runs_dir(root);
  std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
  let path = dir.join("runner.lock");
  let held = std::fs::File::options().create(true).append(true).open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
  // As long as a lock is waited for, and as long as one round of the conditions may take.
  let limit = crate::limits::lock_wait().map(|wait| wait + config.checks.iter().map(|c| c.timeout).sum::<Duration>());
  crate::limits::lock_within(
    &held,
    "running the conditions (a runner behind writes)",
    limit,
    "NV_LOCK_TIMEOUT and the conditions' timeouts set how long to wait",
  )?;
  let run = run(root, config, author)?;
  drop(held);
  if run.moved || recorded_since(root, &run.state)? {
    start_behind(root);
  }
  Ok(run)
}

/// Run the conditions on what is recorded until a run finds the files as it began, drafting a
/// message where they all pass. One runner to a workspace: a second returns at once, and the
/// one running takes in what was written meanwhile on its next round.
pub fn run_until_still(root: &Path, config: &Config, author: &str) -> Result<Option<Run>> {
  let Some(mut held) = runner_lock(root)? else { return Ok(None) };
  let mut last: Option<Run> = None;
  const ROUNDS: usize = 20;
  loop {
    for _ in 0..ROUNDS {
      let run = run(root, config, author)?;
      let moved = run.moved;
      // What the run found is under the conditions it ran, not those this runner began with.
      let config = &run.config;
      if run.passed()
        && let Some(hook) = &config.message
        && draft(root, &run.state).is_none()
      {
        let _ = write_draft(root, hook, &run.state);
      }
      if run.passed() && config.commit_each {
        match commit_checkpoint(root, config, &run.state, author) {
          Ok(Some(id)) => println!("{} passed every condition, and is committed as {}", hex(&run.state), hex(&id)),
          Ok(None) => {}
          Err(why) => eprintln!("nv: {} passed every condition, and was not committed: {why}", hex(&run.state)),
        }
      }
      last = Some(run);
      if !moved {
        break;
      }
    }
    crate::limits::pause_at("runner-letting-go");
    drop(held);
    // A write recorded after the last round looked, and before the lock was let go, found this
    // runner still there and started none: it is this runner's to take in, or it waits for the
    // next write. Another runner that has the lock now takes it in itself. Not after rounds that
    // each found the files changed under them: that is where the cap stops a runner (conditions
    // that write files themselves would otherwise run without end), and the next write recorded
    // starts them again, as the line below says.
    let Some(run) = last.as_ref().filter(|run| !run.moved) else { break };
    if !recorded_since(root, &run.state)? {
      break;
    }
    match runner_lock(root)? {
      Some(again) => held = again,
      None => break,
    }
  }
  // Behind a write this goes to `runner.log`, where `nv pending --wait` sends one to read why
  // nothing was found.
  if last.as_ref().is_some_and(|run| run.moved) {
    println!(
      "nv: the files changed under each of {ROUNDS} runs of the conditions: what is recorded has no verdict, and the next write recorded starts them again"
    );
  }
  Ok(last)
}

/// Whether what is recorded now is other files than `state`: a commit of the same files is not.
fn recorded_since(root: &Path, state: &Id) -> Result<bool> {
  let ws = Workspace::open(root)?;
  let Some(head) = ws.head.filter(|head| head != state) else { return Ok(false) };
  let mut store = Store::open(&ws.store)?;
  Ok(root_of(&mut store, &head)? != root_of(&mut store, state)?)
}

/// Wait until nothing more is coming: the watcher has recorded every write made before this
/// call, no run of the conditions is under way, and what is recorded has its verdict where the
/// conditions run behind writes (`auto`): committed, or known not to have passed. A commit no
/// run has reached, as a sync or a push leaves one, is run on. Says which, in a line. Gives up
/// at `limits::command()`.
/// How long what is recorded stands still before a wait calls it settled: twice what a watcher
/// lets a burst run before it records what there is of it.
const STILL: Duration = Duration::from_millis(500);

pub fn wait_settled(root: &Path) -> Result<String> {
  let started = Instant::now();
  // Given up a little before the command's own limit stops it, so that the wait can say why.
  let limit = crate::limits::command().map(|limit| limit.saturating_sub((limit / 10).min(Duration::from_secs(5))));
  let config = load(root)?;
  let runs = config.as_ref().is_some_and(|c| c.auto && !c.checks.is_empty());
  let each = config.as_ref().is_some_and(|c| c.commit_each);
  // When a runner this command started was seen to have finished without reaching the state.
  let mut started_runner: Option<Instant> = None;
  // The head last seen, and since when it has stood there: a head that moves is writes still
  // coming, and nothing is settled while they come.
  let mut last_head: Option<Option<Id>> = None;
  let mut still_since = Instant::now();
  // What kept the wait from settling, for the message when it gives up.
  let mut kept = "the conditions had not finished on what is recorded";
  // The head under which what is on disk was last found to be what is recorded, unwatched.
  let mut disk_looked_at: Option<Option<Id>> = None;
  loop {
    let left = limit.map_or(Duration::from_secs(2), |limit| limit.saturating_sub(started.elapsed()).min(Duration::from_secs(2)));
    let caught = crate::watch::caught_up(root, left);
    if caught == crate::watch::Caught::Down {
      // Asking again would only start it again, and fail again, until the limit (a review of
      // mizchi/newvcs#44).
      return Err(format!(
        "nv: the watcher this workspace is meant to have is not running and could not be started (see {}); nothing is settled without it. `nv watch . --stop` no longer expects one.",
        root.join(".nv").join("watch.log").display()
      ));
    }
    if caught == crate::watch::Caught::Behind {
      kept = "writes kept coming, and the watcher never said it had caught up with them";
      if limit.is_some_and(|limit| started.elapsed() >= limit) {
        return Err(gave_up(started, kept));
      }
      // Paced as every other round: the watcher can answer at once that it is behind, as where
      // the question cannot be written, and the loop then took a whole core (a review of
      // mizchi/newvcs#44).
      std::thread::sleep(Duration::from_millis(50));
      continue;
    }
    // Nobody reports what is written here: what is on disk is looked at once it is settled.
    let unwatched = caught == crate::watch::Caught::Unwatched;
    let idle = runner_lock(root)?;
    let (head, base, tree) = {
      // Held for the look only: snapshots `nv git` set aside are taken up again first.
      let _held = workspace::lock(root)?;
      let mut ws = Workspace::open(root)?;
      let mut store = Store::open(&ws.store)?;
      workspace::unfold(&mut store, &mut ws)?;
      let tree = match ws.head {
        Some(head) => root_of(&mut store, &head)?,
        None => None,
      };
      (ws.head, ws.base, tree)
    };
    if last_head != Some(head) {
      if last_head.is_some() {
        // Recorded again since: a runner started for what was is no word on what is.
        kept = "writes kept coming: what is recorded changed while the conditions ran";
        started_runner = None;
        still_since = Instant::now();
      } else {
        // First seen: still since the workspace last said where it stands, as far as its file says.
        let ago = std::fs::metadata(root.join(".nv").join("workspace"))
          .and_then(|m| m.modified())
          .ok()
          .and_then(|at| at.elapsed().ok())
          .unwrap_or_default();
        still_since = Instant::now().checked_sub(ago).unwrap_or_else(Instant::now);
      }
      last_head = Some(head);
    }
    // Settled only once what is recorded has stood still a while: a watcher may say it caught up
    // between two writes of a writer that has not stopped (macOS, where events come in batches),
    // and one that has not stopped records again within `watch::AT_MOST`.
    if idle.is_some() && still_since.elapsed() >= STILL {
      // What is on disk is what the wait answers for: with no watcher to have recorded it, an edit
      // may be there that is neither recorded nor committed (twenty-ninth round: "what is recorded
      // is committed" was said of a workspace with such an edit).
      if unwatched && disk_looked_at != Some(head) {
        disk_looked_at = Some(head);
        let found = {
          let _held = workspace::lock(root)?;
          workspace::status(&Workspace::open(root)?, Look::Everywhere)?.0
        };
        if !found.is_empty() {
          let mut listed: Vec<String> = found
            .iter()
            .take(5)
            .map(|(path, now, was)| {
              let letter = match (now, was) {
                (None, _) => 'D',
                (Some(_), None) => 'A',
                _ => 'M',
              };
              format!("{letter} {}", String::from_utf8_lossy(path))
            })
            .collect();
          if found.len() > 5 {
            listed.push(format!("and {} more", found.len() - 5));
          }
          return Ok(format!(
            "settled: what is on disk is not recorded, nor committed ({}). Nothing watches this workspace: `nv snapshot <dir>` records it{}, or `nv commit <dir> <message>` commits it",
            listed.join(", "),
            if runs { " and the conditions are run on it" } else { "" }
          ));
        }
      }
      let committed = head == base;
      // What a run found on these files, by the state or by its tree.
      let said = head
        .and_then(|h| std::fs::read_to_string(runs_dir(root).join(hex(&h))).ok())
        .or_else(|| tree.and_then(|t| std::fs::read_to_string(runs_dir(root).join(format!("tree-{}", hex(&t)))).ok()));
      let failed = said.as_ref().map(|said| -> Vec<String> {
        said.lines().filter(|l| !l.ends_with(" Passed")).filter_map(|l| l.split(' ').next()).map(str::to_string).collect()
      });
      let passed = said.as_ref().map(|said| -> Vec<&str> { said.lines().filter_map(|l| l.strip_suffix(" Passed")).collect() });
      match (committed, failed, &passed) {
        (true, _, _) if !runs => return Ok("settled: what is recorded is committed".to_string()),
        (true, Some(failed), _) if failed.is_empty() => {
          let passed = passed.clone().unwrap_or_default().join(", ");
          return Ok(format!("settled: what is recorded is committed, and passed {passed}"));
        }
        (true, Some(failed), _) => {
          return Ok(format!("settled: what is recorded is committed, and did not pass ({} did not)", failed.join(", ")));
        }
        (false, Some(failed), _) if failed.is_empty() && each => {
          return Ok(
            "settled: the conditions passed on what is recorded, and it was not committed: `nv checkpoint <dir>` says why".to_string(),
          );
        }
        (false, Some(failed), _) if failed.is_empty() => {
          return Ok("settled: the conditions passed on what is recorded, which is not committed ([commit] each is off)".to_string());
        }
        (false, Some(failed), _) => {
          return Ok(format!(
            "settled: what is recorded since the last commit did not pass ({} did not); it stays uncommitted",
            failed.join(", ")
          ));
        }
        (false, None, _) if !runs => {
          return Ok(
            "settled: changes are recorded that are not committed, and the conditions are not run on their own here (`auto`)".to_string(),
          );
        }
        // No run has reached what is recorded: one is about to start, or none was started.
        (_, None, _) => {
          drop(idle);
          match started_runner {
            None if still_since.elapsed() > Duration::from_secs(1) => {
              start_behind(root);
              started_runner = Some(Instant::now());
            }
            // Started on this state, and done, and it did not reach it: it will not.
            Some(at) if at.elapsed() > Duration::from_secs(2) => {
              let what = if committed { "committed" } else { "not committed" };
              return Ok(format!(
                "settled: what is recorded is {what}, and the conditions could not be run on it (.nv/checks/runner.log says why)"
              ));
            }
            _ => {}
          }
        }
      }
    }
    if limit.is_some_and(|limit| started.elapsed() >= limit) {
      return Err(gave_up(started, kept));
    }
    std::thread::sleep(Duration::from_millis(50));
  }
}

fn gave_up(started: Instant, kept: &str) -> String {
  format!("waited {} s for what is recorded to settle, and gave up: {kept} (NV_TIMEOUT sets how long)", started.elapsed().as_secs())
}

/// Start a runner behind this command, if the workspace asks for one and none is running.
pub fn start_behind(root: &Path) {
  use std::os::unix::process::CommandExt;
  if !load(root).ok().flatten().is_some_and(|config| config.auto && !config.checks.is_empty()) {
    return;
  }
  // A runner alive already will see this write on its next round.
  if !matches!(runner_lock(root), Ok(Some(_))) {
    return;
  }
  let Ok(exe) = std::env::current_exe() else { return };
  let dir = runs_dir(root);
  let Ok(log) = std::fs::File::options().create(true).append(true).open(dir.join("runner.log")) else { return };
  let mut command = std::process::Command::new(exe);
  command.arg("checkpoint").arg(root).arg("--until-still").stdin(std::process::Stdio::null());
  if let Ok(out) = log.try_clone() {
    command.stdout(out).stderr(log);
  }
  // A session of its own: whoever started it may be gone long before the conditions are.
  // SAFETY: `setsid` is safe to call between fork and exec.
  unsafe { command.pre_exec(|| if libc::setsid() == -1 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
  // Waited for by a thread of this process, so that a runner done is gone: a watcher, which
  // starts runners for as long as it runs, would otherwise keep every one of them as a zombie.
  // A command that ends first leaves the runner to be reaped as any orphan is.
  if let Ok(mut child) = command.spawn() {
    std::thread::spawn(move || child.wait());
  }
}

/// Not a command for a person: the guard a condition runs under, the leader of its process group.
/// It runs the condition with `sh -c` and ends as it ended; and should the runner that started it
/// be gone (killed outright, so that it could stop nothing), it stops the whole group, itself
/// included. `args` is the runner's process id and the condition.
pub fn condition_step(args: &[String]) -> i32 {
  let [runner, script] = args else {
    eprintln!("nv: condition-step takes a process id and a condition");
    return 2;
  };
  let Ok(runner) = runner.parse::<i32>() else {
    eprintln!("nv: condition-step: `{runner}` is not a process id");
    return 2;
  };
  // SAFETY: getppid(2) and kill(2) of this process's own group, which this process leads.
  let orphaned = || unsafe { libc::getppid() } != runner;
  let stop_all = || -> ! {
    crate::limits::stop_all_started();
    unsafe { libc::kill(0, libc::SIGKILL) };
    std::process::exit(137)
  };
  if orphaned() {
    stop_all();
  }
  // What the condition starts in a session of its own comes back to this process, to be stopped
  // with the rest should the runner be gone.
  crate::limits::adopt_orphans();
  let mut child = match std::process::Command::new("sh").arg("-c").arg(script).spawn() {
    Ok(child) => child,
    Err(e) => {
      eprintln!("nv: cannot start the condition: {e}");
      return 127;
    }
  };
  loop {
    match child.try_wait() {
      Ok(Some(status)) => {
        use std::os::unix::process::ExitStatusExt;
        return status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
      }
      Ok(None) => {}
      Err(_) => return 1,
    }
    if orphaned() {
      stop_all();
    }
    std::thread::sleep(std::time::Duration::from_millis(50));
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn check(name: &str, after: &[&str]) -> Check {
    Check { name: name.into(), run: "true".into(), after: after.iter().map(|s| s.to_string()).collect(), timeout: Duration::from_secs(1) }
  }

  /// A reviewer's finding (fourteenth round): a misspelt key was read as no key at all, so that
  /// `afetr` ran a condition before the one it was to wait for and `[commit] eahc` committed
  /// nothing; an empty `run` passed; `auto = "yes"` was taken as false.
  #[test]
  fn what_nv_toml_says_wrongly_is_named() {
    for (text, says) in [
      ("[checks.unit]\nrun = \"true\"\nafetr = [\"lint\"]\n", "afetr"),
      ("[checks.unit]\nrun = \"true\"\ntimout = 5\n", "timout"),
      ("[checks.unit]\nrun = \"true\"\n[commit]\neahc = true\n", "eahc"),
      ("[checks.unit]\nrun = \"true\"\n[commits]\neach = true\n", "commits"),
      ("[checks.unit]\nrun = \"true\"\n[message]\nrun = \"x\"\ntimeuot = 3\n", "timeuot"),
      ("[checks.unit]\nrun = \"\"\n", "unit"),
      ("[checks.unit]\nrun = \"  \"\n", "unit"),
      ("auto = \"yes\"\n[checks.unit]\nrun = \"true\"\n", "auto"),
      ("[checks.unit]\nrun = \"true\"\ntimeout = 1.5\n", "whole"),
      ("[checks.unit]\nrun = \"true\"\ntimeout = 0\n", "more than 0"),
      ("checks = 3\n", "checks"),
      ("commit = true\n", "commit"),
      ("[checks]\nunit = \"true\"\n", "unit"),
    ] {
      let why = parse(text).expect_err(text);
      assert!(why.contains(says), "{text:?} gave {why:?}");
    }
    let fine = parse("auto = true\n[checks.unit]\nrun = \"true\"\ntimeout = 5\nafter = []\n[message]\nrun = \"m\"\ntimeout = 3\n[body]\nrun = \"b\"\n[commit]\neach = false\n").unwrap();
    assert!(fine.auto && !fine.commit_each && fine.checks[0].timeout == Duration::from_secs(5));
  }

  /// A review's finding: a walk back that used up its steps before it came to the state the run
  /// began on judged the files by the two ends only, though a state on the way held others; and
  /// one that never came back took matching ends for files that stayed still.
  #[test]
  fn a_walk_back_that_runs_out_is_no_proof_the_files_stayed() {
    use crate::store::Kind;
    let dir = crate::test_dir("nv-checks-left");
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = Store::create(&dir).unwrap();
    let (a, b) = (store.put(Kind::Blob, b"a", None).unwrap(), store.put(Kind::Blob, b"b", None).unwrap());
    let rest = b"author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\nm\n".to_vec();
    let put = |store: &mut Store, parent: Option<Id>, root: Id, n: u32| {
      let mut rest = rest.clone();
      rest.extend_from_slice(n.to_string().as_bytes());
      let id = Commit { parents: parent.into_iter().collect(), rest, changes: vec![] }.store(store).unwrap();
      store.set_root(id, Some(root)).unwrap();
      id
    };
    let state = put(&mut store, None, a, 0);
    // A state that held other files, then 255 that held the same as the first: the run's state is
    // 256 first parents back.
    let mut at = put(&mut store, Some(state), b, 1);
    for n in 2..=256 {
      at = put(&mut store, Some(at), a, n);
    }
    assert!(left(&mut store, &state, &at).unwrap(), "a state on the way held other files");
    // Further back than a run's states go, with every root the same: not known, so not still.
    for n in 257..600 {
      at = put(&mut store, Some(at), a, n);
    }
    let far = put(&mut store, None, a, 1000);
    let mut near = far;
    for n in 1001..1300 {
      near = put(&mut store, Some(near), a, n);
    }
    assert!(left(&mut store, &far, &near).unwrap(), "a walk that ran out proves nothing");
    // Close: every state between held the same files.
    let close = put(&mut store, Some(state), a, 2000);
    let closer = put(&mut store, Some(close), a, 2001);
    assert!(!left(&mut store, &state, &closer).unwrap());
    drop(store);
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn conditions_run_after_those_they_wait_for() {
    let order = in_order(vec![check("e2e", &["unit", "lint"]), check("unit", &[]), check("lint", &[])]).unwrap();
    assert_eq!(order.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["unit", "lint", "e2e"]);
    assert!(in_order(vec![check("a", &["b"]), check("b", &["a"])]).unwrap_err().contains("circle"));
    assert!(in_order(vec![check("a", &["nope"])]).unwrap_err().contains("nope"));
  }
}
