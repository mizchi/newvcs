//! What two workspaces have of each other, so that what one takes in of the other (`nv take`) is
//! merged from what both have and not from the commit both began at.
//!
//! Nothing taken in is a commit, so nothing in the history says it. Each workspace notes the
//! states it took in (`Event`), and for each what that state had in it (`Point`): the states its
//! workspace had recorded by then, and what that workspace had taken in itself. The states both
//! sides have are then found as Git finds merge bases, through any number of workspaces, by the
//! states' ids: a directory removed and made again, or moved, is nobody else for it.
//!
//! What was taken in and is there no more is asked of the files, path by path (`undone`): a
//! `git reset --hard`, a `git stash` or a `git checkout -- <file>` says nothing to nv, and taking
//! what it undid for something still here would lose it on both sides.

use crate::commit::{Commit, root_of};
use crate::manifest::{Entry, diff_within, expand, lookup};
use crate::store::{Kind, Store, open_regular};
use crate::workspace::{META, Workspace};
use crate::{Id, Result, hex, textdiff, unhex};
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// Which state, and which time a workspace was at it: gone back to, a state is one with other
/// states before it than it had the first time. The first time it is the state's id.
pub(crate) type Key = Id;

/// How much of what somebody else wrote is read of one file, and of how many files.
const NOTE_UP_TO: u64 = 64 << 20;
const POINTS_UP_TO: usize = 512;
/// How many states of its line a point says: older ones are met by the commit both have.
const STATES_OF_A_POINT: usize = 4096;
/// How many commits are gone back over to find what two lines have in common of a state noted.
const LINE_UP_TO: usize = 1 << 16;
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

/// From where in a log something was undone, and to where, where it was there again: `usize::MAX`
/// where it was not.
type Spans = Vec<(usize, usize)>;

/// A state of another workspace, with what it had in it.
struct Point {
  state: Id,
  tree: Option<Id>,
  /// Where in its workspace's log it is, and the states before it there.
  end: usize,
  line: Vec<(usize, Key)>,
  /// The point of the same workspace whose line this one's goes on from.
  after: Option<Key>,
  /// The commits below it, down to the last that its workspace had in common with the one it was
  /// taken into.
  chain: Vec<Id>,
  /// What its workspace had taken in by then: the key, from where in the log it was there, and the
  /// paths where it was undone since, with from where to where.
  events: Vec<(Key, usize, HashMap<Vec<u8>, Spans>)>,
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

fn read_up_to(path: &Path, most: u64) -> Option<String> {
  let mut text = String::new();
  let read = open_regular(path).ok()?.take(most + 1).read_to_string(&mut text).ok()?;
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

/// Note one more, last.
pub(crate) fn note(ws: &Workspace, event: Event) -> Result<()> {
  let mut all = events(&ws.root);
  if all.iter().any(|e| e.key == event.key && e.into == event.into) {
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
      led_to.extend(point.after.into_iter().chain(point.events.iter().map(|(key, _, _)| *key)).filter(|key| known.insert(*key)));
    }
    next += 1;
  }
  let keep: HashSet<String> = led_to.iter().take(POINTS_UP_TO).map(|key| hex(key)).collect();
  for entry in std::fs::read_dir(ws.root.join(META).join("takings")).into_iter().flatten().flatten() {
    if entry.file_name().to_str().is_some_and(|name| name.len() == 64 && !keep.contains(name)) {
      let _ = std::fs::remove_file(entry.path());
    }
  }
  Ok(())
}

impl Point {
  fn read(root: &Path, key: &Key) -> Option<Point> {
    let text = read_up_to(&point_file(root, key), NOTE_UP_TO)?;
    let mut lines = text.lines();
    if lines.next() != Some("nv take 1") {
      return None;
    }
    let mut point = Point { state: *key, tree: None, end: 0, line: Vec::new(), after: None, chain: Vec::new(), events: Vec::new() };
    let mut whole = false;
    for line in lines {
      let fields: Vec<&str> = line.split(' ').collect();
      match fields[..] {
        ["state", id] => point.state = id_of(id)?,
        ["tree", id] => point.tree = id_of(id),
        ["end", at] => point.end = at.parse().ok()?,
        ["after", key] => point.after = Some(id_of(key)?),
        ["chain", id] => point.chain.push(id_of(id)?),
        ["line", at, key] => point.line.push((at.parse().ok()?, id_of(key)?)),
        ["event", key, at] => point.events.push((id_of(key)?, at.parse().ok()?, HashMap::new())),
        ["undone", from, to, path] => {
          let spans = point.events.last_mut()?.2.entry(unhex(path)?).or_default();
          spans.push((from.parse().ok()?, to.parse().ok()?));
        }
        ["whole"] => whole = true,
        _ => return None,
      }
    }
    // In order, as it is searched: a file somebody else wrote may say anything.
    (whole && point.line.is_sorted_by(|a, b| a.0 < b.0)).then_some(point)
  }

  fn write(&self, root: &Path, key: &Key) -> Result<()> {
    let mut text = format!("nv take 1\nstate {}\ntree {}\nend {}\n", hex(&self.state), or_none(self.tree), self.end);
    text.extend(self.after.map(|key| format!("after {}\n", hex(&key))));
    text.extend(self.chain.iter().map(|id| format!("chain {}\n", hex(id))));
    text.extend(self.line.iter().map(|(at, key)| format!("line {at} {}\n", hex(key))));
    for (key, at, undone) in &self.events {
      text.push_str(&format!("event {} {at}\n", hex(key)));
      let mut undone: Vec<_> = undone.iter().collect();
      undone.sort();
      for (path, spans) in undone {
        text.extend(spans.iter().map(|(from, to)| format!("undone {from} {to} {}\n", hex(path))));
      }
    }
    text.push_str("whole\n");
    // One that would not be read again is as if it were not there, and the next taking would meet
    // what this one brought.
    if text.len() as u64 > NOTE_UP_TO {
      return Err("what the other workspace took in and put back since is more than can be noted (64 MB). Nothing was touched".to_string());
    }
    let file = point_file(root, key);
    let dir = file.parent().expect("in a directory");
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    crate::write_whole(&file, text)
  }
}

/// What a workspace recorded and where it went: when, what, and the state.
type Log = Vec<(u128, String, String)>;

/// Where a state is that this line of a log says (`line_to`).
pub(crate) fn place_of_line(at: usize) -> usize {
  2 * at + 1
}

/// Whether this line of a log says a state the workspace was at.
fn says_a_state(what: &str) -> bool {
  matches!(what, "snapshot" | "commit" | "restore" | "sync" | "fork")
}

/// Of a taking: what was taken, what was here before it, what that came to here, and what the commit
/// had that it came onto.
#[derive(Clone, Copy)]
struct Trees {
  taken: Option<Id>,
  before: Option<Id>,
  into: Option<Id>,
  onto: Option<Id>,
}

/// A file as a state of a log has it: which state (as `Live::states` numbers them), and the file.
type At = (usize, Option<Entry>);

/// By path the states that say they changed it, and those to be looked at for any.
type Changed = (HashMap<Vec<u8>, Vec<usize>>, Vec<usize>);

/// One workspace of the two, as it is now: its log, and what of the states in it is asked about.
struct Live {
  /// The state it is at, or the one taken of it.
  state: Id,
  /// The states of its log up to that one, with what the log calls them.
  states: Vec<(usize, Id, String)>,
  events: Vec<Taken>,
  /// The published commits below the state, down to the last both have.
  commits: Vec<Id>,
  undone: HashMap<(usize, Vec<u8>), Rc<Spans>>,
  /// The files of its states, by path, where they changed.
  files: HashMap<Vec<u8>, Rc<Vec<At>>>,
  /// Where each path changed, by what the states say they changed, and the states that say it of
  /// another than the one before them.
  changed: Option<Changed>,
}

/// A taking, or a fork of work not committed, which is one too: with the trees to tell by whether
/// what came in is still there.
struct Taken {
  key: Key,
  /// Where in the log the first state is that has it, and where the look for its undoing starts.
  at: usize,
  since: usize,
  /// The trees to tell by, or that they are not known.
  trees: Option<Trees>,
  from: Option<Id>,
  /// The workspace went back below the last commit both had then.
  gone: bool,
}

/// A line of states and what came into it: a workspace of the two, or a point.
struct Node {
  key: Key,
  state: Id,
  end: usize,
  line: Vec<(usize, Key)>,
  places: HashMap<Key, usize>,
  live: Option<Live>,
  point: Option<Point>,
}

/// A state in a line: the node, and where.
type View = (usize, usize);

/// A state in a line with its tree.
type Known = (View, Option<Id>);

/// What two workspaces have in common.
pub(crate) struct Between {
  nodes: Vec<Node>,
  by_key: HashMap<Key, usize>,
  /// The last commit both have, and its tree.
  pub on: Id,
  tree: Option<Id>,
  /// The published commits of each line down to that one, that one with them. Not the states in
  /// between: the same work recorded in the same second is one state in two workspaces, and stands
  /// below what only one of them recorded next.
  lines: [HashSet<Id>; 2],
  /// For each node that leads to states both have, where those are, last first.
  common: Vec<(View, Vec<usize>)>,
  usable: HashMap<Key, Option<Option<Id>>>,
  /// The latest states two have, where nothing was undone at the path asked about.
  latest: HashMap<(View, View), Vec<Known>>,
  /// The paths where a point says something was undone.
  undone_in_points: HashSet<Vec<u8>>,
  /// Paths where something taken in was undone since and not committed so: here, and there.
  pub undone: [HashSet<Vec<u8>>; 2],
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
fn tree_at(store: &mut Store, id: &Id) -> Result<Option<Option<Id>>> {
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

/// The states a log says the workspace was at, each with its key, up to where `state` last is in it.
/// The line of the log numbered n is at 2n + 1. A state no line says (a commit made with Git) is
/// where it was last marked, or at the even place before what was recorded on top of it, or after
/// all there is.
struct Line {
  states: Vec<(usize, Id, String)>,
  line: Vec<(usize, Key)>,
  key: Key,
  end: usize,
}

fn line_to(store: &mut Store, log: &Log, state: &Id, head: Option<Id>) -> Result<Line> {
  // A checkpoint of a commit Git made is said by its mark, and by no line of its own.
  let own: HashSet<&str> = log.iter().filter(|(_, what, _)| says_a_state(what)).map(|(_, _, id)| id.as_str()).collect();
  let said = log.iter().enumerate().filter_map(|(at, (_, what, id))| {
    let marked = || what.starts_with("mark:") && !own.contains(id.as_str());
    Some((at, if says_a_state(what) { what.as_str() } else { marked().then_some("commit")? }, id))
  });
  let said: Vec<(usize, Id, &str)> = said.filter_map(|(at, what, id)| Some((place_of_line(at), id_of(id)?, what))).collect();
  let end = match said.iter().rfind(|(_, id, _)| id == state) {
    Some((at, _, _)) => *at,
    None => {
      let mut on_top = HashSet::new();
      let mut at = head;
      for _ in 0..LINE_UP_TO {
        let Some(id) = at.filter(|id| id != state) else { break };
        on_top.insert(id);
        at = first_parent(store, &id)?;
      }
      let on_it = at == Some(*state);
      said.iter().rev().take_while(|(_, id, _)| on_it && on_top.contains(id)).last().map_or(2 * log.len(), |(at, _, _)| at - 1)
    }
  };
  let mut times: HashMap<Id, u64> = HashMap::new();
  let mut out = Line { states: Vec::new(), line: Vec::new(), key: *state, end };
  let logged = said.iter().any(|(at, _, _)| *at == end);
  for (at, id, what) in said.into_iter().filter(|(at, _, _)| *at <= end).chain((!logged).then_some((end, *state, ""))) {
    let time = times.entry(id).or_default();
    *time += (what == "restore") as u64;
    out.key = if *time == 0 { id } else { *blake3::hash(&[&id[..], &time.to_le_bytes()].concat()).as_bytes() };
    out.states.push((at, id, what.to_string()));
    out.line.push((at, out.key));
  }
  Ok(out)
}

/// A workspace of the two: its directory, its log, and the state of it that is asked about.
pub(crate) struct Side<'a> {
  pub ws: &'a Workspace,
  pub log: Log,
  pub state: Id,
}

impl Between {
  /// What `ours` and `theirs` have in common, both read from `store` (`Store::open_to_read`, with
  /// this workspace's own beside it); `None` where they have no commit in common.
  pub fn found(store: &mut Store, ours: Side, theirs: Side) -> Result<Option<Between>> {
    let Some(mut on) = meet(store, ours.state, theirs.state)? else { return Ok(None) };
    // Where they met at a state not committed, a fork of one: what they have for certain is the
    // commit it stands on.
    let mut snapshots: HashSet<Id> = HashSet::new();
    let bases = [ours.ws.base, theirs.ws.base];
    let last = match bases {
      [Some(a), Some(b)] => meet(store, a, b)?,
      _ => None,
    };
    for (side, base) in [&ours, &theirs].into_iter().zip(bases) {
      let said = |kinds: &[&str]| -> HashSet<Id> {
        side.log.iter().filter(|(_, what, _)| kinds.contains(&what.as_str())).filter_map(|(_, _, id)| id_of(id)).collect()
      };
      snapshots.extend(said(&["snapshot"]));
      // Going back to a state from before a commit records it on top of that commit, and says only
      // that it went back: private as well, unless it is a commit it went back to.
      let mut back = said(&["restore"]);
      back.retain(|id| store.git_of(id).is_none());
      for id in said(&["commit", "sync", "fork"]) {
        back.remove(&id);
      }
      if let (Some(base), false) = (base, back.is_empty()) {
        for id in down_to(store, base, last.unwrap_or(base))? {
          back.remove(&id);
        }
      }
      snapshots.extend(back);
    }
    while snapshots.contains(&on) {
      match first_parent(store, &on)? {
        Some(parent) => on = parent,
        None => break,
      }
    }
    let lines = [down_to(store, ours.state, on)?, down_to(store, theirs.state, on)?];
    let published = |line: &[Id]| line.iter().filter(|id| !snapshots.contains(*id)).copied().collect();
    let mut between = Between {
      nodes: Vec::new(),
      by_key: HashMap::new(),
      on,
      tree: root_of(store, &on)?,
      lines: [published(&lines[0]), published(&lines[1])],
      common: Vec::new(),
      usable: HashMap::new(),
      latest: HashMap::new(),
      undone_in_points: HashSet::new(),
      undone: Default::default(),
    };
    let roots = [ours.ws.root.clone(), theirs.ws.root.clone()];
    for (side, line) in [ours, theirs].into_iter().zip(&lines) {
      let node = between.live(store, side, line, &snapshots)?;
      between.nodes.push(node);
    }
    between.read_points(&roots);
    between.find_common(store)?;
    Ok(Some(between))
  }

  fn live(&self, store: &mut Store, side: Side, line: &[Id], snapshots: &HashSet<Id>) -> Result<Node> {
    let Line { states, line: keys, key, end } = line_to(store, &side.log, &side.state, side.ws.head)?;
    let commits: Vec<Id> = line.iter().filter(|id| !snapshots.contains(*id)).copied().collect();
    let mut events = Vec::new();
    for event in self::events(&side.ws.root) {
      if event.at > end {
        continue;
      }
      let gone = !line.contains(&event.on) && meet(store, event.on, self.on)? != Some(event.on);
      let from = match event.from {
        Some(from) => tree_at(store, &from)?,
        None => Some(None),
      };
      let (state, into, before) = (tree_at(store, &event.state)?, tree_at(store, &event.into)?, tree_at(store, &event.before)?);
      // The state taken is another workspace's, and may be in no store here: its tree is noted.
      let state = state.or_else(|| Point::read(&side.ws.root, &event.key).map(|point| point.tree));
      let trees = match (state, before, into, from) {
        (Some(taken), Some(before), Some(into), Some(onto)) => Some(Trees { taken, before, into, onto }),
        _ => None,
      };
      events.push(Taken { key: event.key, at: event.at, since: event.at, trees, from: event.from, gone });
    }
    // A fork of work not committed has that work of the one it was forked from.
    for (at, state, _) in states.iter().filter(|(_, _, what)| what == "fork") {
      if !snapshots.contains(state) || store.kind_of(state)? != Some(Kind::Commit) {
        continue;
      }
      let mut from = Some(*state);
      while let Some(id) = from.filter(|id| snapshots.contains(id)) {
        from = first_parent(store, &id)?;
      }
      let onto = match from {
        Some(from) => tree_at(store, &from)?,
        None => Some(None),
      };
      let trees = tree_at(store, state)?.zip(onto).map(|(tree, onto)| Trees { taken: tree, before: onto, into: tree, onto });
      let key = keys.iter().find(|(place, _)| place == at).map_or(*state, |(_, key)| *key);
      events.push(Taken { key, at: 0, since: *at, trees, from, gone: false });
    }
    let live = Live { state: side.state, states, events, commits, undone: HashMap::new(), files: HashMap::new(), changed: None };
    Ok(Node { key, state: side.state, end, places: places(&keys), line: keys, live: Some(live), point: None })
  }

  /// The points both sides' takings lead to, from the notes of either.
  fn read_points(&mut self, roots: &[PathBuf; 2]) {
    let read = |key: &Key| roots.iter().find_map(|root| Point::read(root, key));
    let mut points: HashMap<Key, Point> = HashMap::new();
    let mut next: std::collections::VecDeque<Key> = Default::default();
    for node in &self.nodes {
      next.extend(node.live.iter().flat_map(|live| live.events.iter().rev().map(|e| e.key)));
    }
    let mut asked: HashSet<Key> = HashSet::new();
    let mut size = 0;
    while let Some(key) = next.pop_front() {
      if !asked.insert(key) || points.len() >= POINTS_UP_TO || size > NOTE_UP_TO as usize {
        continue;
      }
      if let Some(point) = read(&key) {
        size +=
          40 * point.line.len() + point.events.iter().flat_map(|(_, _, undone)| undone.keys()).map(|path| path.len() + 40).sum::<usize>();
        next.extend(point.after.into_iter().chain(point.events.iter().rev().map(|(key, _, _)| *key)));
        points.insert(key, point);
      }
    }
    // Each line whole: what is before its own part is the line of the point it goes on from.
    for (key, point) in &points {
      let mut parts = vec![&point.line];
      let (mut after, mut seen) = (point.after, HashSet::from([*key]));
      while let Some(before) = after.filter(|key| seen.insert(*key)).and_then(|key| points.get(&key)) {
        parts.push(&before.line);
        after = before.after;
      }
      let mut line: Vec<(usize, Key)> = Vec::new();
      for part in parts.into_iter().rev() {
        let from = part.first().map_or(usize::MAX, |(at, _)| *at);
        line.retain(|(at, _)| *at < from);
        line.extend(part.iter().filter(|(at, _)| *at < point.end));
      }
      line.retain(|(at, _)| *at < point.end);
      line.push((point.end, *key));
      self.by_key.insert(*key, self.nodes.len());
      let places = places(&line);
      self.nodes.push(Node { key: *key, state: point.state, end: point.end, line, places, live: None, point: None });
    }
    for (key, point) in points {
      self.undone_in_points.extend(point.events.iter().flat_map(|(_, _, undone)| undone.keys().cloned()));
      let at = self.by_key[&key];
      self.nodes[at].point = Some(point);
    }
  }

  /// Every node a state leads to, by what came into it and is there still, with how much of it.
  fn reached(&mut self, store: &mut Store, from: View, path: Option<&[u8]>) -> Result<Vec<View>> {
    let mut out = vec![from];
    let mut seen = HashSet::from([from.0]);
    let mut next = 0;
    while next < out.len() {
      let (node, upto) = out[next];
      next += 1;
      for event in 0..self.events_of(node) {
        let (key, at, gone) = self.event(node, event);
        if gone || at > upto || self.unknown(node, event) || self.undone_by(store, (node, upto), event, path)?.is_some() {
          continue;
        }
        if let Some(&to) = self.by_key.get(&key)
          && seen.insert(to)
        {
          out.push((to, self.nodes[to].end));
        }
      }
    }
    Ok(out)
  }

  fn events_of(&self, node: usize) -> usize {
    let node = &self.nodes[node];
    node.live.as_ref().map_or_else(|| node.point.as_ref().map_or(0, |p| p.events.len()), |live| live.events.len())
  }

  /// A taking of a node: what, from where on, and whether all of it is gone.
  fn event(&self, node: usize, event: usize) -> (Key, usize, bool) {
    match (&self.nodes[node].live, &self.nodes[node].point) {
      (Some(live), _) => (live.events[event].key, live.events[event].at, live.events[event].gone),
      (None, Some(point)) => (point.events[event].0, point.events[event].1, false),
      (None, None) => unreachable!("a node is a workspace or a point"),
    }
  }

  /// Whether it is not known what came in: nothing is said to be there by it.
  fn unknown(&self, node: usize, event: usize) -> bool {
    self.nodes[node].live.as_ref().is_some_and(|live| live.events[event].trees.is_none())
  }

  /// Where, before the state asked about, what came in at a path was undone, and is still in it.
  fn undone_by(&mut self, store: &mut Store, view: View, event: usize, path: Option<&[u8]>) -> Result<Option<usize>> {
    let Some(path) = path else { return Ok(None) };
    let (node, upto) = view;
    let within = |spans: &Spans| spans.iter().find(|(from, to)| *from <= upto && upto < *to).map(|(from, _)| *from);
    let undone = match &self.nodes[node] {
      Node { live: Some(_), .. } => within(&*self.undone_at(store, node, event, path)?),
      Node { point: Some(point), .. } => point.events[event].2.get(path).and_then(within),
      _ => None,
    };
    if undone.is_some() && node < 2 && upto == self.nodes[node].end {
      self.undone[node].insert(path.to_vec());
    }
    Ok(undone)
  }

  fn undone_at(&mut self, store: &mut Store, node: usize, event: usize, path: &[u8]) -> Result<Rc<Spans>> {
    let end = self.nodes[node].end;
    let live = self.nodes[node].live.as_mut().expect("a workspace");
    if let Some(known) = live.undone.get(&(event, path.to_vec())) {
      return Ok(known.clone());
    }
    let found = Rc::new(live.find_undone(store, event, path, end)?);
    live.undone.insert((event, path.to_vec()), found.clone());
    Ok(found)
  }

  /// Whether the state at `at` of a line is no longer one the view has, at this path: something in
  /// it that came from elsewhere was undone after it.
  fn without(&mut self, store: &mut Store, view: View, at: usize, path: Option<&[u8]>) -> Result<bool> {
    if path.is_none() {
      return Ok(false);
    }
    for event in 0..self.events_of(view.0) {
      let (_, from, _) = self.event(view.0, event);
      if from <= at && self.undone_by(store, view, event, path)?.is_some_and(|undone| at < undone) {
        return Ok(true);
      }
    }
    Ok(false)
  }

  fn holds(&mut self, store: &mut Store, view: View, key: &Key, path: Option<&[u8]>) -> Result<bool> {
    for (node, upto) in self.reached(store, view, path)? {
      if let Some(at) = self.nodes[node].places.get(key).copied().filter(|at| *at <= upto)
        && !self.without(store, (node, upto), at, path)?
      {
        return Ok(true);
      }
    }
    Ok(false)
  }

  /// The states both have, wherever they came from, whatever was undone since.
  fn find_common(&mut self, store: &mut Store) -> Result<()> {
    let theirs = self.reached(store, (1, self.nodes[1].end), None)?;
    let mut held: HashSet<Key> = HashSet::new();
    for (node, upto) in theirs {
      held.extend(self.nodes[node].line.iter().filter(|(at, _)| *at <= upto).map(|(_, key)| *key));
    }
    for (node, upto) in self.reached(store, (0, self.nodes[0].end), None)? {
      let both = self.nodes[node].line.iter().rev().filter(|(at, key)| *at <= upto && held.contains(key));
      let both: Vec<usize> = both.map(|(at, _)| *at).collect();
      if !both.is_empty() {
        self.common.push(((node, upto), both));
      }
    }
    Ok(())
  }

  fn key_at(&self, view: View) -> Key {
    let line = &self.nodes[view.0].line;
    line[line.partition_point(|(at, _)| *at <= view.1) - 1].1
  }

  /// The tree of a state both have, if it is one to merge from: it stands on the last commit both
  /// have, and neither has since gone back below a commit of it that the other still has.
  fn usable(&mut self, store: &mut Store, key: &Key) -> Result<Option<Option<Id>>> {
    if let Some(known) = self.usable.get(key) {
      return Ok(*known);
    }
    let found = self.find_usable(store, key)?;
    self.usable.insert(*key, found);
    Ok(found)
  }

  fn find_usable(&self, store: &mut Store, key: &Key) -> Result<Option<Option<Id>>> {
    let point = self.by_key.get(key).and_then(|at| self.nodes[*at].point.as_ref());
    let recorded = (0..2).find_map(|side| self.recorded(side, key));
    // Down from it to the first commit that is on either line, or below the last both have.
    let mut chain: Vec<Id> = Vec::new();
    let mut at = match (recorded, point) {
      (Some(state), _) => Some(state),
      (None, Some(point)) => {
        chain.extend(&point.chain);
        point.chain.last().copied()
      }
      (None, None) => return Ok(None),
    };
    let (mut below, mut older, mut passed) = (Some(self.on), HashSet::new(), HashSet::new());
    let mut hit = chain.iter().find(|id| self.lines.iter().any(|line| line.contains(*id))).copied();
    for _ in 0..LINE_UP_TO {
      if hit.is_some() {
        break;
      }
      let Some(id) = at else { return Ok(None) };
      if self.lines.iter().any(|line| line.contains(&id)) {
        hit = Some(id);
        break;
      }
      passed.insert(id);
      if older.contains(&id) || below.is_some_and(|below| passed.contains(&below)) || store.kind_of(&id)? != Some(Kind::Commit) {
        return Ok(None);
      }
      at = first_parent(store, &id)?;
      below = match below {
        Some(id) => first_parent(store, &id)?,
        None => None,
      };
      older.extend(below);
    }
    let Some(hit) = hit else { return Ok(None) };
    for side in 0..2 {
      if self.nodes[side].places.contains_key(key) && !self.lines[side].contains(&hit) {
        return Ok(None);
      }
    }
    match (recorded, point) {
      (Some(state), _) => tree_at(store, &state),
      (None, Some(point)) if point.tree.is_none_or(|tree| store.contains(&tree)) => Ok(Some(point.tree)),
      _ => Ok(None),
    }
  }

  /// The state one of the two recorded itself under this key.
  fn recorded(&self, side: usize, key: &Key) -> Option<Id> {
    let node = &self.nodes[side];
    let at = *node.places.get(key)?;
    let states = &node.live.as_ref()?.states;
    states.iter().find(|(place, _, _)| *place == at).map(|(_, id, _)| *id)
  }

  /// The latest states both of these have at a path, none of them in another of them.
  fn latest(&mut self, store: &mut Store, a: View, b: View, path: &[u8]) -> Result<Vec<Known>> {
    // Most often nothing was: then what is so of one path is so of all.
    let mut undone = self.undone_in_points.contains(path);
    for node in 0..2 {
      for event in 0..self.events_of(node) {
        let end = self.nodes[node].end;
        undone |= self.undone_by(store, (node, end), event, Some(path))?.is_some() || !self.undone_at(store, node, event, path)?.is_empty();
      }
    }
    if undone {
      return self.latest_of(store, a, b, Some(path));
    }
    if let Some(known) = self.latest.get(&(a, b)) {
      return Ok(known.clone());
    }
    let found = self.latest_of(store, a, b, None)?;
    self.latest.insert((a, b), found.clone());
    Ok(found)
  }

  fn latest_of(&mut self, store: &mut Store, a: View, b: View, path: Option<&[u8]>) -> Result<Vec<Known>> {
    let reached = self.reached(store, a, path)?;
    let mut found: Vec<Known> = Vec::new();
    let mut keys: HashSet<Key> = HashSet::new();
    for (node, upto) in reached {
      let places = match self.common.iter().find(|((common, _), _)| *common == node) {
        Some((_, places)) => places.iter().copied().filter(|at| *at <= upto).collect::<Vec<_>>(),
        None => continue,
      };
      for at in places {
        let key = self.key_at((node, at));
        if self.without(store, (node, upto), at, path)? || !self.holds(store, b, &key, path)? {
          continue;
        }
        let Some(tree) = self.usable(store, &key)? else { continue };
        if keys.insert(key) {
          found.push(((node, at), tree));
        }
        break;
      }
    }
    // Two may each be in the other: one that took the other in, where nothing was new, and was
    // taken in by it in turn. One of them stays.
    let mut at = 0;
    while at < found.len() {
      let key = self.key_at(found[at].0);
      let mut within = false;
      for other in (0..found.len()).filter(|other| *other != at) {
        within = within || self.holds(store, found[other].0, &key, path)?;
      }
      if within {
        found.remove(at);
      } else {
        at += 1;
      }
    }
    Ok(found)
  }

  /// The versions of a file the two are merged from: one, or where neither of several states both
  /// have has the other in it, those with what each pair of them is merged from in turn.
  pub fn at(&mut self, store: &mut Store, path: &[u8]) -> Result<Bases> {
    self.bases(store, (0, self.nodes[0].end), (1, self.nodes[1].end), path, 0)
  }

  fn bases(&mut self, store: &mut Store, a: View, b: View, path: &[u8], deep: usize) -> Result<Bases> {
    let file = |store: &mut Store, tree: Option<Id>| -> Result<Option<Entry>> {
      Ok(tree.map_or(Ok(None), |tree| lookup(store, tree, path))?.filter(|e| !e.is_dir()))
    };
    let latest = if deep < 16 { self.latest(store, a, b, path)? } else { Vec::new() };
    let Some(((first, tree), rest)) = latest.split_first() else {
      return Ok(Bases { first: file(store, self.tree)?, rest: Vec::new() });
    };
    let mut bases = Bases { first: file(store, *tree)?, rest: Vec::new() };
    for (view, tree) in rest {
      let entry = file(store, *tree)?;
      if entry != bases.first || !bases.rest.is_empty() {
        let from = self.bases(store, *first, *view, path, deep + 1)?;
        bases.rest.push((entry, from));
      }
    }
    Ok(bases)
  }

  /// Whether the state asked about there stands on this commit, above the last both have.
  pub fn is_above(&self, id: &Id) -> bool {
    self.lines[1].contains(id)
  }

  /// The key of the state asked about there.
  pub fn their_key(&self) -> Key {
    self.nodes[1].key
  }

  /// Where in this workspace's log the state here is.
  pub fn our_place(&self) -> usize {
    self.nodes[0].end
  }

  /// Keep, in this workspace's notes and its store, what is known of the state of theirs that is
  /// about to be taken in, and of what that state had taken in itself: it is asked about when the
  /// other workspace may be gone.
  pub fn keep_theirs(&mut self, reader: &mut Store, store: &mut Store, ws: &Workspace) -> Result<()> {
    let key = self.their_key();
    let live = self.nodes[1].live.as_ref().expect("a workspace");
    let tree = tree_at(reader, &live.state)?.ok_or("the tree of the checkpoint is not to be had")?;
    let changed: Vec<Option<Trees>> = live.events.iter().map(|e| e.trees).collect();
    let mut events = Vec::new();
    for (at, trees) in changed.into_iter().enumerate() {
      let (key, from, _) = self.event(1, at);
      let mut undone = HashMap::new();
      // One it is not known what is left of is not said to be there.
      let Some(Trees { taken, onto, .. }) = trees else { continue };
      for path in paths_between(reader, onto, taken)? {
        let spans = self.undone_at(reader, 1, at, &path)?;
        if !spans.is_empty() {
          undone.insert(path, spans.to_vec());
        }
      }
      events.push((key, from, undone));
    }
    let mut line = self.nodes[1].line.clone();
    line.pop();
    // Only what is not said by the last point of the same workspace.
    let mut after = None;
    for (at, before) in line.iter().rev() {
      if let Some(point) = Point::read(&ws.root, before).filter(|point| point.end == *at) {
        after = Some((*before, point.end));
        break;
      }
    }
    if let Some((_, from)) = after {
      line.retain(|(at, _)| *at >= from);
    }
    line.drain(..line.len().saturating_sub(STATES_OF_A_POINT));
    let chain = down_to(reader, self.nodes[1].state, self.on)?;
    let end = self.nodes[1].end;
    let point = Point { state: self.nodes[1].state, tree, end, line, after: after.map(|(key, _)| key), chain, events };
    // What it had taken in itself first, and the trees before what names them.
    copy_tree(reader, store, self.tree, tree)?;
    let mut others = Vec::new();
    for (node, _) in self.reached(reader, (1, end), None)?.into_iter().skip(1) {
      let mut at = Some(self.nodes[node].key);
      // And those its line goes on from.
      while let Some(key) = at.filter(|key| !point_file(&ws.root, key).exists() && !others.contains(key)) {
        others.push(key);
        at = self.by_key.get(&key).and_then(|at| self.nodes[*at].point.as_ref()).and_then(|point| point.after);
      }
    }
    for key in &others {
      if let Some(other) = self.by_key.get(key).and_then(|at| self.nodes[*at].point.as_ref())
        && other.tree.is_none_or(|tree| reader.contains(&tree))
      {
        copy_tree(reader, store, self.tree, other.tree)?;
      }
    }
    store.flush()?;
    for key in others {
      if let Some(other) = self.by_key.get(&key).and_then(|at| self.nodes[*at].point.as_ref()) {
        other.write(&ws.root, &key)?;
      }
    }
    point.write(&ws.root, &key)
  }
}

fn places(line: &[(usize, Key)]) -> HashMap<Key, usize> {
  line.iter().map(|(at, key)| (*key, *at)).collect()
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

impl Live {
  /// The file at a path in each state that has another than the one before it, in the log's order:
  /// by what the states say they changed, and looked up only there.
  fn files(&mut self, store: &mut Store, path: &[u8]) -> Result<Rc<Vec<At>>> {
    if let Some(known) = self.files.get(path) {
      return Ok(known.clone());
    }
    if self.changed.is_none() {
      let (mut changed, mut looked_at) = Changed::default();
      for (n, (_, id, what)) in self.states.iter().enumerate() {
        let before = n.checked_sub(1).map(|n| self.states[n].1);
        let commit = match (what.as_str(), before) {
          ("snapshot", Some(before)) if store.kind_of(id)? == Some(Kind::Commit) => {
            Some(Commit::load(store, id)?).filter(|commit| commit.parents == [before])
          }
          _ => None,
        };
        match commit {
          Some(commit) if commit.changes.iter().all(|(_, entry)| entry.is_none_or(|e| !e.is_dir())) => {
            for (path, _) in commit.changes {
              changed.entry(path).or_default().push(n);
            }
          }
          _ => looked_at.push(n),
        }
      }
      self.changed = Some((changed, looked_at));
    }
    let (changed, looked_at) = self.changed.as_ref().expect("just made");
    let mut places: Vec<usize> = changed.get(path).into_iter().flatten().chain(looked_at).copied().collect();
    // A directory that went says so of itself alone.
    for (cut, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
      places.extend(changed.get(&path[..cut]).into_iter().flatten());
    }
    places.sort();
    places.dedup();
    let mut files: Vec<At> = Vec::new();
    for n in places {
      let Some(tree) = tree_at(store, &self.states[n].1)? else { continue };
      let file = tree.map_or(Ok(None), |tree| lookup(store, tree, path))?.filter(|e| !e.is_dir());
      if files.last().is_none_or(|(_, last)| *last != file) {
        files.push((n, file));
      }
    }
    let files = Rc::new(files);
    self.files.insert(path.to_vec(), files.clone());
    Ok(files)
  }

  /// Where in its log what came in with a taking, at this path, was put back to what was there
  /// before it: all of what came in, as `git reset --hard`, `git stash` and `git checkout --` do
  /// it. Not where part of it was taken out again, which is an edit made of it; and not where it
  /// was committed first and is taken out in a commit since, or on top of one, which is meant.
  fn undone_of(&mut self, store: &mut Store, event: usize, path: &[u8], end: usize) -> Result<(Spans, Option<Came>)> {
    let taken = &self.events[event];
    let (at, since, gone, from) = (taken.at, taken.since, taken.gone, taken.from);
    let all = || (vec![(end, usize::MAX)], None);
    let Some(Trees { taken: state, into, onto, .. }) = taken.trees else { return Ok(all()) };
    let file = |store: &mut Store, tree: Option<Id>| -> Result<Option<Entry>> {
      Ok(tree.map_or(Ok(None), |tree| lookup(store, tree, path))?.filter(|e| !e.is_dir()))
    };
    let (was, theirs) = (file(store, onto)?, file(store, state)?);
    if was == theirs {
      return Ok((Vec::new(), None));
    }
    if gone {
      return Ok(all());
    }
    let here = file(store, into)?;
    let files = self.files(store, path)?;
    // The file each state has from that state on, those before `since` left out.
    let first = self.states.partition_point(|(place, _, _)| *place <= since);
    if here == was || !files.iter().any(|(n, now)| *n >= first && *now != here) {
      return Ok((Vec::new(), None));
    }
    // What this workspace had written itself before it took it back in from another is its own to
    // take out, and no taking of the other's.
    let mut brought = Vec::new();
    for other in self.events.iter().filter(|other| other.at <= at) {
      if let Some(Trees { before, into, onto, .. }) = other.trees
        && let (before, into) = (file(store, before)?, file(store, into)?)
        && before != into
        && file(store, onto)? == was
      {
        brought.push((before, into));
      }
    }
    if brought.is_empty() {
      return Ok((Vec::new(), None));
    }
    let came = Came { was, theirs, here, brought, regions: std::cell::OnceCell::new() };
    let mut spans: Spans = Vec::new();
    let mut open = None;
    for (n, now) in files.iter().filter(|(n, _)| *n >= first) {
      let place = self.states[*n].0;
      // A commit of part of what is here says nothing of the rest.
      if self.states[*n].2 == "commit" && place != end {
        continue;
      }
      match open {
        None if came.undone(store, *now)? => open = Some(place),
        Some(from) if came.back(store, *now)? => {
          spans.push((from, place));
          open = None;
        }
        _ => {}
      }
    }
    let Some(open) = open else { return Ok((spans, Some(came))) };
    for (above, commit) in self.commits.iter().take_while(|commit| Some(**commit) != from).enumerate() {
      if let Some(tree) = tree_at(store, commit)?
        && let committed = file(store, tree)?
        && (came.back(store, committed)?
          // Or as this workspace had made it of what came, before that was undone.
          || files.iter().any(|(n, had)| *n >= first && self.states[*n].0 < open && *had == committed)
            && !came.undone(store, committed)?)
      {
        // Committed with it in, and since without it: meant. In the last commit still, it may have
        // been taken out by going back to a state from before it, which undoes a taking.
        if above > 0 || !self.states.iter().any(|(place, _, what)| *place >= open && what == "restore") {
          return Ok((spans, Some(came)));
        }
        break;
      }
    }
    spans.push((open, usize::MAX));
    Ok((spans, Some(came)))
  }

  /// `undone_of`, or where what an earlier taking brought and this one had in it as well was
  /// undone after both.
  fn find_undone(&mut self, store: &mut Store, event: usize, path: &[u8], end: usize) -> Result<Spans> {
    let (mut spans, _) = self.undone_of(store, event, path, end)?;
    if spans.last().is_some_and(|(_, to)| *to == usize::MAX) {
      return Ok(spans);
    }
    let taken = &self.events[event];
    let at = taken.at;
    let Some(tree) = taken.trees.map(|trees| trees.taken) else { return Ok(spans) };
    let theirs = tree.map_or(Ok(None), |tree| lookup(store, tree, path))?.filter(|e| !e.is_dir());
    for other in (0..self.events.len()).filter(|other| *other != event) {
      if self.events[other].at <= at
        && let (undone, Some(came)) = self.undone_of(store, other, path, end)?
        && let Some(span) = undone.last().filter(|(from, to)| *from > at && *to == usize::MAX)
        && !came.undone(store, theirs)?
      {
        spans.push(*span);
        break;
      }
    }
    Ok(spans)
  }
}

/// What came in at one path: the file before, the one taken, and what the two came to.
struct Came {
  was: Option<Entry>,
  theirs: Option<Entry>,
  here: Option<Entry>,
  /// The file before and after each taking up to this one that changed it.
  brought: Vec<(Option<Entry>, Option<Entry>)>,
  /// The lines of `was` that what came in stands at: none where there are no lines to tell by.
  regions: std::cell::OnceCell<Option<Rc<Regions>>>,
}

struct Regions {
  was: Vec<u8>,
  /// As it was taken, and as it is with what was here.
  came: Vec<Region>,
  ours: Vec<Region>,
}

fn regular(entry: &Entry) -> bool {
  entry.mode == 0o100644 || entry.mode == 0o100755
}

/// A change of some lines of a file: from which to which, and what is there instead.
type Region = (usize, usize, Vec<u8>);

/// The changes that make `b` of `a`; lines only added are a change of none.
fn regions(a: &[u8], b: &[u8]) -> Vec<Region> {
  let new = textdiff::lines(b);
  let (removed, added) = textdiff::changed(&textdiff::lines(a), &new);
  let (mut x, mut y, mut out) = (0, 0, Vec::new());
  while x < removed.len() || y < added.len() {
    let (from, first) = (x, y);
    while x < removed.len() && removed[x] {
      x += 1;
    }
    while y < added.len() && added[y] {
      y += 1;
    }
    if x > from || y > first {
      out.push((from, x, new[first..y].concat()));
    } else {
      x += 1;
      y += 1;
    }
  }
  out
}

fn touch(a: &Region, b: &Region) -> bool {
  a.0 <= b.1 && b.0 <= a.1
}

impl Came {
  /// Whether nothing of it is in `now`.
  fn undone(&self, store: &mut Store, now: Option<Entry>) -> Result<bool> {
    if now == self.was {
      return Ok(true);
    }
    let (Some(was), Some(theirs)) = (self.was, self.theirs) else { return Ok(self.theirs.is_none() && now.is_some()) };
    let Some(now) = now else { return Ok(false) };
    if was.id == theirs.id {
      return Ok(now.mode == was.mode);
    }
    if now.id == was.id {
      return Ok(true);
    }
    let Some((of, changed)) = self.regions_of(store, now)? else { return Ok(false) };
    Ok(!of.came.is_empty() && !of.came.iter().any(|at| changed.iter().any(|b| touch(at, b))))
  }

  /// Whether, once undone, it is in `now` again: as it came, or as it was here. Other lines in its
  /// place are not it.
  fn back(&self, store: &mut Store, now: Option<Entry>) -> Result<bool> {
    if now == self.theirs || now == self.here {
      return Ok(true);
    }
    let (Some(now), Some(_), Some(_)) = (now, self.was, self.theirs) else { return Ok(false) };
    let Some((of, changed)) = self.regions_of(store, now)? else { return Ok(false) };
    Ok(changed.iter().any(|at| of.came.contains(at) || of.ours.contains(at)))
  }

  /// The lines it stands at, and what `now` changes of the file before: where there are lines.
  fn regions_of(&self, store: &mut Store, now: Entry) -> Result<Option<(Rc<Regions>, Vec<Region>)>> {
    if self.regions.get().is_none() {
      let found = match (self.was, self.theirs, self.here) {
        (Some(was), Some(theirs), Some(here)) if regular(&was) && regular(&theirs) && regular(&here) => {
          let read = [was, theirs, here].map(|e| store.get(&e.id));
          let [Ok(Some(was)), Ok(Some(theirs)), Ok(Some(here))] = read else { return Ok(None) };
          let text = [&was, &theirs, &here].iter().all(|bytes| !textdiff::binary(bytes));
          text.then(|| {
            let ours = regions(&was, &here);
            let came = regions(&was, &theirs).into_iter().filter(|at| ours.iter().any(|b| touch(at, b))).collect();
            Regions { was: was.to_vec(), came, ours }
          })
        }
        _ => None,
      };
      let found = match found {
        Some(mut found) => {
          let mut brought: Vec<Region> = Vec::new();
          for (before, into) in &self.brought {
            let mut of = |entry: &Option<Entry>| -> Result<Option<Vec<Region>>> {
              let Some(entry) = entry.filter(regular) else { return Ok(None) };
              Ok(store.get(&entry.id)?.map(|bytes| regions(&found.was, &bytes)))
            };
            let (before, into) = (of(before)?.unwrap_or_default(), of(into)?.unwrap_or_default());
            brought.extend(into.into_iter().filter(|at| !before.contains(at)));
          }
          found.came.retain(|at| brought.iter().any(|b| touch(at, b)));
          found.ours.retain(|at| found.came.iter().any(|b| touch(at, b)));
          Some(Rc::new(found))
        }
        None => None,
      };
      let _ = self.regions.set(found);
    }
    let Some(Some(of)) = self.regions.get() else { return Ok(None) };
    if !regular(&now) {
      return Ok(None);
    }
    let Some(now) = store.get(&now.id)?.filter(|bytes| !textdiff::binary(bytes)) else { return Ok(None) };
    Ok(Some((of.clone(), regions(&of.was, &now))))
  }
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
