//! A workspace and a server (`server/`): pushing what was committed, and
//! catching up with what others pushed.
//!
//! The server holds two things. File contents, in a bucket, named by hash:
//! anyone may put one at any time. And for each ref, the line of commits it
//! went through: that is the one thing writers have to take turns at, and the
//! server decides the order.
//!
//! `push` sends the workspace's commits that the ref has not seen. If the ref
//! moved in the meantime the server puts the changes on its new tip, provided
//! nobody touched the same paths; the commit then has another parent and so
//! another id, and the workspace takes the server's. `sync` brings the
//! workspace to the ref's tip: it takes the commits (lists of changes, a few
//! hundred bytes each), derives the tree, and fetches and writes only the
//! files that changed inside the workspace's view. What others changed
//! outside the view costs this workspace nothing.
//!
//! A push is one request, and its answer is the catching up. A workspace
//! never walks the ref's history to find where it stands: it asks.

use crate::commit::{Commit, root_of};
use crate::manifest::{Change, Entry, MODE_GITLINK, diff_keeping, expand, in_view, whole_dirs};
use crate::store::{Kind, Store, object_id};
use crate::workspace::{self, Look, Workspace};
use crate::{Id, Result, hex, unhex};
use std::io::Read;

/// A file's content of this size or more, as it is sent (a zstd frame of it, where that is
/// smaller), is sent to the bucket by itself and not inside a push. A push passes through a Durable Object's worker,
/// which has 128 MB for everything; the bucket takes a stream.
pub const LARGE: usize = 1 << 20;

/// The proxy a request to `url` goes through, as the environment says it: `HTTPS_PROXY` for
/// https and `HTTP_PROXY` for http, `ALL_PROXY` for both, in lower case too. None for this
/// machine, nor for a host `NO_PROXY` names (itself or a domain it is in; `*` is every host).
fn proxy_for(url: &str, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
  let (secure, rest) = match url.strip_prefix("https://") {
    Some(rest) => (true, rest),
    None => (false, url.strip_prefix("http://")?),
  };
  let host = rest.split('/').next().unwrap_or_default();
  let host = match host.strip_prefix('[') {
    Some(v6) => v6.split(']').next().unwrap_or_default(),
    None => host.split(':').next().unwrap_or_default(),
  }
  .to_ascii_lowercase();
  if matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1") {
    return None;
  }
  let said = |name: &str| env(name).or_else(|| env(&name.to_ascii_lowercase())).filter(|value| !value.trim().is_empty());
  let spared = said("NO_PROXY").is_some_and(|list| {
    list.split(',').map(|entry| entry.trim().trim_start_matches('.').to_ascii_lowercase()).any(|entry| {
      entry == "*" || (!entry.is_empty() && (host == entry || host.strip_suffix(&entry).is_some_and(|before| before.ends_with('.'))))
    })
  });
  if spared {
    return None;
  }
  said(if secure { "HTTPS_PROXY" } else { "HTTP_PROXY" }).or_else(|| said("ALL_PROXY"))
}

/// The one way every request goes: none waits for ever on a server that went quiet, and each
/// goes through the proxy the environment names for its address, if any.
fn http_to(url: &str) -> Result<ureq::Agent> {
  static AGENTS: std::sync::Mutex<Vec<(Option<String>, ureq::Agent)>> = std::sync::Mutex::new(Vec::new());
  let proxy = proxy_for(url, &|name| std::env::var(name).ok());
  let mut agents = AGENTS.lock().unwrap_or_else(|e| e.into_inner());
  if let Some((_, agent)) = agents.iter().find(|(through, _)| *through == proxy) {
    return Ok(agent.clone());
  }
  let mut agent = ureq::AgentBuilder::new().try_proxy_from_env(false);
  if let Some(quiet) = crate::limits::http_quiet() {
    // Each request on a connection of its own: a connection kept for the next request is
    // read without the limit on how long it may stay silent.
    agent = agent
      .timeout_connect(quiet.min(std::time::Duration::from_secs(10)))
      .timeout_read(quiet)
      .timeout_write(quiet)
      .max_idle_connections(0)
      .max_idle_connections_per_host(0);
  }
  if let Some(through) = &proxy {
    // Not printed: a proxy's address may have a password in it.
    agent = agent.proxy(
      ureq::Proxy::new(through)
        .map_err(|_| "the proxy the environment names (HTTPS_PROXY, HTTP_PROXY, ALL_PROXY) is not an address of one".to_string())?,
    );
  }
  let agent = agent.build();
  agents.push((proxy, agent.clone()));
  Ok(agent)
}

fn body(response: ureq::Response) -> Result<Vec<u8>> {
  let mut bytes = Vec::new();
  let most = crate::limits::answer_bytes();
  response.into_reader().take(most + 1).read_to_end(&mut bytes).map_err(|e| format!("cannot read the server's answer: {e}"))?;
  if bytes.len() as u64 > most {
    return Err(format!("the server's answer is larger than {} MB, and was not read to its end (NV_ANSWER_MB sets the limit)", most >> 20));
  }
  Ok(bytes)
}

/// A request by `method` to `url`, and its answer: `(status, body)`. A refusal by the server is
/// an answer, not an error. All but one: a server
/// that does not know who asks, or does not let them, says so of every request alike, and what
/// to do about it is the same wherever it was asked. The request bears the key this user has
/// for its address, if there is one.
pub(crate) fn send((method, url): (&str, &str), payload: Option<&[u8]>) -> Result<(u16, Vec<u8>)> {
  let started = std::time::Instant::now();
  let done = send_untimed((method, url), payload);
  // `NV_TRACE_HTTP=1`: each request on standard error, with its path (no query, which may name
  // what is asked for at length), its answer and how long it took. For finding out where a
  // command's time goes, and how many times it went to the server.
  if std::env::var_os("NV_TRACE_HTTP").is_some_and(|v| v == "1") {
    let path = url.split('?').next().unwrap_or_default().splitn(4, '/').nth(3).unwrap_or_default();
    let said = match &done {
      Ok((status, answer)) => format!("{status}, {} bytes", answer.len()),
      Err(_) => "failed".to_string(),
    };
    eprintln!(
      "nv: http {method} /{path}: {} bytes sent, {said}, in {:.1} ms",
      payload.map_or(0, <[u8]>::len),
      started.elapsed().as_secs_f64() * 1000.0
    );
  }
  done
}

fn send_untimed((method, url): (&str, &str), payload: Option<&[u8]>) -> Result<(u16, Vec<u8>)> {
  let key = crate::keys::for_request(url)?;
  let request = http_to(url)?.request(method, url);
  let request = match &key {
    Some(key) => request.set("Authorization", &format!("Bearer {key}")),
    None => request,
  };
  let sent = match payload {
    Some(bytes) => request.send_bytes(bytes),
    // A POST with nothing in it says so by its length (RFC 9110, 8.6): with none said, a server or
    // a proxy may take it for one whose body is still to come (`tools/stops.py`: a withdrawal was
    // refused as having one).
    None if method != "GET" => request.send_bytes(&[]),
    None => request.call(),
  };
  let (status, answer) = match sent {
    Ok(response) => (response.status(), body(response)?),
    Err(ureq::Error::Status(status, response)) => (status, body(response)?),
    Err(e) => return Err(format!("cannot reach the server: {e}")),
  };
  if status == 401 || status == 403 {
    // What the server says is shown as one line without what a terminal takes for a command.
    let said = json(&answer).ok().and_then(|v| v["error"].as_str().map(crate::comm::one_line)).unwrap_or_else(|| format!("HTTP {status}"));
    // Refused by a rule of the ref, whatever the key (fiftieth round: it was said to be the key's).
    if json(&answer).is_ok_and(|v| v["rule"].is_string()) {
      return Err(format!("the server refused it: {said}"));
    }
    // The repository, as `nv key` takes it: scheme, host, owner and name.
    let repository = url.split('?').next().unwrap_or_default().split('/').take(5).collect::<Vec<_>>().join("/");
    return Err(match (status, key.is_some()) {
      (401, false) => format!(
        "{repository} takes requests only with a key, and this user has none for it. `nv key {repository}` keeps one, read from standard input; NV_TOKEN gives one to a single command."
      ),
      _ => format!("the server refused the key sent to {repository}: {said}"),
    });
  }
  Ok((status, answer))
}

/// Whether an error is `send`'s for a 401 or a 403: the server refused the request before it read
/// what came with it.
fn refused_unread(why: &str) -> bool {
  why.starts_with("the server refused it: ")
    || why.starts_with("the server refused the key sent to ")
    || why.contains(" takes requests only with a key, ")
}

/// A repository's address, as the commands about keys take it.
pub(crate) fn repository(url: &str) -> Result<String> {
  let at = crate::keys::address(url)?;
  if at.split('/').count() != 5 {
    return Err(format!("`{url}` is not a repository on a server: http(s)://host/<owner>/<repo>"));
  }
  Ok(at)
}

fn label_ok(label: &str) -> Result<()> {
  let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
  if label.is_empty() || label.len() > 64 || label == "all" || !label.bytes().all(plain) || !label.as_bytes()[0].is_ascii_alphanumeric() {
    return Err(format!(
      "`{label}` is not a label for a key: 1 to 64 letters, digits, `.`, `_` and `-`, starting with a letter or a digit, and not `all`"
    ));
  }
  Ok(())
}

/// The keys of a repository: each label, what it may do, and the hash its key is known by.
/// Asked with the server's own key.
pub fn granted(url: &str) -> Result<Vec<(String, String, String)>> {
  let at = repository(url)?;
  let (status, answer) = send(("GET", &format!("{at}/keys/all")), None)?;
  let listed = json(&answer)?;
  if status != 200 {
    return Err(format!("the server did not list the keys of {at} ({status}): {}", listed["error"].as_str().unwrap_or_default()));
  }
  let field = |row: &serde_json::Value, name: &str| row[name].as_str().unwrap_or_default().to_string();
  Ok(listed.as_array().into_iter().flatten().map(|row| (field(row, "label"), field(row, "may"), field(row, "hash"))).collect())
}

/// Make a key of a repository under a label, which may `read` or `write` or is one of a team's
/// kinds (`worker`, `checker`, `supervisor`): the key, which the
/// server says this once and keeps only the hash of. Or, with `same_as`, give the key that has
/// this label in another repository the same label here: nothing new to hand to anyone. And how
/// many tokens of the key the label had before Artifacts did not confirm it revoked.
pub fn grant(url: &str, label: &str, may: &str, same_as: Option<&str>) -> Result<(Option<String>, u64)> {
  let at = repository(url)?;
  label_ok(label)?;
  if !["read", "write", "commenter", "worker", "checker", "supervisor"].contains(&may) {
    return Err(format!("a key may `read` or `write`, or be a `commenter`, a `worker`, a `checker` or a `supervisor`, not `{may}`"));
  }
  let hash = match same_as {
    Some(other) => {
      let other = repository(other)?;
      let known = granted(&other)?.into_iter().find(|(known, _, _)| known == label);
      Some(known.ok_or_else(|| format!("{other} has no key labelled `{label}`"))?.2)
    }
    None => None,
  };
  let query = hash.map(|hash| format!("&hash={hash}")).unwrap_or_default();
  let (status, answer) = send(("POST", &format!("{at}/keys/{label}?may={may}{query}")), Some(b""))?;
  let made = json(&answer)?;
  if status != 200 {
    return Err(format!("the server made no key ({status}): {}", made["error"].as_str().unwrap_or_default()));
  }
  let unconfirmed = unconfirmed(&answer);
  match same_as {
    Some(_) => Ok((None, unconfirmed)),
    None => Ok((Some(made["key"].as_str().ok_or("the server's answer has no key in it")?.to_string()), unconfirmed)),
  }
}

/// Take a key back: whoever has it is refused from here on. How many of its tokens for Git's
/// readers Artifacts did not confirm it revoked: the server tries again on its alarm.
pub fn revoke(url: &str, label: &str) -> Result<u64> {
  let at = repository(url)?;
  label_ok(label)?;
  let (status, answer) = send(("DELETE", &format!("{at}/keys/{label}")), None)?;
  taken_back(status, &answer).map_err(|e| if status == 404 { format!("{at} has no key labelled `{label}`") } else { e })
}

/// The answer to taking a key back: a 204, or a 200 that says how many of its tokens are not yet
/// known to be revoked (`docs/artifacts.md`).
fn taken_back(status: u16, answer: &[u8]) -> Result<u64> {
  match status {
    204 => Ok(0),
    200 => Ok(unconfirmed(answer)),
    _ => Err(format!("the server did not take the key back ({status}): {}", String::from_utf8_lossy(&answer[..answer.len().min(200)]))),
  }
}

/// How many tokens for Git's readers an answer says Artifacts did not confirm revoked.
fn unconfirmed(answer: &[u8]) -> u64 {
  serde_json::from_slice::<serde_json::Value>(answer).ok().and_then(|said| said["tokens"]["unconfirmed"].as_u64()).unwrap_or(0)
}

/// A push whose answer was no answer.
fn unheard_push_said(status: u16, answer: &[u8]) -> String {
  let said = String::from_utf8_lossy(&answer[..answer.len().min(200)]).trim().to_string();
  format!(
    "the server gave no answer to the push ({status}{}): it may have landed or not. Nothing here was changed; `nv push <dir>` again asks which, and sends nothing twice",
    if said.is_empty() { String::new() } else { format!(": {said}") }
  )
}

/// A server that did not answer a question: which, the status, and what it said, and that
/// nothing was touched.
fn not_answered(what: &str, status: u16, answer: &[u8]) -> String {
  let said = String::from_utf8_lossy(&answer[..answer.len().min(200)]);
  let said = said.trim();
  let said = serde_json::from_str::<serde_json::Value>(said)
    .ok()
    .and_then(|v| v["error"].as_str().map(str::to_string))
    .unwrap_or_else(|| said.to_string());
  format!(
    "the server did not say {what} ({status}{}). Nothing was touched; the same command again asks again",
    if said.is_empty() { String::new() } else { format!(": {said}") }
  )
}

/// An answer read whole that is not one the server gives (cut short on its way, or garbled) is no
/// answer, as a 502 is: nothing is taken from it, and the same command again asks again
/// (thirtieth round: it was said as "the server's answer is not JSON").
fn json(bytes: &[u8]) -> Result<serde_json::Value> {
  serde_json::from_slice(bytes).map_err(|e| {
    format!("the server's answer was cut short or garbled on its way ({e}), and is no answer: nothing was taken from it; the same command again asks again")
  })
}

fn id_of(value: &serde_json::Value) -> Result<Id> {
  value.as_str().and_then(unhex).and_then(|b| b.try_into().ok()).ok_or_else(|| "the server's answer lacks an id".to_string())
}

/// Nothing is pushed or caught up with while a file still holds both versions from the last
/// sync: a second sync would forget that it does, and what was pushed next would have the
/// markers in it.
fn not_undoing(ws: &Workspace) -> Result<()> {
  if workspace::undoing(ws).exists() {
    return Err(workspace::UNDO_CUT_SHORT.to_string());
  }
  Ok(())
}

/// How a sync or a push that finished one cut short, and then went no further, says so.
pub const FINISHED_THEN_STOPPED: &str = "finished the sync that was cut short, and went no further:";

/// What stopped a command once it had finished a sync cut short is said after what it did
/// (seventy-eighth round: only the refusal was said, and the finishing was not).
fn went_no_further(finished: bool, e: String) -> String {
  if finished { format!("{FINISHED_THEN_STOPPED} {e}") } else { e }
}

/// Beside Git, files settled to what the ref has leave the commit they were held out of with
/// nothing in it, which Git will neither amend nor commit again: what drops it, as Git's rebase
/// drops a commit left empty (thirty-fourth round, F1: the amend advised was refused, and only
/// undoing the sync was left). `None` where they leave something in it, or Git is not here.
fn left_with_nothing(store: &mut Store, ws: &Workspace, waiting: &[String], undo: &str) -> Result<Option<String>> {
  if !crate::colocated::shared(&ws.root) {
    return Ok(None);
  }
  let Some(empty) = workspace::settled_to_nothing(store, ws)? else { return Ok(None) };
  let git = crate::git::git_id_of(store, &empty).map(|oid| hex(&oid)[..12].to_string())?;
  let subject = Commit::load(store, &empty).ok().map(|c| {
    let said = String::from_utf8_lossy(&c.rest).into_owned();
    said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or_default().to_string()
  });
  Ok(Some(format!(
    "these were settled to what the ref has: {}. That leaves {git} ({}), the commit the last sync held them out of, with nothing in it, and Git amends or commits nothing empty: `git rebase --onto {git}~1 {git} --autostash` drops it, as a rebase drops a commit left empty; then `nv push`{undo}.",
    waiting.join(", "),
    subject.unwrap_or_default()
  )))
}

/// What `nv commit` with no message says beside Git where the settling left Git nothing to commit:
/// the way a push and a sync name, or that there is nothing left to do but push. `None` where there
/// is something for Git to commit (mizchi/newvcs#52: the amend or the commit named was one Git
/// refuses as empty).
pub fn nothing_to_settle(store: &mut Store, ws: &Workspace) -> Result<Option<String>> {
  let waiting = workspace::settled_uncommitted(store, ws)?;
  if waiting.is_empty() {
    return Ok(Some(
      "the files the last sync left with both versions are settled to what your commits have already: there is nothing to commit, and `nv push` goes on. Nothing was touched."
        .to_string(),
    ));
  }
  left_with_nothing(store, ws, &waiting, undo_offered(ws))
}

/// The undoing of the last sync, offered only where there is a catching-up to undo: markers a
/// push's own catching-up left have none, and `before-sync` refused what it was offered for
/// (twenty-third round).
fn undo_offered(ws: &Workspace) -> &'static str {
  if workspace::Standing::kept(ws).is_some() { "; or `nv restore <dir> before-sync` undoes that sync" } else { "" }
}

/// `settled`, for a command that goes to the server: where it refuses, a push not heard back from
/// whose commits the sync has made again since is asked after first, and withdrawn where it did not
/// land. Undoing the sync is refused until that push is heard back from, and a push and a sync are
/// what hears back: refused before they asked, each way out named the other (mizchi/newvcs#52).
/// What stopped the command is said first, and then why the asking came to nothing, if it did.
fn settled_or_heard(store: &mut Store, ws: &mut Workspace, url: &str, name: &str) -> Result<()> {
  let Err(stopped) = settled(store, ws) else { return Ok(()) };
  match withdraw_taken_back(store, ws, url, name, "`nv restore <dir> before-sync` can undo the last sync") {
    Ok(()) => Err(stopped),
    Err(why) => Err(format!("{stopped}\nThe last push from here, not heard back from, was asked after, to no end: {why}")),
  }
}

fn settled(store: &mut Store, ws: &Workspace) -> Result<()> {
  let left = workspace::unsettled(ws);
  let undo = undo_offered(ws);
  if left.is_empty() {
    // Settled and not yet in the commit the sync held them out of: a push would carry that commit
    // without them, and a sync would put it on the tip so (thirteenth round).
    let waiting = workspace::settled_uncommitted(store, ws)?;
    if waiting.is_empty() {
      return Ok(());
    }
    // Beside Git, settling is Git's: no rebase is in progress there, and the commit Git is on is
    // amended where it is the one the files were held out of (dogfooding).
    if let Some(said) = left_with_nothing(store, ws, &waiting, undo)? {
      return Err(said);
    }
    let how = if crate::colocated::shared(&ws.root) {
      let amend = ws.base.is_some() && ws.base == workspace::settles_into(&ws.root);
      format!("`git add` them and `{}` complete that commit", workspace::git_settling_commit(ws, amend))
    } else if workspace::settled_to_nothing(store, ws)?.is_some() {
      // Settled to what the ref has, the commit is left with nothing in it: `git commit` has
      // nothing to commit, and advising it again was a dead end (forty-second round).
      "they are what the ref has, which leaves that commit with nothing in it: `nv commit <dir>` completes the settling and drops it, as a rebase drops a commit left empty (with `nv git`: `git rebase --continue`)"
        .to_string()
    } else {
      "`nv commit <dir>` completes that commit (with `nv git`: `git add` them and `git rebase --continue`, or `git commit -m <message>`)"
        .to_string()
    };
    return Err(format!(
      "these were settled and are not yet in the commit the last sync held them out of: {}\n{how}{undo}.",
      waiting.join(", ")
    ));
  }
  Err(format!(
    "these still hold both versions between markers, from the last sync: {}\nEdit them to what they should be and `nv commit`{undo}.",
    left.join(", ")
  ))
}

const CANNOT_MERGE: &str = "the ref and this workspace both changed, in ways that cannot be merged as text: ";

/// The line of a sync's refusal that names the paths that cannot be merged as text, where
/// that is what it refused over: for a command that has the sync made on the way, and whose
/// writer goes on in other words than the sync's.
pub fn unmergeable(why: &str) -> Option<&str> {
  why.starts_with(CANNOT_MERGE).then(|| why.lines().next().unwrap_or(why))
}

fn cannot_merge(paths: &[String], gone: &[String], unheard: bool, name: &str) -> String {
  let gone = if gone.is_empty() {
    String::new()
  } else {
    format!(
      "\nThe ref removed {}: what it has there is no file, so making a path what the ref has drops the edit made here to it, and a commit of yours that changed nothing else is dropped with it, message and all; to keep the edit, make it again where the ref has the file.",
      gone.join(", ")
    )
  };
  // Setting the work aside waits for a push not heard back from: what hears back from it is said
  // first (thirty-first round: `restore pushed` named the sync, and the sync named it).
  let first = if unheard {
    "\nThe last push from here was not heard back from, and nothing is set aside until it is: `nv push <dir>` sends it again and hears back."
  } else {
    ""
  };
  format!(
    "{CANNOT_MERGE}{}{gone}{first}\nNothing was touched. Either make those paths what the ref has and commit (`nv fetch <dir>` brings what the ref has to `origin/{name}`, and `nv git show origin/{name}:<path> > <path>` writes it), or set this workspace's unpushed work aside with `nv restore <dir> pushed` (it says under which id the work is kept), sync, and make the change again on top.",
    paths.join(", ")
  )
}

/// Two changes get in each other's way when they name the same path, or one
/// names a directory the other is inside of. The server's rule, to the letter.
fn paths_conflict(a: &[u8], b: &[u8]) -> bool {
  let inside = |x: &[u8], y: &[u8]| x.len() > y.len() && x.starts_with(y) && x[y.len()] == b'/';
  a == b || inside(a, b) || inside(b, a)
}

/// A path of the tree at `root` that a file system folding case and composition takes for
/// `path`, or for a directory on its way, and that is spelled otherwise: the server refuses a
/// commit that holds both, on any platform.
pub(crate) fn spelled_otherwise(store: &mut Store, root: Option<Id>, path: &[u8]) -> Result<Option<Vec<u8>>> {
  let Some(mut dir) = root else { return Ok(None) };
  let mut at: Vec<u8> = Vec::new();
  for part in path.split(|&b| b == b'/') {
    let entries = crate::manifest::load(store, &dir)?;
    let joined = |name: &[u8]| if at.is_empty() { name.to_vec() } else { [&at[..], b"/", name].concat() };
    let folded = crate::manifest::fold_name(part);
    if let Some(name) = entries.keys().find(|name| name.as_slice() != part && crate::manifest::fold_name(name) == folded) {
      return Ok(Some(joined(name)));
    }
    match entries.get(part) {
      Some(entry) if entry.is_dir() => {
        at = joined(part);
        dir = entry.id;
      }
      _ => return Ok(None),
    }
  }
  Ok(None)
}

/// Whether `changes` take away everything the tree at `root` has at `path`: a file removed, or
/// every file below a directory.
pub(crate) fn all_removed(store: &mut Store, root: Option<Id>, path: &[u8], changes: &[Change]) -> Result<bool> {
  let gone = |p: &[u8]| changes.iter().any(|(other, entry)| other.as_slice() == p && entry.is_none());
  let Some(root) = root else { return Ok(true) };
  let Some(entry) = crate::manifest::lookup(store, root, path)? else { return Ok(true) };
  if !entry.is_dir() {
    return Ok(gone(path));
  }
  if gone(path) {
    return Ok(true);
  }
  let mut todo = vec![(path.to_vec(), entry.id)];
  while let Some((dir, id)) = todo.pop() {
    for (name, entry) in crate::manifest::load(store, &id)? {
      let below = [&dir[..], b"/", &name[..]].concat();
      if gone(&below) {
        continue;
      }
      if !entry.is_dir() {
        return Ok(false);
      }
      todo.push((below, entry.id));
    }
  }
  Ok(true)
}

fn remote_of(ws: &Workspace) -> Result<(&str, &str)> {
  match (&ws.remote, &ws.remote_ref) {
    (Some(url), Some(name)) => Ok((url.trim_end_matches('/'), name)),
    _ => Err("this workspace has no remote; set one with `nv remote`".to_string()),
  }
}

fn frame(out: &mut Vec<u8>, bytes: &[u8]) {
  out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
  out.extend_from_slice(bytes);
}

/// The most a content sent as a zstd frame may be, unpacked: the server's bound on what it
/// reads of a push (`PACKED_MAX`, `server/src/unpack.ts`), and this client's on what it reads of
/// a server's answer. What goes into a push is under `LARGE`, and so under this.
const PACKED_MAX: usize = 16 << 20;
const _: () = assert!(LARGE <= PACKED_MAX);

/// What a server takes in one body of a push, and how much more than what it was sent it unpacks:
/// a content of `PACKED_MAX`, and `UNPACK_RATIO` times the body (`BODY` and `unpackBound`,
/// `server/src/index.ts`). A push keeps within both, and sends what would be past them by itself.
const PUSH_BODY_MAX: usize = 32 << 20;
const UNPACK_RATIO: usize = 32;

/// How many commits a server takes in one push (`PUSH_COMMITS_MAX`, `server/src/index.ts`).
const PUSH_COMMITS_MAX: usize = 4096;
/// How many paths a server takes changed in one push, over all its commits (`PUSH_PATHS_MAX`).
const PUSH_PATHS_MAX: usize = 100_000;
/// How many parts of paths a server takes in one push, over all its commits: each path's
/// file name and each directory on its way (`PUSH_PARTS_MAX`): what reading a path costs it.
const PUSH_PARTS_MAX: usize = 1_000_000;
/// How many bytes of commits, framed, history sent ahead of a push puts in one: half of what a
/// server takes in one body (`PUSH_BODY_MAX`), the rest for what goes with them, and what does
/// not fit there goes by itself (`push_body`). A commit says up to a megabyte (`COMMIT_SAID_MAX`,
/// `server/src/index.ts`): forty of them were one push of 40 MB, refused, and the same push again
/// was the same push (a review of the thirty-second round's pull request).
const PUSH_COMMIT_BYTES_MAX: usize = PUSH_BODY_MAX / 2;

/// How many of `commits`, in the order given, go in one push: at least `whole` of them, and then as
/// many as a server takes in one push, by their number, by the paths they change, by the parts of
/// those paths and by their bytes.
fn within_a_push<'a>(commits: impl Iterator<Item = &'a Commit>, whole: usize) -> usize {
  let (mut taken, mut paths, mut parts, mut bytes) = (0, 0, 0, 0);
  for commit in commits {
    let (more, heavier) = (paths + commit.changes.len(), bytes + 4 + commit.encoded_len());
    let deeper = parts + commit.changes.iter().map(|(path, _)| 1 + path.iter().filter(|&&b| b == b'/').count()).sum::<usize>();
    if taken >= whole
      && (taken + 1 > PUSH_COMMITS_MAX || more > PUSH_PATHS_MAX || deeper > PUSH_PARTS_MAX || heavier > PUSH_COMMIT_BYTES_MAX)
    {
      break;
    }
    (taken, paths, parts, bytes) = (taken + 1, more, deeper, heavier);
  }
  taken
}

/// How hard a content is compressed for a push: the level the local store uses, where a
/// megabyte takes three milliseconds.
const PACK_LEVEL: i32 = 3;

/// The zstd frame of a content, where sending the frame is worth it: smaller than the content,
/// and of a content the server will read a frame of.
fn packed_for_push(bytes: &[u8], packer: &mut zstd::bulk::Compressor) -> Result<Option<Vec<u8>>> {
  // Under a hundred bytes a frame's own header is most of what there is to save.
  if bytes.len() < 100 || bytes.len() > PACKED_MAX {
    return Ok(None);
  }
  let packed = packer.compress(bytes).map_err(|e| format!("cannot compress a content for the push: {e}"))?;
  Ok(Some(packed).filter(|packed| packed.len() + 4 < bytes.len()))
}

/// A content as a push sends it: a byte that says how, then the content as it is (0), or as a
/// zstd frame after how many bytes the frame holds (1). The server keeps what it is sent, and
/// hands it over the same way.
fn frame_content(out: &mut Vec<u8>, bytes: &[u8], packed: Option<&[u8]>) {
  match packed {
    Some(packed) => {
      out.extend_from_slice(&(packed.len() as u32 + 5).to_le_bytes());
      out.push(1);
      out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
      out.extend_from_slice(packed);
    }
    None => {
      out.extend_from_slice(&(bytes.len() as u32 + 1).to_le_bytes());
      out.push(0);
      out.extend_from_slice(bytes);
    }
  }
}

/// The content a server handed over as a zstd frame said to hold `raw` bytes. Nothing of that
/// is taken on its word: more than a frame may hold is refused unread, and a frame that holds
/// anything but `raw` bytes is no content at all.
fn unpacked(frame: &[u8], raw: usize, unpacker: &mut zstd::bulk::Decompressor) -> Result<Vec<u8>> {
  if raw > PACKED_MAX {
    return Err(format!("the server handed over a content as a frame said to hold {raw} bytes: one sent compressed is 16 MB at most"));
  }
  // Room for one byte more than was said, so that a frame holding more is told from one that fits.
  match unpacker.decompress(frame, raw + 1) {
    Ok(bytes) if bytes.len() == raw => Ok(bytes),
    _ => Err(format!("the server handed over a content that is not the zstd frame of {raw} bytes it was said to be")),
  }
}

fn frames(mut bytes: &[u8]) -> Result<Vec<&[u8]>> {
  let mut out = Vec::new();
  while !bytes.is_empty() {
    let cut = || "the server's answer is cut short".to_string();
    let len = u32::from_le_bytes(bytes.get(..4).ok_or_else(cut)?.try_into().unwrap()) as usize;
    out.push(bytes.get(4..4 + len).ok_or_else(cut)?);
    bytes = &bytes[4 + len..];
  }
  Ok(out)
}

/// Where the ref is, as far as an answer from the server says.
struct Tip {
  id: Id,
  seq: u64,
}

/// Store the commits an answer carries (`since`), checking each against its id.
/// The ids of the commits an answer says the ref went through.
fn steps(answer: &serde_json::Value) -> impl Iterator<Item = Id> + '_ {
  answer["since"].as_array().into_iter().flatten().filter_map(|step| id_of(&step["id"]).ok())
}

/// What an arrival kept: how many of the ref's commits, and the side commits of its merges, kept
/// now or before, whose contents in view are fetched as the ref's own are.
struct Taken {
  commits: usize,
  sides: Vec<Id>,
}

fn take_commits(store: &mut Store, url: &str, answer: &serde_json::Value) -> Result<Taken> {
  let mut dirs: Vec<Id> = Vec::new();
  // Every commit is checked, and the directories they set whole are had, before the first of them
  // is kept: a commit kept without its directories is one the next arrival takes for had, and
  // nothing asked for them again (twenty-seventh round: one request for them cut, and every sync
  // of every workspace on the store was refused from then on, over a tree not in the store).
  let mut taking: Vec<(Id, Vec<u8>)> = Vec::new();
  let mut sides: Vec<Id> = Vec::new();
  for step in answer["since"].as_array().into_iter().flatten() {
    let id = id_of(&step["id"])?;
    if store.contains(&id) {
      // Kept by a build that kept commits before their directories: what it lacks is asked for.
      if let Ok(commit) = Commit::load(store, &id) {
        dirs.extend(whole_dirs(&commit.changes).filter(|id| !store.contains(id)));
        // Kept by an arrival whose contents did not all come: its side commits are named again,
        // so that theirs are fetched as the line's are (a review of mizchi/newvcs#117).
        if commit.parents.len() > 1 {
          sides.extend(take_sides(store, url, &id, &mut taking)?);
        }
      }
      continue;
    }
    let bytes = step["bytes"].as_str().and_then(unhex).filter(|b| object_id(Kind::Commit, b) == id);
    let bytes = bytes.ok_or_else(|| format!("the server did not hand over commit {}", hex(&id)))?;
    let commit = Commit::decode(&bytes)?;
    // What a Git that checks what it is given would refuse is refused here, not written out later.
    if !crate::commit::header_as_git_takes(&commit.rest) {
      return Err(format!("the server handed over commit {} with a header Git would not take as a commit's", hex(&id)));
    }
    if let Some(parent) = commit.parents.first().filter(|p| !store.contains(p) && !taking.iter().any(|(id, _)| id == *p)) {
      return Err(format!("the ref's history starts from a commit this store does not have ({})", hex(parent)));
    }
    // A merge comes with the commits of the lines it merged, down to what the ref has: each kept
    // before it, so that nothing kept names a parent the store does not have.
    if commit.parents.len() > 1 {
      sides.extend(take_sides(store, url, &id, &mut taking)?);
      if let Some(parent) = commit.parents[1..].iter().find(|p| !store.contains(p) && !taking.iter().any(|(id, _)| id == *p)) {
        return Err(format!(
          "the server did not hand over side commit {} of merge {}: a merge comes with the lines it merged",
          hex(parent),
          hex(&id)
        ));
      }
    }
    // Those in the store already too: one may be there without what is below it (above).
    dirs.extend(whole_dirs(&commit.changes));
    taking.push((id, bytes));
  }
  dirs.sort();
  dirs.dedup();
  // A commit that sets a whole directory does not list its files: the directories come by
  // themselves, as many as one answer of the server's holds (4,096), and what is still lacking
  // below those is asked for again (round 29: one answer of every directory below one held the
  // repository for half a minute). Walked from each one named, those in the store already too:
  // one kept by an arrival cut short before what is below it came is not taken for whole.
  // The files are fetched like any others, if they are in view.
  if !dirs.is_empty() {
    let mut seen = std::collections::HashSet::new();
    let mut todo = dirs.clone();
    loop {
      let mut wanted = Vec::new();
      while let Some(id) = todo.pop() {
        if !seen.insert(id) {
          continue;
        }
        match store.get(&id)? {
          Some(bytes) => todo.extend(crate::manifest::decode(&bytes)?.values().filter(|e| e.is_dir()).map(|e| e.id)),
          None => {
            seen.remove(&id);
            wanted.push(id);
          }
        }
      }
      wanted.sort();
      wanted.dedup();
      if wanted.is_empty() {
        break;
      }
      for some in wanted.chunks(IDS_MAX) {
        let asked: String = some.iter().map(|id| hex(id) + "\n").collect();
        let (status, answer) = send(("POST", &format!("{url}/fetch/trees")), Some(asked.as_bytes()))?;
        if status != 200 {
          return Err(format!("the server did not hand over a directory a commit names ({status})"));
        }
        for bytes in frames(&answer)? {
          // Read before it is kept: its names are where its files will be written.
          crate::manifest::decode(bytes)?;
          store.put(Kind::Tree, bytes, None)?;
        }
      }
      // An answer hands over at least the first it was asked for: asked for again and handed
      // over none of them, the directories would be asked for without end.
      if wanted.iter().all(|id| !store.contains(id)) {
        return Err(format!("the server did not hand over the directory {}", hex(&wanted[0])));
      }
      todo = wanted;
    }
    // A directory too deep for any file system to write is refused before anything is written.
    for dir in &dirs {
      crate::manifest::folded_twins(store, *dir, b"")?;
    }
  }
  let taken = taking.len() - taking.iter().filter(|(id, _)| sides.contains(id)).count();
  for (_, bytes) in taking {
    store.put(Kind::Commit, &bytes, None)?;
  }
  Ok(Taken { commits: taken, sides })
}

/// The side commits merge `merge` of the ref brought, as the server hands them over (`sides`),
/// oldest first, into `taking`: each the commit its id says, held to what a commit of the ref's
/// is, on commits the store has or that came before it, and setting no directory whole (a side
/// commit comes from a Git writer's trees, file by file). Those the store has are not taken
/// again; every one is named in what is returned.
fn take_sides(store: &mut Store, url: &str, merge: &Id, taking: &mut Vec<(Id, Vec<u8>)>) -> Result<Vec<Id>> {
  let mut taken = Vec::new();
  let mut after = 0usize;
  // A page holds one side commit at least: as many pages as a merge may have side commits.
  for _ in 0..1_000_000 {
    let (status, answer) = send(("GET", &format!("{url}/sides/{}?after={after}", hex(merge))), None)?;
    if status != 200 {
      return Err(format!("the server did not hand over the side commits of merge {} ({status})", hex(merge)));
    }
    let answer = json(&answer)?;
    let page =
      answer["sides"].as_array().ok_or_else(|| format!("the server's answer for the side commits of merge {} lists none", hex(merge)))?;
    let more = answer["more"].as_bool() == Some(true);
    if page.is_empty() && more {
      return Err(format!("the server said merge {} has more side commits, and handed over none", hex(merge)));
    }
    after += page.len();
    for side in page {
      let id = id_of(&side["id"])?;
      if store.contains(&id) || taking.iter().any(|(had, _)| *had == id) {
        taken.push(id);
        continue;
      }
      let bytes = side["bytes"].as_str().and_then(unhex).filter(|b| object_id(Kind::Commit, b) == id);
      let bytes = bytes.ok_or_else(|| {
        format!("the server handed over side commit {} of merge {} as bytes that are not that commit", hex(&id), hex(merge))
      })?;
      let commit = Commit::decode(&bytes)?;
      if !crate::commit::header_as_git_takes(&commit.rest) {
        return Err(format!("the server handed over side commit {} with a header Git would not take as a commit's", hex(&id)));
      }
      if commit.parents.is_empty() {
        return Err(format!("the server handed over side commit {} of merge {}, which stands on nothing", hex(&id), hex(merge)));
      }
      if let Some(parent) = commit.parents.iter().find(|p| !store.contains(p) && !taking.iter().any(|(had, _)| had == *p)) {
        return Err(format!(
          "the server handed over side commit {} on {}, which this store does not have and did not come before it",
          hex(&id),
          hex(parent)
        ));
      }
      if whole_dirs(&commit.changes).next().is_some() {
        return Err(format!("the server handed over side commit {}, which sets a directory whole", hex(&id)));
      }
      taking.push((id, bytes));
      taken.push(id);
    }
    if !more {
      return Ok(taken);
    }
  }
  Err(format!("the server handed over more side commits of merge {} than any merge has", hex(merge)))
}

/// A ref only goes forward: a tip the server names has to have what this workspace last saw of
/// the ref behind it, whether the tip came with a sync or with the answer to a push.
fn forward(store: &mut Store, seen: Option<Id>, tip: &Id) -> Result<()> {
  let Some(seen) = seen else { return Ok(()) };
  let mut at = Some(*tip);
  for _ in 0..1_000_000 {
    let Some(id) = at else { break };
    if id == seen {
      return Ok(());
    }
    at = match Commit::load(store, &id) {
      Ok(commit) => commit.parents.first().copied(),
      Err(_) => None,
    };
  }
  Err(format!(
    "the server says the ref is at {}, which does not have {} behind it, where this workspace last saw the ref: a ref only goes forward. Nothing was touched. If the server told this workspace wrongly where it stood, `nv remote <dir> <url> <ref>` again makes it ask anew.",
    &hex(tip)[..12],
    &hex(&seen)[..12]
  ))
}

/// Whether `below` is `above` or one of the first parents under it, as far as 65,536 down.
fn first_parent_below(store: &mut Store, below: Option<Id>, above: Option<Id>) -> Result<bool> {
  let (Some(below), mut at) = (below, above) else { return Ok(false) };
  for _ in 0..65536 {
    let Some(id) = at else { break };
    if id == below {
      return Ok(true);
    }
    at = Commit::parents_of(store, &id)?.first().copied();
  }
  Ok(false)
}

/// A workspace that has never looked at the ref asks where it stands: it
/// names its newest commits, and the server answers with the first one the
/// ref's history holds. `Ok(false)` when the ref does not exist yet.
fn find_place(store: &mut Store, ws: &mut Workspace, url: &str, name: &str) -> Result<bool> {
  // The workspace's commit stands on what it last saw of the ref, as a rule. If it was moved
  // elsewhere (a reset to an older commit, another branch), what it "last saw" is not behind it
  // any more: taken as the common point, the difference would read as this workspace having
  // undone the ref's commits. Its place is then asked for again.
  if let Some(pushed) = ws.pushed {
    // Back from the workspace's commit through the commits it made itself: what they stand on
    // has to be what it last saw of the ref. Another commit met first is one the ref brought
    // some other way (a branch that caught up, gone to after this one was taken back).
    // A sync's own line names where the ref was, not anything made here: back from another ref
    // whose tip a sync took, that tip would pass for the workspace's own (twenty-ninth round).
    let own: std::collections::HashSet<String> =
      ws.operations().into_iter().filter(|(_, what, _)| what != "sync" && what != "landed").map(|(_, _, id)| id).collect();
    let mut at = ws.base;
    let mut stands = false;
    while let Some(id) = at {
      if id == pushed {
        stands = true;
        break;
      }
      if !own.contains(&hex(&id)) {
        break;
      }
      at = Commit::parents_of(store, &id)?.first().copied();
    }
    if !stands {
      (ws.pushed, ws.seq) = (None, 0);
    }
  }
  if ws.pushed.is_some() {
    return Ok(true);
  }
  let (status, answer) = send(("GET", &format!("{url}/refs/{name}")), None)?;
  if status == 404 {
    return Ok(false);
  }
  // A server that did not say is not one that said the ref has other commits (twenty-second
  // round: a 503 from a busy server was told as another history, with a new clone for advice).
  if status != 200 {
    return Err(not_answered("where the ref is", status, &answer));
  }
  // The workspace's base is usually in the history itself, or a few commits ahead of something that is.
  let mut at = ws.base;
  let mut batch = 64;
  while at.is_some() {
    let mut ids = Vec::with_capacity(batch * 32);
    for _ in 0..batch {
      let Some(id) = at else { break };
      ids.extend_from_slice(&id);
      at = Commit::parents_of(store, &id)?.first().copied();
    }
    let (status, answer) = send(("POST", &format!("{url}/locate/{name}")), Some(&ids))?;
    if status == 200 {
      let answer = json(&answer)?;
      let (id, seq) = (id_of(&answer["id"])?, answer["seq"].as_u64().unwrap_or(0));
      // Held to the ref's own history: the commit at that position is the one named, or the
      // answer is not taken (seventh pass: one lying answer, the workspace's own commit never
      // pushed, was saved as where it stood, and nothing could be pushed or synced after it).
      let (status, listed) = send(("GET", &format!("{url}/log/{name}?after={}", seq as i64 - 1)), None)?;
      // A server that did not list its history has not said the answer is wrong (twenty-third
      // round: a 503 here was told as a history that does not hold the workspace's commit).
      if status != 200 {
        return Err(not_answered("which commit is at that position of the ref", status, &listed));
      }
      let at = json(&listed).ok();
      let first = at.as_ref().and_then(|at| at.as_array()?.first().cloned());
      let holds = first.as_ref().is_some_and(|row| row["seq"].as_u64() == Some(seq) && id_of(&row["id"]).ok() == Some(id))
        && ids.chunks(32).any(|asked| asked == id.as_slice());
      if !holds {
        return Err(format!(
          "the server says this workspace stands at {} (position {seq}) of `{name}`, which the ref's own history does not hold there: not taken, and nothing was touched",
          &hex(&id)[..12]
        ));
      }
      // A commit of this workspace's own that no push of its carried cannot be on the ref: while
      // a push is not heard back from, one named must be at or below the last that push carried
      // (eighth pass: with the log agreeing, the workspace's newest commit, never sent, was taken).
      if let Some((_, last)) = workspace::unheard_push(ws) {
        // Made here: not what a sync brought, which is somebody else's commit the workspace now
        // stands on (nineteenth round: a sync that dropped two commits undoing each other left the
        // workspace on the ref's tip, and every push after was refused).
        let own: std::collections::HashSet<String> =
          ws.operations().into_iter().filter(|(_, what, _)| what == "commit").map(|(_, _, id)| id).collect();
        if own.contains(&hex(&id)) {
          let mut at = Some(last);
          let mut sent = false;
          for _ in 0..100_000 {
            let Some(here) = at else { break };
            if here == id {
              sent = true;
              break;
            }
            at = Commit::parents_of(store, &here)?.first().copied();
          }
          // A fork shares the commits made before it, and may have pushed them since: one the
          // server hands over, whole, was carried by some push, since an id alone does not make the
          // bytes it names (thirty-first round: a fork pushed the workspace's commit after a push
          // of the workspace's was killed, and every sync and push of the workspace's was refused
          // for it from then on). Handed over as this ref's, with the ref's tip standing on it: a
          // fork may have pushed it to another ref of the repository (a review of
          // mizchi/newvcs#86: taken from there, it was saved as where the workspace stood, and
          // the ref's own tip was refused by every sync after).
          if !sent && !held_by_the_ref(url, name, &id, seq)? {
            return Err(format!(
              "the server says this workspace stands at {} (position {seq}) of `{name}`, a commit of its own that no push of it carried, and does not hand it over with the ref's history standing on it: not taken, and nothing was touched. The same command again asks again",
              &hex(&id)[..12]
            ));
          }
        }
      }
      not_from_another_ref(store, ws, &id, url, name)?;
      (ws.pushed, ws.seq) = (Some(id), seq);
      return Ok(true);
    }
    if status != 404 {
      return Err(not_answered("where this workspace stands on the ref", status, &answer));
    }
    batch = IDS_MAX;
  }
  // Nor is a push of its own not heard back from, which would have put the workspace's commits on it.
  let withdrawn_said = unheard_withdrawn(ws, url, name)?;
  Err(format!(
    "the ref's history does not reach any commit of this workspace: `{name}` was started from other commits than this workspace has (a first commit made again, or another repository). Nothing was touched.{withdrawn_said}\nTo take the ref as it is, in a new workspace: nv clone {url} {name} <new-dir>. What this workspace has that the ref does not is then yours to bring over, as files."
  ))
}

/// A push of this workspace's not heard back from, found not to be on the ref, withdrawn so that
/// it never lands, and heard back from: the workspace is free to follow another ref, which a
/// refusal of this one sends it to (eighty-seventh round: a push to begin the ref, cut short, and
/// the ref begun by another writer meanwhile from elsewhere; push and sync refused and named
/// `nv remote`, which was refused while the push was not heard back from, and the push never
/// sent it again). What is said of it, to go with the refusal.
fn unheard_withdrawn(ws: &Workspace, url: &str, name: &str) -> Result<&'static str> {
  if let Some((_, last)) = workspace::unheard_push(ws)
    && let Some(sending) = workspace::unheard_sending(ws)
    && withdrawn(ws, url, name, &last, &sending)?
  {
    let _ = std::fs::remove_file(workspace::unheard(ws));
    return Ok("\nThe last push from here, not heard back from, did not land: it is withdrawn, and never lands.");
  }
  Ok("")
}

/// Before the workspace goes back to the ref as it last saw it: which of its own commits the ref
/// has taken since, from somewhere else than this workspace (another workspace on the same store
/// pushed them), is asked, and the newest of them is where it stands. What the ref has is not set
/// aside (fifty-third round: a checkout of the store published a commit of this workspace's, and
/// `restore pushed` set it aside; the next sync brought it back as somebody else's change, in a
/// clash with the workspace's newer work). The answer is held to the ref's own history.
pub fn own_taken_since(store: &mut Store, ws: &mut Workspace) -> Result<()> {
  let (Some(_), Ok((url, name))) = (ws.pushed, remote_of(ws)) else { return Ok(()) };
  let (url, name) = (url.to_string(), name.to_string());
  if workspace::cut_short(ws).is_some() {
    return Ok(());
  }
  let pending = workspace::pending_of(store, ws.base, ws.pushed, ws.start)?;
  if pending.is_empty() {
    return Ok(());
  }
  let ids: Vec<u8> = pending.iter().take(IDS_MAX).flat_map(|(id, _)| id.to_vec()).collect();
  let (status, answer) = send(("POST", &format!("{url}/locate/{name}")), Some(&ids))?;
  if status == 404 {
    return Ok(());
  }
  if status != 200 {
    return Err(not_answered("which commits of this workspace's the ref has", status, &answer));
  }
  let answer = json(&answer)?;
  let (id, seq) = (id_of(&answer["id"])?, answer["seq"].as_u64().unwrap_or(0));
  if !pending.iter().any(|(own, _)| *own == id) || seq <= ws.seq || !held_by_the_ref(&url, &name, &id, seq)? {
    return Err(format!(
      "the server says `{name}` has {} (position {seq}), a commit of this workspace's, and does not hand it over with the ref's history standing on it: not taken, and nothing was touched. The same command again asks again",
      &hex(&id)[..12]
    ));
  }
  (ws.pushed, ws.seq) = (Some(id), seq);
  ws.save_durable()
}

/// Whether the ref `name` holds the commit `id` at position `seq`: the server hands over the ref's
/// history from that position, its first commit is `id`, whole, each after it stands on the one
/// before, and the last is the ref's tip (as far as one answer of the server's goes, which is where
/// the ref was then). Each is hashed: a server that only knows the id cannot hand it over. A commit
/// the repository has from a push to another ref is not one this ref holds.
fn held_by_the_ref(url: &str, name: &str, id: &Id, seq: u64) -> Result<bool> {
  let (status, answer) = send(("GET", &format!("{url}/since/{name}?after={}", seq as i64 - 1)), None)?;
  match status {
    200 => {}
    404 => return Ok(false),
    _ => return Err(not_answered("the ref's history from where it says this workspace stands", status, &answer)),
  }
  let Ok(answer) = json(&answer) else { return Ok(false) };
  let mut below: Option<Id> = None;
  for step in answer["since"].as_array().into_iter().flatten() {
    let Ok(at) = id_of(&step["id"]) else { return Ok(false) };
    let bytes = step["bytes"].as_str().and_then(unhex).filter(|bytes| object_id(Kind::Commit, bytes) == at);
    let Some(commit) = bytes.and_then(|bytes| Commit::decode(&bytes).ok()) else { return Ok(false) };
    let stands = match below {
      None => at == *id && step["seq"].as_u64() == Some(seq),
      Some(below) => commit.parents.first() == Some(&below),
    };
    if !stands {
      return Ok(false);
    }
    below = Some(at);
  }
  Ok(below.is_some() && id_of(&answer["tip"]).ok() == below)
}

/// What the workspace stands on above where it was found on the ref (`at`) is what it made
/// itself, not what it fetched from a ref it followed before: a sync would take that for its own
/// and make it again on the tip, and a push would carry it to this ref as the workspace's
/// (twenty-ninth round: back from another ref, a writer's own commit, landed there under another
/// id, was merged with itself; another writer's commit was pushed again under its message, with
/// none of its change; a commit outside the view could never be sent). Refused, with the ways on.
fn not_from_another_ref(store: &mut Store, ws: &Workspace, at: &Id, url: &str, name: &str) -> Result<()> {
  let mut above = Vec::new();
  let mut here = ws.base;
  while let Some(id) = here.filter(|id| id != at && above.len() < 100_000) {
    above.push(id);
    here = Commit::parents_of(store, &id)?.first().copied();
  }
  if above.is_empty() {
    return Ok(());
  }
  // Not a commit the workspace made itself, as its log says, wherever else it went since
  // (seventy-ninth round: pushed to a new ref and brought back, the workspace's own commit was
  // taken for one fetched from there, and every push and sync on the ref it came back to refused).
  let made_here = ws.pushed_from_here();
  let theirs: std::collections::HashSet<Id> = above.iter().copied().filter(|id| !made_here.contains(&hex(id))).collect();
  let current = (ws.remote.as_deref().unwrap_or_default(), ws.remote_ref.as_deref().unwrap_or_default());
  for (other_url, other, tip, _) in workspace::refs_seen(ws) {
    if (other_url.as_str(), other.as_str()) == current {
      continue;
    }
    // The other ref's history as last seen, down to where this ref and the workspace meet.
    let (mut here, mut walked) = (Some(tip), 0);
    let mut fetched = Vec::new();
    while let Some(id) = here.filter(|id| id != at && walked < 100_000) {
      if theirs.contains(&id) {
        fetched.push(id);
      }
      here = if store.contains(&id) { Commit::parents_of(store, &id)?.first().copied() } else { None };
      walked += 1;
    }
    if fetched.is_empty() {
      continue;
    }
    fetched.reverse();
    let subject = |store: &mut Store, id: &Id| {
      Commit::load(store, id).ok().map_or_else(String::new, |c| {
        let said = String::from_utf8_lossy(&c.rest).into_owned();
        said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or_default().to_string()
      })
    };
    let mut named: Vec<String> = fetched.iter().take(5).map(|id| format!("{} ({})", subject(store, id), &hex(id)[..12])).collect();
    if fetched.len() > 5 {
      named.push(format!("and {} more", fetched.len() - 5));
    }
    let dir = ws.root.display();
    // A push of this workspace's not heard back from is not on the ref, which stands below what
    // the workspace has from elsewhere.
    let withdrawn_said = unheard_withdrawn(ws, url, name)?;
    return Err(format!(
      "this workspace stands on {} of `{other}` that `{name}` does not have: {}. They came from `{other}`, and were not made here: a sync would take them for this workspace's own, and a push would carry them to `{name}` as such. Nothing was touched.{withdrawn_said}\nTo go on with them where they are: nv remote {dir} {other_url} {other}\nTo work on `{name}`, a workspace of it: nv clone {url} {name} <new-dir>, and what is yours brought over to it as files.",
      if fetched.len() == 1 { "a commit".to_string() } else { format!("{} commits", fetched.len()) },
      named.join(", ")
    ));
  }
  Ok(())
}

/// Hand the server a directory: every tree object from `dir` down, in one
/// request. The server works out which files below it has, takes over from
/// the repository the directory was linked from those that one has, and
/// names the rest. Returns how many it took over, and the ids to send.
fn hand_over(store: &mut Store, url: &str, links_root: Option<Id>, path: &[u8], dir: Id) -> Result<(usize, Vec<Id>)> {
  let mut body = Vec::new();
  let mut todo = vec![dir];
  let mut seen = std::collections::HashSet::new();
  while let Some(id) = todo.pop() {
    if !seen.insert(id) {
      continue;
    }
    let bytes = store.get(&id)?.ok_or_else(|| format!("tree {} is not in the store", hex(&id)))?;
    todo.extend(crate::manifest::decode(&bytes)?.values().filter(|e| e.is_dir()).map(|e| e.id));
    frame(&mut body, &bytes);
  }
  let from = match links_root {
    Some(root) => crate::links::source_at(store, root, path)?,
    None => None,
  };
  let query = from.map(|name| format!("?from={name}")).unwrap_or_default();
  let (status, answer) = send(("POST", &format!("{url}/adopt/trees{query}")), Some(&body))?;
  if status != 200 {
    return Err(format!("the server refused a directory ({status}): {}", String::from_utf8_lossy(&answer)));
  }
  let answer = json(&answer)?;
  let missing = answer["missing"].as_array().into_iter().flatten().map(id_of).collect::<Result<Vec<Id>>>()?;
  Ok((answer["adopted"].as_u64().unwrap_or(0) as usize, missing))
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Pushed {
  /// Commits the ref took as they were, and commits the server moved onto a newer tip.
  pub updated: usize,
  pub rebased: usize,
  /// Commits found on the ref already, where an earlier push of the same commits landed: one of
  /// this workspace's not heard back from, or one of the workspace it was forked from.
  pub found: usize,
  pub contents_sent: usize,
  /// Of those, the ones sent to the bucket by themselves, outside the push.
  pub large_sent: usize,
  /// Contents of linked directories that the server took over from the repository they
  /// came from, or had already: named, and not sent.
  pub adopted: usize,
  /// Paths `.gitattributes` merges by union that the ref had changed too: the server merged
  /// them, as a sync would have, and the push landed.
  pub merged_on_server: Vec<String>,
  /// What the commits of others that changed those paths say of themselves: this workspace's
  /// commits were merged with them, and their messages were written before them.
  pub merged_with: Vec<String>,
  /// Contents sent for the server to merge with, beside those the commits name: what union
  /// paths were at the base, and the rules above them.
  pub sent_for_merge: usize,
  /// The paths those were sent for.
  pub stated_paths: Vec<String>,
  /// This workspace's commits as they landed on the ref, oldest first.
  pub landed: Vec<Id>,
  /// The other parents of the merges sent as one commit on their first parent (`--flatten`).
  pub flattened: Vec<Id>,
  /// Commits of the history the workspace stands on that a ref this push started was given first:
  /// the server did not have them (history imported from Git, or taken from another repository),
  /// and a ref begins on a commit the repository has, or on nothing (thirty-second round).
  pub history: usize,
  /// A ref this push started at the commit the workspace stands on, which the repository had on
  /// another ref: the workspace made nothing itself, and nothing was given but that commit.
  pub begun: bool,
  /// Paths the push changed that another key declared it works on (`nv team scope`), each with
  /// the key's label and the path it declared: the push landed, and the server said so.
  pub scoped: Vec<(String, String, String)>,
  pub synced: Synced,
}

/// How many paths merged by union the server takes in one push (`statement` in
/// `server/src/index.ts`).
const UNION_PATHS: usize = 1000;

/// What a push states of the paths it changes that `.gitattributes` merges by union, read from
/// the tree of the chain's base (not the files on disk, which the server cannot know): as JSON
/// for the server, and the contents it names. `None` where there are none.
fn union_statement(store: &mut Store, chain: &[Commit]) -> Result<(Option<String>, Vec<Id>, Vec<String>)> {
  let Some(base) = chain.first().and_then(|c| c.parents.first().copied()) else { return Ok((None, Vec::new(), Vec::new())) };
  let Some(root) = root_of(store, &base)? else { return Ok((None, Vec::new(), Vec::new())) };
  let mut paths: Vec<Vec<u8>> = chain
    .iter()
    .flat_map(|c| &c.changes)
    .filter(|(_, entry)| entry.is_some_and(|e| !e.is_dir() && e.mode != MODE_GITLINK && e.mode != 0o120000))
    .map(|(path, _)| path.clone())
    .collect();
  paths.sort();
  paths.dedup();
  // A rules file read once, from the base tree.
  let mut rules: std::collections::HashMap<Vec<u8>, Option<Entry>> = Default::default();
  let mut rule_at = |store: &mut Store, dir: &[u8]| -> Result<Option<Entry>> {
    if let Some(found) = rules.get(dir) {
      return Ok(*found);
    }
    let file = if dir.is_empty() { b".gitattributes".to_vec() } else { [dir, b"/.gitattributes"].concat() };
    // A regular file: one that is a link is no rules file (nor is what it leads to read).
    let found = crate::manifest::lookup(store, root, &file)?.filter(|e| e.mode & 0o170000 == 0o100000);
    rules.insert(dir.to_vec(), found);
    Ok(found)
  };
  let entry_json = |entry: Option<Entry>| match entry {
    Some(e) => serde_json::json!({ "mode": e.mode, "id": hex(&e.id) }),
    None => serde_json::Value::Null,
  };
  let (mut union, mut attributes, mut named) = (Vec::new(), Vec::new(), Vec::new());
  let mut stated_dirs: std::collections::HashSet<Vec<u8>> = Default::default();
  for path in paths {
    let dirs: Vec<Vec<u8>> = crate::union::attribute_dirs(&path).into_iter().map(<[u8]>::to_vec).collect();
    let mut texts: std::collections::HashMap<Vec<u8>, Vec<u8>> = Default::default();
    for dir in &dirs {
      if let Some(entry) = rule_at(store, dir)? {
        texts.insert(dir.clone(), store.get(&entry.id)?.map(|b| b.to_vec()).unwrap_or_default());
      }
    }
    if !crate::union::is_union(|dir| texts.get(dir).cloned(), &path) {
      continue;
    }
    let base_entry = crate::manifest::lookup(store, root, &path)?.filter(|e| !e.is_dir());
    named.extend(base_entry.map(|e| e.id));
    union.push(serde_json::json!({ "path": String::from_utf8_lossy(&path), "base": entry_json(base_entry) }));
    for dir in dirs {
      if stated_dirs.insert(dir.clone()) {
        let entry = rule_at(store, &dir)?;
        named.extend(entry.map(|e| e.id));
        let file = if dir.is_empty() { ".gitattributes".to_string() } else { format!("{}/.gitattributes", String::from_utf8_lossy(&dir)) };
        attributes.push(serde_json::json!({ "path": file, "entry": entry_json(entry) }));
      }
    }
  }
  if union.is_empty() {
    return Ok((None, Vec::new(), Vec::new()));
  }
  // The server takes a statement of at most this many, and refused a larger one as not well
  // formed, every time (ninety-second round): said here, before anything is sent.
  if union.len() > UNION_PATHS {
    return Err(format!(
      "this push changes {} files that `.gitattributes` merges by union (`merge=union`), and the server takes at most 1,000 of them in one push. Nothing was sent.\nCommit them in parts and push each: undo the commits with `nv git reset --soft <the ref's commit>`, then commit and push at most 1,000 of them at a time.",
      union.len()
    ));
  }
  let paths = union.iter().filter_map(|u| u["path"].as_str().map(str::to_string)).collect();
  Ok((Some(serde_json::json!({ "union": union, "attributes": attributes }).to_string()), named, paths))
}

/// Whether `at` is the commit `from` or one on its line of first parents.
fn stands_on(store: &mut Store, from: Option<Id>, at: &Id) -> bool {
  let mut on = from;
  for _ in 0..100_000 {
    match on {
      Some(id) if id == *at => return true,
      Some(id) => on = Commit::load(store, &id).ok().and_then(|c| c.parents.first().copied()),
      None => return false,
    }
  }
  true
}

/// The commit of this workspace's own the ref had where the workspace last saw it, and that the
/// workspace no longer stands on: a commit it pushed and has since made again (an amend, a reset
/// and a commit). Looked for from that tip down to where the workspace stands on the ref now; a
/// commit of another writer's, reset here, is not one (thirty-fourth round). Nor is one made here
/// and landed by another sending, as `pushed_from_here` has it: that is the sync's to keep, not to
/// take back (ninety-eighth round: refused saying the sync would take it back, which it did not).
fn made_again_of_pushed(store: &mut Store, ws: &Workspace, heard_at: Option<Id>) -> Result<Option<Id>> {
  let Some(tip) = heard_at.filter(|at| !stands_on(store, ws.base, at)) else { return Ok(None) };
  let mut above = Vec::new();
  let mut at = Some(tip);
  for _ in 0..100_000 {
    let Some(id) = at.filter(|id| !stands_on(store, ws.base, id)) else { break };
    above.push(id);
    at = Commit::load(store, &id).ok().and_then(|c| c.parents.first().copied());
  }
  let own = own_on_ref(ws, &above)?;
  Ok(above.into_iter().find(|id| own.contains(&hex(id.as_slice()))))
}

/// Which of `ids`, commits on the ref this workspace follows, are its own there: sent from here,
/// as its log says, and landed on that ref by one of its own sendings, as the server says, asked
/// by the names the workspace gave them (ninety-ninth round: taken from the log alone, which says
/// neither which ref a commit went to nor which of a sending's commits another writer had landed
/// already, a commit another writer landed was taken back off the ref as this workspace's own,
/// and that writer's change with it; and one of its own was taken for another's, by what a
/// sending to another ref was told). A server that does not say is taken at the log's word.
fn own_on_ref(ws: &Workspace, ids: &[Id]) -> Result<std::collections::HashSet<String>> {
  let sent = ws.sent_from_here(false);
  let mut asked: Vec<String> = Vec::new();
  for id in ids.iter().map(|id| hex(id.as_slice())) {
    if sent.contains(&id) && !asked.contains(&id) {
      asked.push(id);
    }
  }
  // What a push of this command was told it landed is known already.
  let mut own: std::collections::HashSet<String> = {
    let heard = HEARD_OWN.lock().unwrap_or_else(|e| e.into_inner());
    asked.iter().filter(|id| heard.contains(id)).cloned().collect()
  };
  asked.retain(|id| !own.contains(id));
  if asked.is_empty() {
    return Ok(own);
  }
  let Ok((url, name)) = remote_of(ws) else {
    own.extend(ws.pushed_from_here().into_iter().filter(|id| asked.contains(id)));
    return Ok(own);
  };
  let sendings = workspace::own_sendings(ws, url, name);
  for named in sendings.chunks(2_048) {
    for part in asked.chunks(2_048) {
      let body: String = named.iter().chain(part).map(|line| format!("{line}\n")).collect();
      let (status, answer) = send(("POST", &format!("{url}/own/{name}")), Some(body.as_bytes()))?;
      // A server from before it was asked does not say: what the log says stands.
      if status == 404 || status == 405 {
        own.extend(ws.pushed_from_here().into_iter().filter(|id| asked.contains(id)));
        return Ok(own);
      }
      if status != 200 {
        return Err(not_answered("which of the commits on the ref this workspace's pushes landed", status, &answer));
      }
      // Only what was asked: a server that names more has not made them this workspace's.
      for id in json(&answer)?["own"].as_array().into_iter().flatten().filter_map(|id| id.as_str()) {
        if part.iter().any(|asked| asked == id) {
          own.insert(id.to_string());
        }
      }
    }
  }
  Ok(own)
}

/// Whether a commit this workspace stands on is `id` made again by a sync or by the server, which
/// keep what a commit says of itself (its message, who made it and when): one made again by the
/// writer (a reset and a commit, an amend) says something else. A commit that is not in the store
/// is taken for one made here. Looked for among the last commits only: the push it was in is one.
fn remade_here(store: &mut Store, ws: &Workspace, id: &Id) -> bool {
  let Ok(was) = Commit::load(store, id) else { return true };
  let mut at = ws.base;
  for _ in 0..1_000 {
    match at {
      Some(on) => {
        let Ok(commit) = Commit::load(store, &on) else { return false };
        if commit.rest == was.rest {
          return true;
        }
        at = commit.parents.first().copied();
      }
      _ => return false,
    }
  }
  false
}

/// What a refused push says of a commit this workspace pushed and has since made again, or gone
/// back below with nothing made since: then the sync brings it back, as the ref only goes forward
/// (seventy-fifth round: a reset alone was said to be a commit made again, and the sync to take
/// back what was taken back).
fn made_again_said(store: &mut Store, ws: &Workspace, pushed: &Id) -> String {
  let subject = Commit::load(store, pushed).ok().map(|c| {
    let said = String::from_utf8_lossy(&c.rest).into_owned();
    said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or_default().to_string()
  });
  // Beside Git, by the id Git has for it.
  let named = crate::git::git_id_of(store, pushed).map_or_else(|_| hex(pushed)[..12].to_string(), |oid| hex(&oid)[..7].to_string());
  let subject = subject.unwrap_or_default();
  if ws.base.is_none_or(|base| stands_on(store, Some(*pushed), &base)) {
    // Where Git is beside the workspace, `nv git revert` is Git's; where it is not, nv does not
    // speak it (eighty-fourth round: the advice named a command nv refused).
    let undo = if crate::colocated::shared(&ws.root) {
      format!("`nv git revert {named}` after the sync makes a commit that does")
    } else {
      format!("after the sync, change back what it changed (`nv git show {named}` shows it) and commit that")
    };
    return format!(
      "\nThe ref has {named} ({subject}), which this workspace pushed and has since gone back below (a reset), with nothing committed since. A ref only goes forward: `nv sync` brings it back; to take back what it did, {undo}."
    );
  }
  format!(
    "\nThe ref has {named} ({subject}), which this workspace pushed and has since made again (an amend, or a reset and a commit). A ref only goes forward: `nv sync` takes the ref's back and puts on it what the commits made again change of what was pushed (each file is merged on what was pushed, so its newer version stands, and what they took back is taken back, and named), and drops what of yours it already has; a change to a commit that was pushed is a commit on top of it."
  )
}

/// Send the workspace's published commits that the ref has not seen, and
/// catch up with the ref. One request per commit: it carries the commit and
/// the file contents the commit names, and its answer carries what the ref
/// went through meanwhile. On a conflict nothing of the workspace changes
/// and the error names the paths; the server has kept the commit aside.
pub fn push(store: &mut Store, ws: &mut Workspace, author: &str) -> Result<Pushed> {
  push_as(store, ws, author, false)
}

/// `push`; with `flatten`, a merge among the commits is sent as one commit on its first parent.
/// A commit is its parents and what it changed against the first of them, so that is the same
/// change, the same message and the same files: only the other line's commits are not in the
/// ref's history, which is one line. The commits after it stand on it as it was sent.
/// A merge `nv git merge` stopped, not concluded: nothing goes to or comes from the ref until it
/// is (fifty-ninth round: a sync and a push went ahead in the middle of it, as `nv commit` and
/// Git's own pull do not).
pub fn refuse_in_stopped_merge(ws: &Workspace, what: &str) -> Result<()> {
  if !crate::colocated::shared(&ws.root) && ws.root.join(".nv").join("git-merge").exists() && !ws.index_ahead() {
    return Err(format!(
      "`nv git merge` stopped, and is not concluded: no {what} until it is. `nv git commit` concludes it, once its files are settled and added, or `nv git merge --abort` undoes it. Nothing was touched"
    ));
  }
  Ok(())
}

pub fn push_as(store: &mut Store, ws: &mut Workspace, author: &str, flatten: bool) -> Result<Pushed> {
  refuse_in_stopped_merge(ws, "push")?;
  crate::colocated::refuse_revert_pending(store, ws)?;
  let mut finished = None;
  let mut done = push_on(store, ws, author, flatten, false, &mut finished)?;
  // What an arrival cut short did when the push finished it is said with what the push did.
  // Where the push landed there is no sync left to take back, of that arrival's either.
  let landed = done.synced.before.is_none();
  done.synced = std::mem::take(&mut done.synced).after(finished);
  if landed {
    done.synced.before = None;
  }
  Ok(done)
}

/// Beside Git, a commit of this workspace's own that a sync left with nothing in it until the
/// files it held out are settled, and those files committed after it by Git (`git commit -a`):
/// pushed, the empty commit would be on the ref under a message that says what it did not do
/// (dogfooding). Refused, with the line that folds what came after it into it, under the messages
/// of all of them: under its message alone, the message of each commit after it and the trailer
/// that says what was settled were gone from the ref (eighty-first round).
fn not_left_empty(store: &mut Store, ws: &Workspace) -> Result<()> {
  if !crate::colocated::shared(&ws.root) {
    return Ok(());
  }
  let empty = workspace::left_empty(store, ws)?;
  let Some((id, subject)) = empty.first() else { return Ok(()) };
  // Something after it: what settled the files. Nothing after it, and the settling is still to commit.
  if workspace::pending(store, ws)?.last().is_some_and(|(last, _)| last == id) {
    return Err(format!(
      "the push was refused: {subject} holds nothing until the files the last sync held out of it are settled. Settle them, `git add` them and `{}`, and push again",
      workspace::git_settling_commit(ws, true)
    ));
  }
  let named = crate::git::git_id_of(store, id)
    .map(|oid| hex(&oid))
    .map_err(|why| format!("the push was refused: {subject} holds nothing, and its Git id is not known: {why}"))?;
  let short = &named[..7];
  Err(format!(
    "the push was refused: {} {} nothing, the files the last sync held out of {} having been committed after {}: {}. Fold everything after the first into it, keeping every message, and push again:\n  $ git reset --soft {short}~1 && git log --reverse --format=%B {short}~1..ORIG_HEAD | git commit -q -F -",
    if empty.len() == 1 { "this commit of yours" } else { "these commits of yours" },
    if empty.len() == 1 { "holds" } else { "hold" },
    if empty.len() == 1 { "it" } else { "them" },
    if empty.len() == 1 { "it" } else { "them" },
    empty
      .iter()
      .map(|(id, subject)| match crate::git::git_id_of(store, id) {
        Ok(oid) => format!("{subject} ({})", &hex(&oid)[..7]),
        Err(_) => subject.clone(),
      })
      .collect::<Vec<_>>()
      .join(", ")
  ))
}

/// The push not heard back from, sent again as it was, and nothing after it: where the workspace
/// stands is found out as a push finds it, and what the push sent is known to have landed or not.
/// Commits made since it are not sent, so that what is still to be made again before anyone sees
/// it (a commit under the runner's provisional message) does not keep the workspace from ever
/// knowing (twenty-eighth round: publish named push, push named rebuild, rebuild named sync or
/// push, and nothing ever sent the push again).
pub fn send_again(store: &mut Store, ws: &mut Workspace, author: &str) -> Result<Pushed> {
  let mut finished = None;
  let mut done = push_on(store, ws, author, false, true, &mut finished)?;
  done.synced = std::mem::take(&mut done.synced).after(finished);
  Ok(done)
}

fn push_on(
  store: &mut Store,
  ws: &mut Workspace,
  author: &str,
  flatten: bool,
  only_unheard: bool,
  finished: &mut Option<Synced>,
) -> Result<Pushed> {
  let (url, name) = remote_of(ws)?;
  let (url, name) = (url.to_string(), name.to_string());
  not_undoing(ws)?;
  not_restoring(ws)?;
  workspace::not_moved_half(ws)?;
  // An arrival a kill cut short is finished first: what it would leave unsettled is known only
  // once it is (killed after noting it, the workspace could otherwise never be moved again).
  *finished = resume(store, ws, &url, author)?;
  let mut done = Pushed::default();
  // Where finishing it left files with both versions, that is this command's doing, and said as
  // what it did: nothing is pushed until they are settled (thirty-second round: refused for
  // markers "from the last sync", the push had written them, and the files around them, unsaid).
  if let Some(stopped) = finished.as_mut().filter(|done| !done.conflicts.is_empty()) {
    stopped.ref_ahead = ref_ahead_said(ws, &url, &name);
    done.synced = Synced::default().after(finished.take());
    return Ok(done);
  }
  settled_or_heard(store, ws, &url, &name).map_err(|e| went_no_further(finished.is_some(), e))?;
  not_left_empty(store, ws)?;
  // The last push was not heard back from, and may have landed: where the workspace stands is
  // asked for, not taken from what it last heard, so that what landed is not sent again (the
  // oracle of formal/stop: a workspace that had synced sent it again, and could be killed before
  // hearing once more; one that had not asked, and caught up).
  let unheard = workspace::unheard_push(ws);
  // What the workspace last heard the ref was at, before it asks where it stands.
  let (heard_at, heard_seq) = (ws.pushed, ws.seq);
  // A commit this workspace pushed and has since made again is not pushed on top of itself: where
  // the commit made again touches no path of what the ref took, the server would put it on the
  // tip, and what it took back would stay there (thirty-fourth round, F5: a file amended out came
  // back on disk and on the ref). The sync takes it back, and names it; nothing is sent. Refused
  // before the workspace asks where it stands: asked, the place found is the commit below the one
  // made again, and kept, it had the next push land on the ref's tip after all (thirty-fifth
  // round).
  if unheard.is_none()
    && let Some(pushed) = made_again_of_pushed(store, ws, heard_at)?
  {
    return Err(format!("the push was refused: nothing was sent.{}", made_again_said(store, ws, &pushed)));
  }
  if unheard.is_some() {
    (ws.pushed, ws.seq) = (None, 0);
  }
  let mut known = find_place(store, ws, &url, &name)?;
  // Found on the ref, it landed: known now, and said as found (mizchi/newvcs#53: the next push
  // said nothing of it, as if nothing had been sent).
  if unheard.is_some() && known {
    done.found += landed_unheard(store, ws, true)?;
  }
  // Where it was found to stand is kept at once, as a sync keeps it: a push the server refuses
  // still learnt it. Not a place below where the workspace last saw the ref (its commits stand on
  // an older one, after a reset below what a sync brought): what it saw is what a restore must
  // not go back past, and kept in its place, a push the server refused hid the sync behind it
  // (seventieth round: a state from before the sync was gone back to, and the next push took the
  // other writer's work off the ref). The push sends from there all the same.
  if known && unheard.is_none() && ws.pushed != heard_at {
    if !first_parent_below(store, ws.pushed, heard_at)? {
      ws.save()?;
    } else if let (Some(found), Some(heard_at)) = (ws.pushed, heard_at) {
      // And while the push, or the sync that catches up after it, works from the place found,
      // what is written down stays where the workspace last saw the ref (seventy-first round:
      // `nv publish`, refused, caught up from there, stopped, and wrote it).
      ws.seen_above = Some((found, heard_at, heard_seq));
    }
  }
  // The published commits the ref has not seen, oldest first. A ref that does
  // not exist yet is started by every commit made since the workspace was.
  // Still not known to have landed, and not found as it was sent: it may have landed on a newer
  // tip, as other commits than the ones sent. The workspace catches up first, as a sync knows its
  // own commits on the ref by what they say and change, and pushes what is left (seventh pass:
  // sent again, they met themselves on the ref, and the push was refused until a sync).
  // Not found, it may still land: the same push is sent again, which gets the answer it got, or
  // the one it would have. Refused, it never lands, the first sending neither (fifteenth round:
  // the workspace stayed unsure, and the setting aside a refused sync advised was refused for it).
  // Not on the line the workspace has now (taken back since: a reset past it, an amend, a soft
  // reset and a commit made again), it is not sent again as it was noted: the server is asked
  // whether it landed, and where it did not, to see that it never does, a first sending still on
  // its way included. Landed, it is sent again below and gets the answer it got (seventy-fourth
  // round: sent again, the commit taken back landed on the ref, and the push said it had been
  // refused with nothing sent).
  withdraw_taken_back(store, ws, &url, &name, "the push goes on with what this workspace has now")?;
  // Nor is it put aside for a new sending where there is more to push: sent again first, as it
  // was, it lands or is refused, and only then is anything more sent (seventy-sixth round: the
  // next push named a new sending, the first was never withdrawn, and arriving after the writer
  // had taken its commit back and been told it never lands, it landed).
  // Sent again before anything else is done: landed on a ref another writer began meanwhile, the
  // push catches up with it below, as with any push that landed apart (eighty-sixth round).
  if !only_unheard && !known && workspace::unheard_push(ws).is_some() {
    ask_again(store, ws, &url, &name, false, &mut done)?;
    if workspace::unheard_push(ws).is_some() {
      return Err(
        "the last push from here, to begin the ref, was sent again and not settled: nothing more was sent. `nv push` again sends it again"
          .into(),
      );
    }
    known = find_place(store, ws, &url, &name)?;
    // Withdrawn or refused, nothing of it landed, and the ref is still to begin: the push goes on
    // with what the workspace has now (eighty-fifth round: it stopped here, saying nothing was
    // pushed, until the next push).
    if !known && done.updated + done.rebased + done.found > 0 {
      return Ok(done);
    }
  }
  if known && workspace::unheard_push(ws).is_some() {
    ask_again(store, ws, &url, &name, true, &mut done)?;
    crate::limits::die_at("push-asked-again");
  }
  // Sent again and landed (or found there) by this command: the catching-up that follows is this
  // push's, as for any push put on a newer tip, and keeps nothing to undo. Going back to before it
  // would have the workspace forget what it knows landed (thirty-second round: `pending` listed the
  // commit again, and the next push said it pushed it a second time).
  let heard_landed = done.updated + done.rebased + done.found > 0;
  let pushed_since = |ws: &Workspace, synced: &mut Synced, landed: bool| {
    if landed {
      workspace::Standing::forget(
        ws,
        "this workspace has pushed since it last synced (if it has synced at all), and going back past a push would make its commits again",
      );
      synced.before = None;
    }
  };
  if known && unheard.is_some() && workspace::unheard_push(ws).is_some() {
    // Said before a file is written: what the files become is a sync's doing, which was not asked
    // for by name (mizchi/newvcs#7: said only after, or not at all where the push was refused).
    if heard_landed {
      eprintln!(
        "nv: the last push from here, not heard back from, was sent again and is on the ref, under ids of the server's making: catching up with the ref first (a sync), then pushing what is left"
      );
    } else {
      eprintln!(
        "nv: the last push from here was not heard back from and is not on the ref as it was sent: catching up with the ref first (a sync), then pushing what is left"
      );
    }
    done.synced = sync(store, ws, author)?;
    pushed_since(ws, &mut done.synced, heard_landed);
    // What is left is not pushed while a file holds both versions: the push stops here.
    if !done.synced.conflicts.is_empty() {
      return Ok(done);
    }
  }
  // The last push landed and did not catch up: it catches up now, as that push would have, and
  // pushes what is left (twenty-fourth round: sent again, the commit that had landed met itself
  // on the ref, and the push was refused for the workspace's own file).
  if known && let Some(landed) = workspace::landed_apart_commit(ws) {
    // Made again since (a reset past it and a commit), it is refused as a push heard back from
    // is: catching up here would put the commit made again on the ref in its place, and take back
    // what it carried, unsaid (fifty-seventh round). The sync takes it back, and names it.
    if !stands_on(store, ws.base, &landed) && !remade_here(store, ws, &landed) {
      return Err(format!("the push was refused: nothing was sent.{}", made_again_said(store, ws, &landed)));
    }
    // Sent again by this command and landed, that is what is said (seventy-third round: a push
    // cut short before it was sent was sent by the next push, which said an earlier one had landed).
    if heard_landed && unheard.is_some() {
      eprintln!(
        "nv: the last push from here, not heard back from, was sent again and is on the ref, under ids of the server's making: catching up with the ref first (a sync), then pushing what is left"
      );
    } else {
      eprintln!(
        "nv: the last push from here landed, and did not catch up with the ref: catching up first (a sync), then pushing what is left"
      );
    }
    done.synced = sync(store, ws, author)?;
    // The workspace knows that push landed: no undo of this catching-up forgets it.
    pushed_since(ws, &mut done.synced, true);
    if !done.synced.conflicts.is_empty() {
      return Ok(done);
    }
  }
  if only_unheard {
    // A ref that is not there yet: the push not heard back from was to start it, and is sent
    // again as it was sent.
    if !known && workspace::unheard_push(ws).is_some() {
      ask_again(store, ws, &url, &name, false, &mut done)?;
    }
    return Ok(done);
  }
  let until = if known { ws.pushed } else { ws.start };
  let mut chain: Vec<Commit> = Vec::new();
  let mut ids: Vec<Id> = Vec::new();
  let mut at = ws.base;
  while let Some(id) = at.filter(|id| Some(*id) != until) {
    let commit = Commit::load(store, &id)?;
    at = commit.parents.first().copied();
    chain.push(commit);
    ids.push(id);
  }
  // A ref begun here begins on what came from a ref the workspace followed before: that is not
  // made here, and is not carried to it as the workspace's (thirtieth round).
  if !known {
    ids.reverse();
    if let Some(at) = workspace::from_another_ref(store, ws, &ids)? {
      chain.truncate(ids.len() - 1 - at);
    }
  }
  // A ref begins on a commit the repository has, or on nothing: one begun on a commit the server
  // was never given would be checked against nothing (thirty-second round). Where the workspace
  // stands on history from elsewhere (imported from Git, or taken from another repository), that
  // history goes with the push, from its first commit, and the ref begins on nothing. A workspace
  // that made nothing itself (a clone of a Git repository, to publish it) starts the ref with that
  // history alone, and the ref ends on the commit the workspace stands on.
  let mut history = 0;
  // Where the ref is there and the workspace stands on it below the commit it was made at, what is
  // from there down to the ref is that history too, not sent yet: the rest of it, where a push that
  // gave the ref the first of it was stopped (a review of the thirty-second round's pull request:
  // taken for the workspace's own commits, thousands of them were refused as too many for one
  // push, with advice to squash them), or more of it than a ref begun before had.
  if known && let Some(at) = ws.start.and_then(|start| ids.iter().position(|id| *id == start)) {
    history = chain.len() - at;
  }
  let below = match chain.last() {
    _ if known => None,
    Some(oldest) => oldest.parents.first().copied(),
    None => ws.base,
  };
  let had = match below {
    Some(base) => server_has(&url, &base)?,
    None => false,
  };
  // A workspace that made nothing itself, on a commit the repository has (on another ref): the ref
  // begins there, and the push carries that commit alone, which the server has (a review of the
  // thirty-second round's pull request: nothing went, the catching up that followed found no ref,
  // and the command said nothing was wrong). A push of a commit the repository has on another ref
  // starts a ref on it as any other push does.
  let mut begun = false;
  if had
    && chain.is_empty()
    && let Some(base) = below
  {
    chain.push(Commit::load(store, &base)?);
    history = 1;
    begun = true;
  }
  if let Some(base) = below
    && !had
  {
    let mut at = Some(base);
    while let Some(id) = at {
      let commit = Commit::load(store, &id).map_err(|why| {
        format!(
          "the ref would begin on {}, which the server does not have, and its history is not in this store to send: {why}",
          &hex(&id)[..12]
        )
      })?;
      at = commit.parents.first().copied();
      chain.push(commit);
      history += 1;
    }
  }
  if chain.is_empty() {
    // Where it was found to stand is kept: the sync that follows starts from it, and keeps only
    // what it learns itself (twenty-third round: re-pointed at its ref under another address, the
    // workspace was told there was nothing to push and went on listing its history as unpushed).
    if ws.pushed != heard_at {
      ws.save()?;
    }
    // What a catching up first did is said with what this one finds.
    let first = std::mem::take(&mut done.synced);
    let caught_up = first.commits > 0 || first.superseded > 0 || first.written > 0 || first.removed > 0;
    done.synced = sync(store, ws, author)?.after(caught_up.then_some(first));
    done.synced.finished = false;
    return Ok(done);
  }
  let own_commits = chain.len() - history;
  // A commit the repository had is not history it was given.
  done.history = if begun { 0 } else { history };
  done.begun = begun;
  // A server takes so many commits in one push (`PUSH_COMMITS_MAX`, `server/src/index.ts`), and
  // a push lands whole: more are made fewer here, by the writer, before anything is sent. The
  // history the workspace stands on is not the writer's to make fewer: what of it does not fit
  // goes ahead, in pushes of its own.
  if own_commits > PUSH_COMMITS_MAX {
    let (n, newest) = (own_commits, own_commits - PUSH_COMMITS_MAX + 1);
    return Err(format!(
      "{n} commits are not pushed, and a push carries {PUSH_COMMITS_MAX} at most. Nothing was sent.\nMake the newest of them fewer: `nv git reset --soft HEAD~{newest}` makes the {newest} newest one change to commit, `nv git commit` commits it, and the push then carries {PUSH_COMMITS_MAX}."
    ));
  }
  // What a server refuses for what a commit says (Git's `fsck` would refuse it too) is refused
  // here, by Git's id, before anything is sent (hundred and first round: a history imported with a
  // NUL in one message was refused by the server in a sentence that named no commit).
  for commit in chain.iter().rev() {
    if let Some(why) = crate::commit::header_refusal(&commit.rest) {
      let id = object_id(Kind::Commit, &commit.encode());
      let named = crate::git::git_id_of(store, &id).map(|oid| hex(&oid)).unwrap_or_else(|_| format!("{} (nv's id)", hex(&id)));
      return Err(format!(
        "commit {named} is not pushed: {why}. A server takes what Git's `fsck` takes, and nothing was sent.\nMake it again without that (`git commit --amend` for the newest, `git rebase` for one before it) and push again."
      ));
    }
  }
  // A file holding both versions between a sync's markers is not published, however it was
  // committed (with `nv git commit` after a restore, the sync's own note is gone).
  // Of the workspace's own commits: the history it stands on was made elsewhere, as it is.
  for commit in &chain[..own_commits] {
    for (path, entry) in &commit.changes {
      let Some(entry) = entry.filter(|e| !e.is_dir() && e.mode != MODE_GITLINK) else { continue };
      let Some(bytes) = store.get(&entry.id)? else { continue };
      if crate::drivers::holds_both(&ws.root, path, &bytes) {
        // A commit after it does not take the markers out of the one that has them: the commits
        // not pushed are made one again, with the file settled.
        let back = own_commits;
        return Err(format!(
          "`{}` has lines that are the markers a sync writes where it cannot merge, in a commit not pushed yet. Nothing was sent.\nIf a sync left them, a commit on top does not take them out. Commit again, with the file settled: `nv git reset --soft HEAD~{back}` (what the {back} not pushed made becomes changes to commit), edit the file to what it should be, `nv git add` it, `nv git commit`, and push again. {}",
          String::from_utf8_lossy(path),
          crate::drivers::MEANT
        ));
      }
    }
  }
  // A ref is one line of commits. A merge has a second parent the ref would not have, and whoever
  // synced it could not read its history.
  if let Some(at) = chain.iter().position(|commit| commit.parents.len() > 1).filter(|_| !flatten) {
    let said = workspace::subject_of(&chain[at].rest);
    // One of the history the ref is to be given, which nobody here made.
    let given = if at >= own_commits {
      format!(
        " It is in the history this workspace stands on ({history} commits), which the server does not have and a ref begun here is given first, as a ref begins on a commit the repository has or on nothing."
      )
    } else {
      String::new()
    };
    return Err(format!(
      "the commit \"{said}\" is a merge of two lines of commits, and a ref holds one line: it cannot be pushed as it is.{given}\nNothing was sent. `nv push <dir> --flatten` sends it as one commit on its first parent: the same changes under the same message, and the commits of the line it merged not in the ref's history."
    ));
  }
  // Every content the history and the push name, here before any of it is sent: a part of the
  // history that lands starts the ref, and a refusal after it would not be one of a push that sent
  // nothing (a review of the thirty-second round's pull request: refused so, the ref had begun).
  if history > 0 && !begun {
    for (_, entry) in chain.iter().flat_map(|commit| &commit.changes) {
      let Some(entry) = entry.filter(|e| !e.is_dir() && e.mode != MODE_GITLINK) else { continue };
      if !store.contains(&entry.id) && store.get(&entry.id)?.is_none() {
        return Err(not_here(&entry.id));
      }
    }
  }
  chain.reverse();
  // Each merge on its first parent alone, and what follows on it as it is sent.
  let mut merged_lines: Vec<Id> = Vec::new();
  let mut sent_as: Option<Id> = None;
  for commit in chain.iter_mut() {
    if let (Some(before), Some(parent)) = (sent_as, commit.parents.first_mut()) {
      *parent = before;
    }
    if commit.parents.len() > 1 {
      merged_lines.extend(commit.parents.drain(1..));
    } else if sent_as.is_none() {
      continue;
    }
    // In the store before it is sent: the note of a push not heard back from names the last
    // commit as it was sent, and whoever reads the note walks down from it.
    sent_as = Some(store.put(Kind::Commit, &commit.encode(), None)?);
  }
  if sent_as.is_some() {
    store.flush()?;
  }
  done.flattened = merged_lines;
  // The history that does not fit in the push goes ahead of it, from its first commit, a push at
  // a time; the push then stands on the last of them.
  // The push carries one commit at least: history alone whose last commit is past what a part of it
  // carries goes as that commit alone, last (a review of the thirty-second round's pull request:
  // all of it went ahead, and the push had nothing left to carry).
  let ahead = chain.len() - within_a_push(chain.iter().rev(), own_commits).max(1);
  if ahead > 0 {
    let (tip, seq) = send_ahead(store, ws, &url, &name, &chain[..ahead], &mut done)?;
    chain.drain(..ahead);
    (ws.pushed, ws.seq) = (Some(tip), seq);
  }
  // A workspace starting a ref may find, by the time its push arrives, that
  // another started it first. Either way the ref and this workspace agree on
  // the commit this work was made on.
  if ws.pushed.is_none() {
    ws.pushed = chain[0].parents.first().copied();
  }
  let seen_before = ws.pushed;
  // A commit the repository has names what it has: it goes alone, and a workspace that sees part of
  // the tree needs nothing of the rest of it.
  let (body, stated) = if begun {
    let mut body = Vec::new();
    frame(&mut body, &chain[0].encode());
    (body, false)
  } else {
    push_body(store, ws, &url, &chain, &mut done)?
  };
  // From here until an answer is heard, the push may land without this workspace knowing.
  let last = object_id(Kind::Commit, &chain.last().expect("a push carries a commit").encode());
  // And after where it was sent: sent again so, it gets the answer it got, or the one it would.
  // On the disk before the push is sent: a machine that goes down while the push lands must not
  // come up without it, taking the commits for ones not pushed (`formal/crash`).
  store.durable()?;
  // And the workspace's own last commit, which is the one sent unless a merge was flattened.
  let own = ws.base.map_or("-".to_string(), |id| hex(&id));
  // And how many of those sent, from the first, are the history a ref begun here is given: sent
  // again where the ref has it, they are not this workspace's to send or to count.
  let given = history.saturating_sub(ahead);
  // Its own commits as sent, in its log: on the ref, they are what it published, and a commit made
  // again after them takes back what they changed and the new one does not (thirty-eighth round:
  // a commit the log said was made here, though another workspace pushed it after this one had set
  // it aside, was taken back so). A line lost to a kill leaves them taken for someone else's.
  let sent: Vec<Id> = chain[given.min(chain.len())..].iter().map(|commit| object_id(Kind::Commit, &commit.encode())).collect();
  ws.log_all("pushed", &sent)?;
  // And the name it gives this sending, which nobody else knows: withdrawn, it is that sending that
  // never lands, not its commit, which may be pushed again (seventy-fifth round).
  let sending = sending_name();
  // Whether an earlier sending is still not heard back from: refused now, it may have landed then.
  let earlier = workspace::unheard_push(ws).is_some();
  workspace::note_sending(ws, &url, &name, &sending)?;
  crate::write_durable(&workspace::unheard(ws), format!("{} {} {} {own} {given} {sending}\n", chain.len(), hex(&last), ws.seq))?;
  crate::limits::die_at("push-noted");
  let stated_flag = if stated { "&stated=1" } else { "" };
  // What the others changed comes with the answer, where the push lands on a newer tip.
  let inline = inline_asked(&ws.prefixes);
  let (status, answer) = send(
    ("POST", &format!("{url}/push/{name}?after={}&commits={}{stated_flag}&z=1{inline}&sending={sending}", ws.seq, chain.len())),
    Some(&body),
  )
  .inspect_err(|why| {
    // Refused for who asked, or for the ref's rule, before its body was read: nothing of this
    // sending lands, and it is heard back from (seventy-seventh round: the note stayed, and the
    // workspace could not be pointed at another ref, as the refusal advised, nor restored).
    // Nor is what it sent this workspace's on the ref, should another writer push the same commit
    // objects (ninety-eighth round: the "pushed" line stayed, and the other's landing was taken
    // for this one's).
    if !earlier && refused_unread(why) {
      let _ = ws.log_all("unsent", &sent);
      let _ = std::fs::remove_file(workspace::unheard(ws));
    }
  })?;
  crate::limits::die_at("push-unheard");
  // An answer that is no answer (a busy server's 503, a proxy's 502): not heard. The push may have
  // landed or not; the next push asks which (twenty-second round: "the answer is not JSON").
  if status >= 500 {
    return Err(unheard_push_said(status, &answer));
  }
  // Cut short or garbled, the answer is no answer either (thirtieth round).
  let (answer, inlined) =
    with_contents(&answer, !inline.is_empty()).map_err(|_| unheard_push_said(status, b"the answer was cut short or garbled on its way"))?;
  // Heard: refused, or landed and caught up with below. Known either way, unless catching up fails.
  let note = workspace::unheard(ws);
  let heard = || {
    let _ = std::fs::remove_file(&note);
  };
  // The answer a push of the same commits got before, where one landed them: the ref has gone on
  // past it when what came since goes further than where they landed. Found, not pushed now; and
  // the ref is where what came says (twenty-seventh round: a fork pushing what the workspace it
  // came from had pushed was told "pushed", and "now at" the commit that push landed).
  let furthest = furthest_step(&answer);
  let found_again = given_again(&answer);
  // On the ref already, landed by another sending of the same commit objects: another writer's,
  // which made the same commit (one identity, one second, one change). Found, and not this
  // workspace's to take back off the ref when it makes them again (ninety-eighth round: the answer
  // was taken for this push's landing, and the other writer's change was lost).
  let theirs = answer["theirs"].as_bool() == Some(true) && matches!(answer["status"].as_str(), Some("updated" | "rebased"));
  if theirs {
    ws.log_all("theirs", &sent)?;
  }
  scoped_of(&mut done, &answer);
  match answer["status"].as_str() {
    _ if found_again || theirs => done.found += own_commits,
    Some("updated") => {
      done.updated += own_commits;
    }
    Some("rebased") => {
      done.rebased += own_commits;
      done.merged_on_server = answer["merged"].as_array().into_iter().flatten().filter_map(|p| p.as_str().map(str::to_string)).collect();
    }
    Some("conflict") => {
      heard();
      let paths: Vec<&str> = answer["paths"].as_array().into_iter().flatten().filter_map(|p| p.as_str()).collect();
      // The ref's tip as last seen is not under what was sent: a commit this workspace pushed was
      // made again here (an amend, a reset and a commit), and what the ref took is its own.
      let remade = made_again_of_pushed(store, ws, heard_at).ok().flatten().map(|pushed| made_again_said(store, ws, &pushed));
      // What the ref took is not what it took since this workspace last saw it, where that was
      // this workspace's own commit.
      let behind = answer["behind"]
        .as_u64()
        .filter(|_| remade.is_none())
        .map(|n| format!(" took {n} {} since this workspace last saw it, and", if n == 1 { "commit" } else { "commits" }))
        .unwrap_or_default();
      return Err(format!(
        "the push was refused: the ref{behind} has changes to the same paths: {}.\n`nv sync` brings them in and merges them with yours where they merge as text, and names any that do not; then push again{}",
        paths.join(", "),
        remade.unwrap_or_default()
      ));
    }
    // A ref that is not there: the server has not the commit the push would begin it on, though it
    // said it had (thirty-second round: a ref begins on a commit the repository has, or on nothing).
    Some("unknown-base") if !known => {
      heard();
      return Err(
        "the server does not have the commit this push would begin the ref on, though it said it had: nothing was pushed, and the same push again asks anew".to_string(),
      );
    }
    Some("unknown-base") => {
      heard();
      return Err(
        "the ref never was at this workspace's base commit. If the server told this workspace wrongly where it stood, `nv remote <dir> <url> <ref>` again makes it ask anew".to_string(),
      );
    }
    _ => {
      heard();
      // A server from before contents were sent compressed takes each frame for the content.
      let older = if answer["error"].as_str().is_some_and(|said| said.contains("was not sent")) {
        // What this workspace noted the repository took is not taken on its word again: the same
        // push sends every large file anew.
        let _ = std::fs::remove_file(large_sent_note(ws));
        "\n(Large files this workspace noted the repository had are sent again by the next push. A server older than this nv says this of every push: it does not take contents compressed, and has to be brought up to date.)"
      } else {
        ""
      };
      return Err(format!("the server refused the push: {answer}{older}"));
    }
  }
  // Heard landed: the catching up that follows does not ask the server about this sending again.
  *HEARD_LANDED.lock().unwrap_or_else(|e| e.into_inner()) = Some(sending.clone());
  // Its own commits as they landed: taken with the others', and not counted among them.
  done.landed = answer["commits"].as_array().into_iter().flatten().filter_map(|id| id_of(id).ok()).collect();
  if !theirs {
    log_landed(ws, &done.landed);
    HEARD_OWN.lock().unwrap_or_else(|e| e.into_inner()).extend(done.landed.iter().map(|id| hex(id.as_slice())));
  }
  take_commits(store, &url, &answer)?;
  let came: Vec<Id> = steps(&answer).collect();
  let kept = keep_inlined(store, &came, inlined)?;
  // The ref's commits since the workspace last looked, less its own: counted whether or not the
  // store had them already, as a store shared with other workspaces does (twelfth round).
  done.synced.commits += steps(&answer).filter(|id| !done.landed.contains(id)).count();
  let landed = id_of(&answer["commit"])?;
  // What the push landed as stands on where the ref was when the workspace last saw it.
  if let Err(why) = forward(store, seen_before, &landed) {
    (ws.pushed, ws.seq) = (None, 0);
    ws.save()?;
    return Err(format!("the push landed, but {why}"));
  }
  // The commits the server merged this workspace's with: those of others, since the workspace
  // last saw the ref, that change a path it merged.
  if !done.merged_on_server.is_empty() {
    let merged: std::collections::HashSet<&[u8]> = done.merged_on_server.iter().map(|path| path.as_bytes()).collect();
    let (mut at, mut walked) = (Some(landed), 0);
    while let Some(id) = at.filter(|id| Some(*id) != seen_before && walked < 100_000) {
      let commit = Commit::load(store, &id)?;
      if !done.landed.contains(&id) && commit.changes.iter().any(|(path, _)| merged.contains(path.as_slice())) {
        let said = String::from_utf8_lossy(&commit.rest).into_owned();
        done.merged_with.push(said.split_once("\n\n").and_then(|(_, message)| message.lines().next()).unwrap_or_default().to_string());
      }
      at = commit.parents.first().copied();
      walked += 1;
    }
    done.merged_with.reverse();
  }
  let tip = match furthest.filter(|_| gone_past(&answer)) {
    Some((seq, id)) => Some(Tip { id, seq }),
    None => Some(Tip { id: landed, seq: answer["seq"].as_u64().unwrap_or(0) }),
  };
  if let Some(tip) = tip {
    let commits = done.synced.commits;
    let landed_at = tip.seq;
    // Refused, the catching up touched nothing: the workspace still stands where it last saw the
    // ref, and the note of the push stays until a catching up finds it there (seventeenth round:
    // forgetting where it stood made the ref go back to it, `restore pushed` refused, and the
    // push its own taken for someone else's).
    // The push was heard back from, all the same: where it landed is known, and the next catching
    // up finds its commits on the ref by what they are. A note of it left would have the next push
    // forget where the workspace stands, and say a push went unheard that was not.
    let _ = landed_at;
    let arrived = arrive(store, ws, &url, tip, author, Staging::Unstage);
    if arrived.is_err() {
      // What landed is known as pushed, until a catching up takes it in: before the note of the
      // push goes, so that a kill between leaves the push to be asked about again.
      // Not written, the push landed all the same, and is said to have (seventieth round: only
      // the note was named, and the commit read as not pushed). The note of the push sent stays,
      // and the next push asks the ref about it.
      if let Some(last) = ws.base {
        workspace::note_landed_apart(ws, &last).map_err(|why| {
          format!("the push landed: its commits are on the ref. That it landed could not be noted ({why}); the next push or sync asks the ref and takes them in")
        })?;
      }
      heard();
    }
    done.synced = arrived.map_err(|why| {
      format!(
        "the push landed: its {} are on the ref. Catching up with the ref afterwards did not come about, and the files are as they were:\n{why}",
        if chain.len() == 1 { "commit is".to_string() } else { format!("{} commits are", chain.len()) }
      )
      .replace("commit is are on", "commit is on")
      .replace("commits are are on", "commits are on")
    })?;
    done.synced.commits = commits;
    done.synced.contents_fetched += kept;
    // Its own commits under the ids the ref gave them are the push itself, not commits dropped.
    done.synced.superseded = 0;
  }
  // Where the workspace stands now, on the disk before the note goes: a file system that keeps
  // renames in no order may otherwise keep the removal and lose the workspace's file, and the push
  // is forgotten (`formal/crash`, the weak file system).
  ws.save_durable()?;
  heard();
  let _ = std::fs::remove_file(workspace::landed_apart(ws));
  // What was pushed stands on what the last sync brought: there is no sync left to take back, and
  // none is offered (second pass: the push said `before-sync` undid it, which then had nothing).
  workspace::Standing::forget(
    ws,
    "this workspace has pushed since it last synced (if it has synced at all), and going back past a push would make its commits again",
  );
  done.synced.before = None;
  Ok(done)
}

/// The push not heard back from, sent again as it was: the same commits after the same position.
/// The server answers a push that landed with where it landed; one that did not is checked now,
/// against everything the ref took since that position, which only grows. Refused, it never
/// lands, and the note goes. Landed, the note stays until the catching up finds it on the ref.
/// `known`: the ref is there.
fn ask_again(store: &mut Store, ws: &mut Workspace, url: &str, name: &str, known: bool, done: &mut Pushed) -> Result<()> {
  let Some((count, last, Some(after))) = workspace::unheard_sent(ws) else { return Ok(()) };
  let mut chain = Vec::new();
  let mut at = Some(last);
  while let Some(id) = at.filter(|_| chain.len() < count) {
    let commit = Commit::load(store, &id)?;
    at = commit.parents.first().copied();
    chain.push(commit);
  }
  if chain.len() != count {
    return Ok(());
  }
  chain.reverse();
  // A push to begin the ref carried the history the workspace stands on ahead of its own commits.
  // Where the server has that history now (the ref was begun since, by that push or another), it
  // goes no more: the server knows a push sent again by its last commit, and what is counted is
  // the workspace's own (thirty-second round: "pushed 2 commits", the first commit imported from
  // Git among them, and its files sent again).
  // The ref, where it is there, has to have it in its own history: a commit the repository has on
  // another ref is no base for a push to this one, which the server refuses as on an unknown base,
  // where the push as it was sent would land (a review of the thirty-second round's pull request).
  // A ref not there yet is begun on a commit another ref has, as a push begins one.
  let history = workspace::unheard_history(ws).min(count.saturating_sub(1));
  let mut left_out = false;
  if history > 0
    && let Some(base) = chain[history].parents.first().copied()
    && if known { ref_holds(url, name, &base)? } else { server_has(url, &base)? }
  {
    chain.drain(..history);
    left_out = true;
  }
  let (sent, count) = (chain.len(), count - history);
  let mut sending = Pushed::default();
  let (body, stated) = push_body(store, ws, url, &chain, &mut sending)?;
  let stated_flag = if stated { "&stated=1" } else { "" };
  // The same sending, as it was named: withdrawn, it is refused; landed, it gets its answer.
  let named = workspace::unheard_sending(ws).map_or(String::new(), |sending| format!("&sending={sending}"));
  let (status, answer) = send(("POST", &format!("{url}/push/{name}?after={after}&commits={sent}{stated_flag}&z=1{named}")), Some(&body))
    .inspect_err(|why| {
      // Refused before it was read (the ref's rule, a key that may not write), this request lands
      // nothing, and the first sending may still come: withdrawn, it never lands, and is heard
      // back from; landed, it is the sync's to find (seventy-eighth round: the note stayed, and the
      // workspace could not go to the ref the refusal sent it to).
      if refused_unread(why)
        && let Some(sending) = workspace::unheard_sending(ws)
        && withdrawn(ws, url, name, &last, &sending).unwrap_or(false)
      {
        let _ = std::fs::remove_file(workspace::unheard(ws));
      }
    })?;
  if status >= 500 {
    return Err(unheard_push_said(status, &answer));
  }
  match json(&answer)?["status"].as_str() {
    // Sent without the history it carried, it is not the push as it was sent: refused on its
    // base, it says nothing of whether that push landed, and the note stays (the review above).
    Some("unknown-base") if left_out => {}
    // Withdrawn, the sending never lands, as a refusal (eighty-fifth round: the answer to the
    // withdrawal was lost, the commit brought back, and every push sent the withdrawn sending again,
    // and said it was not settled; a ref to begin was never begun).
    Some("conflict" | "unknown-base" | "withdrawn") => {
      let _ = std::fs::remove_file(workspace::unheard(ws));
    }
    // Landed now, or found landed: where the workspace stands is asked for once more, and the push
    // is known as its own (twenty-second round: sent again after a 503, it landed, and the push
    // said it had not been heard back from and that there was nothing to push).
    // Only where what was sent is still this workspace's line: a sync since has made its commits
    // again, and the ones that landed are not in its history (the push that follows sends the
    // line it has now, and the server takes what the tip has already as nothing).
    Some(how @ ("updated" | "rebased")) if holds_commit(store, ws.base, ws.pushed, last)? => {
      // Said as what this push did: it sent them, and they are on the ref (twenty-third round:
      // "nothing to push", for commits this push had just sent).
      // Found there, not landed now: said as such (twenty-seventh round: told "pushed", with the
      // tip the first push left, the ref having gone on since).
      // Landed now where the first never reached the server: said as pushed.
      said_landed(done, &answer, how, count, &sending);
      (ws.pushed, ws.seq) = (None, 0);
      // Asked all the same: a sending answered as found may have found another writer's push of
      // the same commit object (ninety-seventh round).
      if find_place(store, ws, url, name)? {
        landed_unheard(store, ws, true)?;
      }
      // Sent to begin the ref, it landed on a beginning another writer made while it was on its
      // way, under ids of the server's making: noted as landed apart, as below, so that the push
      // catches up and goes on (eighty-sixth round: it said it was sent again and not settled,
      // nothing more sent, and the push after counted it again).
      if !known && workspace::unheard_push(ws).is_some() {
        let own = workspace::unheard_own(ws).filter(|own| holds_commit(store, ws.base, ws.pushed, *own).unwrap_or(false)).unwrap_or(last);
        log_landed(ws, &done.landed);
        workspace::note_landed_apart(ws, &own).map_err(|why| {
          format!("the push landed: its commits are on the ref. That it landed could not be noted ({why}); the next push or sync asks the ref and takes them in")
        })?;
        let _ = std::fs::remove_file(workspace::unheard(ws));
      }
    }
    // Landed, as sent, where the workspace has since made those commits again on top of the ref
    // (an arrival cut short and finished): heard back from all the same, and the note goes
    // (twenty-fourth round: it stayed, every push said the last was not heard back from, and
    // `restore pushed` was refused for good).
    // Or landed as another commit than any on this workspace's line (a merge sent flattened): not
    // caught up with either way. Noted as a push that landed apart, the push that follows catches
    // up first, as a sync knows its own commits by what they are, and that catching up takes the
    // note away (a review of the pull request: forgotten, the landed merge was sent again with
    // what followed it, and met itself on the ref). The note first, then the other goes.
    // Noted as the workspace's own commit, where a merge was sent flattened: the one sent is on
    // no line of the workspace's, and `pending` and `restore pushed` would not know it (a review
    // of the pull request).
    Some(how @ ("updated" | "rebased")) => {
      // Said as what this push did, as above: sent now and landed, or found there (thirty-second
      // round: "nothing to push", in the command that had just landed the commit).
      said_landed(done, &answer, how, count, &sending);
      log_landed(ws, &done.landed);
      let own = match workspace::unheard_own(ws) {
        Some(own) if holds_commit(store, ws.base, ws.pushed, own)? => own,
        _ => last,
      };
      workspace::note_landed_apart(ws, &own).map_err(|why| {
        format!("the push landed: its commits are on the ref. That it landed could not be noted ({why}); the next push or sync asks the ref and takes them in")
      })?;
      let _ = std::fs::remove_file(workspace::unheard(ws));
    }
    _ => {}
  }
  Ok(())
}

/// What the server said the push changed of the paths another key declared it works on.
fn scoped_of(done: &mut Pushed, answer: &serde_json::Value) {
  for held in answer["scoped"].as_array().into_iter().flatten() {
    let s = |name: &str| held[name].as_str().unwrap_or_default().to_string();
    done.scoped.push((s("path"), s("by"), s("held")));
  }
}

/// A push sent again that landed now, or was found landed: counted as what it is, with what it sent.
fn said_landed(done: &mut Pushed, answer: &[u8], how: &str, count: usize, sending: &Pushed) {
  if let Ok(answer) = json(answer) {
    scoped_of(done, &answer);
    if given_again(&answer) {
      done.found += count;
    } else if how == "updated" {
      done.updated += count;
    } else {
      done.rebased += count;
    }
    if how == "rebased" {
      let landed: Vec<Id> = answer["commits"].as_array().into_iter().flatten().filter_map(|id| id_of(id).ok()).collect();
      // The workspace's own, the last of them: history sent ahead of them is not.
      done.landed = landed[landed.len().saturating_sub(count)..].to_vec();
    }
  }
  done.contents_sent += sending.contents_sent;
  done.large_sent += sending.large_sent;
}

/// The furthest step on the ref an answer tells of: its position and commit.
fn furthest_step(answer: &serde_json::Value) -> Option<(u64, Id)> {
  answer["since"]
    .as_array()
    .into_iter()
    .flatten()
    .filter_map(|step| Some((step["seq"].as_u64()?, id_of(&step["id"]).ok()?)))
    .max_by_key(|(seq, _)| *seq)
}

/// Whether an answer to a push is the one a push of the same commits got before: it says so
/// (`again`), or, from a server that does not say it, the ref has gone on past where they landed.
/// A push that lands now lands on the tip, nothing after it.
fn given_again(answer: &serde_json::Value) -> bool {
  matches!(answer["status"].as_str(), Some("updated" | "rebased")) && (answer["again"].as_bool() == Some(true) || gone_past(answer))
}

/// Whether the ref has gone on past where a push landed, as the answer to it has the ref.
fn gone_past(answer: &serde_json::Value) -> bool {
  furthest_step(answer).is_some_and(|(seq, _)| seq > answer["seq"].as_u64().unwrap_or(u64::MAX))
}

/// Whether the repository at `url` has the commit `id`: one a ref may begin on, unless it is a push
/// kept aside, which the push is then refused for.
fn server_has(url: &str, id: &Id) -> Result<bool> {
  let (status, answer) = send(("GET", &format!("{url}/commits/{}", hex(id))), None)?;
  match status {
    200 => Ok(true),
    404 => Ok(false),
    _ => Err(not_answered("whether it has the commit the ref would begin on", status, &answer)),
  }
}

/// Given the ref it already follows again (`nv remote`), whether the workspace's place there
/// stands: `Some(false)` when the server says the ref's history does not hold the commit the
/// workspace last saw of it (a lying server told it a false place), `None` when nothing was
/// heard. Where it stands is kept unless the ref says otherwise (fifty-ninth round: it was
/// forgotten whenever the ref was given again, and an amend of a pushed commit went through).
pub fn place_stands(ws: &Workspace, url: &str, name: &str) -> Option<bool> {
  let pushed = ws.pushed?;
  ref_holds(url, name, &pushed).ok()
}

/// Whether the ref has this commit in its own history: what a push on it is checked against.
fn ref_holds(url: &str, name: &str, id: &Id) -> Result<bool> {
  let (status, answer) = send(("POST", &format!("{url}/locate/{name}")), Some(id.as_slice()))?;
  match status {
    200 => Ok(json(&answer).ok().and_then(|answer| id_of(&answer["id"]).ok()) == Some(*id)),
    404 => Ok(false),
    _ => Err(not_answered("whether the ref has the commit a push sent again would stand on", status, &answer)),
  }
}

/// Send `history`, oldest first, ahead of a push that starts a ref: the commits the workspace
/// stands on that the server does not have and that do not fit in the push, a push of at most
/// `PUSH_COMMITS_MAX` at a time, from the first commit of the history. Where the ref then stands:
/// the last of them, and its position. Nothing of the workspace changes: sent again (the answer
/// lost, or the command killed), a push of the same commits gets the answer it got, and the next
/// `nv push` finds where the workspace stands on the ref as for any other.
fn send_ahead(store: &mut Store, ws: &Workspace, url: &str, name: &str, history: &[Commit], done: &mut Pushed) -> Result<(Id, u64)> {
  let mut at: Option<(Id, u64)> = None;
  let mut rest = history;
  // How many of them the ref has taken so far.
  let mut taken = 0;
  while !rest.is_empty() {
    let (part, after) = rest.split_at(within_a_push(rest.iter(), 0).max(1));
    rest = after;
    let mut sending = Pushed::default();
    // What is not there to send is looked for before the first part goes (`push_on`); what a part
    // still finds missing (a content below a directory it sets whole that the server could not find
    // for itself) is said as what it is, after the parts before it landed.
    let (body, stated) = push_body(store, ws, url, part, &mut sending).map_err(|why| match taken {
      0 => why,
      _ => format!(
        "{} The ref took the first {taken} of the {} commits of history before it; the same push again goes on from there",
        why.trim_end_matches("Nothing was sent").trim_end(),
        history.len()
      ),
    })?;
    let stated_flag = if stated { "&stated=1" } else { "" };
    let (status, answer) = send(("POST", &format!("{url}/push/{name}?commits={}{stated_flag}&z=1", part.len())), Some(&body))?;
    if status >= 500 {
      return Err(unheard_push_said(status, &answer));
    }
    let answer = json(&answer)?;
    let last = object_id(Kind::Commit, &part.last().expect("a part carries a commit").encode());
    let landed = match answer["status"].as_str() {
      // Put on what another writer pushed meanwhile ("rebased") is landed too, and not as sent: said
      // below as what it is (ninetieth round: it was said as a refusal).
      Some("updated" | "rebased") => id_of(&answer["commit"])?,
      _ => {
        return Err(format!(
          "the server refused the history this workspace stands on, sent ahead of the push as a ref begins on a commit the repository has or on nothing ({} of its {} commits taken before): {answer}",
          taken,
          history.len()
        ));
      }
    };
    // Taken as it was sent, or it is not this history: another writer started the ref meanwhile.
    if landed != last {
      return Err(format!(
        "the ref `{name}` took other commits while the history this workspace stands on was sent ahead of the push: it is at {}, where {} was sent. Nothing of this workspace changed; `nv sync` takes the ref as it is",
        &hex(&landed)[..12],
        &hex(&last)[..12]
      ));
    }
    done.contents_sent += sending.contents_sent;
    done.large_sent += sending.large_sent;
    done.adopted += sending.adopted;
    at = Some((landed, answer["seq"].as_u64().unwrap_or(0)));
    taken += part.len();
    // A part of the history has landed and the rest has not: the push again goes on from there.
    crate::limits::die_at("push-history-part");
  }
  at.ok_or_else(|| "no history to send ahead".to_string())
}

/// Whether `wanted` is on the first-parent line from `from` down to (not into) `until`.
/// The commits `from` stands on, itself included: at most 100,000, as only a refusal asks.
/// The commits below these, themselves included, as `history_of` walks them.
fn history_of_all(store: &mut Store, from: &[Id]) -> Result<std::collections::HashSet<Id>> {
  let mut seen = std::collections::HashSet::new();
  let mut todo: Vec<Id> = from.to_vec();
  while let Some(id) = todo.pop() {
    if seen.len() >= 100_000 || !seen.insert(id) {
      continue;
    }
    todo.extend(Commit::parents_of(store, &id)?);
  }
  Ok(seen)
}

fn history_of(store: &mut Store, from: Option<Id>) -> Result<std::collections::HashSet<Id>> {
  let mut seen = std::collections::HashSet::new();
  let mut todo: Vec<Id> = from.into_iter().collect();
  while let Some(id) = todo.pop() {
    if seen.len() >= 100_000 || !seen.insert(id) {
      continue;
    }
    todo.extend(Commit::parents_of(store, &id)?);
  }
  Ok(seen)
}

/// The commits a merge brought in that neither its first parent nor the ref has: those below its
/// other parents, short of the ref's commits since the common point (`theirs`), of the common
/// point, and of what its first parent's line has since then. Oldest first, each after its
/// parents, as `git cherry-pick` takes them.
fn carried_by(
  store: &mut Store,
  parents: &[Id],
  theirs: &std::collections::HashSet<Id>,
  common: Option<Id>,
  below: &std::collections::HashSet<Id>,
) -> Result<Vec<Id>> {
  let Some((first, others)) = parents.split_first() else { return Ok(Vec::new()) };
  let mut first_line = std::collections::HashSet::new();
  let mut todo = vec![*first];
  while let Some(id) = todo.pop() {
    if Some(id) == common || theirs.contains(&id) || below.contains(&id) || first_line.len() > 10_000 || !first_line.insert(id) {
      continue;
    }
    todo.extend(Commit::parents_of(store, &id)?);
  }
  let mut found: Vec<(Id, Vec<Id>)> = Vec::new();
  let mut looked = std::collections::HashSet::new();
  let mut todo: Vec<Id> = others.to_vec();
  while let Some(id) = todo.pop() {
    if Some(id) == common
      || theirs.contains(&id)
      || below.contains(&id)
      || first_line.contains(&id)
      || looked.len() > 10_000
      || !looked.insert(id)
    {
      continue;
    }
    let up = Commit::parents_of(store, &id)?;
    todo.extend(up.iter().copied());
    found.push((id, up));
  }
  // Each after those of its parents that are carried too.
  let mut ordered = Vec::with_capacity(found.len());
  let mut placed = std::collections::HashSet::new();
  while !found.is_empty() {
    let before = found.len();
    found.retain(|(id, up)| {
      if up.iter().all(|parent| placed.contains(parent) || !looked.contains(parent)) {
        ordered.push(*id);
        placed.insert(*id);
        false
      } else {
        true
      }
    });
    if found.len() == before {
      ordered.extend(found.drain(..).map(|(id, _)| id));
    }
  }
  Ok(ordered)
}

fn holds_commit(store: &mut Store, from: Option<Id>, until: Option<Id>, wanted: Id) -> Result<bool> {
  let mut at = from;
  let mut walked = 0;
  while let Some(id) = at.filter(|id| Some(*id) != until && walked < 10_000) {
    if id == wanted {
      return Ok(true);
    }
    at = Commit::parents_of(store, &id)?.first().copied();
    walked += 1;
  }
  Ok(false)
}

/// A name for a sending of a push: 16 bytes nobody else could have chosen, in hex.
fn sending_name() -> String {
  use std::io::Read;
  let mut bytes = [0u8; 16];
  let read = std::fs::File::open("/dev/urandom").and_then(|mut random| random.read_exact(&mut bytes));
  if read.is_err() {
    // Where there is no such device: the moment, the process and where its stack is, hashed.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let here = &bytes as *const _ as usize;
    let mixed = blake3::hash(format!("{now} {} {here}", std::process::id()).as_bytes());
    bytes.copy_from_slice(&mixed.as_bytes()[..16]);
  }
  bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `wanted` is on the workspace's line, from `from` down its first parents to `until`. A
/// line too long to walk is taken as holding it: what may still be the writer's is not withdrawn.
fn line_holds(store: &mut Store, from: Option<Id>, until: Option<Id>, wanted: Id) -> Result<bool> {
  let mut at = from;
  let mut walked = 0;
  while let Some(id) = at.filter(|id| Some(*id) != until) {
    if id == wanted || walked >= 10_000 {
      return Ok(true);
    }
    at = Commit::parents_of(store, &id)?.first().copied();
    walked += 1;
  }
  Ok(until == Some(wanted))
}

/// Asks the server to withdraw a push not heard back from, by the last commit it sent and the name
/// it gave the sending: `true` where it did not land and now never will, `false` where it landed. A
/// server that does not know the question is answered as before: the push is sent again.
/// Withdrawn while the commit is on the ref all the same, by another writer's push of the same
/// commit object (one identity, one second, one change), the commit is that writer's on the ref:
/// noted, so that this workspace does not take it for its own, and take it back off the ref
/// (ninety-sixth round: it did, and the other writer's change was lost).
fn withdrawn(ws: &Workspace, url: &str, name: &str, last: &Id, sending: &str) -> Result<bool> {
  let (status, answer) = send(("POST", &format!("{url}/withdraw/{name}?sent={}&sending={sending}", hex(last))), None)?;
  crate::limits::die_at("withdraw-sent");
  if status == 404 || status == 405 {
    return Ok(false);
  }
  if status != 200 {
    return Err(not_answered("whether the last push from here, not heard back from, landed", status, &answer));
  }
  let answer = json(&answer)?;
  let withdrawn = answer["withdrawn"].as_bool() == Some(true);
  if withdrawn && answer["onRef"].as_bool() == Some(true) {
    ws.log("theirs", last)?;
  } else if withdrawn {
    // Withdrawn, the sending never lands: should the commit reach the ref by another writer's push
    // of the same object, it is not this workspace's (ninety-eighth round).
    ws.log("unsent", last)?;
  }
  Ok(withdrawn)
}

/// Put in the index, as the head has them, paths a finishing arrival recorded on the head: with
/// their time in doubt, so that the next look reads each once more.
fn index_as_head(ws: &Workspace, paths: &[Change]) -> Result<()> {
  if paths.is_empty() {
    return Ok(());
  }
  let mut index = ws.load_index();
  for (path, entry) in paths {
    match entry {
      Some(entry) => index.insert(path.clone(), crate::index::Indexed { entry: *entry, size: 0, mtime: 0, ctime: 0 }),
      None => index.remove(path),
    }
  }
  index.save()
}

/// One request for all of a push's commits, as it is sent: they land together or not at all,
/// checked against everything the ref took since this workspace last looked. Whether it states
/// paths merged by union goes beside it.
/// Where a workspace notes the large files a repository took from it: a line of the repository's
/// address and the content's id for each.
fn large_sent_note(ws: &Workspace) -> std::path::PathBuf {
  ws.root.join(crate::workspace::META).join("large-sent")
}

/// The large files the repository at `url` took from this workspace, as noted.
fn large_sent(ws: &Workspace, url: &str) -> std::collections::HashSet<Id> {
  let text = std::fs::read_to_string(large_sent_note(ws)).unwrap_or_default();
  text
    .lines()
    .filter_map(|line| line.rsplit_once(' '))
    .filter(|(at, _)| *at == url)
    .filter_map(|(_, id)| unhex(id).and_then(|bytes| Id::try_from(bytes).ok()))
    .collect()
}

/// Note that the repository at `url` took a large file. A line lost to a kill only sends it again.
fn note_large_sent(ws: &Workspace, url: &str, id: &Id) {
  use std::io::Write;
  if let Ok(mut file) = std::fs::File::options().append(true).create(true).open(large_sent_note(ws)) {
    let _ = file.write_all(format!("{url} {}\n", hex(id)).as_bytes());
  }
}

fn push_body(store: &mut Store, ws: &Workspace, url: &str, chain: &[Commit], done: &mut Pushed) -> Result<(Vec<u8>, bool)> {
  // Where linked directories came from is in a file of the latest published commit.
  let links_root = match ws.base {
    Some(base) => root_of(store, &base)?,
    None => None,
  };
  let mut body = Vec::new();
  for commit in chain {
    frame(&mut body, &commit.encode());
  }
  // Of the paths it changes that `.gitattributes` merges by union, as the chain's base has them:
  // what each was there, and the rules above it, so that the server can merge them if the ref
  // changed them too. Their contents go with the push.
  let (stated, for_merge, stated_paths) = union_statement(store, chain)?;
  done.stated_paths = stated_paths;
  let mut named: Vec<Id> = Vec::new();
  if let Some(stated) = &stated {
    frame(&mut body, stated.as_bytes());
  }
  // What goes with the commits: the contents they name, and for a directory one sets
  // whole, the contents below it that the server could not find for itself.
  for (path, entry) in chain.iter().flat_map(|commit| &commit.changes) {
    match entry {
      Some(dir) if dir.is_dir() => {
        let (adopted, missing) = hand_over(store, url, links_root, path, dir.id)?;
        done.adopted += adopted;
        named.extend(missing);
      }
      Some(entry) if entry.mode != MODE_GITLINK => named.push(entry.id),
      _ => {}
    }
  }
  named.sort_unstable();
  named.dedup();
  // What the server would merge with goes too, counted apart: what the paths were at the base,
  // and the rules above them.
  let mut merge_with: Vec<Id> = for_merge.into_iter().filter(|id| named.binary_search(id).is_err()).collect();
  merge_with.sort_unstable();
  merge_with.dedup();
  done.sent_for_merge = merge_with.len();
  // Every one of them here before any is sent: a large one goes ahead by itself.
  for id in named.iter().chain(&merge_with) {
    if store.contains(id) || store.get(id)?.is_some() {
      continue;
    }
    return Err(not_here(id));
  }
  let mut packer = zstd::bulk::Compressor::new(PACK_LEVEL).map_err(|e| format!("cannot compress contents for the push: {e}"))?;
  // Large files the repository took already, by an upload of this workspace's: not sent again
  // (thirty-eighth round: a push refused for paths the ref took sent a large file on every attempt,
  // the one that landed included). The server keeps what it was given; where it says a content was
  // not sent, the note goes.
  let sent_before = large_sent(ws, url);
  // By itself and ahead of the push: it is streamed into the bucket and never passes through the
  // object that orders the ref, which could not hold it.
  let by_itself = |id: &Id, bytes: &[u8], done: &mut Pushed| -> Result<()> {
    let (status, answer) = send(("PUT", &format!("{url}/objects/{}", hex(id))), Some(bytes))?;
    // Not taken now is not refused (thirty-first round: a 503 from storage that failed was said
    // as a refusal). Nothing of the push was sent yet: the same push again sends it.
    if status >= 500 {
      let said = String::from_utf8_lossy(&answer[..answer.len().min(200)]).trim().to_string();
      let said =
        serde_json::from_str::<serde_json::Value>(&said).ok().and_then(|v| v["error"].as_str().map(str::to_string)).unwrap_or(said);
      return Err(format!(
        "the server could not take a large file now ({status}{}). Nothing was pushed; the same push again sends it",
        if said.is_empty() { String::new() } else { format!(": {said}") }
      ));
    }
    if status != 204 {
      return Err(format!("the server refused a large file ({status}): {}", String::from_utf8_lossy(&answer)));
    }
    done.large_sent += 1;
    note_large_sent(ws, url, id);
    Ok(())
  };
  // Each content to go with the push: its name, its bytes, and its frame where it has one.
  type Going = (Id, std::sync::Arc<Vec<u8>>, Option<Vec<u8>>);
  let mut going: Vec<Going> = Vec::new();
  for id in named.into_iter().chain(merge_with) {
    let bytes = store.get(&id)?.ok_or_else(|| format!("blob {} is not in the store", hex(&id)))?;
    // Large is what is large as it is sent: three megabytes of text that are a frame of a
    // hundred kilobytes go with the push like any other content.
    let packed = packed_for_push(&bytes, &mut packer)?;
    if packed.as_ref().map_or(bytes.len(), Vec::len) >= LARGE {
      if sent_before.contains(&id) {
        continue;
      }
      by_itself(&id, &bytes, done)?;
    } else {
      going.push((id, bytes, packed));
    }
    done.contents_sent += 1;
  }
  // And what would take the push past what the server takes in one body, or have it unpack more
  // than it takes for what was sent: those that weigh most as sent, or that unpack to the most
  // for what they weigh, go by themselves until the rest is within both.
  let framed = |bytes: &[u8], packed: &Option<Vec<u8>>| 4 + packed.as_ref().map_or(1 + bytes.len(), |p| 5 + p.len());
  let mut length = body.len() + going.iter().map(|(_, bytes, packed)| framed(bytes, packed)).sum::<usize>();
  let mut unpacked: usize = going.iter().filter(|(_, _, packed)| packed.is_some()).map(|(_, bytes, _)| bytes.len()).sum();
  loop {
    let pick = if length > PUSH_BODY_MAX {
      (0..going.len()).max_by_key(|&i| framed(&going[i].1, &going[i].2))
    } else if unpacked > PACKED_MAX + UNPACK_RATIO * length {
      (0..going.len()).filter(|&i| going[i].2.is_some()).max_by(|&a, &b| {
        (going[a].1.len() * going[b].2.as_ref().unwrap().len()).cmp(&(going[b].1.len() * going[a].2.as_ref().unwrap().len()))
      })
    } else {
      None
    };
    let Some(pick) = pick else { break };
    let (id, bytes, packed) = going.remove(pick);
    length -= framed(&bytes, &packed);
    if packed.is_some() {
      unpacked -= bytes.len();
    }
    by_itself(&id, &bytes, done)?;
  }
  for (_, bytes, packed) in &going {
    frame_content(&mut body, bytes, packed.as_deref());
  }
  done.contents_sent -= done.sent_for_merge;
  Ok((body, stated.is_some()))
}

/// Why a push is refused for the content `id`, which a commit it carries names and the store lacks.
fn not_here(id: &Id) -> String {
  format!(
    "the content {} that a commit to be pushed names is not in this store, and cannot be given to the server (a clone holds the contents of its ref's tip; those of 1 MiB or more that the ref had removed before are not handed over with its commits). Nothing was sent",
    &hex(id)[..12]
  )
}

#[derive(Debug, Default, PartialEq, Eq, Clone)]
pub struct Synced {
  /// How many of the ref's commits the arrival found to be this workspace's own, landed.
  pub own_landed: usize,
  /// What the commits of others this workspace's own commit was put on, and that change files it
  /// changes, say of themselves: its message was written before them.
  pub moved_under: Vec<String>,
  pub commits: usize,
  pub written: usize,
  pub removed: usize,
  pub contents_fetched: usize,
  /// Of those, the ones fetched from the bucket one by one.
  pub large_fetched: usize,
  /// Changes others made outside this workspace's view: known, and not fetched.
  pub outside_view: usize,
  /// Files both sides changed, in different places: theirs and this workspace's, merged.
  pub merged: usize,
  /// Files both sides changed in the same place. Each is left on disk holding both
  /// versions between markers, as a change yet to be recorded.
  pub conflicts: Vec<String>,
  /// The workspace's state before any of this, to go back to: set when something was merged.
  pub before: Option<Id>,
  /// How many commits, published here and not pushed, were put on the tip as one.
  pub folded: usize,
  /// How many commits, published here and not pushed, came to no change between them.
  pub cancelled: usize,
  /// How many commits, published here and not pushed, were dropped because the ref already has
  /// the changes they made, under commits of its own.
  pub superseded: usize,
  /// Paths `nv git add` had staged that the ref changed, unstaged by a catching-up that could not
  /// refuse: their files on disk are what it made of them.
  pub unstaged: Vec<String>,
  /// The state that keeps what was staged of them.
  pub unstaged_kept: Option<Id>,
  /// Some of this is what an arrival a kill cut short did when this command finished it.
  pub finished: bool,
  /// Files changed here while an arrival was cut short that cannot be merged with what it brings:
  /// left as they are on disk, on top of what arrived, as changes not committed.
  pub stood_over: Vec<String>,
  /// Of those, the ones the ref removed: taking the ref's is removing the file.
  pub stood_over_removed: Vec<String>,
  /// Files written to after they were looked at, while this sync wrote over them: what reached
  /// them then is kept in `written_late_kept`, a state on what the workspace was before.
  pub written_late: Vec<String>,
  pub written_late_kept: Option<Id>,
  /// Files a writer saved, and links made on the way to files, while this sync wrote, that cannot
  /// be merged with what it brings: left as they are on disk, changes not committed.
  pub saved_while_writing: Vec<String>,
  /// Where the command stopped at files an arrival cut short left with both versions: how many
  /// commits the ref has gone on past where that arrival went, which it did not bring.
  pub ref_ahead: usize,
  /// Files a commit this workspace pushed changed, and that commits made again in its place took
  /// back: taken back on the ref too.
  pub taken_back: Vec<String>,
  /// Files removed since a sync was cut short that the ref changed: put back as the ref has them.
  pub put_back: Vec<String>,
  /// Files changed here and not committed that a sync cut short was to merge with the ref's, put
  /// back since as the workspace had committed them: the edit taken back, the ref's written.
  pub edit_taken_back: Vec<String>,
  /// Files a sync cut short wrote, and that Git's own history commands since took in and back
  /// again, with nothing of the writer's in them: the ref's written, as nobody's change undid it.
  pub undone_by_git: Vec<String>,
}

impl Synced {
  /// What the command did, after what the arrival it finished first did (`first`), as one: a
  /// command that finished an arrival and then found nothing new said that nothing came (twelfth
  /// round), while it wrote files.
  fn after(self, first: Option<Synced>) -> Synced {
    let Some(mut all) = first else { return self };
    all.finished = true;
    all.own_landed += self.own_landed;
    all.moved_under.extend(self.moved_under);
    all.commits += self.commits;
    all.written += self.written;
    all.removed += self.removed;
    all.contents_fetched += self.contents_fetched;
    all.large_fetched += self.large_fetched;
    all.outside_view += self.outside_view;
    all.merged += self.merged;
    all.conflicts.extend(self.conflicts);
    all.before = all.before.or(self.before);
    all.folded = all.folded.max(self.folded);
    all.cancelled += self.cancelled;
    all.superseded += self.superseded;
    all.unstaged.extend(self.unstaged);
    all.unstaged_kept = all.unstaged_kept.or(self.unstaged_kept);
    all.stood_over.extend(self.stood_over);
    all.stood_over_removed.extend(self.stood_over_removed);
    all.saved_while_writing.extend(self.saved_while_writing);
    all.written_late.extend(self.written_late);
    all.written_late_kept = self.written_late_kept.or(all.written_late_kept);
    all.taken_back.extend(self.taken_back);
    all.put_back.extend(self.put_back);
    all.edit_taken_back.extend(self.edit_taken_back);
    all.undone_by_git.extend(self.undone_by_git);
    all.ref_ahead = all.ref_ahead.max(self.ref_ahead);
    all
  }
}

/// Bring the workspace to the ref's tip, keeping its own unpushed work on
/// top. One request for the commits, and one for the contents of the files
/// that changed inside the view, if any did.
/// The commits of a push as they landed, noted in the workspace's log as its own: where the server
/// put them on a newer tip, under ids of its making that nothing else here names (thirty-third
/// round: such a commit, made again, was merged as someone else's). A note lost to a kill only
/// leaves such a commit taken for someone else's, as before.
/// The versions a file left with both was merged from: base, ours, theirs, and what was written.
type Sides = (Option<Entry>, Entry, Entry, Id);

fn log_landed(ws: &Workspace, landed: &[Id]) {
  let made: std::collections::HashSet<String> =
    ws.operations().into_iter().filter(|(_, what, _)| what == "commit" || what == "landed").map(|(_, _, id)| id).collect();
  for id in landed.iter().filter(|id| !made.contains(&hex(id.as_slice()))) {
    let _ = ws.log("landed", id);
  }
}

pub fn sync(store: &mut Store, ws: &mut Workspace, author: &str) -> Result<Synced> {
  refuse_in_stopped_merge(ws, "sync")?;
  let mut finished = None;
  let synced = sync_on(store, ws, author, &mut finished).map_err(|why| {
    // Failed once it had begun to write the ref's files (a full disk): it did something, and the
    // next sync finishes it (seventy-first round: said as a refusal that had done nothing). Failed
    // after it noted the arrival and before it wrote a file (a content the server handed over
    // that is not what it said), it touched nothing here, and is still left for a sync to finish.
    if !workspace::arriving(ws).exists() || why.contains(SYNC_CUT_SHORT) || why.contains(SYNC_LEFT) {
      why
    } else if arrived_files(ws).exists() {
      format!(
        "{why}\n{SYNC_CUT_SHORT}: some may be the ref's and others as they were, and nothing is recorded until it is finished. Once what stopped it is put right, `nv sync <dir>` finishes it."
      )
    } else {
      format!("{why}\n{SYNC_LEFT}, and nothing is recorded until it is finished: once what stopped it is put right, `nv sync <dir>` finishes it.")
    }
  })?;
  // A clone this finished is not one cut short any more.
  if ws.base.is_some() {
    let _ = std::fs::remove_file(workspace::cloning(&ws.root));
  }
  // Caught up, on a line of the ref's that holds what a push not heard back from sent: it landed,
  // and this sync brought it here (eighty-seventh round: taken back with a reset before the sync,
  // the commit came back as the ref's, and the push stayed not heard back from until another sync).
  // Asked first, by the sending, as where it is found before the sync: the commit may be another
  // writer's push of the same commit object (ninety-seventh round).
  if synced.conflicts.is_empty()
    && let Some((_, last)) = workspace::unheard_push(ws)
    && on_line_of(store, ws.pushed, last)?
  {
    if own_sending_landed(ws, &last)? {
      workspace::Standing::found_push_landed(ws)?;
    }
    let _ = std::fs::remove_file(workspace::unheard(ws));
  }
  // Caught up: what a push landed apart from the workspace is in it now.
  if synced.conflicts.is_empty()
    && let Some(landed) = workspace::landed_apart_commit(ws)
    && workspace::pending_of(store, ws.base, ws.pushed, ws.start)?.iter().all(|(id, _)| *id != landed)
  {
    let _ = std::fs::remove_file(workspace::landed_apart(ws));
  }
  Ok(synced.after(finished))
}

/// Whether `wanted` is `from` or a first parent below it, looked for no further than 10,000
/// commits down, and taken as not there beyond.
fn on_line_of(store: &mut Store, from: Option<Id>, wanted: Id) -> Result<bool> {
  let mut at = from;
  for _ in 0..10_000 {
    let Some(id) = at else { break };
    if id == wanted {
      return Ok(true);
    }
    at = Commit::parents_of(store, &id)?.first().copied();
  }
  Ok(false)
}

/// How a sync that failed once it had begun to write says so.
pub const SYNC_CUT_SHORT: &str = "The sync was cut short while it was writing files here";

/// How a sync that failed after it noted its arrival, and before it wrote a file, says so.
const SYNC_LEFT: &str = "The sync stopped before it wrote a file here";

/// A push not heard back from whose commits this workspace has taken back since (a reset past them,
/// an amend, a soft reset and a commit made again) is not sent again as it was noted: the server is
/// asked whether it landed, and where it did not, to see that it never does, a first sending still
/// on its way included. Landed, the note stays, and the push sends it again and gets the answer it
/// got (seventy-fourth round). A sync asks too, before it merges: it would otherwise take the
/// commit, found on the ref, for this workspace's own push landed, where another writer's push of
/// the same commit object landed it (ninety-seventh round: the sync took back on the ref what the
/// commit carried, and the other writer's change was lost).
fn withdraw_taken_back(store: &mut Store, ws: &mut Workspace, url: &str, name: &str, then: &str) -> Result<()> {
  if let Some((_, last)) = workspace::unheard_push(ws)
    && !line_holds(store, ws.base, ws.pushed, last)?
    && workspace::unheard_own(ws).map_or(Ok(true), |own| line_holds(store, ws.base, ws.pushed, own).map(|held| !held))?
    && let Some(sending) = workspace::unheard_sending(ws)
    && withdrawn(ws, url, name, &last, &sending)?
  {
    let _ = std::fs::remove_file(workspace::unheard(ws));
    // Said as it is: a sync that put the commit on a newer tip took nothing back (seventy-fifth
    // round).
    let how = if remade_here(store, ws, &last) {
      "what it sent was put on a newer tip by a sync since"
    } else {
      "what it sent was taken back here since"
    };
    eprintln!("nv: the last push from here, not heard back from, did not land, and {how}: it is withdrawn, and never lands; {then}");
  }
  Ok(())
}

/// The sending this command heard the server answer landed, if any.
static HEARD_LANDED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The commits a push of this command was answered it landed on the ref, as they landed: the
/// server has said they are this workspace's there, and is not asked again within the command
/// (a push and the catching up after it are one request, as they were).
static HEARD_OWN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// Whether a push not heard back from, its commits found on the ref, was landed by this
/// workspace's own sending: asked of the server by the name the sending was given. Two writers of
/// one identity can make one commit object (one second, one change), and the other's push may have
/// landed it while this sending never reached the server: withdrawn, the commit is noted as theirs
/// (`withdrawn`), and is not taken for this workspace's push (ninety-seventh round: it was, and a
/// reset past it took the other writer's change off the ref). A push that named no sending, or a
/// server that does not know the question, is taken as landed, as before.
fn own_sending_landed(ws: &Workspace, last: &Id) -> Result<bool> {
  let (Ok((url, name)), Some(sending)) = (remote_of(ws), workspace::unheard_sending(ws)) else { return Ok(true) };
  // Just heard landed by this command, in the answer to the push itself: nothing to ask.
  if HEARD_LANDED.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(sending.as_str()) {
    return Ok(true);
  }
  let (url, name) = (url.to_string(), name.to_string());
  Ok(!withdrawn(ws, &url, &name, last, &sending)?)
}

/// A push not heard back from whose last commit is where the workspace now knows it stands on the
/// ref, or below it: it landed. The workspace has pushed, so there is no sync left to undo: going
/// back past its own push would make its commits again (sixteenth round: a sync that found the
/// push left `before-sync` to go back to). Where it stands first, then the note: killed between,
/// the next command asks again. Found on the ref, the commit may be another writer's all the same
/// (one identity, one second, one change: one commit object), landed by their push while this
/// sending never reached the server: where the server was not just heard saying this sending
/// landed (`asking`), it is asked, by the sending, and a sending withdrawn so leaves the commit
/// theirs (ninety-seventh round: a sync, or a push, found it and took it for its own, and the
/// push after a reset past it took the other writer's change off the ref).
fn landed_unheard(store: &mut Store, ws: &mut Workspace, asking: bool) -> Result<usize> {
  let Some((count, last)) = workspace::unheard_push(ws) else { return Ok(0) };
  // Of them, the history a ref begun here was given is not this workspace's to count, as a push
  // heard back from counts it apart (a review of mizchi/newvcs#118).
  let own = count.saturating_sub(workspace::unheard_history(ws).min(count));
  let mut at = ws.pushed;
  let mut walked = 0;
  while let Some(id) = at.filter(|_| walked < 10_000) {
    if id == last {
      if asking && !own_sending_landed(ws, &last)? {
        let _ = std::fs::remove_file(workspace::unheard(ws));
        return Ok(0);
      }
      // Where the workspace stands, on the disk before the note goes: lost to a machine going down
      // while the note's removal was kept, the push's commits would be unpushed work to amend (a
      // review of mizchi/newvcs#46).
      ws.save_durable()?;
      workspace::Standing::forget(
        ws,
        "this workspace has pushed since it last synced (if it has synced at all), and going back past a push would make its commits again",
      );
      let _ = std::fs::remove_file(workspace::unheard(ws));
      return Ok(own);
    }
    at = Commit::parents_of(store, &id)?.first().copied();
    walked += 1;
  }
  Ok(0)
}

/// Nothing moves while a restore is cut short, and that is what is said first: what else is
/// left to do waits for it (twenty-second round: a sync and a push named `nv commit <dir>` and
/// `nv restore <dir> before-sync` for a sync's settling, and both were refused for the restore).
fn not_restoring(ws: &Workspace) -> Result<()> {
  match workspace::cut_short(ws) {
    Some(cut) => Err(workspace::cut_short_said(&cut)),
    None => Ok(()),
  }
}

/// `sync`; what an arrival cut short did when this finished it goes into `finished`.
fn sync_on(store: &mut Store, ws: &mut Workspace, author: &str, finished: &mut Option<Synced>) -> Result<Synced> {
  let (url, name) = remote_of(ws)?;
  let (url, name) = (url.to_string(), name.to_string());
  // Nothing moves while an undo is cut short: its files are half what it goes back to (the
  // oracle of formal/stop: a sync went ahead, and forgot a file still to be settled).
  not_undoing(ws)?;
  not_restoring(ws)?;
  // An arrival a kill cut short is finished first, and where it leaves files with both versions,
  // that is what this sync did.
  *finished = resume(store, ws, &url, author)?;
  if let Some(done) = finished.as_mut().filter(|done| !done.conflicts.is_empty()) {
    done.ref_ahead = ref_ahead_said(ws, &url, &name);
    return Ok(Synced::default());
  }
  settled_or_heard(store, ws, &url, &name).map_err(|e| went_no_further(finished.is_some(), e))?;
  // Where the workspace last saw the ref, as written down: a push refused before this sync may
  // already work from a place found below it.
  let (knew, knew_seq) = ws.place_kept();
  // A workspace with no commit of its own has no place on the ref to ask for: it takes the ref
  // from its first commit.
  let joining = ws.base.is_none() && ws.pushed.is_none();
  if !joining && !find_place(store, ws, &url, &name)? {
    return Ok(Synced::default());
  }
  // Where it stands on the ref, it may find a push not heard back from: landed, and known now.
  if !joining {
    landed_unheard(store, ws, true)?;
    withdraw_taken_back(store, ws, &url, &name, "the sync goes on with what this workspace has now")?;
  }
  // And what it found of where it stands is kept at once, whatever comes of the rest: a sync
  // stopped at a file that cannot be merged names `restore pushed`, which sets aside what came
  // after that place (twenty-fifth round: pointed again at its ref under another address, the
  // workspace found its place, stopped, and `restore pushed` said it had never synced). Not a
  // place below where it last saw the ref, after a reset below what a sync brought: as with a
  // push refused, a sync that stopped there opened a way back past the sync (seventy-first round).
  let lowered = first_parent_below(store, ws.pushed, knew)?;
  if let (true, Some(found), Some(knew)) = (lowered, ws.pushed, knew) {
    ws.seen_above = Some((found, knew, knew_seq));
  }
  if ws.pushed != knew && !lowered {
    ws.save()?;
  }
  if let Some(done) = resume(store, ws, &url, author)? {
    *finished = Some(done.after(finished.take()));
  }
  let after = if joining { "-1".to_string() } else { ws.seq.to_string() };
  let (status, answer, inlined) = since(&url, &name, &after, &ws.prefixes)?;
  if joining && status == 404 {
    return Ok(Synced::default());
  }
  if status != 200 {
    return Err(format!("the server refused to say where the ref is ({status})"));
  }
  if joining {
    whole_history(store, &url, &name, &answer)?;
  }
  let tip = Tip { id: id_of(&answer["tip"])?, seq: answer["seq"].as_u64().unwrap_or(0) };
  if Some(tip.id) == ws.pushed {
    // Nothing came, though the workspace may have learnt where it stands: kept. And a push not
    // heard back from whose last commit the ref has, landed.
    if ws.pushed != knew && !lowered {
      ws.save()?;
    }
    // This is the last sync, and it brought nothing: undoing it takes back nothing, and the sync
    // before it is no longer the one to undo (seventeenth round: `before-sync` took back what that
    // one had brought). Unless it finished one a kill cut short, which is then the last.
    if finished.is_none() {
      workspace::Standing::forget(ws, "the last sync brought nothing, and so takes nothing back; the one before it is no longer the last");
    }
    return Ok(Synced::default());
  }
  take_commits(store, &url, &answer)?;
  forward(store, ws.pushed, &tip.id)?;
  let came: Vec<Id> = steps(&answer).collect();
  let kept = keep_inlined(store, &came, inlined)?;
  let came = came.len();
  let mut done = arrive(store, ws, &url, tip, author, Staging::Refuse)?;
  done.contents_fetched += kept;
  // Those of the ref's commits since the workspace last looked that are not its own, landed.
  done.commits = came.saturating_sub(done.own_landed);
  Ok(done)
}

/// How many commits the ref has past where the workspace now stands on it: said where a command
/// stops at files an arrival it finished left with both versions, short of the ref's tip
/// (thirty-second round: nothing said the ref had gone on). One request, of where the ref is.
/// `ref_ahead`, asked after an arrival cut short has been finished, only to say how far the ref
/// has gone on: a question that fails is said, and takes nothing from what the arrival did, which
/// is done and said all the same (a review of the thirty-second round's pull request: the files
/// were written and the note gone, and only the failed question was said).
fn ref_ahead_said(ws: &Workspace, url: &str, name: &str) -> usize {
  ref_ahead(ws, url, name).unwrap_or_else(|why| {
    eprintln!("nv: how far `{name}` has gone on since is not known: {why}");
    0
  })
}

fn ref_ahead(ws: &Workspace, url: &str, name: &str) -> Result<usize> {
  let (status, answer) = send(("GET", &format!("{url}/refs/{name}")), None)?;
  if status != 200 {
    return Ok(0);
  }
  let answer = json(&answer)?;
  let tip = id_of(&answer["tip"]).ok();
  let seq = answer["seq"].as_u64().unwrap_or(0);
  if tip.is_none() || tip == ws.pushed || seq <= ws.seq {
    return Ok(0);
  }
  Ok(usize::try_from(seq - ws.seq).unwrap_or(usize::MAX))
}

/// For a workspace with no commit, which takes a ref from its first commit: the commits come into
/// the store, and the first of them has to stand on nothing, or on a commit the store has. A ref
/// started on top of history imported from Git stands on a commit the server was never given.
fn whole_history(store: &mut Store, url: &str, name: &str, answer: &serde_json::Value) -> Result<()> {
  whole_history_at(store, url, name, answer, 0)
}

/// The commit a page of a ref's history begins on, where the store does not have it.
fn missing_start(store: &Store, answer: &serde_json::Value) -> Option<Id> {
  let first = answer["since"].as_array().and_then(|steps| steps.first());
  let parent =
    first.and_then(|step| step["bytes"].as_str()).and_then(unhex).and_then(|bytes| Commit::decode(&bytes).ok()?.parents.first().copied());
  parent.filter(|parent| !store.contains(parent))
}

/// `whole_history`, `depth` refs down from the one asked for. A ref started on a commit another
/// ref of the repository has stands on that ref's history up to there, and the server says which
/// ref and where: that history comes first, as a clone of that ref would take it (fifty-first
/// round: a ref begun on `main`'s tip could not be cloned, nor a candidate of it checked).
fn whole_history_at(store: &mut Store, url: &str, name: &str, answer: &serde_json::Value, depth: usize) -> Result<()> {
  if missing_start(store, answer).is_some() && depth < 64 {
    let (status, head) = send(("GET", &format!("{url}/refs/{name}")), None)?;
    let head = if status == 200 { json(&head)? } else { serde_json::Value::Null };
    if let (Some(origin), Some(upto)) = (head["origin"]["ref"].as_str(), head["origin"]["seq"].as_u64())
      && origin != name
      && crate::ref_name_ok(origin)
    {
      origin_history(store, url, origin, upto, depth + 1)?;
    }
  }
  if let Some(parent) = missing_start(store, answer) {
    return Err(format!(
      "`{name}` was started on top of commit {}, which the server was never given: history from elsewhere, imported from a Git repository or taken from another repository. A workspace with no commit cannot take the ref from the server alone, and nothing was touched.\nSync a workspace of a store that has that history and that commit's files: nv checkout <store> {} <dir>; nv remote <dir> {url} {name}; nv sync <dir>. History from Git is in a store made with nv import <git-repo> <store>; history taken from another repository is in the store of a workspace that stood on that commit, such as the one that began `{name}` here. A new clone of the other repository holds the files of its ref as they are now, and may lack that commit's.",
      &hex(&parent)[..12],
      hex(&parent)
    ));
  }
  Ok(())
}

/// The commits of `origin` up to position `upto`, into the store, checked as any arrival's are.
fn origin_history(store: &mut Store, url: &str, origin: &str, upto: u64, depth: usize) -> Result<()> {
  let mut after = "-1".to_string();
  loop {
    let (status, answer, _) = since(url, origin, &after, &[])?;
    if status != 200 {
      return Err(format!("the server would not give the history of `{origin}`, which the ref was started on ({status})"));
    }
    if after == "-1" {
      whole_history_at(store, url, origin, &answer, depth)?;
    }
    take_commits(store, url, &answer)?;
    let last = answer["since"].as_array().and_then(|steps| steps.last()).and_then(|step| step["seq"].as_u64());
    match last {
      Some(last) if last < upto && last < answer["seq"].as_u64().unwrap_or(0) => after = last.to_string(),
      _ => return Ok(()),
    }
  }
}

/// What a fetch found: the ref's tip as the workspace had seen it, the tip now, and how many of
/// the ref's commits and file contents came.
#[derive(Debug, Default)]
pub struct Fetched {
  pub was: Option<Id>,
  pub tip: Option<Id>,
  pub commits: usize,
  pub contents: usize,
}

/// Bring the ref's commits since the workspace last saw it into the store, with the contents of
/// the files they changed that are in view, and note where the ref is. No file is written, and
/// nothing the workspace stands on moves: a sync is what puts the workspace on that tip.
pub fn fetch(store: &mut Store, ws: &mut Workspace) -> Result<Fetched> {
  let (url, name) = remote_of(ws)?;
  let (url, name) = (url.to_string(), name.to_string());
  let was = workspace::ref_as_seen(ws);
  if !find_place(store, ws, &url, &name)? {
    return Ok(Fetched { was, ..Default::default() });
  }
  let (status, answer, inlined) = since(&url, &name, &ws.seq.to_string(), &ws.prefixes)?;
  if status != 200 {
    return Err(format!("the server refused to say where the ref is ({status})"));
  }
  let tip = Tip { id: id_of(&answer["tip"])?, seq: answer["seq"].as_u64().unwrap_or(0) };
  let mut done = Fetched { was, tip: Some(tip.id), ..Default::default() };
  if Some(tip.id) == ws.pushed {
    // Where the workspace learnt only now where it stands (a ref its own push started, unheard),
    // that is where the ref is (thirteenth round).
    workspace::set_fetched(ws, tip.id, tip.seq)?;
    return Ok(done);
  }
  let taken = take_commits(store, &url, &answer)?;
  done.commits = taken.commits;
  forward(store, ws.pushed, &tip.id)?;
  // Every commit's contents in view, not only the tip's: Git's id of each commit that came is
  // made from its own files, and `log origin/<ref>` names each (thirteenth round).
  let mut wanted: Vec<(Id, Option<Id>)> = Vec::new();
  let came: Vec<Id> = steps(&answer).collect();
  let kept = keep_inlined(store, &came, inlined)?;
  for id in came.into_iter().chain(taken.sides) {
    let commit = Commit::load(store, &id)?;
    let from = match commit.parents.first() {
      Some(parent) => root_of(store, parent)?,
      None => None,
    };
    let to = root_of(store, &id)?;
    // File by file: with no directory kept whole, a directory set whole comes as its files.
    for (path, entry) in diff_keeping(store, from, to, &Default::default())? {
      let Some(entry) = entry.filter(|e| e.mode != MODE_GITLINK && !e.is_dir()) else { continue };
      if fetched_in_view(&ws.prefixes, &path) && !store.contains(&entry.id) && !wanted.iter().any(|(id, _)| *id == entry.id) {
        let before = match from {
          Some(root) => crate::manifest::lookup(store, root, &path)?.filter(|e| !e.is_dir()).map(|e| e.id),
          None => None,
        };
        wanted.push((entry.id, before));
      }
    }
  }
  done.contents = kept + fetch_contents(store, &url, &wanted)?.0;
  store.flush()?;
  // Named only once what it names is stored.
  workspace::set_fetched(ws, tip.id, tip.seq)?;
  Ok(done)
}

/// Whether the content of a file the ref has is fetched into a workspace of these directories:
/// those in view, and the list of the tree's links, which says what the tree is wherever the
/// view stands and is not written to the view's files (forty-third round: `nv links` in a view
/// found `nv.links` missing from the store).
fn fetched_in_view(prefixes: &[Vec<u8>], path: &[u8]) -> bool {
  in_view(prefixes, path, false) || path == crate::links::FILE.as_bytes()
}

/// Contents a server handed over: the id it gave each, and the bytes.
type Contents = Vec<(Id, Vec<u8>)>;

/// The contents an answer hands over after its head: an id and the bytes in turn, and with
/// `framed`, of a content handed over as a zstd frame, the id and how many bytes the frame holds.
/// The id is what the server says; the bytes are hashed where they are stored.
fn handed_over(pairs: &[&[u8]], framed: bool) -> Result<Contents> {
  let mut unpacker = zstd::bulk::Decompressor::new().map_err(|e| format!("cannot read compressed contents: {e}"))?;
  let mut out = Vec::with_capacity(pairs.len() / 2);
  for pair in pairs.chunks(2) {
    let [name, bytes] = pair else { return Err("the server's answer is cut short".to_string()) };
    let id: Id = name.get(..32).and_then(|id| id.try_into().ok()).ok_or("the server's answer names a content by what is no id")?;
    match name.len() {
      32 => out.push((id, bytes.to_vec())),
      36 if framed => out.push((id, unpacked(bytes, u32::from_le_bytes(name[32..].try_into().unwrap()) as usize, &mut unpacker)?)),
      _ => return Err("the server's answer names a content by what is no id".to_string()),
    }
  }
  Ok(out)
}

/// How many bytes of contents, as the server keeps them, a workspace takes in the answer to
/// `since`: over a network the request after it costs a round trip or two, which a megabyte
/// costs too on a link of ten megabytes a second.
const INLINE: usize = 1 << 20;

/// How many directories a view may name to the server for what it sees, and how long the list may
/// be in hex (`UNDER_MAX` and `UNDER_HEX_MAX` in `server/src/index.ts`): a view of more takes no
/// contents with the answer, and asks for those it wants after it.
const UNDER_MAX: usize = 64;
const UNDER_HEX_MAX: usize = 8192;

/// What to add to a request whose answer may carry contents: how many bytes of them, and, for a
/// workspace that sees part of the tree, what it sees (`under`), so that it is handed nothing else
/// (seventeenth round, Y5: a view took none, and asked again for each). Empty where a view is too
/// large to name.
fn inline_asked(prefixes: &[Vec<u8>]) -> String {
  if prefixes.len() > UNDER_MAX || prefixes.iter().map(|p| 2 * p.len()).sum::<usize>() > UNDER_HEX_MAX {
    return String::new();
  }
  let mut asked = format!("&inline={INLINE}");
  for prefix in prefixes {
    asked.push_str("&under=");
    asked.push_str(&hex(prefix));
  }
  asked
}

/// Ask where the ref is, and what came after position `after`: the answer, and the contents that
/// came with it. A server from before `inline` answers with the head alone.
fn since(url: &str, name: &str, after: &str, prefixes: &[Vec<u8>]) -> Result<(u16, serde_json::Value, Contents)> {
  let inline = inline_asked(prefixes);
  let (status, answer) = send(("GET", &format!("{url}/since/{name}?after={after}{inline}")), None)?;
  if status != 200 {
    return Ok((status, serde_json::Value::Null, Vec::new()));
  }
  let (answer, contents) = with_contents(&answer, !inline.is_empty())?;
  Ok((status, answer, contents))
}

/// An answer that carries commits, and, where contents were asked for with them (`inline`), the
/// contents that came. A server that hands none over, or one from before `inline`, answers with
/// the head alone, in JSON.
fn with_contents(answer: &[u8], asked: bool) -> Result<(serde_json::Value, Contents)> {
  // A head in JSON begins `{"`, which as the length of a frame is more than any answer holds.
  if asked
    && let Ok(parts) = frames(answer)
    && let Some((head, pairs)) = parts.split_first()
  {
    let head = json(head)?;
    if head["z"].as_bool() == Some(true) {
      // The large contents it names are fetched each by itself, without asking which they are.
      let named = head["direct"].as_array().into_iter().flatten().filter_map(|id| id.as_str()).filter_map(unhex);
      LARGE_NAMED.lock().unwrap_or_else(|e| e.into_inner()).extend(named.filter_map(|bytes| Id::try_from(bytes).ok()));
      let contents = handed_over(pairs, true)?;
      return Ok((head, contents));
    }
  }
  Ok((json(answer)?, Vec::new()))
}

/// Store the contents that came with the ref's commits since the workspace last looked: each
/// one a change of those commits names, and under the id it hashes to. Anything else is not
/// taken. Each is kept against the version before it of the same path, where the store has it.
/// Returns how many were kept.
fn keep_inlined(store: &mut Store, came: &[Id], contents: Contents) -> Result<usize> {
  if contents.is_empty() {
    return Ok(0);
  }
  let mut contents: std::collections::HashMap<Id, Vec<u8>> = contents.into_iter().collect();
  let Some(first) = came.first() else { return Ok(0) };
  let mut kept = 0;
  let before = match Commit::load(store, first)?.parents.first() {
    Some(parent) => root_of(store, parent)?,
    None => None,
  };
  let mut last: std::collections::HashMap<Vec<u8>, Id> = std::collections::HashMap::new();
  for id in came {
    for (path, entry) in Commit::load(store, id)?.changes {
      let Some(entry) = entry.filter(|e| e.mode != MODE_GITLINK && !e.is_dir()) else { continue };
      if let Some(bytes) = contents.remove(&entry.id)
        && object_id(Kind::Blob, &bytes) == entry.id
        && !store.contains(&entry.id)
      {
        let base = match (last.get(&path), before) {
          (Some(id), _) => Some(*id),
          (None, Some(root)) => crate::manifest::lookup(store, root, &path)?.filter(|e| !e.is_dir()).map(|e| e.id),
          (None, None) => None,
        };
        store.put(Kind::Blob, &bytes, base.filter(|base| store.contains(base)))?;
        kept += 1;
      }
      last.insert(path, entry.id);
    }
  }
  Ok(kept)
}

/// The contents a server said, in this process, are large: each is fetched by itself. Only a
/// hint: one that does not come that way is asked for with the rest.
static LARGE_NAMED: std::sync::Mutex<Vec<Id>> = std::sync::Mutex::new(Vec::new());

/// Bring contents from the server into the store: `(id, a version of the same
/// file this store has, to store it against)`. One request, and one more for
/// each large one; the large ones the server named already are not asked about first. Returns
/// how many came, and how many of those were large.
fn fetch_contents(store: &mut Store, url: &str, wanted: &[(Id, Option<Id>)]) -> Result<(usize, usize)> {
  let (mut fetched, mut large) = (0, 0);
  if wanted.is_empty() {
    return Ok((0, 0));
  }
  let named = LARGE_NAMED.lock().unwrap_or_else(|e| e.into_inner()).clone();
  let mut rest: Vec<(Id, Option<Id>)> = Vec::new();
  for (id, base) in wanted {
    if named.contains(id) {
      let (status, bytes) = send(("GET", &format!("{url}/objects/{}", hex(id))), None)?;
      if status == 200 {
        store.put(Kind::Blob, &bytes, None)?;
        fetched += 1;
        large += 1;
        continue;
      }
    }
    rest.push((*id, *base));
  }
  // As many at once as a server takes in one request (`IDS_MAX`).
  for wanted in rest.chunks(IDS_MAX) {
    let (some, some_large) = fetch_some(store, url, wanted)?;
    fetched += some;
    large += some_large;
  }
  Ok((fetched, large))
}

/// How many ids one request that reads names at most: what the server takes (`IDS_MAX` in
/// `server/src/index.ts`, round 28: a request of 400,000 held the repository for seconds).
/// `locate` asks for 4,096 at most, too.
const IDS_MAX: usize = 4096;

/// One request of `fetch_contents`: these contents, and the large ones it names, each by itself.
fn fetch_some(store: &mut Store, url: &str, wanted: &[(Id, Option<Id>)]) -> Result<(usize, usize)> {
  let (mut fetched, mut large) = (0, 0);
  let asked: String = wanted.iter().map(|(id, _)| hex(id) + "\n").collect();
  // `z`: this client takes a content as the zstd frame the server keeps it as.
  let (status, answer) = send(("POST", &format!("{url}/fetch/objects?z=1")), Some(asked.as_bytes()))?;
  if status != 200 {
    return Err(format!("the server refused to hand over file contents ({status})"));
  }
  let answer = frames(&answer)?;
  let (head, pairs) = answer.split_first().ok_or("the server's answer is empty")?;
  // A server that hands frames over says so; one from before that hands every content over as it is.
  let framed = json(head)?["z"].as_bool() == Some(true);
  for (id, bytes) in handed_over(pairs, framed)? {
    // Stored under the id its bytes hash to; one that was not asked for is simply never looked up.
    let base = wanted.iter().find(|(w, _)| *w == id).and_then(|(_, base)| *base);
    store.put(Kind::Blob, &bytes, base)?;
    fetched += 1;
  }
  // The large ones are not in the answer: each is its own object in the bucket.
  for id in json(head)?["direct"].as_array().into_iter().flatten().filter_map(|id| id.as_str()) {
    // Only what was asked for, by its full name: the id goes into a URL.
    let asked = unhex(id).and_then(|bytes| Id::try_from(bytes).ok()).is_some_and(|id| wanted.iter().any(|(want, _)| *want == id));
    if !asked {
      return Err(format!("the server named {id} as a large file, which was not asked for"));
    }
    let (status, bytes) = send(("GET", &format!("{url}/objects/{id}")), None)?;
    if status != 200 {
      return Err(format!("the server did not hand over the large file {id} ({status})"));
    }
    store.put(Kind::Blob, &bytes, None)?;
    fetched += 1;
    large += 1;
  }
  Ok((fetched, large))
}

/// Writing history into a Git repository needs Git's id of every file of
/// every commit written, and so the content of each file this store never
/// gave a Git id: the versions between the ones a sync brought, and files
/// outside the workspace's view. They are fetched here, if there are any.
pub fn fetch_for_export(store: &mut Store, ws: &Workspace) -> Result<usize> {
  // And of the ref's tip as the workspace last saw it, which `origin/<ref>` names to Git's
  // commands (thirty-third round: after a fetch into a view, `nv git log origin/main` died on a
  // content outside the view).
  let tip = workspace::ref_as_seen(ws).filter(|tip| Some(*tip) != ws.base);
  let fetched = fetch_history(store, ws, ws.base).and_then(|n| Ok(n + fetch_history(store, ws, tip)?));
  let mut unfetched = UNFETCHED.lock().unwrap_or_else(|e| e.into_inner());
  unfetched.retain(|(dir, _)| *dir != store.dir);
  if let Err(why) = &fetched {
    unfetched.push((store.dir.clone(), why.clone()));
  }
  fetched
}

/// Why the contents history needs could not be fetched into a store in this process, the last
/// time they were asked for and could not be. Callers that go on without them say this where a
/// content of that store turns out to be missing, rather than only that the store lacks it
/// (sixteenth round: a clone with no key said "blob … is not in the store", as if something were
/// lost). Of that store only, and forgotten when a fetch into it succeeds (a review of
/// mizchi/newvcs#46).
static UNFETCHED: std::sync::Mutex<Vec<(std::path::PathBuf, String)>> = std::sync::Mutex::new(Vec::new());

pub fn unfetched(store: &Store) -> Option<String> {
  UNFETCHED.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(dir, _)| *dir == store.dir).map(|(_, why)| why.clone())
}

/// The file contents the history from `from` needs for its Git ids and this store does not have.
fn fetch_history(store: &mut Store, ws: &Workspace, from: Option<Id>) -> Result<usize> {
  let mut wanted: Vec<(Id, Option<Id>)> = Vec::new();
  let mut seen = std::collections::HashSet::new();
  let mut todo: Vec<Id> = from.into_iter().collect();
  while let Some(at) = todo.pop() {
    // A commit with a Git id had every file below it given one.
    if !seen.insert(at) || store.git_of(&at).is_some() {
      continue;
    }
    let commit = Commit::load(store, &at)?;
    for (_, entry) in &commit.changes {
      let Some(entry) = entry.filter(|e| e.mode != MODE_GITLINK) else { continue };
      let mut files = Vec::new();
      if entry.is_dir() {
        crate::manifest::walk(store, entry.id, &[], &mut |_, file| {
          files.push(file);
          Ok(())
        })?;
      } else {
        files.push(entry);
      }
      for file in files.into_iter().filter(|f| f.mode != MODE_GITLINK) {
        if store.git_of(&file.id).is_none() && !store.contains(&file.id) && seen.insert(file.id) {
          wanted.push((file.id, None));
        }
      }
    }
    todo.extend(commit.parents);
  }
  if wanted.is_empty() {
    return Ok(0);
  }
  let (url, _) = remote_of(ws).map_err(|_| {
    "this store lacks the content of files in the history to write, and the workspace has no server to fetch them from".to_string()
  })?;
  let url = url.to_string();
  let fetched = fetch_contents(store, &url, &wanted)?.0;
  store.flush()?;
  Ok(fetched)
}

fn arriving(ws: &Workspace) -> std::path::PathBuf {
  workspace::arriving(ws)
}

/// What an arrival has written so far, a line for each file, appended as it is put in place: the
/// path and what it was made (or `-`, removed). An arrival finished after a kill takes a file
/// that is as it wrote it for done, and one written since for the writer's, on top of what
/// arrived (seventh pass: it took what it had written itself for the writer's edit, and merged
/// it again).
fn arrived_files(ws: &Workspace) -> std::path::PathBuf {
  arriving(ws).with_file_name("arriving-written")
}

fn note_arrived(ws: &Workspace, path: &[u8], entry: Option<(u32, Id)>) -> Result<()> {
  note_arrived_as(ws, path, entry, None)
}

/// `note_arrived`, of a file written with both versions between markers of this length: a
/// fourth word of its line. An arrival finished after a kill looks for the markers it wrote,
/// whatever length the attributes give the path by then.
fn note_arrived_as(ws: &Workspace, path: &[u8], entry: Option<(u32, Id)>, markers: Option<usize>) -> Result<()> {
  let line = match (entry, markers) {
    (Some((mode, id)), Some(markers)) => format!("{} {mode:o} {} {markers}\n", hex(path), hex(&id)),
    (Some((mode, id)), None) => format!("{} {mode:o} {}\n", hex(path), hex(&id)),
    (None, _) => format!("{} -\n", hex(path)),
  };
  std::fs::File::options()
    .append(true)
    .create(true)
    .open(arrived_files(ws))
    .and_then(|mut file| crate::append_whole(&mut file, line.as_bytes()))
    .map_err(|e| format!("cannot note what the sync wrote: {e}"))
}

/// The files an arrival noted it wrote, each as it last wrote it.
fn arrived(ws: &Workspace) -> std::collections::HashMap<Vec<u8>, Option<(u32, Id)>> {
  let text = std::fs::read_to_string(arrived_files(ws)).unwrap_or_default();
  let mut out = std::collections::HashMap::new();
  for line in text.lines() {
    let mut words = line.split(' ');
    let Some(path) = words.next().and_then(unhex) else { continue };
    let entry = match (words.next(), words.next()) {
      (Some("-"), None) => None,
      (Some(mode), Some(id)) => match (u32::from_str_radix(mode, 8), unhex(id).and_then(|b| Id::try_from(b).ok())) {
        (Ok(mode), Some(id)) => Some((mode, id)),
        _ => continue,
      },
      _ => continue,
    };
    out.insert(path, entry);
  }
  out
}

/// The paths the last sync left with both versions, settled or not: of these alone, one put back
/// as the writer committed it is settled to the writer's side. Any other a sync wrote and the
/// writer put back is the sync's write taken back.
pub(crate) fn left_with_both(ws: &Workspace) -> std::collections::HashSet<Vec<u8>> {
  let mut out: std::collections::HashSet<Vec<u8>> = workspace::unsettled_listed(ws).into_iter().map(String::into_bytes).collect();
  out.extend(arrived_markers(ws).into_keys());
  out
}

/// Whether the writer's commits and the ref clash at a path, from where the two last agreed: a
/// file left with both versions only because an edit not committed was put back on top of a
/// clean merge of the commits is not the writer's commits to settle (eighty-first round: such a
/// file, its edit discarded with `git checkout -- .`, was taken for the writer settling to its
/// own side, and the other writer's line went off the ref unsaid).
pub(crate) fn commits_clash(
  store: &mut Store,
  ws: &Workspace,
  path: &[u8],
  agreed: Option<Id>,
  committed: Option<Id>,
  theirs: Option<Id>,
) -> Result<bool> {
  let mut at = |root: Option<Id>| -> Result<Option<Entry>> {
    match root {
      Some(root) => crate::manifest::lookup(store, root, path),
      None => Ok(None),
    }
  };
  let (was, ours, theirs) = (at(agreed)?, at(committed)?, at(theirs)?);
  if ours == theirs || ours == was || theirs == was {
    return Ok(false);
  }
  let file =
    |e: &Option<Entry>| e.is_some_and(|e| !e.is_dir() && e.mode != crate::manifest::MODE_LINK && e.mode != crate::manifest::MODE_GITLINK);
  let (Some(base), Some(mine), Some(other)) = (was, ours, theirs) else { return Ok(true) };
  if !file(&was) || !file(&ours) || !file(&theirs) || (mine.mode != base.mode && other.mode != base.mode && mine.mode != other.mode) {
    return Ok(true);
  }
  let mut content =
    |id: &Id| -> Result<std::sync::Arc<Vec<u8>>> { store.get(id)?.ok_or_else(|| format!("the content {} is missing", hex(id))) };
  let (base, mine, other) = (content(&base.id)?, content(&mine.id)?, content(&other.id)?);
  if base.contains(&0) || mine.contains(&0) || other.contains(&0) {
    return Ok(true);
  }
  let (_, clean) = crate::drivers::merge_file_marked(&ws.root, path, &base, &mine, &other)?;
  Ok(!clean)
}

/// The length of the markers of each file an arrival noted it wrote with both versions, as it
/// last wrote it.
fn arrived_markers(ws: &Workspace) -> std::collections::HashMap<Vec<u8>, usize> {
  let text = std::fs::read_to_string(arrived_files(ws)).unwrap_or_default();
  let mut out = std::collections::HashMap::new();
  for line in text.lines() {
    let mut words = line.split(' ');
    let Some(path) = words.next().and_then(unhex) else { continue };
    match words.nth(2).and_then(|markers| markers.parse().ok()) {
      Some(markers) => out.insert(path, markers),
      None => out.remove(&path),
    };
  }
  out
}

/// What an arrival found to say of files changed here (`stood_over`, `stood_over_removed`,
/// `put_back`, `saved_while_writing`), a line for each, kept until it is done: an arrival killed
/// once it had moved the workspace is finished by one that finds nothing left to say, and says
/// it from here (seventy-fourth round: killed again, the sync that finished it said it "had
/// brought everything", and the next push took another writer's change off the ref unsaid).
fn said_files(ws: &Workspace) -> std::path::PathBuf {
  arriving(ws).with_file_name("arriving-said")
}

const SAID_KINDS: [&str; 4] = ["over", "over-removed", "put-back", "saved"];

fn said_lists(done: &mut Synced) -> [&mut Vec<String>; 4] {
  [&mut done.stood_over, &mut done.stood_over_removed, &mut done.put_back, &mut done.saved_while_writing]
}

/// What an earlier try at this arrival noted it had to say.
fn noted_said(ws: &Workspace) -> Vec<(usize, String)> {
  let text = std::fs::read_to_string(said_files(ws)).unwrap_or_default();
  text
    .lines()
    .filter_map(|line| {
      let (kind, said) = line.split_once(' ')?;
      let kind = SAID_KINDS.iter().position(|k| *k == kind)?;
      Some((kind, String::from_utf8(unhex(said)?).ok()?))
    })
    .collect()
}

/// Into `done`, what an earlier try noted, where `done` does not say it already.
fn take_said(done: &mut Synced, noted: &[(usize, String)]) {
  let lists = said_lists(done);
  for (kind, said) in noted {
    if !lists[*kind].contains(said) {
      lists[*kind].push(said.clone());
    }
  }
}

/// Note what `done` has to say so far, with what an earlier try noted, on the disk before the
/// files it is about are written.
fn note_said(ws: &Workspace, done: &Synced) -> Result<()> {
  let mut all = Synced::default();
  take_said(&mut all, &noted_said(ws));
  let before = said_lists(&mut all).iter().map(|list| list.len()).sum::<usize>();
  let mut ours = Synced {
    stood_over: done.stood_over.clone(),
    stood_over_removed: done.stood_over_removed.clone(),
    put_back: done.put_back.clone(),
    saved_while_writing: done.saved_while_writing.clone(),
    ..Synced::default()
  };
  let now: Vec<(usize, String)> =
    said_lists(&mut ours).iter().enumerate().flat_map(|(kind, list)| list.iter().map(move |said| (kind, said.clone()))).collect();
  take_said(&mut all, &now);
  let lists = said_lists(&mut all);
  if lists.iter().map(|list| list.len()).sum::<usize>() == before {
    return Ok(());
  }
  let mut text = String::new();
  for (kind, list) in lists.iter().enumerate() {
    for said in list.iter() {
      text.push_str(&format!("{} {}\n", SAID_KINDS[kind], hex(said.as_bytes())));
    }
  }
  crate::write_durable(&said_files(ws), text)
}

/// A file the writer had changed and not committed (`had`), which a sync cut short was to merge
/// with the ref's change, put back since as the workspace had committed it (`committed`): the
/// writer's change taken back, never a way of settling what the sync wrote, which the writer may
/// not have seen. What a sync begun now would write, the ref's (`new`), is written over it, and
/// the entry it was written as handed back; what was on disk is the committed version, which
/// nothing loses (seventy-eighth round: the put-back was taken for the settling of the markers, a
/// revert of the ref's change, and the next push took the other writer's change off the ref).
fn edit_taken_back(
  store: &mut Store,
  ws: &Workspace,
  path: &[u8],
  had: Option<Option<Entry>>,
  committed_root: Option<Id>,
  clashed_from: Option<Option<Id>>,
  new: Option<Entry>,
) -> Result<Option<crate::index::Indexed>> {
  let committed = match committed_root {
    Some(root) => crate::manifest::lookup(store, root, path)?.filter(|e| !e.is_dir()),
    None => None,
  };
  let Some(new) = new.filter(|new| !new.is_dir() && Some(*new) != committed) else { return Ok(None) };
  // Left with both versions, where the writer's own commits changed the path since the workspace
  // and the ref last agreed (`clashed_from`): put back as committed, it is settled to the writer's
  // side, whatever was edited on top of it before (eightieth round: an edit made between two cut
  // syncs, then the file settled to the committed version, was taken for an edit taken back, and
  // the ref's version was written over the writer's committed line). Merged with no clash, it is
  // the merge taken back, and the merge is written again.
  if let Some(agreed_root) = clashed_from {
    let agreed = match agreed_root {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    };
    if agreed != committed {
      return Ok(None);
    }
  }
  if had == Some(committed)
    || committed.is_some_and(|e| e.is_dir())
    || workspace::link_on_the_way(&ws.root, path).is_some()
    || !workspace::on_disk_as(store, ws, path, committed)?
  {
    return Ok(None);
  }
  Ok(Some(workspace::place(store, &ws.root, path, new)?))
}

/// `edit_taken_back`, for an arrival killed once the workspace stood where it went: each path it
/// left with both versions, or left standing as the writer's, that is now as the workspace had
/// committed it before the sync takes the ref's, as the commit the workspace stands on has it,
/// recorded on the head (seventy-eighth round: killed there, the finish said only that it had
/// brought everything, and the next push took the other writer's change off the ref).
fn taken_back_after_arrival(store: &mut Store, ws: &mut Workspace, author: &str, done: &mut Synced) -> Result<()> {
  let Some(was) = workspace::Standing::kept(ws) else { return Ok(()) };
  let (Some(before), Some(base), Some(head)) = (was.base, ws.base, ws.head) else {
    return Ok(());
  };
  let committed = crate::commit::root_of(store, &before)?;
  // Where the two last agreed before the sync: a path the workspace's own commits changed since
  // is as committed because the writer settled it to its own side, not because it took an edit
  // back (seventy-ninth round: the writer's committed line, settled as its own, was written over
  // with the ref's, and the commit after dropped it).
  let agreed = match was.pushed {
    Some(id) => crate::commit::root_of(store, &id)?,
    None => None,
  };
  let now = crate::commit::root_of(store, &base)?;
  let head_root = crate::commit::root_of(store, &head)?;
  let mut paths: Vec<Vec<u8>> = workspace::unsettled_listed(ws).into_iter().map(String::into_bytes).collect();
  // The paths it left with both versions: put back as committed where the writer's commits changed
  // them, they are settled to the writer's side. Any other it merged, and put back so, is the
  // merge taken back (eightieth round: a clean merge of the writer's commit and the ref's change,
  // put back as committed, lost the ref's line).
  let clashed = left_with_both(ws);
  paths.extend(done.stood_over.iter().chain(&done.put_back).map(|said| said.as_bytes().to_vec()));
  // And each path the head has as the writer's on top of where the arrival went: a file of its
  // own left standing where the ref removed it, made it a directory or changed its mode
  // (seventy-ninth round: none of those was listed, and the push took the ref's change off).
  for (path, _) in crate::manifest::diff(store, now, head_root)? {
    paths.push(path);
  }
  // And each path the arrival wrote: one Git's own commands put back as it was (`git checkout --
  // .`, `git stash`, `git reset --hard`, discarding what they took for the writer's changes) is
  // the arrival undone, not the writer's work (eightieth round: a file the ref removed, put back
  // so, was committed and pushed back onto the ref).
  paths.extend(ws.cut_wrote.keys().cloned());
  paths.sort();
  paths.dedup();
  let mut changes: Vec<Change> = Vec::new();
  let mut handled: Vec<Vec<u8>> = Vec::new();
  for path in paths {
    if !in_view(&ws.prefixes, &path, false) || handled.iter().any(|done| paths_conflict(done, &path)) {
      continue;
    }
    let lookup = |store: &mut Store, root: Option<Id>| match root {
      Some(root) => crate::manifest::lookup(store, root, &path),
      None => Ok(None),
    };
    let new = lookup(store, now)?;
    let was = lookup(store, committed)?;
    // A directory the ref made a file or a link, put back as committed, every file of it and
    // nothing more: its files go, and the ref's file is written in its place (eightieth round:
    // its files were removed and nothing written there, and the next push published neither).
    let dir_put_back = was.is_some_and(|e| e.is_dir())
      && new.is_some_and(|e| !e.is_dir())
      && was == lookup(store, agreed)?
      && !file_above(&ws.root, &path)
      && dir_on_disk_as(store, ws, committed, &path)?;
    let own_since = was != lookup(store, agreed)? && clashed.contains(&path) && commits_clash(store, ws, &path, agreed, committed, now)?;
    if !dir_put_back && (own_since || new == was || was.is_some_and(|e| e.is_dir()) || file_above(&ws.root, &path)) {
      continue;
    }
    if dir_put_back && let Some(entry) = new {
      for (file, _) in crate::manifest::expand(store, committed, &[(path.clone(), None)])? {
        let at = ws.root.join(workspace::to_path(&file));
        match std::fs::remove_file(&at) {
          Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", at.display())),
          _ => {}
        }
        changes.push((file, None));
      }
      let placed = workspace::place(store, &ws.root, &path, entry)?;
      changes.push((path.clone(), Some(placed.entry)));
    } else {
      match new {
        Some(entry) if !entry.is_dir() => {
          let settles = clashed.contains(&path) && commits_clash(store, ws, &path, agreed, committed, now)?;
          let Some(placed) = edit_taken_back(store, ws, &path, None, committed, settles.then_some(agreed), new)? else {
            continue;
          };
          changes.push((path.clone(), Some(placed.entry)));
        }
        // Removed by the ref, or made a directory: the file the writer put back as it was is
        // removed, and the ref's directory written in its place.
        _ => {
          if workspace::link_on_the_way(&ws.root, &path).is_some() || was.is_none() || !workspace::on_disk_as(store, ws, &path, was)? {
            continue;
          }
          let file = ws.root.join(workspace::to_path(&path));
          std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
          // Opened against what was committed there, a file: its removal, and the directory's files.
          for (under, entry) in crate::manifest::expand(store, committed, &[(path.clone(), new)])? {
            match entry {
              Some(entry) if !entry.is_dir() => {
                let placed = workspace::place(store, &ws.root, &under, entry)?;
                changes.push((under, Some(placed.entry)));
              }
              Some(_) => {}
              None => changes.push((under, None)),
            }
          }
        }
      }
    }
    let said = String::from_utf8_lossy(&path).into_owned();
    let named = |other: &String| *other == said || other.starts_with(&format!("{said} ("));
    done.stood_over.retain(|other| !named(other));
    done.stood_over_removed.retain(|other| !named(other));
    done.put_back.retain(|other| !named(other));
    done.edit_taken_back.push(said);
    handled.push(path);
  }
  if !changes.is_empty() {
    let id = workspace::carry(store, head, changes, author)?;
    store.durable()?;
    ws.log("snapshot", &id)?;
    ws.head = Some(id);
    ws.save()?;
  }
  Ok(())
}

/// A file standing where one of the path's directories should be.
fn file_above(root: &std::path::Path, path: &[u8]) -> bool {
  let mut at = 0;
  while let Some(slash) = path[at..].iter().position(|&b| b == b'/') {
    at += slash;
    if std::fs::symlink_metadata(root.join(workspace::to_path(&path[..at]))).is_ok_and(|meta| !meta.is_dir()) {
      return true;
    }
    at += 1;
  }
  false
}

/// An arrival's note and what it wrote, gone together when it is done.
fn arrival_done(ws: &Workspace) -> Result<()> {
  std::fs::remove_file(arriving(ws)).map_err(|e| e.to_string())?;
  let _ = std::fs::remove_file(arrived_files(ws));
  let _ = std::fs::remove_file(said_files(ws));
  Ok(())
}

/// What the one commit the workspace's own commits not pushed become, `last` and the `count - 1`
/// before it, says of itself: the last one's author and committer, and the lines of all of them
/// (a summary line each, joined by `; `, the bodies one after another). Under the last one's
/// message alone, the others' lines were lost (twelfth round: notes `nv publish` had made).
/// Provisional lines, the runner's, say nothing where there are others. Only those that changed
/// a path the one commit has (`has`; `carried` says where a path the ref moved went) are named,
/// and how many is said: one whose changes came to nothing there is not (mizchi/newvcs#93:
/// "Explain wrap" named an edit the commit did not have). Where none did, all are.
fn folded_rest(
  store: &mut Store,
  last: Id,
  count: usize,
  common: Option<Id>,
  has: &[Vec<u8>],
  carried: &std::collections::HashMap<Vec<u8>, Vec<u8>>,
) -> Result<(Vec<u8>, usize)> {
  let commit = Commit::load(store, &last)?;
  if count <= 1 {
    return Ok((commit.rest, count));
  }
  let mut all = Vec::new();
  let mut at = Some(last);
  while let Some(id) = at.filter(|id| Some(*id) != common && all.len() < count) {
    let c = Commit::load(store, &id)?;
    let named = c.changes.iter().any(|(path, _)| {
      let path = carried.get(path).unwrap_or(path);
      has.iter().any(|kept| paths_conflict(kept, path))
    });
    at = c.parents.first().copied();
    all.push((named, c.rest));
  }
  all.reverse();
  if all.iter().any(|(named, _)| *named) {
    all.retain(|(named, _)| *named);
  }
  if let [(_, rest)] = &all[..] {
    return Ok((rest.clone(), 1));
  }
  let named = all.len();
  let messages: Vec<String> = all
    .iter()
    .map(|(_, rest)| {
      let said = String::from_utf8_lossy(rest).into_owned();
      said.split_once("\n\n").map(|(_, m)| m.trim_end().to_string()).unwrap_or_default()
    })
    .collect();
  let said = String::from_utf8_lossy(&commit.rest).into_owned();
  let head = said.split_once("\n\n").map_or(said.as_str(), |(h, _)| h).to_string();
  let mut subjects: Vec<String> = Vec::new();
  let mut bodies: Vec<String> = Vec::new();
  for message in &messages {
    let (subject, body) = message.split_once("\n\n").unwrap_or((message.as_str(), ""));
    let subject = subject.lines().next().unwrap_or_default().trim().to_string();
    if !subject.is_empty() && !subjects.contains(&subject) {
      subjects.push(subject);
    }
    if !body.trim().is_empty() {
      bodies.push(body.trim().to_string());
    }
  }
  if subjects.iter().any(|s| !s.starts_with(crate::checks::PROVISIONAL)) {
    subjects.retain(|s| !s.starts_with(crate::checks::PROVISIONAL));
  }
  let mut message = subjects.join("; ");
  if !bodies.is_empty() {
    message = format!("{message}\n\n{}", bodies.join("\n\n"));
  }
  Ok((format!("{head}\n\n{message}\n").into_bytes(), named))
}

/// Finish an arrival that a killed process left half done. Its files may be
/// partly written, so the disk is not looked at: what the workspace had
/// recorded when that arrival began is what it brings along.
fn resume(store: &mut Store, ws: &mut Workspace, url: &str, author: &str) -> Result<Option<Synced>> {
  let Ok(text) = std::fs::read_to_string(arriving(ws)) else { return Ok(None) };
  let said = noted_said(ws);
  ws.cut_wrote.extend(arrived(ws));
  // What the one cut short took out of paths and did not keep is kept first, however far it got
  // (seventy-second round: killed once the workspace stood where it went, what it had taken out
  // of a path stayed in `.nv/writing` through the commands after it).
  crate::workspace::sweep_writing(&ws.root);
  let mut fields = text.split_whitespace();
  let tip = fields.next().and_then(unhex).and_then(|bytes| Id::try_from(bytes).ok());
  let seq = fields.next().and_then(|seq| seq.parse().ok());
  if let Some(tip) = tip {
    let stood = workspace::Standing::kept(ws).and_then(|standing| standing.pushed);
    ws.cut_around = Some((tip, stood));
  }
  // Begun before the machine last went down: the files it wrote may have their names and not
  // their bytes, and one that is neither what was there nor what arrives is not taken for the
  // writer's edit.
  let went_down = fields.next().is_some_and(|boot| crate::boot_id().is_some_and(|now| now != boot));
  match (tip, seq) {
    // Killed after the workspace stood where the arrival went: done, all but the note of it.
    // Worked out again from there, it would find nothing to settle and forget what is.
    // The index is saved after the workspace, and the kill may have come between: what the
    // arrival wrote goes into it, as it would have (eighth pass: left at what the files were
    // before, they were changes nobody made, and staged by `git commit -a`).
    (Some(id), Some(seq)) if ws.pushed == Some(id) && ws.seq == seq => {
      if went_down {
        write_again_what_arrived(store, ws, author)?;
      }
      let mut done = Synced::default();
      take_said(&mut done, &said);
      taken_back_after_arrival(store, ws, author, &mut done)?;
      index_what_arrived(store, ws)?;
      let held: std::collections::HashSet<Vec<u8>> = workspace::unsettled(ws).into_iter().map(String::into_bytes).collect();
      index_follows_head(store, ws, &held)?;
      // Finished, and said as finished (seventy-second round: "nothing else came from the ref"),
      // with what it had found to say.
      arrival_done(ws).map(|_| Some(done))
    }
    (Some(id), Some(seq)) if store.get(&id)?.is_some() => {
      // Where the workspace stands on the ref is learnt again first, as the arrival that was cut
      // short learnt it before it noted itself (and was killed before it saved it): not known, the
      // workspace's own commits are taken for the common point, and lost (found by the oracle of
      // formal/stop, an arrival killed after its note).
      // A workspace with no commit of its own (a clone) has no place on the ref to ask for, as a
      // sync does not ask for one: asked, the server said the ref does not reach it, and a clone
      // killed while it wrote its files could neither be finished nor go on (round 18).
      let (_, name) = remote_of(ws)?;
      let name = name.to_string();
      if ws.base.is_some() || ws.pushed.is_some() {
        // Beside Git, a commit the ref has amended or rebased since: refused as any sync is, and
        // said how to finish this one (sixty-fourth round: every command was refused, with no way
        // out said).
        find_place(store, ws, url, &name).map_err(|e| {
          if e.starts_with("the ref's history does not reach") && crate::colocated::shared(&ws.root) {
            format!(
              "{e}
Here a sync was cut short, and Git has since gone to commits the ref does not have (an amend or a rebase of a commit the ref has), so nothing is recorded or committed until it is finished: put Git back where the sync began (`git reset --soft HEAD@{{1}}` right after the amend, or the commit `git reflog` names), then sync again"
            )
          } else {
            e
          }
        })?;
      }
      // How many commits it brings: those of the ref's one line between where the workspace
      // stands on it and the tip the arrival was for.
      let (stood, mut at, mut commits) = (ws.pushed, Some(id), 0);
      while let Some(commit) = at.filter(|commit| Some(*commit) != stood && commits < 65536) {
        commits += 1;
        at = Commit::parents_of(store, &commit)?.first().copied();
      }
      // What is on disk first, all of it, as a state of its own: whatever the files are now, the
      // arrival writes them again, and nothing that was there is lost.
      if went_down {
        keep_aside_after_a_crash(store, ws, author)?;
      }
      let resuming = if went_down { Resuming::AfterACrash } else { Resuming::AfterAKill };
      let mut done = arrive_from(store, ws, url, Tip { id, seq }, author, resuming, Staging::Unstage)?;
      done.commits = commits;
      take_said(&mut done, &said);
      Ok(Some(done))
    }
    _ => arrival_done(ws).map(|_| None),
  }
}

/// What is on disk, recorded aside, and said, before the files of an arrival begun before the
/// machine went down are written again.
fn keep_aside_after_a_crash(store: &mut Store, ws: &Workspace, author: &str) -> Result<()> {
  if let Some(kept) = workspace::record_aside(store, ws, author, KEPT_AFTER_A_CRASH)? {
    let short = &hex(&kept)[..12];
    eprintln!(
      "nv: the machine went down while a sync was writing files here: they are written again, and what was on disk is kept as {short} (`nv since <dir> {short}` shows it)"
    );
  }
  Ok(())
}

/// An arrival the workspace already stands at, begun before the machine went down: each file it
/// noted it wrote and that is not what it wrote (a name kept without its bytes, a removal the
/// disk did not keep) is written again, once what is on disk is recorded aside. One whose
/// content the store does not have (both versions between markers, kept nowhere else) stays.
fn write_again_what_arrived(store: &mut Store, ws: &Workspace, author: &str) -> Result<()> {
  let differing: Vec<_> = arrived(ws)
    .into_iter()
    .filter(|(path, entry)| match (workspace::stored_at(ws, path), entry) {
      (Ok(Some((mode, bytes))), Some((want_mode, want))) => !(mode == *want_mode && crate::store::object_id(Kind::Blob, &bytes) == *want),
      (Ok(None), None) => false,
      (Ok(_), _) => true,
      (Err(_), _) => false,
    })
    .collect();
  if differing.is_empty() {
    return Ok(());
  }
  keep_aside_after_a_crash(store, ws, author)?;
  for (path, entry) in differing {
    match entry {
      Some((mode, id)) if store.contains(&id) => {
        workspace::place(store, &ws.root, &path, Entry { mode, id })?;
      }
      Some(_) => {}
      None => {
        let full = ws.root.join(workspace::to_path(&path));
        if std::fs::symlink_metadata(&full).is_ok_and(|meta| !meta.is_dir()) {
          std::fs::remove_file(&full).map_err(|e| format!("{}: {e}", full.display()))?;
        }
      }
    }
  }
  Ok(())
}

/// Put into the index what a finished arrival noted it wrote: each file as written, and one left
/// with both versions as the commit has it. The time is in doubt, so each is read once more.
fn index_what_arrived(store: &mut Store, ws: &Workspace) -> Result<()> {
  let wrote = arrived(ws);
  if wrote.is_empty() {
    return Ok(());
  }
  let held: std::collections::HashSet<Vec<u8>> = workspace::unsettled(ws).into_iter().map(String::into_bytes).collect();
  let root = match ws.base {
    Some(id) => crate::commit::root_of(store, &id)?,
    None => None,
  };
  let mut index = ws.load_index();
  for (path, entry) in wrote {
    let entry = match (held.contains(&path), root) {
      (true, Some(root)) => crate::manifest::lookup(store, root, &path)?,
      (true, None) => None,
      (false, _) => entry.map(|(mode, id)| Entry { mode, id }),
    };
    match entry {
      Some(entry) => index.insert(path, crate::index::Indexed { entry, size: 0, mtime: 0, ctime: 0 }),
      None => index.remove(&path),
    }
  }
  index.save()
}

/// The index brought into line with where the workspace stands, finishing an arrival a kill cut
/// short: each path the head has otherwise than the index (or the index has and the head does
/// not) takes the head's entry, its time in doubt, so that the next look reads the file and
/// compares it with what the workspace recorded. A run killed after it saved the head and before
/// the index, or one that put in the index what it wrote where the head has what the writer did
/// since, left the index saying a file was what the head no longer has: made again as the index
/// had it, the writer's change was unseen and never committed, and a removal put back was
/// published as a removal (seventy-sixth round). The paths left with both versions keep what
/// their arrival gave them. Only a sync finishing one cut short does this, and it looks at every
/// file already.
fn index_follows_head(store: &mut Store, ws: &Workspace, keep: &std::collections::HashSet<Vec<u8>>) -> Result<()> {
  let mut head: std::collections::HashMap<Vec<u8>, Entry> = Default::default();
  if let Some(root) = match ws.head {
    Some(id) => crate::commit::root_of(store, &id)?,
    None => None,
  } {
    crate::manifest::walk(store, root, &ws.prefixes, &mut |path, entry| {
      head.insert(path.to_vec(), entry);
      Ok(())
    })?;
  }
  let mut index = ws.load_index();
  let mut changed = false;
  for (path, known) in index.entries() {
    if keep.contains(&path) || !in_view(&ws.prefixes, &path, false) {
      head.remove(&path);
      continue;
    }
    match head.remove(&path) {
      Some(entry) if entry == known.entry => {}
      Some(entry) => {
        index.insert(path, crate::index::Indexed { entry, size: 0, mtime: 0, ctime: 0 });
        changed = true;
      }
      None => {
        index.remove(&path);
        changed = true;
      }
    }
  }
  for (path, entry) in head {
    if !keep.contains(&path) {
      index.insert(path, crate::index::Indexed { entry, size: 0, mtime: 0, ctime: 0 });
      changed = true;
    }
  }
  if changed { index.save() } else { Ok(()) }
}

/// The header of the state that keeps what was staged of paths a catching-up unstaged.
pub(crate) fn rest_of_staged(author: &str) -> Vec<u8> {
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
  format!("author {author} {now} +0000\ncommitter {author} {now} +0000\n\nwhat was staged, unstaged by a catching-up\n").into_bytes()
}

/// What an arrival does with what `nv git add` staged of a path the ref changed: the staged copy
/// would not have what the ref brings, and committed, would take it back out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Staging {
  /// A sync asked for: refused before anything is touched, as Git refuses such a pull.
  Refuse,
  /// The catching-up after a push that landed, or the finishing of one killed: too late to refuse,
  /// and the path is unstaged instead, its file on disk what the arrival made of it.
  Unstage,
}

/// Move the workspace to `tip`, whose commits the store already has.
fn arrive(store: &mut Store, ws: &mut Workspace, url: &str, tip: Tip, author: &str, staging: Staging) -> Result<Synced> {
  let finished = resume(store, ws, url, author)?;
  if finished.as_ref().is_some_and(|done| !done.conflicts.is_empty()) {
    return Ok(Synced::default().after(finished));
  }
  Ok(arrive_from(store, ws, url, tip, author, Resuming::No, staging)?.after(finished))
}

/// Commits put on the tip one by one: what was made, the one a clash belongs to, and which
/// commit each was made from.
type Replayed = (Vec<Id>, Option<Id>, Vec<(Id, Id)>);

const MODE_KIND: u32 = 0o170000;
const MODE_FILE: u32 = 0o100000;

/// Whether two commits' changes are the same but for the contents of paths `.gitattributes`
/// merges by union: a commit of this workspace's own as it landed where the server merged such
/// a path (`merged_on_server`), which is still the workspace's own. By the rules of the tree the
/// commit landed with (`tree`), which the server merged by: not by the rules on disk, which may
/// have changed since and not been committed (twenty-third round: the commit was taken for
/// someone else's, and published again with the edit that was not committed).
fn differ_only_by_union(store: &mut Store, tree: Option<Id>, a: &[Change], b: &[Change]) -> Result<bool> {
  let file = |e: &Option<Entry>| e.is_some_and(|e| !e.is_dir() && e.mode != MODE_GITLINK && e.mode != 0o120000);
  if a.len() != b.len() {
    return Ok(false);
  }
  for ((pa, ea), (pb, eb)) in a.iter().zip(b) {
    if pa != pb {
      return Ok(false);
    }
    if ea == eb {
      continue;
    }
    if !(file(ea) && file(eb) && ea.map(|e| e.mode) == eb.map(|e| e.mode)) || !union_in_tree(store, tree, pa)? {
      return Ok(false);
    }
  }
  Ok(true)
}

/// Whether `landed`, a commit whose changes are `own`'s but for the contents of paths merged by
/// union, is what the server makes of `own` and of nothing else: each such path holds what the
/// union merge of `own`'s content gives, on what the path was below `own` (the base the push
/// states) and what it was below `landed` on the ref, as `mergeOnServer` merges it. Alike in its
/// message, its author, its time and its paths, another writer's commit is not this workspace's
/// (thirtieth round: taken for it, the workspace's own commit was dropped, its line in no commit,
/// on no ref and not on disk).
fn merged_from(store: &mut Store, url: &str, own: &Id, landed: &Id) -> Result<bool> {
  let (own, landed) = (Commit::load(store, own)?, Commit::load(store, landed)?);
  let below = |store: &mut Store, commit: &Commit| match commit.parents.first() {
    Some(parent) => root_of(store, parent),
    None => Ok(None),
  };
  let (own_below, landed_below) = (below(store, &own)?, below(store, &landed)?);
  let at = |store: &mut Store, root: Option<Id>, path: &[u8]| -> Result<Option<Entry>> {
    Ok(match root {
      Some(root) => crate::manifest::lookup(store, root, path)?.filter(|e| e.mode & MODE_KIND == MODE_FILE),
      None => None,
    })
  };
  // Each path the server merged: its base, the ref's version before it, what was sent, what landed.
  let mut merges: Vec<(Option<Id>, Id, Id, Id)> = Vec::new();
  for ((path, sent), (_, made)) in own.changes.iter().zip(&landed.changes) {
    if sent == made {
      continue;
    }
    let (Some(sent), Some(made)) = (sent, made) else { return Ok(false) };
    let Some(theirs) = at(store, landed_below, path)? else { return Ok(false) };
    let base = at(store, own_below, path)?;
    merges.push((base.map(|e| e.id), theirs.id, sent.id, made.id));
  }
  // The contents are read: those a view or a short answer did not bring are fetched first.
  let mut missing: Vec<(Id, Option<Id>)> = Vec::new();
  for (base, theirs, sent, _) in &merges {
    for id in base.iter().chain([theirs, sent]) {
      if store.get(id)?.is_none() && !missing.iter().any(|(m, _)| m == id) {
        missing.push((*id, None));
      }
    }
  }
  if !missing.is_empty() {
    fetch_contents(store, url, &missing)?;
  }
  for (base, theirs, sent, made) in merges {
    let read = |store: &mut Store, id: &Id| -> Result<Vec<u8>> {
      store.get(id)?.map(|bytes| bytes.to_vec()).ok_or_else(|| format!("the content {} is not in the store", hex(id)))
    };
    let base = match base {
      Some(id) => read(store, &id)?,
      None => Vec::new(),
    };
    let (theirs, sent) = (read(store, &theirs)?, read(store, &sent)?);
    if object_id(Kind::Blob, &crate::union::merge_union(&base, &sent, &theirs)) != made {
      return Ok(false);
    }
  }
  Ok(true)
}

/// A commit's header and message without its `Settled:` lines, and the blank lines they leave at
/// its end.
fn without_settled(rest: &[u8]) -> Vec<u8> {
  let mut kept: Vec<&[u8]> = rest.split(|b| *b == b'\n').filter(|line| !line.starts_with(b"Settled: ")).collect();
  while kept.last().is_some_and(|line| line.is_empty()) {
    kept.pop();
  }
  kept.join(&b'\n')
}

/// The contents of a commit's changes that differ from another's: what each path held below the
/// first, the first's, the second's.
type Differing = Vec<(Option<Id>, Id, Id)>;

/// Whether `landed` is `own` made again by a writer who settled files a sync left with both
/// versions (`nv commit` with no message, which adds a `Settled:` line for each), and pushed: the
/// same header and message but for those lines, the same changes but for the files they name, and
/// in each of those every line `own` added there still. A workspace forked before its parent
/// settled the commit holds it as it was made (thirtieth round: the fork put it on the tip again,
/// over the settled one, and a file only the parent wrote came back holding both versions). A
/// commit of another writer's that is alike in all that holds this workspace's lines already.
fn settled_from(store: &mut Store, url: &str, own: &Id, landed: &Id) -> Result<bool> {
  let (own, landed) = (Commit::load(store, own)?, Commit::load(store, landed)?);
  let settled: Vec<&[u8]> = landed.rest.split(|b| *b == b'\n').filter_map(|line| line.strip_prefix(b"Settled: ")).collect();
  if settled.is_empty() || without_settled(&own.rest) != without_settled(&landed.rest) || own.changes.len() != landed.changes.len() {
    return Ok(false);
  }
  let names =
    |path: &[u8]| settled.iter().any(|line| *line == path || line.strip_prefix(path).is_some_and(|rest| rest.starts_with(b" with ")));
  let own_below = match own.parents.first() {
    Some(parent) => root_of(store, parent)?,
    None => None,
  };
  let mut differing: Differing = Vec::new();
  for ((path, sent), (other, made)) in own.changes.iter().zip(&landed.changes) {
    if path != other {
      return Ok(false);
    }
    if sent == made {
      continue;
    }
    let file = |e: &Option<Entry>| e.filter(|e| e.mode & MODE_KIND == MODE_FILE);
    let (Some(sent), Some(made)) = (file(sent), file(made)) else { return Ok(false) };
    if !names(path) {
      return Ok(false);
    }
    let base = match own_below {
      Some(root) => crate::manifest::lookup(store, root, path)?.filter(|e| e.mode & MODE_KIND == MODE_FILE).map(|e| e.id),
      None => None,
    };
    differing.push((base, sent.id, made.id));
  }
  keeps_lines(store, url, differing)
}

/// Whether `landed` is `own` as a sync puts it on a newer tip and its writer pushed it: the same
/// header and message; each change of `own` either made as it was, merged with what the newer
/// tip had there (every line `own` added there still in it), or left out where the tip had it
/// already. A workspace forked before its parent did so holds the commit as it was made
/// (thirty-fifth round: the fork merged its own later commits on the old common point, took the
/// file the commit added and that a later one removed for one the ref added, and dropped them).
fn replayed_from(store: &mut Store, url: &str, own: &Id, landed: &Id) -> Result<bool> {
  let (own, landed) = (Commit::load(store, own)?, Commit::load(store, landed)?);
  if crate::commit::unsigned(&own.rest) != crate::commit::unsigned(&landed.rest) || landed.changes.len() > own.changes.len() {
    return Ok(false);
  }
  let below = |store: &mut Store, commit: &Commit| match commit.parents.first() {
    Some(parent) => root_of(store, parent),
    None => Ok(None),
  };
  let (own_below, landed_below) = (below(store, &own)?, below(store, &landed)?);
  let at = |store: &mut Store, root: Option<Id>, path: &[u8]| -> Result<Option<Entry>> {
    Ok(match root {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    })
  };
  let file = |e: &Option<Entry>| e.filter(|e| e.mode & MODE_KIND == MODE_FILE);
  let mut differing: Differing = Vec::new();
  let mut made = landed.changes.iter().peekable();
  for (path, sent) in &own.changes {
    match made.peek() {
      Some((other, entry)) if other == path => {
        let entry = *entry;
        made.next();
        if entry == *sent {
          continue;
        }
        let (Some(sent), Some(entry)) = (file(sent), file(&entry)) else { return Ok(false) };
        let base = file(&at(store, own_below, path)?).map(|e| e.id);
        differing.push((base, sent.id, entry.id));
      }
      // Not made: the newer tip had it so already.
      _ => {
        if at(store, landed_below, path)? != *sent {
          return Ok(false);
        }
      }
    }
  }
  if made.next().is_some() {
    return Ok(false);
  }
  keeps_lines(store, url, differing)
}

/// Whether each of these contents, as made again, still has every line the first added to what
/// was below it, and has what it took out no more often than it was.
fn keeps_lines(store: &mut Store, url: &str, differing: Differing) -> Result<bool> {
  let mut missing: Vec<(Id, Option<Id>)> = Vec::new();
  for (base, sent, made) in &differing {
    for id in base.iter().chain([sent, made]) {
      if store.get(id)?.is_none() && !missing.iter().any(|(m, _)| m == id) {
        missing.push((*id, None));
      }
    }
  }
  if !missing.is_empty() {
    fetch_contents(store, url, &missing)?;
  }
  let read = |store: &mut Store, id: &Id| -> Result<Vec<u8>> {
    store.get(id)?.map(|bytes| bytes.to_vec()).ok_or_else(|| format!("the content {} is not in the store", hex(id)))
  };
  let count = |bytes: &[u8]| {
    let mut counts: std::collections::HashMap<Vec<u8>, usize> = Default::default();
    for line in bytes.split(|b| *b == b'\n') {
      *counts.entry(line.to_vec()).or_default() += 1;
    }
    counts
  };
  for (base, sent, made) in differing {
    let base = match base {
      Some(id) => read(store, &id)?,
      None => Vec::new(),
    };
    let (sent, made) = (read(store, &sent)?, read(store, &made)?);
    if [&base, &sent, &made].iter().any(|bytes| bytes.contains(&0)) {
      return Ok(false);
    }
    let (base, sent, made) = (count(&base), count(&sent), count(&made));
    let of = |counts: &std::collections::HashMap<Vec<u8>, usize>, line: &Vec<u8>| counts.get(line).copied().unwrap_or(0);
    // What it added is there; and what it took out is not there as often as it was.
    for (line, n) in &sent {
      let added = n.saturating_sub(of(&base, line));
      if added > 0 && of(&made, line) < added {
        return Ok(false);
      }
    }
    for (line, n) in &base {
      if of(&sent, line) < *n && of(&made, line) >= *n {
        return Ok(false);
      }
    }
  }
  Ok(true)
}

/// Whether the `.gitattributes` files of a tree give `path` the union merge. A rules file is a
/// regular file: a link is none, nor is what it leads to read.
fn union_in_tree(store: &mut Store, tree: Option<Id>, path: &[u8]) -> Result<bool> {
  let Some(tree) = tree else { return Ok(false) };
  let mut texts: std::collections::HashMap<Vec<u8>, Vec<u8>> = Default::default();
  for dir in crate::union::attribute_dirs(path) {
    let file = if dir.is_empty() { b".gitattributes".to_vec() } else { [dir, b"/.gitattributes"].concat() };
    if let Some(entry) = crate::manifest::lookup(store, tree, &file)?.filter(|e| e.mode & MODE_KIND == MODE_FILE) {
      texts.insert(dir.to_vec(), store.get(&entry.id)?.map(|b| b.to_vec()).unwrap_or_default());
    }
  }
  Ok(crate::union::is_union(|dir| texts.get(dir).cloned(), path))
}

/// The header of the state that keeps what was on disk when an arrival begun before the machine
/// went down was finished.
const KEPT_AFTER_A_CRASH: &str = "what was on disk when a sync begun before the machine went down was finished";

/// Whether an arrival is one begun now, or the finishing of one cut short.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Resuming {
  No,
  /// By a kill: a file that is neither what was there nor what arrives was written since, and is
  /// the writer's.
  AfterAKill,
  /// By the machine going down: such a file may be one the arrival wrote whose bytes were lost.
  /// What was on disk is recorded aside first, and the files are written as an arrival begun now
  /// writes them.
  AfterACrash,
}

/// Whether what is at `path` may have changed since a sync's look recorded it: the file system
/// says something else of it than the index the look left, or the index was not sure of it.
fn changed_since_looked(ws: &Workspace, index: &crate::index::Index, path: &[u8]) -> bool {
  index.get(path).is_some_and(|known| known.mtime == 0) || !workspace::still_as_indexed(ws, index, path)
}

/// A file a sync is about to write over, held open from before it is looked at: its path, the
/// open file, and when it last changed as the file system says.
type Held = (Vec<u8>, std::fs::File, Option<workspace::Moment>);

/// The paths a sync cut short wrote (`ws.cut_wrote` and what the arrival noted) that the
/// workspace did nothing of its own to since: every commit of its own not pushed (`mine`), its
/// head and its file on disk have each either what the path had where the two last agreed
/// (`common`) or what the sync wrote. Git's own history commands over a cut sync make such
/// versions: `git commit -a` took in what nv had half written, `git revert` or `git reset --soft`
/// took it out again. None of that is the writer's: the ref's change stands, as it would had the
/// sync not been cut short (seventy-ninth round: a commit of nothing but nv's write was dropped as
/// the ref's commit made again, and its revert published on the ref's; a removal committed and
/// reverted was published as the writer's file; a revert taken back to the index published).
/// Only a path the sync wrote as the ref has it (`tip_root`) is one: a version merged with the
/// writer's own work carries that work, and taking it for the sync's would drop it (seventy-ninth
/// round, found by the suite: an uncommitted edit carried to where the ref moved its file was
/// written over). Each with what the sync wrote, `None` for a removal.
fn untouched_since_cut(
  store: &mut Store,
  ws: &Workspace,
  common: Option<Id>,
  mine: &[Id],
  head_root: Option<Id>,
  tip_root: Option<Id>,
) -> Result<std::collections::HashMap<Vec<u8>, Option<Entry>>> {
  let mut wrote = ws.cut_wrote.clone();
  wrote.extend(arrived(ws));
  let mut out = std::collections::HashMap::new();
  if wrote.is_empty() {
    return Ok(out);
  }
  let from = match common {
    Some(id) => root_of(store, &id)?,
    None => None,
  };
  let mut changes: Vec<Vec<Change>> = Vec::new();
  for id in mine {
    changes.push(Commit::load(store, id)?.changes);
  }
  let at = |store: &mut Store, root: Option<Id>, path: &[u8]| -> Result<Option<Entry>> {
    match root {
      Some(root) => crate::manifest::lookup(store, root, path),
      None => Ok(None),
    }
  };
  // The tip the arrival was going to, and where the workspace stood before it.
  let (cut_tip_root, before_root) = match ws.cut_around {
    Some((cut_tip, stood)) => (
      root_of(store, &cut_tip)?,
      match stood {
        Some(id) => root_of(store, &id)?,
        None => None,
      },
    ),
    None => (tip_root, from),
  };
  let mut links_put_back: Vec<(Vec<u8>, Vec<u8>, Option<Entry>)> = Vec::new();
  let mut dirs_undone: Vec<Vec<u8>> = Vec::new();
  'paths: for (path, written) in wrote {
    let written = written.map(|(mode, id)| Entry { mode, id });
    let mut pre = at(store, from, &path)?;
    // The arrival had moved the workspace to its tip before it was cut short: what it wrote over
    // is what the path had where the workspace stood before it (eightieth round: `git revert` of
    // a commit of nv's write, and the ref moved on, took the ref's change back on the ref).
    if pre == written {
      pre = at(store, before_root, &path)?;
    }
    if written.is_some_and(|e| e.is_dir()) || pre == written {
      continue;
    }
    // Written as the ref had it at the tip the arrival went to, not as it has it now: the ref may
    // have moved on since, and the path with it (eightieth round). A file removed where the ref
    // made a directory was removed as the ref has it.
    if at(store, cut_tip_root, &path)?.filter(|e| !e.is_dir()) != written {
      continue;
    }
    // A directory the ref made a file or a link: the arrival removed its files and wrote the ref's
    // in its place. Put back as it was, every file of it as it was and nothing more, it is the
    // arrival undone (eightieth round: its files were taken for the arrival's removals undone and
    // removed again, and nothing was written in their place, which the next push published).
    if pre.is_some_and(|e| e.is_dir()) {
      if !dir_on_disk_as(store, ws, from, &path)? {
        continue;
      }
      for commit in &changes {
        if commit.iter().any(|(other, _)| paths_conflict(other, &path)) {
          continue 'paths;
        }
      }
      if at(store, head_root, &path)? != pre {
        continue;
      }
      dirs_undone.push(path.clone());
      out.insert(path, written);
      continue;
    }
    let either = |e: Option<Entry>| e == pre || e == written;
    for commit in &changes {
      for (other, entry) in commit {
        if *other == path {
          if !either(*entry) {
            continue 'paths;
          }
        } else if paths_conflict(other, &path) {
          continue 'paths;
        }
      }
    }
    if !either(at(store, head_root, &path)?) {
      continue;
    }
    // Beyond a link the arrival removed, put back since as it was: nothing of the workspace's is
    // there, as there was not before the arrival (eightieth round: a link the ref made a
    // directory, put back, left the ref's file under it taken for the writer's removal).
    if let Some(link) = workspace::link_on_the_way(&ws.root, &path) {
      let rel = link.strip_prefix(&ws.root).unwrap_or(&link).as_os_str().as_encoded_bytes().to_vec();
      if pre.is_none() {
        links_put_back.push((rel, path, written));
      }
      continue;
    }
    let on_disk = match workspace::stored_at(ws, &path) {
      Ok(Some((mode, bytes))) => Some(Entry { mode, id: crate::store::object_id(Kind::Blob, &bytes) }),
      Ok(None) => None,
      Err(_) => continue,
    };
    if either(on_disk) {
      out.insert(path, written);
    }
  }
  for (link, path, written) in links_put_back {
    if out.get(&link) == Some(&None) {
      out.insert(path, written);
    }
  }
  // A directory put back is the arrival undone there: what the note says it wrote there is
  // forgotten, before anything is written again, and the arrival is as one that had not reached
  // it (eighty-first round: the finish was itself cut short once it had removed the directory's
  // files, and the next took the path, missing, for the writer's removal of the ref's file).
  if !dirs_undone.is_empty() {
    forget_arrived(ws, &dirs_undone)?;
  }
  Ok(out)
}

/// The arrival's note of what it wrote, without each of `paths` and what is under them; replaced
/// whole.
fn forget_arrived(ws: &Workspace, paths: &[Vec<u8>]) -> Result<()> {
  let at = arrived_files(ws);
  let Ok(text) = std::fs::read_to_string(&at) else { return Ok(()) };
  let kept: String = text
    .lines()
    .filter(|line| {
      let Some(path) = line.split(' ').next().and_then(unhex) else { return true };
      !paths.iter().any(|gone| path == *gone || path.starts_with(gone) && path.get(gone.len()) == Some(&b'/'))
    })
    .map(|line| format!("{line}\n"))
    .collect();
  if kept.len() != text.len() {
    crate::write_whole(&at, kept.as_bytes())?;
  }
  Ok(())
}

/// Whether the directory at `path` on disk holds only files `root` has under it, each as it has
/// it: none more and nothing else, though any of them may be missing.
fn dir_on_disk_as(store: &mut Store, ws: &Workspace, root: Option<Id>, path: &[u8]) -> Result<bool> {
  if workspace::link_on_the_way(&ws.root, path).is_some() {
    return Ok(false);
  }
  let files = crate::manifest::expand(store, root, &[(path.to_vec(), None)])?;
  // A file of it missing is the writer's removal of a committed file, which nothing loses: part
  // of the directory put back as committed is as much the sync undone as the whole (eighty-first
  // round: the writer put back one of its files, the finish removed it and wrote nothing in its
  // place, and the commit after took the ref's file off the ref).
  let mut present = 0usize;
  for (file, _) in &files {
    let had = match root {
      Some(root) => crate::manifest::lookup(store, root, file)?,
      None => None,
    };
    let disk = match workspace::stored_at(ws, file) {
      Ok(Some((mode, bytes))) => Some(Entry { mode, id: crate::store::object_id(Kind::Blob, &bytes) }),
      Ok(None)
        if std::fs::symlink_metadata(ws.root.join(workspace::to_path(file))).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
      {
        continue;
      }
      _ => return Ok(false),
    };
    if disk != had {
      return Ok(false);
    }
    present += 1;
  }
  // And nothing else under it: every entry on disk, directories apart, is one of those files.
  let mut count = 0usize;
  let mut dirs = vec![ws.root.join(workspace::to_path(path))];
  while let Some(dir) = dirs.pop() {
    let Ok(read) = std::fs::read_dir(&dir) else { return Ok(false) };
    for item in read {
      let Ok(item) = item else { return Ok(false) };
      match item.file_type() {
        Ok(kind) if kind.is_dir() => dirs.push(item.path()),
        Ok(_) => count += 1,
        Err(_) => return Ok(false),
      }
    }
  }
  Ok(count == present)
}

fn arrive_from(
  store: &mut Store,
  ws: &mut Workspace,
  url: &str,
  tip: Tip,
  author: &str,
  how: Resuming,
  staging: Staging,
) -> Result<Synced> {
  // Finishing an arrival: nothing is recorded or kept anew; only after a kill is the disk asked
  // what the writer did since.
  let resuming = how != Resuming::No;
  let trusting_disk = how == Resuming::AfterAKill;
  if resuming {
    // What the one cut short took out of paths and did not keep is kept first.
    crate::workspace::sweep_writing(&ws.root);
    // And the index says what the head has, before the disk is compared with it.
    let held: std::collections::HashSet<Vec<u8>> = workspace::unsettled(ws).into_iter().map(String::into_bytes).collect();
    index_follows_head(store, ws, &held)?;
  }
  let mut done = Synced::default();
  let Tip { id: tip, seq } = tip;
  // What is on disk first, so that nothing unrecorded is written over.
  if !resuming {
    workspace::snapshot_arriving(store, ws, author, Look::Everywhere)?;
  }
  // Where the workspace stands now, all of it: what `before-sync` goes back to.
  let before = ws.head;
  let (pushed, seen_seq) = ws.place_kept();
  let standing = workspace::Standing { head: ws.head, base: ws.base, pushed, seq: seen_seq };

  // Three states and the point they last agreed on: what the ref has (`tip`), what this
  // workspace published and has not pushed (`base`), and its files as recorded (`head`).
  // A workspace that just started the ref agrees with it on its own commit.
  let common = ws.pushed.or(ws.base);
  let root = |store: &mut Store, id: Option<Id>| match id {
    Some(id) => root_of(store, &id),
    None => Ok(None),
  };
  // Commits of this workspace's own that the ref has though the workspace never heard so (a push
  // killed after it landed): the ref's commits since the common point, in order, that are these
  // commits again (the same message, the same changes) on whatever the server put them on. The
  // last of them is where the two agree now, and only what came after is this workspace's to merge.
  // The commits of this workspace's own found on the ref as themselves, under whatever id the
  // server gave them: commits pushed, not commits made again.
  let mut landed_as_sent: std::collections::HashSet<Id> = Default::default();
  let (mine_since, own_landed, strict_landed, refs, untouched) = {
    let walk = |store: &mut Store, from: Option<Id>| -> Result<Vec<Id>> {
      let mut out = Vec::new();
      let mut at = from;
      while let Some(id) = at.filter(|id| Some(*id) != common) {
        out.push(id);
        at = Commit::parents_of(store, &id)?.first().copied();
        if out.len() > 100_000 {
          break;
        }
      }
      out.reverse();
      Ok(out)
    };
    let (mine, refs) = (walk(store, ws.base)?, walk(store, Some(tip))?);
    let head_root = root(store, ws.head)?;
    let tip_root = root(store, Some(tip))?;
    let untouched = untouched_since_cut(store, ws, common, &mine, head_root, tip_root)?;
    let key = |store: &mut Store, id: &Id| -> Result<(Vec<u8>, Vec<Change>)> {
      let commit = Commit::load(store, id)?;
      Ok((commit.rest, commit.changes))
    };
    let mut matched: Option<(Id, Id)> = None;
    let mut from_ref = 0;
    let mut count = 0;
    // Of those, the ones that are this workspace's own landed (its message, its changes), apart
    // from a commit of someone else's that made the very changes one of its own made: the ref has
    // what that commit comes to, as Git's rebase drops a commit whose patch is upstream already
    // (thirty-eighth round: the second commit, built on the first, was refused or put between
    // markers against the ref's copy of the first). Only the first say a push of its own landed.
    let mut strict: Option<(Id, Id, usize)> = None;
    'mine: for own in &mine {
      let wanted = key(store, own)?;
      while from_ref < refs.len() {
        let candidate = refs[from_ref];
        from_ref += 1;
        let (rest, changes) = key(store, &candidate)?;
        let its_own = candidate == *own
          || crate::commit::unsigned(&rest) == crate::commit::unsigned(&wanted.0)
            && (changes == wanted.1 || {
              let landed_with = root(store, Some(candidate))?;
              differ_only_by_union(store, landed_with, &changes, &wanted.1)? && merged_from(store, url, own, &candidate)?
            })
          || settled_from(store, url, own, &candidate)?
          || replayed_from(store, url, own, &candidate)?;
        // Not where all it changed is what a sync cut short wrote, left as it wrote it: that is
        // a commit of Git's of nv's half-written files, and no change of the workspace's own.
        let made_of_the_cut = !wanted.1.is_empty() && wanted.1.iter().all(|(path, entry)| untouched.get(path) == Some(entry));
        if its_own || (!wanted.1.is_empty() && changes == wanted.1 && !made_of_the_cut) {
          matched = Some((*own, candidate));
          count += 1;
          if its_own {
            strict = Some((*own, candidate, count));
            landed_as_sent.insert(*own);
          }
          continue 'mine;
        }
      }
      break;
    }
    (mine, matched.map(|(own, on_ref)| (own, on_ref, count)), strict, refs, untouched)
  };
  // A merge among this workspace's commits that brought in commits of the ref (Git's own `git pull
  // --no-rebase` beside nv): made again on the tip as its changes against its first parent, it
  // would put back what the ref did since, over anything the ref took back of it (fifty-ninth
  // round: another writer's revert of a pushed commit was taken back, under the merge's name).
  // The ref holds one line of commits, so its commits since the common point are `refs`, all of
  // them; a merge that reaches one of them is refused, before anything is written.
  if !resuming {
    let theirs_seen: std::collections::HashSet<Id> = refs.iter().copied().collect();
    let unlanded = &mine_since[own_landed.map_or(0, |(_, _, count)| count)..];
    for (at_own, own) in unlanded.iter().enumerate() {
      let parents = Commit::parents_of(store, own)?;
      let mut todo: Vec<Id> = parents.iter().skip(1).copied().collect();
      let mut looked = std::collections::HashSet::new();
      while let Some(id) = todo.pop() {
        if Some(id) == common || looked.len() > 10_000 || !looked.insert(id) {
          continue;
        }
        if theirs_seen.contains(&id) {
          let subject = workspace::subject_of(&Commit::load(store, own)?.rest);
          let before = crate::git::git_id_of(store, &parents[0]).map(|oid| hex(&oid)).unwrap_or_else(|_| hex(&parents[0]));
          // With no Git beside it, `nv git` answers, and it does not speak `--keep` (sixty-first
          // round: the way out it named was refused); its `--hard` keeps what was on disk as a state.
          let undo = if crate::colocated::shared(&ws.root) {
            format!("`git reset --keep {before}`")
          } else {
            format!("`nv git reset --hard {before}`, which keeps what is on disk as a state first")
          };
          // The commits made after it go with it, and are named (seventy-sixth round: the reset
          // took one off unsaid, and the push went without it).
          // The ref's history below the common point: none of it is the workspace's to make again
          // (ninety-third round: the walk from a merge's other parents ran down to the root, and
          // `git cherry-pick` of the first commit stopped on add/add conflicts).
          let below = history_of(store, common)?;
          let beside = crate::colocated::shared(&ws.root);
          // Each named with Git's id and whether it is a merge: a merge is not made again by
          // `git cherry-pick` (ninety-third round: "is a merge but no -m option was given"); the
          // commits it joined are, and are named before it.
          let mut named_once = std::collections::HashSet::new();
          let mut name = |store: &mut Store, id: Id, list: &mut Vec<(String, String, bool)>| -> Result<()> {
            if named_once.insert(id) {
              let merge = Commit::parents_of(store, &id)?.len() > 1;
              let said = workspace::subject_of(&Commit::load(store, &id)?.rest);
              let oid = crate::git::git_id_of(store, &id).map(|oid| hex(&oid)).unwrap_or_else(|_| hex(&id));
              list.push((said, oid, merge));
            }
            Ok(())
          };
          // And the commits the merge brought in that the ref does not have: the workspace's own,
          // never pushed, which the reset takes off with the merge (ninety-second round: brought
          // back by a merge of their id, they were neither on the ref nor on disk after the sync
          // and the push, and nothing had said so).
          // Not one the ref has made again, put on a newer tip as the workspace's push put it: its
          // copy is the ref's (ninety-fourth round: named to be made again, `git cherry-pick` of it
          // put back what another writer had since taken off the ref). A copy is known by what it
          // changes, not by what it says: a commit of the ref, not below this one, that makes each
          // of its changes as it makes them, whether as itself, or, pushed from here, as a fold of
          // several or as a merge sent flattened (ninety-fifth round: a commit that said what another writer's said, one
          // identity in one second, or one part of a fold, was taken for its copy and left out, and
          // lost; and the copy a flattened merge made of the commits it joined was not seen). The
          // ref's line down from the common point too: the copy is there once the workspace has
          // synced past it.
          let mut on_ref = Vec::new();
          for id in refs.iter().take(10_000) {
            on_ref.push((*id, Commit::load(store, id)?));
          }
          let mut down = common;
          while let Some(id) = down {
            if on_ref.len() >= 20_000 {
              break;
            }
            let commit = Commit::load(store, &id)?;
            down = commit.parents.first().copied();
            on_ref.push((id, commit));
          }
          // Made again with more besides only by this workspace's own push (a fold, a merge sent
          // flattened): another writer's commit that makes these changes among others is a commit
          // of its own, as Git's patch ids say (ninety-sixth round: one that added the same file
          // and another was taken for the copy, and the workspace's commit was left out and lost).
          let made_here = own_on_ref(ws, &on_ref.iter().map(|(id, _)| *id).collect::<Vec<_>>())?;
          let copied = |store: &mut Store, id: Id| -> Result<bool> {
            let commit = Commit::load(store, &id)?;
            let mut beneath: Option<std::collections::HashSet<Id>> = None;
            for (again_id, again) in &on_ref {
              if !commit.changes.iter().all(|change| again.changes.contains(change)) {
                continue;
              }
              if again.changes.len() != commit.changes.len() && !made_here.contains(&hex(again_id.as_slice())) {
                continue;
              }
              // What it went back to was the ref's before it: a commit of the ref below this one
              // that made the same change is not its copy (a revert of a later change is not made
              // again by the change it reverted).
              if beneath.is_none() {
                beneath = Some(history_of_all(store, &commit.parents)?);
              }
              if !beneath.as_ref().is_some_and(|below| below.contains(again_id)) {
                return Ok(true);
              }
            }
            Ok(false)
          };
          let mut carried = Vec::new();
          for id in carried_by(store, &parents, &theirs_seen, common, &below)? {
            if !copied(store, id)? {
              name(store, id, &mut carried)?;
            }
          }
          // The commits made after it go with it, and are named (seventy-sixth round: the reset
          // took one off unsaid, and the push went without it); so are those a merge among them
          // joined (ninety-third round: a branch merged with `--no-ff` after the refused merge was
          // named by the merge alone, and its own commit was on neither the ref nor the disk).
          let mut later = Vec::new();
          for id in &unlanded[at_own + 1..] {
            let up = Commit::parents_of(store, id)?;
            if up.len() > 1 {
              for joined in carried_by(store, &up, &theirs_seen, common, &below)? {
                if !unlanded.contains(&joined) && !copied(store, joined)? {
                  name(store, joined, &mut later)?;
                }
              }
            }
            name(store, *id, &mut later)?;
          }
          let listed = |list: &[(String, String, bool)]| {
            list
              .iter()
              .map(|(said, oid, merge)| format!("\"{said}\" ({}{})", &oid[..12], if *merge { ", a merge" } else { "" }))
              .collect::<Vec<_>>()
              .join(", ")
          };
          let picked = |list: &[(String, String, bool)]| {
            list.iter().filter(|(_, _, merge)| !merge).map(|(_, oid, _)| oid.as_str()).collect::<Vec<_>>().join(" ")
          };
          let after = if later.is_empty() {
            String::new()
          } else if beside {
            let ids = picked(&later);
            let again =
              if ids.is_empty() { String::new() } else { format!(" Make them again once the sync is done: `git cherry-pick {ids}`.") };
            format!("\nThe reset takes off the commits made after the merge too: {}.{again}", listed(&later))
          } else {
            // Named by Git's id, which `nv git show` takes (seventy-eighth round: nothing said
            // how to see what they changed, and `nv restore` refused the id).
            let shows = later
              .iter()
              .filter(|(_, _, merge)| !merge)
              .map(|(_, oid, _)| format!("`nv git show {}`", &oid[..12]))
              .collect::<Vec<_>>()
              .join(", ");
            let shown = if shows.is_empty() { String::new() } else { format!(" ({shows} shows what each changed)") };
            format!(
              "\nThe reset takes off the commits made after the merge too: {}. The state it keeps has what they changed: make them again once the sync is done{shown}.",
              listed(&later)
            )
          };
          let carried = if carried.is_empty() {
            String::new()
          } else if beside {
            let ids = picked(&carried);
            let again =
              if ids.is_empty() { String::new() } else { format!(" Make them again once the sync is done: `git cherry-pick {ids}`.") };
            format!(
              "\nThe merge also brought in commits the ref does not have, and the reset takes them off with it: {}.{again}",
              listed(&carried)
            )
          } else {
            // `nv git` does not speak `cherry-pick`: a merge of the last of them on the ref's
            // tip, sent as one commit.
            let last = carried.last().map(|(_, oid, _)| oid.as_str()).unwrap_or_default();
            format!(
              "\nThe merge also brought in commits the ref does not have, and the reset takes them off with it: {}. Bring them in again once the sync is done: `nv git merge --no-edit {last}`, then `nv push --flatten`, which sends what they changed as one commit.",
              listed(&carried)
            )
          };
          // Named, as what it settled of a conflict is in no other commit (ninety-second round: a
          // resolution committed in the merge went with the reset, unsaid). `nv git show` does not
          // show a merge that settled one (ninety-third round): without Git, the state kept has it.
          let merge = crate::git::git_id_of(store, own).map(|oid| hex(&oid)).unwrap_or_else(|_| hex(own));
          let itself = if beside {
            format!("\nThe merge itself stays as {merge}, should it have settled a conflict: `git show {merge}` shows how.")
          } else {
            format!(
              "\nThe merge itself stays as {merge}; should it have settled a conflict, the state the reset keeps has the files as it settled them."
            )
          };
          return Err(format!(
            "the commit \"{subject}\" is a merge of commits the ref has, taken in by Git (a `git pull` or `git merge`): made again on the ref's tip, it would put back what the ref has done since. Nothing was touched.\nTake the ref's commits in with `nv sync` instead: undo the merge ({undo}), then `nv sync`.{carried}{after}{itself}"
          ));
        }
        todo.extend(Commit::parents_of(store, &id)?);
      }
    }
  }
  // A commit of this workspace's own that is a commit of someone else's on the ref made again (Git's
  // rebase of a line that had the ref's commits in it, onto a branch of its own): the same author,
  // message and changes. What it changed is what the ref's commit left, and is merged from there,
  // as `git pull --rebase` drops such a commit by what it changes (seventy-second round: merged on
  // the old common point, the copy was taken for this workspace's own change, and the push took
  // back another writer's revert of the ref's commit).
  let copied: Vec<Change> = {
    let made_here = own_on_ref(ws, &refs)?;
    let said = |rest: &[u8]| {
      let text = String::from_utf8_lossy(rest).into_owned();
      let (head, message) = text.split_once("\n\n").unwrap_or((text.as_str(), ""));
      (head.lines().find(|l| l.starts_with("author ")).unwrap_or_default().to_string(), message.to_string())
    };
    let mut theirs_by: Vec<(Vec<Change>, (String, String))> = Vec::new();
    for id in refs.iter().filter(|id| !made_here.contains(&hex(id.as_slice()))) {
      let commit = Commit::load(store, id)?;
      if !commit.changes.is_empty() && commit.changes.iter().all(|(_, e)| e.is_none_or(|e| !e.is_dir())) {
        theirs_by.push((commit.changes, said(&commit.rest)));
      }
    }
    let mut copied: Vec<Change> = Vec::new();
    if !theirs_by.is_empty() {
      for own in &mine_since[own_landed.map_or(0, |(_, _, count)| count)..] {
        let commit = Commit::load(store, own)?;
        let key = said(&commit.rest);
        if let Some((changes, _)) = theirs_by.iter().find(|(changes, by)| *changes == commit.changes && *by == key) {
          for change in changes {
            if !copied.iter().any(|(path, _)| *path == change.0) {
              copied.push(change.clone());
            }
          }
        }
      }
    }
    copied
  };
  // Eighty-fourth round: a push that landed on a newer tip has its commits on the ref under the
  // server's ids, and those of them the workspace still stands on were taken for commits made
  // again, and what a reset below the last of them took off was taken back on the ref.
  let made_again = mine_since.iter().any(|id| !refs.contains(id) && !landed_as_sent.contains(id));
  let mine_since = mine_since.len();
  // What this workspace has to put on the tip starts after the last of those; and what they
  // changed, the ref has from this workspace, not from anyone else.
  let mut published_from = None;
  if let Some((own, _, _)) = own_landed {
    published_from = Some(root(store, Some(own))?);
  }
  let from = root(store, common)?;
  let (tip_root, base_root, head_root) = (root(store, Some(tip))?, root(store, ws.base)?, root(store, ws.head)?);
  // A directory either side set whole, and that still is that directory, stays one change.
  let mut whole = workspace::whole_since(store, Some(tip), common)?;
  whole.extend(workspace::whole_since(store, ws.head, common)?);
  // What this workspace published since is merged on what those commits left, not on the old
  // common point: a line it changed again (or back) after them is its change, not a match for
  // theirs. Where they changed a file, nobody else did before they landed, or they would not
  // have; where they did not, what they left is what the old common point had.
  // Commits this workspace made and pushed, on the ref since where the two agree, and then made
  // again (an amend, a reset and a commit): what they changed is this workspace's own, and the
  // commits made again are its word on every file they changed that nobody else has since. Such
  // a file is merged on what was pushed, so that its newer version stands (mizchi/newvcs#95: an
  // amended line was put against its pushed version, both between markers), and what the commits
  // made again took back is taken back, and said (thirty-third round: a file taken back whole
  // came back, while a line taken back beside another change stood). Commits the workspace's log
  // says it made, or the server landed for it under ids of its own making, count; a file anyone
  // else changed before the last of them is merged as it always is.
  let mut remade = false;
  let mut taken_back: Vec<Vec<u8>> = Vec::new();
  // Commits found landed as this workspace's own by what they change come first: past the last of
  // them, a pushed commit the workspace no longer has is made again or taken back all the same
  // (eighty-second round: the first of two pushed commits, made again as it was after a reset,
  // was taken for the pushed one landed, and the second was written back unsaid).
  let landed_upto = match own_landed {
    Some((_, on_ref, _)) => refs.iter().position(|id| *id == on_ref).map_or(refs.len(), |at| at + 1),
    None => 0,
  };
  // And only where something was made again: commits of the workspace's own that are all the very
  // commits the ref has are no commits made again, whatever they leave out (eighty-third round: a
  // reset below the second of two pushed commits not heard back from, with nothing committed
  // since, took the first for one made again, and the sync the push named to bring the second back
  // took it off the ref instead).
  if ws.base != common && landed_upto < refs.len() && made_again {
    let made_here = own_on_ref(ws, &refs[landed_upto..])?;
    let own = |id: &Id| made_here.contains(&hex(id.as_slice()));
    if let Some(last) = refs.iter().rposition(own).filter(|last| *last >= landed_upto) {
      let start = published_from.unwrap_or(from);
      let (mut mine, mut others): (Vec<Vec<u8>>, Vec<Vec<u8>>) = (Vec::new(), Vec::new());
      for id in &refs[landed_upto..=last] {
        let paths = Commit::load(store, id)?.changes.into_iter().map(|(path, _)| path);
        if own(id) { mine.extend(paths) } else { others.extend(paths) }
      }
      let pushed_root = root(store, Some(refs[last]))?;
      let stands: Vec<Change> = diff_keeping(store, start, pushed_root, &whole)?
        .into_iter()
        .filter(|(path, _)| mine.iter().any(|m| paths_conflict(m, path)) && !others.iter().any(|o| paths_conflict(o, path)))
        .collect();
      if !stands.is_empty() {
        // Named: each file the commits made again leave other than it was pushed, whole or in part
        // (eighty-second round: a line taken back beside a line made again went off the ref unsaid).
        for (path, pushed) in &stands {
          let now = match base_root {
            Some(root) => crate::manifest::lookup(store, root, path)?,
            None => None,
          };
          if now != *pushed {
            taken_back.push(path.clone());
          }
        }
        published_from = Some(crate::manifest::apply(store, start, &stands)?);
      }
      remade = true;
    }
  }
  done.taken_back = taken_back.iter().map(|path| String::from_utf8_lossy(path).into_owned()).collect();
  if !copied.is_empty() {
    published_from = Some(crate::manifest::apply(store, published_from.unwrap_or(from), &copied)?);
  }
  let merge_base = published_from.unwrap_or(from);
  // And what the ref did is taken from there too: the changes of the landed commits are not
  // theirs, and what the ref did to a file those commits added is (twenty-fifth round: `d/z.txt`,
  // added by a push that landed unheard, was never in the old common point, so a directory made
  // a file after it was no removal of it, and the file was in the way of every sync after).
  let theirs_from = merge_base;
  let mut theirs = diff_keeping(store, theirs_from, tip_root, &whole)?;
  let mut published = diff_keeping(store, merge_base, base_root, &whole)?;
  let _ = mine_since;
  // What the files have become since the last commit made here: kept apart from that commit all
  // the way through. Merged with theirs as if it were committed, it would come out committed.
  let mut unpublished = diff_keeping(store, base_root, head_root, &whole)?;
  // What a sync cut short wrote and nothing of the workspace's own changed since is not its
  // change, committed or not: the ref's is written.
  if !untouched.is_empty() {
    published.retain(|(path, _)| !untouched.contains_key(path));
    unpublished.retain(|(path, _)| !untouched.contains_key(path));
  }
  // The commits made here and not yet on the ref.
  let still_mine = mine_since - own_landed.map_or(0, |(_, _, count)| count);
  let chain = |_: &mut Store| -> Result<usize> { Ok(still_mine) };
  // A file the ref has as one of these commits had it, and a later one of them changed again: the
  // ref's version is this workspace's own work, whoever put it there, and the later change stands
  // on it, as Git's rebase makes it there. Against where the two last agreed it was no change, or
  // not the ref's (forty-third round: a fork pushed the first two of three commits made again as
  // one, and the third's removal of a file the second added was dropped with all three, the ref's
  // version taken for someone else's).
  if still_mine > 1
    && let Some(was) = ws.base
  {
    let mut versions: std::collections::HashMap<Vec<u8>, Vec<Entry>> = Default::default();
    let mut at_id = Some(was);
    for _ in 0..still_mine {
      let Some(id) = at_id else { break };
      let commit = Commit::load(store, &id)?;
      // A directory set whole too (forty-fourth round: a link one of them made, and a later one
      // took back, stayed on the ref with its line gone from `nv.links`).
      for (path, entry) in &commit.changes {
        if let Some(entry) = *entry {
          versions.entry(path.clone()).or_default().push(entry);
        }
      }
      at_id = commit.parents.first().copied();
    }
    // Not where the version is the one an arrival cut short wrote: a commit made with Git while
    // the arrival was cut short took it in as nv had written it, and it was never this
    // workspace's work (seventy-eighth round: `git commit -a` in the window, then `git revert`
    // of it, and the revert took the ref's change back on the ref).
    let mut wrote_cut = ws.cut_wrote.clone();
    wrote_cut.extend(arrived(ws));
    let mut own: Vec<Change> = Vec::new();
    for (path, their) in &theirs {
      let Some(their) = *their else { continue };
      if !versions.get(path).is_some_and(|had| had.contains(&their)) {
        continue;
      }
      if wrote_cut.get(path).copied().flatten() == Some((their.mode, their.id)) {
        continue;
      }
      let now = match base_root {
        Some(root) => crate::manifest::lookup(store, root, path)?,
        None => None,
      };
      if now != Some(their) && now.is_none_or(|e| !e.is_dir()) {
        own.push((path.clone(), now));
      }
    }
    for (path, now) in own {
      theirs.retain(|(other, _)| *other != path);
      published.retain(|(other, _)| *other != path);
      published.push((path, now));
    }
    published.sort_by(|a, b| a.0.cmp(&b.0));
  }
  if published.is_empty() && ws.base != common && Some(tip) != ws.base {
    // Made again as they were pushed, they are the ref's already.
    if remade {
      done.superseded = chain(store)?;
    } else {
      done.cancelled = chain(store)?;
    }
  }
  // A file removed on both sides is one thing done alike, unless one side moved it and the other
  // did not move it there: Git's rebase stops (rename/delete, rename/rename), as `nv git merge`
  // refuses. Refused, before anything is written (fortieth round: the sync took the removal for
  // the ref's own and dropped it, or kept one move and lost the other). A move is a file added
  // with the content the removed one had where the two sides last agreed; looked for only then.
  if !resuming {
    let they_removed: std::collections::HashSet<&Vec<u8>> = theirs.iter().filter(|(_, e)| e.is_none()).map(|(p, _)| p).collect();
    let gone_on_both: Vec<&Vec<u8>> = published.iter().filter(|(p, e)| e.is_none() && they_removed.contains(p)).map(|(p, _)| p).collect();
    let mut split = Vec::new();
    let in_base = |store: &mut Store, path: &[u8]| -> Result<Option<Entry>> {
      Ok(match merge_base {
        Some(root) => crate::manifest::lookup(store, root, path)?,
        None => None,
      })
    };
    for path in gone_on_both {
      let Some(was) = in_base(store, path)?.filter(|e| !e.is_dir()) else { continue };
      let mut went = [Vec::new(), Vec::new()];
      for (side, changes) in [&theirs, &published].into_iter().enumerate() {
        for (to, entry) in changes {
          if entry.is_some_and(|e| !e.is_dir() && e.id == was.id) && in_base(store, to)?.is_none() {
            went[side].push(String::from_utf8_lossy(to).into_owned());
          }
        }
        went[side].sort();
      }
      if went[0] != went[1] && (!went[0].is_empty() || !went[1].is_empty()) {
        let said = |side: &[String], who: &str| match side {
          [] => format!("{who} removed it"),
          to => format!("{who} moved it to {}", to.join(", ")),
        };
        split.push(format!("{} ({}; {})", String::from_utf8_lossy(path), said(&went[0], "the ref"), said(&went[1], "a commit here")));
      }
    }
    if !split.is_empty() {
      landed_though_refused(ws, false, strict_landed)?;
      let first = if workspace::unheard_push(ws).is_some() {
        "\nThe last push from here was not heard back from, and nothing is set aside until it is: `nv push <dir>` sends it again and hears back."
      } else {
        ""
      };
      return Err(format!(
        "a file moved on one side and removed, or moved elsewhere, on the other: {}. Nothing was touched.\nGit stops a rebase here for a person to choose; so does nv.{first} Set this workspace's unpushed work aside with `nv restore <dir> pushed` (it says under which id the work is kept), sync, and make the change again on top.",
        split.join(", ")
      ));
    }
  }
  // What the ref has that this workspace published is this workspace's own work, landed: not a
  // change of theirs.
  let landed: Vec<Change> = published.iter().filter(|p| theirs.contains(p)).cloned().collect();
  published.retain(|p| !landed.contains(p));
  theirs.retain(|t| !landed.contains(t));
  // What `nv git add` staged of a path the ref changed would be committed over what the ref
  // brings (thirteenth round): refused, or, where it is too late for that, unstaged. A change of
  // this workspace's own that landed is not the ref's: what was staged after it stands on it
  // (fourth pass: a push of one's own commit unstaged the file staged since).
  // Beside Git the staging is in Git's index, and the same holds of it (seventeenth round: a sync
  // wrote the ref's version into Git's index over what the user had staged).
  let beside_git = crate::colocated::shared(&ws.root);
  let staged = if beside_git { crate::colocated::staged_in_gits_index(&ws.root)? } else { workspace::staged_apart(store, ws)? };
  // And an edit of a file Git is told to leave as it is, which neither Git nor nv commits: `git
  // pull` refuses to merge over it, and so does a sync. Too late to refuse, Git is told again to
  // leave the file as it is once the files are written (`colocated::mirror`).
  if beside_git && staging == Staging::Refuse && !resuming {
    let changed: Vec<Vec<u8>> = theirs.iter().map(|(t, _)| t.clone()).collect();
    let hidden = crate::colocated::hidden_edits(&ws.root, &changed)?;
    if !hidden.is_empty() {
      return Err(format!(
        "Git is told to leave these as they are, they hold an edit Git does not see, and the ref changed them: {}. Nothing was touched.\nGit's `pull` refuses here too: undo the edit, or tell Git to look at the file again (`git update-index --no-skip-worktree <path>` or `--no-assume-unchanged`) and commit it, then sync.",
        hidden.join(", ")
      ));
    }
  }
  let hit: Vec<Vec<u8>> = staged.into_iter().filter(|p| theirs.iter().any(|(t, _)| paths_conflict(t, p))).collect();
  if !hit.is_empty() {
    let named = hit.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>();
    if staging == Staging::Refuse && !resuming {
      let (add, commit, unstage) = if beside_git {
        ("`git add`", "`git commit`", "`git restore --staged <path>`")
      } else {
        ("`nv git add`", "`nv git commit`", "`nv git restore --staged <path>`")
      };
      return Err(format!(
        "these are staged with {add}, and the ref changed them: {}. Nothing was touched.\nThe staged copy would not have what the ref brings, and a commit of it would take that out again: commit them first ({commit}), or unstage them ({unstage}), then sync.",
        named.join(", ")
      ));
    }
    // What was staged is kept, as a state of its own, before it is unstaged: a staged copy that is
    // not what is on disk would otherwise be in no file, index or state (second pass). Beside Git,
    // Git's index takes the ref's version of these paths as Git follows.
    let entries =
      if beside_git { crate::colocated::staged_entries_in_git(store, &ws.root, &hit)? } else { workspace::staged_entries(&ws.root, &hit) };
    let kept = Commit { parents: ws.head.into_iter().collect(), rest: rest_of_staged(author), changes: entries }.store(store)?;
    root_of(store, &kept)?;
    store.flush()?;
    ws.log("unstaged", &kept)?;
    if !beside_git {
      workspace::unstage(&ws.root, &hit)?;
    }
    done.unstaged = named;
    done.unstaged_kept = Some(kept);
  }
  if !published.is_empty() {
    // Commits published here and not pushed come out of this as one commit: said, not done silently.
    done.folded = chain(store)?;
  } else if !landed.is_empty() && ws.base != common && Some(tip) != ws.base {
    // The ref has the same changes, and not these commits: they are dropped, and that is said too.
    let mut on_the_ref = false;
    let mut at = Some(tip);
    while let Some(id) = at.filter(|id| Some(*id) != common) {
      if Some(id) == ws.base {
        on_the_ref = true;
        break;
      }
      at = Commit::parents_of(store, &id)?.first().copied();
    }
    if !on_the_ref {
      done.superseded = chain(store)?;
    }
  }

  let file = |entry: &Option<Entry>| entry.filter(|e| e.mode & MODE_KIND == MODE_FILE);
  let at = |store: &mut Store, root: Option<Id>, path: &[u8]| -> Result<Option<Entry>> {
    Ok(match root {
      Some(root) => crate::manifest::lookup(store, root, path)?,
      None => None,
    })
  };
  // A file the ref moved, and this workspace changed: the change goes where the file went, as
  // Git's rebase takes it there (mizchi/newvcs#93: refused as text that does not merge, the way
  // on dropped the edit). A move is a path the ref removed, and the one path it added whose
  // content is what the removed one had where the two sides last agreed. Only the paths the two
  // sides changed are looked at, never the tree; a content the ref put under two names, or under
  // a name this workspace changed too, is no move, and refused as before.
  // A file removed here, committed or not, is not followed: its removal meets the ref's move as
  // before, at the name it had.
  let mut edited: std::collections::HashSet<&[u8]> =
    published.iter().chain(&unpublished).filter(|(_, now)| file(now).is_some()).map(|(path, _)| path.as_slice()).collect();
  for (path, now) in published.iter().chain(&unpublished) {
    if now.is_none() {
      edited.remove(path.as_slice());
    }
  }
  // The files the ref wrote, by content: looked up once for each file it removed that was edited
  // here, so that the cost is the ref's changes and this workspace's, not their product.
  let mut written: std::collections::HashMap<Id, Vec<&Vec<u8>>> = Default::default();
  if !edited.is_empty() {
    for (other, entry) in &theirs {
      if let Some(entry) = file(entry) {
        written.entry(entry.id).or_default().push(other);
      }
    }
  }
  let mut moves: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
  for (path, entry) in &theirs {
    if entry.is_some() || !edited.contains(path.as_slice()) || !in_view(&ws.prefixes, path, false) {
      continue;
    }
    let Some(was) = file(&at(store, merge_base, path)?) else { continue };
    let mut to = Vec::new();
    for other in written.get(&was.id).into_iter().flatten() {
      if at(store, merge_base, other)?.is_none() {
        to.push(*other);
      }
    }
    if let [to] = to[..]
      && in_view(&ws.prefixes, to, false)
      && !published.iter().chain(&unpublished).any(|(mine, _)| paths_conflict(mine, to))
    {
      moves.push((path.clone(), to.clone()));
    }
  }
  drop(edited);
  // Two files of the same content that went to one name: neither is known to be the one moved.
  let mut taken: std::collections::HashMap<&[u8], usize> = Default::default();
  for (_, to) in &moves {
    *taken.entry(to.as_slice()).or_default() += 1;
  }
  let carried: std::collections::HashMap<Vec<u8>, Vec<u8>> = moves.iter().filter(|(_, to)| taken[to.as_slice()] == 1).cloned().collect();
  drop(taken);
  // Where each carried change came from: what it is merged on is what was there.
  let came_from: std::collections::HashMap<Vec<u8>, Vec<u8>> = carried.iter().map(|(from, to)| (to.clone(), from.clone())).collect();
  let origin = |path: &[u8]| -> Vec<u8> { came_from.get(path).cloned().unwrap_or_else(|| path.to_vec()) };
  for (path, _) in published.iter_mut().chain(unpublished.iter_mut()) {
    if let Some(to) = carried.get(path) {
      *path = to.clone();
    }
  }
  // The contents this store lacks: what is to be written inside the view, and theirs of every
  // file that has to be merged. One request.
  // Nothing too long or too deep for this file system, from where the workspace is, before a
  // directory set whole is so much as opened: checked at every arrival, not only when its
  // commits first came, so a refusal is a refusal each time and never a crash or half a write.
  let room = crate::manifest::MAX_PATH.saturating_sub(std::fs::canonicalize(&ws.root).map_or(0, |r| r.as_os_str().len() + 1) + 1);
  for (path, entry) in &theirs {
    if path.len() > room {
      return Err(format!(
        "the ref has `{}…`, a path longer than nv writes here: {} bytes at most, counted from the top of the disk, which leaves {room} below {} (the length macOS takes; Linux would take more). Nothing was touched; a workspace nearer the top of the disk could hold it.",
        String::from_utf8_lossy(&path[..60.min(path.len())]),
        crate::manifest::MAX_PATH,
        ws.root.display()
      ));
    }
    if let Some(dir) = entry.filter(|e| e.is_dir()) {
      // Only a path too long is said to be one: a tree missing is not (twenty-seventh round).
      crate::manifest::folded_twins_within(store, dir.id, path, room).map_err(|why| match why.starts_with("a tree has a path longer than") {
        true => format!(
          "{why}: longer than nv writes here ({room} bytes below the workspace, {} counted from the top of the disk). Nothing was touched.",
          crate::manifest::MAX_PATH
        ),
        false => format!("{why}. Nothing was touched."),
      })?;
    }
  }
  let theirs_files = workspace::removals_first(expand(store, theirs_from, &theirs)?);
  // A file nv does not track (one it is told to leave out) where the ref brings a file, or has a
  // directory: refused and named, before anything is written, as `git pull` refuses over an
  // untracked file (sixty-second round: it was merged with what the ref brought, or set beside it
  // as a save made while the sync wrote, and an undoing of the sync removed it).
  // And by the sync that finishes one cut short, of what is still to be written: one put there
  // since the kill is as much in the way (sixty-fourth round: a directory left out, made where the
  // ref brought a file, was gone past, and the next commit removed the ref's file). What the sync
  // cut short wrote itself is not, and what the rules do not leave out is taken in as the
  // writer's, as before.
  if staging == Staging::Refuse || resuming {
    let to_check: Vec<Change> = if resuming {
      let wrote = arrived(ws);
      theirs_files.iter().filter(|(path, _)| !wrote.contains_key(path)).cloned().collect()
    } else {
      theirs_files.clone()
    };
    let removed: std::collections::HashSet<Vec<u8>> = if resuming {
      arrived(ws).into_iter().filter(|(_, entry)| entry.is_none()).map(|(path, _)| path).collect()
    } else {
      Default::default()
    };
    let found = workspace::untracked_under_as(store, ws, ws.head, &to_check, resuming, &removed)?;
    if !found.is_empty() {
      let again = if resuming { "then sync again, which finishes the sync that was cut short" } else { "then sync" };
      return Err(format!(
        "not tracked here, and where the ref brings a file of its own, or in a directory where it brings one: {}. Nothing was touched.\nnv has not recorded it (it is left out, by `.gitignore` or Git's exclude file, or stands where the ref has a file or a directory), and the sync would write over it: move it elsewhere, {again}.",
        found.join(", ")
      ));
    }
  }
  // Where this file system takes two names for one, a directory of the ref's that has both cannot
  // be written: one would land on the other, or be written through it.
  if ws.root.join(".NV").join("workspace").is_file() {
    let mut dirs: Vec<&[u8]> = theirs_files
      .iter()
      .filter(|(_, entry)| entry.is_some())
      .map(|(path, _)| path.iter().rposition(|&b| b == b'/').map_or(&path[..0], |at| &path[..at]))
      .collect();
    dirs.sort();
    dirs.dedup();
    for dir in dirs {
      if let Some((a, b)) = crate::manifest::dir_twins(store, tip_root, dir)? {
        return Err(format!(
          "the ref has both `{}` and `{}`, which this file system takes for one name. Nothing was touched; one of them has to be renamed on the ref, from a workspace on a file system that tells them apart.",
          String::from_utf8_lossy(&a),
          String::from_utf8_lossy(&b)
        ));
      }
    }
  }
  let index = ws.load_index();
  let mut wanted: Vec<(Id, Option<Id>)> = Vec::new();
  for (path, entry) in &theirs_files {
    if !in_view(&ws.prefixes, path, false) {
      done.outside_view += 1;
    }
    if fetched_in_view(&ws.prefixes, path)
      && let Some(entry) = entry.filter(|e| e.mode != MODE_GITLINK && !store.contains(&e.id))
    {
      wanted.push((entry.id, index.get(path).map(|known| known.entry.id)));
    }
  }
  for (path, entry) in &theirs {
    let touched = published.iter().chain(&unpublished).any(|(mine, _)| mine == path);
    if let Some(entry) = file(entry).filter(|e| touched && !store.contains(&e.id) && !wanted.iter().any(|(id, _)| *id == e.id)) {
      wanted.push((entry.id, None));
    }
  }
  drop(index);
  let (fetched, large) = fetch_contents(store, url, &wanted)?;
  done.contents_fetched += fetched;
  done.large_fetched += large;
  // A link is made to lead where its content says: one no file system can make (thirteenth round:
  // a 5,000-byte target left the workspace half way) is refused before anything is written.
  // A directory set whole is opened for its links too (second pass: a link inside one got by).
  let dirs: Vec<Change> = theirs.iter().filter(|(_, e)| e.is_some_and(|e| e.is_dir())).cloned().collect();
  // And a file Git reads, `.gitmodules` or `.gitattributes`, is held to what Git's fsck holds it
  // to (round 20: a `url` that is an option was taken, and handed to whoever exported the ref).
  let read_by_git = |path: &[u8], e: &Entry| {
    e.mode == 0o120000
      || (e.mode & 0o170000 == 0o100000 && crate::fsck::dotfile(path.rsplit(|&b| b == b'/').next().unwrap_or(path)).is_some())
  };
  let mut links: Vec<Change> = theirs.iter().filter(|(path, e)| e.is_some_and(|e| read_by_git(path, &e))).cloned().collect();
  if !dirs.is_empty() {
    links
      .extend(crate::manifest::expand(store, theirs_from, &dirs)?.into_iter().filter(|(path, e)| e.is_some_and(|e| read_by_git(path, &e))));
  }
  for (path, entry) in &links {
    let Some(link) = *entry else { continue };
    if !in_view(&ws.prefixes, path, false) {
      continue;
    }
    let Some(bytes) = store.get(&link.id)? else { continue };
    if link.mode != 0o120000 {
      let kind = crate::fsck::dotfile(path.rsplit(|&b| b == b'/').next().unwrap_or(path));
      if let Some(said) = kind.and_then(|kind| crate::fsck::content_said(path, kind, &bytes)) {
        return Err(format!("the ref has what Git does not take: {said}. Nothing was touched."));
      }
    } else if !crate::manifest::link_ok(&bytes) {
      return Err(format!(
        "the ref has `{}` as a link to somewhere no file system can make a link lead (nothing, a NUL, or more than 1,024 bytes). Nothing was touched.",
        String::from_utf8_lossy(path)
      ));
    }
  }

  // One file, three ways. `Ok(None)`: not text, not to be merged.
  let content = |store: &mut Store, entry: Option<Entry>| -> Result<std::sync::Arc<Vec<u8>>> {
    match entry {
      Some(entry) => store.get(&entry.id)?.ok_or_else(|| format!("the content {} is missing", hex(&entry.id))),
      None => Ok(Default::default()),
    }
  };
  // `merge=union` paths, as `.gitattributes` on disk says: both sides' lines, and merged.
  let ws_root = ws.root.clone();
  // What each file left with both versions was merged from, and the bytes merged: kept in the
  // store as its conflict once the arrival is written (`docs/conflicts.md`).
  let sides: std::cell::RefCell<std::collections::HashMap<Vec<u8>, Sides>> = Default::default();
  let three_way =
    |store: &mut Store, path: &[u8], was: Option<Entry>, ours: Entry, theirs: Entry| -> Result<Option<(Vec<u8>, bool, u32)>> {
      // The mode is merged as the text is: whoever changed it from what both had, has it.
      let mode = match was {
        Some(was) if was.mode == ours.mode => theirs.mode,
        _ => ours.mode,
      };
      let given = (was.filter(|e| !e.is_dir()), ours, theirs);
      let (was, ours, theirs) = (content(store, was.filter(|e| !e.is_dir()))?, content(store, Some(ours))?, content(store, Some(theirs))?);
      // A driver the configuration defines is given the file whatever it holds, as Git gives it.
      let how = crate::drivers::merge_of(&ws_root, path);
      let driven = matches!(how, crate::union::Merge::Driver(ref d) if crate::drivers::command(&ws_root, d).is_some());
      // What holds no lines, or is said not to be merged (`-merge`, `binary`, `merge=binary`), is
      // not merged: the two versions clash.
      if ((ours.contains(&0) || theirs.contains(&0)) && !driven) || how == crate::union::Merge::Binary {
        return Ok(None);
      }
      // The list of links, line by line by path, where it is as nv writes it.
      if path == crate::links::FILE.as_bytes()
        && let Some(text) = crate::links::merged(&was, &ours, &theirs)
      {
        return Ok(Some((text, true, mode)));
      }
      let (text, clean) = crate::drivers::merge_file_marked(&ws_root, path, &was, &ours, &theirs)?;
      if !clean {
        sides.borrow_mut().insert(path.to_vec(), (given.0, given.1, given.2, crate::store::object_id(Kind::Blob, &text)));
      }
      Ok(Some((text, clean, mode)))
    };
  let mut clash: Vec<String> = Vec::new();
  let mut spelled: Vec<(String, String)> = Vec::new();
  let name = |path: &[u8]| String::from_utf8_lossy(path).into_owned();

  // First what was published here against what the ref took: commit against commit.
  let mut merged_published: std::collections::HashMap<Vec<u8>, Entry> = Default::default();
  let mut unsettled: std::collections::HashSet<Vec<u8>> = Default::default();
  // Finishing an arrival a kill cut short: a file of the commit's own it wrote and nobody touched
  // since is the merge, whatever merging again would give (eighth pass: with another driver by
  // then, the commit was merged again and disagreed with the file, markers and all).
  let wrote = if resuming { arrived(ws) } else { Default::default() };
  let as_written = |path: &[u8]| -> Option<workspace::Content> {
    let (mode, id) = wrote.get(path).copied().flatten()?;
    if unpublished.iter().any(|(other, _)| other == path) {
      return None;
    }
    let (disk_mode, bytes) = workspace::stored_at(ws, path).ok()??;
    (disk_mode == mode && crate::store::object_id(Kind::Blob, &bytes) == id).then_some((mode, bytes))
  };
  // The length of the markers of each file left with both versions: asked of the attributes
  // when the file is merged, before anything of the arrival is written (a `.gitattributes`
  // among it gives the path another length from then on), and of the arrival's own note for a
  // file it wrote before a kill.
  let wrote_markers = if resuming { arrived_markers(ws) } else { Default::default() };
  let mut given: std::collections::HashMap<Vec<u8>, usize> = Default::default();
  let length_now = |path: &[u8]| crate::drivers::marker_size(&ws_root, path);
  for (path, ours) in &published {
    match theirs.iter().find(|(other, _)| other == path) {
      Some((_, their)) => match (file(ours), file(their)) {
        (Some(ours), Some(_)) if let Some((mode, bytes)) = as_written(path) => {
          let length = wrote_markers.get(path).copied().unwrap_or_else(|| length_now(path));
          if crate::drivers::holds_a_marker_of(&bytes, length) {
            given.insert(path.clone(), length);
            unsettled.insert(path.clone());
          } else {
            merged_published.insert(path.clone(), Entry { mode, id: store.put(Kind::Blob, &bytes, Some(ours.id))? });
          }
        }
        (Some(ours), Some(their)) => {
          let was = at(store, merge_base, &origin(path))?;
          match three_way(store, path, was, ours, their)? {
            Some((text, true, mode)) => {
              merged_published.insert(path.clone(), Entry { mode, id: store.put(Kind::Blob, &text, Some(ours.id))? });
            }
            // Left with both versions, a file is settled on disk: one outside the view is not
            // there to settle, and leaving it would drop this workspace's side of it.
            Some(_) if !in_view(&ws.prefixes, path, false) => clash.push(name(path)),
            Some(_) => {
              given.insert(path.clone(), length_now(path));
              unsettled.insert(path.clone());
            }
            None => clash.push(name(path)),
          }
        }
        _ => clash.push(name(path)),
      },
      None if theirs.iter().any(|(other, _)| paths_conflict(path, other)) => clash.push(name(path)),
      // A name the ref has under another spelling, that this work does not take away: the commit
      // made of the two would be one no server takes, and every push after it refused
      // (twenty-second round: `README` landed, `readme` was put on it, and nothing went on).
      None if ours.is_some() => {
        if let Some(other) = spelled_otherwise(store, tip_root, path)?
          && !all_removed(store, tip_root, &other, &published)?
        {
          spelled.push((name(&other), name(path)));
        }
      }
      None => {}
    }
  }
  if !spelled.is_empty() {
    landed_though_refused(ws, resuming, strict_landed)?;
    let pairs = spelled.iter().map(|(theirs, mine)| format!("`{theirs}` and your `{mine}`")).collect::<Vec<_>>().join(", ");
    return Err(format!(
      "the ref has {pairs}: names macOS and Windows take for one, which no server takes in one tree. Nothing was touched. Set this workspace's unpushed work aside with `nv restore <dir> pushed` (it says under which id the work is kept), sync, and make the change again under another name."
    ));
  }
  // What this workspace's commit is, put on the tip: its changes, the merged ones merged. A file
  // left for a person is out of it: there the workspace is on what the ref has.
  let had_some = !published.is_empty();
  let published: Vec<Change> = published
    .into_iter()
    .filter(|(path, _)| !unsettled.contains(path))
    .map(|(path, entry)| match merged_published.get(&path) {
      Some(merged) => (path, Some(*merged)),
      None => (path, entry),
    })
    // Merged, a change may come to exactly what the ref has: then it is no change to put on the tip.
    .filter(|(path, entry)| theirs.iter().find(|(other, _)| other == path).is_none_or(|(_, their)| their != entry))
    .collect();
  if had_some && published.is_empty() && unsettled.is_empty() {
    (done.superseded, done.folded) = (done.folded, 0);
  }
  // What the new commit has at a path, where that is not what the old one had.
  let moved = |path: &[u8]| -> Option<Option<Entry>> {
    if let Some(merged) = merged_published.get(path) {
      return Some(Some(*merged));
    }
    theirs.iter().find(|(other, _)| other == path).map(|(_, entry)| *entry)
  };

  // Then what the files have become since, onto that: each change against the commit it was made on.
  enum Outcome {
    /// The file is to hold this, and it differs from the new commit by it.
    Pending(Option<Entry>),
    /// Both versions between markers, for a person.
    Both(Vec<u8>, u32),
  }
  let mut outcome: std::collections::HashMap<Vec<u8>, Outcome> = Default::default();
  let mut merges = 0;
  for (path, now) in &unpublished {
    if unsettled.contains(path) {
      continue;
    }
    let Some(new) = moved(path) else {
      // The commit below it did not change at this path: the change stands as it is.
      if theirs.iter().any(|(other, _)| paths_conflict(path, other)) {
        clash.push(name(path));
      }
      outcome.insert(path.clone(), Outcome::Pending(*now));
      continue;
    };
    if *now == new {
      continue;
    }
    let was = at(store, base_root, &origin(path))?;
    // Finishing an arrival a kill cut short, what cannot be merged was changed since the kill: the
    // arrival began, as no sync begins over a clash, and is finished. The writer's file stands as
    // it is, on top of what arrives, a change not committed, and that is said (twenty-fifth round:
    // refused as a sync begun now is, the half-written arrival could never be finished, and
    // nothing could be committed or restored while it was not).
    let mut cannot_merge = |path: &Vec<u8>| {
      if resuming {
        outcome.insert(path.clone(), Outcome::Pending(*now));
        // Where the ref removed it, taking the ref's is removing it: `restore` would put back the
        // index and leave the file (a review of the pull request).
        match new {
          // Moved, where it went is said (thirty-sixth round: in a view, told only that the ref
          // removed it, the writer committed it back beside where it went).
          None => {
            let to: Vec<String> = theirs
              .iter()
              .filter(|(other, entry)| {
                other != path && was.is_some_and(|w| !w.is_dir()) && entry.is_some_and(|e| Some(e.id) == was.map(|w| w.id))
              })
              .map(|(other, _)| name(other))
              .collect();
            done.stood_over_removed.push(if to.is_empty() { name(path) } else { format!("{} (moved to {})", name(path), to.join(", ")) })
          }
          Some(_) => done.stood_over.push(name(path)),
        }
      } else {
        clash.push(name(path));
      }
    };
    match (file(now), file(&new)) {
      (Some(ours), Some(their)) => match three_way(store, path, was, ours, their)? {
        Some((text, true, mode)) => {
          let merged = Entry { mode, id: store.put(Kind::Blob, &text, Some(ours.id))? };
          merges += 1;
          if Some(merged) != new {
            outcome.insert(path.clone(), Outcome::Pending(Some(merged)));
          }
        }
        Some((text, false, mode)) => {
          given.insert(path.clone(), length_now(path));
          outcome.insert(path.clone(), Outcome::Both(text, mode));
        }
        None => cannot_merge(path),
      },
      _ => cannot_merge(path),
    }
  }
  // A file of the writer's that stands on top of what arrives keeps what arrives above or below it
  // from being written: a directory made a file, or a file made a directory, with the writer's
  // file where the other goes. That path stands too, as it is, a difference not committed (a
  // review of the pull request: the arrival placed it over the writer's file, was refused, and was
  // cut short for good).
  let standing_files: Vec<Vec<u8>> =
    outcome.iter().filter(|(_, o)| matches!(o, Outcome::Pending(Some(e)) if !e.is_dir())).map(|(path, _)| path.clone()).collect();
  for path in &standing_files {
    let mut kept_out = Vec::new();
    for (other, entry) in &theirs_files {
      if other != path && paths_conflict(path, other) && !outcome.contains_key(other) {
        outcome.insert(other.clone(), Outcome::Pending(None));
        if entry.is_some() {
          kept_out.push(name(other));
        }
      }
    }
    // What the ref has there and is not written is named, with the way to take it once the
    // writer's file is out of its way (seventy-seventh round: told only to remove the file to take
    // the ref's removal, the writer did, and the next push took the ref's file above it off the
    // ref: it was on no disk, and nothing said it was not written).
    if !kept_out.is_empty() {
      let mine = name(path);
      let note = format!(
        " (the ref's {} is not written while it stands: once it is gone, `nv git restore {}` writes it)",
        kept_out.join(", "),
        kept_out.join(" ")
      );
      for said in done.stood_over_removed.iter_mut().chain(done.stood_over.iter_mut()) {
        if *said == mine || said.starts_with(&format!("{mine} (moved to ")) {
          said.push_str(&note);
        }
      }
    }
  }
  // A file the two commits changed in the same lines: both versions, the workspace's being the
  // file as it is now. One removed since, and not committed, is not a file that can hold both:
  // left with both versions, its removal would be undone without a word (seventeenth round).
  let removed_since: Vec<String> =
    unsettled.iter().filter(|path| unpublished.iter().any(|(other, now)| other == *path && file(now).is_none())).map(|p| name(p)).collect();
  if !removed_since.is_empty() {
    // Finishing a sync cut short, the head is what the first run to finish it recorded of the
    // writer's files, and a file put back since, as the refusal below says to, is not in it: it is
    // recorded now, over the directory or the removal, and the arrival worked out again from
    // there (eighty-second round: put back as advised, it went unseen, and every sync refused).
    if trusting_disk && let Some(head) = ws.head {
      let mut back: Vec<Change> = Vec::new();
      for path in unsettled.iter().filter(|path| unpublished.iter().any(|(other, now)| other == *path && file(now).is_none())) {
        if workspace::link_on_the_way(&ws.root, path).is_some() {
          continue;
        }
        if let Ok(Some((mode, bytes))) = workspace::stored_at(ws, path)
          && mode != crate::manifest::MODE_LINK
        {
          let had = at(store, head_root, path)?.filter(|e| !e.is_dir());
          back.push((path.clone(), Some(Entry { mode, id: store.put(Kind::Blob, &bytes, had.map(|e| e.id))? })));
        }
      }
      if !back.is_empty() {
        // Put back as it was before the sync, not over what the sync wrote: the arrival writes it
        // again, with both versions, as one begun now would, rather than taking it for the writer
        // settling to its own side.
        let notes = std::fs::read_to_string(arrived_files(ws)).unwrap_or_default();
        let kept: String = notes
          .lines()
          .filter(|line| line.split(' ').next().and_then(unhex).is_none_or(|path| !back.iter().any(|(other, _)| *other == path)))
          .map(|line| format!("{line}\n"))
          .collect();
        if kept.len() != notes.len() {
          crate::write_whole(&arrived_files(ws), kept)?;
        }
        let id = workspace::carry(store, head, back.clone(), author)?;
        store.durable()?;
        ws.log("snapshot", &id)?;
        ws.sync_log()?;
        workspace::Standing::moved_head(ws, head, id)?;
        ws.head = Some(id);
        ws.save()?;
        index_as_head(ws, &back)?;
        return arrive_from(store, ws, url, Tip { id: tip, seq }, author, Resuming::AfterAKill, staging);
      }
    }
    let mut removed_since = removed_since;
    removed_since.sort();
    // While a sync is cut short, `nv git restore` is refused: the way that works is named.
    let way = if resuming {
      "`nv git show HEAD:<path> > <path>`, once whatever stands there is moved aside, or `git restore <path>` beside Git; the sync that was cut short is finished by the next"
    } else {
      "`nv git restore <path>`, or `git restore <path>` beside Git"
    };
    return Err(format!(
      "removed here and not committed, where the commits on both sides changed the same lines: {}. Nothing was touched.\nA file left with both versions cannot hold its removal: put it back as last committed ({way}), sync and settle it, then remove it again.",
      removed_since.join(", ")
    ));
  }
  // One changed since, and not committed, would have the change on its side of the markers, and
  // the commit made again when it is settled would take it in (thirty-eighth round: in a fork,
  // under the parent's name). Git's `pull --rebase` is refused over changes not committed.
  let mut changed_since: Vec<String> = unsettled
    .iter()
    .filter(|path| !resuming && unpublished.iter().any(|(other, now)| other == *path && file(now).is_some()))
    .map(|p| name(p))
    .collect();
  if !changed_since.is_empty() {
    changed_since.sort();
    return Err(format!(
      "changed here and not committed, where the commits on both sides changed the same lines: {}. Nothing was touched.\nSettled, a file left with both versions would put the change into the commit made again: commit it first (`nv commit <dir> <message>`), then sync.",
      changed_since.join(", ")
    ));
  }
  for path in &unsettled {
    if let Some((mode, bytes)) = as_written(path) {
      outcome.insert(path.clone(), Outcome::Both(bytes, mode));
      continue;
    }
    let (was, their) = (at(store, merge_base, &origin(path))?, moved(path).flatten());
    let ours = file(&at(store, head_root, &origin(path))?).or(file(&at(store, base_root, &origin(path))?));
    match (ours, their) {
      (Some(ours), Some(their)) => match three_way(store, path, was, ours, their)? {
        Some((text, _, mode)) => {
          outcome.insert(path.clone(), Outcome::Both(text, mode));
        }
        None => clash.push(name(path)),
      },
      _ => clash.push(name(path)),
    }
  }
  if !clash.is_empty() {
    clash.sort();
    clash.dedup();
    landed_though_refused(ws, resuming, strict_landed)?;
    // A path the ref took away is no file to make what the ref has: said, with where its content
    // went, where the ref has it under another name (twenty-seventh round: a file moved on the ref
    // and edited here was refused as text that does not merge, and the way on dropped the edit).
    let mut gone = Vec::new();
    let mut outside: Vec<String> = Vec::new();
    for path in &clash {
      let bytes = path.as_bytes();
      if !theirs.iter().any(|(other, entry)| other == bytes && entry.is_none()) {
        continue;
      }
      // What it was where the two last agreed, or, where it was not there, as committed here: a
      // file the ref moved has that content where it went, not the one a commit here edited it to
      // (thirty-fifth round: an edit committed in a view was told the file was removed, and not
      // where it went).
      let was: Vec<Entry> =
        [at(store, merge_base, bytes)?, at(store, base_root, bytes)?].into_iter().flatten().filter(|e| !e.is_dir()).collect();
      let to: Vec<String> = theirs
        .iter()
        .filter(|(other, entry)| other != bytes && entry.is_some_and(|e| was.iter().any(|w| w.id == e.id)))
        .map(|(other, _)| name(other))
        .collect();
      outside.extend(to.iter().filter(|to| !in_view(&ws.prefixes, to.as_bytes(), false)).cloned());
      gone.push(if to.is_empty() { path.clone() } else { format!("{path} (moved to {})", to.join(", ")) });
    }
    let ref_name = remote_of(ws).map_or("<ref>".to_string(), |(_, name)| name.to_string());
    let mut said = cannot_merge(&clash, &gone, workspace::unheard_push(ws).is_some(), &ref_name);
    // Where it went is outside the view, the edit cannot be made again here (thirty-eighth round:
    // told to, a view went on being refused): the way on a view has is said.
    if !outside.is_empty() {
      let dirs: std::collections::BTreeSet<&str> = outside.iter().map(|to| to.rsplit_once('/').map_or(".", |(dir, _)| dir)).collect();
      said.push_str(&format!(
        "
{} is outside this view: set the work aside with `nv restore <dir> pushed`, and make the edit again in a workspace that has it (`nv clone <url> <ref> <dir> {}`).",
        outside.join(", "),
        dirs.into_iter().collect::<Vec<_>>().join(" ")
      ));
    }
    return Err(said);
  }
  done.merged = merged_published.len() + merges;

  // From here files are written. Should this process be killed, the next one finishes the arrival
  // from what is recorded, and does not take half-written files for the workspace's own work.
  store.flush()?;
  // The paths the files may have to change at: where the commit below them moved, and where a merge was made.
  let mut paths: Vec<(Vec<u8>, Option<Entry>)> = theirs_files.clone();
  for path in outcome.keys() {
    if !paths.iter().any(|(other, _)| other == path) {
      let new = moved(path).unwrap_or(at(store, base_root, path)?);
      paths.push((path.clone(), new));
    }
  }
  // Finishing an arrival a kill cut short, with files written since the kill (neither what the
  // workspace had recorded nor what the arrival brings): they are recorded first, as the
  // workspace's own, and the arrival is worked out again on top of them, as one begun now would
  // be. Merged into what arrives unrecorded, a second kill left that merge for the next to take
  // for the writer's work and merge again (the oracle of formal/stop: markers within markers).
  if trusting_disk && let Some(head) = ws.head {
    let mut edited: Vec<Change> = Vec::new();
    for (path, new) in &paths {
      // Written by the arrival before the kill: what is there is the arrival's, or the writer's on top of it.
      if !in_view(&ws.prefixes, path, false) || wrote.contains_key(path) {
        continue;
      }
      let new = merged_published.get(path).map_or(*new, |merged| Some(*merged));
      // A file to be left with both versions included: whether the kill came before its markers
      // were written or after, what is there now and is neither is the writer's, and worked out
      // again it meets what arrives (the oracle of formal/stop: taken for a file left with both
      // versions and settled since, one never written kept the writer's line in place of the
      // ref's, with nothing to say so). Settled after its markers, it meets the ref's again.
      let target = match outcome.get(path) {
        Some(Outcome::Both(text, mode)) => (*mode, Some(crate::store::object_id(Kind::Blob, text))),
        Some(Outcome::Pending(wanted)) => (wanted.map_or(0, |e| e.mode), wanted.map(|e| e.id)),
        None => (new.map_or(0, |e| e.mode), new.map(|e| e.id)),
      };
      // A directory where the workspace stood is no file that was there (round 20).
      let on_disk = at(store, head_root, path)?.filter(|e| !e.is_dir());
      let was = (on_disk.map_or(0, |e| e.mode), on_disk.map(|e| e.id));
      let Ok(disk) = workspace::stored_at(ws, path) else { continue };
      // Only a file of text is worked out again: one removed, made a directory or a link since
      // stands as the writer's, on top of what arrives (seventh pass: worked out again, it could
      // not be merged as text, and the workspace could not be moved again).
      if !disk.as_ref().is_some_and(|(mode, _)| *mode != crate::manifest::MODE_LINK) {
        // A link or a directory made where the ref changed the file, before what it brings was
        // written: it stands, and is said to (seventy-second round, C: unsaid, it was taken for
        // the writer's change on top of the ref's, and the next push took the ref's change back,
        // where a sync not cut short refuses the same). A removal is said where it is put back.
        let link = disk.as_ref().map(|(mode, bytes)| (*mode, Some(crate::store::object_id(Kind::Blob, bytes))));
        let dir = disk.is_none() && std::fs::symlink_metadata(ws.root.join(workspace::to_path(path))).is_ok_and(|m| m.is_dir());
        // A directory the workspace had there is not one made since: what is in it is looked at
        // path by path, as what the ref removes (seventy-third round, B: an untouched directory
        // the ref made a file was named as changed here, and the ref's file was written all the same).
        // A link put back as the workspace last committed it is no change of the writer's, whatever
        // the head a sync cut short since had carried there: recorded so, the arrival takes the
        // ref's (seventy-seventh round: made a file and put back between two cuts, the old link
        // stood as the writer's change, and the next push took the ref's change back).
        let committed = at(store, base_root, path)?.filter(|e| !e.is_dir()).map(|e| (e.mode, Some(e.id)));
        if let (Some(link), Some((mode, bytes))) = (link, &disk)
          && link != was
          && committed == Some(link)
        {
          edited.push((path.clone(), Some(Entry { mode: *mode, id: store.put(Kind::Blob, bytes, on_disk.map(|e| e.id))? })));
          continue;
        }
        // A file of the writer's that a sync cut short carried into the head, as the arrival
        // still means to leave it, and removed since: the writer's removal, as one made before
        // the first cut would be (seventy-seventh round: taken for the file still standing, it
        // kept the ref's file from being written above it, and the next push took that off the ref).
        if disk.is_none() && !dir && on_disk.is_some() && target == was {
          edited.push((path.clone(), None));
          continue;
        }
        let stands = match link {
          Some(link) => link != was && link != target,
          None => dir && target.1.is_some() && !at(store, head_root, path)?.is_some_and(|e| e.is_dir()),
        };
        // A link made where the ref removes the file, as where it makes the file's directory a
        // file or a link, is the writer's change as an edit there is: worked out again with it,
        // it stands in its directory and is named as removed on the ref (seventy-fourth round:
        // said to stand, the ref's file was written over its directory all the same, "Is a
        // directory", and every sync after it stopped there).
        if stands
          && target.1.is_none()
          && let Some((mode, bytes)) = &disk
        {
          edited.push((path.clone(), Some(Entry { mode: *mode, id: store.put(Kind::Blob, bytes, on_disk.map(|e| e.id))? })));
          continue;
        }
        if stands && target != was && !done.stood_over.contains(&name(path)) {
          done.stood_over.push(name(path));
        }
        continue;
      }
      let disk_id = disk.as_ref().map(|(mode, bytes)| (*mode, crate::store::object_id(Kind::Blob, bytes)));
      let is = |(mode, id): (u32, Option<Id>)| match (id, disk_id) {
        (None, None) => true,
        (Some(id), Some((disk_mode, disk_id))) => mode == disk_mode && id == disk_id,
        _ => false,
      };
      if !is(was) && !is(target) {
        let entry = match &disk {
          Some((mode, bytes)) => Some(Entry { mode: *mode, id: store.put(Kind::Blob, bytes, on_disk.map(|e| e.id))? }),
          None => None,
        };
        edited.push((path.clone(), entry));
      }
    }
    // And a file the arrival does not touch, written since the kill: the writer's too, from before
    // the sync that finishes this one. Recorded on what the workspace had, so that undoing the
    // sync keeps it, as undoing one not cut short keeps what was there before it (thirty-second
    // round: left out, `before-sync` removed it, and the state it was kept as was refused).
    // Not one at, above or below a path the arrival touches: that one stands on its own, as the
    // writer's on top of what arrives (a file made a directory, its files with it).
    // Recorded so, they are in the index as the head has them, with their time in doubt: the next
    // look reads them, and a file taken back after this sync is a change again (seventy-fourth
    // round: left out of the index, a file made while the sync was cut short and removed after it
    // was finished stayed in the head, unseen by every look, and the next commit published it).
    // As is one the head has as the disk does and the index does not, from a run killed between
    // the head and the index.
    let mut indexed: Vec<Change> = Vec::new();
    let from_arrival = edited.len();
    for (path, now, _) in workspace::status(ws, Look::Everywhere)?.0 {
      if !in_view(&ws.prefixes, &path, false)
        || wrote.keys().any(|other| paths_conflict(other, &path))
        || paths.iter().any(|(other, _)| paths_conflict(other, &path))
        || edited.iter().any(|(other, _)| paths_conflict(other, &path))
      {
        continue;
      }
      let had = at(store, head_root, &path)?.filter(|e| !e.is_dir());
      let entry = match now {
        Some((mode, bytes)) => {
          let id = crate::store::object_id(Kind::Blob, &bytes);
          if had.is_some_and(|e| e.mode == mode && e.id == id) {
            indexed.push((path, had));
            continue;
          }
          Some(Entry { mode, id: store.put(Kind::Blob, &bytes, had.map(|e| e.id))? })
        }
        None if had.is_none() => {
          indexed.push((path, None));
          continue;
        }
        None => None,
      };
      edited.push((path, entry));
    }
    indexed.extend(edited[from_arrival..].iter().cloned());
    if !edited.is_empty() {
      let id = workspace::carry(store, head, edited, author)?;
      store.durable()?;
      // A state of the writer's files, named as a snapshot is, before anything stands on it: a run
      // killed after it, and the next, finding nothing new against the head, left the edit in no
      // state `nv log` names (seventy-seventh round).
      ws.log("snapshot", &id)?;
      ws.sync_log()?;
      // What `before-sync` goes back to is what the workspace had with them, where it is this
      // arrival's: first, so that a kill before the head is saved leaves it the one with them, and
      // the next run, finding them again, records the same files.
      workspace::Standing::moved_head(ws, head, id)?;
      ws.head = Some(id);
      ws.save()?;
      crate::limits::die_at("carried-head");
      index_as_head(ws, &indexed)?;
      return arrive_from(store, ws, url, Tip { id: tip, seq }, author, Resuming::AfterAKill, staging);
    }
    index_as_head(ws, &indexed)?;
  }
  // A file the arrival writes over or removes that nv may not read was left out of the look, and
  // what it holds is in no state: refused before the first file is written, as a restore refuses
  // it (fifty-seventh round: the ref's version was written over an edit nobody could get back).
  if !resuming {
    let mut unreadable = Vec::new();
    for (path, new) in &paths {
      if !in_view(&ws.prefixes, path, false) || workspace::link_on_the_way(&ws.root, path).is_some() {
        continue;
      }
      let new = merged_published.get(path).map_or(*new, |merged| Some(*merged));
      let on_disk = at(store, head_root, path)?.filter(|e| !e.is_dir());
      if new == on_disk && !outcome.contains_key(path) {
        continue;
      }
      let full = ws.root.join(workspace::to_path(path));
      if std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_file())
        && std::fs::File::open(&full).is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
      {
        unreadable.push(name(path));
      }
    }
    if !unreadable.is_empty() {
      return Err(format!(
        "these may not be read, so what they hold is not recorded, and the ref has something else at them: {}\nNothing was written; what was on disk and could be recorded, is. Let nv read them (or move them away) and sync again.",
        unreadable.join(", ")
      ));
    }
  }
  // What arrived and what was on disk, recorded, on the disk before anything names it: the note of
  // where `before-sync` goes back to, and the note of the arrival, before the first file is written
  // (`formal/crash`).
  store.durable()?;
  if !resuming {
    standing.keep(ws)?;
    let _ = std::fs::remove_file(arrived_files(ws));
    let _ = std::fs::remove_file(said_files(ws));
  }
  // An `nv.toml` written by the arrival is another writer's, and runs nothing here until this
  // one has read it (round 18): held before it is written.
  let config = crate::checks::FILE.as_bytes();
  if in_view(&ws.prefixes, config, false)
    && let Some((_, new)) = paths.iter().find(|(path, _)| path == config)
  {
    let new = merged_published.get(config).map_or(*new, |merged| Some(*merged));
    if outcome.contains_key(config) || new != at(store, head_root, config)? {
      crate::checks::hold_arriving(&ws.root, url)?;
    }
  }
  let boot = crate::boot_id().map_or(String::new(), |boot| format!(" {boot}"));
  note_said(ws, &done)?;
  crate::write_durable(&arriving(ws), format!("{} {seq}{boot}\n", hex(&tip)))?;
  crate::limits::die_at("arrive-noted");
  crate::limits::pause_at("arrive-writing");
  let mut index = ws.load_index();
  let mut placed = workspace::Placed::default();
  let mut pending: Vec<Change> = Vec::new();
  let mut removing = true;
  let mut watching: Option<Held> = None;
  // What reached a file the arrival wrote over, after it was looked at: kept as a state on what
  // the workspace was before, and said.
  let keep_late = |store: &mut Store,
                   ws: &Workspace,
                   author: &str,
                   path: &[u8],
                   file: &std::fs::File,
                   mark: Option<workspace::Moment>,
                   done: &mut Synced|
   -> Result<()> {
    if let Some((mode, bytes)) = workspace::written_late(&ws.root, path, file, mark)
      // With no moment that says what it held (one taken within the file's tick), it is read: what
      // the workspace knew it as is nothing that reached it late.
      && (mark.is_some() || at(store, head_root, path)?.filter(|e| !e.is_dir()) != Some(Entry { mode, id: crate::store::object_id(Kind::Blob, &bytes) }))
    {
      let on = done.written_late_kept.or(before);
      done.written_late_kept = Some(workspace::keep_late(store, ws, author, on, path, mode, &bytes)?);
      let said = String::from_utf8_lossy(path).into_owned();
      if !done.written_late.contains(&said) {
        done.written_late.push(said);
      }
    }
    Ok(())
  };
  // What a write or removal set aside from a path (sixtieth round: a file renamed over the path,
  // or made where there was none, after it was looked at, was taken away and in no state): kept
  // where it is not what was recorded there, as what reached a file late is.
  let set_aside = |store: &mut Store,
                   ws: &Workspace,
                   author: &str,
                   displaced: Vec<(std::path::PathBuf, std::path::PathBuf)>,
                   held: Option<(&std::fs::File, Option<workspace::Moment>)>,
                   path: &[u8],
                   looked: Option<Option<Entry>>,
                   done: &mut Synced|
   -> Result<()> {
    for (at_path, aside) in displaced {
      let rel = at_path.strip_prefix(&ws.root).unwrap_or(&at_path).as_os_str().as_encoded_bytes().to_vec();
      // What the look found at the path: the commit's, or what the file was read as.
      let seen = match looked {
        Some(looked) if rel == path => looked,
        _ => at(store, head_root, &rel)?.filter(|e| !e.is_dir()),
      };
      let open = if rel == path { held } else { None };
      if let Some(found) = workspace::set_aside_kept(store, &aside, seen, open)? {
        let on = done.written_late_kept.or(before);
        done.written_late_kept = Some(workspace::keep_found(store, ws, author, on, &rel, found)?);
        let said = String::from_utf8_lossy(&rel).into_owned();
        if !done.written_late.contains(&said) {
          done.written_late.push(said);
        }
      }
    }
    Ok(())
  };
  let _aside = workspace::SetAside::hold();
  // The files an earlier try put back as the ref has them where the writer had removed them.
  let removal_put_back: std::collections::HashSet<String> = if resuming {
    noted_said(ws).into_iter().filter(|(kind, _)| SAID_KINDS[*kind] == "put-back").map(|(_, said)| said).collect()
  } else {
    Default::default()
  };
  // The paths it brings, for the index once it is done, where it finishes one cut short.
  let brought: Vec<Vec<u8>> = if resuming { paths.iter().map(|(path, _)| path.clone()).collect() } else { Vec::new() };
  // Git's index as the sync begins: changed while it writes, a file Git stopped tracking since is
  // Git's (eighty-seventh round).
  let gits_index_was = if crate::colocated::shared(&ws.root) { crate::colocated::gits_index_stamp(&ws.root) } else { None };
  let arriving_paths: std::collections::HashSet<Vec<u8>> = paths.iter().map(|(path, _)| path.clone()).collect();
  workspace::made_way_begin();
  for (path, new) in workspace::removals_first(paths) {
    if !in_view(&ws.prefixes, &path, false) {
      continue;
    }
    // The merged commit's, where the two commits were merged in this file.
    let new = merged_published.get(&path).map_or(new, |merged| Some(*merged));
    if removing && new.is_some() {
      removing = false;
      crate::limits::die_at("arrive-removed");
    }
    // A directory where the workspace stood is no file that was there: what a directory made a
    // file finds on disk, the directory's files removed before a kill, is what was (round 20: it
    // was taken for the writer's removal of the file arriving, and published as one).
    let on_disk = at(store, head_root, &path)?.filter(|e| !e.is_dir());
    // The file as it stands, held open while it is merged and written over: what a writer puts in
    // it after it was last looked at is in it still once it is written over, and is kept from it
    // (fifty-ninth round: a line appended every millisecond was lost now and then).
    if let Some((at_path, file, mark)) = watching.take() {
      keep_late(store, ws, author, &at_path, &file, mark, &mut done)?;
    }
    if !resuming && let Some(file) = workspace::held_open(&ws.root, &path) {
      let mark = workspace::settled_moment(&file);
      watching = Some((path.clone(), file, mark));
    }
    // A link made where one of the path's directories stood, since the files were looked at (or
    // since a kill): the writer's, and nothing is written beyond it or removed to make way for
    // what arrives. Left as it is, a change not committed on top of the ref's, and said
    // (fifty-seventh round: the link was taken away, and was in no state).
    // A link the workspace had, pointed elsewhere since a kill, is as much the writer's (seventy-
    // third round, C: taken for the link the arrival removes, it was put aside, the ref's directory
    // written in its place, and the next push removed that directory from the ref).
    if let Some(link) = workspace::link_on_the_way(&ws.root, &path) {
      let rel = link.strip_prefix(&ws.root).unwrap_or(&link).as_os_str().as_encoded_bytes().to_vec();
      let had = at(store, head_root, &rel)?.filter(|e| e.mode == crate::manifest::MODE_LINK);
      let as_had = had.is_some_and(|had| {
        workspace::content_at(&ws.root, &rel)
          .is_ok_and(|disk| disk.is_some_and(|(mode, bytes)| mode == had.mode && crate::store::object_id(Kind::Blob, &bytes) == had.id))
      });
      if !as_had {
        outcome.remove(&path);
        index.remove(&path);
        if new.is_some() {
          pending.push((path.clone(), None));
          let said = name(&rel);
          let list = if resuming { &mut done.stood_over } else { &mut done.saved_while_writing };
          if !list.contains(&said) {
            list.push(said);
            note_said(ws, &done)?;
          }
        }
        continue;
      }
    }
    // Finishing an arrival a kill cut short: a file that is now neither what the workspace had nor
    // what the arrival brings was written after the kill, on top of either. It is the writer's,
    // and is merged with what arrives, never written over. So is one a writer saved while this
    // sync merged or wrote, found by what the file system says of it against what the look saw
    // (fifty-seventh round: written over, the edit was in no state).
    let saved_since = !resuming && changed_since_looked(ws, &index, &path);
    // Finishing one cut short, what is at the path as this run looks at it: what it swaps out is
    // kept where it is not that (sixty-third round: a save renamed in while a sync cut short was
    // finished was written over, and was in no state).
    let mut resumed_look: Option<Option<Entry>> = None;
    if trusting_disk || saved_since {
      let target = match outcome.get(&path) {
        Some(Outcome::Both(text, mode)) => Some((*mode, Some(crate::store::object_id(Kind::Blob, text)))),
        Some(Outcome::Pending(wanted)) => Some((wanted.map_or(0, |e| e.mode), wanted.map(|e| e.id))),
        None => Some((new.map_or(0, |e| e.mode), new.map(|e| e.id))),
      };
      // Left with both versions and put back as committed: settled to the writer's side only where
      // the writer's commits clash with the ref's there. Where they merge cleanly, the clash was
      // an edit not committed on top of them, and the put-back takes the edit back (eighty-second
      // round: the writer's committed line and the ref's merged with no clash, and the push took
      // the ref's line off, taken for the writer settling to its own side).
      let settled_from = match outcome.get(&path) {
        Some(Outcome::Both(..)) => commits_clash(store, ws, &path, merge_base, base_root, tip_root)?.then_some(merge_base),
        _ => None,
      };
      let disk = workspace::stored_at(ws, &path);
      if resuming && let Ok(disk) = &disk {
        resumed_look = Some(disk.as_ref().map(|(mode, bytes)| Entry { mode: *mode, id: crate::store::object_id(Kind::Blob, bytes) }));
      }
      // What cannot be read may be the writer's, edited since: not written over, and said.
      if disk == Err(workspace::Unknown::Unreadable) {
        return Err(if resuming {
          format!(
            "{} cannot be read, and may have been written since a sync was cut short: nothing more is written until it can be",
            name(&path)
          )
        } else {
          format!(
            "{} was changed while the sync wrote, and cannot be read: nothing more is written until it can be, and then `nv sync` finishes this one",
            name(&path)
          )
        });
      }
      // Put back exactly as the workspace had it before the sync, where the sync wrote a merge with
      // no clash in it: the sync's write taken back, and it is written again, as a sync begun now
      // would (eighty-first round: a clean merge put back as committed before the head moved was
      // kept as the writer's change, and the next commit took the other writer's line off the ref,
      // while the same put-back after the head moved let the merge in).
      // Not a removal of the writer's that the try cut short put back as the ref has it: the head
      // has the file still, and putting it back as it was takes the removal back.
      let as_before = wrote.contains_key(&path)
        && !matches!(outcome.get(&path), Some(Outcome::Both(..)))
        && !wrote_markers.contains_key(&path)
        && !removal_put_back.contains(&name(&path))
        && on_disk.is_some_and(|had| !had.is_dir())
        && disk.as_ref().is_ok_and(|disk| {
          disk.as_ref().map(|(mode, bytes)| Entry { mode: *mode, id: crate::store::object_id(Kind::Blob, bytes) }) == on_disk
        })
        && wrote.get(&path).copied().flatten().map(|(mode, id)| Entry { mode, id }) != on_disk;
      // Written by the arrival before the kill: as it was written, it is done; written since, it is
      // the writer's, on top of what arrived. Never worked out or merged again.
      if wrote.contains_key(&path)
        && !as_before
        && let Ok(disk) = &disk
      {
        // Taken in and back again by Git's own commands since, as the sync wrote it and as it
        // was: put as the ref has it, and said.
        let disk_entry = disk.as_ref().map(|(mode, bytes)| Entry { mode: *mode, id: crate::store::object_id(Kind::Blob, bytes) });
        if untouched.contains_key(&path) && disk_entry != new && new.is_none_or(|e| !e.is_dir()) {
          outcome.remove(&path);
          match new {
            Some(new) => {
              let placed = workspace::place(store, &ws.root, &path, new)?;
              index.insert(path.clone(), crate::index::Indexed { size: 0, mtime: 0, ctime: 0, ..placed });
            }
            None => {
              let file = ws.root.join(workspace::to_path(&path));
              std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))?;
              index.remove(&path);
            }
          }
          let said = name(&path);
          done.put_back.retain(|other| *other != said);
          done.stood_over.retain(|other| *other != said);
          done.undone_by_git.push(said);
          continue;
        }
        // Merged now with both versions where the arrival wrote no markers: the file is not
        // what the arrival left for a person, and both versions are written now, as a sync
        // begun now writes them (seventy-ninth round: the writer had committed a whole file of
        // its own over what the arrival wrote cleanly, and the finish took that for the
        // arrival's markers, settled; the ref's version was written over it).
        let late_clash = matches!(outcome.get(&path), Some(Outcome::Both(..))) && !wrote_markers.contains_key(&path);
        if !late_clash {
          match outcome.remove(&path) {
            // Left for a person, as it was or edited since: still to be settled, and with the
            // markers it was written with. Put back as committed, it is the edit taken back.
            Some(Outcome::Both(..))
              if let Some(placed) = edit_taken_back(store, ws, &path, Some(on_disk), base_root, settled_from, new)? =>
            {
              index.insert(path.clone(), crate::index::Indexed { size: 0, mtime: 0, ctime: 0, ..placed });
              done.edit_taken_back.push(name(&path));
            }
            Some(Outcome::Both(..)) => {
              match new {
                Some(new) => index.insert(path.clone(), crate::index::Indexed { entry: new, size: 0, mtime: 0, ctime: 0 }),
                None => index.remove(&path),
              }
              if let Some(length) = wrote_markers.get(&path) {
                given.insert(path.clone(), *length);
              }
              done.conflicts.push(name(&path));
            }
            // A file it wrote over a change of the writer's (merged with it, or put back where the
            // writer had removed it), written since as the workspace had committed it: the change
            // taken back, as with a file left with both versions.
            // The writer's removal, put back by the try cut short, is in what it noted to say: the
            // head had the file still.
            _ if let Some(placed) = edit_taken_back(
              store,
              ws,
              &path,
              Some(if removal_put_back.contains(&name(&path)) { None } else { on_disk }),
              base_root,
              None,
              new,
            )? =>
            {
              index.insert(path.clone(), crate::index::Indexed { size: 0, mtime: 0, ctime: 0, ..placed });
              let said = name(&path);
              done.put_back.retain(|other| *other != said);
              done.edit_taken_back.push(said);
            }
            _ => {
              let ours = match disk {
                Some((mode, bytes)) => Some(Entry { mode: *mode, id: store.put(Kind::Blob, bytes, on_disk.map(|e| e.id))? }),
                None => None,
              };
              // The index has what the arrival wrote, as it would had it not been cut short; the
              // time is in doubt, so the file is read once more (eighth pass: left at what the file
              // was before, a file the arrival wrote was a change nobody made).
              match wrote.get(&path).copied().flatten() {
                Some((mode, id)) => {
                  index.insert(path.clone(), crate::index::Indexed { entry: Entry { mode, id }, size: 0, mtime: 0, ctime: 0 })
                }
                None => index.remove(&path),
              }
              if ours != new {
                pending.push((path.clone(), ours));
              }
            }
          }
          continue;
        }
      }
      if let (Ok(disk), Some(target)) = (disk, target) {
        let disk_id = disk.as_ref().map(|(mode, bytes)| (*mode, crate::store::object_id(Kind::Blob, bytes)));
        let is = |entry: Option<(u32, Option<Id>)>| match (entry, disk_id) {
          (Some((_, None)), None) => true,
          (Some((mode, Some(id))), Some((disk_mode, disk_id))) => mode == disk_mode && id == disk_id,
          _ => false,
        };
        let was = Some((on_disk.map_or(0, |e| e.mode), on_disk.map(|e| e.id)));
        if !is(was) && !is(Some(target)) {
          let wanted = match outcome.remove(&path) {
            Some(Outcome::Pending(wanted)) => wanted,
            // Saved by a writer before this sync came to leave both versions in it: the save is
            // the writer's, left as it is, a change not committed on top of the ref's, and said.
            // It holds no markers and was merged with nothing (sixty-third round: it was said to
            // be the sync's merge, and settling it as one published the save over the ref's line).
            Some(Outcome::Both(..)) if saved_since => {
              let ours = match &disk {
                Some((mode, bytes)) => Some(Entry { mode: *mode, id: store.put(Kind::Blob, bytes, on_disk.map(|e| e.id))? }),
                None => None,
              };
              if ours != new {
                pending.push((path.clone(), ours));
              }
              done.saved_while_writing.push(name(&path));
              note_said(ws, &done)?;
              continue;
            }
            Some(Outcome::Both(..))
              if let Some(placed) = edit_taken_back(store, ws, &path, Some(on_disk), base_root, settled_from, new)? =>
            {
              index.insert(path.clone(), crate::index::Indexed { size: 0, mtime: 0, ctime: 0, ..placed });
              done.edit_taken_back.push(name(&path));
              continue;
            }
            Some(Outcome::Both(..)) => {
              // A file left for a person, then edited: the edit stands, and it is still to be settled.
              match new {
                Some(new) => index.insert(path.clone(), crate::index::Indexed { entry: new, size: 0, mtime: 0, ctime: 0 }),
                None => index.remove(&path),
              }
              if let Some(length) = wrote_markers.get(&path) {
                given.insert(path.clone(), *length);
              }
              done.conflicts.push(name(&path));
              continue;
            }
            None => new,
          };
          let ours = match &disk {
            Some((mode, bytes)) => Some(Entry { mode: *mode, id: store.put(Kind::Blob, bytes, on_disk.map(|e| e.id))? }),
            None => None,
          };
          // Text is merged; a link is not, and its target is never written through.
          let length = length_now(&path);
          let merged = match (ours, wanted) {
            (Some(ours), Some(theirs)) if ours.mode != crate::manifest::MODE_LINK && theirs.mode != crate::manifest::MODE_LINK => {
              three_way(store, &path, on_disk, ours, theirs)?
            }
            _ => None,
          };
          // Saved since the look and merged now with what arrives: kept as it was saved, in a state
          // on what the workspace was before, and said (ninety-seventh round: a file made in a
          // sync's window was merged into both versions, as saved it was in no state, and
          // `before-sync` removed it).
          if saved_since
            && let (Some((mode, bytes)), Some((text, _, _))) = (&disk, &merged)
            && text != bytes
          {
            let on = done.written_late_kept.or(before);
            done.written_late_kept = Some(workspace::keep_late(store, ws, author, on, &path, *mode, bytes)?);
            let said = name(&path);
            if !done.written_late.contains(&said) {
              done.written_late.push(said);
            }
          }
          // The look at this file done, and nothing written over it yet.
          crate::workspace::placing(&ws.root, "arrive-placing")?;
          // Written over by an exchange, what comes out looked at against what was read: a file
          // saved since by a rename is kept (sixty-first round: the save was in no state).
          let held = watching
            .as_ref()
            .filter(|(at, file, mark)| *at == path && workspace::moment_of(file) == *mark)
            .and_then(|(_, file, mark)| Some((file.try_clone().ok()?, *mark)));
          let open = held.as_ref().map(|(file, mark)| (file, *mark));
          match merged {
            Some((text, true, mode)) => {
              let entry = Entry { mode, id: store.put(Kind::Blob, &text, ours.map(|e| e.id))? };
              if Some(entry) != ours {
                let (result, displaced) = workspace::swapping(|| workspace::place(store, &ws.root, &path, entry));
                placed.add(path.clone(), result?);
                note_arrived(ws, &path, Some((entry.mode, entry.id)))?;
                set_aside(store, ws, author, displaced, open, &path, Some(ours), &mut done)?;
              } else if let Some(ours) = ours {
                // Nothing written: the file is as it was read, unless something wrote it since
                // (sixty-eighth round: a `git reset --hard` in this window, and `nv status` went
                // on reading what the look had found). Its times are not vouched for: the next
                // look reads it.
                index.insert(path.clone(), crate::index::Indexed { entry: ours, size: 0, mtime: 0, ctime: 0 });
              }
              if Some(entry) != new {
                pending.push((path.clone(), Some(entry)));
              }
            }
            // Both changed the same lines: both versions, as a sync leaves them, for a person.
            Some((text, false, _)) => {
              let file = ws.root.join(workspace::to_path(&path));
              if resuming && std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.file_type().is_symlink()) {
                std::fs::remove_file(&file).map_err(|e| e.to_string())?;
              }
              let written = crate::store::object_id(Kind::Blob, &text);
              let (mode, bits) = match std::fs::symlink_metadata(&file) {
                Ok(meta) if meta.is_file() => {
                  use std::os::unix::fs::PermissionsExt;
                  let runs = meta.permissions().mode() & crate::manifest::OWNER_RUNS != 0;
                  (if runs { 0o100755 } else { 0o100644 }, meta.permissions().mode() & 0o7777)
                }
                _ => (0o100644, 0o644),
              };
              let (result, displaced) = workspace::swapping(|| workspace::write_text(&ws.root, &file, &text, Some(bits)));
              result?;
              set_aside(store, ws, author, displaced, open, &path, Some(ours), &mut done)?;
              note_arrived_as(ws, &path, Some((mode, written)), Some(length))?;
              given.insert(path.clone(), length);
              match new {
                Some(new) => index.insert(path.clone(), crate::index::Indexed { entry: new, size: 0, mtime: 0, ctime: 0 }),
                None => index.remove(&path),
              }
              done.conflicts.push(name(&path));
            }
            // Removed here since the kill, and changed by the ref: the ref's version is put back,
            // and named. Not cut short, the same removal is refused as a clash; taken for the
            // writer's word, the next commit took another writer's change off the ref, and nothing
            // said so (thirty-sixth round). Removing it again is the writer's, knowing what it holds.
            // Only where nothing stands at the path: a directory or a link put there is the writer's.
            // A link the ref made or pointed elsewhere is put back as a file is (seventy-third round,
            // A: taken for the writer's removal, the next push took the other writer's link off the ref).
            None
              if ours.is_none()
                && wanted.is_some_and(|w| Some(w) != on_disk)
                && std::fs::symlink_metadata(ws.root.join(workspace::to_path(&path)))
                  .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
            {
              let entry = wanted.expect("some");
              done.put_back.push(name(&path));
              note_said(ws, &done)?;
              placed.add(path.clone(), workspace::place(store, &ws.root, &path, entry)?);
              note_arrived(ws, &path, Some((entry.mode, entry.id)))?;
              if Some(entry) != new {
                pending.push((path.clone(), Some(entry)));
              }
            }
            // Removed on one side and written on the other, or not text: the file as the writer
            // left it, a change of the workspace's own on top of what arrives.
            None => {
              if ours != new {
                pending.push((path.clone(), ours));
                if saved_since {
                  done.saved_while_writing.push(name(&path));
                  note_said(ws, &done)?;
                }
              }
            }
          }
          continue;
        }
      }
    }
    // The look at this file done, and nothing written over it yet.
    crate::workspace::placing(&ws.root, "arrive-placing")?;
    // Staged anew with Git while the sync wrote, of a path the ref changed, and not committed:
    // before the sync it would have been refused; now it is too late, and it is done as when it
    // is too late to refuse. The ref's version is written; what was staged is kept as a state
    // before Git's index takes the ref's version, and said, as Git is brought along, whenever in
    // the window it was staged (eighty-eighth round: a move or a new version staged in the window
    // was dropped from Git's index unsaid, and a move left the ref's version in Git's index with
    // no file, for the next commit to take off the ref; eighty-ninth: staged at a path the sync
    // had written, or at one taken down another road here, the same).
    let staged_in_window = !resuming
      && gits_index_was.is_some()
      && crate::colocated::gits_index_stamp(&ws.root) != gits_index_was
      && crate::colocated::staged_apart_in_git(&ws.root, &path)?;
    match outcome.remove(&path) {
      // Both versions between markers, on disk and not recorded: theirs is what the workspace is on.
      Some(Outcome::Both(text, mode)) => {
        let file = ws.root.join(workspace::to_path(&path));
        if let Some(parent) = file.parent() {
          std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        // A link standing there makes way: the text is never written through it. (A rename
        // takes its place; swapped, it is looked at with the rest of what comes out.)
        if resuming && std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.file_type().is_symlink()) {
          std::fs::remove_file(&file).map_err(|e| e.to_string())?;
        }
        let written = crate::store::object_id(Kind::Blob, &text);
        // The text is for a person to settle; the mode is settled already, and is on the file.
        let bits = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
        {
          // Swapped in: what was saved at the path after the look comes out, and is kept
          // (sixty-first round: the markers were written over an editor's save).
          let held = watching
            .as_ref()
            .filter(|(at, file, mark)| *at == path && workspace::moment_of(file) == *mark)
            .and_then(|(_, file, mark)| Some((file.try_clone().ok()?, *mark)));
          let open = held.as_ref().map(|(file, mark)| (file, *mark));
          let (result, displaced) = workspace::swapping(|| workspace::write_text(&ws.root, &file, &text, Some(bits)));
          result?;
          set_aside(store, ws, author, displaced, open, &path, resumed_look, &mut done)?;
        }
        // With the length its markers were merged with, where it was merged here: a file taken
        // as an earlier arrival wrote it has that arrival's.
        let length = given.get(&path).copied().unwrap_or_else(|| length_now(&path));
        note_arrived_as(ws, &path, Some((if bits == 0o755 { 0o100755 } else { 0o100644 }, written)), Some(length))?;
        match new {
          Some(new) => index.insert(path.clone(), crate::index::Indexed { entry: new, size: 0, mtime: 0, ctime: 0 }),
          None => index.remove(&path),
        }
        done.conflicts.push(name(&path));
        continue;
      }
      Some(Outcome::Pending(wanted)) => {
        // The file as this workspace has it (merged with theirs, if theirs changed it): a
        // difference from the new commit, as it was from the old. A directory set whole and not
        // committed (a link) is on disk as the workspace has it, its files and all: nothing is
        // written (twenty-sixth round: it was written as one file, its own files were in the way,
        // and the sync, refused, was cut short for good).
        let held_whole = wanted.is_some_and(|e| e.is_dir()) && wanted == at(store, head_root, &path)?;
        if wanted != on_disk && !held_whole {
          let held = watching
            .as_ref()
            .filter(|(at, file, mark)| *at == path && workspace::moment_of(file) == *mark)
            .map(|(_, file, mark)| (file, *mark));
          let held = held.map(|(file, mark)| (file.try_clone().ok(), mark));
          match wanted {
            Some(entry) => {
              let (result, displaced) = workspace::swapping(|| workspace::place(store, &ws.root, &path, entry));
              placed.add(path.clone(), result?);
              if !entry.is_dir() {
                note_arrived(ws, &path, Some((entry.mode, entry.id)))?;
              }
              let open = held.as_ref().and_then(|(file, mark)| file.as_ref().map(|file| (file, *mark)));
              set_aside(store, ws, author, displaced, open, &path, resumed_look, &mut done)?;
            }
            None => {
              let (_, aside) = workspace::unplace_setting_aside(&ws.root, &path);
              let displaced = aside.map(|aside| (ws.root.join(workspace::to_path(&path)), aside)).into_iter().collect();
              index.remove(&path);
              note_arrived(ws, &path, None)?;
              let open = held.as_ref().and_then(|(file, mark)| file.as_ref().map(|file| (file, *mark)));
              set_aside(store, ws, author, displaced, open, &path, resumed_look, &mut done)?;
            }
          }
        }
        if wanted != new {
          pending.push((path.clone(), wanted));
        }
        continue;
      }
      None => {}
    }
    if new == on_disk {
      continue;
    }
    // Git stopped tracking it while the sync wrote (`git rm`, `git rm --cached`): whether Git left
    // it on disk or took it away, it is Git's, and the sync does not write it. What is there now
    // is the workspace's, on top of what arrives (eighty-seventh round: written, a file Git
    // removed came back; put back as Git's commit has it, one Git left was removed).
    if gits_index_was.is_some()
      && !staged_in_window
      && on_disk.is_some_and(|e| !e.is_dir())
      && crate::colocated::gits_index_stamp(&ws.root) != gits_index_was
      && crate::colocated::staged_entries_in_git(store, &ws.root, std::slice::from_ref(&path))?
        .pop()
        .is_some_and(|(_, entry)| entry.is_none())
    {
      let ours = match workspace::stored_at(ws, &path) {
        Ok(Some((mode, bytes))) => Some(Entry { mode, id: store.put(Kind::Blob, &bytes, on_disk.map(|e| e.id))? }),
        Ok(None) => None,
        Err(_) => {
          return Err(format!(
            "{} was changed while the sync wrote, and cannot be read: nothing more is written until it can be, and then `nv sync` finishes this one",
            name(&path)
          ));
        }
      };
      match new {
        Some(new) if !new.is_dir() => index.insert(path.clone(), crate::index::Indexed { entry: new, size: 0, mtime: 0, ctime: 0 }),
        _ => index.remove(&path),
      }
      if ours != new {
        pending.push((path.clone(), ours));
      }
      continue;
    }
    let held =
      watching.as_ref().filter(|(at, file, mark)| *at == path && workspace::moment_of(file) == *mark).map(|(_, file, mark)| (file, *mark));
    let held = held.map(|(file, mark)| (file.try_clone().ok(), mark));
    match new {
      Some(entry) => {
        if entry.mode != MODE_GITLINK && !store.contains(&entry.id) {
          return Err(format!("the server did not hand over the content of {}", name(&path)));
        }
        let (result, displaced) = workspace::swapping(|| workspace::place(store, &ws.root, &path, entry));
        placed.add(path.clone(), result?);
        if !entry.is_dir() {
          note_arrived(ws, &path, Some((entry.mode, entry.id)))?;
        }
        done.written += 1;
        let open = held.as_ref().and_then(|(file, mark)| file.as_ref().map(|file| (file, *mark)));
        set_aside(store, ws, author, displaced, open, &path, resumed_look, &mut done)?;
      }
      None => {
        let (_, aside) = workspace::unplace_setting_aside(&ws.root, &path);
        let displaced = aside.map(|aside| (ws.root.join(workspace::to_path(&path)), aside)).into_iter().collect();
        index.remove(&path);
        note_arrived(ws, &path, None)?;
        done.removed += 1;
        let open = held.as_ref().and_then(|(file, mark)| file.as_ref().map(|file| (file, *mark)));
        set_aside(store, ws, author, displaced, open, &path, resumed_look, &mut done)?;
      }
    }
  }
  if let Some((at_path, file, mark)) = watching.take() {
    keep_late(store, ws, author, &at_path, &file, mark, &mut done)?;
  }
  // Each directory made where a link stood is given all the workspace had under it that does not
  // arrive (`workspace::fill_made_way`).
  let filling = workspace::fill_made_way(store, &ws.root, &index, &|path| arriving_paths.contains(path))?;
  for (path, indexed) in filling.placed {
    placed.add(path, indexed);
  }
  set_aside(store, ws, author, filling.displaced, None, &[], None, &mut done)?;
  workspace::unfilled(ws, &filling.unwritten)?;
  // Changes whose paths were not walked above (outside the view there are none of the workspace's).
  for (path, outcome) in outcome {
    if let Outcome::Pending(wanted) = outcome {
      pending.push((path, wanted));
    }
  }
  pending.sort_by(|a, b| a.0.cmp(&b.0));
  // This workspace's own work, now on top of the tip: what it had published
  // but not pushed stays one published commit, with the message it had, and
  // what it had only recorded stays recorded on top of that.
  // They are put on the tip one by one, each with its message, where that can be done: each
  // file of each merged with what is there as a sync merges, and the last coming to the same
  // files as the one commit would. A clash is the last commit's that changed the file; its
  // settling goes into that commit. Where any of this is not so, they are one commit.
  let mut settles_into: Option<Id> = None;
  let mut origins: Vec<(Id, Id)> = Vec::new();
  // Commits of this workspace's own whose changes are all held out until the settling are put on
  // the tip with nothing in them, not dropped with their messages: the settling completes them.
  // Commits of this workspace's own that together change nothing, and are not the ref's own made
  // again: each is made again on the tip, as Git's rebase makes a commit and its revert, and one
  // that changed nothing to begin with (thirty-seventh round: they were dropped as having undone
  // each other, and `git pull --rebase` keeps them).
  let undoing = published.is_empty() && done.cancelled > 0;
  let holds = !published.is_empty() || (had_some && !unsettled.is_empty()) || undoing;
  let base = match (holds, ws.base) {
    (true, Some(was)) => {
      // Commits of this workspace's whose change the tip has already: not made again, and said.
      let mut on_the_tip = 0;
      let replayed: Option<Replayed> = if still_mine > 1 || undoing {
        (|| -> Result<Option<Replayed>> {
          let mut own = Vec::new();
          let mut at_id = Some(was);
          for _ in 0..still_mine {
            let Some(id) = at_id else { return Ok(None) };
            own.push(id);
            at_id = Commit::parents_of(store, &id)?.first().copied();
          }
          own.reverse();
          let commits: Vec<Commit> = own.iter().map(|id| Commit::load(store, id)).collect::<Result<_>>()?;
          let clashed: Vec<Vec<u8>> = done.conflicts.iter().map(|p| p.as_bytes().to_vec()).collect();
          // A directory set whole (a link) is made again as it was set, where the tip has what
          // was below it then or the same directory; one the ref changed too, or with a file left
          // with both versions in it, is not merged here, and they are one commit (forty-third
          // round: a link and an edit after it were always one, and a fork that held them could
          // not take its parent's pushed commits for its own).
          if commits
            .iter()
            .any(|c| c.changes.iter().any(|(dir, e)| e.is_some_and(|e| e.is_dir()) && clashed.iter().any(|p| paths_conflict(p, dir))))
          {
            return Ok(None);
          }
          // The last of them that changed a file left with both versions: every commit is made
          // without its changes to those files, and their settling goes into that one, which
          // comes to them as they were meant; one before it leaves them as the tip has them.
          let owner = commits.iter().rposition(|c| c.changes.iter().any(|(p, _)| clashed.contains(p)));
          if owner.is_none() && !clashed.is_empty() {
            return Ok(None);
          }
          let mut prev = tip;
          let mut made = Vec::new();
          let mut owned = None;
          // Which commit each was made from: a settling gives the earlier ones their versions.
          let mut origins = Vec::new();
          for (i, c) in commits.iter().enumerate() {
            let (parent_root, running_root) = (root(store, c.parents.first().copied())?, root(store, Some(prev))?);
            let mut changes = Vec::new();
            let mut left_out = false;
            for (from, entry) in &c.changes {
              // A change of a file the ref moved is made where the file went.
              let path = carried.get(from).unwrap_or(from);
              if clashed.contains(path) {
                left_out = true;
                continue;
              }
              let (was_there, now) = (at(store, parent_root, from)?, at(store, running_root, path)?);
              // Where these commits together leave a path as the ref has it, a change one of them
              // made there that does not merge on the way is not made at all (mizchi/newvcs#93: an
              // edit of a file the ref removed, then its removal here, folded every commit into
              // one whose message named the edit).
              let given_up = !published.iter().any(|(mine, _)| paths_conflict(mine, path));
              let new = if now == was_there {
                *entry
              } else if now == *entry {
                continue;
              } else if [now, *entry, was_there].iter().any(|e| e.is_some_and(|e| e.is_dir())) {
                return Ok(None);
              } else {
                match (now, *entry) {
                  (Some(theirs), Some(ours)) => match three_way(store, path, was_there, ours, theirs)? {
                    Some((text, true, mode)) => Some(Entry { mode, id: store.put(Kind::Blob, &text, Some(ours.id))? }),
                    _ if given_up => continue,
                    _ => return Ok(None),
                  },
                  _ if given_up => continue,
                  _ => return Ok(None),
                }
              };
              if new != now {
                changes.push((path.clone(), new));
              }
            }
            // Its change is on the tip already: it is not made again. But one that changed files
            // left with both versions, and nothing else, is on the tip with nothing in it, until the
            // settling gives it its version of them (`commit_state`).
            // One that changed nothing to begin with is made again as it is, as Git's rebase keeps it.
            if changes.is_empty() && !left_out && !c.changes.is_empty() {
              on_the_tip += 1;
              continue;
            }
            // A rename taken apart is in every commit's order again.
            let changes = crate::manifest::in_order(changes);
            let id = Commit { parents: vec![prev], rest: c.rest.clone(), changes }.store(store)?;
            root_of(store, &id)?;
            if owner == Some(i) {
              owned = Some(id);
            }
            made.push(id);
            origins.push((id, own[i]));
            prev = id;
          }
          // The same files as the one commit, or not at all.
          let one = Commit {
            parents: vec![tip],
            rest: b"author nv <nv> 0 +0000
committer nv <nv> 0 +0000

compared
"
            .to_vec(),
            changes: published.clone(),
          }
          .store(store)?;
          if root(store, Some(prev))? != root(store, Some(one))? || made.is_empty() {
            return Ok(None);
          }
          Ok(Some((made, owned, origins)))
        })()?
      } else {
        None
      };
      match replayed {
        // Nothing of them could be made again one by one: as before, they are dropped, and said.
        None if undoing => tip,
        Some((made, owned, made_from)) => {
          origins = made_from;
          ws.log_commits(store, &made)?;
          done.folded = 0;
          done.cancelled = 0;
          // Dropped among the others, as one dropped alone is (twenty-second round: it went
          // without a word, message and all).
          done.superseded += on_the_tip;
          settles_into = owned;
          *made.last().expect("not empty")
        }
        None => {
          let has: Vec<Vec<u8>> = published.iter().map(|(path, _)| path.clone()).chain(unsettled.iter().cloned()).collect();
          let (rest, named) = folded_rest(store, was, still_mine, common, &has, &carried)?;
          // Those it does not name are dropped, and said to be, as those whose change the tip has.
          if still_mine > 1 {
            done.superseded += still_mine - named;
            done.folded = named;
          }
          let changes = crate::manifest::in_order(published.clone());
          let id = Commit { parents: vec![tip], rest, changes }.store(store)?;
          root_of(store, &id)?;
          // A commit of this workspace's own, like the one it stands for: logged once it is stored.
          ws.log_commits(store, &[id])?;
          id
        }
      }
    }
    _ => tip,
  };
  let head = if pending.is_empty() { base } else { workspace::carry(store, base, pending, author)? };
  store.flush()?;
  // What the workspace is to know of this arrival is written before the workspace stands on it:
  // killed in between, the arrival is finished again and writes them again; killed after, they
  // are there. Written after, a kill between left a file with both versions that nothing knew of.
  if done.merged > 0 || !done.conflicts.is_empty() {
    done.before = before;
  }
  note_said(ws, &done)?;
  crate::limits::die_at("arrive-written");
  done.conflicts.sort();
  // A file left with both versions is a write of the sync's own that nobody reported: noted, for
  // a look that trusts reported writes to read it (forty-sixth round: a mark given `--recorded`
  // took it for the commit's, and going back to the mark wrote the ref's version over it).
  ws.note(&done.conflicts.iter().map(|path| path.as_bytes().to_vec()).collect::<Vec<_>>())?;
  // What each was merged from, where this arrival merged it, before the list names it.
  let mut kept: Vec<(Vec<u8>, Id)> = Vec::new();
  for (path, (base, ours, theirs, written)) in sides.borrow().iter() {
    if let Some(markers) = given.get(path).copied().filter(|_| done.conflicts.contains(&name(path))) {
      let conflict = crate::conflict::Conflict { markers, written: *written, base: *base, ours: Some(*ours), theirs: Some(*theirs) };
      kept.push((path.clone(), conflict.store(store)?));
    }
  }
  if !kept.is_empty() {
    store.flush()?;
    workspace::note_conflicts(ws, &kept)?;
  }
  workspace::set_unsettled(ws, &done.conflicts, &given)?;
  if !done.conflicts.is_empty() {
    // What the files were settled against is named by Git's ids: what Git does not have of
    // those commits' files is brought in first (a store that synced has only what it wrote).
    let _ = fetch_history(store, ws, Some(tip));
    workspace::note_settling(store, ws, tip, common, &done.conflicts)?;
  }
  // The commit of this workspace's own that the sync put on the tip without those files, if it
  // has one: their settling goes into it (`commit_state`).
  // Only the files its own change met the ref's in: a file with both versions over an edit not
  // committed is the files', and settled, it is a change on top, not part of the commit (the
  // oracle of formal/stop: the sync stopped at the commit, and the edit would have gone into it).
  let held_names: std::collections::HashSet<String> = unsettled.iter().map(|path| name(path)).collect();
  let held: Vec<String> = done.conflicts.iter().filter(|p| held_names.contains(*p)).cloned().collect();
  let own = Some(base) != Some(tip) && !held.is_empty();
  workspace::set_incomplete(ws, own.then_some(settles_into.unwrap_or(base)), &held)?;
  workspace::set_made_from(ws, if own { &origins } else { &[] })?;
  // A commit of this workspace's own put on commits of others that change files it changes: its
  // message was written on another base, and what it says of what was there may not hold.
  if Some(base) != standing.base {
    let mut over: Vec<String> = Vec::new();
    let mut moved: Vec<Id> = Vec::new();
    if Some(base) != Some(tip) {
      let mine = Commit::load(store, &base)?;
      // Its paths, and those of the commits of its own put on the tip below it, and those the sync
      // left out of them, which are theirs as well.
      let mut own_changes: Vec<Vec<u8>> = Vec::new();
      // And each of them by itself, newest first: the note is of those whose files theirs change.
      let mut own_commits: Vec<(Id, Vec<Vec<u8>>)> = Vec::new();
      let mut at_own = Some(base);
      while let Some(id) = at_own.filter(|id| *id != tip) {
        let c = Commit::load(store, &id)?;
        own_changes.extend(c.changes.iter().map(|(p, _)| p.clone()));
        own_commits.push((id, c.changes.iter().map(|(p, _)| p.clone()).collect()));
        at_own = c.parents.first().copied();
      }
      let paths: std::collections::HashSet<&[u8]> =
        own_changes.iter().map(|p| p.as_slice()).chain(done.conflicts.iter().map(|p| p.as_bytes())).collect();
      // This workspace's own commits that were already on the ref, under the ids it gave them, are
      // not others' (twenty-seventh round: a push not heard back from had landed, and its commit
      // was named among those the next one was put on).
      let mut own_rests: Vec<Vec<u8>> = vec![mine.rest.clone()];
      let (mut at_mine, mut walked_mine) = (standing.base, 0);
      while let Some(id) = at_mine.filter(|id| Some(*id) != common && walked_mine < 10_000) {
        let c = Commit::load(store, &id)?;
        own_rests.push(c.rest.clone());
        at_mine = c.parents.first().copied();
        walked_mine += 1;
      }
      let mut their_paths: std::collections::HashSet<Vec<u8>> = std::collections::HashSet::new();
      let mut at = Some(tip);
      let mut walked = 0;
      while let Some(id) = at.filter(|id| Some(*id) != common) {
        let theirs = Commit::load(store, &id)?;
        if !own_rests.contains(&theirs.rest) && theirs.changes.iter().any(|(p, _)| paths.contains(p.as_slice())) {
          their_paths.extend(theirs.changes.iter().map(|(p, _)| p.clone()));
          let said = String::from_utf8_lossy(&theirs.rest).into_owned();
          over.push(said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or_default().to_string());
        }
        at = theirs.parents.first().copied();
        walked += 1;
        if walked > 100_000 {
          break;
        }
      }
      over.reverse();
      // The note is under each commit of its own whose files theirs change (fifty-sixth round: it
      // was under the last, which changed none of them); where none does, as when what met is
      // only what the sync held out, under the last.
      moved = own_commits.iter().filter(|(_, paths)| paths.iter().any(|p| their_paths.contains(p))).map(|(id, _)| *id).rev().collect();
      if moved.is_empty() && !over.is_empty() {
        moved.push(base);
      }
    }
    workspace::set_moved(ws, if over.is_empty() { &[] } else { &moved }, &over)?;
    done.moved_under = over;
  }
  // What it wrote, on the disk before the workspace says it stands where the arrival went: the
  // note that would have it written again goes once it does.
  let written = arrived(ws);
  crate::sync_written(&ws.root, written.keys().map(Vec::as_slice))?;
  workspace::Standing::arrived_at(ws, base);
  crate::limits::die_at("arrive-standing");
  let based = ws.base;
  (ws.pushed, ws.seq, ws.base, ws.head) = (Some(tip), seq, Some(base), Some(head));
  // Finishing one cut short, each path it brings is in the index as the workspace now has it,
  // with its time in doubt, where it wrote nothing there: what an earlier try left in the index
  // (the ref's version it wrote, a file the writer made and the head no longer has) is not taken
  // for the file (seventy-fifth round: a file made again with the bytes the index had was unseen
  // and never committed, and an edit taken back to the bytes the index had was published).
  if resuming {
    let now = root_of(store, &head)?;
    for path in &brought {
      if !in_view(&ws.prefixes, path, false) {
        continue;
      }
      match at(store, now, path)?.filter(|e| !e.is_dir()) {
        Some(entry) => index.insert(path.clone(), crate::index::Indexed { entry, size: 0, mtime: 0, ctime: 0 }),
        None => index.remove(path),
      }
    }
  }
  placed.into_index(&mut index);
  // The commits that came, then where the workspace stands and its log, on the disk before the
  // note goes: on a file system that keeps renames in no order, the note's removal could reach
  // the disk and the workspace's file not, and the workspace stand where it was before the sync,
  // its files the arrival's: a change of its own that would undo the others' work
  // (`formal/crash`, the weak file system).
  store.durable()?;
  ws.published.store(true, std::sync::atomic::Ordering::Relaxed);
  ws.adopt(&mut index)?;
  ws.sync_log()?;
  workspace::take_branch_along(store, ws, based)?;
  crate::limits::die_at("arrive-head");
  if let Some(said) = crate::checks::arrived(&ws.root) {
    eprintln!("{said}");
  }
  let _ = arrival_done(ws);
  done.own_landed = strict_landed.map_or(0, |(_, _, count)| count);
  // Commits of its own whose changes a commit of the ref's had already: dropped, and said so.
  done.superseded += own_landed.map_or(0, |(_, _, count)| count) - done.own_landed;
  // A push that was not heard back from, found on the ref: the workspace knows now.
  if let Some((sent, last)) = workspace::unheard_push(ws)
    && let Some((own, _, count)) = strict_landed
    && (count >= sent || own == last)
  {
    // What this arrival kept for `before-sync` is from after the push: going back to it keeps the
    // push known as one that may have landed (a review of mizchi/newvcs#46: forgetting it took
    // away the undo the arrival offered). Asked first: another writer's push of the same commit
    // object is not this one landed (ninety-seventh round).
    if own_sending_landed(ws, &last)? {
      workspace::Standing::found_push_landed(ws)?;
    }
    let _ = std::fs::remove_file(workspace::unheard(ws));
  }
  Ok(done)
}

/// A push not heard back from that an arrival found on the ref landed, though the arrival goes no
/// further: noted as one that landed and has not been caught up with, which is what it is
/// (twenty-fifth round: left "not heard back from", the setting aside the refusal names was refused
/// for it). Whatever the arrival is refused for: a name the ref has under another spelling as much
/// as a file that does not merge (a review of the pull request: the first left the note, and the
/// way on it named refused). The commit noted is this workspace's own, as it is on its line of
/// commits, not the one sent: a merge flattened was sent as another commit, which `pending` and
/// `restore pushed` would not find. The note first, then the other goes: killed between, both say
/// no less.
fn landed_though_refused(ws: &Workspace, resuming: bool, own_landed: Option<(Id, Id, usize)>) -> Result<()> {
  if !resuming
    && let Some((sent, last)) = workspace::unheard_push(ws)
    && let Some((own, on_ref, count)) = own_landed
    && (count >= sent || own == last || on_ref == last)
  {
    if !own_sending_landed(ws, &last)? {
      let _ = std::fs::remove_file(workspace::unheard(ws));
      return Ok(());
    }
    workspace::note_landed_apart(ws, &own).map_err(|why| {
      format!("the push landed: its commits are on the ref. That it landed could not be noted ({why}); the next push or sync asks the ref and takes them in")
    })?;
    let _ = std::fs::remove_file(workspace::unheard(ws));
  }
  Ok(())
}

#[cfg(test)]
mod tests {
  use super::proxy_for;

  /// History sent ahead of a push goes in pushes the server takes (`PUSH_COMMITS_MAX`,
  /// `PUSH_PATHS_MAX` in `server/src/index.ts`), by commits and by paths; what the workspace made
  /// itself goes whole, and the server says if it is too much.
  #[test]
  fn history_goes_in_pushes_the_server_takes() {
    let commit = |paths: usize| crate::commit::Commit {
      parents: vec![],
      rest: vec![],
      changes: (0..paths).map(|i| (format!("f{i}").into_bytes(), None)).collect(),
    };
    let small: Vec<_> = (0..5000).map(|_| commit(1)).collect();
    assert_eq!(super::within_a_push(small.iter(), 0), 4096);
    assert_eq!(super::within_a_push(small.iter(), 4500), 4500);
    let wide: Vec<_> = (0..4).map(|_| commit(40_000)).collect();
    assert_eq!(super::within_a_push(wide.iter(), 0), 2);
    assert_eq!(super::within_a_push(wide.iter(), 3), 3);
    assert_eq!(super::within_a_push([commit(100_001)].iter(), 0), 0);
    // And by their bytes: a commit says up to a megabyte, and a body is 32 MiB at most (a review of
    // the thirty-second round's pull request: forty such were one push, refused for its size).
    let long = crate::commit::Commit { parents: vec![[7; 32]], rest: vec![b'x'; 1_000_000], ..commit(2) };
    assert_eq!(long.encoded_len(), long.encode().len());
    let long: Vec<_> = (0..40).map(|_| long.clone()).collect();
    assert_eq!(super::within_a_push(long.iter(), 0), 16);
    assert_eq!(super::within_a_push(long.iter(), 20), 20);
    // And by the parts of their paths, the file's name and each directory on the way (fifty-sixth
    // round: a push of deep paths cost the server its depth over again).
    let deep = |paths: usize| crate::commit::Commit {
      changes: (0..paths).map(|i| (format!("{}f{i}", "d/".repeat(99)).into_bytes(), None)).collect(),
      ..commit(0)
    };
    let deep: Vec<_> = (0..4).map(|_| deep(4_000)).collect();
    assert_eq!(super::within_a_push(deep.iter(), 0), 2);
    assert_eq!(super::within_a_push(deep.iter(), 3), 3);
  }

  /// The server reads what a client compressed with the client's own decoder, at the same
  /// version (`server/unpacker`): a decoder written apart took frames this client refused, and a
  /// ref was dead for every client after one of them (round 20).
  #[test]
  fn the_server_reads_frames_with_the_decoder_the_client_links() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let version = |lock: &str| {
      let text = std::fs::read_to_string(root.join(lock)).unwrap();
      let at = text.find("name = \"zstd-sys\"").unwrap_or_else(|| panic!("{lock} names no zstd-sys"));
      text[at..].lines().nth(1).unwrap().to_string()
    };
    assert_eq!(version("Cargo.lock"), version("server/unpacker/Cargo.lock"));
  }

  #[test]
  fn a_request_goes_through_the_proxy_the_environment_names_for_it() {
    let env = |pairs: &'static [(&'static str, &'static str)]| {
      move |name: &str| pairs.iter().find(|(known, _)| *known == name).map(|(_, value)| value.to_string())
    };
    let both = env(&[("HTTPS_PROXY", "http://p:1"), ("http_proxy", "http://q:2"), ("NO_PROXY", "internal.example, .corp ,10.0.0.1")]);
    assert_eq!(proxy_for("https://nv.example.com/a/b", &both).as_deref(), Some("http://p:1"));
    assert_eq!(proxy_for("http://nv.example.com/a/b", &both).as_deref(), Some("http://q:2"));
    // This machine is never reached through a proxy, nor a host the environment spares.
    for url in [
      "http://localhost:8799/a/b",
      "http://127.0.0.1/a",
      "http://[::1]:8799/a/b",
      "https://internal.example/a",
      "https://x.internal.example:8443/a",
      "https://nv.corp/a",
      "http://10.0.0.1/a",
    ] {
      assert_eq!(proxy_for(url, &both), None, "{url}");
    }
    // A name that only ends like a spared one is not it.
    assert_eq!(proxy_for("https://notinternal.example/a", &both).as_deref(), Some("http://p:1"));
    assert_eq!(proxy_for("https://nv.example.com/a", &env(&[("ALL_PROXY", "http://all:3")])).as_deref(), Some("http://all:3"));
    assert_eq!(proxy_for("https://nv.example.com/a", &env(&[("HTTPS_PROXY", "http://p:1"), ("no_proxy", "*")])), None);
    assert_eq!(proxy_for("https://nv.example.com/a", &env(&[("HTTP_PROXY", "http://q:2")])), None);
    assert_eq!(proxy_for("https://nv.example.com/a", &env(&[("HTTPS_PROXY", " ")])), None);
  }

  /// A key taken back is taken back, though the server could not yet confirm that Artifacts
  /// revoked its tokens for Git's readers (`docs/artifacts.md`): a 200 that says how many, beside
  /// the 204 of a key whose tokens are all gone.
  #[test]
  fn a_key_taken_back_says_its_unconfirmed_tokens() {
    assert_eq!(super::taken_back(204, b""), Ok(0));
    assert_eq!(super::taken_back(200, br#"{"revoked":"r","tokens":{"unconfirmed":2}}"#), Ok(2));
    assert!(super::taken_back(404, br#"{"error":"no key has that label"}"#).is_err());
    assert!(super::taken_back(403, b"no").is_err());
    assert_eq!(super::unconfirmed(br#"{"label":"r","tokens":{"unconfirmed":1}}"#), 1);
    assert_eq!(super::unconfirmed(br#"{"label":"r"}"#), 0);
  }
}
