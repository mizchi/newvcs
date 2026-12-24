//! What a workspace knows of its files: for each path, the entry of the
//! commit it was last recorded as, and the size and time the file had then.
//!
//! The index is read by every command and changed by most, so neither may
//! cost in proportion to the workspace. It is two files:
//!
//! - `index`: every entry, sorted by path, behind a table of offsets. It is
//!   mapped into memory and searched in place; opening it reads nothing.
//! - `index.log`: the entries set or removed since `index` was written,
//!   appended a record at a time.
//!
//! A command opens the map, replays the log (a handful of records) and, if
//! it changes anything, appends to the log. Recording one edited file in a
//! workspace of a hundred thousand costs one record. When the log has grown
//! to a fraction of the index the two are merged into a new `index`; when it
//! has grown only by saying the same paths again, it is written again with
//! the last record of each.

use crate::manifest::Entry;
use crate::{Id, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What the index knows of one file. A file whose `size`, `mtime` and
/// `ctime` are still these is taken to still have the entry's id.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Indexed {
  pub entry: Entry,
  pub size: u64,
  /// Nanoseconds since the epoch; 0 for "do not trust, look at the file".
  pub mtime: u128,
  /// When the file's bytes or its attributes last changed, by the file
  /// system's own account, which nobody can set: nanoseconds since the
  /// epoch. A file can be given back its size and its `mtime` after an
  /// edit; not this. 0 for "not known yet": it is noted the next time the
  /// file is looked at and found unchanged otherwise.
  pub ctime: u64,
}

/// The index file's first bytes: with `ctime` in each entry, and as it was before.
const MAGIC: &[u8; 8] = b"nvindex2";
const MAGIC_BEFORE: &[u8; 8] = b"nvindex1";
const HEADER: usize = 16;
/// mode, id, size, mtime, ctime.
const FIXED: usize = 4 + 32 + 8 + 16 + 8;
/// An entry as it was written before `ctime` was kept.
const FIXED_BEFORE: usize = 4 + 32 + 8 + 16;
/// A record of the log: a path removed, set as before `ctime` was kept, or set.
const REMOVED: u8 = 0;
const SET_BEFORE: u8 = 1;
const SET: u8 = 2;
/// The log is merged into the index once it holds a quarter as many entries as the index, and at
/// least this many: an index of a few hundred files is cheaper written again than read back from a
/// log of as many (the thirty-second round's practicality evaluation: the first look after a
/// commit of 129 files noted each of them in the log, and every `status` after read it into a map).
const MERGE_AT: usize = 16;
/// The log is written again, the last record of each path and no other, once it is longer than
/// this and than twice what those come to: every command reads it whole.
const LOG_KEPT: usize = 16 << 10;

fn put_fixed(out: &mut Vec<u8>, i: &Indexed) {
  out.extend_from_slice(&i.entry.mode.to_le_bytes());
  out.extend_from_slice(&i.entry.id);
  out.extend_from_slice(&i.size.to_le_bytes());
  out.extend_from_slice(&i.mtime.to_le_bytes());
  out.extend_from_slice(&i.ctime.to_le_bytes());
}

/// A record of the log: a path, and what it is set to (`None`: removed).
fn put_record(out: &mut Vec<u8>, path: &[u8], value: Option<&Indexed>) {
  out.push(if value.is_some() { SET } else { REMOVED });
  out.extend_from_slice(&(path.len() as u32).to_le_bytes());
  out.extend_from_slice(path);
  if let Some(indexed) = value {
    put_fixed(out, indexed);
  }
}

fn fixed(f: &[u8]) -> Indexed {
  let id: Id = f[4..36].try_into().unwrap();
  Indexed {
    entry: Entry { mode: u32::from_le_bytes(f[..4].try_into().unwrap()), id },
    size: u64::from_le_bytes(f[36..44].try_into().unwrap()),
    mtime: u128::from_le_bytes(f[44..60].try_into().unwrap()),
    // An entry written before `ctime` was kept has none.
    ctime: f.get(60..68).map_or(0, |bytes| u64::from_le_bytes(bytes.try_into().unwrap())),
  }
}

pub struct Index {
  dir: PathBuf,
  base: Option<memmap2::Mmap>,
  count: usize,
  /// How long an entry of `base` is: it may have been written before `ctime` was kept.
  fixed: usize,
  /// Entries set (`Some`) or removed (`None`) since the base was written.
  overlay: BTreeMap<Vec<u8>, Option<Indexed>>,
  /// Log records made by this process and not yet appended.
  pending: Vec<u8>,
  /// How much of the log is whole records, as this process read it: what follows is a record a
  /// write that failed or was killed left part of, and is cut before anything is appended.
  log_end: u64,
  /// Written in another boot of the machine than this one: what the file system said of a file
  /// then may have been on the disk without its bytes, and no entry from then vouches for one.
  in_doubt: bool,
}

/// The boot of the machine the index's sizes and times are of (`crate::boot_id`).
const BOOT: &str = "index.boot";

/// An entry whose size and time do not vouch for the file: it is looked at.
fn doubted(mut indexed: Indexed) -> Indexed {
  indexed.mtime = 0;
  indexed
}

/// Which entries a walk of the disk came across.
pub struct Seen {
  /// Which of the base's entries, by number: a walk of one directory notes what it came across,
  /// and costs nothing in the size of the index (a map of every entry for each directory walked
  /// was most of what a walk of a tree of small directories did).
  base: Vec<u32>,
  other: BTreeSet<Vec<u8>>,
}

impl Seen {
  /// Take in what another walk of the same index came across.
  pub fn merge(&mut self, other: Seen) {
    self.base.extend(other.base);
    self.other.extend(other.other);
  }
}

impl Index {
  /// Open the index kept in a workspace's metadata directory. A missing or
  /// damaged file is an empty index: everything is then looked at afresh.
  /// Whether the index in `dir` was written in another boot of the machine: the machine went
  /// down since, and the index may be ahead of where the workspace's file says it stands.
  pub fn of_another_boot(dir: &Path) -> bool {
    (dir.join("index").exists() || dir.join("index.log").exists())
      && crate::boot_id().is_some_and(|now| std::fs::read_to_string(dir.join(BOOT)).map_or(true, |then| then.trim() != now))
  }

  /// An index that vouches for nothing, written whole when it is saved.
  pub fn empty(dir: &Path) -> Index {
    Index {
      dir: dir.to_path_buf(),
      base: None,
      count: 0,
      fixed: FIXED,
      overlay: BTreeMap::new(),
      pending: Vec::new(),
      log_end: 0,
      in_doubt: true,
    }
  }

  pub fn open(dir: &Path) -> Index {
    let mut index = Index {
      dir: dir.to_path_buf(),
      base: None,
      count: 0,
      fixed: FIXED,
      overlay: BTreeMap::new(),
      pending: Vec::new(),
      log_end: 0,
      in_doubt: false,
    };
    // SAFETY: the file is replaced by rename, never written in place.
    if let Ok(file) = std::fs::File::open(dir.join("index"))
      && let Ok(map) = unsafe { memmap2::Mmap::map(&file) }
      && map.len() >= HEADER
      && (&map[..8] == MAGIC || &map[..8] == MAGIC_BEFORE)
    {
      index.fixed = if &map[..8] == MAGIC { FIXED } else { FIXED_BEFORE };
      let count = u64::from_le_bytes(map[8..16].try_into().unwrap()) as usize;
      let table_end = HEADER.saturating_add(count.saturating_add(1).saturating_mul(8));
      let last = |m: &[u8]| u64::from_le_bytes(m[table_end - 8..table_end].try_into().unwrap()) as usize;
      if table_end <= map.len() && table_end + last(&map) == map.len() {
        // Every record where the table says it is, and long enough to be one: a table that says
        // otherwise is damage, and a damaged index is an empty one.
        let at = |k: usize| u64::from_le_bytes(map[HEADER + k * 8..HEADER + k * 8 + 8].try_into().unwrap());
        let fixed = index.fixed as u64;
        if at(0) == 0 && (0..count).all(|k| at(k + 1) >= at(k) + fixed) {
          (index.count, index.base) = (count, Some(map));
        }
      }
    }
    // A record cut short by a crash ends the replay; what came before it stands.
    let log = std::fs::read(dir.join("index.log")).unwrap_or_default();
    index.in_doubt = (index.count > 0 || !log.is_empty())
      && crate::boot_id().is_some_and(|now| std::fs::read_to_string(dir.join(BOOT)).map_or(true, |then| then.trim() != now));
    let in_doubt = index.in_doubt;
    let overlay = &mut index.overlay;
    index.log_end = records(&log, |path, value| {
      overlay.insert(path.to_vec(), value.map(|v| if in_doubt { doubted(v) } else { v }));
    }) as u64;
    index
  }

  /// Write a fresh index holding exactly `entries`, and no log.
  pub fn create(dir: &Path, mut entries: Vec<(Vec<u8>, Indexed)>) -> Result<()> {
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let records: usize = entries.iter().map(|(p, _)| p.len() + FIXED).sum();
    let mut out = Vec::with_capacity(HEADER + (entries.len() + 1) * 8 + records);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    let mut at = 0u64;
    for (path, _) in &entries {
      out.extend_from_slice(&at.to_le_bytes());
      at += (path.len() + FIXED) as u64;
    }
    out.extend_from_slice(&at.to_le_bytes());
    for (path, indexed) in &entries {
      out.extend_from_slice(path);
      put_fixed(&mut out, indexed);
    }
    let fail = |e: std::io::Error| format!("cannot write the workspace index: {e}");
    std::fs::create_dir_all(dir).map_err(fail)?;
    let temp = crate::temporary_for(&dir.join("index"));
    std::fs::write(&temp, out).and_then(|_| std::fs::rename(&temp, dir.join("index"))).map_err(fail)?;
    match std::fs::remove_file(dir.join("index.log")) {
      Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(fail(e)),
      _ => {}
    }
    // The entries just written are of this boot (those in doubt were written as such).
    if let Some(now) = crate::boot_id()
      && std::fs::read_to_string(dir.join(BOOT)).map_or(true, |then| then.trim() != now)
    {
      crate::write_whole(&dir.join(BOOT), format!("{now}\n"))?;
    }
    Ok(())
  }

  fn base_at(&self, i: usize) -> (&[u8], Indexed) {
    let map = self.base.as_ref().expect("an index with entries has a base");
    let offset = |k: usize| u64::from_le_bytes(map[HEADER + k * 8..HEADER + k * 8 + 8].try_into().unwrap()) as usize;
    let records = HEADER + (self.count + 1) * 8;
    let record = &map[records + offset(i)..records + offset(i + 1)];
    let (path, f) = record.split_at(record.len() - self.fixed);
    (path, if self.in_doubt { doubted(fixed(f)) } else { fixed(f) })
  }

  /// The path of the base's entry `i`, and nothing decoded of the rest: what a search compares.
  fn base_path(&self, i: usize) -> &[u8] {
    let map = self.base.as_ref().expect("an index with entries has a base");
    let offset = |k: usize| u64::from_le_bytes(map[HEADER + k * 8..HEADER + k * 8 + 8].try_into().unwrap()) as usize;
    let records = HEADER + (self.count + 1) * 8;
    &map[records + offset(i)..records + offset(i + 1) - self.fixed]
  }

  fn base_find(&self, path: &[u8]) -> Option<usize> {
    let (mut lo, mut hi) = (0, self.count);
    while lo < hi {
      let mid = (lo + hi) / 2;
      match self.base_path(mid).cmp(path) {
        std::cmp::Ordering::Less => lo = mid + 1,
        std::cmp::Ordering::Greater => hi = mid,
        std::cmp::Ordering::Equal => return Some(mid),
      }
    }
    None
  }

  pub fn get(&self, path: &[u8]) -> Option<Indexed> {
    match self.overlay.get(path) {
      Some(value) => *value,
      None => self.base_find(path).map(|i| self.base_at(i).1),
    }
  }

  /// Whether the index holds anything below this directory.
  pub fn has_under(&self, dir: &[u8]) -> bool {
    let below = |path: &[u8]| path.len() > dir.len() && path.starts_with(dir) && path[dir.len()] == b'/';
    if self.overlay.iter().any(|(path, value)| value.is_some() && below(path)) {
      return true;
    }
    // The first entry at or after `dir/` is under it, or nothing is.
    let prefix = [dir, b"/"].concat();
    let (mut lo, mut hi) = (0, self.count);
    while lo < hi {
      let mid = (lo + hi) / 2;
      if self.base_path(mid) < prefix.as_slice() { lo = mid + 1 } else { hi = mid }
    }
    (lo..self.count).map(|i| self.base_path(i)).take_while(|path| below(path)).any(|path| !self.overlay.contains_key(path))
  }

  /// The paths the index holds below this directory, in path order: a search for where they
  /// begin, and no look at any other.
  pub fn paths_under(&self, dir: &[u8]) -> Vec<Vec<u8>> {
    let prefix = [dir, b"/"].concat();
    let below = |path: &[u8]| path.starts_with(&prefix);
    let (mut lo, mut hi) = (0, self.count);
    while lo < hi {
      let mid = (lo + hi) / 2;
      if self.base_path(mid) < prefix.as_slice() { lo = mid + 1 } else { hi = mid }
    }
    let mut paths: BTreeSet<Vec<u8>> = (lo..self.count)
      .map(|i| self.base_at(i).0)
      .take_while(|path| below(path))
      .filter(|path| !self.overlay.contains_key(*path))
      .map(<[u8]>::to_vec)
      .collect();
    paths.extend(
      self
        .overlay
        .range(prefix.clone()..)
        .take_while(|(path, _)| below(path))
        .filter(|(_, value)| value.is_some())
        .map(|(path, _)| path.clone()),
    );
    paths.into_iter().collect()
  }

  pub fn insert(&mut self, path: Vec<u8>, indexed: Indexed) {
    put_record(&mut self.pending, &path, Some(&indexed));
    self.overlay.insert(path, Some(indexed));
  }

  /// `insert`, where what is set is what the tree has at the path: a file there takes the files
  /// the index had below it, and a file below takes one the index had where a directory now is
  /// (eighty-sixth round: a commit of a file staged where a directory had been left the index
  /// with both, and the files in the directory were looked at by no walk and published by no
  /// commit). A look at the path's directories and a search for what is below it, no more.
  pub fn insert_in_tree(&mut self, path: Vec<u8>, indexed: Indexed) {
    for below in self.paths_under(&path) {
      self.remove(&below);
    }
    let mut upto = 0;
    while let Some(slash) = path[upto..].iter().position(|&b| b == b'/') {
      let parent = &path[..upto + slash];
      upto += slash + 1;
      if self.get(parent).is_some() {
        let parent = parent.to_vec();
        self.remove(&parent);
      }
    }
    self.insert(path, indexed);
  }

  pub fn remove(&mut self, path: &[u8]) {
    put_record(&mut self.pending, path, None);
    self.overlay.insert(path.to_vec(), None);
  }

  /// About how many files the index has: those of its base and those set or removed since.
  pub fn size(&self) -> usize {
    self.count + self.overlay.len()
  }

  pub fn seen(&self) -> Seen {
    Seen { base: Vec::new(), other: BTreeSet::new() }
  }

  /// `get`, noting in `seen` that the path was come across.
  pub fn get_noting(&self, seen: &mut Seen, path: &[u8]) -> Option<Indexed> {
    if let Some(value) = self.overlay.get(path) {
      seen.other.insert(path.to_vec());
      return *value;
    }
    let i = self.base_find(path)?;
    seen.base.push(i as u32);
    Some(self.base_at(i).1)
  }

  /// The entries a walk did not come across: files that are gone.
  pub fn unseen(&self, seen: &Seen) -> Vec<(Vec<u8>, Indexed)> {
    let mut out = Vec::new();
    let mut came = vec![false; self.count];
    for &i in &seen.base {
      came[i as usize] = true;
    }
    for i in (0..self.count).filter(|&i| !came[i]) {
      let (path, indexed) = self.base_at(i);
      if !self.overlay.contains_key(path) {
        out.push((path.to_vec(), indexed));
      }
    }
    out.extend(self.overlay.iter().filter(|(path, _)| !seen.other.contains(*path)).filter_map(|(path, v)| Some((path.clone(), (*v)?))));
    out
  }

  /// Every entry, in path order. The base is in path order (`create` sorts it, and lookups
  /// search it so), and so is the overlay: the two are merged as they are read.
  pub fn entries(&self) -> Vec<(Vec<u8>, Indexed)> {
    self.entries_borrowed().into_iter().map(|(path, indexed)| (path.to_vec(), indexed)).collect()
  }

  /// `entries`, each path where the index holds it: nothing is copied.
  pub fn entries_borrowed(&self) -> Vec<(&[u8], Indexed)> {
    let mut all: Vec<(&[u8], Indexed)> = Vec::with_capacity(self.count + self.overlay.len());
    let mut overlay = self.overlay.iter().peekable();
    for i in 0..self.count {
      let (path, indexed) = self.base_at(i);
      // One entry for a path, should the base ever hold one twice.
      if all.last().is_some_and(|(last, _)| *last == path) {
        continue;
      }
      // What the overlay has before this path, and what it says of this one.
      let mut replaced = false;
      while let Some((other, value)) = overlay.peek() {
        match other.as_slice().cmp(path) {
          std::cmp::Ordering::Greater => break,
          order => {
            replaced |= order == std::cmp::Ordering::Equal;
            if let Some(value) = value {
              all.push((other.as_slice(), *value));
            }
            overlay.next();
          }
        }
      }
      if !replaced {
        all.push((path, indexed));
      }
    }
    all.extend(overlay.filter_map(|(path, value)| Some((path.as_slice(), (*value)?))));
    all
  }

  /// Make what this process changed durable: appended to the log, or, once
  /// the log is large beside the index, merged into a new index.
  pub fn save(&mut self) -> Result<()> {
    if self.pending.is_empty() {
      return Ok(());
    }
    // An index from another boot is written again whole, each entry not looked at since in
    // doubt, before the log may say anything of this one. So is one that has nothing but a log:
    // every open of it reads the log into a map, where an index is mapped and searched (the
    // thirty-second round's practicality evaluation: a workspace of 129 files kept its first
    // commit's entries as a log, and each `status` read it twice).
    if self.in_doubt || self.base.is_none() || self.overlay.len() >= MERGE_AT.max(self.count / 4) || self.fixed != FIXED {
      let entries = self.entries();
      // The mapping of the old file goes before the file does.
      (self.base, self.count) = (None, 0);
      Index::create(&self.dir, entries)?;
      *self = Index::open(&self.dir);
      return Ok(());
    }
    let fail = |e: std::io::Error| format!("cannot write the workspace index: {e}");
    // A log begun where there was no index says which boot it is of before it says anything: else
    // the next open takes it for another boot's, and every entry in it is looked at again
    // (twenty-third round: a workspace's first commit was read again whole by the next look).
    if let Some(now) = crate::boot_id()
      && !self.dir.join(BOOT).exists()
    {
      std::fs::create_dir_all(&self.dir).map_err(fail)?;
      crate::write_whole(&self.dir.join(BOOT), format!("{now}\n"))?;
    }
    use std::os::unix::fs::FileExt;
    crate::workspace::still_held(&self.dir)?;
    let log =
      std::fs::File::options().read(true).write(true).create(true).truncate(false).open(self.dir.join("index.log")).map_err(fail)?;
    let len = log.metadata().map_err(fail)?.len();
    // After the last whole record: what follows it is what a write that failed or was killed
    // left of one, and the next record written after that would be read as its end (twenty-ninth
    // round: a path nobody had, or every record after it not read at all). Only this, which
    // appends, cuts it; whoever only reads stops at it. Where the log is not as long as it was read
    // to be, it is read from its start: it may be another, written again or begun anew since.
    let as_read = len == self.log_end;
    let start = if as_read {
      len
    } else {
      let mut whole = vec![0u8; len as usize];
      log.read_exact_at(&mut whole, 0).map_err(fail)?;
      records(&whole, |_, _| {}) as u64
    };
    if start < len {
      log.set_len(start).map_err(|e| format!("cannot cut the workspace index's torn end: {e}"))?;
    }
    // All of it or none: a write that fails part-way (a full disk) is cut back to where it began.
    if let Err(e) = log.write_all_at(&self.pending, start) {
      let _ = log.set_len(start);
      return Err(fail(e));
    }
    self.log_end = start + self.pending.len() as u64;
    self.pending.clear();
    // What this process has over the index is all the log says, unless another wrote to it.
    if as_read && self.log_end > LOG_KEPT as u64 {
      let kept: usize = self.overlay.iter().map(|(path, value)| 5 + path.len() + value.map_or(0, |_| FIXED)).sum();
      if self.log_end > 2 * kept as u64 {
        let mut again = Vec::with_capacity(kept);
        for (path, value) in &self.overlay {
          put_record(&mut again, path, value.as_ref());
        }
        // What there was to save is saved: a log that could not be written shorter stays as it is.
        if crate::write_whole(&self.dir.join("index.log"), &again).is_ok() {
          self.log_end = again.len() as u64;
        }
      }
    }
    Ok(())
  }
}

/// Read the records of a log, each a path and what it was set to (`None`: removed), up to the
/// first that is not whole; returns how many bytes the whole ones take. A record of a kind no
/// record is ends the reading too: it is what was left of one, not something to guess at.
fn records(log: &[u8], mut each: impl FnMut(&[u8], Option<Indexed>)) -> usize {
  let mut rest = log;
  while rest.len() >= 5 {
    let len = u32::from_le_bytes(rest[1..5].try_into().unwrap()) as usize;
    let body = match rest[0] {
      SET => FIXED,
      SET_BEFORE => FIXED_BEFORE,
      REMOVED => 0,
      _ => break,
    };
    let Some(record) = rest.get(5..5 + len + body) else { break };
    each(&record[..len], (rest[0] != REMOVED).then(|| fixed(&record[len..])));
    rest = &rest[5 + len + body..];
  }
  log.len() - rest.len()
}

#[cfg(test)]
mod tests {
  use super::*;

  fn dir(name: &str) -> PathBuf {
    let dir = crate::test_dir(&format!("newvcs-index-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    dir
  }

  fn file(n: u8) -> Indexed {
    Indexed { entry: Entry { mode: 0o100644, id: [n; 32] }, size: n as u64, mtime: 1_000 + n as u128, ctime: 2_000 + n as u64 }
  }

  fn names(entries: &[(Vec<u8>, Indexed)]) -> Vec<String> {
    entries.iter().map(|(p, _)| String::from_utf8_lossy(p).into_owned()).collect()
  }

  /// Found by `tools/crash-states.py` (APFS, and ext4 with zeros): a file the machine went down
  /// with kept its size and time and not its bytes, and the index, by its size and time, said
  /// it was unchanged. Of another boot, no entry vouches for a file until it is looked at.
  #[test]
  fn an_index_of_another_boot_vouches_for_nothing() {
    let Some(_) = crate::boot_id() else { return };
    let d = dir("another-boot");
    Index::create(&d, vec![(b"a".to_vec(), file(1)), (b"b".to_vec(), file(2))]).unwrap();
    let mut index = Index::open(&d);
    index.insert(b"c".to_vec(), file(3));
    index.save().unwrap();
    assert_eq!(Index::open(&d).get(b"a"), Some(file(1)), "of this boot, the entries stand");
    std::fs::write(d.join(BOOT), "another-boot\n").unwrap();
    let mut index = Index::open(&d);
    assert_eq!(index.get(b"a").unwrap().mtime, 0);
    assert_eq!(index.get(b"c").unwrap().mtime, 0, "nor the log's");
    assert!(index.entries().iter().all(|(_, e)| e.mtime == 0));
    // Looked at again, one stands; the others stay in doubt once the index is written again.
    index.insert(b"b".to_vec(), file(2));
    index.save().unwrap();
    let index = Index::open(&d);
    assert_eq!(index.get(b"b"), Some(file(2)));
    assert_eq!(index.get(b"a").unwrap().mtime, 0);
    assert_eq!(index.get(b"a").unwrap().entry, file(1).entry);
  }

  /// A log says the last of each path and little more, however often one was set: only how many
  /// paths it had was looked at, and a file edited all day, or a switch to and fro, made it grow
  /// without end, read whole by every command (44 MB beside an index of 1.6 MB, where a switch
  /// took nine times what it takes).
  #[test]
  fn a_log_of_the_same_paths_over_and_over_stays_small() {
    let d = dir("over-and-over");
    Index::create(&d, (0..1_000).map(|n| (format!("dir/f{n}").into_bytes(), file(1))).collect()).unwrap();
    let whole = std::fs::read(d.join("index")).unwrap();
    for n in 0..5_000u32 {
      let mut index = Index::open(&d);
      index.insert(format!("dir/f{}", n % 7).into_bytes(), file((n % 250) as u8));
      if n % 3 == 0 {
        index.remove(b"dir/f500")
      } else {
        index.insert(b"dir/f500".to_vec(), file(9))
      };
      index.save().unwrap();
      assert!(std::fs::metadata(d.join("index.log")).unwrap().len() <= 2 * LOG_KEPT as u64);
    }
    assert_eq!(std::fs::read(d.join("index")).unwrap(), whole, "and the index is not written again for it");
    let index = Index::open(&d);
    for n in 4_993..5_000u32 {
      assert_eq!(index.get(format!("dir/f{}", n % 7).as_bytes()), Some(file((n % 250) as u8)));
    }
    assert_eq!((index.get(b"dir/f500"), index.get(b"dir/f501")), (Some(file(9)), Some(file(1))));
  }

  /// A log written again since it was read is appended to at its own end: the place noted before
  /// is one of another file, in the middle of a record of this one.
  #[test]
  fn a_log_written_again_since_it_was_read_keeps_its_records() {
    let d = dir("written-again");
    Index::create(&d, (0..100).map(|n| (format!("f{n}").into_bytes(), file(1))).collect()).unwrap();
    let mut first = Index::open(&d);
    first.insert(b"f1".to_vec(), file(2));
    first.save().unwrap();
    let mut late = Index::open(&d);
    std::fs::remove_file(d.join("index.log")).unwrap();
    let mut other = Index::open(&d);
    other.insert(b"a longer name than the one before".to_vec(), file(3));
    other.insert(b"f2".to_vec(), file(3));
    other.save().unwrap();
    late.insert(b"f3".to_vec(), file(4));
    late.save().unwrap();
    let index = Index::open(&d);
    assert_eq!((index.get(b"f2"), index.get(b"f3")), (Some(file(3)), Some(file(4))));
  }

  /// Twenty-third round: a log begun where there was no index said no boot, and the next open
  /// took every entry in it for another boot's, to be looked at again.
  #[test]
  fn a_log_begun_without_an_index_is_of_this_boot() {
    let Some(_) = crate::boot_id() else { return };
    let d = dir("first-log");
    let mut index = Index::open(&d);
    index.insert(b"a".to_vec(), file(1));
    index.save().unwrap();
    // Written whole now (`the_first_save_where_there_is_no_index_writes_it_whole`), and of this boot.
    assert_eq!(Index::open(&d).get(b"a"), Some(file(1)));
    let mut index = Index::open(&d);
    index.insert(b"b".to_vec(), file(2));
    index.save().unwrap();
    assert_eq!(Index::open(&d).get(b"b"), Some(file(2)), "the log after it is of this boot too");
  }

  /// What is below a directory is found by a search, base and log together, and is what a pass
  /// over every entry would find (sixteenth round: `status` made that pass once a staged path).
  #[test]
  fn the_paths_under_a_directory_are_those_a_pass_over_all_would_find() {
    let d = dir("under");
    let base: Vec<&[u8]> = vec![b"a", b"a.b", b"a/b", b"a/c/d", b"a0", b"ab/c", b"b/x"];
    Index::create(&d, base.iter().map(|p| (p.to_vec(), file(1))).collect()).unwrap();
    let mut index = Index::open(&d);
    index.insert(b"a/bb".to_vec(), file(2));
    index.remove(b"a/b");
    index.insert(b"a-/x".to_vec(), file(3));
    index.insert(b"c/y".to_vec(), file(4));
    for dir in [&b"a"[..], b"a/c", b"ab", b"b", b"c", b"z", b"a/b"] {
      let prefix = [dir, b"/"].concat();
      let passed: Vec<Vec<u8>> = index.entries().into_iter().map(|(p, _)| p).filter(|p| p.starts_with(&prefix)).collect();
      assert_eq!(index.paths_under(dir), passed, "{}", String::from_utf8_lossy(dir));
    }
    assert_eq!(names(&index.paths_under(b"a").into_iter().map(|p| (p, file(0))).collect::<Vec<_>>()), ["a/bb", "a/c/d"]);
  }

  #[test]
  fn entries_are_the_base_with_the_overlay_over_it_in_path_order() {
    // Against a map of the same entries, over many shapes of base and overlay: changes before,
    // between, at and after the base's paths, removals of paths it has and does not have.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |n: u64| {
      seed ^= seed << 13;
      seed ^= seed >> 7;
      seed ^= seed << 17;
      seed % n
    };
    for round in 0..200 {
      let d = dir(&format!("merge-{round}"));
      let path = |n: u64| format!("p{:02}", n).into_bytes();
      let mut model: BTreeMap<Vec<u8>, Indexed> = BTreeMap::new();
      for _ in 0..next(12) {
        model.insert(path(next(30)), file(next(200) as u8));
      }
      Index::create(&d, model.iter().map(|(p, i)| (p.clone(), *i)).collect()).unwrap();
      let mut index = Index::open(&d);
      for _ in 0..next(12) {
        let p = path(next(30));
        if next(3) == 0 {
          index.remove(&p);
          model.remove(&p);
        } else {
          let i = file(next(200) as u8);
          index.insert(p.clone(), i);
          model.insert(p, i);
        }
      }
      let expected: Vec<(Vec<u8>, Indexed)> = model.into_iter().collect();
      assert_eq!(names(&index.entries()), names(&expected), "round {round}");
      assert!(index.entries().iter().zip(&expected).all(|(a, b)| a.1 == b.1), "round {round}");
      let _ = std::fs::remove_dir_all(&d);
    }
  }

  #[test]
  fn changes_are_appended_and_read_back_over_the_base() {
    let d = dir("log");
    Index::create(&d, vec![(b"b/two".to_vec(), file(2)), (b"a".to_vec(), file(1)), (b"b/three".to_vec(), file(3))]).unwrap();
    let mut index = Index::open(&d);
    assert_eq!(names(&index.entries()), ["a", "b/three", "b/two"]);
    assert_eq!(index.get(b"b/two"), Some(file(2)));
    assert_eq!(index.get(b"b"), None);

    index.insert(b"b/two".to_vec(), file(9));
    index.insert(b"c".to_vec(), file(4));
    index.remove(b"a");
    index.save().unwrap();
    let base = std::fs::metadata(d.join("index")).unwrap().modified().unwrap();
    // Three records in the log; the index itself was not rewritten.
    assert!(std::fs::metadata(d.join("index.log")).unwrap().len() < 200);
    let index = Index::open(&d);
    assert_eq!(std::fs::metadata(d.join("index")).unwrap().modified().unwrap(), base);
    assert_eq!(names(&index.entries()), ["b/three", "b/two", "c"]);
    assert_eq!((index.get(b"b/two"), index.get(b"a"), index.get(b"c")), (Some(file(9)), None, Some(file(4))));

    // A walk that comes across two of the three finds the third missing.
    let mut seen = index.seen();
    assert_eq!(index.get_noting(&mut seen, b"b/three"), Some(file(3)));
    assert_eq!(index.get_noting(&mut seen, b"c"), Some(file(4)));
    assert_eq!(index.get_noting(&mut seen, b"new"), None);
    assert_eq!(names(&index.unseen(&seen)), ["b/two"]);
    let _ = std::fs::remove_dir_all(&d);
  }

  /// The thirty-second round's practicality evaluation (mizchi/newvcs#95): a workspace's first
  /// commit left its index as a log alone, read into a map by every open. The first save of an
  /// index with nothing but a log writes the index whole; the next is appended.
  #[test]
  fn the_first_save_where_there_is_no_index_writes_it_whole() {
    let d = dir("first-save");
    let mut index = Index::open(&d);
    for i in 0..10u8 {
      index.insert(vec![b'f', b'0' + i], file(i));
    }
    index.save().unwrap();
    assert!(d.join("index").exists() && !d.join("index.log").exists(), "written whole");
    let mut index = Index::open(&d);
    assert_eq!(index.entries().len(), 10);
    index.insert(b"g".to_vec(), file(3));
    index.save().unwrap();
    assert!(d.join("index.log").exists(), "then appended to");
    assert_eq!(Index::open(&d).entries().len(), 11);
  }

  #[test]
  fn a_long_log_is_merged_and_a_torn_one_is_read_as_far_as_it_goes() {
    let d = dir("merge");
    Index::create(&d, (0..10u8).map(|i| (vec![b'f', b'0' + i], file(i))).collect()).unwrap();
    let mut index = Index::open(&d);
    for i in 0..256 {
      index.insert(format!("new/{i:04}").into_bytes(), file(7));
    }
    index.remove(b"f3");
    index.save().unwrap();
    assert!(!d.join("index.log").exists(), "merged into the index");
    let mut index = Index::open(&d);
    assert_eq!(index.entries().len(), 10 - 1 + 256);
    assert_eq!((index.get(b"f3"), index.get(b"f4"), index.get(b"new/0100")), (None, Some(file(4)), Some(file(7))));

    index.insert(b"x".to_vec(), file(1));
    index.insert(b"y".to_vec(), file(2));
    index.save().unwrap();
    let log = std::fs::read(d.join("index.log")).unwrap();
    std::fs::write(d.join("index.log"), &log[..log.len() - 10]).unwrap();
    let index = Index::open(&d);
    assert_eq!((index.get(b"x"), index.get(b"y")), (Some(file(1)), None));
    // A file that is not an index is no index.
    std::fs::write(d.join("index"), b"nvindex1 and then nonsense").unwrap();
    assert_eq!(Index::open(&d).get(b"f4"), None);
    let _ = std::fs::remove_dir_all(&d);
  }
}
