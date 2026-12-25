//! The versions of one file in two workspaces, and which was made on top of which (`taken` says
//! what for).

use crate::manifest::{Entry, lookup};
use crate::store::{Kind, Store};
use crate::taken::{Bases, Event, Key, Point, tree_at};
use crate::{Id, Result, hex, textdiff};
use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// A version of a file, by where it was: at a state of a workspace, made by a workspace at a state
/// (as it is there, or as the commit there has it where the file is another), or in a commit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Ref {
  State(Key),
  Own(Key, bool),
  Commit(Id),
}

/// A version a workspace made, or was given, and what it is on top of.
#[derive(Clone, Debug)]
pub(crate) struct Step {
  pub place: usize,
  pub key: Key,
  /// Only what the commit at that state has: the file itself went on from the version before.
  pub aside: bool,
  pub entry: Option<Entry>,
  pub parents: Vec<Ref>,
}

/// The versions of a file in one workspace, and the commits that have one of them in them.
#[derive(Clone, Default)]
pub(crate) struct Versions {
  pub steps: Vec<Step>,
  pub commits: Vec<(Id, Ref)>,
}

/// A state a workspace was at.
pub(crate) struct State {
  pub place: usize,
  pub id: Id,
  pub key: Key,
  pub time: u128,
  pub restored: bool,
  /// The workspace was forked at it: it has the states of what it was forked from until then.
  pub fork: bool,
  /// A commit, whatever the files were then: that is told by the state on top of it, if one is.
  pub commit: bool,
  /// A fork of work not committed: the first state of the workspace, and another's, by the name it
  /// has there where the log says.
  pub forked: Option<Key>,
  /// The published commit it stands on, itself where it is one.
  pub base: Option<Id>,
  /// Where that is another than the state before had: the commits from the one to the other, where
  /// the one is below.
  pub passed: Vec<Id>,
}

/// A path with the state it is said for, and what the file is.
pub(crate) type At = (usize, Option<Entry>);

/// One workspace of the two, as it is now.
pub(crate) struct Live {
  /// Its directory, as takings name it.
  pub whose: String,
  pub states: Vec<State>,
  /// Whether there were states before the first of these.
  pub cut: bool,
  pub at: HashMap<Key, usize>,
  pub events: HashMap<usize, Vec<Event>>,
  /// The states that have another file at a path than the one before, and those that stand on a
  /// commit that has another than the commit the one before stood on.
  pub changed: HashMap<Vec<u8>, Vec<At>>,
  pub moved: HashMap<Vec<u8>, Vec<At>>,
  /// The states before which a commit that is under them, and no state here, changed a path or a
  /// directory: what it made of a file may be as it was again, and it is the commits that say so.
  pub passed_over: HashMap<Vec<u8>, Vec<usize>>,
  /// The state that is asked about.
  pub view: usize,
}

impl Live {
  fn passed_over(&self, path: &[u8]) -> impl Iterator<Item = usize> {
    let above = path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| at);
    let of = [0].into_iter().chain(above).chain([path.len()]);
    of.filter_map(|end| self.passed_over.get(&path[..end])).flatten().copied()
  }
}

/// Which commits are below which, of those asked about: the next ones below each.
pub(crate) type Below = HashMap<Id, Vec<Id>>;

/// What is known of all files, which a graph is made from for one.
pub(crate) struct Known {
  pub lives: [Live; 2],
  pub points: HashMap<Key, Point>,
  /// Which point says where a state is in its workspace's line.
  pub placed: HashMap<Key, (Key, usize)>,
  pub below: Below,
  pub trees: RefCell<HashMap<Id, Option<Option<Id>>>>,
}

impl Known {
  pub fn is_below(&self, below: &Id, of: &Id) -> bool {
    let (mut seen, mut next) = (HashSet::from([*of]), vec![*of]);
    while let Some(id) = next.pop() {
      if id == *below {
        return true;
      }
      next.extend(self.below.get(&id).into_iter().flatten().filter(|id| seen.insert(**id)));
    }
    false
  }

  /// The file at a path in a commit, where its tree is to be had.
  pub fn in_commit(&self, store: &mut Store, id: Option<Id>, path: &[u8]) -> Result<Option<Option<Entry>>> {
    let Some(id) = id else { return Ok(Some(None)) };
    let known = self.trees.borrow().get(&id).copied();
    let tree = match known {
      Some(tree) => tree,
      None => {
        let tree = if store.kind_of(&id)? == Some(Kind::Commit) { tree_at(store, &id)? } else { None };
        self.trees.borrow_mut().insert(id, tree);
        tree
      }
    };
    tree.map(|tree| in_tree(store, tree, path)).transpose()
  }

  /// Whether anything is said of a path by what this state had.
  fn says(&self, key: &Key, path: &[u8]) -> bool {
    if self.lives.iter().any(|live| live.at.contains_key(key) && (live.changed.contains_key(path) || live.moved.contains_key(path))) {
      return true;
    }
    let mut at = self.placed.get(key).map(|(point, _)| *point);
    let mut seen = HashSet::new();
    while let Some(point) = at.filter(|key| seen.insert(*key)).and_then(|key| self.points.get(&key)) {
      if point.files.contains_key(path) {
        return true;
      }
      at = point.after;
    }
    false
  }
}

pub(crate) fn in_tree(store: &mut Store, tree: Option<Id>, path: &[u8]) -> Result<Option<Entry>> {
  // A directory is what its files are, and those are asked about each by its own path.
  Ok(tree.map_or(Ok(None), |tree| lookup(store, tree, path))?.filter(|e| !e.is_dir()))
}

/// What a version is: known, what a commit has, or not to be had.
#[derive(Clone, Copy)]
enum Held {
  Is(Option<Entry>),
  Of(Id),
  Lost,
}

struct Node {
  held: Held,
  parents: Vec<usize>,
}

/// Something that came into a file from elsewhere: by a taking, a fork of work not committed, or a
/// commit moved to.
struct Arrival {
  /// The version before it, and the one that came.
  before: usize,
  came: usize,
  by: Ref,
  /// What it changed: from what both had of the file to what came.
  base: Option<Entry>,
  theirs: Option<Entry>,
  hunks: OnceCell<Option<Hunks>>,
}

struct Hunks {
  base: Vec<u8>,
  all: Vec<Region>,
  /// Where each of the changes puts something in: the lines the file did not have before, and those
  /// it took out. Where a file has all of the ones and none of the others, all of it is in, and the
  /// two need not be compared line by line.
  told: Option<[Vec<u64>; 2]>,
}

/// What of an arrival is in a file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct There {
  /// Something of it is.
  is: bool,
  /// Something of it is out again, and what it stood in for is back.
  out: bool,
  /// What it took out is gone, and other lines are there: so it is where they were written after.
  over: bool,
  /// All of it is.
  all: bool,
}

type Arrivals = Rc<Vec<Rc<Arrival>>>;

/// One of the two workspaces, walked through its states as far as was asked.
#[derive(Default)]
struct Walk {
  todo: Option<Rc<Vec<usize>>>,
  /// The state to look at next; whether what the file is there is told already, and how many of
  /// what was taken in there.
  next: usize,
  told: bool,
  taken: usize,
  /// What a version made at it is named by.
  name: Key,
  busy: bool,
  steps: Vec<Made>,
  /// The version the file is at, and what the last state said is there.
  cur: Option<usize>,
  now: Option<Entry>,
  commits: Vec<(Id, Ref)>,
}

struct Made {
  step: Step,
  state: usize,
  node: usize,
  arrivals: Arrivals,
  /// What came in before and was put back.
  dropped: Vec<usize>,
  /// It is a commit's, and nobody made it here.
  given: bool,
}

/// What a commit that has the file as it is now was made on top of: that commit is a change of what
/// came in, where that was the same.
type Over = Option<Option<Entry>>;

/// What a version comes to on top of another.
struct OnTop {
  parents: Vec<Ref>,
  arrivals: Arrivals,
  dropped: Vec<usize>,
}

pub(crate) struct Graph<'a> {
  known: &'a Known,
  store: &'a mut Store,
  path: &'a [u8],
  nodes: Vec<Node>,
  named: HashMap<(Key, bool), usize>,
  commits: HashMap<Id, usize>,
  /// States nothing more is known of.
  leaves: HashMap<Key, usize>,
  /// What the points say commits have in them.
  said: HashMap<Id, Vec<Ref>>,
  walks: [Walk; 2],
  /// The points whose versions are being found, each with the place of the one that is.
  making: Vec<(Key, usize)>,
  /// How many are being found on the way to another. Past a number, no more is: a version is then
  /// taken to know less than it did.
  deep: usize,
  pairs: usize,
  /// The lines of the file last asked about.
  last: Option<(Id, HashSet<u64>)>,
}

const DEEP_UP_TO: usize = 512;
/// How many pairs of versions are asked what they are merged from, for one file.
const PAIRS_UP_TO: usize = 256;

fn derived(key: &Key, how: &str) -> Key {
  *blake3::hash(&[&key[..], how.as_bytes()].concat()).as_bytes()
}

impl<'a> Graph<'a> {
  pub fn of(known: &'a Known, store: &'a mut Store, path: &'a [u8]) -> Graph<'a> {
    let mut said: HashMap<Id, Vec<Ref>> = HashMap::new();
    for versions in known.points.values().filter_map(|point| point.files.get(path)) {
      for (commit, what) in &versions.commits {
        said.entry(*commit).or_default().push(*what);
      }
    }
    Graph {
      known,
      store,
      path,
      nodes: Vec::new(),
      named: HashMap::new(),
      commits: HashMap::new(),
      leaves: HashMap::new(),
      said,
      walks: Default::default(),
      making: Vec::new(),
      deep: 0,
      pairs: 0,
      last: None,
    }
  }

  /// The version each of the two has.
  pub fn both(&mut self) -> Result<[Option<usize>; 2]> {
    for side in 0..2 {
      self.advance(side, usize::MAX)?;
    }
    let views = [0, 1].map(|side| self.known.lives[side].view);
    Ok([self.at_state(0, views[0])?, self.at_state(1, views[1])?])
  }

  /// The versions one workspace made up to the state asked about, and what commits have of them:
  /// none where every one is what a commit has.
  pub fn made(&mut self, side: usize) -> Result<Option<Versions>> {
    let live = &self.known.lives[side];
    self.advance(side, live.view)?;
    let walk = &self.walks[side];
    let of_commits = |step: &Step| step.parents.iter().all(|parent| matches!(parent, Ref::Commit(_)));
    if walk.commits.is_empty() && walk.steps.iter().all(|made| of_commits(&made.step)) && walk.steps.len() < 2 {
      return Ok(None);
    }
    Ok(Some(Versions { steps: walk.steps.iter().map(|made| made.step.clone()).collect(), commits: walk.commits.clone() }))
  }

  fn entry(&mut self, node: usize) -> Result<Option<Option<Entry>>> {
    match self.nodes[node].held {
      Held::Is(entry) => Ok(Some(entry)),
      Held::Of(commit) => {
        let found = self.known.in_commit(self.store, Some(commit), self.path)?;
        self.nodes[node].held = found.map_or(Held::Lost, Held::Is);
        Ok(found)
      }
      Held::Lost => Ok(None),
    }
  }

  fn node(&mut self, held: Held, parents: Vec<usize>) -> usize {
    self.nodes.push(Node { held, parents });
    self.nodes.len() - 1
  }

  /// Everything a version is on top of, itself with it.
  fn below(&self, node: usize) -> Vec<bool> {
    let mut seen = vec![false; self.nodes.len()];
    let mut next = vec![node];
    while let Some(at) = next.pop() {
      if !std::mem::replace(&mut seen[at], true) {
        next.extend(&self.nodes[at].parents);
      }
    }
    seen
  }

  /// The version a commit has, on top of those of the commits below it.
  fn commit(&mut self, id: Id) -> Result<usize> {
    if let Some(node) = self.commits.get(&id) {
      return Ok(*node);
    }
    let known = self.known;
    let (mut made, mut next) = (Vec::new(), vec![id]);
    while let Some(id) = next.pop() {
      if self.commits.contains_key(&id) {
        continue;
      }
      let node = self.node(Held::Of(id), Vec::new());
      self.commits.insert(id, node);
      made.push((id, node));
      next.extend(known.below.get(&id).into_iter().flatten());
    }
    for (id, node) in &made {
      let parents = known.below.get(id).into_iter().flatten().map(|id| self.commits[id]).collect();
      self.nodes[*node].parents = parents;
    }
    for (id, node) in made {
      for what in self.said.remove(&id).unwrap_or_default() {
        if let Some(has) = self.resolve(&what)? {
          self.has(node, has);
        }
      }
    }
    Ok(self.commits[&id])
  }

  /// A version has another in it: not where that one has it, or the two would be one.
  fn has(&mut self, node: usize, other: usize) {
    if !self.below(other)[node] && !self.nodes[node].parents.contains(&other) {
      self.nodes[node].parents.push(other);
    }
  }

  fn resolve(&mut self, what: &Ref) -> Result<Option<usize>> {
    if self.deep >= DEEP_UP_TO {
      return Ok(None);
    }
    self.deep += 1;
    let found = self.found(what);
    self.deep -= 1;
    found
  }

  fn found(&mut self, what: &Ref) -> Result<Option<usize>> {
    let known = self.known;
    let key = match what {
      Ref::Commit(id) => return self.commit(*id).map(Some),
      Ref::Own(key, aside) => return Ok(self.named.get(&(*key, *aside)).copied()),
      Ref::State(key) => key,
    };
    for side in 0..2 {
      if let Some(state) = known.lives[side].at.get(key) {
        self.advance(side, *state)?;
        if !self.waits(side, *state) {
          return self.at_state(side, *state);
        }
      }
    }
    if let Some((point, place)) = known.placed.get(key) {
      self.making.push((*point, 0));
      let found = self.in_point(point, *place);
      self.making.pop();
      return found;
    }
    Ok(self.leaves.get(key).copied())
  }

  /// A state nothing is known of but, it may be, what the file was.
  fn leaf(&mut self, key: Key, held: Held) -> usize {
    if let Some(node) = self.leaves.get(&key) {
      return *node;
    }
    let node = self.node(held, Vec::new());
    self.leaves.insert(key, node);
    node
  }

  /// The version at a place of the line a point is of.
  fn in_point(&mut self, key: &Key, place: usize) -> Result<Option<usize>> {
    let known = self.known;
    let mut line = Vec::new();
    let (mut at, mut seen) = (Some(*key), HashSet::new());
    while let Some(point) = at.filter(|key| seen.insert(*key)).and_then(|key| known.points.get(&key)) {
      line.push(point);
      at = point.after;
    }
    let whole = at.is_none();
    let mut steps: Vec<&Step> = Vec::new();
    for point in line.iter().rev() {
      steps.extend(point.files.get(self.path).into_iter().flat_map(|versions| &versions.steps).filter(|step| step.place <= place));
    }
    let exact = steps.iter().rposition(|step| step.aside && step.place == place);
    let Some(wanted) = exact.or_else(|| steps.iter().rposition(|step| !step.aside)) else {
      let base = line.iter().find_map(|point| point.bases.iter().rfind(|(at, _)| *at <= place)).map(|(_, id)| *id);
      return match base.filter(|_| whole) {
        Some(base) => self.commit(base).map(Some),
        None => {
          let tree = line.first().filter(|point| point.end == place).map(|point| point.tree);
          let held = match tree {
            Some(tree) if tree.is_none_or(|tree| self.store.contains(&tree)) => Held::Is(in_tree(self.store, tree, self.path)?),
            _ => Held::Lost,
          };
          Ok(Some(self.leaf(derived(key, &place.to_string()), held)))
        }
      };
    };
    for step in &steps[..=wanted] {
      let name = (step.key, step.aside);
      if self.named.contains_key(&name) {
        continue;
      }
      let node = self.node(Held::Is(step.entry), Vec::new());
      self.named.insert(name, node);
      if let Some((_, at)) = self.making.last_mut() {
        *at = step.place;
      }
      for parent in &step.parents {
        if let Some(parent) = self.resolve(parent)?
          && !self.below(parent)[node]
        {
          self.nodes[node].parents.push(parent);
        }
      }
    }
    Ok(self.named.get(&(steps[wanted].key, steps[wanted].aside)).copied())
  }

  fn step_at(&self, side: usize, state: usize) -> Option<usize> {
    let steps = &self.walks[side].steps;
    let upto = steps.partition_point(|made| made.state <= state);
    let aside = steps[..upto].iter().rposition(|made| made.state == state && made.step.aside);
    aside.or_else(|| steps[..upto].iter().rposition(|made| !made.step.aside))
  }

  /// The version a workspace had at a state it was walked to.
  fn at_state(&mut self, side: usize, state: usize) -> Result<Option<usize>> {
    match self.step_at(side, state) {
      Some(step) => Ok(Some(self.walks[side].steps[step].node)),
      None => self.known.lives[side].states.get(state).and_then(|state| state.base).map(|base| self.commit(base)).transpose(),
    }
  }

  /// The states at which something may have become of the file.
  fn todo(&self, side: usize) -> Vec<usize> {
    let live = &self.known.lives[side];
    let changed = live.changed.get(self.path).map_or(&[][..], |all| all);
    let mut todo: Vec<usize> = Vec::new();
    let known_here = !changed.is_empty();
    todo.extend((0..live.states.len()).filter(|state| known_here && live.states[*state].fork));
    for (state, events) in &live.events {
      if events.iter().any(|event| self.known.says(&event.key, self.path)) || !changed.is_empty() {
        todo.push(*state);
      }
    }
    if changed.is_empty() && todo.is_empty() {
      return todo;
    }
    let moved = live.moved.get(self.path).into_iter().flatten();
    for state in changed.iter().chain(moved).map(|(state, _)| *state).chain(live.passed_over(self.path)) {
      todo.push(state);
      // What the files were at a commit is told by the state after it.
      if live.states[state].base == Some(live.states[state].id) && state + 1 < live.states.len() {
        todo.push(state + 1);
      }
    }
    todo.sort();
    todo.dedup();
    todo
  }

  fn advance(&mut self, side: usize, upto: usize) -> Result<()> {
    if self.walks[side].busy {
      return Ok(());
    }
    let todo = match &self.walks[side].todo {
      Some(todo) => todo.clone(),
      None => {
        let todo = Rc::new(self.todo(side));
        self.walks[side].todo = Some(todo.clone());
        todo
      }
    };
    self.walks[side].busy = true;
    let known = self.known;
    let from = todo.partition_point(|state| *state < self.walks[side].next);
    for state in todo[from..].iter().take_while(|state| **state <= upto) {
      let events = known.lives[side].events.get(state).map_or(&[][..], |events| events);
      if self.walks[side].next != *state || !self.walks[side].told {
        self.walks[side].next = *state;
        self.walks[side].taken = self.look(side, *state, events.first())?;
        self.walks[side].told = true;
      }
      // What was taken in where nothing of it was new, at a state that was there already.
      while let Some(event) = events.get(self.walks[side].taken) {
        // The other took this state in, and made of it what was then taken in here: it is what the
        // state was before that which is asked for.
        if self.half_known(&event.key) {
          self.walks[side].busy = false;
          return Ok(());
        }
        self.took(side, *state, event)?;
        self.walks[side].taken += 1;
      }
      if known.lives[side].states[*state].fork {
        self.began_with(side, *state)?;
      }
      let walk = &mut self.walks[side];
      (walk.next, walk.told, walk.taken) = (state + 1, false, 0);
    }
    let walk = &mut self.walks[side];
    if walk.next <= upto {
      (walk.next, walk.told, walk.taken) = (upto.saturating_add(1), false, 0);
    }
    walk.busy = false;
    Ok(())
  }

  /// Whether what is known of a state is being found, and this is asked on the way.
  fn half_known(&self, key: &Key) -> bool {
    let known = self.known;
    if (0..2).any(|side| known.lives[side].at.get(key).is_some_and(|at| self.waits(side, *at))) {
      return true;
    }
    let Some((point, place)) = known.placed.get(key) else { return false };
    self.making.iter().any(|(making, now)| {
      let (mut at, mut seen) = (Some(*making), HashSet::new());
      while let Some(key) = at.filter(|key| seen.insert(*key)) {
        if key == *point {
          return place >= now;
        }
        at = known.points.get(&key).and_then(|point| point.after);
      }
      false
    })
  }

  /// Whether a state is not to be told of now: this is asked while it is found.
  fn waits(&self, side: usize, state: usize) -> bool {
    let walk = &self.walks[side];
    walk.busy && walk.next <= state && !(walk.next == state && walk.told)
  }

  fn push(&mut self, side: usize, state: usize, key: Key, aside: bool, entry: Option<Entry>, on: OnTop) -> Result<usize> {
    // A fork has the states of what it was forked from: a version of one of those is one, whichever
    // of the two is walked.
    let node = match self.named.get(&(key, aside)) {
      Some(node) => *node,
      None => self.node(Held::Is(entry), Vec::new()),
    };
    for parent in &on.parents {
      if let Some(parent) = self.resolve(parent)?
        && !self.below(parent)[node]
        && !self.nodes[node].parents.contains(&parent)
      {
        self.nodes[node].parents.push(parent);
      }
    }
    self.named.insert((key, aside), node);
    let place = self.known.lives[side].states[state].place;
    let walk = &mut self.walks[side];
    let step = Step { place, key, aside, entry, parents: on.parents };
    walk.steps.push(Made { step, state, node, arrivals: on.arrivals, dropped: on.dropped, given: false });
    if !aside {
      walk.cur = Some(walk.steps.len() - 1);
    }
    Ok(walk.steps.len() - 1)
  }

  fn own(&self, side: usize, step: usize) -> Ref {
    let step = &self.walks[side].steps[step].step;
    Ref::Own(step.key, step.aside)
  }

  /// What became of the file at a state: made by a taking, which is then one of what was taken in
  /// there, or in another way.
  fn look(&mut self, side: usize, at: usize, event: Option<&Event>) -> Result<usize> {
    let known = self.known;
    let live = &known.lives[side];
    let state = &live.states[at];
    let said = |all: &HashMap<Vec<u8>, Vec<At>>| {
      let all = all.get(self.path)?;
      all.binary_search_by_key(&at, |(state, _)| *state).ok().map(|n| all[n].1)
    };
    let (changed, mut moved) = (said(&live.changed), said(&live.moved));
    if moved.is_none() && live.passed_over(self.path).any(|state| state == at) {
      moved = known.in_commit(self.store, state.base, self.path)?;
    }
    self.walks[side].name = state.key;
    let before = at.checked_sub(1).map(|at| &live.states[at]);
    let was = before.map_or(state.base, |before| before.base);
    if self.walks[side].cur.is_none() {
      let entry = known.in_commit(self.store, was, self.path)?.flatten();
      let key = derived(&before.unwrap_or(state).key, "before");
      let on = OnTop { parents: was.into_iter().map(Ref::Commit).collect(), arrivals: Default::default(), dropped: Vec::new() };
      let first = self.push(side, at, key, false, entry, on)?;
      self.walks[side].steps[first].given = true;
      self.walks[side].now = entry;
    }
    if let Some(entry) = changed {
      self.walks[side].now = entry;
    }
    let now = self.walks[side].now;
    let cur = self.walks[side].cur.expect("just made");
    let had = self.walks[side].steps[cur].step.entry;
    // What it began with, and nobody here wrote.
    if at == 0 && (state.forked.is_some() || live.cut) && now != had {
      let key = if state.forked.is_some() { self.forked_from(side, state) } else { derived(&state.key, "unknown") };
      let by = Ref::State(key);
      let came = match self.resolve(&by)? {
        Some(came) => came,
        None => self.leaf(key, if state.forked.is_some() { Held::Is(now) } else { Held::Lost }),
      };
      let before = cur;
      let arrival = Arrival { before, came, by, base: had, theirs: now, hunks: OnceCell::new() };
      let on = OnTop { parents: vec![self.own(side, cur), by], arrivals: Rc::new(vec![Rc::new(arrival)]), dropped: Vec::new() };
      self.push(side, at, state.key, false, now, on)?;
      return Ok(0);
    }
    if let Some(event) = event.filter(|event| event.into != event.before) {
      // What was taken in was so on top of the state before it, which where Git had moved is
      // another than the last that was said.
      if before.is_some_and(|before| before.id != event.before)
        && let Some(was_here) = known.in_commit(self.store, Some(event.before), self.path)?
      {
        self.walks[side].name = derived(&state.key, "before");
        self.walks[side].now = was_here;
        match state.base.filter(|base| was != Some(*base)) {
          Some(base) => self.moved(side, at, was, base, moved)?,
          None => self.wrote(side, at, was_here)?,
        }
        self.walks[side].name = state.key;
        self.walks[side].now = now;
      }
      self.took(side, at, event)?;
      self.wrote(side, at, now)?;
      return Ok(1);
    }
    match state.base.filter(|base| before.is_some() && was != Some(*base)) {
      Some(base) => self.moved(side, at, was, base, moved)?,
      None => self.wrote(side, at, now)?,
    }
    Ok(0)
  }

  /// What a fork has and its commit has not came to it with the fork, as by a taking.
  fn began_with(&mut self, side: usize, at: usize) -> Result<()> {
    let base = self.known.lives[side].states[at].base;
    let Some(cur) = self.walks[side].cur else { return Ok(()) };
    let steps = &self.walks[side].steps;
    let (had, node) = (steps[cur].step.entry, steps[cur].node);
    let committed = self.known.in_commit(self.store, base, self.path)?.flatten();
    let before = self.walks[side].steps[..cur].iter().rposition(|made| !made.step.aside && made.step.entry == committed);
    let said = steps[cur].arrivals.iter().any(|arrival| arrival.theirs == had);
    let Some(before) = before.filter(|_| had != committed && !said) else { return Ok(()) };
    let arrival = Arrival { before, came: node, by: self.own(side, cur), base: committed, theirs: had, hunks: OnceCell::new() };
    let step = &mut self.walks[side].steps[cur];
    let mut arrivals = step.arrivals.to_vec();
    arrivals.push(Rc::new(arrival));
    step.arrivals = Rc::new(arrivals);
    Ok(())
  }

  /// The workspace stands on another commit than it did.
  fn moved(&mut self, side: usize, at: usize, was: Option<Id>, base: Id, moved: Option<Option<Entry>>) -> Result<()> {
    let known = self.known;
    let state = &known.lives[side].states[at];
    let (now, name) = (self.walks[side].now, self.walks[side].name);
    let cur = self.walks[side].cur.expect("begun");
    let had = self.walks[side].steps[cur].step.entry;
    let forward = was.is_none_or(|was| known.is_below(&was, &base));
    let commit = state.id == base;
    let pc = known.in_commit(self.store, was, self.path)?.flatten();
    let into = self.commit(base)?;
    if had != pc {
      for passed in state.passed.iter().rev() {
        if let Some(there) = known.in_commit(self.store, Some(*passed), self.path)?.filter(|there| *there != pc) {
          self.committed(side, *passed, there, cur)?;
        }
      }
    }
    let Some(committed) = moved else {
      // The commit says nothing of this file, nor whether it is as the commit has it: what is
      // written and not committed is told by the next state.
      if commit && now != had {
        let mut on = self.on_top(side, cur, now, state, None)?;
        on.parents.push(Ref::Commit(base));
        self.push(side, at, name, true, now, on)?;
        return Ok(());
      }
      return self.wrote(side, at, now);
    };
    let by = Ref::Commit(base);
    if forward || committed == had {
      self.committed(side, base, committed, cur)?;
    }
    if committed == had {
      let made = &self.walks[side].steps[cur];
      let on = OnTop { parents: vec![self.own(side, cur), by], arrivals: made.arrivals.clone(), dropped: made.dropped.clone() };
      self.push(side, at, derived(&name, "moved"), false, had, on)?;
      return self.wrote(side, at, now);
    }
    let arrivals = self.walks[side].steps[cur].arrivals.clone();
    // What was not committed is replaced by what the commit has, where nothing of it is back as it
    // was: it was written on, and committed, with no state of that between.
    if forward && now == committed && had != pc {
      let own = Arrival { before: cur, came: into, by, base: pc, theirs: had, hunks: OnceCell::new() };
      let mut on = !self.there(&own, committed)?.out;
      for arrival in arrivals.iter() {
        let there = self.there(arrival, committed)?;
        on &= there.is && !there.out;
      }
      if on {
        self.has(into, self.walks[side].steps[cur].node);
        let own = self.own(side, cur);
        self.walks[side].commits.push((base, own));
      }
    }
    if forward {
      let mut on = self.on_top(side, cur, now, state, (now == committed).then_some(pc))?;
      if !on.parents.contains(&by) {
        on.parents.push(by);
      }
      if committed != pc {
        let arrival = Arrival { before: cur, came: into, by, base: pc, theirs: committed, hunks: OnceCell::new() };
        let mut all = on.arrivals.to_vec();
        all.push(Rc::new(arrival));
        on.arrivals = Rc::new(all);
      }
      let step = self.push(side, at, name, false, now, on)?;
      self.walks[side].steps[step].given = now == committed;
      return Ok(());
    }
    // Another branch, or a commit made anew: what was committed on the old one is there still, and
    // not taken out here. What of it came from elsewhere and is in the file has come along.
    let mut dropped = self.walks[side].steps[cur].dropped.clone();
    let on = OnTop { parents: vec![by], arrivals: Default::default(), dropped: Vec::new() };
    let first = self.push(side, at, derived(&name, "moved"), false, committed, on)?;
    let (mut parents, mut kept) = (vec![self.own(side, first)], Vec::new());
    for arrival in arrivals.iter() {
      let there = self.there(arrival, now)?;
      if there.is && !there.out {
        parents.push(arrival.by);
        let Arrival { came, by, base, theirs, .. } = **arrival;
        kept.push(Rc::new(Arrival { before: first, came, by, base, theirs, hunks: OnceCell::new() }));
      } else {
        dropped.push(arrival.came);
      }
    }
    self.push(side, at, name, false, now, OnTop { parents, arrivals: Rc::new(kept), dropped })?;
    Ok(())
  }

  /// The state of another workspace this one was forked from, by the name it has there.
  fn forked_from(&self, side: usize, state: &State) -> Key {
    let known = self.known;
    let named = state.forked.filter(|key| known.lives[1 - side].at.contains_key(key) || known.placed.contains_key(key));
    let there =
      || known.lives[1 - side].states.iter().rfind(|there| there.id == state.id && there.forked.is_none() && there.time <= state.time);
    named.or_else(|| there().map(|there| there.key)).or(state.forked).unwrap_or(state.id)
  }

  /// What a commit made since has of this workspace's: the file as it was here, or what had come in.
  fn committed(&mut self, side: usize, commit: Id, there: Option<Entry>, cur: usize) -> Result<()> {
    let node = self.commit(commit)?;
    let made = &self.walks[side].steps[cur];
    let (had, own, arrivals) = (made.step.entry, made.node, made.arrivals.clone());
    if there == had {
      self.has(node, own);
      let own = self.own(side, cur);
      self.walks[side].commits.push((commit, own));
      return Ok(());
    }
    for arrival in arrivals.iter() {
      let found = self.there(arrival, there)?;
      if found.is && !found.out {
        self.has(node, arrival.came);
        self.walks[side].commits.push((commit, arrival.by));
      }
    }
    Ok(())
  }

  /// A taking.
  fn took(&mut self, side: usize, at: usize, event: &Event) -> Result<()> {
    let known = self.known;
    let state = &known.lives[side].states[at];
    let now = self.walks[side].now;
    let cur = self.walks[side].cur.expect("begun");
    let node = self.walks[side].steps[cur].node;
    let by = Ref::State(event.key);
    let came = match self.resolve(&by)? {
      Some(came) => self.without(came, &event.key, node),
      None => {
        let there = known.in_commit(self.store, Some(event.state), self.path)?;
        self.leaf(event.key, there.map_or(Held::Lost, Held::Is))
      }
    };
    if self.below(node)[came] {
      return Ok(());
    }
    let theirs = self.entry(came)?;
    let latest = self.latest(node, came)?;
    // Of several, one that is what the other has says that nothing came but what was here.
    let base = latest.iter().find(|(_, entry)| Some(*entry) == theirs).or(latest.first()).map(|(_, entry)| *entry);
    let base = match base {
      Some(base) => base,
      None => known.in_commit(self.store, Some(event.on), self.path)?.flatten(),
    };
    // What it changed here, and what it changed there: more, where some of that was here already.
    let had = self.walks[side].steps[cur].step.entry;
    let here = (had, now);
    let there = theirs.map_or(here, |theirs| (base, theirs));
    let mut arrivals = self.walks[side].steps[cur].arrivals.to_vec();
    // Copied by hand before it was taken, as a refusal says to, it came with that.
    let mut before = cur;
    if there.0 != there.1 {
      let whole = Arrival { before, came, by, base: there.0, theirs: there.1, hunks: OnceCell::new() };
      while self.came_with(&whole, side, before)?
        && let Some(earlier) = self.walks[side].steps[..before].iter().rposition(|made| !made.step.aside)
      {
        before = earlier;
      }
      if self.came_with(&whole, side, before)? {
        before = cur;
      }
    }
    for (n, (base, theirs)) in [here, there].into_iter().enumerate() {
      if base != theirs && (n == 0 || there != here) {
        arrivals.push(Rc::new(Arrival { before, came, by, base, theirs, hunks: OnceCell::new() }));
      }
    }
    let arrivals = Rc::new(arrivals);
    let dropped = self.walks[side].steps[cur].dropped.clone();
    let on = OnTop { parents: vec![self.own(side, cur), by], arrivals, dropped };
    // By the state's own name only where the taking made the state: a fork of it may have it
    // without what was taken there since, and a point that was written before that names it so.
    let made = event.into != event.before && !self.made_at(side, &state.key);
    let key = if made { state.key } else { derived(&state.key, &hex(&event.key)) };
    self.push(side, at, key, false, now, on)?;
    Ok(())
  }

  /// The version a state has, without what was taken in at it from a version here. That was after
  /// this taking, or before it: taken to be after, it says that more came in from there.
  fn without(&mut self, came: usize, key: &Key, here: usize) -> usize {
    if came == here || !self.below(came)[here] {
      return came;
    }
    for side in 0..2 {
      let Some(at) = self.known.lives[side].at.get(key) else { continue };
      let steps: Vec<usize> =
        self.walks[side].steps.iter().filter(|made| made.state == *at && !made.step.aside).map(|made| made.node).collect();
      return steps.into_iter().rev().find(|node| !self.below(*node)[here]).unwrap_or(came);
    }
    came
  }

  fn came_with(&mut self, arrival: &Arrival, side: usize, step: usize) -> Result<bool> {
    let there = self.there(arrival, self.walks[side].steps[step].step.entry)?;
    Ok(there.is && !there.over)
  }

  /// Whether a version was made here by this name.
  fn made_at(&self, side: usize, key: &Key) -> bool {
    self.walks[side].steps.iter().rev().any(|made| made.step.key == *key && !made.step.aside)
  }

  /// The file is another one, for whatever was done to it.
  fn wrote(&mut self, side: usize, at: usize, now: Option<Entry>) -> Result<()> {
    let cur = self.walks[side].cur.expect("begun");
    // After a commit that had another file: this one is later than that, be it as it was before.
    let asides = cur + 1..self.walks[side].steps.len();
    if self.walks[side].steps[cur].step.entry == now && asides.is_empty() {
      return Ok(());
    }
    let state = &self.known.lives[side].states[at];
    let mut on = self.on_top(side, cur, now, state, None)?;
    on.parents.extend(asides.map(|step| self.own(side, step)));
    let name = self.walks[side].name;
    let key = if self.made_at(side, &name) { derived(&name, "wrote") } else { name };
    self.push(side, at, key, false, now, on)?;
    Ok(())
  }

  /// What a version of this content is on top of, made where the file was at `cur`: that one, or
  /// where something that had come into it is wholly out again and no commit says so, the version
  /// before that came. And a version here before that was the same.
  fn on_top(&mut self, side: usize, cur: usize, now: Option<Entry>, state: &State, over: Over) -> Result<OnTop> {
    let same = self.walks[side].steps.iter().enumerate().rposition(|(n, made)| n != cur && !made.step.aside && made.step.entry == now);
    let in_same: Vec<usize> =
      same.map_or(Vec::new(), |same| self.walks[side].steps[same].arrivals.iter().map(|arrival| arrival.came).collect());
    let made = &self.walks[side].steps[cur];
    let (mut dropped, mut arrivals) = (made.dropped.clone(), made.arrivals.to_vec());
    let (mut at, mut gone) = (cur, Vec::new());
    // From before one of them, what came before that may be out as well.
    while let Some(first) = self.put_back((side, at), &arrivals, now, state, &in_same, over)? {
      at = at.min(arrivals[first].before);
      gone.extend(arrivals.drain(first..).map(|arrival| arrival.came));
      let mut then = self.walks[side].steps[at].arrivals.to_vec();
      then.retain(|arrival| !gone.contains(&arrival.came));
      arrivals.retain(|arrival| !then.iter().any(|other| other.came == arrival.came));
      then.append(&mut arrivals);
      arrivals = then;
    }
    let mut parents = vec![self.own(side, at)];
    // The commit it stands on is there still, unless that is what was gone back from.
    if at != cur
      && let Some(base) = state.base
    {
      let node = self.commit(base)?;
      let below = self.below(node);
      if !gone.iter().any(|came| below[*came]) {
        parents.push(Ref::Commit(base));
      }
    }
    dropped.extend(gone);
    if let Some(same) = same {
      parents.push(self.own(side, same));
      for arrival in self.walks[side].steps[same].arrivals.iter() {
        if !arrivals.iter().any(|other| other.came == arrival.came) {
          arrivals.push(arrival.clone());
        }
        dropped.retain(|came| *came != arrival.came);
      }
    }
    Ok(OnTop { parents, arrivals: Rc::new(arrivals), dropped })
  }

  /// The first of what came into a version that is wholly out of `now`: not where a commit has it
  /// in, and this one is on top of that commit without it, which says it was meant; nor what was
  /// in when the file was as it is now before.
  fn put_back(
    &mut self,
    (side, step): (usize, usize),
    arrivals: &[Rc<Arrival>],
    now: Option<Entry>,
    state: &State,
    in_same: &[usize],
    over: Over,
  ) -> Result<Option<usize>> {
    let had = self.walks[side].steps[step].step.entry;
    let mut committed = None;
    for (n, arrival) in arrivals.iter().enumerate() {
      let there = self.there(arrival, now)?;
      // As the file was before that came, it is gone back to, whatever else was there then.
      // So it is where that is what a commit had, which it was moved to with this in it already.
      let as_came = arrivals[..n].iter().any(|before| before.theirs == now && before.came != arrival.came);
      let back = state.restored || as_came || self.walks[side].steps[..=arrival.before].iter().any(|made| made.step.entry == now);
      // Of a file that is another than before, some of it may be out and some in: of one that is as
      // it was, only what is all in is.
      let stays = if back { there.is && there.all && !there.over } else { there.is || !there.out };
      if stays || in_same.contains(&arrival.came) || over.is_some_and(|over| over == arrival.theirs) {
        continue;
      }
      // It was out before: what came later from where it came from took it out.
      if self.there(arrival, had)?.out {
        continue;
      }
      let first = arrivals[..n].iter().position(|other| other.came == arrival.came && other.before == arrival.before).unwrap_or(n);
      if state.restored {
        return Ok(Some(first));
      }
      if committed.is_none() {
        committed = Some(match state.base {
          Some(base) => {
            let node = self.commit(base)?;
            self.below(node)
          }
          None => Vec::new(),
        });
      }
      if !committed.as_ref().is_some_and(|below| below.get(arrival.came).copied().unwrap_or(false)) {
        return Ok(Some(first));
      }
    }
    Ok(None)
  }

  /// What of an arrival is in a file, by its lines where it has any.
  fn there(&mut self, arrival: &Arrival, now: Option<Entry>) -> Result<There> {
    let (is, out, other) = (
      There { is: true, out: false, over: false, all: true },
      There { is: false, out: true, over: false, all: false },
      There { is: false, out: false, over: false, all: false },
    );
    if now == arrival.theirs {
      return Ok(is);
    }
    let (base, theirs, now) = match (arrival.base, arrival.theirs, now) {
      (Some(base), Some(theirs), Some(now)) => (base, theirs, now),
      (None, Some(_), None) => return Ok(out),
      (Some(_), None, None) => return Ok(is),
      // Written on since, or another file of that name.
      (None, Some(_), Some(_)) => return Ok(There { over: true, ..is }),
      // Removed, and there again: the one there was, or another of that name.
      (Some(base), None, Some(now)) => {
        if base.id == now.id {
          return Ok(out);
        }
        let (Some(base), Some(now)) = (self.text(&base)?, self.text(&now)?) else { return Ok(other) };
        let (gone, _) = textdiff::changed(&textdiff::lines(&base), &textdiff::lines(&now));
        return Ok(if gone.iter().filter(|gone| !**gone).count() * 2 > gone.len() { out } else { other });
      }
      (Some(_), Some(_), None) | (None, None, _) => return Ok(other),
    };
    if base.id == theirs.id {
      return Ok(if now.mode == base.mode { out } else { is });
    }
    if now.id == base.id {
      return Ok(out);
    }
    if arrival.hunks.get().is_none() {
      let found = match (self.text(&base)?, self.text(&theirs)?) {
        (Some(base), Some(theirs)) => Some(Hunks::of(base, &theirs)),
        _ => None,
      };
      let _ = arrival.hunks.set(found);
    }
    let Some(Some(hunks)) = arrival.hunks.get() else { return Ok(other) };
    if let Some([new, old]) = &hunks.told {
      if self.last.as_ref().is_none_or(|(id, _)| *id != now.id) {
        let Some(text) = self.text(&now)? else { return Ok(other) };
        self.last = Some((now.id, textdiff::lines(&text).into_iter().map(hash).collect()));
      }
      let lines = &self.last.as_ref().expect("just made").1;
      if new.iter().all(|line| lines.contains(line)) && !old.iter().any(|line| lines.contains(line)) {
        return Ok(is);
      }
    }
    let Some(now) = self.text(&now)? else { return Ok(other) };
    Ok(hunks.there(&now))
  }

  fn text(&mut self, entry: &Entry) -> Result<Option<Vec<u8>>> {
    if !regular(entry) || self.store.kind_of(&entry.id)? != Some(Kind::Blob) {
      return Ok(None);
    }
    Ok(self.store.get(&entry.id)?.filter(|bytes| !textdiff::binary(bytes)).map(|bytes| bytes.to_vec()))
  }

  /// The latest versions that two both are on top of, none of them on top of another: of those
  /// that are to be had.
  fn latest(&mut self, a: usize, b: usize) -> Result<Vec<(usize, Option<Entry>)>> {
    let (in_a, in_b) = (self.below(a), self.below(b));
    let mut both = Vec::new();
    for node in (0..self.nodes.len()).filter(|node| in_a[*node] && in_b[*node]) {
      if let Some(entry) = self.entry(node)?
        && entry.is_none_or(|entry| !regular(&entry) || self.store.contains(&entry.id))
      {
        both.push((node, entry));
      }
    }
    let mut under = vec![false; self.nodes.len()];
    let mut next: Vec<usize> = both.iter().flat_map(|(node, _)| &self.nodes[*node].parents).copied().collect();
    while let Some(at) = next.pop() {
      if !std::mem::replace(&mut under[at], true) {
        next.extend(&self.nodes[at].parents);
      }
    }
    both.retain(|(node, _)| !under[*node]);
    both.reverse();
    Ok(both)
  }

  /// The versions two are merged from: one, or where neither of several both have is on top of the
  /// other, those with what each pair of them is merged from in turn.
  pub fn bases(&mut self, a: usize, b: usize, on: Option<Entry>, deep: usize) -> Result<Bases> {
    self.pairs += 1;
    let latest = if deep < 16 && self.pairs <= PAIRS_UP_TO { self.latest(a, b)? } else { Vec::new() };
    let Some(((first, entry), rest)) = latest.split_first() else { return Ok(Bases { first: on, rest: Vec::new() }) };
    let mut bases = Bases { first: *entry, rest: Vec::new() };
    for (node, entry) in rest {
      if *entry != bases.first || !bases.rest.is_empty() {
        bases.rest.push((*entry, self.bases(*first, *node, on, deep + 1)?));
      }
    }
    Ok(bases)
  }

  /// Whether something the other has came into this one and was put back since.
  pub fn undone(&self, side: usize, both: [usize; 2]) -> bool {
    let Some(step) = self.step_at(side, self.known.lives[side].view) else { return false };
    let dropped = &self.walks[side].steps[step].dropped;
    if dropped.is_empty() {
      return false;
    }
    let (here, there) = (self.below(both[side]), self.below(both[1 - side]));
    dropped.iter().any(|came| there[*came] && !here[*came])
  }

  /// Whether `now` is what this workspace made of `old`, which it had once: nothing of what that
  /// changed is put back, and it is not what was here before that. Asked where the other has `old`
  /// from a commit: made there, it is that writer's answer to what they had.
  pub fn made_of(&mut self, side: usize, old: Option<Entry>, now: Option<Entry>, base: Option<Entry>) -> Result<bool> {
    let Some(at) = self.step_at(side, self.known.lives[side].view) else { return Ok(false) };
    let below = self.below(self.walks[side].steps[at].node);
    let other = 1 - side;
    if self.step_at(other, self.known.lives[other].view).is_some_and(|step| !self.walks[other].steps[step].given) {
      return Ok(false);
    }
    let steps = &self.walks[side].steps;
    let Some(had) = steps.iter().rposition(|made| made.step.entry == old && below[made.node]).filter(|_| old != base) else {
      return Ok(false);
    };
    if steps[..had].iter().any(|made| made.step.entry == now) {
      return Ok(false);
    }
    let arrival = Arrival { before: 0, came: 0, by: Ref::Commit(Id::default()), base, theirs: old, hunks: OnceCell::new() };
    Ok(!self.there(&arrival, now)?.out)
  }
}

fn hash(line: &[u8]) -> u64 {
  let mut hasher = std::hash::DefaultHasher::new();
  std::hash::Hasher::write(&mut hasher, line);
  std::hash::Hasher::finish(&hasher)
}

impl Hunks {
  fn of(base: Vec<u8>, theirs: &[u8]) -> Hunks {
    let all = regions(&base, theirs);
    let lines = textdiff::lines(&base);
    let had: HashSet<&[u8]> = lines.iter().copied().collect();
    let new: Vec<&[u8]> = all.iter().flat_map(|hunk| textdiff::lines(&hunk.2)).collect();
    let tells = all.iter().all(|hunk| !hunk.2.is_empty()) && !new.iter().any(|line| had.contains(line));
    let old = all.iter().flat_map(|hunk| &lines[hunk.0..hunk.1]);
    let told = tells.then(|| [new.iter().map(|line| hash(line)).collect(), old.map(|line| hash(line)).collect()]);
    Hunks { base, all, told }
  }

  fn there(&self, now: &[u8]) -> There {
    let made = regions(&self.base, now);
    let mut found = There { is: false, out: false, over: false, all: true };
    for hunk in &self.all {
      let beside: Vec<&Region> = made.iter().filter(|b| touch(hunk, b)).collect();
      let lines: HashSet<&[u8]> = beside.iter().flat_map(|(_, _, added)| textdiff::lines(added)).collect();
      let added = textdiff::lines(&hunk.2);
      // A brace or an empty line is anybody's.
      let telling: Vec<&&[u8]> =
        added.iter().filter(|line| line.iter().filter(|b| b.is_ascii_alphanumeric() || **b >= 128).count() > 2).collect();
      let is = match telling.is_empty() {
        true => added.iter().filter(|line| lines.contains(*line)).count() * 2 > added.len(),
        false => telling.iter().any(|line| lines.contains(**line)),
      };
      let all = added.iter().all(|line| lines.contains(line));
      let gone = (hunk.0..hunk.1).filter(|at| beside.iter().any(|b| b.0 <= *at && *at < b.1)).count();
      let whole = gone == hunk.1 - hunk.0;
      found.all &= whole && all;
      if is || added.is_empty() && whole {
        found.is = true;
        found.over |= !is && beside.iter().any(|b| !b.2.is_empty());
        // Of several lines side by side, one may be out: what it stood in for is there.
        found.out |= !whole && !telling.iter().all(|line| lines.contains(**line));
      } else if gone == 0 {
        found.out = true;
      }
    }
    found
  }
}

pub(crate) fn regular(entry: &Entry) -> bool {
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
