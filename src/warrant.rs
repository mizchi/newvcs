//! What a taking would undo here, and whether anything says that the other writer meant it.
//!
//! Which version is on top of which (`versions`) is worked out from what each workspace was seen
//! to have, and may be wrong where nobody looked. Wrong that way, what one wrote and the other
//! never had looks like something the other took out, and would go from its own writer's files. So
//! what is to be undone here, of what is not in the last commit both have, is looked at once more,
//! line by line and from the other side: it goes where the other wrote it themselves and it came
//! here from them; where a commit below theirs has it; or where they had it, and what they made of
//! it next is something new and not what was there before. Otherwise it stays.

use crate::manifest::Entry;
use crate::store::{Kind, Store};
use crate::textdiff;
use crate::versions::{Known, in_tree, regular};
use crate::{Id, Result};
use std::collections::HashSet;

/// What of a change may be made here.
pub(crate) enum Warrant {
  /// All of it.
  Whole,
  /// All but what it would only undo: what the file is then, and its bytes where no store has them.
  Without(Option<Entry>, Option<Vec<u8>>),
  /// What it has in the place of what is here may have been written without knowing of that.
  Doubt,
}

/// A change made here, on top of the last commit both have.
enum Item {
  /// A line that commit does not have, and one it has that is gone.
  Line(Vec<u8>),
  NoLine(Vec<u8>),
  /// Lines that say nothing each by itself, with the one before and the one after: all of it, how
  /// many lines are before them, and how many they are.
  Run(Vec<u8>, usize, usize),
  /// The file, where it has no lines to go by; that there is none; its mode.
  Whole(Entry),
  Gone,
  Mode(u32),
}

/// A change of lines: which of the older, which of the newer.
#[derive(Clone, Copy)]
struct Hunk {
  old: (usize, usize),
  new: (usize, usize),
}

/// A brace or an empty line is anybody's.
fn telling(line: &[u8]) -> bool {
  line.iter().filter(|b| b.is_ascii_alphanumeric() || **b >= 128).count() > 2
}

fn hunks(a: &[&[u8]], b: &[&[u8]]) -> Vec<Hunk> {
  let (removed, added) = textdiff::changed(a, b);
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
      out.push(Hunk { old: (from, x), new: (first, y) });
    } else {
      x += 1;
      y += 1;
    }
  }
  out
}

/// Whether two stretches have a line in common; one with none in it is in the other where it
/// stands within it or at an end.
fn meet(a: (usize, usize), b: (usize, usize)) -> bool {
  match a.0 == a.1 || b.0 == b.1 {
    true => a.0 <= b.1 && b.0 <= a.1,
    false => a.0 < b.1 && b.0 < a.1,
  }
}

/// Where some lines are, one after another: which line is the first.
fn run_in(text: &[u8], run: &[u8]) -> Option<usize> {
  let (all, run) = (textdiff::lines(text), textdiff::lines(run));
  if run.is_empty() { None } else { all.windows(run.len()).position(|at| at == run) }
}

/// A file as one version has it.
struct Seen {
  entry: Option<Entry>,
  text: Option<Vec<u8>>,
}

impl Seen {
  fn of(store: &mut Store, entry: Option<Entry>) -> Result<Seen> {
    let text = match entry.filter(regular) {
      Some(entry) if store.kind_of(&entry.id)? == Some(Kind::Blob) => {
        store.get(&entry.id)?.filter(|bytes| !textdiff::binary(bytes)).map(|bytes| bytes.to_vec())
      }
      _ => None,
    };
    Ok(Seen { entry, text })
  }

  fn given(store: &mut Store, entry: Option<Entry>, bytes: Option<&[u8]>) -> Result<Seen> {
    match bytes {
      Some(bytes) => Ok(Seen { entry, text: Some(bytes.to_vec()).filter(|bytes| !textdiff::binary(bytes)) }),
      None => Seen::of(store, entry),
    }
  }

  fn lines(&self) -> Vec<&[u8]> {
    self.text.as_deref().map_or(Vec::new(), textdiff::lines)
  }

  /// Whether it is a file whose lines can be asked about, or none.
  fn has_lines(&self) -> bool {
    self.entry.is_none() || self.text.is_some()
  }

  /// Which of these it has.
  fn has(&self, items: &[Item]) -> Vec<bool> {
    let asked: HashSet<&[u8]> =
      items.iter().filter_map(|item| if let Item::Line(line) | Item::NoLine(line) = item { Some(&line[..]) } else { None }).collect();
    let lines: HashSet<&[u8]> = match asked.is_empty() {
      true => HashSet::new(),
      false => self.lines().into_iter().filter(|line| asked.contains(line)).collect(),
    };
    let has = |item: &Item| match item {
      Item::Line(line) => lines.contains(&line[..]),
      Item::NoLine(line) => self.has_lines() && !lines.contains(&line[..]),
      Item::Run(run, ..) => self.text.as_ref().is_some_and(|text| run_in(text, run).is_some()),
      Item::Whole(entry) => self.entry == Some(*entry),
      Item::Gone => self.entry.is_none(),
      Item::Mode(mode) => self.entry.is_some_and(|entry| entry.mode == *mode),
    };
    items.iter().map(has).collect()
  }
}

/// The versions of the file one workspace had, the first of them what it began with.
struct Past {
  /// At which state.
  at: Vec<usize>,
  entries: Vec<Option<Entry>>,
  /// Which of the items each has.
  has: Vec<Vec<bool>>,
}

impl Past {
  fn of(known: &Known, store: &mut Store, side: usize, path: &[u8], items: &[Item]) -> Result<Past> {
    let live = &known.lives[side];
    let first = known.in_commit(store, live.states.first().map(|state| state.id), path)?.flatten();
    let changed = live.changed.get(path).into_iter().flatten().filter(|(at, _)| (1..=live.view).contains(at));
    let (mut at, mut entries) = (vec![0], vec![first]);
    for (state, entry) in changed {
      // A commit made of part of what is there has a file without the rest of it, which the state
      // on top of it says is there still.
      let on_top = live.states.get(state + 1).is_some_and(|next| next.base == Some(live.states[*state].id));
      let made = live.states[*state].commit && !live.states[*state].passed.is_empty();
      let state = if made && on_top && *state < live.view { state + 1 } else { *state };
      if at.last() == Some(&state) {
        at.pop();
        entries.pop();
      }
      if entries.last() != Some(entry) {
        at.push(state);
        entries.push(*entry);
      }
    }
    let mut has = Vec::new();
    for entry in &entries {
      has.push(Seen::of(store, *entry)?.has(items));
    }
    Ok(Past { at, entries, has })
  }

  /// The last versions that have an item, one after another: the first and the last of them.
  fn last_run(&self, item: usize) -> Option<(usize, usize)> {
    let last = self.has.iter().rposition(|has| has[item])?;
    let first = self.has[..last].iter().rposition(|has| !has[item]).map_or(0, |before| before + 1);
    Some((first, last))
  }
}

struct Asked<'a> {
  known: &'a Known,
  store: &'a mut Store,
  path: &'a [u8],
  /// The last commit both have.
  on: Id,
  /// The file in that commit, here, and in the state asked about there.
  was: Seen,
  ours: Seen,
}

/// A file, and its bytes where no store has them.
pub(crate) type Made = (Option<Entry>, Option<Vec<u8>>);

/// What a file comes to be here without what its own writer took out again (`Asked::withdrawn`),
/// where that is another than `becomes`.
pub(crate) fn withdrawn(
  known: &Known,
  store: &mut Store,
  (on, tree): (Id, Option<Id>),
  path: &[u8],
  [ours, theirs]: [Option<Entry>; 2],
  becomes: Option<Entry>,
  bytes: Option<&[u8]>,
) -> Result<Option<Made>> {
  if becomes.is_none() {
    return Ok(None);
  }
  let was = in_tree(store, tree, path)?;
  let was = Seen::of(store, was)?;
  let (ours, theirs) = (Seen::of(store, ours)?, Seen::of(store, theirs)?);
  let becomes = Seen::given(store, becomes, bytes)?;
  let found = Asked { known, store, path, on, was, ours }.withdrawn(&becomes, &theirs)?;
  Ok(found.map(|found| (found.entry, found.text)))
}

/// Look at what comes to be of a file here: `ours` made `becomes`, whose bytes are given where no
/// store has them, by taking in what has it as another. `tree` is that of the commit both have.
pub(crate) fn asked(
  known: &Known,
  store: &mut Store,
  (on, tree): (Id, Option<Id>),
  path: &[u8],
  ours: Option<Entry>,
  becomes: Option<Entry>,
  bytes: Option<&[u8]>,
) -> Result<Warrant> {
  let was = in_tree(store, tree, path)?;
  if ours == was || ours == becomes {
    return Ok(Warrant::Whole);
  }
  let was = Seen::of(store, was)?;
  let ours = Seen::of(store, ours)?;
  let becomes = Seen::given(store, becomes, bytes)?;
  Asked { known, store, path, on, was, ours }.of(becomes)
}

impl Asked<'_> {
  fn of(mut self, becomes: Seen) -> Result<Warrant> {
    let undone = becomes.entry == self.was.entry;
    if self.ours.entry.is_none() || !self.was.has_lines() || !self.ours.has_lines() || !becomes.has_lines() {
      let item = self.ours.entry.map_or(Item::Gone, Item::Whole);
      return Ok(match self.warranted(&[item], &[None])?[0] {
        true => Warrant::Whole,
        false if undone => Warrant::Without(self.ours.entry, None),
        false => Warrant::Doubt,
      });
    }
    let (was_lines, our_lines, new_lines) = (self.was.lines(), self.ours.lines(), becomes.lines());
    let made = hunks(&was_lines, &our_lines);
    let to_do = hunks(&our_lines, &new_lines);
    // What each of the changes to be made here undoes, of those made here before.
    let in_was: HashSet<&[u8]> = was_lines.iter().copied().collect();
    let in_ours: HashSet<&[u8]> = our_lines.iter().copied().collect();
    let in_new: HashSet<&[u8]> = new_lines.iter().copied().collect();
    let (mut items, mut of): (Vec<Item>, Vec<(usize, usize)>) = (Vec::new(), Vec::new());
    for (n, change) in to_do.iter().enumerate() {
      let gone = |line: &usize| (change.old.0..change.old.1).contains(line);
      let back = std::cell::LazyCell::new(|| new_lines[change.new.0..change.new.1].iter().copied().collect::<HashSet<&[u8]>>());
      for (m, hunk) in made.iter().enumerate().filter(|(_, hunk)| meet(change.old, hunk.new)) {
        let removed = &was_lines[hunk.old.0..hunk.old.1];
        let undoes = match hunk.new.0 == hunk.new.1 {
          true => removed.iter().any(|line| back.contains(line)),
          false => (hunk.new.0..hunk.new.1).any(|line| gone(&line)),
        };
        if !undoes {
          continue;
        }
        let before = items.len();
        for line in (hunk.new.0..hunk.new.1).filter(gone).map(|line| our_lines[line]) {
          if telling(line) && !in_was.contains(line) && !in_new.contains(line) {
            items.push(Item::Line(line.to_vec()));
          }
        }
        if hunk.new.0 == hunk.new.1 {
          items.extend(
            removed
              .iter()
              .filter(|line| telling(line) && back.contains(*line) && !in_ours.contains(*line))
              .map(|line| Item::NoLine(line.to_vec())),
          );
        }
        if items.len() == before {
          let around = hunk.new.0.saturating_sub(1)..(hunk.new.1 + 1).min(our_lines.len());
          items.push(Item::Run(our_lines[around.clone()].concat(), hunk.new.0 - around.start, hunk.new.1 - hunk.new.0));
        }
        of.resize(items.len(), (n, m));
      }
    }
    let modes = [self.was.entry, self.ours.entry, becomes.entry].map(|entry| entry.map(|entry| entry.mode));
    let mode = modes[1].filter(|_| modes[1] != modes[0] && modes[2].is_some() && modes[2] != modes[1]);
    items.extend(mode.map(Item::Mode));
    if items.is_empty() {
      return Ok(Warrant::Whole);
    }
    let places: Vec<Option<Hunk>> = of.iter().map(|(_, hunk)| Some(made[*hunk])).chain(mode.map(|_| None)).collect();
    let owned = |lines: Vec<&[u8]>| lines.into_iter().map(<[u8]>::to_vec).collect::<Vec<_>>();
    let (was_lines, our_lines, new_lines) = (owned(was_lines), owned(our_lines), owned(new_lines));
    let warranted = self.warranted(&items, &places)?;
    if warranted.iter().all(|warranted| *warranted) {
      return Ok(Warrant::Whole);
    }
    // A change that only undoes is left out; one that has something of its own there is in doubt.
    let mut left: HashSet<usize> = HashSet::new();
    for ((n, _), _) in of.iter().zip(&warranted).filter(|(_, warranted)| !**warranted) {
      let change = to_do[*n];
      let undone: Vec<&Hunk> = of.iter().filter(|(at, _)| at == n).map(|(_, hunk)| &made[*hunk]).collect();
      let ours_alone = (change.old.0..change.old.1).all(|line| undone.iter().any(|hunk| (hunk.new.0..hunk.new.1).contains(&line)));
      let as_before =
        new_lines[change.new.0..change.new.1].iter().all(|line| undone.iter().any(|hunk| was_lines[hunk.old.0..hunk.old.1].contains(line)));
      if !ours_alone || !as_before {
        return Ok(Warrant::Doubt);
      }
      left.insert(*n);
    }
    // No file any more, though there was one before what is here: removed, and not put back.
    if becomes.entry.is_none() && !left.is_empty() {
      return Ok(if undone { Warrant::Without(self.ours.entry, None) } else { Warrant::Doubt });
    }
    let mut text: Vec<u8> = Vec::new();
    let mut at = 0;
    for (_, change) in to_do.iter().enumerate().filter(|(n, _)| !left.contains(n)) {
      text.extend(our_lines[at..change.old.0].concat());
      text.extend(new_lines[change.new.0..change.new.1].concat());
      at = change.old.1;
    }
    text.extend(our_lines[at..].concat());
    let keeps_mode = mode.is_some() && !warranted[items.len() - 1];
    let mode = if keeps_mode { modes[1] } else { modes[2] }.expect("a file");
    let entry = Entry { mode, id: crate::store::object_id(Kind::Blob, &text) };
    Ok(Warrant::Without(Some(entry), Some(text)))
  }

  /// Whether the other writer is known to have undone each of these, at the place given.
  fn warranted(&mut self, items: &[Item], places: &[Option<Hunk>]) -> Result<Vec<bool>> {
    let (known, path) = (self.known, self.path);
    let there = Past::of(known, self.store, 1, path, items)?;
    let mut done = vec![false; items.len()];
    // A commit below what they have that has it: it was in, and they went on from there.
    let live = &known.lives[1];
    if let Some(base) = live.states[live.view].base {
      for commit in crate::taken::down_to(self.store, base, self.on)?.into_iter().filter(|id| *id != self.on) {
        if done.iter().all(|done| *done) {
          return Ok(done);
        }
        if let Some(entry) = known.in_commit(self.store, Some(commit), path)? {
          let has = Seen::of(self.store, entry)?.has(items);
          done.iter_mut().zip(has).for_each(|(done, has)| *done |= has);
        }
      }
    }
    let here = Past::of(known, self.store, 0, path, items)?;
    let mut back: Option<usize> = None;
    for (n, item) in items.iter().enumerate().filter(|(n, _)| !done[*n]).collect::<Vec<_>>() {
      let came = match self.first_of(0, &here, n, item)? {
        Some(first) => self.came(0, here.at[first], item)?,
        None => false,
      };
      // Theirs is on top of it, and they never had it: they have it from where this came from, or
      // from who had it from there. It is nobody's here to keep.
      let Some(run) = there.last_run(n) else {
        done[n] = came;
        continue;
      };
      if self.from(1, [&here, &there], run, n, item, true)? {
        done[n] = true;
        continue;
      }
      let put_back = match back {
        Some(back) => back,
        None => *back.insert(self.last_put_back(&there)?),
      };
      done[n] = run.1 + 1 >= put_back && self.went_on(&there, run, item, places[n], came)?;
    }
    Ok(done)
  }

  /// Whether an item came in at a state from elsewhere: as a fork, or by a taking of what has it on
  /// top of what does not.
  fn came(&mut self, side: usize, state: usize, item: &Item) -> Result<bool> {
    Ok(self.known.lives[side].states[state..].iter().any(|state| state.fork) || self.taken_in(side, state, item, false)?)
  }

  /// Whether a taking brought it; `from_others`, one from another place than where this workspace is.
  /// One that was removed and forked again under its name has what it wrote from who had taken it.
  fn taken_in(&mut self, side: usize, state: usize, item: &Item, from_others: bool) -> Result<bool> {
    let known = self.known;
    let live = &known.lives[side];
    for event in live.events.get(&state).into_iter().flatten() {
      if !(from_others && event.whose == live.whose) && !self.has(event.before, item)? && self.has(event.state, item)? {
        return Ok(true);
      }
    }
    Ok(false)
  }

  /// Whether it was taken out at a state by a taking from the other of the two (`of_other`), or from
  /// a third: it was there just before that.
  fn taken_out(&mut self, side: usize, state: usize, item: &Item, of_other: bool) -> Result<bool> {
    let known = self.known;
    let other = &known.lives[1 - side].whose;
    for event in known.lives[side].events.get(&state).into_iter().flatten() {
      if event.into != event.before && (event.whose == *other) == of_other && self.has(event.before, item)? {
        return Ok(true);
      }
    }
    Ok(false)
  }

  fn has(&mut self, state: Id, item: &Item) -> Result<bool> {
    let Some(entry) = self.known.in_commit(self.store, Some(state), self.path)? else { return Ok(false) };
    Ok(Seen::of(self.store, entry)?.has(std::slice::from_ref(item))[0])
  }

  /// The version it came with that is there last.
  fn first_of(&mut self, side: usize, past: &Past, n: usize, item: &Item) -> Result<Option<usize>> {
    let live = &self.known.lives[side];
    let Some((mut first, _)) = past.last_run(n) else { return Ok(None) };
    // Out for a while and there again on the same commit, as by a stash and its pop: by nothing that
    // was taken in, or put back from that to what was there, or to what the commit has.
    while first > 0
      && let Some(last) = past.has[..first].iter().rposition(|has| has[n])
    {
      let out = past.at[last + 1];
      let (before, now) = (&live.states[out - 1], &live.states[past.at[first]]);
      let took = live.events.get(&out).into_iter().flatten().any(|event| event.into != event.before);
      // Committed with it in, and only then taken out.
      let committed =
        live.states[out].base == now.base && (self.taken_out(side, out, item, true)? || self.taken_out(side, out, item, false)?);
      let back = now.restored || self.known.in_commit(self.store, now.base, self.path)? == Some(past.entries[first]);
      if before.base != now.base && !(committed && back) || took && !back {
        break;
      }
      first = past.has[..last].iter().rposition(|has| !has[n]).map_or(0, |before| before + 1);
    }
    Ok(Some(first))
  }

  /// Whether one of the two wrote it, and it came to the other from elsewhere: `pasts` are those of
  /// both, `run` where the one had it. `by_commit`, a commit it came with counts as from elsewhere.
  fn from(&mut self, side: usize, pasts: [&Past; 2], run: (usize, usize), n: usize, item: &Item, by_commit: bool) -> Result<bool> {
    let live = &self.known.lives[side];
    let first = pasts[side].at[run.0];
    // What they began with, and what a commit brought, may be anybody's. But what was written and
    // taken out before a fork was by the one it is a fork of, and that says as much as there.
    let gone = pasts[side].at.get(run.1 + 1);
    let fork = live.states[first..].iter().position(|state| state.fork).map(|n| first + n);
    let began_with = fork.is_some_and(|fork| gone.is_none_or(|gone| *gone >= fork));
    if run.0 == 0 && live.cut || began_with || self.taken_in(side, first, item, true)? {
      return Ok(false);
    }
    // Taken out by the other, and only taken in here so, it is the other's to have back.
    if let Some(gone) = gone
      && self.taken_out(side, *gone, item, true)?
    {
      return Ok(false);
    }
    let base = live.states[first].base;
    if first == 0 || base != live.states[first - 1].base {
      let brought = self.known.in_commit(self.store, base, self.path)?;
      if brought.is_none_or(|entry| Some(entry) == pasts[side].entries.get(run.0).copied())
        || Seen::of(self.store, brought.flatten())?.has(std::slice::from_ref(item))[0]
      {
        return Ok(false);
      }
    }
    let (other, live) = (pasts[1 - side], &self.known.lives[1 - side]);
    let Some(first) = self.first_of(1 - side, other, n, item)? else { return Ok(false) };
    let at = other.at[first];
    if self.came(1 - side, at, item)? {
      return Ok(true);
    }
    // It came with a commit: made there, or here of what was written here as well.
    if !by_commit || at == 0 || live.states[at].base == live.states[at - 1].base {
      return Ok(false);
    }
    let brought = self.known.in_commit(self.store, live.states[at].base, self.path)?.flatten();
    Ok(Seen::of(self.store, brought)?.has(std::slice::from_ref(item))[0])
  }

  /// What the file comes to be without what its own writer took out again, and the other has from
  /// them: which of the two took it out is told by who wrote it, whatever came between.
  fn withdrawn(&mut self, becomes: &Seen, theirs: &Seen) -> Result<Option<Seen>> {
    let known = self.known;
    for side in 0..2 {
      let (without, with) = if side == 0 { (&self.ours, theirs) } else { (theirs, &self.ours) };
      if !becomes.has_lines() || !without.has_lines() || !with.has_lines() {
        continue;
      }
      let (new_lines, lines) = (becomes.lines(), without.lines());
      let known_lines: HashSet<&[u8]> = self.was.lines().into_iter().chain(lines.iter().copied()).collect();
      let there: HashSet<&[u8]> = with.lines().into_iter().collect();
      let asked = |line: &&&[u8]| telling(line) && !known_lines.contains(**line) && there.contains(**line);
      let mut items: Vec<Item> = new_lines.iter().filter(asked).map(|line| Item::Line(line.to_vec())).collect();
      if without.entry.is_none() && self.was.entry.is_none() && becomes.entry == with.entry {
        items.extend(becomes.entry.map(Item::Whole));
      }
      if items.is_empty() {
        continue;
      }
      let (lines, new_lines): (Vec<Vec<u8>>, Vec<Vec<u8>>) =
        (lines.iter().map(|line| line.to_vec()).collect(), new_lines.iter().map(|line| line.to_vec()).collect());
      let entry = without.entry;
      let wrote = Past::of(known, self.store, side, self.path, &items)?;
      let runs: Vec<Option<(usize, usize)>> = (0..items.len()).map(|n| wrote.last_run(n)).collect();
      if runs.iter().all(|run| run.is_none()) {
        continue;
      }
      let other = Past::of(known, self.store, 1 - side, self.path, &items)?;
      let pasts = if side == 0 { [&wrote, &other] } else { [&other, &wrote] };
      let (mut gone, mut whole) = (HashSet::new(), false);
      for (n, item) in items.iter().enumerate() {
        let Some(run) = runs[n] else { continue };
        // Gone with a move to another commit, it is where it was committed.
        let Some(at) = wrote.at.get(run.1 + 1) else { continue };
        let (state, before) = (&known.lives[side].states[*at], &known.lives[side].states[*at - 1]);
        if state.base != before.base && state.passed.is_empty() || !self.from(side, pasts, run, n, item, false)? {
          continue;
        }
        match item {
          Item::Line(line) => _ = gone.insert(&line[..]),
          _ => whole = true,
        }
      }
      let own = |line: &Vec<u8>| !telling(line) || gone.contains(&line[..]);
      if entry.is_none() {
        if whole || !gone.is_empty() && new_lines.iter().all(own) {
          return Ok(Some(Seen { entry: None, text: None }));
        }
        continue;
      }
      let (old, new): (Vec<&[u8]>, Vec<&[u8]>) = (new_lines.iter().map(|l| &l[..]).collect(), lines.iter().map(|l| &l[..]).collect());
      let (mut text, mut at) = (Vec::new(), 0);
      for change in hunks(&old, &new) {
        let out = &new_lines[change.old.0..change.old.1];
        if out.iter().any(|line| gone.contains(&line[..])) && out.iter().all(own) {
          text.extend(old[at..change.old.0].concat());
          text.extend(new[change.new.0..change.new.1].concat());
          at = change.old.1;
        }
      }
      if at > 0 {
        text.extend(old[at..].concat());
        let mode = becomes.entry.or(entry).expect("a file").mode;
        return Ok(Some(Seen { entry: Some(Entry { mode, id: crate::store::object_id(Kind::Blob, &text) }), text: Some(text) }));
      }
    }
    Ok(None)
  }

  /// The last version of theirs that is the file put back: nothing is in it of what was written in the
  /// one before. What was done to it until then was given up with that. The first, where none is.
  fn last_put_back(&mut self, there: &Past) -> Result<usize> {
    let states = &self.known.lives[1].states;
    let was: HashSet<Vec<u8>> = self.was.lines().into_iter().map(<[u8]>::to_vec).collect();
    let mut after: Option<Seen> = None;
    for n in (1..there.entries.len()).rev() {
      let now = match after.take() {
        Some(now) => now,
        None => Seen::of(self.store, there.entries[n])?,
      };
      let before = Seen::of(self.store, there.entries[n - 1])?;
      let written: HashSet<&[u8]> = before.lines().into_iter().filter(|line| telling(line) && !was.contains(*line)).collect();
      let stays = written.is_empty() || now.lines().iter().any(|line| written.contains(line));
      // What that had taken out is there again, or it had only put something in.
      let had: HashSet<&[u8]> = before.lines().into_iter().collect();
      let in_now: HashSet<&[u8]> = now.lines().into_iter().collect();
      let mut out = was.iter().filter(|line| !had.contains(&line[..])).peekable();
      let back = out.peek().is_none() || out.any(|line| in_now.contains(&line[..]));
      if states[there.at[n]].restored || now.entry == self.was.entry || !stays && back && now.text.is_some() {
        return Ok(n);
      }
      after = Some(before);
    }
    Ok(0)
  }

  /// Whether something else of the same kind, not committed, was there before a state of theirs and
  /// is as it was: what puts a workspace back to its commit would have taken that along, and this
  /// file was seen to by itself.
  fn alone(&mut self, state: usize) -> Result<bool> {
    let (known, live) = (self.known, &self.known.lives[1]);
    let Some(before) = state.checked_sub(1) else { return Ok(false) };
    for (path, all) in live.changed.iter().filter(|(path, _)| &path[..] != self.path) {
      let last = all.partition_point(|(at, _)| *at <= before);
      let Some((_, entry)) = last.checked_sub(1).map(|last| all[last]) else { continue };
      if all.get(last).is_some_and(|(at, _)| *at == state) {
        continue;
      }
      let mut stays = true;
      for base in [live.states[before].base, live.states[state].base] {
        stays &= known.in_commit(self.store, base, path)?.is_some_and(|had| had != entry && had.is_some() == self.was.entry.is_some());
      }
      if stays {
        return Ok(true);
      }
    }
    Ok(false)
  }

  /// Whether the other had it, and what they had next in its place is something new.
  fn went_on(&mut self, there: &Past, run: (usize, usize), item: &Item, place: Option<Hunk>, came: bool) -> Result<bool> {
    let next = run.1 + 1;
    let live = &self.known.lives[1];
    let Some(at) = there.at.get(next).filter(|at| !live.states[**at].restored) else { return Ok(false) };
    // Taken in from a third workspace so, it was asked about there. But whoever wrote it is asked
    // for a reason by each.
    if came && self.taken_out(1, *at, item, false)? {
      return Ok(true);
    }
    let (had, now) = (there.entries[run.1], there.entries[next]);
    if there.entries[..run.0].contains(&now) || now == self.was.entry {
      return Ok(false);
    }
    let was_lines = self.was.lines();
    // There is one again, and not the one there was: nothing of anybody's goes with it.
    if matches!(item, Item::Gone) {
      return Ok(true);
    }
    if now.is_none() || matches!(item, Item::Whole(_)) {
      return Ok(self.was.entry.is_some() || now.is_some() && self.alone(there.at[next])?);
    }
    let Some(place) = place else { return Ok(false) };
    let (had, now) = (Seen::of(self.store, had)?, Seen::of(self.store, now)?);
    let (had_lines, now_lines) = (had.lines(), now.lines());
    let changes = hunks(&had_lines, &now_lines);
    let of_it = match item {
      Item::Line(line) => changes.iter().find(|change| had_lines[change.old.0..change.old.1].contains(&&line[..])),
      Item::Run(run, before, many) if *many > 0 => {
        let at = had.text.as_ref().and_then(|text| run_in(text, run)).map_or(0, |at| at + before);
        changes.iter().find(|change| change.old.0 < at + many && at < change.old.1)
      }
      Item::NoLine(line) => changes.iter().find(|change| now_lines[change.new.0..change.new.1].contains(&&line[..])),
      _ => None,
    };
    let Some(change) = of_it else { return Ok(false) };
    let (in_had, in_now): (HashSet<&[u8]>, HashSet<&[u8]>) = (had_lines.iter().copied().collect(), now_lines.iter().copied().collect());
    // Something else that was written in the file, and is in no commit there, is as it was: putting
    // the file back would have taken that along.
    let base = self.known.in_commit(self.store, live.states[*at].base, self.path)?;
    if let Some(base) = base {
      let base = Seen::of(self.store, base)?;
      let committed: HashSet<&[u8]> = base.lines().into_iter().chain(was_lines.iter().copied()).collect();
      let changed = |line: &usize| changes.iter().any(|change| (change.old.0..change.old.1).contains(line));
      for hunk in hunks(&was_lines, &had_lines).iter().filter(|hunk| !meet(hunk.new, change.old)) {
        if (hunk.new.0..hunk.new.1).any(|n| telling(had_lines[n]) && !committed.contains(had_lines[n]) && !changed(&n)) {
          return Ok(true);
        }
      }
    }
    // Most of what was written there with it is there still: it was changed among the rest.
    let our_lines = self.ours.lines();
    let beside = our_lines[place.new.0..place.new.1].iter().filter(|line| telling(line) && in_had.contains(*line));
    let (stays, goes): (Vec<&&[u8]>, Vec<&&[u8]>) = beside.partition(|line| in_now.contains(**line));
    if stays.len() > goes.len() {
      return Ok(true);
    }
    if let Item::Run(_, _, many) = item
      && 2 * (change.old.1 - change.old.0) < *many
    {
      return Ok(true);
    }
    if matches!(item, Item::NoLine(_)) {
      return Ok(false);
    }
    // In the place of nothing, a line of theirs says as well that it was taken out before that.
    let stood = &was_lines[place.old.0..place.old.1];
    let new_lines = &now_lines[change.new.0..change.new.1];
    if stood.is_empty() || new_lines.iter().any(|line| stood.contains(line)) {
      return Ok(false);
    }
    let mut before: HashSet<Vec<u8>> = was_lines.iter().map(|line| line.to_vec()).collect();
    for entry in &there.entries[..run.0] {
      before.extend(Seen::of(self.store, *entry)?.lines().into_iter().map(<[u8]>::to_vec));
    }
    let plain = matches!(item, Item::Run(..));
    let new = |line: &&[u8]| !plain && !telling(line) || in_had.contains(*line) || !before.contains(*line);
    Ok(new_lines.iter().all(new) && !stood.iter().any(|line| telling(line) && in_now.contains(*line) && !in_had.contains(*line)))
  }
}
