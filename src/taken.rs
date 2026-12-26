//! What two workspaces have of each other, so that what one takes in of the other (`nv take`) is
//! merged from what both have and not from the commit both began at.
//!
//! Nothing taken in is a commit, so nothing in the history says it. What is asked is asked of each
//! file by itself: which versions of it there were in either workspace, and which was made on top
//! of which (`versions`). A version is made on top of the one before it in the same workspace; one
//! that a taking brought is also on top of the version taken, and one that a commit brought, of
//! the commit's. The versions both sides have are then found as Git finds merge bases, through any
//! number of workspaces.
//!
//! A `git reset --hard`, a `git stash`, a `git checkout -- <file>` or an `nv restore` says nothing
//! of what it did to a file. It is told by what is in the file after it: where all that a taking
//! or a pull brought is out again, and no commit says so, the file is on top of the version before
//! that taking, and what was put back is nobody's removal. In doubt a version is taken to know
//! less than it does: then something comes again, or is refused. To take it to know more is to
//! take a writer's own work out of their file.
//!
//! What a workspace took in is noted in its `.nv`: which state (`Event`), and what is known of the
//! files of that state (`Point`), to be read when the workspace it came from may be gone.

use crate::commit::{Commit, root_of};
use crate::manifest::{Entry, diff_within, expand};
use crate::store::{Kind, Store, open_regular};
use crate::versions::{At, Below, Graph, Known, Live, Ref, State, Step, Versions, in_tree};
use crate::warrant::Warrant;
use crate::workspace::{META, Workspace};
use crate::{Id, Result, hex, unhex};
use std::cell::RefCell;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Which state, and which time a workspace was at it: a snapshot is its own id the first time, and
/// anything a workspace can be at more than once, or two workspaces can, has the time in it.
pub(crate) type Key = Id;

/// How much of what somebody else wrote is read of one file, and of how many files.
pub(crate) const NOTE_UP_TO: u64 = 64 << 20;
const POINTS_UP_TO: usize = 512;
/// How many states of a workspace are looked back over: what is older is met by the commit both have.
const STATES_UP_TO: usize = 4096;
/// How many commits are gone back over.
const LINE_UP_TO: usize = 1 << 16;
/// How many commits of one move are looked at each.
const COMMITS_OF_A_MOVE: usize = 256;
/// What the paths of a difference between trees of two workspaces may come to, in bytes.
pub(crate) const PATHS_UP_TO: usize = 512 << 20;
/// How many takings are kept of one workspace, and in all: what came in by one before them is met
/// by the commit both have, or refused as changes that meet.
const KEPT_OF_ONE: usize = 32;
const KEPT: usize = 256;

/// A state of another workspace taken in here.
#[derive(Clone, Debug)]
pub(crate) struct Event {
  pub key: Key,
  pub state: Id,
  /// The state here before it (the same as `into` where nothing was new), the state here it is in,
  /// and the published commit that state stood on.
  pub before: Id,
  pub into: Id,
  pub from: Option<Id>,
  /// The last commit both workspaces had.
  pub on: Id,
  /// Where in this workspace's log the state `into` is.
  pub at: usize,
  /// The other workspace's directory, as hex: of several, the oldest are let go of first.
  pub whose: String,
}

/// A state of another workspace, with what is known of its files.
pub(crate) struct Point {
  pub tree: Option<Id>,
  /// Where in its workspace's log it is, and the states before it there.
  pub end: usize,
  line: Vec<(usize, Key)>,
  /// The point of the same workspace whose line this one's goes on from.
  pub after: Option<Key>,
  /// The commits below it, down to the last that its workspace had in common with the one it was
  /// taken into.
  chain: Vec<Id>,
  /// The commits the workspace stood on, from where in the log.
  pub bases: Vec<(usize, Id)>,
  /// How long the note was.
  size: usize,
  /// The files that had versions of the workspace's own, those since the point this goes on from.
  pub files: HashMap<Vec<u8>, Versions>,
}

fn id_of(text: &str) -> Option<Id> {
  unhex(text).and_then(|bytes| Id::try_from(bytes).ok())
}

fn or_none(id: Option<Id>) -> String {
  id.map_or("-".to_string(), |id| hex(&id))
}

/// A note of nv's in a `.nv`, somebody else's too: nothing where it is no file, or is larger than
/// any is.
pub(crate) fn read_note(path: &Path) -> Option<String> {
  read_up_to(path, NOTE_UP_TO)
}

pub(crate) fn read_up_to(path: &Path, most: u64) -> Option<String> {
  let mut text = String::new();
  let read = open_regular(path).ok()?.take(most.saturating_add(1)).read_to_string(&mut text).ok()?;
  (read as u64 <= most).then_some(text)
}

fn taken_file(root: &Path) -> PathBuf {
  root.join(META).join("taken")
}

fn point_file(root: &Path, key: &Key) -> PathBuf {
  root.join(META).join("takings").join(hex(key))
}

/// The takings noted in the workspace at `root`, oldest first.
fn events(root: &Path) -> Vec<Event> {
  let line = |line: &str| {
    let fields: Vec<&str> = line.split(' ').collect();
    let ["take1", key, state, before, into, from, on, at, whose] = fields[..] else { return None };
    Some(Event {
      key: id_of(key)?,
      state: id_of(state)?,
      before: id_of(before)?,
      into: id_of(into)?,
      from: id_of(from),
      on: id_of(on)?,
      at: at.parse().ok()?,
      whose: whose.to_string(),
    })
  };
  let all: Vec<Event> = read_note(&taken_file(root)).unwrap_or_default().lines().filter_map(line).collect();
  all[all.len().saturating_sub(KEPT)..].to_vec()
}

/// Whether a taking of this state is noted.
pub(crate) fn noted(root: &Path, key: &Key) -> bool {
  events(root).iter().any(|event| event.key == *key)
}

fn held(root: &Path) -> Option<std::fs::File> {
  std::fs::File::open(root.join(META).join("takings")).ok()
}

/// Held by a taking from before it notes what it is about to bring until it has the workspace's lock
/// again and notes that it did: nothing of the kind is let go of meanwhile. None waits for it.
pub(crate) fn under_way(ws: &Workspace) -> Result<Option<std::fs::File>> {
  let dir = ws.root.join(META).join("takings");
  std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
  Ok(held(&ws.root).filter(|dir| dir.try_lock_shared().is_ok()))
}

/// Note one more, last.
pub(crate) fn note(ws: &Workspace, event: Event) -> Result<()> {
  let mut all = events(&ws.root);
  if all.iter().any(|e| (e.key, e.into, e.at) == (event.key, event.into, event.at)) {
    return Ok(());
  }
  while all.iter().filter(|e| e.whose == event.whose).count() >= KEPT_OF_ONE {
    let oldest = all.iter().position(|e| e.whose == event.whose).expect("counted");
    all.remove(oldest);
  }
  all.push(event);
  let kept = &all[all.len().saturating_sub(KEPT)..];
  let said = |e: &Event| {
    let ids = [hex(&e.key), hex(&e.state), hex(&e.before), hex(&e.into), or_none(e.from), hex(&e.on)].join(" ");
    format!("take1 {ids} {} {}\n", e.at, e.whose)
  };
  crate::write_whole(&taken_file(&ws.root), kept.iter().map(said).collect::<String>())?;
  // What no taking kept leads to is let go of: the newest first, for as many as are read.
  let mut led_to: Vec<Key> = kept.iter().rev().map(|e| e.key).collect();
  let mut known: HashSet<Key> = led_to.iter().copied().collect();
  let mut next = 0;
  while next < led_to.len() && led_to.len() < POINTS_UP_TO {
    if let Some(point) = Point::read(&ws.root, &led_to[next]) {
      led_to.extend(point.leads_to().filter(|key| known.insert(*key)));
    }
    next += 1;
  }
  // Where another taking is under way, what it noted of what it is about to bring is led to by
  // nothing yet: all is left to the next.
  let Some(_alone) = held(&ws.root).filter(|dir| dir.try_lock().is_ok()) else { return Ok(()) };
  let keep: HashSet<String> = led_to.iter().take(POINTS_UP_TO).map(|key| hex(key)).collect();
  for entry in std::fs::read_dir(ws.root.join(META).join("takings")).into_iter().flatten().flatten() {
    if entry.file_name().to_str().is_some_and(|name| name.len() == 64 && !keep.contains(name)) {
      let _ = std::fs::remove_file(entry.path());
    }
  }
  Ok(())
}

fn said_of(what: &Ref) -> String {
  match what {
    Ref::State(key) => format!("s{}", hex(key)),
    Ref::Own(key, false) => format!("o{}", hex(key)),
    Ref::Own(key, true) => format!("p{}", hex(key)),
    Ref::Commit(id) => format!("c{}", hex(id)),
  }
}

fn ref_of(text: &str) -> Option<Ref> {
  let id = id_of(text.get(1..)?)?;
  Some(match text.as_bytes()[0] {
    b's' => Ref::State(id),
    b'o' => Ref::Own(id, false),
    b'p' => Ref::Own(id, true),
    b'c' => Ref::Commit(id),
    _ => return None,
  })
}

fn entry_of(text: &str) -> Option<Option<Entry>> {
  if text == "-" {
    return Some(None);
  }
  let (mode, id) = text.split_once(':')?;
  let mode = u32::from_str_radix(mode, 8).ok().filter(|mode| crate::manifest::mode_ok(*mode))?;
  Some(Some(Entry { mode, id: id_of(id)? }))
}

impl Point {
  fn read(root: &Path, key: &Key) -> Option<Point> {
    let text = read_up_to(&point_file(root, key), NOTE_UP_TO)?;
    let mut lines = text.lines();
    if lines.next() != Some("nv take 2") {
      return None;
    }
    let (line, bases) = (Vec::new(), Vec::new());
    let mut tree: Option<Option<Id>> = None;
    let mut point = Point { tree: None, end: 0, line, after: None, chain: Vec::new(), bases, size: text.len(), files: HashMap::new() };
    let (mut whole, mut file): (bool, Vec<u8>) = (false, Vec::new());
    for line in lines {
      let fields: Vec<&str> = line.split(' ').collect();
      match fields[..] {
        ["tree", "-"] => tree = Some(None),
        ["tree", id] => tree = Some(Some(id_of(id)?)),
        ["end", at] => point.end = at.parse().ok()?,
        ["after", key] => point.after = Some(id_of(key)?),
        ["chain", id] => point.chain.push(id_of(id)?),
        ["on", at, id] => point.bases.push((at.parse().ok()?, id_of(id)?)),
        ["line", at, key] => point.line.push((at.parse().ok()?, id_of(key)?)),
        ["file", path] => file = unhex(path)?,
        ["version", at, key, aside, entry, ref parents @ ..] => {
          let parents = parents.iter().map(|parent| ref_of(parent)).collect::<Option<Vec<Ref>>>()?;
          let step = Step { place: at.parse().ok()?, key: id_of(key)?, aside: aside == "aside", entry: entry_of(entry)?, parents };
          point.files.entry(file.clone()).or_default().steps.push(step);
        }
        ["in", commit, what] => point.files.entry(file.clone()).or_default().commits.push((id_of(commit)?, ref_of(what)?)),
        ["whole"] => whole = true,
        _ => return None,
      }
    }
    // One with no files and one that does not say are not the same.
    point.tree = tree?;
    // In order, as it is searched: a file somebody else wrote may say anything.
    let sorted =
      point.bases.is_sorted_by_key(|(at, _)| *at) && point.files.values().all(|all| all.steps.is_sorted_by_key(|step| step.place));
    (whole && sorted).then_some(point)
  }

  fn write(&self, root: &Path, key: &Key) -> Result<()> {
    let mut text = format!("nv take 2\ntree {}\nend {}\n", or_none(self.tree), self.end);
    text.extend(self.after.map(|key| format!("after {}\n", hex(&key))));
    text.extend(self.chain.iter().map(|id| format!("chain {}\n", hex(id))));
    text.extend(self.bases.iter().map(|(at, id)| format!("on {at} {}\n", hex(id))));
    text.extend(self.line.iter().map(|(at, key)| format!("line {at} {}\n", hex(key))));
    let mut files: Vec<_> = self.files.iter().collect();
    files.sort_by_key(|(path, _)| *path);
    for (path, versions) in files {
      text.push_str(&format!("file {}\n", hex(path)));
      for step in &versions.steps {
        let entry = step.entry.map_or("-".to_string(), |e| format!("{:o}:{}", e.mode, hex(&e.id)));
        let aside = if step.aside { "aside" } else { "-" };
        text.push_str(&format!("version {} {} {aside} {entry}", step.place, hex(&step.key)));
        text.extend(step.parents.iter().map(|parent| format!(" {}", said_of(parent))));
        text.push('\n');
      }
      text.extend(versions.commits.iter().map(|(commit, what)| format!("in {} {}\n", hex(commit), said_of(what))));
    }
    text.push_str("whole\n");
    // One that would not be read again is as if it were not there, and the next taking would meet
    // what this one brought.
    if text.len() as u64 > NOTE_UP_TO {
      return Err("what the other workspace has written and taken in since the last commit both have is more than can be noted (64 MB): have both on one commit first. Nothing was touched".to_string());
    }
    let file = point_file(root, key);
    let dir = file.parent().expect("in a directory");
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    crate::write_whole(&file, text)
  }

  /// The states this one leads to: what else is to be known for it.
  fn leads_to(&self) -> impl Iterator<Item = Key> + '_ {
    let of = |what: &Ref| if let Ref::State(key) = what { Some(*key) } else { None };
    let files = self.files.values().flat_map(move |versions| {
      versions.steps.iter().flat_map(|step| &step.parents).chain(versions.commits.iter().map(|(_, what)| what)).filter_map(of)
    });
    self.after.into_iter().chain(files)
  }

  /// The commits it names.
  fn commits(&self) -> impl Iterator<Item = Id> + '_ {
    let of = |what: &Ref| if let Ref::Commit(id) = what { Some(*id) } else { None };
    let files = self.files.values().flat_map(move |versions| {
      let steps = versions.steps.iter().flat_map(|step| &step.parents).filter_map(of);
      steps.chain(versions.commits.iter().flat_map(move |(commit, what)| [Some(*commit), of(what)].into_iter().flatten()))
    });
    self.bases.iter().map(|(_, id)| *id).chain(files)
  }
}

/// The first commit or state that both lines have, followed back along first parents from each,
/// a step of one and a step of the other: what it costs is how far apart the two are.
pub(crate) fn meet(store: &mut Store, a: Id, b: Id) -> Result<Option<Id>> {
  let (mut a, mut b) = (Some(a), Some(b));
  let (mut seen_a, mut seen_b) = (HashSet::new(), HashSet::new());
  while a.is_some() || b.is_some() {
    if let Some(id) = a {
      seen_a.insert(id);
      if seen_b.contains(&id) {
        return Ok(Some(id));
      }
      a = first_parent(store, &id)?;
    }
    if let Some(id) = b {
      seen_b.insert(id);
      if seen_a.contains(&id) {
        return Ok(Some(id));
      }
      b = first_parent(store, &id)?;
    }
  }
  Ok(None)
}

fn first_parent(store: &mut Store, id: &Id) -> Result<Option<Id>> {
  Ok(Commit::parents_of(store, id)?.first().copied())
}

/// The commits from `tip` down to `until`, both with them.
pub(crate) fn down_to(store: &mut Store, tip: Id, until: Id) -> Result<Vec<Id>> {
  let mut line = vec![tip];
  while *line.last().expect("not empty") != until {
    match first_parent(store, line.last().expect("not empty"))? {
      Some(parent) => line.push(parent),
      None => break,
    }
  }
  Ok(line)
}

/// The tree of a state, where one of the commits below it is known here: not worked out from the
/// first commit on, which would cost the history.
pub(crate) fn tree_at(store: &mut Store, id: &Id) -> Result<Option<Option<Id>>> {
  let mut at = Some(*id);
  for _ in 0..LINE_UP_TO {
    let Some(now) = at else { return root_of(store, id).map(Some) };
    if store.root_known(&now).is_some() {
      return root_of(store, id).map(Some);
    }
    if store.kind_of(&now)? != Some(Kind::Commit) {
      return Ok(None);
    }
    at = first_parent(store, &now)?;
  }
  Ok(None)
}

/// A workspace's log, as `Workspace::operations` reads it.
type Log = Vec<(u128, String, String)>;

/// Where a state is that this line of a log says (`states_of`).
pub(crate) fn place_of_line(at: usize) -> usize {
  2 * at + 1
}

/// Whether this line of a log says a state the workspace was at.
pub(crate) fn says_a_state(what: &str) -> bool {
  matches!(what, "snapshot" | "commit" | "restore" | "sync" | "fork")
}

/// The commit a repository of Git's is at, read as somebody else's files are.
pub(crate) fn git_head_of(root: &Path) -> Option<crate::store::GitOid> {
  let dir = std::fs::canonicalize(root.join(".git")).ok()?;
  // What a link in it leads to is read where that is in it too.
  let read = |name: &str| read_note(&std::fs::canonicalize(dir.join(name)).ok().filter(|file| file.starts_with(&dir))?);
  let head = read("HEAD")?;
  let oid = match head.trim().strip_prefix("ref: ") {
    None => head.trim().to_string(),
    // A branch of this repository by its name, and no file anywhere else.
    Some(name) if !name.starts_with("refs/") || Path::new(name).components().any(|part| !matches!(part, Component::Normal(_))) => {
      return None;
    }
    Some(name) => match read(name) {
      Some(oid) => oid.trim().to_string(),
      None => {
        let packed = read("packed-refs")?;
        packed.lines().find_map(|line| line.strip_suffix(name).and_then(|oid| oid.strip_suffix(' ')))?.to_string()
      }
    },
  };
  unhex(&oid).and_then(|bytes| bytes.try_into().ok())
}

/// A workspace of the two: its directory, its log, and the state of it that is asked about.
pub(crate) struct Side<'a> {
  pub ws: &'a Workspace,
  pub log: Log,
  pub state: Id,
  /// The commit Git is at there, where nv has not taken it in there and it is known here.
  pub git: Option<Id>,
}

/// The states a log says the workspace was at, each with its key, and which of them `state` is, the
/// last time. The line of the log numbered n is at 2n + 1. A state no line says (a commit made with
/// Git) is where it was last marked, or at the even place before what was recorded on top of it, or
/// after all there is.
fn states_of(store: &mut Store, side: &Side, taken: &[Event], private: &HashSet<Id>) -> Result<(Vec<State>, usize)> {
  let (log, state) = (&side.log, &side.state);
  // A checkpoint of a commit Git made is said by its mark, and by no line of its own.
  let own: HashSet<&str> = log.iter().filter(|(_, what, _)| says_a_state(what)).map(|(_, _, id)| id.as_str()).collect();
  let mut said: Vec<(usize, Id, &str, u128)> = Vec::new();
  for (at, (time, what, id)) in log.iter().enumerate() {
    let marked = what.starts_with("mark:") && !own.contains(id.as_str());
    if (says_a_state(what) || marked)
      && let Some(id) = id_of(id)
    {
      said.push((place_of_line(at), id, if marked { "commit" } else { what }, *time));
    }
  }
  if !said.iter().any(|(_, id, _, _)| id == state) {
    let mut on_top = HashSet::new();
    let mut at = side.ws.head;
    for _ in 0..LINE_UP_TO {
      let Some(id) = at.filter(|id| id != state) else { break };
      on_top.insert(id);
      at = first_parent(store, &id)?;
    }
    let on_it = at == Some(*state);
    let above = said.iter().rev().take_while(|(_, id, _, _)| on_it && on_top.contains(id)).count();
    let n = said.len() - above;
    let place = said.get(n).map_or(2 * log.len(), |(place, _, _, _)| place - 1);
    said.insert(n, (place, *state, "commit", 0));
  }
  // Where the workspace is and no line says so: moved by Git, or gone back to a state from before
  // commits made since, which is another on top of those, or its snapshots set aside.
  if let Some(head) = side.ws.head.filter(|head| said.last().is_some_and(|(at, id, _, _)| id != head && *at < 2 * log.len())) {
    said.push((2 * log.len(), head, "commit", 0));
  }
  // Where something was taken in at such a state, that is a state of the line for good.
  for event in taken.iter().filter(|event| event.at.is_multiple_of(2)) {
    if let Err(n) = said.binary_search_by_key(&event.at, |(place, _, _, _)| *place) {
      said.insert(n, (event.at, event.into, "commit", 0));
    }
  }
  // A state recorded on top of another than the last that was said, and than a commit made on top
  // of that: Git moved the workspace to another branch, or back, and no line says so.
  let mut unsaid = Vec::new();
  for n in 1..said.len() {
    let ((at, last, _, _), (place, id, what, _)) = (said[n - 1], said[n]);
    if what == "snapshot"
      && at + 1 < place
      && store.kind_of(&id)? == Some(Kind::Commit)
      && let Some(on) = first_parent(store, &id)?.filter(|on| *on != last)
    {
      let mut was = Some(last);
      while let Some(id) = was.filter(|id| private.contains(id)) {
        was = if store.kind_of(&id)? == Some(Kind::Commit) { first_parent(store, &id)? } else { None };
      }
      let made_since = match was {
        Some(was) => was != on && meet(store, on, was)? == Some(was),
        None => false,
      };
      if !made_since || private.contains(&on) {
        unsaid.push((n, (place - 1, on, "commit", 0)));
      }
    }
  }
  if !unsaid.is_empty() {
    let mut all = Vec::with_capacity(said.len() + unsaid.len());
    let mut unsaid = unsaid.into_iter().peekable();
    for (n, state) in said.into_iter().enumerate() {
      all.extend(unsaid.next_if(|(before, _)| *before == n).map(|(_, state)| state));
      all.push(state);
    }
    said = all;
  }
  let view = said.iter().rposition(|(_, id, _, _)| id == state).expect("put in");
  if let Some(git) = side.git.filter(|git| side.ws.base != Some(*git)) {
    said.push((2 * log.len() + 2, git, "commit", 0));
  }
  let hashed = |parts: &[&[u8]]| *blake3::hash(&parts.concat()).as_bytes();
  let mut seen: HashMap<Id, Key> = HashMap::new();
  let mut out = Vec::new();
  for (place, id, what, time) in said {
    let (restored, forked) = (what == "restore", what == "fork" && private.contains(&id));
    let first = seen.get(&id).copied();
    // A state recorded here is one in every fork made since, whose log begins with this one: by when
    // that was, and not by its id alone, which the same work of another within a second has too.
    let key = match first.is_none() && !restored && !forked && private.contains(&id) {
      true => hashed(&[&id, &time.to_le_bytes()]),
      false => hashed(&[&id, &time.to_le_bytes(), &place.to_le_bytes()]),
    };
    seen.entry(id).or_insert(key);
    out.push(State {
      place,
      id,
      key,
      time,
      restored,
      fork: what == "fork",
      commit: what == "commit",
      forked: forked.then(|| first.unwrap_or(id)),
      base: None,
      passed: Vec::new(),
    });
  }
  Ok((out, view))
}

/// When a commit was made, as it says.
fn made_at(rest: &[u8]) -> u64 {
  let line = rest.split(|b| *b == b'\n').find(|line| line.starts_with(b"committer ")).unwrap_or_default();
  let mut words = line.rsplit(|b| *b == b' ');
  words.nth(1).and_then(|time| std::str::from_utf8(time).ok()?.parse().ok()).unwrap_or(0)
}

/// The commits between two, the later first: those below the one and not below the other, neither
/// of the two among them. None where they are more than are worth looking at.
fn passed(store: &mut Store, was: Id, base: Id) -> Result<Vec<Id>> {
  let mut old: HashMap<Id, bool> = HashMap::from([(base, false), (was, true)]);
  let (mut out, mut next) = (Vec::new(), BinaryHeap::new());
  for id in [base, was] {
    if store.kind_of(&id)? != Some(Kind::Commit) {
      return Ok(out);
    }
    next.push((made_at(&Commit::told(store, &id)?.1), id));
  }
  let mut looked = 0;
  while next.iter().any(|(_, id)| !old[id])
    && let Some((_, id)) = next.pop()
  {
    looked += 1;
    if looked > COMMITS_OF_A_MOVE {
      return Ok(Vec::new());
    }
    if !old[&id] {
      out.push(id);
    }
    for parent in Commit::parents_of(store, &id)? {
      let below = old[&id];
      match old.get(&parent) {
        Some(true) => {}
        Some(false) if !below => {}
        _ if store.kind_of(&parent)? != Some(Kind::Commit) => {}
        _ => {
          old.insert(parent, below);
          next.push((made_at(&Commit::told(store, &parent)?.1), parent));
        }
      }
    }
  }
  out.retain(|id| !old[id] && *id != base);
  out.dedup();
  Ok(out)
}

/// Which of these commits are below which, found from the newest down to the oldest of them: what
/// it costs is how far apart they are. Of commits that are in no store, `chains` says it.
fn below(store: &mut Store, asked: &HashSet<Id>, chains: &[&[Id]]) -> Result<Below> {
  let mut parents: HashMap<Id, Vec<Id>> = HashMap::new();
  let mut next: BinaryHeap<(u64, Id)> = BinaryHeap::new();
  let mut told = |store: &mut Store, id: &Id, next: &mut BinaryHeap<(u64, Id)>| -> Result<bool> {
    if parents.contains_key(id) || store.kind_of(id)? != Some(Kind::Commit) {
      return Ok(false);
    }
    let (of, rest) = Commit::told(store, id)?;
    parents.insert(*id, of);
    next.push((made_at(&rest), *id));
    Ok(true)
  };
  let mut left = 0;
  for id in asked {
    left += told(store, id, &mut next)? as usize;
  }
  let mut looked = 0;
  while let Some((_, id)) = next.pop().filter(|_| left > 0 && looked < LINE_UP_TO) {
    looked += 1;
    left -= asked.contains(&id) as usize;
    for parent in Commit::parents_of(store, &id)? {
      told(store, &parent, &mut next)?;
    }
  }
  for link in chains.iter().flat_map(|chain| chain.windows(2)) {
    parents.entry(link[0]).or_insert_with(|| vec![link[1]]);
  }
  // From each, the next of those asked about that are below it.
  let mut nearest: HashMap<Id, Vec<Id>> = HashMap::new();
  for id in asked {
    let mut open = vec![*id];
    while let Some(at) = open.last().copied() {
      if nearest.contains_key(&at) {
        open.pop();
        continue;
      }
      let of = parents.get(&at).map_or(&[][..], |of| of);
      let missing: Vec<Id> = of.iter().filter(|parent| !asked.contains(*parent) && !nearest.contains_key(*parent)).copied().collect();
      if !missing.is_empty() && open.len() <= parents.len() {
        open.extend(missing);
        continue;
      }
      let mut found: Vec<Id> = Vec::new();
      for parent in of {
        let of_it = if asked.contains(parent) { vec![*parent] } else { nearest.get(parent).cloned().unwrap_or_default() };
        found.extend(of_it.into_iter().filter(|id| !found.contains(id)).collect::<Vec<_>>());
      }
      nearest.insert(at, found);
      open.pop();
    }
  }
  nearest.retain(|id, _| asked.contains(id));
  Ok(nearest)
}

/// What two workspaces have in common.
pub(crate) struct Between {
  known: Known,
  /// The last commit both have, and its tree.
  pub on: Id,
  tree: Option<Id>,
  /// The commits of the state asked about there, down to that one.
  above: HashSet<Id>,
  /// Paths where something taken in was put back since and not committed so: here, and there.
  pub undone: [HashSet<Vec<u8>>; 2],
}

impl Between {
  /// What `ours` and `theirs` have in common, both read from `store` (`Store::open_to_read`, with
  /// this workspace's own beside it); `None` where they have no commit in common.
  pub fn found(store: &mut Store, ours: Side, theirs: Side) -> Result<Option<Between>> {
    let Some(mut on) = meet(store, ours.state, theirs.state)? else { return Ok(None) };
    // Where they met at a state not committed, a fork of one: what they have for certain is the
    // commit it stands on.
    let mut private: HashSet<Id> = HashSet::new();
    let bases = [ours.ws.base, theirs.ws.base];
    for (side, base) in [&ours, &theirs].into_iter().zip(bases) {
      let said = |kinds: &[&str]| -> HashSet<Id> {
        side.log.iter().filter(|(_, what, _)| kinds.contains(&what.as_str())).filter_map(|(_, _, id)| id_of(id)).collect()
      };
      private.extend(said(&["snapshot"]));
      // Going back to a state from before a commit records it on top of that commit, and says only
      // that it went back: private as well, unless it is a commit it went back to.
      let mut back = said(&["restore"]);
      back.retain(|id| store.git_of(id).is_none());
      for id in said(&["commit", "sync", "fork"]) {
        back.remove(&id);
      }
      // What the commit it stands on is on top of is a commit, however far below what both have.
      for id in back {
        if base.map_or(Ok(None), |base| meet(store, base, id))? != Some(id) {
          private.insert(id);
        }
      }
    }
    while private.contains(&on) {
      match first_parent(store, &on)? {
        Some(parent) => on = parent,
        None => break,
      }
    }
    let above = down_to(store, theirs.state, on)?.into_iter().filter(|id| !private.contains(id)).collect();
    let tree = root_of(store, &on)?;

    let sides = [ours, theirs];
    let taken = [events(&sides[0].ws.root), events(&sides[1].ws.root)];
    let points = points_of(&sides, &taken);
    let mut placed: HashMap<Key, (Key, usize)> = HashMap::new();
    for (key, point) in &points {
      placed.insert(*key, (*key, point.end));
    }
    for (key, point) in &points {
      for (at, before) in &point.line {
        placed.entry(*before).or_insert((*key, *at));
      }
    }
    let mut named: HashSet<Key> = taken.iter().flatten().map(|event| event.key).collect();
    named.extend(points.iter().flat_map(|(key, point)| point.leads_to().chain([*key])));
    let mut lives = Vec::new();
    for (side, taken) in sides.iter().zip(taken) {
      lives.push(live(store, side, taken, &private, &named, on)?);
    }
    let lives: [Live; 2] = lives.try_into().ok().expect("two");

    let mut asked: HashSet<Id> = HashSet::from([on]);
    for state in lives.iter().flat_map(|live| &live.states) {
      asked.extend(state.base.iter().chain(&state.passed));
    }
    asked.extend(points.values().flat_map(|point| point.commits()));
    let chains: Vec<&[Id]> = points.values().map(|point| &point.chain[..]).collect();
    let below = below(store, &asked, &chains)?;
    // A state of a third workspace is in neither store, but where a fork's store is the same files
    // under a second name: its tree is, copied with the note of it (`keep_theirs`).
    let mut trees: HashMap<Id, Option<Option<Id>>> = HashMap::new();
    for event in lives.iter().flat_map(|live| live.events.values().flatten()) {
      if let Some(point) = points.get(&event.key)
        && store.kind_of(&event.state)?.is_none()
        && point.tree.is_none_or(|tree| store.contains(&tree))
      {
        trees.insert(event.state, Some(point.tree));
      }
    }
    let known = Known { lives, points, placed, below, trees: RefCell::new(trees) };
    Ok(Some(Between { known, on, tree, above, undone: Default::default() }))
  }

  /// The versions of a file the two are merged from.
  pub fn at(&mut self, store: &mut Store, path: &[u8]) -> Result<Bases> {
    let on = in_tree(store, self.tree, path)?;
    let mut graph = Graph::of(&self.known, store, path);
    let [Some(ours), Some(theirs)] = graph.both()? else { return Ok(Bases { first: on, rest: Vec::new() }) };
    for side in 0..2 {
      if graph.undone(side, [ours, theirs]) {
        self.undone[side].insert(path.to_vec());
      }
    }
    graph.bases(ours, theirs, on, 0)
  }

  /// What of a change to a file may be made here (`warrant`): `bytes` where no store has what the
  /// file comes to be.
  pub fn warrant(
    &self,
    store: &mut Store,
    path: &[u8],
    ours: Option<Entry>,
    becomes: Option<Entry>,
    bytes: Option<&[u8]>,
  ) -> Result<Warrant> {
    crate::warrant::asked(&self.known, store, (self.on, self.tree), path, ours, becomes, bytes)
  }

  /// What a file comes to be without what its own writer took out again.
  pub fn withdrawn(
    &self,
    store: &mut Store,
    path: &[u8],
    both: [Option<Entry>; 2],
    becomes: Option<Entry>,
    bytes: Option<&[u8]>,
  ) -> Result<Option<crate::warrant::Made>> {
    crate::warrant::withdrawn(&self.known, store, (self.on, self.tree), path, both, becomes, bytes)
  }

  /// The file in the last commit both have.
  pub fn in_common(&self, store: &mut Store, path: &[u8]) -> Result<Option<Entry>> {
    in_tree(store, self.tree, path)
  }

  /// Which of the two went on from what the other still has, byte for byte: said where they are not
  /// to be merged. It came by a way that nothing says, as through a third workspace and Git.
  pub fn went_on(&self, store: &mut Store, path: &[u8], ours: Option<Entry>, theirs: Option<Entry>) -> Result<Option<usize>> {
    let on = in_tree(store, self.tree, path)?;
    let mut graph = Graph::of(&self.known, store, path);
    graph.both()?;
    for (side, old, now) in [(0, theirs, ours), (1, ours, theirs)] {
      if graph.made_of(side, old, now, on)? {
        return Ok(Some(side));
      }
    }
    Ok(None)
  }

  /// Whether the state asked about there stands on this commit, above the last both have.
  pub fn is_above(&self, id: &Id) -> bool {
    self.above.contains(id)
  }

  /// The key of the state asked about there.
  pub fn their_key(&self) -> Key {
    let live = &self.known.lives[1];
    live.states[live.view].key
  }

  /// Where in this workspace's log the state here is.
  pub fn our_place(&self) -> usize {
    let live = &self.known.lives[0];
    live.states[live.view].place
  }

  /// Keep, in this workspace's notes and its store, what is known of the state of theirs that is
  /// about to be taken in, and of what that state had taken in itself: it is asked about when the
  /// other workspace may be gone.
  pub fn keep_theirs(&self, reader: &mut Store, store: &mut Store, ws: &Workspace) -> Result<()> {
    let known = &self.known;
    let live = &known.lives[1];
    let state = &live.states[live.view];
    let tree = tree_at(reader, &state.id)?.ok_or("the tree of the checkpoint is not to be had")?;
    let before = &live.states[..live.view];
    // Only what is not said by the last point of the same workspace.
    let after = before.iter().rev().find_map(|state| Point::read(&ws.root, &state.key).filter(|p| p.end == state.place).map(|_| state));
    let new = |place: usize| after.is_none_or(|after| place > after.place);
    let line = before.iter().filter(|state| new(state.place)).map(|state| (state.place, state.key)).collect();
    let mut bases: Vec<(usize, Id)> = Vec::new();
    for state in before.iter().chain([state]) {
      if let Some(base) = state.base.filter(|base| bases.last().is_none_or(|(_, last)| last != base)) {
        bases.push((state.place, base));
      }
    }
    let chain = match state.base {
      Some(base) => down_to(reader, base, self.on)?,
      None => Vec::new(),
    };
    // What it had taken in itself, and what that leads to.
    let taken = live.events.iter().filter(|(at, _)| **at <= live.view).flat_map(|(_, events)| events.iter().map(|event| event.key));
    let mut others: Vec<Key> = Vec::new();
    let (mut next, mut seen): (Vec<Key>, HashSet<Key>) = (taken.collect(), HashSet::new());
    let mut paths: HashSet<Vec<u8>> = live.changed.keys().cloned().collect();
    while let Some(key) = next.pop() {
      if !seen.insert(key) {
        continue;
      }
      if known.lives[0].at.contains_key(&key) {
        paths.extend(known.lives[0].changed.keys().cloned());
      }
      if let Some(point) = known.points.get(&key).or_else(|| known.points.get(&known.placed.get(&key)?.0)) {
        paths.extend(point.files.keys().cloned());
        next.extend(point.leads_to());
        if known.points.contains_key(&key) {
          others.push(key);
        }
      }
    }
    let mut files: HashMap<Vec<u8>, Versions> = HashMap::new();
    for path in paths {
      if let Some(mut versions) = Graph::of(known, reader, &path).made(1)? {
        versions.steps.retain(|step| new(step.place));
        files.insert(path, versions);
      }
    }
    let point = Point { tree, end: state.place, line, after: after.map(|state| state.key), chain, bases, size: 0, files };
    // The trees before what names them.
    copy_tree(reader, store, self.tree, tree)?;
    others.retain(|key| !point_file(&ws.root, key).exists());
    for other in others.iter().map(|key| &known.points[key]) {
      if other.tree.is_none_or(|tree| reader.contains(&tree)) {
        copy_tree(reader, store, self.tree, other.tree)?;
      }
    }
    store.flush()?;
    for key in &others {
      known.points[key].write(&ws.root, key)?;
    }
    point.write(&ws.root, &state.key)
  }
}

/// The points both sides' takings lead to, from the notes of either.
fn points_of(sides: &[Side; 2], taken: &[Vec<Event>; 2]) -> HashMap<Key, Point> {
  let mut points: HashMap<Key, Point> = HashMap::new();
  let mut next: VecDeque<Key> = taken.iter().flat_map(|events| events.iter().rev().map(|event| event.key)).collect();
  let mut asked: HashSet<Key> = HashSet::new();
  let mut size = 0;
  while let Some(key) = next.pop_front() {
    if !asked.insert(key) || points.len() >= POINTS_UP_TO || size > NOTE_UP_TO as usize {
      continue;
    }
    if let Some(point) = sides.iter().find_map(|side| Point::read(&side.ws.root, &key)) {
      size += point.size;
      next.extend(point.leads_to());
      points.insert(key, point);
    }
  }
  points
}

/// A workspace as it is now, back to where something of it is asked about: the last commit both
/// have, and what either took in.
fn live(store: &mut Store, side: &Side, taken: Vec<Event>, private: &HashSet<Id>, named: &HashSet<Key>, on: Id) -> Result<Live> {
  let (mut states, view) = states_of(store, side, &taken, private)?;
  let mut bases: HashMap<Id, Option<Id>> = HashMap::new();
  for state in &mut states {
    let (mut at, mut passed) = (Some(state.id), Vec::new());
    let base = loop {
      let Some(id) = at else { break None };
      if let Some(known) = bases.get(&id) {
        break *known;
      }
      if !private.contains(&id) {
        break Some(id);
      }
      passed.push(id);
      at = if store.kind_of(&id)? == Some(Kind::Commit) { first_parent(store, &id)? } else { None };
    };
    bases.extend(passed.into_iter().map(|id| (id, base)));
    state.base = base;
  }
  // Going back leaves the workspace on the commit it was on, whatever the state gone back to stands
  // on: unless that is a later commit, which it was moved to before with nothing said.
  for at in (1..states.len()).filter(|at| states[*at].restored).collect::<Vec<_>>() {
    let (before, id) = (states[at - 1].base, states[at].id);
    let later = match before.filter(|before| *before != id && !private.contains(&id)) {
      Some(before) => meet(store, before, id)? == Some(before),
      None => false,
    };
    states[at].base = if later { Some(id) } else { before };
  }
  let place = |event: &Event| states.binary_search_by_key(&event.at, |state| state.place).ok();
  let first_on = states.iter().position(|state| state.base == Some(on)).unwrap_or(0);
  let first_named = states.iter().position(|state| named.contains(&state.key)).unwrap_or(usize::MAX);
  let first_taken = taken.iter().filter_map(place).min().unwrap_or(usize::MAX);
  // With the state before the first that counts, which says what that one changed: but for the
  // commit both have, which nothing is asked of before. (Before a first commit there is no file, and
  // it changed them all.)
  let first = first_on.min(first_named).min(first_taken).min(view);
  let first = if first == first_on && states[first].id == on { first } else { first.saturating_sub(1) };
  let from = first.max(states.len().saturating_sub(STATES_UP_TO)).min(view);
  let mut events: HashMap<usize, Vec<Event>> = HashMap::new();
  for event in taken {
    if let Some(at) = place(&event).and_then(|at| at.checked_sub(from)) {
      events.entry(at).or_default().push(event);
    }
  }
  states.drain(..from);

  let mut changed: HashMap<Vec<u8>, Vec<At>> = HashMap::new();
  let mut moved: HashMap<Vec<u8>, Vec<At>> = HashMap::new();
  let mut passed_over = HashMap::new();
  let files = |store: &mut Store, a: Option<Id>, b: Option<Id>| -> Result<Vec<crate::manifest::Change>> {
    let changes = diff_within(store, a, b, &HashSet::new(), PATHS_UP_TO)?;
    expand(store, a, &changes)
  };
  let tree = |store: &mut Store, id: Option<Id>| -> Result<Option<Option<Id>>> {
    match id {
      Some(id) if store.kind_of(&id)? == Some(Kind::Commit) => tree_at(store, &id),
      Some(_) => Ok(None),
      None => Ok(Some(None)),
    }
  };
  // The last state whose files are known.
  let mut last: Option<Id> = None;
  for at in 0..states.len() {
    let (id, base) = (states[at].id, states[at].base);
    let before = at.checked_sub(1).map(|at| (states[at].id, states[at].base));
    let own = base != Some(id) && !states[at].restored && before.is_some_and(|(before, _)| last == Some(before));
    let commit = if own && store.kind_of(&id)? == Some(Kind::Commit) { Some(Commit::load(store, &id)?) } else { None };
    match commit
      .filter(|commit| commit.parents.first() == last.as_ref() && commit.changes.iter().all(|(_, e)| e.is_none_or(|e| !e.is_dir())))
    {
      Some(commit) => {
        // A directory that went says so of itself alone.
        let changes = match commit.changes.iter().any(|(_, entry)| entry.is_none()) {
          true => {
            let was = tree(store, last)?.flatten();
            expand(store, was, &commit.changes)?
          }
          false => commit.changes,
        };
        for (path, entry) in changes {
          changed.entry(path).or_default().push((at, entry));
        }
        last = Some(id);
      }
      None => {
        let was = if last.is_some() { last } else { base };
        if let (Some(was), Some(now)) = (tree(store, was)?, tree(store, Some(id))?) {
          for (path, entry) in files(store, was, now)? {
            changed.entry(path).or_default().push((at, entry));
          }
          last = Some(id);
        }
      }
    }
    let Some((_, was)) = before.filter(|(_, was)| *was != base) else { continue };
    if let (Some(from), Some(to)) = (tree(store, was)?, tree(store, base)?) {
      for (path, entry) in files(store, from, to)? {
        moved.entry(path).or_default().push((at, entry));
      }
    }
    if let (Some(was), Some(base)) = (was, base) {
      states[at].passed = passed(store, was, base)?;
    }
    for id in &states[at].passed {
      for (path, _) in Commit::load(store, id)?.changes {
        let all: &mut Vec<usize> = passed_over.entry(path).or_default();
        if all.last() != Some(&at) {
          all.push(at);
        }
      }
    }
  }
  let at = states.iter().enumerate().map(|(at, state)| (state.key, at)).collect();
  let whose = hex(std::os::unix::ffi::OsStrExt::as_bytes(side.ws.root.as_os_str()));
  Ok(Live { whose, states, cut: from > 0, at, events, changed, moved, passed_over, view: view - from })
}

/// The versions of a file two others are merged from (`Between::at`).
pub(crate) struct Bases {
  pub first: Option<Entry>,
  pub rest: Vec<(Option<Entry>, Bases)>,
}

/// The files that differ between two trees.
pub(crate) fn paths_between(store: &mut Store, a: Option<Id>, b: Option<Id>) -> Result<Vec<Vec<u8>>> {
  let changes = diff_within(store, a, b, &HashSet::new(), PATHS_UP_TO)?;
  Ok(expand(store, a, &changes)?.into_iter().map(|(path, _)| path).collect())
}

/// Copy a tree of another store into this one, with all that is below it and not here: what is
/// below a directory first, so that one that is here is here whole.
fn copy_tree(from: &mut Store, into: &mut Store, near: Option<Id>, tree: Option<Id>) -> Result<()> {
  fn go(from: &mut Store, into: &mut Store, near: Option<Id>, tree: Id, deep: usize) -> Result<()> {
    if into.contains(&tree) {
      return Ok(());
    }
    if deep > crate::manifest::MAX_PATH {
      return Err("a tree is deeper than a path may be long".to_string());
    }
    let beside = match near {
      Some(near) => Some(from.dir(&near)?),
      None => None,
    };
    let dir = from.dir(&tree)?;
    for (name, entry) in dir.iter() {
      let was = beside.as_ref().and_then(|dir| dir.get(name)).copied();
      if entry.is_dir() {
        go(from, into, was.filter(Entry::is_dir).map(|e| e.id), entry.id, deep + 1)?;
      } else if entry.mode != crate::manifest::MODE_GITLINK && !into.contains(&entry.id) {
        copy_content(from, into, &entry.id, was.filter(|e| !e.is_dir()).map(|e| e.id))?;
      }
    }
    let bytes = from.get(&tree)?.ok_or_else(|| format!("tree {} is not in the store", hex(&tree)))?;
    into.put(Kind::Tree, &bytes, near).map(|_| ())
  }
  tree.map_or(Ok(()), |tree| go(from, into, near, tree, 0))
}

/// Copy a content of another store into this one, where it is one.
pub(crate) fn copy_content(from: &mut Store, into: &mut Store, id: &Id, near: Option<Id>) -> Result<()> {
  if into.contains(id) {
    return Ok(());
  }
  if from.kind_of(id)? != Some(Kind::Blob) {
    return Err(format!("{} is named as the content of a file and is none", hex(id)));
  }
  let bytes = from.get(id)?.ok_or_else(|| format!("the content {} is missing", hex(id)))?;
  into.put(Kind::Blob, &bytes, near).map(|_| ())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn directory(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nv-taken-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
  }

  /// A note whose tree is not to be read is none: taken for a state of no files, everything in it was
  /// removed there.
  #[test]
  fn a_point_with_no_tree_to_be_read_is_none() {
    let root = directory("tree");
    let key = [7; 32];
    let write = |tree: &str| {
      std::fs::create_dir_all(root.join(META).join("takings")).unwrap();
      std::fs::write(point_file(&root, &key), format!("nv take 2\n{tree}end 1\nwhole\n")).unwrap();
      Point::read(&root, &key).map(|point| point.tree)
    };
    let id = [9; 32];
    assert_eq!(write(&format!("tree {}\n", hex(&id))), Some(Some(id)));
    assert_eq!(write("tree -\n"), Some(None));
    assert_eq!(write("tree 0123\n"), None);
    assert_eq!(write(""), None);
    std::fs::remove_dir_all(root).unwrap();
  }

  /// Where Git is at in another repository is a branch of it, by its name: `HEAD` leads to no file
  /// elsewhere.
  #[test]
  fn a_head_that_leads_out_of_the_repository_is_not_followed() {
    let root = directory("head");
    std::fs::create_dir_all(root.join(".git/refs/heads")).unwrap();
    let oid = "1234567890123456789012345678901234567890";
    std::fs::write(root.join("outside"), oid).unwrap();
    std::fs::write(root.join(".git/refs/heads/main"), oid).unwrap();
    let at = |head: &str| {
      std::fs::write(root.join(".git/HEAD"), head).unwrap();
      git_head_of(&root).is_some()
    };
    assert!(at("ref: refs/heads/main\n") && at(oid));
    for head in ["ref: ../outside\n", "ref: refs/../../outside\n", &format!("ref: {}\n", root.join("outside").display())] {
      assert!(!at(head), "{head}");
    }
    // Nor does a link in place of the branch, of the directory it is in, or of `HEAD`.
    let (git, link) = (root.join(".git"), |to: &str, from: &Path| std::os::unix::fs::symlink(to, from).unwrap());
    std::fs::create_dir_all(root.join("heads")).unwrap();
    std::fs::write(root.join("heads/x"), oid).unwrap();
    link("../../../outside", &git.join("refs/heads/file"));
    link("../../../heads", &git.join("refs/heads/dir"));
    link("main", &git.join("refs/heads/same"));
    assert!(!at("ref: refs/heads/file\n") && !at("ref: refs/heads/dir/x\n") && at("ref: refs/heads/same\n"));
    std::fs::remove_file(git.join("HEAD")).unwrap();
    link("../outside", &git.join("HEAD"));
    assert_eq!(git_head_of(&root), None);
    std::fs::remove_dir_all(root).unwrap();
  }
}
