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
use crate::commit::root_of;
use crate::manifest::{Change, Entry, MODE_GITLINK, in_view, lookup};
use crate::store::{Kind, Store};
use crate::taken::{self, Bases, Between, Event, Side};
use crate::warrant::Warrant;
use crate::workspace::{self, Look, META, Workspace};
use crate::{Id, Result, hex, unhex};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// How a taking ended.
pub enum Taken {
  /// The other's checkpoint holds nothing this workspace does not have.
  Already(Id),
  /// The conditions here did not pass on the two together, or the files here changed while they ran.
  Not { state: Id, run: Run, logs: PathBuf, moved: bool },
  /// They passed. `before`: the state here without it, where it was taken in and not only tried.
  Passed { state: Id, run: Run, files: Vec<(char, String)>, before: Option<Id>, held: Option<String> },
}

/// The other workspace, which nothing here writes in: where it is, and the state to take.
struct Other {
  ws: Workspace,
  log: Vec<(u128, String, String)>,
  state: Id,
}

impl Other {
  fn at(dir: &Path, here: &Path) -> Result<Other> {
    let top = workspace::top_of(dir).ok_or_else(|| format!("{} is not in a workspace", dir.display()))?;
    let root = std::fs::canonicalize(&top).map_err(|e| format!("{}: {e}", top.display()))?;
    if root == here {
      return Err(format!("{} is this workspace itself: another's checkpoint is what is taken", dir.display()));
    }
    // A pipe would be waited on, and a device read for ever.
    for note in ["workspace", "oplog", "checks/passed"] {
      let file = root.join(META).join(note);
      if std::fs::metadata(&file).is_ok_and(|meta| !meta.is_file()) {
        return Err(format!("{} is no file: nothing of {} is read", file.display(), root.display()));
      }
    }
    let none = || {
      format!(
        "{} has no checkpoint: no state of it has passed every condition it declares (`nv checkpoint {}` runs them)",
        root.display(),
        root.display()
      )
    };
    let started = std::time::Instant::now();
    let (ws, state, log) = loop {
      let ws = Workspace::open(&root)?;
      crate::limits::pause_at("take-other-opened");
      let state = checks::last_passed(&root).ok_or_else(none)?;
      // One that has none yet has no checkpoint either.
      let log = ws.operations_up_to(taken::NOTE_UP_TO).ok_or_else(|| {
        format!("{} is no log to be read, or longer than is read of another workspace's (64 MB)", root.join(META).join("oplog").display())
      })?;
      // It may be recording, and its lock is not taken for this: what is read is read again where it
      // moved meanwhile, or is about to be where its log says. One that records all the while is
      // read as it can be.
      let moving = Workspace::open(&root)?.head != ws.head || about_to_move(&ws, &log);
      if !moving || started.elapsed() > crate::limits::PEER_SETTLES {
        break (ws, state, log);
      }
      std::thread::sleep(std::time::Duration::from_millis(1));
    };
    // Gone back from since, it is work its writer let go of: unless that is where they stand all the
    // same, gone back to a state of the same files.
    let (id, states) = (hex(&state), log.iter().enumerate());
    if let Some(passed) = states.clone().rfind(|(_, (_, _, id_of))| *id_of == id).map(|(at, _)| at).filter(|_| ws.head != Some(state)) {
      let back = |to: &str, at: usize| !log[passed..at].iter().any(|(_, what, id)| what != "restore" && id == to);
      if states.clone().skip(passed + 1).any(|(at, (_, what, to))| what == "restore" && back(to, at)) {
        return Err(format!(
          "{} has gone back from its last checkpoint, {}, since (`nv restore`): what it stands on now has not been checked. `nv checkpoint {}` there first, then take it. Nothing was touched",
          root.display(),
          &id[..12],
          root.display()
        ));
      }
    }
    Ok(Other { ws, log, state })
  }

  fn root(&self) -> &Path {
    &self.ws.root
  }
}

/// Whether the state another workspace's log says last is one it has yet to stand on: said just now,
/// by a command that is still at it.
fn about_to_move(ws: &Workspace, log: &[(u128, String, String)]) -> bool {
  let Some((time, _, id)) = log.iter().rfind(|(_, what, _)| taken::says_a_state(what)) else { return false };
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |now| now.as_millis());
  ws.head.map(|head| hex(&head)).as_ref() != Some(id)
    && now.abs_diff(*time) < crate::limits::PEER_SETTLES.as_millis()
    && crate::limits::is_locked(&ws.root.join(META).join("lock"))
}

/// Take the last checkpoint of the workspace at `other` into the one at `root`, or only try it.
pub fn take(root: &Path, other: &Path, only_try: bool, author: &str) -> Result<Taken> {
  let root = &std::fs::canonicalize(root).map_err(|e| format!("{}: {e}", root.display()))?;
  // What nv writes here, and removes, is in directories of its own (a review: `.nv/takings` a link
  // to a directory of somebody's, whatever there had the name of a state was removed).
  for dir in ["takings", "checks", "checks/take", "writing", "aside"].map(|dir| root.join(META).join(dir)) {
    if std::fs::symlink_metadata(&dir).is_ok_and(|meta| !meta.is_dir()) {
      return Err(format!("{} is no directory of nv's own, and nothing is written or removed there. Nothing was touched", dir.display()));
    }
  }
  clear_dead(root);
  // One cut short while it wrote the files here is finished first, whatever became of the other.
  if workspace::taking(&Workspace::open(root)?).exists() {
    let _held = workspace::lock(root)?;
    let (mut ws, mut store) = opened(root)?;
    finish(&mut store, &mut ws)?;
    settle_pending(&ws, &mut store)?;
  }
  let other = Other::at(other, root)?;
  let state = other.state;
  // What the two come to is worked out before anything is copied or run: most often nothing is
  // new there, or their changes meet, and either is said at once.
  let (files, changes, config, key, on, under_way) = {
    let _held = workspace::lock(root)?;
    let (mut ws, mut store) = opened(root)?;
    // One cut short while it wrote the files here is what the other's checkpoint was already.
    finish(&mut store, &mut ws)?;
    settle_pending(&ws, &mut store)?;
    standing_still(&mut store, &ws)?;
    let none = || format!("{} declares no conditions here ([checks.<name>]): there is nothing to try the two together with", checks::FILE);
    checks::load(root)?.filter(|c| !c.checks.is_empty()).ok_or_else(none)?;
    workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere)?;
    let here = ws.head.ok_or("there is nothing recorded here to take it into")?;
    // The conditions are those of the files the two are tried on, whatever is written since.
    let config = Some(checks::declared_by(root, &mut store, &here)?).filter(|c| !c.checks.is_empty()).ok_or_else(none)?;
    let files = root_of(&mut store, &here)?;
    store.flush()?;
    // Everything is read through one store: the other's, only read, with this one beside it.
    let mut reader = Store::open_to_read(&other.ws.store, Store::open(&ws.store)?)?;
    if reader.kind_of(&state)? != Some(Kind::Commit) {
      return Err(format!("the checkpoint of {}, {}, is not in its store", other.root().display(), &hex(&state)[..12]));
    }
    // A commit made there with Git since, and known here.
    let git = taken::git_head_of(other.root()).and_then(|oid| store.of_git(&oid));
    let sides =
      (Side { ws: &ws, log: ws.operations(), state: here, git: None }, Side { ws: &other.ws, log: other.log.clone(), state, git });
    let mut between = Between::found(&mut reader, sides.0, sides.1)?.ok_or_else(|| {
      format!("{} has no commit in common with this workspace: there is nothing to merge the two from", other.root().display())
    })?;
    let changes = together(&ws, &mut store, files, &other, &mut reader, &mut between)?;
    store.flush()?;
    // A trial leaves nothing behind it, nor a note of what it found.
    let under_way = if only_try { None } else { taken::under_way(&ws)? };
    if !only_try {
      between.keep_theirs(&mut reader, &mut store, &ws)?;
    }
    let (key, on) = (between.their_key(), between.on);
    if changes.is_empty() {
      let at = between.our_place();
      // Noted before, and all of it here still, there is nothing more to say of it.
      if only_try || between.undone[0].is_empty() && taken::noted(root, &key) {
        return Ok(Taken::Already(state));
      }
      drop(under_way);
      taken::note(&ws, Event { key, state, before: here, into: here, from: ws.base, on, at, whose: said_as(other.root()) })?;
      return Ok(Taken::Already(state));
    }
    (files, changes, config, key, on, under_way)
  };
  let logs = checks::logs_of_takes(root).join(std::process::id().to_string());
  let Some(run) = tried(root, files, &changes, &config, &logs, author)? else {
    return Err("the files here changed while the copy to try the two in was made. Nothing was run or taken in: take it again".to_string());
  };
  if !run.passed() {
    return Ok(Taken::Not { state, run, logs, moved: false });
  }
  let _held = workspace::lock(root)?;
  let (mut ws, mut store) = opened(root)?;
  let listed = listed(&mut store, files, &changes)?;
  if only_try {
    return Ok(Taken::Passed { state, run, files: listed, before: None, held: None });
  }
  crate::limits::die_at("take-tried");
  workspace::interrupted(&ws)?;
  standing_still(&mut store, &ws)?;
  workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere)?;
  // What passed is these files and no others: written here since, they are another state.
  let before = ws.head.ok_or("there is nothing recorded here to take it into")?;
  if root_of(&mut store, &before)? != files {
    return Ok(Taken::Not { state, run, logs, moved: true });
  }
  // Conditions of another writer's do not run here unread, wherever they come from.
  let configured = changes.iter().any(|(path, entry)| path == checks::FILE.as_bytes() && entry.is_some());
  if configured {
    checks::hold_arriving(root, &other.root().display().to_string())?;
  }
  // What is taken in is said before the files say it: killed in between, the next taking finds out
  // which of the two it came to.
  let comes_to = crate::manifest::apply(&mut store, files, &changes)?;
  let ids = [Some(key), Some(state), Some(before), comes_to, ws.base, Some(on)].map(|id| hex(&id.unwrap_or_default())).join(" ");
  crate::write_whole(&pending_file(&ws), format!("{ids} {}\n", said_as(other.root())))?;
  crate::limits::die_at("take-pending");
  if let Err(why) = workspace::take_changes(&mut store, &mut ws, changes, author, "take") {
    if !workspace::taking(&ws).exists() {
      // Refused before it wrote anything, the file here is still this writer's own.
      if configured {
        checks::let_go_of_arriving(root);
      }
      let _ = std::fs::remove_file(pending_file(&ws));
      return Err(why);
    }
    return Err(format!(
      "{why}\nPart of it is written here, and part is not: nothing is recorded, committed or gone back to here until `nv take` again finishes it, or puts it back"
    ));
  }
  crate::limits::die_at("take-written");
  drop(under_way);
  settle_pending(&ws, &mut store)?;
  let held = if configured { checks::arrived(root) } else { None };
  Ok(Taken::Passed { state, run, files: listed, before: Some(before), held })
}

fn finish(store: &mut Store, ws: &mut Workspace) -> Result<()> {
  if workspace::finish_taking(store, ws)? {
    eprintln!("nv: finished the change that was cut short while it was writing files here");
  }
  Ok(())
}

/// Each file of these changes, with whether it is added, changed or removed.
fn listed(store: &mut Store, files: Option<Id>, changes: &[Change]) -> Result<Vec<(char, String)>> {
  let mut out = Vec::new();
  for (path, entry) in changes {
    let was = files.map_or(Ok(None), |root| lookup(store, root, path))?.is_some_and(|e| !e.is_dir());
    let how = match entry {
      None => 'D',
      Some(_) if was => 'M',
      Some(_) => 'A',
    };
    out.push((how, name(path)));
  }
  Ok(out)
}

/// A path, for a terminal, whoever named it.
fn name(path: &[u8]) -> String {
  String::from_utf8_lossy(&crate::gitcli::quoted(path, false)).into_owned()
}

fn said_as(root: &Path) -> String {
  hex(root.as_os_str().as_bytes())
}

/// What is being taken in, from before the first file is written until it is noted as in: what the
/// note of it will say, the state here before, and the tree the two come to.
fn pending_file(ws: &Workspace) -> PathBuf {
  ws.root.join(META).join("take-pending")
}

/// Note a taking, where it got as far as the files: a state recorded since then is what the two
/// come to. Where none is, it was killed before that, and nothing is noted.
fn settle_pending(ws: &Workspace, store: &mut Store) -> Result<()> {
  let Some(text) = taken::read_note(&pending_file(ws)) else { return Ok(()) };
  let id = |text: &str| unhex(text).and_then(|bytes| Id::try_from(bytes).ok());
  let fields: Vec<&str> = text.split_whitespace().collect();
  if let [key, state, before, comes_to, from, on, whose] = fields[..]
    && let (Some(key), Some(state), Some(comes_to), Some(from), Some(on)) = (id(key), id(state), id(comes_to), id(from), id(on))
    && let Some(was) = id(before)
  {
    let log = ws.operations();
    let since = log.iter().rposition(|(_, _, id)| id == before).map_or(0, |at| at + 1);
    for (at, recorded) in log.iter().enumerate().skip(since).filter_map(|(at, (_, _, recorded))| Some((at, id(recorded)?))) {
      if store.kind_of(&recorded)? == Some(Kind::Commit) && root_of(store, &recorded)?.unwrap_or_default() == comes_to {
        let from = Some(from).filter(|id| *id != Id::default());
        let at = taken::place_of_line(at);
        taken::note(ws, Event { key, state, before: was, into: recorded, from, on, at, whose: whose.to_string() })?;
        break;
      }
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
  if let Some(what) = crate::colocated::bringing_in(&ws.root) {
    return Err(format!(
      "Git is in the middle of {what}: the commit that ends it would have in it what is taken in now, and giving it up would take half of that away. To go on, {}; then take it. Nothing was touched",
      crate::colocated::how_to_end(what)
    ));
  }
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

/// What taking the other's checkpoint changes here, on top of the files `ours`: each file as it is
/// there where only it was changed there, and merged where both were. Refused, naming the files,
/// where the two cannot be put together; what is merged is in the store, and nothing else is touched.
fn together(
  ws: &Workspace,
  store: &mut Store,
  our_root: Option<Id>,
  other: &Other,
  reader: &mut Store,
  between: &mut Between,
) -> Result<Vec<Change>> {
  // What the ref had there and not here is the ref's to give, as commits: taken in as a change,
  // it would be work of this workspace's that somebody else has published.
  if let Some(pushed) = other.ws.pushed
    && let Some(on_ref) = taken::meet(reader, other.state, pushed)?
    && on_ref != between.on
    && between.is_above(&on_ref)
  {
    return Err(format!(
      "the checkpoint of {} stands on commits of the ref that this workspace does not have: `nv sync {}` first, then take it. Nothing was touched",
      other.root().display(),
      ws.root.display()
    ));
  }
  let their_root = root_of(reader, &other.state)?;
  let at = |store: &mut Store, root: Option<Id>, path: &[u8]| -> Result<Option<Entry>> {
    // A directory is what its files are, and those are asked about each by its own path.
    Ok(root.map_or(Ok(None), |root| lookup(store, root, path))?.filter(|e| !e.is_dir()))
  };
  let mut paths = taken::paths_between(reader, our_root, their_root)?;
  paths.sort();
  paths.dedup();

  let some_converted = std::cell::OnceCell::new();
  let converted = || *some_converted.get_or_init(|| crate::eol::converted_somewhere(&ws.root, true));
  let mut changes: Vec<Change> = Vec::new();
  let (mut clash, mut outside): (Vec<(Vec<u8>, &str)>, Vec<String>) = (Vec::new(), Vec::new());
  let (mut again, mut kept, mut stays) = (Vec::new(), Vec::new(), Vec::new());
  for path in paths {
    let (ours, their) = (at(reader, our_root, &path)?, at(reader, their_root, &path)?);
    if ours == their {
      continue;
    }
    let bases = between.at(reader, &path)?;
    let was = settled(ws, reader, &path, bases)?;
    if between.undone[1].contains(&path) {
      kept.push(name(&path));
    }
    if their == was.entry {
      // Only this workspace has what is another here: but for what is the other's own, and gone there.
      if let Some((entry, bytes)) = between.withdrawn(reader, &path, [ours, their], ours, None)?
        && in_view(&ws.prefixes, &path, false)
      {
        if let Some(bytes) = bytes {
          store.put(Kind::Blob, &bytes, ours.map(|e| e.id))?;
        }
        kept.retain(|kept| *kept != name(&path));
        changes.push((path, entry));
      }
      continue;
    }
    if !in_view(&ws.prefixes, &path, false) {
      outside.push(name(&path));
      continue;
    }
    if between.undone[0].contains(&path) {
      again.push(name(&path));
    }
    let whole = |entry| Version { entry, bytes: None };
    let both = match ours == was.entry {
      true => Ok(whole(their)),
      false => merged(ws, reader, &path, &was, &whole(ours), their)?,
    };
    let becomes = match both {
      Ok(both) => both,
      // A file Git writes through a filter, or with `ident`, is recorded as it is on disk: other
      // bytes than the commit's, and changed by nobody.
      Err(_) if converted() && as_the_commit(ws, reader, &path, &was, ours)? => whole(their),
      Err(_) if converted() && as_the_commit(ws, reader, &path, &was, their)? => continue,
      Err(why) => match between.went_on(reader, &path, ours, their)? {
        Some(0) => continue,
        Some(_) => whole(their),
        None => {
          clash.push((path, why));
          continue;
        }
      },
    };
    // What it would undo here is asked about once more: where nothing says that it was meant to be,
    // it stays, or the two are merged as if neither had seen the other's.
    let becomes = match between.warrant(reader, &path, ours, becomes.entry, becomes.bytes.as_deref())? {
      Warrant::Whole => becomes,
      Warrant::Without(entry, bytes) => {
        stays.push(name(&path));
        Version { entry, bytes }
      }
      Warrant::Doubt => {
        let common = whole(between.in_common(reader, &path)?);
        if converted() && as_the_commit(ws, reader, &path, &common, ours)? {
          becomes
        } else {
          match merged(ws, reader, &path, &common, &whole(ours), their)? {
            Ok(both) => both,
            Err(why) => {
              clash.push((path, why));
              continue;
            }
          }
        }
      }
    };
    let becomes = match between.withdrawn(reader, &path, [ours, their], becomes.entry, becomes.bytes.as_deref())? {
      Some((entry, bytes)) => Version { entry, bytes },
      None => becomes,
    };
    if becomes.entry == ours {
      again.retain(|again| *again != name(&path));
      continue;
    }
    if let Some(bytes) = becomes.bytes {
      store.put(Kind::Blob, &bytes, ours.map(|e| e.id))?;
    }
    changes.push((path, becomes.entry));
  }
  // A file where the other side has a directory, and a name this file system, or somebody's,
  // takes for another one here.
  for (path, _) in changes.iter().filter(|(_, entry)| entry.is_some()) {
    let above = path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(cut, _)| &path[..cut]);
    let mut beside = None;
    for dir in above {
      if at(store, our_root, dir)?.is_some() && !changes.iter().any(|(p, e)| p == dir && e.is_none()) {
        beside = Some("a directory in one and a file in the other");
      }
    }
    if our_root.map_or(Ok(None), |root| lookup(store, root, path))?.is_some_and(|e| e.is_dir())
      && !crate::remote::all_removed(store, our_root, path, &changes)?
    {
      beside = Some("a directory in one and a file in the other");
    }
    if let Some(spelled) = crate::remote::spelled_otherwise(store, our_root, path)?
      && !crate::remote::all_removed(store, our_root, &spelled, &changes)?
    {
      beside = Some("a name here that some file systems take for the same one");
    }
    if let Some(why) = beside {
      clash.push((path.clone(), why));
    }
  }
  if !clash.is_empty() {
    let before = |path: &Vec<u8>| match (between.undone[0].contains(path), between.undone[1].contains(path)) {
      (false, false) => "",
      (true, _) => "; it was taken in here before, is not as it was then, and no commit says so",
      (_, true) => "; it was taken in there before, is not as it was then, and no commit there says so",
    };
    let named: Vec<String> = clash.iter().map(|(path, why)| format!("{} ({why}{})", name(path), before(path))).collect();
    let there = other.root().display();
    return Err(format!(
      "changed here and in {there}, and not to be merged: {}. Nothing was run or touched.\nLeave it, and the two meet once both are committed, where `nv sync` or `git merge` has you settle them. Or settle it now: put each of these files here as the checkpoint of {there} has it (yours is kept: `nv snapshot {}` first), take it, and make your change again on top{}",
      named.join(", "),
      ws.root.display(),
      if clash.iter().any(|(_, why)| why.contains("removed")) {
        ". A removal is not settled so: remove the file in both, or leave it as it was put"
      } else {
        ""
      }
    ));
  }
  if !outside.is_empty() {
    return Err(format!(
      "outside the directories this workspace has, and so not to be tried here: {}. A checkpoint is taken whole or not at all. Nothing was run or touched",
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
    taken::copy_content(reader, store, &entry.id, None)?;
  }
  if !again.is_empty() {
    eprintln!(
      "nv: taken in before, put back since to what was here before it, and not committed so: {}. It is taken in again. To have it stay out, commit with it in, and then commit without it",
      again.join(", ")
    );
  }
  if !kept.is_empty() {
    eprintln!(
      "nv: once in {} as here and out again there, and no commit there says so: {}. What is here of it stays",
      other.root().display(),
      kept.join(", ")
    );
  }
  stays.retain(|path| !kept.contains(path));
  if !stays.is_empty() {
    eprintln!(
      "nv: once in {} as here and not any more, with nothing to say that it was taken out on purpose: {}. What is here of it stays",
      other.root().display(),
      stays.join(", ")
    );
  }
  Ok(changes)
}

/// Whether this version of a file is, to Git, the one the two are merged from.
fn as_the_commit(ws: &Workspace, store: &mut Store, path: &[u8], was: &Version, now: Option<Entry>) -> Result<bool> {
  let (Some(was), Some(now)) = (was.entry.filter(|_| was.bytes.is_none()), now) else { return Ok(false) };
  if was.mode != now.mode || !regular(&was) {
    return Ok(false);
  }
  let (kept, bytes) = (content(store, &was)?, content(store, &now)?);
  crate::colocated::same_to_git(&ws.root, path, &bytes, &kept)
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

/// The one version of a file to merge from, of the several there may be: put together in turn, as
/// Git merges its merge bases, and where two do not go together, what those two were made from.
fn settled(ws: &Workspace, store: &mut Store, path: &[u8], bases: Bases) -> Result<Version> {
  let mut version = Version { entry: bases.first, bytes: None };
  for (entry, from) in bases.rest {
    let from = settled(ws, store, path, from)?;
    if entry == version.entry || entry == from.entry {
      continue;
    }
    if version.entry == from.entry {
      version = Version { entry, bytes: None };
      continue;
    }
    version = merged(ws, store, path, &from, &version, entry)?.unwrap_or(from);
  }
  Ok(version)
}

fn content(store: &mut Store, entry: &Entry) -> Result<std::sync::Arc<Vec<u8>>> {
  if store.kind_of(&entry.id)?.is_some_and(|kind| kind != Kind::Blob) {
    return Err(format!("{} is named as the content of a file and is none", hex(&entry.id)));
  }
  store.get(&entry.id)?.ok_or_else(|| format!("the content {} is missing", hex(&entry.id)))
}

/// One file both changed, by the rules a sync merges by: or why the two cannot be put together.
fn merged(
  ws: &Workspace,
  store: &mut Store,
  path: &[u8],
  was: &Version,
  ours: &Version,
  theirs: Option<Entry>,
) -> Result<std::result::Result<Version, &'static str>> {
  let ours_bytes = ours.bytes.as_ref();
  let (ours, theirs) = match (ours.entry, theirs) {
    (Some(ours), Some(theirs)) => (ours, theirs),
    (Some(_), None) => return Ok(Err("changed here, removed there")),
    (None, _) => return Ok(Err("removed here, changed there")),
  };
  if !regular(&ours) || !regular(&theirs) {
    return Ok(Err("a link or a repository, and another one there"));
  }
  let base = was.entry.filter(regular);
  let mode = match base {
    Some(base) if base.mode == ours.mode => theirs.mode,
    _ => ours.mode,
  };
  let as_it_is = |id: Id| {
    let bytes = ours_bytes.filter(|_| id == ours.id).cloned();
    Ok(Ok(Version { entry: Some(Entry { mode, id }), bytes }))
  };
  if ours.id == theirs.id || base.is_some_and(|base| base.id == theirs.id) {
    return as_it_is(ours.id);
  }
  if base.is_some_and(|base| base.id == ours.id) {
    return as_it_is(theirs.id);
  }
  let base_bytes = match (&was.bytes, &base) {
    (Some(bytes), Some(_)) => std::sync::Arc::new(bytes.clone()),
    (None, Some(base)) => content(store, base)?,
    (_, None) => Default::default(),
  };
  let o = match ours_bytes {
    Some(bytes) => std::sync::Arc::new(bytes.clone()),
    None => content(store, &ours)?,
  };
  let t = content(store, &theirs)?;
  let how = crate::drivers::merge_of(&ws.root, path);
  let driven = matches!(how, crate::union::Merge::Driver(ref d) if crate::drivers::command(&ws.root, d).is_some());
  if ((o.contains(&0) || t.contains(&0)) && !driven) || how == crate::union::Merge::Binary {
    return Ok(Err("changed in both, with no lines to merge by"));
  }
  let text = if path == crate::links::FILE.as_bytes()
    && let Some(text) = crate::links::merged(&base_bytes, &o, &t)
  {
    text
  } else {
    match crate::drivers::merge_file_marked(&ws.root, path, &base_bytes, &o, &t)? {
      (text, true) => text,
      (_, false) if base.is_none() => return Ok(Err("made in both, and not the same")),
      (_, false) => return Ok(Err("the same lines changed in both")),
    }
  };
  Ok(Ok(Version { entry: Some(Entry { mode, id: crate::store::object_id(Kind::Blob, &text) }), bytes: Some(text) }))
}

/// How often the copy is made anew where a file was gone when its turn came.
const COPIES: usize = 4;

/// Run `config` on the files at `root` with `changes` on them, in a fork beside it that is gone
/// when this returns. `None` where the files copied were no longer those of the tree `files`.
fn tried(root: &Path, files: Option<Id>, changes: &[Change], config: &Config, logs: &Path, author: &str) -> Result<Option<Run>> {
  let (parent, own) = copies_of(root)?;
  let dir = parent.join(format!("{own}{}", std::process::id()));
  // Stopped by a signal, it takes the copy with it: what is there under the name and says it is no
  // copy of this kind is left.
  crate::limits::remove_on_stop(Some((dir.clone(), remove_copy)));
  let mut tries = 1..=COPIES;
  while let Err(why) = workspace::fork_to_try(root, &dir) {
    // Something that was there when it was listed, and not, or another, when it was copied: a build
    // at work.
    let gone =
      why.starts_with("cannot copy") && (why.contains("No such file or directory") || why.contains("was replaced while being copied"));
    tries.next();
    if gone && !tries.is_empty() {
      continue;
    }
    crate::limits::remove_on_stop(None);
    return Err(match gone {
      true => {
        format!("files here came and went while the copy to try the two in was made ({why}). Nothing was run or taken in: take it again")
      }
      false => why,
    });
  }
  // Only what was made here is removed: a fork refused, for something that stands there, made nothing.
  let copy = Copy::of(dir)?;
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

/// A copy something is tried in, removed when it is let go, and held until then: another process
/// that sees none of this one's (in a container of its own) sees that.
struct Copy(PathBuf, #[expect(dead_code, reason = "held for its lock")] std::fs::File);

impl Copy {
  fn of(dir: PathBuf) -> Result<Copy> {
    let note = dir.join(META).join(workspace::TRYING);
    let file = std::fs::File::open(&note).map_err(|e| format!("{}: {e}", note.display()))?;
    crate::limits::lock(&file, &format!("the copy {}", dir.display()))?;
    Ok(Copy(dir, file))
  }
}

impl Drop for Copy {
  fn drop(&mut self) {
    remove_copy(&self.0);
    crate::limits::remove_on_stop(None);
  }
}

/// Remove a copy made to try something in, and nothing that does not say it is one: its files, and
/// last the note that says so.
fn remove_copy(dir: &Path) {
  let is = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file());
  let is_dir = |path: &Path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
  let meta = dir.join(META);
  let notes = [meta.join(workspace::TRYING), dir.join(workspace::FORKING)];
  // A link in the place of either directory is not one this made, and what is beyond it is another's.
  if !is_dir(dir) || (std::fs::symlink_metadata(&meta).is_ok() && !is_dir(&meta)) {
    return;
  }
  if !notes.iter().any(|note| is(note)) {
    return;
  }
  // The notes last: killed before that, they still say what this is. A file of the tree may have
  // the name of one, where that one is not.
  let last = if is(&notes[0]) { &notes[..1] } else { &notes[1..] };
  for at in [dir, meta.as_path()] {
    let _ = std::fs::set_permissions(at, std::os::unix::fs::PermissionsExt::from_mode(0o700));
    for entry in std::fs::read_dir(at).into_iter().flatten().flatten() {
      if entry.path() == meta || last.contains(&entry.path()) {
        continue;
      }
      match entry.file_type() {
        Ok(kind) if kind.is_dir() => workspace::remove_copied(&entry.path()),
        _ => {
          let _ = std::fs::remove_file(entry.path());
        }
      }
    }
  }
  for note in last {
    let _ = std::fs::remove_file(note);
  }
  remove_empty(dir);
}

/// What a copy is once its note is gone: directories with nothing in them.
fn remove_empty(dir: &Path) {
  let _ = std::fs::remove_dir(dir.join(META));
  let _ = std::fs::remove_dir(dir);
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
    let held = || {
      crate::store::open_regular(&dir.join(META).join(workspace::TRYING)).is_ok_and(|note| match note.try_lock() {
        Ok(()) => false,
        Err(why) => matches!(why, std::fs::TryLockError::WouldBlock),
      })
    };
    let made = name.strip_prefix(own.as_str()).is_some_and(gone) && !held();
    let making = name.strip_prefix(&format!(".{own}")).and_then(|rest| rest.split_once(".nv-fork-"));
    if made || making.is_some_and(|(_, pid)| gone(pid)) {
      remove_copy(&dir);
      remove_empty(&dir);
    }
  }
}
