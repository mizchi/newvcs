//! A team's commands (mizchi/newvcs#98): workers push to one ref, a supervisor pins a commit of it
//! as a candidate for another ref that only promotion moves, a checker runs the checks of an
//! approved policy on that very commit in a clean checkout, and the supervisor promotes it. The
//! server decides; these commands ask it, and the checker's is the one that does work here.

use crate::checks::{self, Outcome};
use crate::remote::{self, repository};
use crate::store::{Kind, Store};
use crate::{Result, hex};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The id of a check policy: the id of the content of the file the checks are read from, as the
/// store names a file. A checker takes the policy from the target's tip the candidate expects,
/// and holds its id to the one the candidate was pinned with.
pub fn policy_of(bytes: &[u8]) -> String {
  hex(&crate::store::object_id(Kind::Blob, bytes))
}

fn answered(what: &str, status: u16, answer: &[u8]) -> Result<serde_json::Value> {
  let said: serde_json::Value = serde_json::from_slice(answer).unwrap_or(serde_json::Value::Null);
  if status == 200 {
    return Ok(said);
  }
  let why =
    said["error"].as_str().map(str::to_string).unwrap_or_else(|| String::from_utf8_lossy(&answer[..answer.len().min(200)]).into_owned());
  Err(format!("{what} ({status}): {why}"))
}

fn id64(id: &str, what: &str) -> Result<()> {
  if id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
    return Ok(());
  }
  Err(format!("{what} is an id of 64 lowercase hex digits, not `{id}`"))
}

fn number(n: &str) -> Result<u64> {
  n.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| format!("a candidate is named by its number, not `{n}`"))
}

/// Put a ref under the rule that only promotion moves it (`promoted`), or that it holds issues and
/// pull requests (`comm`, on a ref with no commit yet), or take the rule away (`none`).
pub fn rule(url: &str, name: &str, rule: &str) -> Result<()> {
  let at = repository(url)?;
  let (status, answer) = match rule {
    "promoted" | "comm" => remote::send(("POST", &format!("{at}/rule/{name}?rule={rule}")), Some(b""))?,
    "none" => remote::send(("DELETE", &format!("{at}/rule/{name}")), None)?,
    _ => return Err(format!("a ref is under the rule `promoted`, or `none`, not `{rule}`")),
  };
  if status == 204 {
    return Ok(());
  }
  answered("the server set no rule", status, &answer).map(|_| ())
}

/// Approve a policy by its id, or take the approval back: every candidate pinned under it is
/// stale from then on.
pub fn approve(url: &str, policy: &str, approved: bool) -> Result<()> {
  let at = repository(url)?;
  id64(policy, "a policy")?;
  let (status, answer) = if approved {
    remote::send(("POST", &format!("{at}/policy/{policy}")), Some(b""))?
  } else {
    remote::send(("DELETE", &format!("{at}/policy/{policy}")), None)?
  };
  if status == 204 {
    return Ok(());
  }
  answered(if approved { "the server approved nothing" } else { "the server took nothing back" }, status, &answer).map(|_| ())
}

/// Where a ref of the server stands: its tip's id, or `None` where it does not exist.
fn tip(at: &str, name: &str) -> Result<Option<String>> {
  let (status, answer) = remote::send(("GET", &format!("{at}/refs/{name}")), None)?;
  if status == 404 {
    return Ok(None);
  }
  let head = answered(&format!("the server did not say where `{name}` is"), status, &answer)?;
  Ok(head["tip"].as_str().map(str::to_string))
}

/// Pin a commit of `from` (its tip, unless one is named) as a candidate for `target`, which is
/// expected to stay where it is now until the candidate is promoted, to pass the checks of
/// `policy`. The answer is the candidate's number. A later push to `from` is not this candidate.
/// Pinned for a pull request of `comm`, it merges that pull request as it is promoted.
pub fn pin(url: &str, target: &str, from: &str, policy: &str, commit: Option<&str>, pr: Option<u64>) -> Result<(u64, String, String)> {
  let at = repository(url)?;
  id64(policy, "a policy")?;
  let expect = tip(&at, target)?.ok_or_else(|| format!("`{target}` is not a ref of {at}: a candidate is pinned for a ref that exists"))?;
  let commit = match commit {
    Some(commit) => {
      id64(commit, "a commit")?;
      commit.to_string()
    }
    None => tip(&at, from)?.ok_or_else(|| format!("`{from}` is not a ref of {at}"))?,
  };
  let mut query = format!("{at}/pin/{target}?from={from}&commit={commit}&expect={expect}&policy={policy}");
  if let Some(pr) = pr {
    query.push_str(&format!("&pr={pr}"));
  }
  let (status, answer) = remote::send(("POST", &query), Some(b""))?;
  let pinned = answered("the server pinned nothing", status, &answer)?;
  let n = pinned["candidate"].as_u64().ok_or("the server's answer has no candidate in it")?;
  Ok((n, commit, expect))
}

/// A candidate as the server has it.
pub struct Candidate {
  pub target: String,
  pub source: String,
  pub commit: String,
  pub expect: String,
  pub policy: String,
}

pub fn candidate(url: &str, n: &str) -> Result<(Candidate, serde_json::Value)> {
  let at = repository(url)?;
  let n = number(n)?;
  let (status, answer) = remote::send(("GET", &format!("{at}/candidate/{n}")), None)?;
  let c = answered(&format!("the server did not say what candidate {n} is"), status, &answer)?;
  let field = |name: &str| c[name].as_str().map(str::to_string).ok_or_else(|| format!("the server's candidate has no `{name}`"));
  let found = Candidate {
    target: field("ref")?,
    source: field("source")?,
    commit: field("commit")?,
    expect: field("expect")?,
    policy: field("policy")?,
  };
  for id in [&found.commit, &found.expect, &found.policy] {
    id64(id, "what the server said of the candidate")?;
  }
  Ok((found, c))
}

/// A directory of this process's own, removed when it is dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
  fn drop(&mut self) {
    let _ = std::fs::remove_dir_all(&self.0);
  }
}

/// The directories of checks whose process is gone (killed before it could remove its own):
/// each is named `nv-check-<candidate>-<pid>-<millis>` (fiftieth round: they stayed for good).
fn clear_dead_checks() {
  let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
  for entry in entries.flatten() {
    let name = entry.file_name();
    let Some(rest) = name.to_str().and_then(|name| name.strip_prefix("nv-check-")) else { continue };
    let parts: Vec<&str> = rest.split('-').collect();
    let Some(pid) = (parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())))
      .then(|| parts[1].parse::<i32>().ok())
      .flatten()
      .filter(|pid| *pid > 0)
    else {
      continue;
    };
    let gone = unsafe { libc::kill(pid, 0) } == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
    if gone && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
      let _ = std::fs::remove_dir_all(entry.path());
    }
  }
}

/// What a checker found of a candidate.
pub struct Checked {
  pub attempt: String,
  pub results: Vec<(String, Outcome, Duration)>,
  pub passed: bool,
}

/// Check a candidate: clone the ref it came from into a directory of its own, take the policy
/// from the target's tip the candidate expects (never from the candidate), hold the policy's id
/// to the one it was pinned with, check out the candidate's exact commit, run the policy's
/// conditions there, and record how they went. A run that does not finish, a policy that is not
/// the one pinned, a commit that is not there: nothing is recorded.
pub fn check(url: &str, n: &str) -> Result<Checked> {
  let (c, _) = candidate(url, n)?;
  let at = repository(url)?;
  checker_and_no_more(&at)?;
  hidden_from_what_runs();
  let exe = std::env::current_exe().map_err(|e| e.to_string())?;
  let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
  let attempt = format!("{}-{}-{}", n, std::process::id(), started.as_millis());
  clear_dead_checks();
  let scratch = Scratch(std::env::temp_dir().join(format!("nv-check-{attempt}")));
  std::fs::create_dir_all(&scratch.0).map_err(|e| format!("cannot create {}: {e}", scratch.0.display()))?;
  // Nobody but this user lists it or reads what it holds: the clone of the repository, with its
  // whole history, and the logs (fifty-fourth round: any local user read both while a check ran).
  // The check's own user passes through it to its tree and home, which are its alone.
  std::fs::set_permissions(&scratch.0, std::os::unix::fs::PermissionsExt::from_mode(0o711))
    .map_err(|e| format!("cannot keep {} to the check: {e}", scratch.0.display()))?;
  for kept in ["source", "logs"] {
    std::fs::DirBuilder::new()
      .mode(0o700)
      .create(scratch.0.join(kept))
      .map_err(|e| format!("cannot create {}: {e}", scratch.0.join(kept).display()))?;
  }
  check_in(&scratch.0, &exe, &at, &c, &attempt, n)
}

/// What runs in a check is the candidate's code, as this user: a key that may do more than record
/// a check is not held while it runs (fifty-first round: an admin's or a supervisor's key, given
/// to `nv team check`, was there for the candidate to find before anything asked what it was).
/// Asked of the server with requests that are refused before they do anything: a check of no
/// candidate, which only a key that may record checks gets past the key, and a promotion of none.
fn checker_and_no_more(at: &str) -> Result<()> {
  // A key refused is said by `send` as an error of its own.
  let refused = |asked: Result<(u16, Vec<u8>)>| -> Result<Option<String>> {
    match asked {
      Ok((401 | 403, answer)) => Ok(Some(String::from_utf8_lossy(&answer).into_owned())),
      Ok(_) => Ok(None),
      Err(why) if why.starts_with("the server refused the key") || why.contains("takes requests only with a key") => Ok(Some(why)),
      Err(why) => Err(why),
    }
  };
  if let Some(why) = refused(remote::send(("POST", &format!("{at}/check/0")), Some(b"")))? {
    return Err(format!("{why}\nThis key may not record a check here, and nothing was run."));
  }
  if refused(remote::send(("POST", &format!("{at}/promote/0")), Some(b"")))?.is_none() {
    return Err(format!(
      "this key may pin and promote in {at} too (a supervisor's, or the server's own): a check runs the candidate's code, which can find a key this process holds, so it is made with a checker's key, which may record checks and nothing more. Nothing was run."
    ));
  }
  Ok(())
}

/// Keep this process's memory and environment from the candidate's code, which runs as the same
/// user: on Linux a process that is not dumpable has its `/proc` files owned by root, and is not
/// traced by its own user (fifty-first round: a test read `NV_TOKEN` from the check's
/// `/proc/<pid>/environ`). What runs is a new program, and dumpable again; the processes that
/// started this one are not covered (`docs/server.md`).
fn hidden_from_what_runs() {
  // SAFETY: a flag on this process, with no pointer passed.
  #[cfg(target_os = "linux")]
  unsafe {
    libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
  }
}

fn check_in(dir: &Path, exe: &Path, at: &str, c: &Candidate, attempt: &str, n: &str) -> Result<Checked> {
  // What the commands it runs say goes to a log, and is shown only where one fails.
  let nv = |args: &[&std::ffi::OsStr], what: &str| -> Result<()> {
    let log_path = dir.join("steps.log");
    let log = std::fs::File::options()
      .create(true)
      .append(true)
      .mode(0o600)
      .open(&log_path)
      .map_err(|e| format!("cannot open {}: {e}", log_path.display()))?;
    let mut command = std::process::Command::new(exe);
    command.args(args).current_dir(dir).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(log);
    match crate::limits::run(&mut command, None, what)? {
      status if status.success() => Ok(()),
      status => {
        let said = std::fs::read_to_string(&log_path).unwrap_or_default();
        Err(format!("{what} failed ({status}): nothing was recorded\n{}", said.trim_end()))
      }
    }
  };
  let clone = dir.join("source").join("clone");
  nv(&["clone".as_ref(), at.as_ref(), c.source.as_ref(), clone.as_os_str()], &format!("a clone of `{}`", c.source))?;
  let mut store = Store::open(&clone.join(".nv").join("store"))?;
  let unhexed = |id: &str| -> Result<crate::Id> {
    crate::unhex(id).and_then(|b| <[u8; 32]>::try_from(b).ok()).ok_or_else(|| format!("`{id}` is not an id"))
  };
  let (commit, expect) = (unhexed(&c.commit)?, unhexed(&c.expect)?);
  for (id, what) in [(&commit, "the candidate's commit"), (&expect, "the tip it expects")] {
    if !matches!(store.kind_of(id)?, Some(Kind::Commit)) {
      return Err(format!("{what}, {}, is not on `{}`: nothing was recorded", &hex(id)[..12], c.source));
    }
  }
  // The checks are the policy's, read from where the target stands for this candidate: what the
  // candidate says its checks are is part of what is checked, not what checks it.
  let root = crate::commit::root_of(&mut store, &expect)?.ok_or("the tip the candidate expects has no tree")?;
  let entry = crate::manifest::lookup(&mut store, root, checks::FILE.as_bytes())?
    .ok_or_else(|| format!("`{}` at {} has no {}: there are no checks to run", c.target, &c.expect[..12], checks::FILE))?;
  let text = store.get(&entry.id)?.ok_or_else(|| format!("{} at the expected tip is not in the clone's store", checks::FILE))?;
  let policy = policy_of(&text);
  if policy != c.policy {
    return Err(format!(
      "the policy at the tip the candidate expects is {}, which is not the one it was pinned with ({}): nothing was recorded",
      &policy[..12],
      &c.policy[..12]
    ));
  }
  let config = checks::parse(std::str::from_utf8(&text).map_err(|_| format!("{} at the expected tip is not UTF-8", checks::FILE))?)?;
  let tree = dir.join("tree");
  nv(
    &["checkout".as_ref(), clone.join(".nv").join("store").as_os_str(), c.commit.as_ref(), tree.as_os_str()],
    "a checkout of the candidate",
  )?;
  let results = checks::run_in(&tree, &dir.join("logs"), &c.commit, &config)?;
  let passed = results.iter().all(|(_, outcome, _)| *outcome == Outcome::Passed);
  let outcome = if passed { "pass" } else { "fail" };
  let query = format!("{at}/check/{}?attempt={attempt}&policy={}&outcome={outcome}", number(n)?, c.policy);
  let (status, answer) = remote::send(("POST", &query), Some(b""))?;
  answered("the server recorded no check", status, &answer)?;
  Ok(Checked { attempt: attempt.to_string(), results, passed })
}

/// Promote a candidate: the server's receipt.
pub fn promote(url: &str, n: &str) -> Result<serde_json::Value> {
  let at = repository(url)?;
  let n = number(n)?;
  let (status, answer) = remote::send(("POST", &format!("{at}/promote/{n}")), Some(b""))?;
  answered(&format!("candidate {n} was not promoted"), status, &answer)
}

/// Say what is to be repaired, to the key with a label, as an event.
pub fn say(url: &str, to: &str, about: Option<&str>, text: &str) -> Result<u64> {
  let at = repository(url)?;
  let query = match about {
    Some(n) => format!("{at}/say/{to}?candidate={}", number(n)?),
    None => format!("{at}/say/{to}"),
  };
  let (status, answer) = remote::send(("POST", &query), Some(text.as_bytes()))?;
  let said = answered("nothing was said", status, &answer)?;
  said["event"].as_u64().ok_or_else(|| "the server's answer has no event in it".to_string())
}

/// The longest a declaration may hold while its holder is idle, in minutes (the server's 86,400 s).
pub const SCOPE_MINUTES_MAX: u64 = 1440;

/// When an instant the server gave, in milliseconds since 1970, falls, in UTC.
fn when(ms: u64) -> String {
  let secs = ms / 1000;
  let (days, rest) = (secs / 86_400, secs % 86_400);
  // Days to a civil date (Howard Hinnant's algorithm).
  let z = days as i64 + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z - era * 146_097;
  let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let d = doy - (153 * mp + 2) / 5 + 1;
  let m = if mp < 10 { mp + 3 } else { mp - 9 };
  let y = yoe + era * 400 + i64::from(m <= 2);
  format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", rest / 3600, rest / 60 % 60, rest % 60)
}

/// Declare the paths this key works on in a ref, in place of what it declared there before: the
/// server refuses while another key holds one of them, and lets it go after `minutes` in which
/// this key neither pushed to the ref nor declared again. When it holds until, as things stand.
pub fn scope(url: &str, name: &str, minutes: u64, paths: &[&str]) -> Result<String> {
  let at = repository(url)?;
  if let Some(odd) = paths.iter().find(|p| p.is_empty() || p.contains('\n')) {
    return Err(format!("`{odd}` is not a path that can be declared"));
  }
  let body: String = paths.iter().map(|p| format!("{p}\n")).collect();
  let (status, answer) = remote::send(("POST", &format!("{at}/scope/{name}?ttl={}", minutes * 60)), Some(body.as_bytes()))?;
  let said = answered("nothing was declared", status, &answer)?;
  Ok(when(said["until"].as_u64().unwrap_or_default()))
}

/// Let go of what this key declared in a ref.
pub fn release(url: &str, name: &str) -> Result<()> {
  let at = repository(url)?;
  let (status, answer) = remote::send(("DELETE", &format!("{at}/scope/{name}")), None)?;
  if status == 204 {
    return Ok(());
  }
  answered("nothing was let go", status, &answer).map(|_| ())
}

/// The declarations that hold on a ref: who, which path, and until when as things stand.
pub fn scopes(url: &str, name: &str) -> Result<Vec<(String, String, String)>> {
  let at = repository(url)?;
  let (status, answer) = remote::send(("GET", &format!("{at}/scope/{name}")), None)?;
  let said = answered("the server gave no declarations", status, &answer)?;
  Ok(
    said["held"]
      .as_array()
      .into_iter()
      .flatten()
      .map(|h| {
        let s = |name: &str| h[name].as_str().unwrap_or_default().to_string();
        (s("by"), s("path"), when(h["until"].as_u64().unwrap_or_default()))
      })
      .collect(),
  )
}

/// Where a commit the server put on a newer tip came from: the id it was sent with and the id it
/// landed as, whichever is given.
pub fn provenance(url: &str, commit: &str) -> Result<serde_json::Value> {
  let at = repository(url)?;
  id64(commit, "a commit")?;
  let (status, answer) = remote::send(("GET", &format!("{at}/provenance/{commit}")), None)?;
  let found = answered(&format!("nothing is known of where {} came from", &commit[..12]), status, &answer)?;
  // The server is not taken at its word: the commit it says was sent is the one asked of, or
  // the one it landed as, and what it kept as signed is that commit.
  let s = |name: &str| found[name].as_str().unwrap_or_default().to_string();
  if s("submitted") != commit && s("landed") != commit {
    return Err(format!("the server answered of another commit than {}", &commit[..12]));
  }
  if found["signed"].as_bool() == Some(true) {
    let bytes = crate::unhex(&s("commit")).ok_or("the server's commit as submitted is not hex")?;
    if hex(&crate::store::object_id(Kind::Commit, &bytes)) != s("submitted") {
      return Err("the commit the server kept as submitted is not the one it names".into());
    }
  }
  Ok(found)
}

/// The events after a cursor, in order, and whether there are more.
pub fn events(url: &str, after: u64) -> Result<(Vec<serde_json::Value>, bool)> {
  let at = repository(url)?;
  let (status, answer) = remote::send(("GET", &format!("{at}/events/all?after={after}")), None)?;
  let page = answered("the server gave no events", status, &answer)?;
  let events = page["events"].as_array().cloned().unwrap_or_default();
  let mut last = after;
  for event in &events {
    let seq = event["seq"].as_u64().ok_or("an event without a number")?;
    if seq <= last {
      return Err(format!("the server gave event {seq} after {last}: events are given in order"));
    }
    last = seq;
  }
  Ok((events, page["more"].as_bool().unwrap_or(false)))
}

/// One line for an event, as `nv team events` prints it and `nv inbox` gives it.
pub fn line(event: &serde_json::Value) -> String {
  let s = |name: &str| event[name].as_str().unwrap_or_default().to_string();
  let short = |name: &str| s(name).chars().take(12).collect::<String>();
  let n = event["candidate"].as_u64().map(|n| n.to_string()).unwrap_or_default();
  let seq = event["seq"].as_u64().unwrap_or_default();
  let said = match s("kind").as_str() {
    "pinned" => format!("candidate {n} pinned for `{}`: {} of `{}`, expecting {}", s("ref"), short("commit"), s("source"), short("expect")),
    "checked" => format!("candidate {n} checked by {}: {}", s("checker"), s("outcome")),
    "promoted" => format!("candidate {n} promoted: `{}` is at {} (it was at {})", s("ref"), short("to"), short("from")),
    "scoped" => format!("{} declared in `{}`: {}", s("by"), s("ref"), joined(&event["paths"])),
    "released" => format!("{} let go in `{}`: {}", s("by"), s("ref"), joined(&event["paths"])),
    "lapsed" => format!("{}'s declaration in `{}` lapsed: {}", s("by"), s("ref"), joined(&event["paths"])),
    "said" => {
      let text: String = s("text").chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
      if n.is_empty() { format!("to {}: {text}", s("to")) } else { format!("to {} of candidate {n}: {text}", s("to")) }
    }
    "mirror" => {
      let stopped = &event["stopped"];
      let t =
        |name: &str| stopped[name].as_str().unwrap_or_default().chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>();
      let why = match t("kind").as_str() {
        "diverged" if stopped["found"].is_null() => "the ref there was taken away".to_string(),
        "diverged" => format!("somebody else moved the ref there, to {}", t("found").chars().take(12).collect::<String>()),
        "too large" => {
          format!("commit {} alone is past a push's limit of {}", t("commit").chars().take(12).collect::<String>(), t("limit"))
        }
        "refused" => format!("Artifacts refused it: {}", t("said")),
        other => other.to_string(),
      };
      format!("the mirror of `{}` to Artifacts stopped: {why}", s("ref"))
    }
    other => other.to_string(),
  };
  format!("#{seq} {said}")
}

/// The paths of an event, one after another.
fn joined(paths: &serde_json::Value) -> String {
  let paths: Vec<String> = paths
    .as_array()
    .into_iter()
    .flatten()
    .map(|p| p.as_str().unwrap_or_default().chars().map(|c| if c.is_control() { ' ' } else { c }).collect())
    .collect();
  paths.join(", ")
}

/// Where a workspace has read the events up to.
fn cursor_file(root: &Path) -> PathBuf {
  root.join(crate::workspace::META).join("team-events")
}

/// The cursor is a number in one repository's events, for one label: noted with the repository
/// and the label, and taken for nothing in another (fiftieth round: a workspace pointed at another
/// repository skipped that one's events up to the number; fifty-first: a follow as one label passed
/// over what was said to another, and a follow as that one never had it). A line noted before it
/// named the repository, or the label, is a follow's of every label, in this repository.
fn cursor(root: &Path, at: &str, label: Option<&str>) -> u64 {
  let noted = std::fs::read_to_string(cursor_file(root)).unwrap_or_default();
  noted
    .lines()
    .filter_map(|line| {
      let mut words = line.split_whitespace();
      let seq: u64 = words.next()?.parse().ok()?;
      match (words.next(), words.next()) {
        (Some(repository), _) if repository != at => None,
        (_, Some(of)) => (Some(of) == Some(label.unwrap_or("-"))).then_some(seq),
        _ => label.is_none().then_some(seq),
      }
    })
    .next_back()
    .unwrap_or(0)
}

/// The cursors noted, with this repository's for this label at `seq`.
fn cursor_moved(root: &Path, at: &str, label: Option<&str>, seq: u64) -> Result<()> {
  let noted = std::fs::read_to_string(cursor_file(root)).unwrap_or_default();
  let of = label.unwrap_or("-");
  let mut lines: Vec<String> = noted
    .lines()
    .filter(|line| {
      let words: Vec<&str> = line.split_whitespace().collect();
      words.len() == 3 && !(words[1] == at && words[2] == of)
    })
    .map(str::to_string)
    .collect();
  lines.push(format!("{seq} {at} {of}"));
  crate::write_whole(&cursor_file(root), lines.join("\n") + "\n")
}

/// Take the events past this workspace's cursor into its inbox, in order: what is said to another
/// label is passed over. The inbox is written before the cursor moves, so that a kill between
/// the two gives an event again, with its number, never loses one. Run with the workspace held.
pub fn forward(root: &Path, url: &str, label: Option<&str>) -> Result<(usize, u64)> {
  let at = repository(url)?;
  let mut after = cursor(root, &at, label);
  let mut told = 0;
  loop {
    let (events, more) = events(url, after)?;
    let Some(last) = events.last().and_then(|e| e["seq"].as_u64()) else { break };
    for event in &events {
      let to = event["to"].as_str();
      if event["kind"] == "said" && label.is_some() && to != label {
        continue;
      }
      checks::tell(root, &line(event))?;
      told += 1;
    }
    cursor_moved(root, &at, label, last)?;
    after = last;
    if !more {
      break;
    }
  }
  Ok((told, after))
}

#[cfg(test)]
mod tests {
  use super::line;

  #[test]
  fn a_mirror_that_stopped_says_why() {
    let diverged = serde_json::json!({ "seq": 7, "kind": "mirror", "ref": "main", "stopped": { "kind": "diverged", "found": "0123456789abcdef0123456789abcdef01234567" } });
    assert_eq!(line(&diverged), "#7 the mirror of `main` to Artifacts stopped: somebody else moved the ref there, to 0123456789ab");
    let large = serde_json::json!({ "seq": 8, "kind": "mirror", "ref": "main", "stopped": { "kind": "too large", "commit": "89abcdef0123456789abcdef0123456789abcdef", "limit": "objects" } });
    assert_eq!(line(&large), "#8 the mirror of `main` to Artifacts stopped: commit 89abcdef0123 alone is past a push's limit of objects");
    let refused = serde_json::json!({ "seq": 9, "kind": "mirror", "ref": "main", "stopped": { "kind": "refused", "said": "pre-receive\nhook declined" } });
    assert_eq!(line(&refused), "#9 the mirror of `main` to Artifacts stopped: Artifacts refused it: pre-receive hook declined");
  }
}
