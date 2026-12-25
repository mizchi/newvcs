//! Another workspace's checkpoint, taken in early (`nv take`): the last state every condition
//! passed on there, merged with what is here, and this workspace's own conditions run on the two
//! together before a file here changes.
//!
//! The two are tried in a fork beside this workspace, build output and untracked files included,
//! so that a condition finds there what it would find here, and the writer's files are nobody
//! else's while it runs. What comes in is a change of this workspace, recorded and not committed:
//! the other's states are its own, and no commit of its is made one of this workspace's.
//!
//! The two need no store in common, only a commit: each is read from its own store, and what
//! this one lacks is copied into it.

use crate::checks::{self, Config, Run};
use crate::commit::{Commit, root_of};
use crate::manifest::{Change, Entry, MODE_GITLINK, diff, expand, in_view, lookup};
use crate::store::{Kind, Store};
use crate::workspace::{self, Look, META, Workspace};
use crate::{Id, Result, hex, unhex};
use std::collections::HashSet;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// How a taking ended.
pub enum Taken {
  /// The other's checkpoint holds nothing this workspace does not have.
  Already(Id),
  /// The conditions here did not pass on the two together, or the files here changed while they ran.
  Not { state: Id, run: Run, logs: PathBuf, moved: bool },
  /// They passed. `before`: the state here without it, where it was taken in and not only tried.
  Passed { state: Id, run: Run, paths: usize, before: Option<Id>, held: Option<String> },
}

/// The other workspace: where it is, and the state to take.
struct Other {
  root: PathBuf,
  ws: Workspace,
  store: Store,
  state: Id,
}

impl Other {
  fn at(dir: &Path, here: &Path) -> Result<Other> {
    let top = workspace::top_of(dir).ok_or_else(|| format!("{} is not in a workspace", dir.display()))?;
    let root = std::fs::canonicalize(&top).map_err(|e| format!("{}: {e}", top.display()))?;
    if root == here {
      return Err(format!("{} is this workspace itself: another's checkpoint is what is taken", dir.display()));
    }
    let ws = Workspace::open(&root)?;
    let state = checks::last_passed(&root).ok_or_else(|| {
      format!(
        "{} has no checkpoint: no state of it has passed every condition it declares (`nv checkpoint {}` runs them)",
        root.display(),
        root.display()
      )
    })?;
    Other::with(root, ws, state)
  }

  fn with(root: PathBuf, ws: Workspace, state: Id) -> Result<Other> {
    let mut store = Store::open(&ws.store)?;
    if store.kind_of(&state)? != Some(Kind::Commit) {
      return Err(format!("the checkpoint of {}, {}, is not in its store", root.display(), &hex(&state)[..12]));
    }
    Ok(Other { root, ws, store, state })
  }
}

/// Take the last checkpoint of the workspace at `other` into the one at `root`, or only try it.
pub fn take(root: &Path, other: &Path, only_try: bool, author: &str) -> Result<Taken> {
  let root = &std::fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
  let mut other = Other::at(other, root)?;
  let state = other.state;
  clear_dead(root);
  // What the two come to is worked out before anything is copied or run: most often nothing is
  // new there, or their changes meet, and either is said at once.
  let (files, changes, config) = {
    let _held = workspace::lock(root)?;
    let (mut ws, mut store) = opened(root)?;
    // One cut short while it wrote the files here is what the other's checkpoint was already.
    if workspace::finish_taking(&mut store, &mut ws)? {
      eprintln!("nv: finished the change that was cut short while it was writing files here");
    }
    settle_pending(&ws, &mut store)?;
    standing_still(&mut store, &ws)?;
    let none = || format!("{} declares no conditions here ([checks.<name>]): there is nothing to try the two together with", checks::FILE);
    checks::load(root)?.filter(|c| !c.checks.is_empty()).ok_or_else(none)?;
    workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere)?;
    let here = ws.head.ok_or("there is nothing recorded here to take it into")?;
    // The conditions are those of the files the two are tried on, whatever is written since.
    let config = Some(checks::declared_by(root, &mut store, &here)?).filter(|c| !c.checks.is_empty()).ok_or_else(none)?;
    let changes = together(&ws, &mut store, &here, &mut other)?;
    store.flush()?;
    if changes.is_empty() {
      note_taken(&ws, &other, &here)?;
      return Ok(Taken::Already(state));
    }
    (root_of(&mut store, &here)?, changes, config)
  };
  let logs = checks::logs_of_takes(root).join(std::process::id().to_string());
  let Some(run) = tried(root, files, &changes, &config, &logs, author)? else {
    return Err("the files here changed while the copy to try the two in was made. Nothing was run or taken in: take it again".to_string());
  };
  if !run.passed() {
    return Ok(Taken::Not { state, run, logs, moved: false });
  }
  if only_try {
    return Ok(Taken::Passed { state, run, paths: changes.len(), before: None, held: None });
  }
  crate::limits::die_at("take-tried");
  let _held = workspace::lock(root)?;
  let (mut ws, mut store) = opened(root)?;
  workspace::interrupted(&ws)?;
  standing_still(&mut store, &ws)?;
  workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere)?;
  // What passed is these files and no others: written here since, they are another state.
  let before = ws.head.ok_or("there is nothing recorded here to take it into")?;
  if root_of(&mut store, &before)? != files {
    return Ok(Taken::Not { state, run, logs, moved: true });
  }
  let paths = changes.len();
  // Conditions of another writer's do not run here unread, wherever they come from.
  let configured = changes.iter().any(|(path, entry)| path == checks::FILE.as_bytes() && entry.is_some());
  if configured {
    checks::hold_arriving(root, &other.root.display().to_string())?;
  }
  // What is taken in is said before the files say it: killed in between, the next taking finds out
  // which of the two it came to.
  let comes_to = crate::manifest::apply(&mut store, files, &changes)?;
  let line = [Some(state), Some(before), comes_to].map(|id| hex(&id.unwrap_or_default())).join(" ");
  crate::write_whole(&pending_file(&ws), format!("{line} {}\n", said_as(&other.root)))?;
  crate::limits::die_at("take-pending");
  let taken = match workspace::take_changes(&mut store, &mut ws, changes, author, "take") {
    Ok(taken) => taken,
    Err(why) => {
      // Refused before it wrote anything, the file here is still this writer's own.
      if configured && !workspace::taking(&ws).exists() {
        checks::let_go_of_arriving(root);
      }
      if !workspace::taking(&ws).exists() {
        let _ = std::fs::remove_file(pending_file(&ws));
      }
      return Err(why);
    }
  };
  crate::limits::die_at("take-written");
  note_taken(&ws, &other, &taken)?;
  std::fs::remove_file(pending_file(&ws)).map_err(|e| format!("cannot remove {}: {e}", pending_file(&ws).display()))?;
  let held = if configured { checks::arrived(root) } else { None };
  Ok(Taken::Passed { state, run, paths, before: Some(before), held })
}

/// What is being taken in, from before the first file is written until it is noted as in: `<their
/// state> <the state here before> <the tree the two come to> <their directory, as hex>`.
fn pending_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("take-pending")
}

/// Note a taking that was killed before it was noted, where it got as far as the files: a state
/// recorded since then is what the two come to. Where none is, it did not, and nothing is noted.
fn settle_pending(ws: &Workspace, store: &mut Store) -> Result<()> {
  let Ok(text) = std::fs::read_to_string(pending_file(ws)) else { return Ok(()) };
  let id = |text: &str| unhex(text).and_then(|bytes| Id::try_from(bytes).ok());
  let fields: Vec<&str> = text.split_whitespace().collect();
  if let [state, before, comes_to, whose] = fields[..]
    && let (Some(state), Some(comes_to), Some(root)) = (id(state), id(comes_to), unhex(whose))
  {
    let log = ws.operations();
    let since = log.iter().rposition(|(_, _, id)| id == before).map_or(&log[..0], |at| &log[at + 1..]);
    let mut into = None;
    for recorded in since.iter().filter_map(|(_, _, recorded)| id(recorded)) {
      if store.kind_of(&recorded)? == Some(Kind::Commit) && root_of(store, &recorded)?.unwrap_or_default() == comes_to {
        into = Some(recorded);
        break;
      }
    }
    let root = PathBuf::from(std::ffi::OsString::from_vec(root));
    // The other may be gone by now: what came from it is then met by the commit both have.
    if let Some(into) = into
      && let Ok(other) = Workspace::open(&root).and_then(|ws| Other::with(root, ws, state))
    {
      note_taken(ws, &other, &into)?;
    }
  }
  std::fs::remove_file(pending_file(ws)).map_err(|e| format!("cannot remove {}: {e}", pending_file(ws).display()))
}

/// The workspace, with Git's moves taken in.
fn opened(root: &Path) -> Result<(Workspace, Store)> {
  let mut ws = Workspace::open(root)?;
  let mut store = Store::open(&ws.store)?;
  workspace::unfold(&mut store, &mut ws)?;
  if let Some(done) = crate::colocated::follow(&mut store, &mut ws)? {
    eprintln!("nv: {done}");
  }
  Ok((ws, store))
}

/// Refused in the middle of something else: a merge, a sync's files not settled, a move cut short.
fn standing_still(store: &mut Store, ws: &Workspace) -> Result<()> {
  crate::colocated::refuse_standing(ws, "`nv take`")?;
  crate::remote::refuse_in_stopped_merge(ws, "`nv take`")?;
  crate::colocated::refuse_revert_pending(store, ws)?;
  let unsettled = workspace::unsettled(ws);
  if !unsettled.is_empty() {
    return Err(format!(
      "left with both versions by a sync, and not settled yet: {}. Settle them, or go back with `nv restore <dir> before-sync`, first. Nothing was touched",
      unsettled.join(", ")
    ));
  }
  Ok(())
}

/// The first commit or state that both lines have, followed back along first parents from each,
/// a step of one and a step of the other: what it costs is how far apart the two are.
fn meet(ours: &mut Store, a: Id, theirs: &mut Store, b: Id) -> Result<Option<Id>> {
  let (mut a, mut b) = (Some(a), Some(b));
  let (mut seen_a, mut seen_b) = (HashSet::new(), HashSet::new());
  while a.is_some() || b.is_some() {
    if let Some(id) = a {
      seen_a.insert(id);
      if seen_b.contains(&id) {
        return Ok(Some(id));
      }
      a = Commit::parents_of(ours, &id)?.first().copied();
    }
    if let Some(id) = b {
      seen_b.insert(id);
      if seen_a.contains(&id) {
        return Ok(Some(id));
      }
      b = Commit::parents_of(theirs, &id)?.first().copied();
    }
  }
  Ok(None)
}

/// Whether `id` is on the line that ends at `tip`, no further back than `until`.
fn on_the_way(store: &mut Store, tip: Id, until: Id, id: Id) -> Result<bool> {
  let mut at = Some(tip);
  while let Some(now) = at {
    if now == id {
      return Ok(true);
    }
    if now == until {
      return Ok(false);
    }
    at = Commit::parents_of(store, &now)?.first().copied();
  }
  Ok(false)
}

/// What taking the other's checkpoint changes here, on top of the state `here`: each file as it is
/// there where only it was changed there, and merged where both were. Refused, naming the files,
/// where the two cannot be put together; what is merged is in the store, and nothing else is touched.
fn together(ws: &Workspace, store: &mut Store, here: &Id, other: &mut Other) -> Result<Vec<Change>> {
  let name = |path: &[u8]| String::from_utf8_lossy(path).into_owned();
  let met = meet(store, *here, &mut other.store, other.state)?.ok_or_else(|| {
    format!("{} has no commit in common with this workspace: there is nothing to merge the two from", other.root.display())
  })?;
  if met == other.state {
    return Ok(Vec::new());
  }
  // What the ref had there and not here is the ref's to give, as commits: taken in as a change,
  // it would be work of this workspace's that somebody else has published.
  if let Some(pushed) = other.ws.pushed {
    let mut again = Store::open(&other.ws.store)?;
    if let Some(on_ref) = meet(&mut other.store, other.state, &mut again, pushed)?
      && on_ref != met
      && on_the_way(&mut other.store, other.state, met, on_ref)?
    {
      return Err(format!(
        "the checkpoint of {} stands on commits of the ref that this workspace does not have: `nv sync {}` first, then take it. Nothing was touched",
        other.root.display(),
        ws.root.display()
      ));
    }
  }
  // What either took in of the other's before is common to both, and later than the commit both
  // have: what each changed since is what there is to merge.
  let their_state = other.state;
  let between = Between::found(ws, store, here, other, &their_state, met)?;
  let our_root = root_of(store, here)?;
  let their_root = root_of(&mut other.store, &their_state)?;
  let at = |store: &mut Store, root: Option<Id>, path: &[u8]| root.map_or(Ok(None), |root| lookup(store, root, path));
  let mut paths: Vec<Vec<u8>> = Vec::new();
  between.paths(store, other, &mut paths)?;
  let theirs = diff(&mut other.store, between.there, their_root)?;
  paths.extend(expand(&mut other.store, between.there, &theirs)?.into_iter().map(|(path, _)| path));
  paths.sort();
  paths.dedup();

  let mut changes: Vec<Change> = Vec::new();
  let (mut clash, mut outside) = (Vec::new(), Vec::new());
  for path in paths {
    let their = at(&mut other.store, their_root, &path)?.filter(|e| !e.is_dir());
    // A directory is what its files are, and those are asked about each by its own path.
    let ours = at(store, our_root, &path)?.filter(|e| !e.is_dir());
    if ours == their {
      continue;
    }
    if !in_view(&ws.prefixes, &path, false) {
      outside.push(name(&path));
      continue;
    }
    let was = between.at(ws, store, other, &path)?;
    if their == was.entry {
      continue;
    }
    if ours == was.entry {
      changes.push((path, their));
      continue;
    }
    let merged = match (ours, their) {
      (Some(ours), Some(their)) => merged(ws, store, other, &path, &was, ours, their)?,
      _ => None,
    };
    match merged {
      Some(both) => {
        if both.entry != ours
          && let Some(entry) = both.entry
        {
          if let Some(bytes) = both.bytes {
            store.put(Kind::Blob, &bytes, ours.map(|e| e.id))?;
          }
          changes.push((path, Some(entry)));
        }
      }
      None => clash.push(name(&path)),
    }
  }
  // A file where the other side has a directory, and a name this file system, or somebody's,
  // takes for another one here.
  for (path, _) in changes.iter().filter(|(_, entry)| entry.is_some()) {
    let above = path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(cut, _)| &path[..cut]);
    let mut beside = false;
    for dir in above {
      let stands = at(store, our_root, dir)?.is_some_and(|e| !e.is_dir());
      beside |= stands && !changes.iter().any(|(p, e)| p == dir && e.is_none());
    }
    if at(store, our_root, path)?.is_some_and(|e| e.is_dir()) {
      beside |= !crate::remote::all_removed(store, our_root, path, &changes)?;
    }
    if let Some(spelled) = crate::remote::spelled_otherwise(store, our_root, path)? {
      beside |= !crate::remote::all_removed(store, our_root, &spelled, &changes)?;
    }
    if beside {
      clash.push(name(path));
    }
  }
  if !clash.is_empty() {
    return Err(format!(
      "changed here and in {}, and not to be merged: {}. Nothing was run or touched. Taken in early is what goes together with what is here; this will meet at the ref, where `nv sync` leaves both versions to settle",
      other.root.display(),
      clash.join(", ")
    ));
  }
  if !outside.is_empty() {
    return Err(format!(
      "outside the directories this workspace has, and so not to be tried here: {}. Nothing was run or touched",
      outside.join(", ")
    ));
  }
  let closed = workspace::closed_on_the_way(ws, changes.iter().map(|(path, _)| path.as_slice()));
  if !closed.is_empty() {
    return Err(format!(
      "these directories may not be written in, and something in them would change: {}. Nothing was run or touched: let them be written in (`chmod u+w`) and take it again",
      closed.join(", ")
    ));
  }
  for entry in changes.iter().filter_map(|(_, entry)| *entry).filter(|e| e.mode != MODE_GITLINK) {
    if !store.contains(&entry.id) {
      let bytes = content(&mut other.store, &entry)?;
      if store.put(Kind::Blob, &bytes, None)? != entry.id {
        return Err(format!("{} is not what the store of {} says it is", hex(&entry.id), other.root.display()));
      }
    }
  }
  Ok(changes)
}

fn regular(entry: &Entry) -> bool {
  entry.mode == 0o100644 || entry.mode == 0o100755
}

/// One version of a file: what a tree has at its path, and its bytes where no store has them.
#[derive(Clone, Default)]
struct Version {
  entry: Option<Entry>,
  bytes: Option<Vec<u8>>,
}

fn content(store: &mut Store, entry: &Entry) -> Result<std::sync::Arc<Vec<u8>>> {
  store.get(&entry.id)?.ok_or_else(|| format!("the content {} is missing", hex(&entry.id)))
}

/// The content of a file that this workspace's store has, or the other's.
fn content_of_either(store: &mut Store, other: &mut Other, entry: &Entry) -> Result<std::sync::Arc<Vec<u8>>> {
  if store.contains(&entry.id) { content(store, entry) } else { content(&mut other.store, entry) }
}

/// One file both changed, by the rules a sync merges by: `None` where their lines meet, or one of
/// the two has none to merge.
fn merged(
  ws: &Workspace,
  store: &mut Store,
  other: &mut Other,
  path: &[u8],
  was: &Version,
  ours: Entry,
  theirs: Entry,
) -> Result<Option<Version>> {
  if !regular(&ours) || !regular(&theirs) {
    return Ok(None);
  }
  let base = was.entry.filter(regular);
  let mode = match base {
    Some(base) if base.mode == ours.mode => theirs.mode,
    _ => ours.mode,
  };
  let as_it_is = |id: Id| Ok(Some(Version { entry: Some(Entry { mode, id }), bytes: None }));
  if ours.id == theirs.id || base.is_some_and(|base| base.id == theirs.id) {
    return as_it_is(ours.id);
  }
  if base.is_some_and(|base| base.id == ours.id) {
    return as_it_is(theirs.id);
  }
  let base = match (&was.bytes, &base) {
    (Some(bytes), Some(_)) => std::sync::Arc::new(bytes.clone()),
    (None, Some(base)) => content_of_either(store, other, base)?,
    (_, None) => Default::default(),
  };
  let (o, t) = (content_of_either(store, other, &ours)?, content_of_either(store, other, &theirs)?);
  let how = crate::drivers::merge_of(&ws.root, path);
  let driven = matches!(how, crate::union::Merge::Driver(ref d) if crate::drivers::command(&ws.root, d).is_some());
  if ((o.contains(&0) || t.contains(&0)) && !driven) || how == crate::union::Merge::Binary {
    return Ok(None);
  }
  let text = if path == crate::links::FILE.as_bytes()
    && let Some(text) = crate::links::merged(&base, &o, &t)
  {
    text
  } else {
    match crate::drivers::merge_file_marked(&ws.root, path, &base, &o, &t)? {
      (text, true) => text,
      (_, false) => return Ok(None),
    }
  };
  Ok(Some(Version { entry: Some(Entry { mode, id: crate::store::object_id(Kind::Blob, &text) }), bytes: Some(text) }))
}

/// That a state of another workspace was taken in, and is in the state `into` here.
struct Note {
  state: Id,
  into: Id,
  /// The other workspace's directory, as hex.
  whose: String,
}

fn said_as(root: &Path) -> String {
  hex(root.as_os_str().as_bytes())
}

/// The states taken in of other workspaces, oldest first, a line each: `<their state> <the state
/// here it is in> <their directory, as hex>`. Several of one workspace, because what it has of
/// this one may be a checkpoint from before the last taking.
fn taken_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("taken")
}

fn notes(ws: &Workspace) -> Vec<Note> {
  let id = |text: &str| unhex(text).and_then(|bytes| Id::try_from(bytes).ok());
  let kept = std::fs::read_to_string(taken_file(ws)).unwrap_or_default();
  let line = |line: &str| {
    let mut fields = line.split(' ');
    Some(Note { state: id(fields.next()?)?, into: id(fields.next()?)?, whose: fields.next()?.to_string() })
  };
  kept.lines().filter_map(line).collect()
}

/// How many of one workspace are kept: what is older than so many takings is met by the commit both
/// have, or refused as changes that meet.
const KEPT: usize = 32;

/// Note that the other's checkpoint is in the state `here`, and with it what the other had taken in
/// of others, where that is later than what was taken in of them here.
fn note_taken(ws: &Workspace, other: &Other, here: &Id) -> Result<()> {
  let mut all = notes(ws);
  let mut new = vec![Note { state: other.state, into: *here, whose: said_as(&other.root) }];
  let (my_log, their_log) = (ws.operations(), other.ws.operations());
  let theirs = notes(&other.ws);
  let mut whose: Vec<&str> = theirs.iter().map(|note| note.whose.as_str()).filter(|whose| *whose != said_as(&ws.root)).collect();
  whose.sort();
  whose.dedup();
  for whose in whose {
    let Some(brought) = last_held(&theirs, whose, &their_log, &other.state) else { continue };
    let later = last_held(&all, whose, &my_log, here).is_none_or(|had| later_there(whose, &had.state, &brought.state));
    if later {
      new.push(Note { state: brought.state, into: *here, whose: whose.to_string() });
    }
  }
  // Taken in again with nothing new, it is noted already.
  new.retain(|new| last_held(&all, &new.whose, &my_log, here).is_none_or(|had| had.state != new.state));
  if new.is_empty() {
    return Ok(());
  }
  for note in new {
    let of = |n: &Note| n.whose == note.whose;
    while all.iter().filter(|n| of(n)).count() >= KEPT {
      let oldest = all.iter().position(of).expect("counted");
      all.remove(oldest);
    }
    all.push(note);
  }
  let lines: String = all.iter().map(|note| format!("{} {} {}\n", hex(&note.state), hex(&note.into), note.whose)).collect();
  crate::write_whole(&taken_file(ws), lines)
}

/// Whether the workspace whose directory this is recorded `now` after `then`, and has `then` in it.
fn later_there(whose: &str, then: &Id, now: &Id) -> bool {
  let Some(root) = unhex(whose).map(|bytes| PathBuf::from(std::ffi::OsString::from_vec(bytes))) else { return false };
  then != now && Workspace::open(&root).is_ok_and(|ws| holds(&ws.operations(), then, now))
}

/// What a workspace recorded and where it went, oldest first: when, what, and the state.
type Log = [(u128, String, String)];

/// The last state of `whose` that a workspace with this log had in it at its state `at`.
fn last_held<'a>(notes: &'a [Note], whose: &str, log: &Log, at: &Id) -> Option<&'a Note> {
  notes.iter().rev().find(|note| note.whose == whose && holds(log, &note.into, at))
}

/// Whether a workspace with this log, at its recorded state `at`, still stood on what it had
/// recorded as `state`: recorded before it, and not gone back from since. Where its log does not
/// say, no.
fn holds(log: &Log, state: &Id, at: &Id) -> bool {
  let (state, at) = (hex(state), hex(at));
  let Some(end) = log.iter().rposition(|(_, _, id)| *id == at) else { return false };
  let Some(from) = log[..=end].iter().rposition(|(_, _, id)| *id == state) else { return false };
  let since = &log[from..=end];
  // Going back to a state recorded since is not going back from it.
  !since.iter().any(|(_, what, to)| what == "restore" && !since.iter().any(|(_, what, id)| what != "restore" && id == to))
}

/// What a state here and one of the other's have in common, by the commit both have and by what each
/// took in of the other.
struct Between {
  /// The tree of the commit both have.
  met: Option<Id>,
  /// The tree of the last state of this workspace that is in theirs, where there is one.
  ours: Option<Id>,
  /// The tree, in their store, of the last state of theirs that is here: or that of the commit.
  there: Option<Id>,
  /// Where each has a state of the other's and neither of those has the other (the two took each
  /// other's in at once), what those two have in common: Git's merge of merge bases.
  crossed: Option<Box<Between>>,
}

impl Between {
  fn found(ws: &Workspace, store: &mut Store, here: &Id, other: &mut Other, theirs: &Id, met: Id) -> Result<Between> {
    let (my_log, their_log) = (ws.operations(), other.ws.operations());
    let (my_notes, their_notes) = (notes(ws), notes(&other.ws));
    let mine = last_held(&my_notes, &said_as(&other.root), &my_log, here);
    let their = last_held(&their_notes, &said_as(&ws.root), &their_log, theirs);
    let mut mine = match mine {
      Some(note) if still_in(&mut other.store, &note.state, &met, store, here)? => Some(note),
      _ => None,
    };
    let mut their = match their {
      Some(note) if still_in(store, &note.state, &met, &mut other.store, theirs)? => Some(note),
      _ => None,
    };
    // One of them may be in the other: then the later says all there is to say.
    let mut crossed = None;
    if let (Some(m), Some(t)) = (mine, their) {
      if holds(&my_log, &m.into, &t.state) {
        mine = None;
      } else if holds(&their_log, &t.into, &m.state) {
        their = None;
      } else {
        // Both are from before what they are in, so this ends.
        let (ours, theirs) = (t.state, m.state);
        if let Some(met) = meet(store, ours, &mut other.store, theirs)? {
          crossed = Some(Box::new(Between::found(ws, store, &ours, other, &theirs, met)?));
        }
      }
    }
    let met = root_of(&mut other.store, &met)?;
    Ok(Between {
      met,
      ours: their.map_or(Ok(None), |note| root_of(store, &note.state))?,
      there: mine.map_or(Ok(met), |note| root_of(&mut other.store, &note.state))?,
      crossed,
    })
  }

  /// The paths where what the two have in common may differ from `there`.
  fn paths(&self, store: &mut Store, other: &mut Other, into: &mut Vec<Vec<u8>>) -> Result<()> {
    let there = diff(&mut other.store, self.met, self.there)?;
    into.extend(expand(&mut other.store, self.met, &there)?.into_iter().map(|(path, _)| path));
    if self.ours.is_some() {
      let ours = diff(store, self.met, self.ours)?;
      into.extend(expand(store, self.met, &ours)?.into_iter().map(|(path, _)| path));
    }
    self.crossed.as_ref().map_or(Ok(()), |before| before.paths(store, other, into))
  }

  /// The version of a file the two are merged from.
  fn at(&self, ws: &Workspace, store: &mut Store, other: &mut Other, path: &[u8]) -> Result<Version> {
    let version = |entry: Option<Entry>| Version { entry: entry.filter(|e| !e.is_dir()), bytes: None };
    let there = version(self.there.map_or(Ok(None), |root| lookup(&mut other.store, root, path))?);
    let Some(ours) = self.ours else { return Ok(there) };
    let ours = version(lookup(store, ours, path)?);
    let Some(crossed) = &self.crossed else { return Ok(ours) };
    if ours.entry == there.entry {
      return Ok(ours);
    }
    let before = crossed.at(ws, store, other, path)?;
    if ours.entry == before.entry {
      return Ok(there);
    }
    if there.entry == before.entry {
      return Ok(ours);
    }
    let both = match (ours.entry, there.entry) {
      (Some(ours), Some(there)) => merged(ws, store, other, path, &before, ours, there)?,
      _ => None,
    };
    Ok(both.unwrap_or(before))
  }
}

/// Whether `state`, of the workspace whose store is `whose`, is later on its line than the commit
/// both have, and something of what it changed is still in `at`: a workspace may have undone what
/// it took in without going back to a state.
fn still_in(whose: &mut Store, state: &Id, met: &Id, holder: &mut Store, at: &Id) -> Result<bool> {
  if whose.kind_of(state)? != Some(Kind::Commit) || !on_the_way(whose, *state, *met, *met)? {
    return Ok(false);
  }
  let (was, then, now) = (root_of(whose, met)?, root_of(whose, state)?, root_of(holder, at)?);
  let changed = diff(whose, was, then)?;
  let changed = expand(whose, was, &changed)?;
  for (path, _) in &changed {
    let before = was.map_or(Ok(None), |root| lookup(whose, root, path))?;
    if now.map_or(Ok(None), |root| lookup(holder, root, path))? != before {
      return Ok(true);
    }
  }
  Ok(changed.is_empty())
}

/// Run `config` on the files at `root` with `changes` on them, in a fork beside it that is gone
/// when this returns. `None` where the files copied were no longer those of the tree `files`.
fn tried(root: &Path, files: Option<Id>, changes: &[Change], config: &Config, logs: &Path, author: &str) -> Result<Option<Run>> {
  let (parent, own) = copies_of(root)?;
  let dir = parent.join(format!("{own}{}", std::process::id()));
  workspace::fork_to_try(root, &dir)?;
  // Only what was made here is removed: a fork refused, for something that stands there, made nothing.
  let copy = Copy(dir);
  {
    let _held = workspace::lock(&copy.0)?;
    let mut ws = Workspace::open(&copy.0)?;
    let mut store = Store::open(&ws.store)?;
    workspace::unfold(&mut store, &mut ws)?;
    workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere)?;
    let now = ws.head.map_or(Ok(None), |head| root_of(&mut store, &head))?;
    if now != files {
      return Ok(None);
    }
    workspace::take_changes(&mut store, &mut ws, changes.to_vec(), author, "take")?;
  }
  checks::run_given(&copy.0, config, logs, author).map(Some)
}

/// Where the copies of a workspace that something is tried in are made, and how their names begin:
/// beside it, so that what a condition names above the workspace (`../other`) is there too.
fn copies_of(root: &Path) -> Result<(PathBuf, String)> {
  let (parent, name) = match (root.parent(), root.file_name()) {
    (Some(parent), Some(name)) => (parent.to_path_buf(), name),
    _ => return Err(format!("{} has nothing beside it to make a copy in", root.display())),
  };
  Ok(match name.to_str() {
    Some(text) if text.len() <= 150 => (parent, format!(".{text}.nv-take-")),
    _ => (parent, format!(".nv-take-{}-", &blake3::hash(name.as_encoded_bytes()).to_hex()[..16])),
  })
}

/// A copy something is tried in, removed when it is let go.
struct Copy(PathBuf);

impl Drop for Copy {
  fn drop(&mut self) {
    remove_copy(&self.0);
  }
}

/// Remove a copy: its files, and last the directory that says it is a workspace of nv's.
fn remove_copy(dir: &Path) {
  if !std::fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()) {
    return;
  }
  // Its modes were copied with it, and may not let it be removed.
  let _ = std::process::Command::new("chmod").args(["-R", "u+rwx", "--"]).arg(dir).stderr(std::process::Stdio::null()).status();
  for entry in std::fs::read_dir(dir).into_iter().flatten().flatten().filter(|e| e.file_name() != META) {
    let _ = match entry.file_type() {
      Ok(kind) if kind.is_dir() => std::fs::remove_dir_all(entry.path()),
      _ => std::fs::remove_file(entry.path()),
    };
  }
  let _ = std::fs::remove_dir_all(dir);
}

/// Remove the copies takings that were killed left beside the workspace, the half-made ones too.
fn clear_dead(root: &Path) {
  // And what the conditions said in takings before this one: it is kept until the next.
  for entry in std::fs::read_dir(checks::logs_of_takes(root)).into_iter().flatten().flatten() {
    if entry.file_name().to_str().and_then(|pid| pid.parse::<u32>().ok()).is_some_and(workspace::process_gone) {
      let _ = std::fs::remove_dir_all(entry.path());
    }
  }
  let Ok((parent, own)) = copies_of(root) else { return };
  for entry in std::fs::read_dir(&parent).into_iter().flatten().flatten() {
    let name = entry.file_name();
    let Some(name) = name.to_str() else { continue };
    let gone = |pid: &str| pid.parse::<u32>().is_ok_and(workspace::process_gone);
    let dir = entry.path();
    let made = name.strip_prefix(own.as_str()).is_some_and(gone) && dir.join(META).is_dir();
    let making = name.strip_prefix(&format!(".{own}")).and_then(|rest| rest.split_once(".nv-fork-"));
    if made || making.is_some_and(|(_, pid)| gone(pid)) && dir.join(workspace::FORKING).is_file() {
      remove_copy(&dir);
    }
  }
}
