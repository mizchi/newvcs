//! Objects by content hash, in one append-only segment.
//!
//! Three kinds of object share the segment: blobs (file contents), trees
//! (one directory of a manifest) and commits. A record is a fixed header and
//! the object's bytes, zstd-compressed.
//!
//! An object may be stored as a delta against another: zstd with the base as
//! a raw dictionary. Blobs take the version of the file they replace as base,
//! trees the directory they replace: a directory is mostly ids, which do not
//! compress, but a new version differs from the old in one of them. Measured on real histories, a delta against the
//! previous version of the same file is around 1% of the file where zstd
//! alone is around 20%, and cutting chains at a few dozen links costs almost
//! nothing. `MAX_CHAIN` is that cut.
//!
//! Next to the segment sit files of derived facts, all recomputable from the
//! objects: where each object is (`objects.idx`), Git's id for an object, and
//! the root tree of a commit.
//!
//! Opening the store must be cheap, because every command does it. So the
//! segment is not read at open. `objects.idx` is the objects sorted by id
//! behind a fan-out table, mapped into memory and searched in place; only
//! the records appended since it was last written are scanned. Git's ids are
//! read when something first asks for one.

use crate::{Id, Result};
use std::collections::HashMap;

/// A map keyed by ids. An id is a BLAKE3 hash, as even as a hash gets, so its first eight bytes
/// are its hash here: the default hasher (SipHash) costs more than the lookups themselves when a
/// map of every commit's root is read at once.
pub type IdMap<V> = HashMap<Id, V, std::hash::BuildHasherDefault<IdHasher>>;
/// The same for Git's ids, SHA-1 hashes.
type OidMap<V> = HashMap<GitOid, V, std::hash::BuildHasherDefault<IdHasher>>;

/// A map keyed by paths, for maps a look at the tree fills once per directory: hashed a word at a
/// time (as FxHash does), where SipHash would cost more than the lookups. Keys come from the tree,
/// not from someone choosing them to collide.
pub type PathMap<V> = HashMap<Vec<u8>, V, std::hash::BuildHasherDefault<PathHasher>>;

#[derive(Default)]
pub struct PathHasher(u64);

impl std::hash::Hasher for PathHasher {
  fn finish(&self) -> u64 {
    self.0
  }
  fn write(&mut self, bytes: &[u8]) {
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let (words, rest) = bytes.as_chunks::<8>();
    for word in words {
      self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(*word)).wrapping_mul(K);
    }
    if !rest.is_empty() {
      let mut last = [0u8; 8];
      last[..rest.len()].copy_from_slice(rest);
      self.0 = (self.0.rotate_left(5) ^ u64::from_le_bytes(last)).wrapping_mul(K);
    }
  }
  fn write_usize(&mut self, n: usize) {
    self.0 = (self.0.rotate_left(5) ^ n as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
  }
}

#[derive(Default)]
pub struct IdHasher(u64);

impl std::hash::Hasher for IdHasher {
  fn finish(&self) -> u64 {
    self.0
  }
  fn write(&mut self, bytes: &[u8]) {
    // The id itself; anything shorter (a length) is mixed in and changes nothing that matters.
    let mut word = [0u8; 8];
    let n = bytes.len().min(8);
    word[..n].copy_from_slice(&bytes[..n]);
    self.0 = self.0.rotate_left(5) ^ u64::from_le_bytes(word);
  }
  fn write_usize(&mut self, _: usize) {}
}
use std::fs::File;
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};

pub const MAX_CHAIN: u16 = 32;
const LEVEL: i32 = 3;
/// kind, flags, id, raw length, stored length; a delta's base id follows.
const HEADER: usize = 1 + 1 + 32 + 4 + 4;
const BASE: usize = 32;
const F_DELTA: u8 = 1;
const F_RAW: u8 = 2;
const FLUSH_AT: usize = 4 << 20;
const CACHE_BYTES: usize = 256 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Kind {
  Blob = 1,
  Tree = 2,
  Commit = 3,
  /// An annotated tag: the id of what it names, then Git's tag object from its second line on.
  Tag = 4,
}

impl Kind {
  /// The kind a record's first byte says it is.
  fn said_by(byte: u8) -> Option<Kind> {
    match byte {
      1 => Some(Kind::Blob),
      2 => Some(Kind::Tree),
      3 => Some(Kind::Commit),
      4 => Some(Kind::Tag),
      _ => None,
    }
  }
}

#[derive(Clone, Copy)]
struct Slot {
  /// Where the stored bytes start in the segment.
  offset: u64,
  stored: u32,
  raw: u32,
  flags: u8,
  base: Id,
  /// Links between this object and a full copy.
  depth: u16,
}

pub type GitOid = [u8; 20];

/// `objects.idx`: a header, a fan-out table by the first two bytes of an id,
/// and one fixed-width record per object, sorted by id.
struct Sorted {
  map: memmap2::Mmap,
  count: usize,
  /// Bytes of the segment the records account for.
  covered: u64,
}

const IDX_MAGIC: &[u8; 8] = b"nvidx001";
const IDX_HEADER: usize = 8 + 8 + 8 + 16 * 8;
const IDX_FANOUT: usize = (65536 + 1) * 4;
/// id, offset, stored, raw, flags, a spare byte, depth, base.
const IDX_RECORD: usize = 32 + 8 + 4 + 4 + 1 + 1 + 2 + 32;

impl Sorted {
  fn open(path: &Path, segment_len: u64) -> Option<(Sorted, Stats)> {
    Sorted::of(&File::open(path).ok()?, segment_len)
  }

  fn of(file: &File, segment_len: u64) -> Option<(Sorted, Stats)> {
    // SAFETY: the file is replaced by rename, never written in place.
    let map = unsafe { memmap2::Mmap::map(file) }.ok()?;
    if map.len() < IDX_HEADER + IDX_FANOUT || &map[..8] != IDX_MAGIC {
      return None;
    }
    let word = |i: usize| u64::from_le_bytes(map[8 + i * 8..16 + i * 8].try_into().unwrap());
    let (covered, count) = (word(0), word(1) as usize);
    // An index for more of the segment than there is belongs to another segment.
    if covered > segment_len || count.checked_mul(IDX_RECORD).is_none_or(|records| map.len() - IDX_HEADER - IDX_FANOUT != records) {
      return None;
    }
    let mut stats =
      Stats { objects: word(2) as usize, raw_bytes: word(3), stored_bytes: word(4), deltas: word(5) as usize, ..Stats::default() };
    for (i, cell) in stats.by_class.iter_mut().flatten().enumerate() {
      *cell = word(6 + i);
    }
    Some((Sorted { map, count, covered }, stats))
  }

  fn record(&self, i: usize) -> &[u8] {
    let at = IDX_HEADER + IDX_FANOUT + i * IDX_RECORD;
    &self.map[at..at + IDX_RECORD]
  }

  fn slot_of(record: &[u8]) -> Slot {
    Slot {
      offset: u64::from_le_bytes(record[32..40].try_into().unwrap()),
      stored: u32::from_le_bytes(record[40..44].try_into().unwrap()),
      raw: u32::from_le_bytes(record[44..48].try_into().unwrap()),
      flags: record[48],
      depth: u16::from_le_bytes(record[50..52].try_into().unwrap()),
      base: record[52..84].try_into().unwrap(),
    }
  }

  fn get(&self, id: &Id) -> Option<Slot> {
    let prefix = (id[0] as usize) << 8 | id[1] as usize;
    let fan = |p: usize| u32::from_le_bytes(self.map[IDX_HEADER + p * 4..IDX_HEADER + p * 4 + 4].try_into().unwrap()) as usize;
    // Ids are hashes: a two-byte prefix leaves a handful of records to look through.
    (fan(prefix)..fan(prefix + 1).min(self.count)).map(|i| self.record(i)).find(|r| r[..32] == id[..]).map(Sorted::slot_of)
  }
}

pub struct Store {
  pub dir: PathBuf,
  segment: File,
  /// Bytes of the segment on disk, and the records not yet written after them.
  flushed: u64,
  pending: Vec<u8>,
  sorted: Option<Sorted>,
  /// Objects appended since `sorted` was written.
  index: IdMap<Slot>,
  /// Recently read or written blobs, raw: the next delta is usually against one of them.
  cache: IdMap<std::sync::Arc<Vec<u8>>>,
  cache_bytes: usize,
  /// Directories looked into lately, as read and checked, and how many entries they have in all.
  dirs: IdMap<std::sync::Arc<crate::manifest::Dir>>,
  dir_entries: usize,
  git_log: File,
  /// Git's id of an object, and for blobs and commits the way back. Read on first use.
  git: Option<GitIds>,
  roots_log: File,
  /// The root tree of a commit (`None` for a commit with no files): most in `roots.idx`, sorted
  /// and mapped, so that opening the store reads none of them; those recorded since it was
  /// written, here.
  roots: IdMap<Option<Id>>,
  roots_sorted: Option<(memmap2::Mmap, usize)>,
  /// Roots this process recorded: only then is `roots.idx` worth rewriting.
  roots_added: usize,
  /// Bytes of the segment after its last whole record.
  unread: u64,
  /// The objects in `pending`: their places move if another process appends first.
  pending_ids: Vec<Id>,
  /// Roots worked out while the trees they name are still in `pending`.
  pending_roots: Vec<u8>,
  /// Git ids given to objects that are still in `pending`.
  pending_gits: Vec<u8>,
  /// In a process that only looks, whether what is waiting is to be written all the same: what it
  /// took in that is not worked out from the store (Git's commits, as it follows Git), or what
  /// something is about to name.
  taking_in: bool,
  pub stats: Stats,
  /// What the file system said of the segment and the two maps when this store last synced them:
  /// one that says the same now has had nothing written to it since, by any process, and is not
  /// synced again.
  synced: std::sync::Mutex<[Option<FileStamp>; 3]>,
  /// How many files this store has synced: what tests count.
  syncs: std::sync::atomic::AtomicUsize,
  /// Another workspace's store, only read (`open_to_read`), and what is asked where it does not have it.
  beside: Option<Box<Store>>,
  /// How deep in deltas of deltas the object being read is.
  reading: usize,
}

/// A file's size, the time it was written and the time it last changed in any way.
type FileStamp = (u64, i64, i64, i64, i64);

fn stamp_of(file: &File) -> std::io::Result<FileStamp> {
  use std::os::unix::fs::MetadataExt;
  let m = file.metadata()?;
  Ok((m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec()))
}

#[derive(Default, Clone, Copy)]
pub struct Stats {
  pub objects: usize,
  pub raw_bytes: u64,
  pub stored_bytes: u64,
  pub deltas: usize,
  /// `[count, raw bytes, stored bytes]` for full blobs, delta blobs, trees, commits.
  pub by_class: [[u64; 3]; 4],
}

impl Stats {
  fn add(&mut self, kind: u8, flags: u8, raw: u32, stored: usize) {
    self.objects += 1;
    self.raw_bytes += raw as u64;
    self.stored_bytes += stored as u64;
    self.deltas += (flags & F_DELTA != 0) as usize;
    let class = match kind {
      k if k == Kind::Tree as u8 => 2,
      k if k == Kind::Commit as u8 => 3,
      _ => (flags & F_DELTA != 0) as usize,
    };
    self.by_class[class][0] += 1;
    self.by_class[class][1] += raw as u64;
    self.by_class[class][2] += stored as u64;
  }
}

/// Git's ids for objects, both ways. Most are in `git.idx`, sorted and
/// mapped, so that asking for one does not mean reading them all; the ones
/// recorded since it was written are in the two maps.
#[derive(Default)]
struct GitIds {
  sorted: Option<(memmap2::Mmap, usize)>,
  of: IdMap<GitOid>,
  back: OidMap<Id>,
  /// Whether this process recorded any: only then is `git.idx` worth rewriting.
  added: bool,
  /// How many records of `git.map` are in here, from the table or read. Forks append to the same
  /// log under other names and keep tables of their own: a table that said it held the records
  /// the log had when it was written, rather than those taken in, left out what a fork appended
  /// meanwhile, for good (round 18: "a parent without a git id").
  read: usize,
}

const GIT_RECORD: usize = 53;
const GIT_PAIR: usize = 52;
const GIT_IDX_MAGIC: &[u8; 8] = b"nvgitid1";
/// With this many ids outside `git.idx`, a store that recorded some rewrites it on closing.
const GIT_CHECKPOINT_AT: usize = 1024;

impl GitIds {
  /// The records of `log` from the first not taken in to the `records`th.
  fn take_in(&mut self, log: &File, records: usize) {
    if records <= self.read {
      return;
    }
    let mut tail = vec![0u8; (records - self.read) * GIT_RECORD];
    if log.read_exact_at(&mut tail, (self.read * GIT_RECORD) as u64).is_err() {
      return;
    }
    for record in tail.as_chunks::<GIT_RECORD>().0.iter().filter(|r| names_something(&r[1..33])) {
      let (id, oid): (Id, GitOid) = (record[1..33].try_into().unwrap(), record[33..53].try_into().unwrap());
      self.of.entry(id).or_insert(oid);
      self.back.entry(oid).or_insert(id);
    }
    self.read = records;
  }

  /// The `at`th pair of the table sorted by nv id (`by_git` false) or by Git id.
  fn pair(&self, by_git: bool, at: usize) -> &[u8] {
    let (map, count) = self.sorted.as_ref().expect("asked only when there is one");
    let start = 16 + if by_git { count * GIT_PAIR } else { 0 } + at * GIT_PAIR;
    &map[start..start + GIT_PAIR]
  }

  fn find(&self, by_git: bool, key: &[u8]) -> Option<&[u8]> {
    let (_, count) = self.sorted.as_ref()?;
    let count = *count;
    // The first eight bytes, as a number, settle nearly every comparison without a call to compare
    // the rest.
    let head = u64::from_be_bytes(key[..8].try_into().expect("eight bytes"));
    let order = |at: usize| {
      let pair = self.pair(by_git, at);
      u64::from_be_bytes(pair[..8].try_into().expect("eight bytes")).cmp(&head).then_with(|| pair[8..key.len()].cmp(&key[8..]))
    };
    // Both ids are hashes, spread evenly: the key's first bytes say about where it is. The search
    // starts in a window around there (a key is seldom more than half the square root of the
    // count away from it), and in the whole table when the window turns out not to hold it.
    let (mut lo, mut hi) = (0, count);
    if count > 64 {
      let guess = ((head as u128 * count as u128) >> 64) as usize;
      let reach = count.isqrt().max(16);
      let (from, to) = (guess.saturating_sub(reach), (guess + reach).min(count));
      if (from == 0 || order(from - 1).is_lt()) && (to == count || order(to).is_gt()) {
        (lo, hi) = (from, to);
      }
    }
    while lo < hi {
      let mid = (lo + hi) / 2;
      match order(mid) {
        std::cmp::Ordering::Less => lo = mid + 1,
        std::cmp::Ordering::Greater => hi = mid,
        std::cmp::Ordering::Equal => return Some(&self.pair(by_git, mid)[key.len()..]),
      }
    }
    None
  }

  fn git_of(&self, id: &Id) -> Option<GitOid> {
    self.of.get(id).copied().or_else(|| self.find(false, id).map(|oid| oid.try_into().expect("twenty bytes")))
  }

  fn of_git(&self, oid: &GitOid) -> Option<Id> {
    self.back.get(oid).copied().or_else(|| self.find(true, oid).map(|id| id.try_into().expect("thirty-two bytes")))
  }

  /// The objects whose Git id begins with these bytes, and with this half byte after them if given.
  fn beginning(&self, bytes: &[u8], half: Option<u8>) -> Vec<Id> {
    let fits = |oid: &[u8]| oid.starts_with(bytes) && half.is_none_or(|half| oid[bytes.len()] >> 4 == half);
    let mut found: Vec<Id> = self.back.iter().filter(|(oid, _)| fits(&oid[..])).map(|(_, id)| *id).collect();
    if let Some((_, count)) = &self.sorted {
      // The first pair at or after the prefix, then every one that still has it.
      let (mut lo, mut hi) = (0, *count);
      while lo < hi {
        let mid = (lo + hi) / 2;
        if &self.pair(true, mid)[..bytes.len()] < bytes { lo = mid + 1 } else { hi = mid }
      }
      found.extend(
        (lo..*count)
          .map(|at| self.pair(true, at))
          .take_while(|pair| pair.starts_with(bytes))
          .filter(|pair| fits(&pair[..20]))
          .map(|pair| Id::try_from(&pair[20..]).expect("thirty-two bytes")),
      );
    }
    found.sort_unstable();
    found.dedup();
    found
  }

  fn all(&self) -> Vec<(Id, GitOid)> {
    let count = self.sorted.as_ref().map_or(0, |(_, count)| *count);
    let sorted = (0..count).map(|at| self.pair(false, at)).map(|p| (p[..32].try_into().unwrap(), p[32..].try_into().unwrap()));
    sorted.chain(self.of.iter().map(|(id, oid)| (*id, *oid))).collect()
  }
}

pub fn object_id(kind: Kind, bytes: &[u8]) -> Id {
  let mut hasher = blake3::Hasher::new();
  hasher.update(&[kind as u8]);
  hasher.update(bytes);
  *hasher.finalize().as_bytes()
}

/// Read the whole records of the segment from `start` to `len` into `index`. Returns how many
/// bytes they take. A record cut short by a crash ends the reading. What a record holds is not
/// read, only what it says of itself: the segment is read a window at a time, and a record that
/// reaches beyond the window is stepped over (mizchi/newvcs#36: a store with one large file not
/// yet in its index was read whole, into memory, by every command).
fn scan(segment: &File, start: u64, len: u64, index: &mut IdMap<Slot>, sorted: Option<&Sorted>, stats: &mut Stats) -> Result<u64> {
  const WINDOW: u64 = 1 << 20;
  let mut at = start;
  // `window` holds the segment's bytes from `window_at` on.
  let (mut window, mut window_at) = (Vec::new(), start);
  while at + HEADER as u64 <= len {
    let needed = (at + (HEADER + BASE) as u64).min(len);
    if needed > window_at + window.len() as u64 {
      window.resize(WINDOW.min(len - at) as usize, 0);
      segment.read_exact_at(&mut window, at).map_err(|e| format!("cannot read the segment: {e}"))?;
      window_at = at;
    }
    let from = (at - window_at) as usize;
    let h = &window[from..from + HEADER];
    let (raw, stored) = (u32::from_le_bytes(h[34..38].try_into().unwrap()), u32::from_le_bytes(h[38..42].try_into().unwrap()));
    // No record starts with a byte that is no kind. Zeros to the end are what a machine that went
    // down leaves of an append whose length reached the disk and whose bytes did not (ext4 with
    // `data=writeback`, a crash between allocating and writing): a torn end like any other, cut
    // by the next append. Read as records, they were objects with the id 0 that every record
    // after them stood behind. Anything else is damage, left for `verify` to report.
    if h[0] == 0 && zeros_to(segment, at, len)? {
      break;
    }
    let flags = h[1];
    let head = HEADER + if flags & F_DELTA != 0 { BASE } else { 0 };
    if at + head as u64 + stored as u64 > len {
      break;
    }
    let id: Id = h[2..34].try_into().unwrap();
    let base: Id = if flags & F_DELTA != 0 { window[from + HEADER..from + head].try_into().unwrap() } else { [0; 32] };
    let base_depth = || index.get(&base).copied().or_else(|| sorted.and_then(|s| s.get(&base))).map_or(0, |b| b.depth);
    let depth = if flags & F_DELTA != 0 { base_depth() + 1 } else { 0 };
    index.insert(id, Slot { offset: at + head as u64, stored, raw, flags, base, depth });
    stats.add(h[0], flags, raw, head + stored as usize);
    at += head as u64 + stored as u64;
  }
  Ok(at - start)
}

/// Whether a record of one of the maps names an object: zeros are what a machine that went down
/// leaves of an append whose length reached the disk and whose bytes did not, and no object has
/// the id 0.
fn names_something(id: &[u8]) -> bool {
  id.iter().any(|&b| b != 0)
}

static ONLY_LOOKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// This process only looks: it leaves the store byte for byte as it found it. What it works out
/// from the store (a tree, a root, a Git id, an index of the segment) stays with it, to be worked
/// out again by the next; what it takes in from elsewhere (Git's commits, as it follows Git) is
/// written by `keep_taken_in`, and then not where writing it would cut a torn end away.
pub fn only_looking() {
  ONLY_LOOKING.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// A map of fixed records, cut back to its last whole one: what a crash left of the next.
fn cut_to_whole(log: &File, record: usize) -> std::io::Result<()> {
  let len = log.metadata()?.len();
  let whole = len - len % record as u64;
  if whole != len { log.set_len(whole) } else { Ok(()) }
}

/// Whether the segment holds nothing but zeros from `at` to `len`.
fn zeros_to(segment: &File, mut at: u64, len: u64) -> Result<bool> {
  let mut buf = vec![0u8; 64 << 10];
  while at < len {
    // What was never written is not read: a file said to be a terabyte has no byte of it on disk.
    // SAFETY: the descriptor is open, and where it stands is used by nothing: records are read by
    // where they are, and written at the end.
    let data = unsafe { libc::lseek(std::os::fd::AsRawFd::as_raw_fd(segment), at as libc::off_t, libc::SEEK_DATA) };
    match u64::try_from(data) {
      Ok(data) if data >= len => return Ok(true),
      Ok(data) => at = at.max(data),
      Err(_) if std::io::Error::last_os_error().raw_os_error() == Some(libc::ENXIO) => return Ok(true),
      Err(_) => {}
    }
    let n = (len - at).min(buf.len() as u64) as usize;
    segment.read_exact_at(&mut buf[..n], at).map_err(|e| format!("cannot read the segment: {e}"))?;
    if buf[..n].iter().any(|&b| b != 0) {
      return Ok(false);
    }
    at += n as u64;
  }
  Ok(true)
}

/// Where a ref is written before it takes its name: beside it, under a name no ref can have.
fn half_written(path: &Path) -> PathBuf {
  let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
  path.with_file_name(format!("{name}~{}", std::process::id()))
}

/// A directory left where a ref is to be written, with no ref in it, which the refs that were in
/// it leave once they are removed: taken away, as Git takes it away (thirty-second round: a branch
/// `x` after `x/y` was deleted was refused as one that exists). One with a ref in it stays, and
/// the write fails.
fn emptied_away(path: &Path) {
  fn emptied(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else { return false };
    for entry in entries {
      let Ok(entry) = entry else { return false };
      if !entry.file_type().is_ok_and(|t| t.is_dir()) || !emptied(&entry.path()) {
        return false;
      }
    }
    std::fs::remove_dir(dir).is_ok()
  }
  if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
    emptied(path);
  }
}

const ROOT_RECORD: usize = 65;
const ROOTS_IDX_MAGIC: &[u8; 8] = b"nvroots1";
const ROOTS_IDX_HEADER: usize = 24;
/// With this many roots outside `roots.idx`, a store that recorded some rewrites it on closing.
const ROOTS_CHECKPOINT_AT: usize = 1024;

/// `roots.idx`, if it is whole and of this `roots.map`, and how many records of the log it holds.
fn sorted_roots(dir: &Path, log: &File) -> (Option<(memmap2::Mmap, usize)>, usize) {
  let records = log.metadata().map_or(0, |m| m.len() as usize / ROOT_RECORD);
  let Ok(file) = File::open(dir.join("roots.idx")) else { return (None, 0) };
  // SAFETY: the file is replaced whole, by rename, never written in place.
  let Ok(map) = (unsafe { memmap2::Mmap::map(&file) }) else { return (None, 0) };
  if map.len() < ROOTS_IDX_HEADER || &map[..8] != ROOTS_IDX_MAGIC {
    return (None, 0);
  }
  let in_log = u64::from_le_bytes(map[8..16].try_into().unwrap()) as usize;
  let count = u64::from_le_bytes(map[16..24].try_into().unwrap()) as usize;
  if in_log > records || map.len() != ROOTS_IDX_HEADER + count * ROOT_RECORD {
    return (None, 0);
  }
  (Some((map, count)), in_log)
}

/// The records of `roots.map` after the first `covered`.
fn roots_after(log: &File, covered: usize) -> IdMap<Option<Id>> {
  let records = log.metadata().map_or(0, |m| m.len() as usize / ROOT_RECORD);
  let mut tail = vec![0u8; records.saturating_sub(covered) * ROOT_RECORD];
  let mut roots = IdMap::with_capacity_and_hasher(tail.len() / ROOT_RECORD, Default::default());
  if log.read_exact_at(&mut tail, (covered * ROOT_RECORD) as u64).is_ok() {
    for record in tail.as_chunks::<ROOT_RECORD>().0.iter().filter(|r| names_something(&r[..32])) {
      let (commit, root): (Id, Id) = (record[..32].try_into().unwrap(), record[33..65].try_into().unwrap());
      roots.insert(commit, (record[32] != 0).then_some(root));
    }
  }
  roots
}

impl Store {
  /// The store in `dir`, made if there is none. Only for a command whose
  /// purpose is to start one: an import, a new repository.
  pub fn create(dir: &Path) -> Result<Store> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let path = dir.join("objects.seg");
    File::options().append(true).create(true).open(&path).map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    Store::open(dir)
  }

  /// The store in `dir`, which has to be one already. Nothing is created:
  /// a command pointed at the wrong directory says so and leaves no trace.
  pub fn open(dir: &Path) -> Result<Store> {
    if dir.as_os_str().is_empty() || !dir.join("objects.seg").is_file() {
      return Err(format!("{} is not a store", dir.display()));
    }
    let path = dir.join("objects.seg");
    let segment =
      File::options().read(true).append(true).create(true).open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let len = segment.metadata().map_err(|e| e.to_string())?.len();
    let (sorted, mut stats) = match Sorted::open(&dir.join("objects.idx"), len) {
      Some((sorted, stats)) => (Some(sorted), stats),
      None => (None, Stats::default()),
    };
    // Only what the index does not account for is read: the records since it was written.
    let covered = sorted.as_ref().map_or(0, |s| s.covered);
    let mut index: IdMap<Slot> = IdMap::default();
    let at = scan(&segment, covered, len, &mut index, sorted.as_ref(), &mut stats).map_err(|e| format!("{e} ({})", path.display()))?;
    // Bytes after the last whole record are left where they are. They may be
    // a record cut short by a crash, or the sign of damage further up; only a
    // command that has to write cuts them off, and `check` reports them.
    let unread = len - covered - at;
    let flushed = covered + at;

    let git_path = dir.join("git.map");
    let git_log = File::options()
      .read(true)
      .append(true)
      .create(true)
      .open(&git_path)
      .map_err(|e| format!("cannot open {}: {e}", git_path.display()))?;
    let roots_path = dir.join("roots.map");
    let roots_log = File::options()
      .read(true)
      .append(true)
      .create(true)
      .open(&roots_path)
      .map_err(|e| format!("cannot open {}: {e}", roots_path.display()))?;
    let (roots_sorted, covered) = sorted_roots(dir, &roots_log);
    let roots = roots_after(&roots_log, covered);
    Ok(Store {
      dir: dir.to_path_buf(),
      segment,
      flushed,
      pending: Vec::new(),
      sorted,
      index,
      cache: IdMap::default(),
      cache_bytes: 0,
      dirs: IdMap::default(),
      dir_entries: 0,
      git_log,
      git: None,
      roots_log,
      roots,
      roots_sorted,
      roots_added: 0,
      unread,
      pending_ids: Vec::new(),
      pending_roots: Vec::new(),
      pending_gits: Vec::new(),
      taking_in: false,
      stats,
      synced: std::sync::Mutex::new([None; 3]),
      syncs: std::sync::atomic::AtomicUsize::new(0),
      beside: None,
      reading: 0,
    })
  }

  /// Another workspace's store, to read from and nothing else: no file of it is made or written,
  /// whatever this process works out from it stays with the process, and nothing in it is waited
  /// on or followed that is no file (a review of `nv take`: a missing map was made there, one that
  /// was a link was appended to where it led, a pipe was waited on). What it has worked out itself,
  /// the trees of its commits and their Git ids, is not taken on its word: objects are hashed as
  /// they are read, and a tree is what the commit's changes make of one `beside`, this
  /// workspace's own store, knows. What it does not have is asked of `beside`.
  pub fn open_to_read(dir: &Path, beside: Store) -> Result<Store> {
    let path = dir.join("objects.seg");
    let segment = open_regular(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let len = segment.metadata().map_err(|e| e.to_string())?.len();
    let index = dir.join("objects.idx");
    let (sorted, mut stats) = match open_regular(&index).ok().and_then(|file| Sorted::of(&file, len)) {
      Some((sorted, stats)) => (Some(sorted), stats),
      None => (None, Stats::default()),
    };
    let covered = sorted.as_ref().map_or(0, |s| s.covered);
    let mut index: IdMap<Slot> = IdMap::default();
    let at = scan(&segment, covered, len, &mut index, sorted.as_ref(), &mut stats).map_err(|e| format!("{e} ({})", path.display()))?;
    let none = || File::open("/dev/null").map_err(|e| format!("cannot open /dev/null: {e}"));
    Ok(Store {
      dir: dir.to_path_buf(),
      segment,
      flushed: covered + at,
      pending: Vec::new(),
      sorted,
      index,
      cache: IdMap::default(),
      cache_bytes: 0,
      dirs: IdMap::default(),
      dir_entries: 0,
      git_log: none()?,
      git: Some(GitIds::default()),
      roots_log: none()?,
      roots: IdMap::default(),
      roots_sorted: None,
      roots_added: 0,
      unread: len - covered - at,
      pending_ids: Vec::new(),
      pending_roots: Vec::new(),
      pending_gits: Vec::new(),
      taking_in: false,
      stats,
      synced: std::sync::Mutex::new([None; 3]),
      syncs: std::sync::atomic::AtomicUsize::new(0),
      beside: Some(Box::new(beside)),
      reading: 0,
    })
  }

  /// Whether this process keeps to itself what it works out from this store.
  fn only_read(&self) -> bool {
    self.beside.is_some() || ONLY_LOOKING.load(std::sync::atomic::Ordering::Relaxed)
  }

  fn slot(&self, id: &Id) -> Option<Slot> {
    self.index.get(id).copied().or_else(|| self.sorted.as_ref().and_then(|s| s.get(id)))
  }

  /// How much of the segment is whole records: what a copy of it may take.
  pub fn whole(&self) -> u64 {
    self.flushed
  }

  pub fn contains(&self, id: &Id) -> bool {
    self.slot(id).is_some() || self.beside.as_ref().is_some_and(|beside| beside.contains(id))
  }

  /// Write `objects.idx` anew to account for everything in the segment, so
  /// that the next open has nothing to scan.
  pub fn checkpoint(&mut self) -> Result<()> {
    // An index of the segment is worked out from it: one that only looks writes none.
    if self.only_read() && !self.taking_in {
      return Ok(());
    }
    self.flush()?;
    // What a command that only looks kept to itself (a torn end it may not cut) is not in the
    // segment, and nothing on the disk may name it: an index of slots the segment never had is
    // a store whose reads fail (a review of the pull request).
    if self.withheld() {
      return Ok(());
    }
    self.checkpoint_git()?;
    self.checkpoint_roots()?;
    if self.index.is_empty() && self.sorted.is_some() {
      return Ok(());
    }
    let mut all: Vec<(Id, Slot)> = self.index.iter().map(|(id, slot)| (*id, *slot)).collect();
    if let Some(sorted) = &self.sorted {
      all.extend((0..sorted.count).map(|i| sorted.record(i)).map(|r| (r[..32].try_into().unwrap(), Sorted::slot_of(r))));
    }
    all.sort_unstable_by_key(|a| a.0);
    let mut out = Vec::with_capacity(IDX_HEADER + IDX_FANOUT + all.len() * IDX_RECORD);
    out.extend_from_slice(IDX_MAGIC);
    let st = &self.stats;
    let words = [self.flushed, all.len() as u64, st.objects as u64, st.raw_bytes, st.stored_bytes, st.deltas as u64];
    for word in words.into_iter().chain(st.by_class.into_iter().flatten()) {
      out.extend_from_slice(&word.to_le_bytes());
    }
    out.resize(IDX_HEADER, 0);
    // For each two-byte prefix, the position of the first record at or after it.
    let mut next = 0usize;
    for prefix in 0..=65536usize {
      while next < all.len() && ((all[next].0[0] as usize) << 8 | all[next].0[1] as usize) < prefix {
        next += 1;
      }
      out.extend_from_slice(&(next as u32).to_le_bytes());
    }
    for (id, slot) in &all {
      out.extend_from_slice(id);
      out.extend_from_slice(&slot.offset.to_le_bytes());
      out.extend_from_slice(&slot.stored.to_le_bytes());
      out.extend_from_slice(&slot.raw.to_le_bytes());
      out.extend_from_slice(&[slot.flags, 0]);
      out.extend_from_slice(&slot.depth.to_le_bytes());
      out.extend_from_slice(&slot.base);
    }
    let path = self.dir.join("objects.idx");
    let temp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&temp, &out).and_then(|_| std::fs::rename(&temp, &path)).map_err(|e| format!("cannot write the object index: {e}"))?;
    drop(out);
    let (sorted, _) = Sorted::open(&path, self.flushed).ok_or("the object index just written does not open")?;
    self.sorted = Some(sorted);
    self.index.clear();
    Ok(())
  }

  fn git_ids(&mut self) -> &mut GitIds {
    let (dir, log) = (&self.dir, &self.git_log);
    self.git.get_or_insert_with(|| {
      let records = log.metadata().map_or(0, |m| m.len() as usize / GIT_RECORD);
      let mut ids = GitIds::default();
      // The sorted table says how many records of the log it holds; the rest are read.
      let mut covered = 0;
      if let Ok(file) = File::open(dir.join("git.idx"))
        && let Ok(map) = unsafe { memmap2::Mmap::map(&file) }
        && map.len() >= 16
        && &map[..8] == GIT_IDX_MAGIC
      {
        let in_log = u32::from_le_bytes(map[8..12].try_into().unwrap()) as usize;
        let count = u32::from_le_bytes(map[12..16].try_into().unwrap()) as usize;
        if in_log <= records && map.len() == 16 + count * GIT_PAIR * 2 {
          covered = in_log;
          ids.sorted = Some((map, count));
        }
      }
      ids.read = covered;
      ids.take_in(log, records);
      ids
    })
  }

  /// Take in what other processes appended to `git.map` since this one last looked.
  fn git_ids_now(&mut self) -> &mut GitIds {
    let records = self.git_log.metadata().map_or(0, |m| m.len() as usize / GIT_RECORD);
    if let Some(ids) = self.git.as_mut() {
      ids.take_in(&self.git_log, records);
    }
    self.git_ids()
  }

  /// Write every Git id into the sorted table, so that the next process reads none of the log.
  fn checkpoint_git(&mut self) -> Result<()> {
    let ids = self.git_ids_now();
    let records = ids.read;
    if ids.of.is_empty() && ids.sorted.is_some() {
      return Ok(());
    }
    let mut all = ids.all();
    all.sort_unstable();
    all.dedup_by_key(|pair| pair.0);
    let mut out = Vec::with_capacity(16 + all.len() * GIT_PAIR * 2);
    out.extend_from_slice(GIT_IDX_MAGIC);
    out.extend_from_slice(&(records as u32).to_le_bytes());
    out.extend_from_slice(&(all.len() as u32).to_le_bytes());
    for (id, oid) in &all {
      out.extend_from_slice(id);
      out.extend_from_slice(oid);
    }
    all.sort_unstable_by_key(|pair| pair.1);
    for (id, oid) in &all {
      out.extend_from_slice(oid);
      out.extend_from_slice(id);
    }
    let path = self.dir.join("git.idx");
    let temp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&temp, &out).and_then(|_| std::fs::rename(&temp, &path)).map_err(|e| format!("cannot write the Git id index: {e}"))?;
    // Read again from the table just written.
    self.git = None;
    Ok(())
  }

  /// Git's id of an object, if it has been given one.
  pub fn git_of(&mut self, id: &Id) -> Option<GitOid> {
    // Not known here, it may be one another process gave since this one looked.
    let known = self.git_ids().git_of(id).or_else(|| self.git_ids_now().git_of(id));
    known.or_else(|| self.beside.as_mut().and_then(|beside| beside.git_of(id)))
  }

  /// What kind of object this is, read from its record.
  pub fn kind_of(&mut self, id: &Id) -> Result<Option<Kind>> {
    let Some(slot) = self.slot(id) else { return self.beside.as_mut().map_or(Ok(None), |beside| beside.kind_of(id)) };
    let head = (HEADER + if slot.flags & F_DELTA != 0 { BASE } else { 0 }) as u64;
    let at = slot.offset - head;
    let mut byte = [0u8; 1];
    if at >= self.flushed {
      byte[0] = self.pending[(at - self.flushed) as usize];
    } else {
      self.segment.read_exact_at(&mut byte, at).map_err(|e| format!("cannot read the segment: {e}"))?;
    }
    Ok(Kind::said_by(byte[0]))
  }

  /// The object Git knows by this id.
  pub fn of_git(&mut self, oid: &GitOid) -> Option<Id> {
    self.git_ids().of_git(oid).or_else(|| self.git_ids_now().of_git(oid))
  }

  /// The objects whose Git id, in hex, begins with `prefix`.
  pub fn of_git_beginning(&mut self, prefix: &str) -> Vec<Id> {
    let whole = &prefix[..prefix.len() & !1];
    let Some(bytes) = crate::unhex(whole) else { return Vec::new() };
    let half = prefix[whole.len()..].chars().next().and_then(|c| c.to_digit(16)).map(|d| d as u8);
    if prefix.len() > whole.len() && half.is_none() {
      return Vec::new();
    }
    self.git_ids_now().beginning(&bytes, half)
  }

  /// How many objects have a Git id: about as many as the Git repository they came from holds.
  pub fn git_count(&mut self) -> usize {
    let ids = self.git_ids();
    ids.sorted.as_ref().map_or(0, |(_, count)| *count) + ids.of.len()
  }

  /// Every object that has a Git id.
  pub fn with_git_ids(&mut self) -> Vec<(Id, GitOid)> {
    self.git_ids().all()
  }

  /// Take in what other processes appended to the segment since this one
  /// last looked. Workspaces share a store, and each of them appends.
  fn catch_up(&mut self) -> Result<()> {
    let len = self.segment.metadata().map_err(|e| e.to_string())?.len();
    // Shorter than records this process read from it: cut by something that is not an append of
    // nv's, which cuts only bytes after the last whole record. Written to now, the records this
    // process holds as there would be zeros, or another's (seventieth round).
    if len < self.flushed {
      return Err(format!(
        "the store {} has a segment of {len} bytes, and {} bytes of whole records were read from it: it was cut short since, and nothing is written to it. `nv verify {}` says what is there",
        self.dir.display(),
        self.flushed,
        self.dir.display()
      ));
    }
    if len == self.flushed {
      return Ok(());
    }
    // What is waiting here to be written comes after those records, wherever it was thought to go.
    let waiting: Vec<(Id, Slot)> = self.pending_ids.iter().filter_map(|id| Some((*id, *self.index.get(id)?))).collect();
    let taken = scan(&self.segment, self.flushed, len, &mut self.index, self.sorted.as_ref(), &mut self.stats)?;
    for (id, mut slot) in waiting {
      slot.offset += taken;
      self.index.insert(id, slot);
    }
    self.flushed += taken;
    self.unread = len - self.flushed;
    Ok(())
  }

  /// What is wrong with the record at `at`, the first that reading the segment stopped at, if it
  /// is not a record cut short. A crash leaves the last record with fewer bytes than it says, and
  /// nothing after it. A record whose bytes are all there, with more after them, says a length it
  /// does not have: one bit of the length flipped, and every record after it would otherwise be
  /// cut away as a torn end by the next command that appends. A record whose first bytes are not
  /// a record's (zeros a crash left, or worse) is left to be cut as before.
  fn damage_at(&self, at: u64) -> Result<Option<String>> {
    let len = self.segment.metadata().map_err(|e| e.to_string())?.len();
    if len < at + HEADER as u64 {
      return Ok(None);
    }
    let mut h = [0u8; HEADER];
    self.segment.read_exact_at(&mut h, at).map_err(|e| format!("cannot read the segment: {e}"))?;
    let flags = h[1];
    if Kind::said_by(h[0]).is_none() || flags & !(F_DELTA | F_RAW) != 0 || flags == F_DELTA | F_RAW {
      return Ok(None);
    }
    let (raw, stored) = (u32::from_le_bytes(h[34..38].try_into().unwrap()), u32::from_le_bytes(h[38..42].try_into().unwrap()));
    let head = (HEADER + if flags & F_DELTA != 0 { BASE } else { 0 }) as u64;
    let there = len.saturating_sub(at + head);
    // How long the record is by what it holds: an object stored as it is, by its own length; a
    // compressed one, by its frame, where all of the frame is there.
    let whole = if flags & F_RAW != 0 {
      Some(raw as u64)
    } else {
      let mut frame = vec![0u8; there.min(zstd::zstd_safe::compress_bound(raw as usize) as u64) as usize];
      self.segment.read_exact_at(&mut frame, at + head).map_err(|e| format!("cannot read the segment: {e}"))?;
      zstd::zstd_safe::find_frame_compressed_size(&frame).ok().map(|n| n as u64)
    };
    Ok(
      whole
        .filter(|&whole| whole <= there && whole != stored as u64)
        .map(|whole| format!("the record there says it holds {stored} bytes, and holds {whole}, with {} bytes after them", there - whole)),
    )
  }

  /// Whether something is still waiting to be written after a flush: a command that only looks
  /// and found a torn end keeps what it worked out to itself, and saves nothing that names it.
  pub fn withheld(&self) -> bool {
    !(self.pending.is_empty() && self.pending_roots.is_empty() && self.pending_gits.is_empty())
  }

  /// Append what is waiting. One process at a time, each after whatever the
  /// others wrote: the segment is held for the length of the write.
  pub fn flush(&mut self) -> Result<()> {
    if self.pending.is_empty() && self.pending_roots.is_empty() && self.pending_gits.is_empty() {
      return Ok(());
    }
    // What a command that only looks worked out from the store is kept to itself (thirty-first
    // round: the first `nv status` after a snapshot appended the snapshot's trees and roots).
    if self.beside.is_some() || self.only_read() && !self.taking_in {
      return Ok(());
    }
    use std::os::fd::AsRawFd;
    crate::limits::lock(&self.segment, &format!("the store {}", self.dir.display()))?;
    let result = (|| {
      self.catch_up()?;
      // A command that only looks writes what it worked out (a tree, a Git id) only where that
      // cuts nothing: a torn end is left as it was found, for a command that appends to cut, and
      // what was worked out stays with this process and is worked out again by the next
      // (twenty-third round).
      if ONLY_LOOKING.load(std::sync::atomic::Ordering::Relaxed) {
        let torn = |log: &File, record: usize| log.metadata().is_ok_and(|m| m.len() % record as u64 != 0);
        if self.unread > 0 || torn(&self.git_log, GIT_RECORD) || torn(&self.roots_log, ROOT_RECORD) {
          return Ok(());
        }
      }
      if !self.pending.is_empty() {
        // New records go after the last whole one, so what follows it has to go first.
        // Nobody else is writing: what is there is what a killed process left.
        if self.unread > 0 {
          // Unless it is not a record cut short at all, but damage with whole records after it.
          if let Some(damage) = self.damage_at(self.flushed)? {
            return Err(format!(
              "the store {} is damaged at byte {} of its segment: {damage}. Nothing was written, so as not to cut away the records \
               after it; `nv verify {}` says what is damaged",
              self.dir.display(),
              self.flushed,
              self.dir.display()
            ));
          }
          self.segment.set_len(self.flushed).map_err(|e| format!("cannot cut the segment's torn end: {e}"))?;
          self.unread = 0;
        }
        if let Err(e) = self.segment.write_all(&self.pending) {
          crate::limits::pause_at("segment-write-failed");
          // Part of a record written (a full disk): cut back to the last whole one while the
          // segment is still held, or every look until the next append calls the store damaged
          // (sixty-ninth round). Not the records written whole: a process that opened the store
          // meanwhile took them in, holds its own of those objects as already there, and appends
          // after where it takes the end to be (seventieth round: two workspaces on one store and
          // a disk filling left zeros inside the segment, and a snapshot naming an object that
          // was gone). They stay, as the next append takes them in. What failed is said either way.
          let cut = self
            .segment
            .metadata()
            .map_err(|e| e.to_string())
            .and_then(|meta| {
              let whole = scan(&self.segment, self.flushed, meta.len(), &mut IdMap::default(), None, &mut Stats::default())?;
              self.segment.set_len(self.flushed + whole).map_err(|e| e.to_string())
            })
            .map_err(|e| format!(" (and its torn end could not be cut: {e})"))
            .err();
          return Err(format!("cannot write the segment: {e}{}", cut.unwrap_or_default()));
        }
        self.flushed += self.pending.len() as u64;
        self.pending.clear();
        // What a large object took is given back, not kept for the small ones that follow.
        if self.pending.capacity() > 4 * FLUSH_AT {
          self.pending = Vec::new();
        }
        self.pending_ids.clear();
      }
      // The objects are written: now what names them may be. After the last whole record, as the
      // segment's are: a record cut short would put every one after it out of step.
      if !self.pending_gits.is_empty() {
        cut_to_whole(&self.git_log, GIT_RECORD).map_err(|e| format!("cannot cut the git map's torn end: {e}"))?;
        if let Err(e) = self.git_log.write_all(&self.pending_gits) {
          let _ = cut_to_whole(&self.git_log, GIT_RECORD);
          return Err(format!("cannot write the git map: {e}"));
        }
        self.pending_gits.clear();
      }
      if !self.pending_roots.is_empty() {
        cut_to_whole(&self.roots_log, ROOT_RECORD).map_err(|e| format!("cannot cut the roots map's torn end: {e}"))?;
        if let Err(e) = self.roots_log.write_all(&self.pending_roots) {
          let _ = cut_to_whole(&self.roots_log, ROOT_RECORD);
          return Err(format!("cannot write the roots map: {e}"));
        }
        self.pending_roots.clear();
      }
      Ok(())
    })();
    unsafe { libc::flock(self.segment.as_raw_fd(), libc::LOCK_UN) };
    result
  }

  /// `flush`, of what was taken in from elsewhere, in a process that only looks as well: Git's
  /// commits as it follows Git, which are not worked out again from the store. What was worked out
  /// from it meanwhile goes with them. A torn end is still left for a command that records to cut.
  pub fn keep_taken_in(&mut self) -> Result<()> {
    self.taking_in(Store::flush)
  }

  /// Run `take`, which takes in from elsewhere, with the store written as it goes, as a command
  /// that records writes it: at every few megabytes, in a process that only looks as well (a
  /// review of the thirty-first round: a look that took in Git's commits kept every object of
  /// them in memory until it was done). A torn end is still left for a command that records to cut.
  pub fn taking_in<T>(&mut self, take: impl FnOnce(&mut Store) -> Result<T>) -> Result<T> {
    let was = std::mem::replace(&mut self.taking_in, true);
    let taken = take(self);
    self.taking_in = was;
    taken
  }

  /// Everything this store holds, durable: what is waiting written, then the segment and the logs
  /// synced to the disk. Before anything that a machine going down must not find without its
  /// objects: a ref, a commit published, a note, a file nv tracks written over. Synced whoever
  /// appended (a watcher's snapshot is this command's to keep once it writes over the files).
  pub fn durable(&mut self) -> Result<()> {
    self.keep_taken_in()?;
    // What a look withheld is never made to look durable: something is about to name it.
    if !(self.pending.is_empty() && self.pending_roots.is_empty() && self.pending_gits.is_empty()) {
      return Err(format!(
        "the store {} ends in a torn record, which a command that only looks leaves as it is: a command that records cuts it",
        self.dir.display()
      ));
    }
    self.sync_files()
  }

  fn sync_files(&self) -> Result<()> {
    let mut synced = self.synced.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    for (at, (file, what)) in
      [(&self.segment, "segment"), (&self.git_log, "git map"), (&self.roots_log, "roots map")].into_iter().enumerate()
    {
      let failed = |e: std::io::Error| format!("cannot make the {what} of {} durable: {e}", self.dir.display());
      // Taken before the sync: a write that comes during it changes the times, and is synced next.
      let stamp = stamp_of(file).map_err(failed)?;
      if synced[at] == Some(stamp) {
        continue;
      }
      crate::sync_file(file).map_err(failed)?;
      self.syncs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
      synced[at] = Some(stamp);
    }
    Ok(())
  }

  fn forget(&mut self) {
    self.cache.clear();
    self.cache_bytes = 0;
  }

  fn remember(&mut self, id: Id, bytes: std::sync::Arc<Vec<u8>>) {
    if self.cache_bytes > CACHE_BYTES {
      self.forget();
    }
    self.cache_bytes += bytes.len();
    self.cache.insert(id, bytes);
  }

  /// Store an object and return its id. `base` names an object this one is
  /// probably similar to: the version of the file or directory it replaces.
  pub fn put(&mut self, kind: Kind, bytes: &[u8], base: Option<Id>) -> Result<Id> {
    // A record says how long its object is in four bytes. Longer, it would be written and never read back.
    if bytes.len() > u32::MAX as usize {
      return Err(format!("an object of {} bytes is more than the store holds in one (4 GiB less one byte)", bytes.len()));
    }
    let id = object_id(kind, bytes);
    if self.contains(&id) {
      return Ok(id);
    }
    let mut flags = 0u8;
    let mut base_id = [0u8; 32];
    let mut depth = 0;
    let mut stored: Option<Vec<u8>> = None;
    if let Some(base) = base
      && let Some(slot) = self.slot(&base)
      && slot.depth < MAX_CHAIN
      && let Some(base_bytes) = self.get(&base)?
    {
      let delta = compress_against(&base_bytes, bytes)?;
      // A delta that saves little is not worth a link in the chain.
      if delta.len() * 2 < bytes.len() {
        (flags, base_id, depth) = (F_DELTA, base, slot.depth + 1);
        stored = Some(delta);
      }
    }
    // Stored as it is, an object is written from where it lies: a large file is not held twice.
    let stored: std::borrow::Cow<[u8]> = match stored {
      Some(s) => s.into(),
      None => match compressed(bytes)? {
        Some(z) => z.into(),
        None => {
          flags = F_RAW;
          bytes.into()
        }
      },
    };
    let head = HEADER + if flags & F_DELTA != 0 { BASE } else { 0 };
    let offset = self.flushed + (self.pending.len() + head) as u64;
    self.pending.push(kind as u8);
    self.pending.push(flags);
    self.pending.extend_from_slice(&id);
    self.pending.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    self.pending.extend_from_slice(&(stored.len() as u32).to_le_bytes());
    if flags & F_DELTA != 0 {
      self.pending.extend_from_slice(&base_id);
    }
    self.pending.extend_from_slice(&stored);
    self.index.insert(id, Slot { offset, stored: stored.len() as u32, raw: bytes.len() as u32, flags, base: base_id, depth });
    self.pending_ids.push(id);
    self.stats.add(kind as u8, flags, bytes.len() as u32, head + stored.len());
    drop(stored);
    // Kept for the delta that usually follows, as `get` keeps what it reads: not a large one.
    if kind == Kind::Blob && bytes.len() <= KEPT_UP_TO {
      self.remember(id, std::sync::Arc::new(bytes.to_vec()));
    }
    if self.pending.len() >= FLUSH_AT {
      self.flush()?;
    }
    Ok(id)
  }

  /// What a record holds of an object: the byte that says its kind, and its bytes as stored.
  /// One read for both, of a record that is not large.
  fn stored_bytes(&self, slot: &Slot) -> Result<(u8, Vec<u8>)> {
    const AT_ONCE: usize = 64 << 10;
    // An index that says an object is beyond the end of the segment, or before its start, is damaged.
    let damaged = || "the store's index names bytes the segment does not have".to_string();
    let head = HEADER + if slot.flags & F_DELTA != 0 { BASE } else { 0 };
    let from = slot.offset.checked_sub(head as u64).ok_or_else(damaged)?;
    let stored = slot.stored as usize;
    // A record is in one place whole, and it is where its first byte is: an object of no bytes
    // on disk ends where what is not yet written begins.
    if from >= self.flushed {
      let at = (from - self.flushed) as usize;
      let record = at.checked_add(head + stored).and_then(|end| self.pending.get(at..end)).ok_or_else(damaged)?;
      return Ok((record[0], record[head..].to_vec()));
    }
    let cannot = |e: std::io::Error| format!("cannot read the segment: {e}");
    if stored <= AT_ONCE {
      let mut record = vec![0u8; head + stored];
      self.segment.read_exact_at(&mut record, from).map_err(cannot)?;
      let kind = record[0];
      record.drain(..head);
      return Ok((kind, record));
    }
    let (mut kind, mut out) = ([0u8; 1], vec![0u8; stored]);
    self.segment.read_exact_at(&mut kind, from).map_err(cannot)?;
    self.segment.read_exact_at(&mut out, slot.offset).map_err(cannot)?;
    Ok((kind[0], out))
  }

  /// The directory `id`, read and checked as `manifest::load` reads it, and kept for the next
  /// time it is asked for: an id names the same directory for as long as the process runs. What
  /// is kept is bounded by its entries, so that a walk of everything holds no more than this.
  pub fn dir(&mut self, id: &Id) -> Result<std::sync::Arc<crate::manifest::Dir>> {
    const KEPT_ENTRIES: usize = 1 << 18;
    if let Some(hit) = self.dirs.get(id) {
      return Ok(hit.clone());
    }
    let dir = std::sync::Arc::new(crate::manifest::load(self, id)?);
    if self.dir_entries + dir.len() > KEPT_ENTRIES {
      self.dirs.clear();
      self.dir_entries = 0;
    }
    self.dir_entries += dir.len();
    self.dirs.insert(*id, dir.clone());
    Ok(dir)
  }

  /// The bytes of an object, or `None` if the store does not hold it. Every object is hashed as
  /// it is read, a delta's base as well, though the object made of it is hashed too: leaving the
  /// bases out took a fifth off a diff of 2,000 files, and was not done.
  pub fn get(&mut self, id: &Id) -> Result<Option<std::sync::Arc<Vec<u8>>>> {
    if let Some(hit) = self.cache.get(id) {
      return Ok(Some(hit.clone()));
    }
    let slot = match self.slot(id) {
      Some(slot) => slot,
      // Another process may have written it since this one opened the store.
      None => {
        self.catch_up()?;
        match self.slot(id) {
          Some(slot) => slot,
          None => return self.beside.as_mut().map_or(Ok(None), |beside| beside.get(id)),
        }
      }
    };
    // Nobody here wrote it: what it says it unpacks to is not made room for beyond this.
    if self.beside.is_some() && slot.raw > READ_UP_TO {
      return Err(format!("{} is {} bytes, more than is read from another workspace's store", crate::hex(id), slot.raw));
    }
    let (kind, stored) = self.stored_bytes(&slot)?;
    let kind = Kind::said_by(kind).ok_or_else(|| format!("{} is damaged in the store: it does not say what it is", crate::hex(id)))?;
    let bytes = if slot.flags & F_RAW != 0 {
      stored
    } else if slot.flags & F_DELTA != 0 {
      if self.reading > 4 * MAX_CHAIN as usize {
        return Err(format!("{} is a delta of a delta, more of them than a store has in one line", crate::hex(id)));
      }
      self.reading += 1;
      let base = self.get(&slot.base);
      self.reading -= 1;
      let base = base?.ok_or_else(|| format!("the base of {} is missing", crate::hex(id)))?;
      apply_delta(&base, &stored, slot.raw as usize, &|bytes| object_id(kind, bytes) == *id)?
    } else {
      unpacked(slot.raw as usize, |d, out| d.decompress(out, &stored))
        .map_err(|code| format!("cannot decompress an object: {}", zstd::zstd_safe::get_error_name(code)))?
    };
    // What is handed out is what was asked for, or nothing: bytes the disk gave back changed
    // would otherwise be written into a workspace and published as if they were the file.
    if object_id(kind, &bytes) != *id {
      return Err(format!("{} is damaged in the store: its bytes are no longer the ones it was named for", crate::hex(id)));
    }
    let bytes = std::sync::Arc::new(bytes);
    if slot.raw as usize <= KEPT_UP_TO {
      self.remember(*id, bytes.clone());
    }
    Ok(Some(bytes))
  }

  /// Record Git's id for an object.
  pub fn map_git(&mut self, kind: Kind, id: Id, oid: GitOid) -> Result<()> {
    let ids = self.git_ids();
    if ids.git_of(&id).is_some() {
      return Ok(());
    }
    ids.of.insert(id, oid);
    ids.back.insert(oid, id);
    ids.added = true;
    let mut record = Vec::with_capacity(53);
    record.push(kind as u8);
    record.extend_from_slice(&id);
    record.extend_from_slice(&oid);
    // Not before the object it names is in the segment: a process killed in between
    // would leave a Git id that leads to nothing. With nothing waiting, appended now, as every
    // append is: holding the segment, after the last whole record (round 18: written straight
    // after a torn end, every later record was read out of step).
    self.pending_gits.extend_from_slice(&record);
    if self.pending.is_empty() { self.flush() } else { Ok(()) }
  }

  /// The root tree of a commit, if it was worked out before: `Some(None)` for one with no files.
  pub fn root_known(&self, commit: &Id) -> Option<Option<Id>> {
    if let Some(root) = self.roots.get(commit) {
      return Some(*root);
    }
    if let Some(beside) = &self.beside {
      return beside.root_known(commit);
    }
    let (map, count) = self.roots_sorted.as_ref()?;
    let record = |i: usize| &map[ROOTS_IDX_HEADER + i * ROOT_RECORD..ROOTS_IDX_HEADER + (i + 1) * ROOT_RECORD];
    let (mut low, mut high) = (0, *count);
    while low < high {
      let mid = (low + high) / 2;
      match record(mid)[..32].cmp(&commit[..]) {
        std::cmp::Ordering::Less => low = mid + 1,
        std::cmp::Ordering::Greater => high = mid,
        std::cmp::Ordering::Equal => {
          let r = record(mid);
          return Some((r[32] != 0).then(|| r[33..65].try_into().unwrap()));
        }
      }
    }
    None
  }

  /// Every root known, for checking them.
  pub fn all_roots(&self) -> Vec<(Id, Option<Id>)> {
    let mut all: Vec<(Id, Option<Id>)> = self.roots.iter().map(|(c, r)| (*c, *r)).collect();
    if let Some((map, count)) = &self.roots_sorted {
      for i in 0..*count {
        let r = &map[ROOTS_IDX_HEADER + i * ROOT_RECORD..ROOTS_IDX_HEADER + (i + 1) * ROOT_RECORD];
        all.push((r[..32].try_into().unwrap(), (r[32] != 0).then(|| r[33..65].try_into().unwrap())));
      }
    }
    all
  }

  /// Write every root recorded so far into `roots.idx`, so that the next process reads none of
  /// `roots.map`. Read from the file, not from what this process holds: others may have added
  /// some since it opened the store.
  fn checkpoint_roots(&mut self) -> Result<()> {
    let records = self.roots_log.metadata().map_or(0, |m| m.len() as usize / ROOT_RECORD);
    let (sorted, covered) = sorted_roots(&self.dir, &self.roots_log);
    if covered == records && sorted.is_some() {
      return Ok(());
    }
    let mut all: Vec<[u8; ROOT_RECORD]> = Vec::with_capacity(records);
    if let Some((map, count)) = &sorted {
      for i in 0..*count {
        all.push(map[ROOTS_IDX_HEADER + i * ROOT_RECORD..ROOTS_IDX_HEADER + (i + 1) * ROOT_RECORD].try_into().unwrap());
      }
    }
    let mut tail = vec![0u8; (records - covered) * ROOT_RECORD];
    self.roots_log.read_exact_at(&mut tail, (covered * ROOT_RECORD) as u64).map_err(|e| format!("cannot read the roots map: {e}"))?;
    all.extend(tail.as_chunks::<ROOT_RECORD>().0.iter().filter(|r| names_something(&r[..32])).copied());
    // A commit's root is what its changes make it: recorded twice, it is the same both times.
    all.sort_unstable_by(|a, b| a[..32].cmp(&b[..32]));
    all.dedup_by(|a, b| a[..32] == b[..32]);
    let mut out = Vec::with_capacity(ROOTS_IDX_HEADER + all.len() * ROOT_RECORD);
    out.extend_from_slice(ROOTS_IDX_MAGIC);
    out.extend_from_slice(&(records as u64).to_le_bytes());
    out.extend_from_slice(&(all.len() as u64).to_le_bytes());
    for record in &all {
      out.extend_from_slice(record);
    }
    let path = self.dir.join("roots.idx");
    let temp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&temp, &out).and_then(|_| std::fs::rename(&temp, &path)).map_err(|e| format!("cannot write the roots index: {e}"))?;
    let (sorted, covered) = sorted_roots(&self.dir, &self.roots_log);
    self.roots_sorted = sorted;
    self.roots = roots_after(&self.roots_log, covered);
    self.roots_added = 0;
    Ok(())
  }

  pub fn set_root(&mut self, commit: Id, root: Option<Id>) -> Result<()> {
    if self.root_known(&commit).is_some() {
      return Ok(());
    }
    self.roots.insert(commit, root);
    self.roots_added += 1;
    let mut record = Vec::with_capacity(65);
    record.extend_from_slice(&commit);
    record.push(root.is_some() as u8);
    record.extend_from_slice(&root.unwrap_or([0; 32]));
    // Not before the tree it names is in the segment: another process reads this file. In a
    // process that only looks, kept to itself with what else it worked out, even where the tree
    // was in the store already (thirty-second round: at a state seen before, nothing waited with
    // the root, and the first `nv status` appended it to `roots.map`).
    if self.beside.is_some() {
      return Ok(());
    }
    let kept = self.only_read() && !self.taking_in;
    if self.pending.is_empty() && !kept {
      self.roots_log.write_all(&record).map_err(|e| format!("cannot write the roots map: {e}"))
    } else {
      self.pending_roots.extend_from_slice(&record);
      Ok(())
    }
  }

  /// The lock every write of a ref holds from its look at the ref to its write: workspaces share
  /// a store, and so its refs, and a ref looked at and then replaced whole would otherwise be
  /// replaced over what another wrote in between, both told they had written it. A `flock`, which
  /// the system lets go of with the process however it ends: a kill leaves no lock to wait on.
  fn refs_held(&self) -> Result<File> {
    let path = self.dir.join("refs.lock");
    let file = File::options().create(true).append(true).open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    crate::limits::lock(&file, &format!("the refs of the store {}", self.dir.display()))?;
    Ok(file)
  }

  /// A named pointer to a commit. Moving it is the one write that has to be
  /// agreed on: it succeeds only if the pointer still holds `expected`.
  pub fn compare_and_set_ref(&self, name: &str, expected: Option<Id>, new: Id) -> Result<bool> {
    let path = self.dir.join("refs").join(name);
    // A look before the lock, so that a ref that moved costs neither a sync nor a wait.
    if self.read_ref(name) != expected {
      return Ok(false);
    }
    std::fs::create_dir_all(path.parent().expect("under refs")).map_err(|e| e.to_string())?;
    // Nothing names an object a machine that goes down can lose.
    self.sync_files()?;
    let _held = self.refs_held()?;
    if self.read_ref(name) != expected {
      return Ok(false);
    }
    #[cfg(test)]
    tests::BETWEEN_LOOK_AND_WRITE.with_borrow_mut(|hook| hook.as_mut().map(|hook| hook()));
    emptied_away(&path);
    let failed = |e: std::io::Error| format!("cannot write the ref {name}: {e}");
    let temp = half_written(&path);
    std::fs::write(&temp, crate::hex(&new)).map_err(|e| {
      let _ = std::fs::remove_file(&temp);
      failed(e)
    })?;
    let placed = match expected {
      // Made only where there is none, which the file system itself says: a writer that takes no
      // lock (an nv from before it was taken) keeps the ref it made.
      None => match std::fs::hard_link(&temp, &path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        // A file system with no second names: the lock alone keeps writers apart.
        Err(_) => std::fs::rename(&temp, &path).map(|()| true),
      },
      Some(_) => std::fs::rename(&temp, &path).map(|()| true),
    };
    let _ = std::fs::remove_file(&temp);
    placed.map_err(failed)
  }

  /// Point a ref at a commit whatever it pointed at: for a copy of someone else's ref.
  pub fn set_ref(&self, name: &str, id: Id) -> Result<()> {
    let path = self.dir.join("refs").join(name);
    std::fs::create_dir_all(path.parent().expect("under refs")).map_err(|e| e.to_string())?;
    self.sync_files()?;
    // Not between another writer's look and its write.
    let _held = self.refs_held()?;
    emptied_away(&path);
    let temp = half_written(&path);
    std::fs::write(&temp, crate::hex(&id)).and_then(|_| std::fs::rename(&temp, &path)).map_err(|e| {
      let _ = std::fs::remove_file(&temp);
      e.to_string()
    })
  }

  /// Remove a ref. `false` if there was none; an error if there is one and it could not be
  /// removed (a review of the thirty-first round's pull request: that was `false` too, and a
  /// ref still there was said to be gone).
  pub fn delete_ref(&self, name: &str) -> Result<bool> {
    let _held = self.refs_held()?;
    self.remove_ref(name)
  }

  /// Remove a ref if it still names `expected`: what a command made and takes back, and not what
  /// another made of the ref since. An error, as `delete_ref`'s, where it could not be removed.
  pub fn compare_and_delete_ref(&self, name: &str, expected: Id) -> Result<bool> {
    let _held = self.refs_held()?;
    if self.read_ref(name) != Some(expected) {
      return Ok(false);
    }
    #[cfg(test)]
    tests::BETWEEN_LOOK_AND_WRITE.with_borrow_mut(|hook| hook.as_mut().map(|hook| hook()));
    self.remove_ref(name)
  }

  /// `delete_ref` once the lock is held.
  fn remove_ref(&self, name: &str) -> Result<bool> {
    match std::fs::remove_file(self.dir.join("refs").join(name)) {
      Ok(()) => Ok(true),
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
      Err(e) => Err(format!("cannot remove the ref {name}: {e}")),
    }
  }

  /// The refs that stand where a ref `name` would be made, as Git finds them: one whose name is
  /// a directory of `name` (`x` for `x/y`), else those whose names begin with `name/`, by name.
  /// A ref is a file under `refs`, so neither can be made beside the other (thirty-second round:
  /// a fetch met one and died of the system's "File exists").
  pub fn refs_in_the_way(&self, name: &str) -> Vec<String> {
    let refs = self.dir.join("refs");
    let above = name.match_indices('/').map(|(at, _)| &name[..at]).find(|above| refs.join(above).is_file());
    match above {
      Some(above) => vec![above.to_string()],
      None => self.refs_under(name).into_iter().map(|(below, _)| format!("{name}/{below}")).collect(),
    }
  }

  /// The refs under a prefix (`heads`, `tags`, `remotes/origin`), by name.
  pub fn refs_under(&self, prefix: &str) -> Vec<(String, Id)> {
    // A name may have `/` in it: `feature/x` is a file in a directory.
    fn below(dir: &Path, name: &str, found: &mut Vec<(String, Id)>) {
      for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(part) = entry.file_name().into_string() else { continue };
        // `~` is in no ref's name: a file with one is a ref half written.
        if part.contains('~') {
          continue;
        }
        let name = if name.is_empty() { part.clone() } else { format!("{name}/{part}") };
        if entry.file_type().is_ok_and(|t| t.is_dir()) {
          below(&entry.path(), &name, found);
        } else if let Some(id) =
          std::fs::read_to_string(entry.path()).ok().and_then(|text| crate::unhex(text.trim())).and_then(|b| Id::try_from(b).ok())
        {
          found.push((name, id));
        }
      }
    }
    let mut found = Vec::new();
    below(&self.dir.join("refs").join(prefix), "", &mut found);
    found.sort();
    found
  }

  /// Every object's id.
  pub fn ids(&self) -> Vec<Id> {
    let mut ids: Vec<Id> = self.index.keys().copied().collect();
    if let Some(sorted) = &self.sorted {
      ids.extend((0..sorted.count).map(|i| Id::try_from(&sorted.record(i)[..32]).unwrap()));
    }
    ids
  }

  /// Read every object and hash it: `(objects read, what is wrong)`. An
  /// object is wrong if it cannot be read or is not what its name says.
  pub fn check(&mut self) -> Result<(usize, Vec<String>)> {
    const HELD_BY_A_CHECK: usize = 32 << 20;
    // Bytes after the last whole record may be a record another process is appending: whole once
    // it lets go of the segment, which is waited for before they are called damage (forty-eighth
    // round: `nv verify` said a store was damaged while another workspace wrote to it).
    if self.unread > 0 {
      use std::os::fd::AsRawFd;
      crate::limits::lock(&self.segment, &format!("the store {}", self.dir.display()))?;
      let caught = self.catch_up();
      unsafe { libc::flock(self.segment.as_raw_fd(), libc::LOCK_UN) };
      caught?;
    }
    let ids = self.ids();
    let mut wrong = Vec::new();
    if self.unread > 0 {
      wrong.push(format!(
        "{} bytes after the last whole record of the segment: a record cut short, or damage that hides the records after it",
        self.unread
      ));
    }
    for id in &ids {
      let kind = self.kind_of(id)?;
      match (kind, self.get(id)) {
        (Some(kind), Ok(Some(bytes))) if object_id(kind, &bytes) == *id => {}
        (_, Err(e)) => wrong.push(format!("{}: {e}", crate::hex(id))),
        _ => wrong.push(format!("{}: is not the object its name says", crate::hex(id))),
      }
      // Reading everything must not mean holding everything; and holding nothing meant reading
      // every chain of deltas from its start for each object on it.
      if self.cache_bytes > HELD_BY_A_CHECK {
        self.forget();
      }
    }
    // What names an object has to name one that is there: a Git id, a ref.
    for (id, oid) in self.with_git_ids() {
      if !self.contains(&id) {
        wrong.push(format!("{}: has the Git id {} and is not in the store", crate::hex(&id), crate::hex(&oid)));
      }
    }
    let mut dirs = vec![self.dir.join("refs")];
    while let Some(dir) = dirs.pop() {
      for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
          dirs.push(path);
        } else if let Some(id) =
          std::fs::read_to_string(&path).ok().and_then(|text| crate::unhex(text.trim())).and_then(|b| Id::try_from(b).ok())
          && !self.contains(&id)
        {
          wrong.push(format!("{}: the ref {} names it and it is not in the store", crate::hex(&id), path.display()));
        }
      }
    }
    Ok((ids.len(), wrong))
  }

  pub fn read_ref(&self, name: &str) -> Option<Id> {
    let text = std::fs::read_to_string(self.dir.join("refs").join(name)).ok()?;
    crate::unhex(text.trim())?.try_into().ok()
  }

  /// A commit by Git id, by this store's id, or by ref name.
  pub fn resolve(&mut self, rev: &str) -> Option<Id> {
    if let Some(bytes) = crate::unhex(rev) {
      if let Ok(oid) = GitOid::try_from(bytes.as_slice()) {
        return self.of_git(&oid);
      }
      if let Ok(id) = Id::try_from(bytes.as_slice()) {
        return self.contains(&id).then_some(id);
      }
    }
    self.read_ref(rev)
  }
}

/// With this many objects outside the sorted index, closing the store rewrites it.
const CHECKPOINT_AT: usize = 512;

impl Drop for Store {
  fn drop(&mut self) {
    let _ = self.flush();
    if self.only_read() {
      return;
    }
    if self.index.len() >= CHECKPOINT_AT {
      let _ = self.checkpoint();
    }
    if !self.withheld() && self.git.as_ref().is_some_and(|ids| ids.added && ids.of.len() >= GIT_CHECKPOINT_AT) {
      let _ = self.checkpoint_git();
    }
    if !self.withheld() && self.roots_added > 0 && self.roots.len() >= ROOTS_CHECKPOINT_AT {
      let _ = self.checkpoint_roots();
    }
  }
}

/// A blob larger than this is not kept in memory once it is read or written.
const KEPT_UP_TO: usize = 8 << 20;

/// The largest object read from another workspace's store.
const READ_UP_TO: u32 = 256 << 20;

/// A file of another workspace's, for reading: not waited on where it is a pipe, and refused where
/// it is anything but a file with an end.
pub(crate) fn open_regular(path: &Path) -> std::io::Result<File> {
  use std::os::unix::fs::OpenOptionsExt;
  let file = File::options().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY).open(path)?;
  if file.metadata()?.is_file() { Ok(file) } else { Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "it is no file")) }
}

/// An object compressed by itself, or `None` where that saves nothing. Of a large one a sample
/// is tried first, from its start, middle and end: bytes that do not compress (a video, an
/// archive) are then not compressed whole only to be thrown away, which took as much memory
/// again as the object.
fn compressed(bytes: &[u8]) -> Result<Option<Vec<u8>>> {
  use zstd::zstd_safe::compress_bound;
  const SAMPLED_FROM: usize = 16 << 20;
  const SAMPLE: usize = 256 << 10;
  if bytes.len() >= SAMPLED_FROM {
    let mut sample = Vec::with_capacity(3 * SAMPLE);
    for start in [0, bytes.len() / 2 - SAMPLE / 2, bytes.len() - SAMPLE] {
      sample.extend_from_slice(&bytes[start..start + SAMPLE]);
    }
    let tried = packed(sample.len(), |c, out| {
      out.reserve_exact(compress_bound(sample.len()));
      c.compress2(out, &sample)
    })?;
    if tried.len() * 100 >= sample.len() * 99 {
      return Ok(None);
    }
  }
  let z = packed(bytes.len(), |c, out| {
    out.reserve_exact(compress_bound(bytes.len()));
    c.compress2(out, bytes)
  })?;
  Ok((z.len() < bytes.len()).then_some(z))
}

thread_local! {
  /// The thread's zstd contexts, made once and used for one frame after another: making one and
  /// letting it go took 15 µs each time, fifty times what reading a small object out of one takes
  /// and twelve times what writing one does. One that is in use is not in here.
  static PACKER: std::cell::Cell<Option<zstd::zstd_safe::CCtx<'static>>> = const { std::cell::Cell::new(None) };
  static UNPACKER: std::cell::Cell<Option<zstd::zstd_safe::DCtx<'static>>> = const { std::cell::Cell::new(None) };
}

/// A context that worked on this much is let go: what it grew to for a large file is not held
/// for the small ones after it.
const CONTEXT_KEPT_UP_TO: usize = 1 << 20;

/// One frame compressed by the thread's context, at the level the store uses. `frame` sets what
/// else the frame needs (a window, a prefix, a dictionary) and compresses into what it is given;
/// `size` is how many bytes it reads, with what it compresses against.
fn packed<'p>(
  size: usize,
  frame: impl FnOnce(&mut zstd::zstd_safe::CCtx<'p>, &mut Vec<u8>) -> zstd::zstd_safe::SafeResult,
) -> Result<Vec<u8>> {
  use zstd::zstd_safe::{CCtx, CParameter, ResetDirective, get_error_name};
  let fail = |code: usize| format!("cannot compress an object: {}", get_error_name(code));
  let mut kept = match PACKER.take() {
    Some(kept) => kept,
    None => CCtx::try_create().ok_or("no memory to compress an object")?,
  };
  /// The context for as long as it is borrowed, as one that may look at what lives for `'p`.
  ///
  /// SAFETY: only the lifetime of what the context may be handed to look at (a prefix) is
  /// changed. The caller resets the context, which makes it forget, before it keeps it; a
  /// context that cannot be reset, or whose frame panicked, is dropped.
  unsafe fn lent<'a, 'p>(kept: &'a mut CCtx<'static>) -> &'a mut CCtx<'p> {
    unsafe { std::mem::transmute::<&'a mut CCtx<'static>, &'a mut CCtx<'p>>(kept) }
  }
  let done = {
    // SAFETY: `kept` is reset below before it is kept.
    let lent = unsafe { lent(&mut kept) };
    lent.set_parameter(CParameter::CompressionLevel(LEVEL)).and_then(|_| {
      let mut out = Vec::new();
      frame(lent, &mut out).map(|_| out)
    })
  };
  if size <= CONTEXT_KEPT_UP_TO && kept.reset(ResetDirective::SessionAndParameters).is_ok() {
    PACKER.set(Some(kept));
  }
  done.map_err(fail)
}

/// One frame of `raw` bytes decompressed by the thread's context; `frame` as for `packed`.
fn unpacked<'p>(
  raw: usize,
  frame: impl FnOnce(&mut zstd::zstd_safe::DCtx<'p>, &mut Vec<u8>) -> zstd::zstd_safe::SafeResult,
) -> std::result::Result<Vec<u8>, usize> {
  use zstd::zstd_safe::{DCtx, ResetDirective};
  let mut kept = match UNPACKER.take() {
    Some(kept) => kept,
    None => DCtx::try_create().ok_or(0usize)?,
  };
  /// SAFETY: as in `packed`.
  unsafe fn lent<'a, 'p>(kept: &'a mut DCtx<'static>) -> &'a mut DCtx<'p> {
    unsafe { std::mem::transmute::<&'a mut DCtx<'static>, &'a mut DCtx<'p>>(kept) }
  }
  let done = {
    // SAFETY: `kept` is reset below before it is kept.
    let lent = unsafe { lent(&mut kept) };
    let mut out = Vec::with_capacity(raw);
    frame(lent, &mut out).map(|_| out)
  };
  if kept.reset(ResetDirective::SessionAndParameters).is_ok() {
    UNPACKER.set(Some(kept));
  }
  done
}

/// A base as long as this, or longer, is matched against over long distances, and used where
/// it lies: zstd, at the level used here and given a dictionary, looks only at the last megabyte
/// of it (a large file with a byte changed near its start was stored whole), and copies it. A
/// shorter base is given as a dictionary, as it always was: zstd then finds more of it, and the
/// deltas of source files are a third the size.
const FAR_FROM: usize = 512 << 10;

/// What a zstd dictionary begins with. Bytes that begin so are never given to zstd as a
/// dictionary: it would read them as one, tables and all, or refuse them for not being one.
const DICTIONARY: [u8; 4] = [0x37, 0xa4, 0x30, 0xec];

/// `new` compressed with `base` as what came before it: what `zstd --patch-from` does.
fn compress_against(base: &[u8], new: &[u8]) -> Result<Vec<u8>> {
  use zstd::zstd_safe::{CParameter, compress_bound};
  let out = packed(base.len() + new.len(), |c, out| {
    // A window wide enough to reach all of the base.
    let window = (base.len() + new.len()).max(1 << 10).next_power_of_two().trailing_zeros().clamp(10, 31);
    c.set_parameter(CParameter::WindowLog(window))?;
    if base.len() >= FAR_FROM {
      c.set_parameter(CParameter::EnableLongDistanceMatching(true))?;
      c.ref_prefix(base)?;
    } else if base.starts_with(&DICTIONARY) {
      c.ref_prefix(base)?;
    } else {
      c.load_dictionary(base)?;
    }
    out.reserve_exact(compress_bound(new.len()));
    c.compress2(out, new)
  });
  let mut out = out.map_err(|why| why.replacen("an object", "an object against the one before it", 1))?;
  out.shrink_to_fit();
  Ok(out)
}

/// The object a delta stands for, given what it was made against. A delta written before
/// mizchi/newvcs#36 against bytes that begin as a zstd dictionary does was made with them read
/// as one: where reading them as plain bytes does not give the object `is` knows, that is tried.
fn apply_delta(base: &[u8], delta: &[u8], raw: usize, is: &dyn Fn(&[u8]) -> bool) -> Result<Vec<u8>> {
  use zstd::zstd_safe::{DParameter, get_error_name};
  let apply = |as_dictionary: bool| -> std::result::Result<Vec<u8>, usize> {
    unpacked(raw, |d, out| {
      d.set_parameter(DParameter::WindowLogMax(31))?;
      if as_dictionary {
        d.load_dictionary(base)?;
      } else {
        d.ref_prefix(base)?;
      }
      d.decompress(out, delta)
    })
  };
  let plain = apply(false);
  // Whether it is the object is the caller's to check, as of every object; here it is asked
  // only to choose between the two readings.
  if base.starts_with(&DICTIONARY)
    && !plain.as_ref().is_ok_and(|bytes| is(bytes))
    && let Ok(bytes) = apply(true)
    && is(&bytes)
  {
    return Ok(bytes);
  }
  plain.map_err(|code| format!("cannot apply a delta: {}", get_error_name(code)))
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A blob put in `store` and given a made-up Git id, flushed: the id it got, and the Git id.
  fn given_git_id(store: &mut Store, n: u8) -> (Id, GitOid) {
    let id = store.put(Kind::Blob, format!("blob {n}\n").as_bytes(), None).unwrap();
    store.flush().unwrap();
    let oid = [n; 20];
    store.map_git(Kind::Blob, id, oid).unwrap();
    store.flush().unwrap();
    (id, oid)
  }

  #[test]
  fn a_git_id_table_holds_what_another_process_appended_meanwhile() {
    // Round 18: forks append to one `git.map` and each keeps a `git.idx`. A table written by a
    // process that had not taken in what another appended since it looked said it held it.
    let dir = crate::test_dir("nv-gitidx");
    let _ = std::fs::remove_dir_all(&dir);
    let mut first = Store::create(&dir).unwrap();
    let (own, own_oid) = given_git_id(&mut first, 1);
    let mut other = Store::open(&dir).unwrap();
    let (theirs, their_oid) = given_git_id(&mut other, 2);
    drop(other);
    // Looked before, it finds what the other gave all the same.
    assert_eq!(first.of_git(&their_oid), Some(theirs));
    let (later, later_oid) = given_git_id(&mut first, 3);
    first.checkpoint_git().unwrap();
    drop(first);
    let mut fresh = Store::open(&dir).unwrap();
    for (id, oid) in [(own, own_oid), (theirs, their_oid), (later, later_oid)] {
      assert_eq!(fresh.of_git(&oid), Some(id));
      assert_eq!(fresh.git_of(&id), Some(oid));
    }
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn a_git_id_is_appended_after_the_last_whole_record() {
    // Round 18: a Git id written with nothing else waiting went straight after a torn end of
    // `git.map`, and every record after it was read out of step.
    let dir = crate::test_dir("nv-gitmap-torn");
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = Store::create(&dir).unwrap();
    let (a, a_oid) = given_git_id(&mut store, 1);
    drop(store);
    let mut log = std::fs::OpenOptions::new().append(true).open(dir.join("git.map")).unwrap();
    std::io::Write::write_all(&mut log, &[0u8; 17]).unwrap();
    let mut store = Store::open(&dir).unwrap();
    let (b, b_oid) = given_git_id(&mut store, 2);
    drop(store);
    assert_eq!(std::fs::metadata(dir.join("git.map")).unwrap().len() % GIT_RECORD as u64, 0);
    let mut store = Store::open(&dir).unwrap();
    assert_eq!((store.of_git(&a_oid), store.of_git(&b_oid)), (Some(a), Some(b)));
    std::fs::remove_dir_all(&dir).unwrap();
  }

  #[test]
  fn roots_are_found_in_the_sorted_index_and_after_it() {
    let dir = crate::test_dir("nv-roots");
    let _ = std::fs::remove_dir_all(&dir);
    let id = |n: u32| -> Id { *blake3::hash(&n.to_le_bytes()).as_bytes() };
    {
      let mut store = Store::create(&dir).unwrap();
      for n in 0..2000 {
        store.set_root(id(n), (n % 3 != 0).then(|| id(n + 100_000))).unwrap();
      }
      // Closing a store that recorded this many writes them into `roots.idx`.
    }
    assert!(dir.join("roots.idx").is_file());
    {
      let mut store = Store::open(&dir).unwrap();
      assert!(store.roots.is_empty(), "nothing of roots.map is read when roots.idx holds it all");
      for n in 2000..2010 {
        store.set_root(id(n), Some(id(n + 100_000))).unwrap();
      }
    }
    let store = Store::open(&dir).unwrap();
    assert_eq!(store.roots.len(), 10, "only what was recorded after roots.idx is read");
    for n in 0..2010 {
      assert_eq!(store.root_known(&id(n)), Some((n % 3 != 0 || n >= 2000).then(|| id(n + 100_000))), "{n}");
    }
    assert_eq!(store.root_known(&id(5_000_000)), None);
    assert_eq!(store.all_roots().len(), 2010);
    // An index that is not of this roots.map (cut short, or of more records) is not believed.
    drop(store);
    let idx = std::fs::read(dir.join("roots.idx")).unwrap();
    std::fs::write(dir.join("roots.idx"), &idx[..idx.len() - 1]).unwrap();
    let store = Store::open(&dir).unwrap();
    assert_eq!(store.roots.len(), 2010);
    assert_eq!(store.root_known(&id(7)), Some(Some(id(100_007))));
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// The sorted table of Git ids is searched from where a key's first bytes say it is. Keys that
  /// are not spread evenly (here half of them begin with a zero byte, all at one end of the
  /// table as far as the guess knows) are found all the same, both ways, and ids it does not hold
  /// are not.
  #[test]
  fn every_git_id_in_the_sorted_table_is_found_wherever_it_is() {
    let mut pairs: Vec<(Id, GitOid)> = (0u32..20_000)
      .map(|n| {
        let (mut id, oid) = (*blake3::hash(&n.to_le_bytes()).as_bytes(), *blake3::hash(&(n + (1 << 20)).to_le_bytes()).as_bytes());
        let mut oid: GitOid = oid[..20].try_into().unwrap();
        if n % 2 == 0 {
          (id[0], oid[0]) = (0, 0);
        }
        (id, oid)
      })
      .collect();
    let mut table = vec![0u8; 16];
    pairs.sort_unstable();
    pairs.iter().for_each(|(id, oid)| table.extend_from_slice(&[&id[..], &oid[..]].concat()));
    pairs.sort_unstable_by_key(|pair| pair.1);
    pairs.iter().for_each(|(id, oid)| table.extend_from_slice(&[&oid[..], &id[..]].concat()));
    let mut map = memmap2::MmapMut::map_anon(table.len()).unwrap();
    map.copy_from_slice(&table);
    let ids = GitIds { sorted: Some((map.make_read_only().unwrap(), pairs.len())), ..Default::default() };
    for (id, oid) in &pairs {
      assert_eq!(ids.git_of(id), Some(*oid));
      assert_eq!(ids.of_git(oid), Some(*id));
    }
    let (mut absent, mut gone) = ([0u8; 32], [0xffu8; 20]);
    for n in 0..256u32 {
      absent[..4].copy_from_slice(&n.to_be_bytes());
      gone[19] = n as u8;
      assert_eq!(ids.git_of(&absent), None);
      assert_eq!(ids.of_git(&gone), None);
    }
  }

  fn temp(name: &str) -> PathBuf {
    let dir = crate::test_dir(&format!("newvcs-store-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    dir
  }

  /// A commit synced the store three times, nine syncs where nothing had been written since the
  /// first three: each costs a couple of milliseconds. What nothing has written to since it was
  /// synced is not synced again; what another store appended is.
  #[test]
  fn a_file_nothing_wrote_to_since_its_sync_is_not_synced_again() {
    let dir = temp("synced-once");
    let mut store = Store::create(&dir).unwrap();
    let synced = |store: &Store| store.syncs.load(std::sync::atomic::Ordering::Relaxed);
    let one = store.put(Kind::Blob, b"one", None).unwrap();
    store.durable().unwrap();
    assert_eq!(synced(&store), 3, "the segment and both maps, the first time");
    store.durable().unwrap();
    store.set_ref("heads/main", one).unwrap();
    assert_eq!(synced(&store), 3, "nothing written since");
    store.put(Kind::Blob, b"two", None).unwrap();
    store.durable().unwrap();
    assert_eq!(synced(&store), 4, "the segment, which grew");
    // Another workspace on the same store appends: what it wrote is synced by whoever names it.
    let mut other = Store::open(&dir).unwrap();
    other.put(Kind::Blob, b"three", None).unwrap();
    other.flush().unwrap();
    store.durable().unwrap();
    assert_eq!(synced(&store), 5, "the segment another store grew");
    drop((store, other));
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// mizchi/newvcs#36: a delta saw only the last megabyte of what it was made against, so a
  /// file of more than a couple of megabytes with one byte changed was stored whole again.
  #[test]
  fn a_byte_changed_in_a_large_file_is_stored_as_a_small_delta() {
    let dir = temp("large-delta");
    // Six megabytes that do not compress.
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let first: Vec<u8> = (0..6 << 20)
      .map(|_| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 56) as u8
      })
      .collect();
    let mut versions = vec![first.clone()];
    // A byte changed near the start, a few bytes put in at the middle, and the end cut off.
    let mut second = first.clone();
    second[1000] ^= 0xff;
    versions.push(second.clone());
    let mut third = second.clone();
    third.splice(3 << 20..3 << 20, *b"put in");
    third.truncate(third.len() - 100);
    versions.push(third);
    let mut ids = Vec::new();
    {
      let mut store = Store::create(&dir).unwrap();
      let mut previous = None;
      for version in &versions {
        let before = store.stats.stored_bytes;
        let id = store.put(Kind::Blob, version, previous).unwrap();
        if previous.is_some() {
          let took = store.stats.stored_bytes - before;
          assert!(took < 64 << 10, "a version that differs by a few bytes took {took} bytes");
        }
        previous = Some(id);
        ids.push(id);
      }
    }
    let mut store = Store::open(&dir).unwrap();
    for (id, version) in ids.iter().zip(&versions) {
      assert!(*store.get(id).unwrap().unwrap() == *version, "a version did not come back as it was");
    }
  }

  /// A delta against a file that begins as a zstd dictionary does (its four magic bytes) comes
  /// back: such a base is not read as a dictionary's tables by one side and as plain bytes by
  /// the other.
  #[test]
  fn a_delta_against_bytes_that_begin_like_a_dictionary_comes_back() {
    let dir = temp("magic-base");
    let mut base = vec![0x37, 0xa4, 0x30, 0xec];
    base.extend((0..40_000u32).flat_map(|i| i.wrapping_mul(2654435761).to_le_bytes()));
    let mut next = base.clone();
    next[20_000] ^= 1;
    let mut store = Store::create(&dir).unwrap();
    let first = store.put(Kind::Blob, &base, None).unwrap();
    let second = store.put(Kind::Blob, &next, Some(first)).unwrap();
    drop(store);
    let mut store = Store::open(&dir).unwrap();
    assert!(*store.get(&second).unwrap().unwrap() == next);
    assert!(*store.get(&first).unwrap().unwrap() == base);
  }

  /// A large object that does not compress is found out from a sample, and stored as it is; one
  /// that does is compressed as before.
  #[test]
  fn a_large_object_that_does_not_compress_is_not_compressed_whole_to_find_out() {
    let mut state = 1u64;
    let noise: Vec<u8> = (0..17 << 20)
      .map(|_| {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (state >> 56) as u8
      })
      .collect();
    assert!(compressed(&noise).unwrap().is_none());
    let text: Vec<u8> = (0..500_000u32).flat_map(|i| format!("line {i} of a large file of text\n").into_bytes()).collect();
    assert!(text.len() >= 16 << 20);
    let packed = compressed(&text).unwrap().expect("text compresses");
    assert!(packed.len() * 3 < text.len());
    assert!(zstd::bulk::decompress(&packed, text.len()).unwrap() == text);
    // And through the store, both come back.
    let dir = temp("large-first");
    let mut store = Store::create(&dir).unwrap();
    let (a, b) = (store.put(Kind::Blob, &noise, None).unwrap(), store.put(Kind::Blob, &text, None).unwrap());
    drop(store);
    let mut store = Store::open(&dir).unwrap();
    assert!(*store.get(&a).unwrap().unwrap() == noise && *store.get(&b).unwrap().unwrap() == text);
    // A store opened with those in it has read what they say of themselves, not what they hold.
    assert_eq!(store.stats.objects, 2);
  }

  /// A dictionary zstd trained (`zstd::dict::from_samples` of the lines below, 1,024 bytes): what
  /// a file is that someone keeps a dictionary in.
  fn a_dictionary() -> Vec<u8> {
    let hex = concat!(
      "37a430ec3b371c341410e80ad30100000000c08a294929534a03144648430400000008048d71070000040000008006840600",
      "0000000000001c06024300c0602f130000000000000604000000000074cbd11b000000000000000000000000000000010000",
      "000400000008000000226e616d65223a202273616d706c6520383338222c202274616773223a205b2261222c202262225d7d",
      "0a7b226964223a20332c20226e616d65223a202273616d706c6520373537222c202274616773223a205b2261222c20226222",
      "5d7d0a7b226964223a20342c20226e616d65223a202273616d706c6520363736222c202274616773223a205b2261222c2022",
      "62225d7d0a7b226964223a20352c20226e616d65223a202273616d706c6520353935222c202274616773223a205b2261222c",
      "202262225d7d0a7b226964223a20362c20226e616d65223a202273616d706c6520353134222c202274616773223a205b2261",
      "222c202262225d7d0a7b226964223a20372c20226e616d65223a202273616d706c6520343333222c202274616773223a205b",
      "2261222c202262225d7d0a7b226964223a20382c20226e616d65223a202273616d706c6520333532222c202274616773223a",
      "205b2261222c202262225d7d0a7b226964223a20392c20226e616d65223a202273616d706c6520323731222c202274616773",
      "223a205b2261222c202262225d7d0a7b226964223a2031302c20226e616d65223a202273616d706c6520313930222c202274",
      "616773223a205b2261222c202262225d7d0a7b226964223a2031312c20226e616d65223a202273616d706c6520313039222c",
      "202274616773223a205b2261222c202262225d7d0a7b226964223a2031322c20226e616d65223a202273616d706c65203238",
      "222c202274616773223a205b2261222c202262225d7d0a7b226964223a2031332c20226e616d65223a202273616d706c6520",
      "393437222c202274616773223a205b2261222c202262225d7d0a7b226964223a2031342c20226e616d65223a202273616d70",
      "6c6520383636222c202274616773223a205b2261222c202262225d7d0a7b226964223a2031352c20226e616d65223a202273",
      "616d706c6520373835222c202274616773223a205b2261222c202262225d7d0a7b226964223a2031362c20226e616d65223a",
      "202273616d706c6520373034222c202274616773223a205b2261222c202262225d7d0a7b226964223a2031372c20226e616d",
      "65223a202273616d706c6520363233222c202274616773223a205b2261222c202262225d7d0a7b226964223a2031382c2022",
      "6e616d65223a202273616d706c6520353432222c202274616773223a205b2261222c202262225d7d0a7b226964223a203139",
      "2c20226e616d65223a202273616d706c6520343631222c20",
    );
    crate::unhex(hex).unwrap()
  }

  /// A delta written before mizchi/newvcs#36 against a file that is a zstd dictionary was made
  /// with it read as one, and is still read; one written since is made against its plain bytes.
  #[test]
  fn a_delta_made_against_a_real_dictionary_the_old_way_is_still_read() {
    let base = a_dictionary();
    assert!(base.starts_with(&[0x37, 0xa4, 0x30, 0xec]));
    let new: Vec<u8> = (0..300u32)
      .flat_map(|i| format!("{{\"id\": {i}, \"name\": \"sample {}\", \"tags\": [\"a\", \"b\"]}}\n", i * 7919 % 1000).into_bytes())
      .collect();
    let is = |bytes: &[u8]| bytes == new.as_slice();
    let old_way = zstd::bulk::Compressor::with_dictionary(LEVEL, &base).unwrap().compress(&new).unwrap();
    assert!(apply_delta(&base, &old_way, new.len(), &is).unwrap() == new);
    let new_way = compress_against(&base, &new).unwrap();
    assert!(apply_delta(&base, &new_way, new.len(), &is).unwrap() == new);
    // The two are not the same bytes: each is read the way it was written.
    assert!(old_way != new_way);
    // Against anything else, a delta of before is read as it was, with nothing tried twice: a
    // small one, which is still made the same way, and a large one, which no longer is.
    for lines in [50u32, 40_000] {
      let base: Vec<u8> = (0..lines).flat_map(|i| format!("line {i} of a file, {}\n", i * 7919 % 1000).into_bytes()).collect();
      let mut new = base.clone();
      new.splice(100..100, *b"put in\n");
      new.extend_from_slice(b"and a last line\n");
      let never = |_: &[u8]| -> bool { panic!("only asked where the base begins as a dictionary does") };
      let old_way = zstd::bulk::Compressor::with_dictionary(LEVEL, &base).unwrap().compress(&new).unwrap();
      assert!(apply_delta(&base, &old_way, new.len(), &never).unwrap() == new);
      let new_way = compress_against(&base, &new).unwrap();
      assert!(apply_delta(&base, &new_way, new.len(), &never).unwrap() == new);
      assert_eq!(old_way == new_way, base.len() < FAR_FROM, "{lines} lines");
    }
  }

  #[test]
  fn objects_come_back_after_reopening_and_through_delta_chains() {
    let dir = temp("chain");
    let mut versions: Vec<Vec<u8>> = Vec::new();
    let mut text: Vec<u8> = (0..400).flat_map(|i| format!("line {i} of a file that changes a little each time\n").into_bytes()).collect();
    for i in 0..(MAX_CHAIN as usize * 2 + 5) {
      text.extend_from_slice(format!("added in version {i}\n").as_bytes());
      versions.push(text.clone());
    }
    let mut ids = Vec::new();
    {
      let mut store = Store::create(&dir).unwrap();
      let mut previous = None;
      for v in &versions {
        let id = store.put(Kind::Blob, v, previous).unwrap();
        previous = Some(id);
        ids.push(id);
      }
      // Deltas are small, and the chain is cut: some versions are full copies again.
      assert!(store.stats.stored_bytes * 10 < store.stats.raw_bytes, "{} of {}", store.stats.stored_bytes, store.stats.raw_bytes);
      assert!(store.stats.deltas < versions.len() - 2 && store.stats.deltas > versions.len() / 2);
      assert!(store.index.values().all(|s| s.depth <= MAX_CHAIN));
    }
    let mut store = Store::create(&dir).unwrap();
    for (id, v) in ids.iter().zip(&versions) {
      assert_eq!(store.get(id).unwrap().unwrap().as_slice(), v.as_slice());
    }
    // The same through the sorted index, with newer objects after it and deltas across the two.
    let before = store.stats;
    store.checkpoint().unwrap();
    assert!(store.index.is_empty());
    let late = store.put(Kind::Blob, &[versions.last().unwrap().as_slice(), b"one more line\n"].concat(), ids.last().copied()).unwrap();
    drop(store);
    let mut store = Store::create(&dir).unwrap();
    assert_eq!(store.index.len(), 1, "only the object written after the checkpoint is scanned for");
    assert_eq!((store.stats.objects, store.stats.raw_bytes > before.raw_bytes), (before.objects + 1, true));
    for (id, v) in ids.iter().zip(&versions) {
      assert_eq!(store.get(id).unwrap().unwrap().as_slice(), v.as_slice());
    }
    assert!(store.get(&late).unwrap().unwrap().ends_with(b"one more line\n"));
    assert!(store.slot(&late).unwrap().depth <= MAX_CHAIN);
    // An index that claims more segment than there is, is not believed.
    drop(store);
    let segment = dir.join("objects.seg");
    let cut = std::fs::metadata(&segment).unwrap().len() / 2;
    std::fs::File::options().write(true).open(&segment).unwrap().set_len(cut).unwrap();
    let mut store = Store::create(&dir).unwrap();
    assert!(store.sorted.is_none() && store.stats.objects < before.objects);
    assert_eq!(store.get(&ids[0]).unwrap().unwrap().as_slice(), versions[0].as_slice());
    assert!(store.get(&[7; 32]).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A base that is damaged where the delta made against it does not look is still not handed
  /// out, before the delta is read through it or after.
  #[test]
  fn a_damaged_base_is_not_handed_out_after_a_delta_was_read_through_it() {
    let dir = temp("base");
    // Bytes that do not compress, so that the base is stored as it is and a byte of it can be
    // changed on disk where the delta does not look.
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut noise = |n: usize| -> Vec<u8> {
      (0..n)
        .map(|_| {
          seed ^= seed << 13;
          seed ^= seed >> 7;
          seed ^= seed << 17;
          seed as u8
        })
        .collect()
    };
    let base = noise(8192);
    let new = [&base[..4096], noise(64).as_slice()].concat();
    let (base_id, new_id, at) = {
      let mut store = Store::create(&dir).unwrap();
      let base_id = store.put(Kind::Blob, &base, None).unwrap();
      let new_id = store.put(Kind::Blob, &new, Some(base_id)).unwrap();
      let (slot, delta) = (store.slot(&base_id).unwrap(), store.slot(&new_id).unwrap());
      assert!(slot.flags & F_RAW != 0 && delta.flags & F_DELTA != 0, "the test needs a plain base and a delta against it");
      (base_id, new_id, slot.offset + slot.stored as u64 - 1)
    };
    let segment = std::fs::File::options().read(true).write(true).open(dir.join("objects.seg")).unwrap();
    let mut byte = [0u8; 1];
    segment.read_exact_at(&mut byte, at).unwrap();
    segment.write_all_at(&[byte[0] ^ 0xff], at).unwrap();
    drop(segment);
    for delta_first in [true, false] {
      let mut store = Store::create(&dir).unwrap();
      if delta_first {
        // The object is whole whatever became of the end of its base, or it is not handed out.
        if let Ok(Some(bytes)) = store.get(&new_id) {
          assert_eq!(bytes.as_slice(), new.as_slice());
        }
      }
      for _ in 0..2 {
        let read = store.get(&base_id);
        assert!(read.as_ref().is_err_and(|e| e.contains("damaged")), "{:?}", read.map(|b| b.map(|b| b.len())));
      }
      let (_, wrong) = store.check().unwrap();
      assert!(wrong.iter().any(|line| line.starts_with(&crate::hex(&base_id))), "{wrong:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// An object of no bytes ends where its record does: read once that record is on disk, with
  /// nothing after it and with something, it is found there and not looked for in what is not
  /// written yet.
  #[test]
  fn an_object_of_no_bytes_is_read_from_where_its_record_is() {
    let dir = temp("empty");
    let mut store = Store::create(&dir).unwrap();
    let empty = store.put(Kind::Blob, b"", None).unwrap();
    store.flush().unwrap();
    store.forget();
    assert_eq!(store.get(&empty).unwrap().unwrap().len(), 0);
    let after = store.put(Kind::Blob, b"not empty", None).unwrap();
    store.forget();
    assert_eq!(store.get(&empty).unwrap().unwrap().len(), 0);
    assert_eq!(store.get(&after).unwrap().unwrap().as_slice(), b"not empty");
    drop(store);
    let mut store = Store::create(&dir).unwrap();
    assert_eq!(store.get(&empty).unwrap().unwrap().len(), 0);
    assert_eq!(store.kind_of(&empty).unwrap(), Some(Kind::Blob));
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn the_same_bytes_as_another_kind_are_another_object() {
    assert_ne!(object_id(Kind::Blob, b"x"), object_id(Kind::Tree, b"x"));
  }

  #[test]
  fn a_ref_moves_only_from_the_value_the_writer_saw() {
    let dir = temp("refs");
    let store = Store::create(&dir).unwrap();
    assert!(store.compare_and_set_ref("main", None, [1; 32]).unwrap());
    assert!(!store.compare_and_set_ref("main", None, [2; 32]).unwrap());
    assert!(!store.compare_and_set_ref("main", Some([9; 32]), [2; 32]).unwrap());
    assert!(store.compare_and_set_ref("main", Some([1; 32]), [2; 32]).unwrap());
    assert_eq!(store.read_ref("main"), Some([2; 32]));
    let _ = std::fs::remove_dir_all(&dir);
  }

  thread_local! {
    /// Run by `compare_and_set_ref` of this thread once it has looked at the ref and before it
    /// writes it: where another writer on the store can come in.
    pub(super) static BETWEEN_LOOK_AND_WRITE: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
  }

  /// A review of the thirty-first round's pull request: a ref was looked at and then written over
  /// whole, so that a ref another workspace on the store made in between was written over, and
  /// both writers were told they had made it. Here the other writer is one that takes no lock
  /// (an nv from before this one): the ref it made stays.
  #[test]
  fn a_ref_made_after_the_look_is_not_written_over() {
    let dir = temp("refs-made-between");
    let store = Store::create(&dir).unwrap();
    let theirs = dir.join("refs").join("tags").join("v1");
    BETWEEN_LOOK_AND_WRITE.set(Some(Box::new(move || {
      std::fs::create_dir_all(theirs.parent().unwrap()).unwrap();
      std::fs::write(&theirs, crate::hex(&[2; 32])).unwrap();
    })));
    let made = store.compare_and_set_ref("tags/v1", None, [1; 32]);
    BETWEEN_LOOK_AND_WRITE.set(None);
    assert!(!made.unwrap(), "a ref that is there is not made");
    assert_eq!(store.read_ref("tags/v1"), Some([2; 32]));
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A review of the thirty-first round's pull request: a ref that could not be removed was
  /// `false`, as one already gone is, and a pull that took back the tags it fetched said it had
  /// while one stayed. Here what stands at the ref's name is a directory, which no removal of a
  /// file takes, whoever runs the test: before the look, and between the look and the removal.
  #[test]
  fn a_ref_that_cannot_be_removed_is_an_error() {
    let dir = temp("refs-not-removed");
    let store = Store::create(&dir).unwrap();
    std::fs::create_dir_all(dir.join("refs").join("tags").join("d")).unwrap();
    std::fs::write(dir.join("refs").join("tags").join("d").join("x"), crate::hex(&[1; 32])).unwrap();
    assert!(store.delete_ref("tags/d").is_err(), "a directory at the name is not a ref gone");
    assert_eq!(store.delete_ref("tags/none"), Ok(false));
    assert!(store.compare_and_set_ref("tags/v1", None, [1; 32]).unwrap());
    let theirs = dir.join("refs").join("tags").join("v1");
    BETWEEN_LOOK_AND_WRITE.set(Some(Box::new(move || {
      std::fs::remove_file(&theirs).unwrap();
      std::fs::create_dir(&theirs).unwrap();
      std::fs::write(theirs.join("x"), crate::hex(&[1; 32])).unwrap();
    })));
    let removed = store.compare_and_delete_ref("tags/v1", [1; 32]);
    BETWEEN_LOOK_AND_WRITE.set(None);
    assert!(removed.is_err(), "{removed:?}");
    assert!(store.compare_and_set_ref("tags/v2", None, [1; 32]).unwrap());
    assert_eq!(store.compare_and_delete_ref("tags/v2", [2; 32]), Ok(false), "another's ref stays");
    assert_eq!(store.compare_and_delete_ref("tags/v2", [1; 32]), Ok(true));
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// The same with two nv writers moving one ref from the value both saw: one moves it, and the
  /// other is told it did not. The second starts once the first has looked, and is given until it
  /// is done; one that waits for the first is not done before the first writes.
  #[test]
  fn two_writers_do_not_both_move_a_ref_from_what_they_saw() {
    let dir = temp("refs-moved-between");
    let store = Store::create(&dir).unwrap();
    assert!(store.compare_and_set_ref("heads/main", None, [1; 32]).unwrap());
    let other: std::sync::Arc<std::sync::Mutex<Option<std::thread::JoinHandle<bool>>>> = Default::default();
    let (slot, at) = (other.clone(), dir.clone());
    BETWEEN_LOOK_AND_WRITE.set(Some(Box::new(move || {
      let (done, finished) = std::sync::mpsc::channel();
      let at = at.clone();
      *slot.lock().unwrap() = Some(std::thread::spawn(move || {
        let moved = Store::open(&at).unwrap().compare_and_set_ref("heads/main", Some([1; 32]), [3; 32]).unwrap();
        let _ = done.send(());
        moved
      }));
      let _ = finished.recv_timeout(std::time::Duration::from_millis(300));
    })));
    let first = store.compare_and_set_ref("heads/main", Some([1; 32]), [2; 32]);
    BETWEEN_LOOK_AND_WRITE.set(None);
    let second = other.lock().unwrap().take().expect("the other writer ran").join().unwrap();
    assert_eq!((first.unwrap(), second), (true, false), "only one writer moves the ref");
    assert_eq!(store.read_ref("heads/main"), Some([2; 32]));
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn two_writers_on_one_store_do_not_write_over_each_other() {
    let dir = crate::test_dir("newvcs-store-two");
    let _ = std::fs::remove_dir_all(&dir);
    let (mut a, mut b) = (Store::create(&dir).unwrap(), Store::create(&dir).unwrap());
    let text = |who: &str, n: usize| format!("{who} wrote object {n}\n").repeat(40 + n).into_bytes();
    let mut ids = Vec::new();
    // Each buffers, then they flush in turn, several times over: neither knows of the other's records.
    for round in 0..5 {
      for n in 0..20 {
        ids.push((a.put(Kind::Blob, &text("a", round * 20 + n), None).unwrap(), text("a", round * 20 + n)));
        ids.push((b.put(Kind::Blob, &text("b", round * 20 + n), None).unwrap(), text("b", round * 20 + n)));
      }
      let root = a.put(Kind::Tree, &text("tree", round), None).unwrap();
      a.set_root([round as u8; 32], Some(root)).unwrap();
      a.flush().unwrap();
      b.flush().unwrap();
      // What the other wrote is found, without opening the store again.
      for (id, bytes) in &ids {
        assert_eq!(a.get(id).unwrap().as_deref(), Some(bytes));
        assert_eq!(b.get(id).unwrap().as_deref(), Some(bytes));
      }
    }
    drop((a, b));
    let mut fresh = Store::open(&dir).unwrap();
    for (id, bytes) in &ids {
      assert_eq!(fresh.get(id).unwrap().as_deref(), Some(bytes));
    }
    // A root is written down only once the tree it names is.
    for (commit, root) in fresh.all_roots() {
      assert!(root.is_none_or(|root| fresh.contains(&root)), "the root of {commit:?} names a tree the store lacks");
    }
    assert_eq!(fresh.check().unwrap().1, Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn whole_records_behind_a_damaged_length_are_not_cut_away_as_a_torn_end() {
    let dir = crate::test_dir("newvcs-store-damaged-length");
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = Store::create(&dir).unwrap();
    let compressible = b"a line that compresses well\n".repeat(200);
    let raw: Vec<u8> = (0..100u32).flat_map(|i| *blake3::hash(&i.to_le_bytes()).as_bytes()).collect();
    let first = store.put(Kind::Blob, &compressible, None).unwrap();
    let raw_id = store.put(Kind::Blob, &raw, None).unwrap();
    let last = store.put(Kind::Commit, b"the commit a mark names\n", None).unwrap();
    store.flush().unwrap();
    let raw_flags = store.slot(&raw_id).unwrap().flags;
    let offsets: Vec<u64> = [first, raw_id]
      .iter()
      .map(|id| {
        let slot = store.slot(id).unwrap();
        slot.offset - (HEADER + if slot.flags & F_DELTA != 0 { BASE } else { 0 }) as u64
      })
      .collect();
    drop(store);
    assert!(raw_flags & F_RAW != 0, "the test needs a record stored as it is");
    let segment = dir.join("objects.seg");
    let before = std::fs::read(&segment).unwrap();
    // A bit of a record's stored length flipped, of one compressed and of one stored as it is: the
    // record now reaches beyond the end, and reading stops there as at a record cut short.
    for at in offsets {
      let mut bytes = before.clone();
      bytes[at as usize + 38 + 2] ^= 0x40;
      std::fs::write(&segment, &bytes).unwrap();
      let mut store = Store::open(&dir).unwrap();
      assert!(store.unread > 0);
      store.put(Kind::Blob, b"what a command records next", None).unwrap();
      let refused = store.flush();
      assert!(refused.as_ref().is_err_and(|e| e.contains("damaged")), "{refused:?}");
      drop(store);
      assert_eq!(std::fs::read(&segment).unwrap(), bytes, "the records after the damage were cut away");
    }
    // A record that is cut short is still cut by the next append.
    std::fs::write(&segment, &before[..before.len() - 5]).unwrap();
    let mut store = Store::open(&dir).unwrap();
    let id = store.put(Kind::Blob, b"what a command records next", None).unwrap();
    store.flush().unwrap();
    drop(store);
    let mut store = Store::open(&dir).unwrap();
    assert!(store.get(&id).unwrap().is_some() && store.get(&first).unwrap().is_some() && !store.contains(&last));
    assert_eq!(store.check().unwrap().1, Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
  }
}
