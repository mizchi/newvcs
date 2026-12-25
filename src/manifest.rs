//! A directory tree as one object per directory.
//!
//! Each directory is a sorted list of `(name, mode, id)`, where the id of a
//! subdirectory is that subdirectory's own object. A change to one file
//! rewrites the directories on its path and nothing else, and a subtree can
//! be read, checked out or verified without the rest of the tree: knowing a
//! directory's id is knowing everything under it.
//!
//! Modes are Git's, kept as Git has them, so that a Git tree can be written
//! back byte for byte.

use crate::store::{Kind, Store};
use crate::{Id, Result};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const MODE_DIR: u32 = 0o40000;
pub const MODE_LINK: u32 = 0o120000;
/// The bit of a file's mode on disk that makes it executable to Git: the owner's alone. A file
/// only others may run is not executable to Git (fifty-third round: one of mode 0655 was recorded
/// as 100755, and the commit's Git id was not the one Git gives the same files).
pub const OWNER_RUNS: u32 = 0o100;
/// Whether a file found on disk with `disk` as its mode is one recorded as `recorded`: the same,
/// or 100664, a mode Git once wrote and reads as 100644, for a file not executable (sixty-first
/// round: such a file was taken for changed by every clone).
pub fn same_mode(disk: u32, recorded: u32) -> bool {
  disk == recorded || (disk == 0o100644 && recorded == 0o100664)
}
/// A commit of another repository: a submodule. Its id is Git's, zero-padded.
pub const MODE_GITLINK: u32 = 0o160000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Entry {
  pub mode: u32,
  pub id: Id,
}

impl Entry {
  pub fn is_dir(&self) -> bool {
    self.mode == MODE_DIR
  }
}

/// Whether a path may be in a tree at all. A commit is bytes that may have
/// come from anyone, and whoever takes it in writes its paths: so a path
/// stays inside the workspace by its form alone (no empty part, no `.` or
/// `..`, not from the root), is nobody's own directory (`.git`, `.nv`, in
/// any case of letters), has no NUL in it, and has no part longer than a
/// file system will take. These are Git's rules for a tree, and one more.
/// Whether a link's content is somewhere a file system can make a link lead (`linkOk` on the
/// server): not nothing, no NUL, and no longer than a path may be.
pub fn link_ok(target: &[u8]) -> bool {
  !target.is_empty() && target.len() <= MAX_PATH && !target.contains(&0)
}

pub fn path_ok(path: &[u8]) -> bool {
  !path.is_empty() && path.len() <= MAX_PATH && path.split(|&b| b == b'/').all(name_ok)
}

/// The longest path a tree may have, below its top: what macOS takes in one path. Longer, a
/// file could be committed on one system and never written on another, and every sync of the
/// ref would stop at it.
pub const MAX_PATH: usize = 1024;

/// What HFS+ leaves out of a name when it compares two: joiners, marks of direction, the byte
/// order mark.
fn hfs_ignorable(c: char) -> bool {
  matches!(c as u32, 0x200c..=0x200f | 0x202a..=0x202e | 0x206a..=0x206f | 0xfeff)
}

/// A name as a file system that does not tell case or composed characters apart sees it: composed,
/// and folded as Unicode folds case in full (`ß` is `ss`, `ſ` is `s`, `ﬁ` is `fi`, `ς` is `σ`), as
/// APFS does. Lower, upper, then lower again: what `to_lowercase` alone leaves apart, the round
/// through capitals brings together. Where it takes more for one than a file system does, more is
/// refused, never less.
pub fn fold_name(name: &[u8]) -> Vec<u8> {
  use unicode_normalization::UnicodeNormalization;
  // To NTFS a name ends at a `:` (what follows names a stream of the file) and without the dots
  // and spaces at its end: `a`, `a.`, `a ` and `a::$DATA` are one file.
  let stem = name.split(|&b| b == b':').next().unwrap_or(name);
  let trimmed = stem.iter().rposition(|&b| b != b'.' && b != b' ').map_or(&stem[..0], |last| &stem[..=last]);
  let name = if trimmed.is_empty() { name } else { trimmed };
  match std::str::from_utf8(name) {
    Ok(text) if !name.is_ascii() => {
      // Without the characters HFS+ leaves out of a name, as the check of `.git` leaves them out
      // (round 15: a link `x` and a zero-width joiner was taken beside `x/f`).
      let text: String = text.chars().filter(|c| !hfs_ignorable(*c)).collect();
      let once: String = text.nfc().collect::<String>().to_lowercase().to_uppercase().to_lowercase();
      once.nfc().collect::<String>().into_bytes()
    }
    _ => name.to_ascii_lowercase(),
  }
}

/// Two entries of one directory that a file system which does not tell case or composed
/// characters apart takes for one name.
pub fn dir_twins(store: &mut Store, root: Option<Id>, dir: &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
  let id = match (root, dir.is_empty()) {
    (Some(root), true) => root,
    (Some(root), false) => match lookup(store, root, dir)? {
      Some(entry) if entry.is_dir() => entry.id,
      _ => return Ok(None),
    },
    (None, _) => return Ok(None),
  };
  let mut seen: std::collections::HashMap<Vec<u8>, Vec<u8>> = Default::default();
  for name in load(store, &id)?.into_keys() {
    let folded = fold_name(&name);
    let path = if dir.is_empty() { name.clone() } else { [dir, b"/", name.as_slice()].concat() };
    if let Some(other) = seen.insert(folded, path.clone()) {
      return Ok(Some((other, path)));
    }
  }
  Ok(None)
}

/// Names a file system that does not tell case or composed characters apart takes for one: the
/// first such pair in each directory below `root`, as two paths. Walked without recursion, and
/// refused as too deep past `MAX_PATH`.
pub fn folded_twins(store: &mut Store, root: Id, at: &[u8]) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
  folded_twins_within(store, root, at, MAX_PATH)
}

/// As `folded_twins`, with the longest path that may be below `at` given: what is left of what
/// a file system takes once the workspace's own place is counted.
pub fn folded_twins_within(store: &mut Store, root: Id, at: &[u8], longest: usize) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
  let fold = fold_name;
  let mut todo = vec![(at.to_vec(), root)];
  while let Some((dir, id)) = todo.pop() {
    let mut seen: std::collections::HashMap<Vec<u8>, Vec<u8>> = Default::default();
    for (name, entry) in load(store, &id)? {
      let path = if dir.is_empty() { name.clone() } else { [dir.as_slice(), b"/", name.as_slice()].concat() };
      if path.len() > longest {
        return Err(format!("a tree has a path longer than {longest} bytes, below `{}`", String::from_utf8_lossy(&dir)));
      }
      if let Some(other) = seen.insert(fold(&name), path.clone()) {
        return Ok(Some((other, path)));
      }
      if entry.is_dir() {
        todo.push((path, entry.id));
      }
    }
  }
  Ok(None)
}

/// The first path below `at` in the tree `root` whose name is not UTF-8: Git takes it, and the
/// server refuses a commit that has it (`pathOk` in `server/src/commit.ts`).
pub fn not_utf8_within(store: &mut Store, root: Id, at: &[u8]) -> Result<Option<Vec<u8>>> {
  let mut todo = vec![(at.to_vec(), root)];
  while let Some((dir, id)) = todo.pop() {
    for (name, entry) in load(store, &id)? {
      let path = if dir.is_empty() { name.clone() } else { [dir.as_slice(), b"/", name.as_slice()].concat() };
      if std::str::from_utf8(&name).is_err() {
        return Ok(Some(path));
      }
      if entry.is_dir() {
        todo.push((path, entry.id));
      }
    }
  }
  Ok(None)
}

/// Whether one name, an entry of a directory, may be in a tree: not empty, not `.` or `..`,
/// no `/` and no NUL in it, and not a name a file system takes for `.git` or `.nv`. Those are
/// what a checkout would write into Git's directory or nv's own through, from a tree that came
/// from somebody else.
pub fn name_ok(name: &[u8]) -> bool {
  !name.is_empty()
    && name.len() <= 255
    && name != b"."
    && name != b".."
    && !name.contains(&b'/')
    && !name.contains(&0)
    && !reserved(name)
    && windows_ok(name)
}

/// What Windows makes of a name: a backslash is a separator there, and a name ends at a `:`
/// (what follows names a stream of the file), so `.git::$INDEX_ALLOCATION` is the directory
/// `.git` and `..\\x` is outside. Each part, up to its `:`, may be neither `.git` nor `.nv`, nor a
/// parent or the directory itself; with a backslash, no part is empty.
fn windows_ok(name: &[u8]) -> bool {
  let parted = name.contains(&b'\\');
  name.split(|&b| b == b'\\').all(|part| {
    let stem = part.split(|&b| b == b':').next().unwrap_or(part);
    let spaced = stem.iter().rposition(|&b| b != b' ').map_or(&stem[..0], |last| &stem[..=last]);
    !(parted && part.is_empty()) && spaced != b"." && spaced != b".." && !reserved(stem)
  })
}

/// A name that is `.git` or `.nv` to some file system: in any case; with characters HFS+ ignores
/// in it; with the dots and spaces NTFS drops from the end; as NTFS's short name; or in letters
/// that are those letters once Unicode compatibility folding is done.
fn reserved(name: &[u8]) -> bool {
  // Nearly every name is ASCII, and folding leaves ASCII as it is but for its case: such a name
  // is asked without being rewritten. (A checkout asks this of every name of every directory it
  // reads; folded one by one they were a third of a switch of 30,000 files.)
  if name.is_ascii() {
    let end = name.iter().rposition(|&b| b != b'.' && b != b' ').map_or(0, |last| last + 1);
    let trimmed = &name[..end];
    let short = |stem: &[u8]| {
      trimmed.len() > stem.len() + 1
        && trimmed[..stem.len()].eq_ignore_ascii_case(stem)
        && trimmed[stem.len()] == b'~'
        && trimmed[stem.len() + 1..].iter().all(u8::is_ascii_digit)
    };
    return name == b"."
      || name == b".."
      || trimmed.eq_ignore_ascii_case(b".git")
      || trimmed.eq_ignore_ascii_case(b".nv")
      || short(b"git")
      || short(b"nv");
  }
  reserved_folded(name)
}

/// `reserved`, for any name: folded as Unicode folds it, and then compared.
fn reserved_folded(name: &[u8]) -> bool {
  use unicode_normalization::UnicodeNormalization;
  let text = String::from_utf8_lossy(name);
  // Folded as `fold_name` folds two names against each other, through capitals: `ı` is `i`
  // (round 15: `.gıt/hooks/x` was taken where `git` and `gıt` were one name).
  let folded: String =
    text.chars().filter(|c| !hfs_ignorable(*c)).collect::<String>().nfkc().collect::<String>().to_lowercase().to_uppercase().to_lowercase();
  // Nor the directory or its parent once folded, as `.git` is not (twenty-fifth round: `‥`).
  if folded == "." || folded == ".." {
    return true;
  }
  let trimmed = folded.trim_end_matches(['.', ' ']);
  let short = |stem: &str| {
    trimmed
      .strip_prefix(stem)
      .and_then(|rest| rest.strip_prefix('~'))
      .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
  };
  trimmed == ".git" || trimmed == ".nv" || short("git") || short("nv")
}

/// Whether an entry is a link at `.gitmodules`, under any name a file system takes for it (in any
/// case, with the characters HFS+ ignores, with what NTFS drops from the end, as one of NTFS's
/// short names). Git reads that file to learn what to fetch and from where, and reads a link
/// from wherever it leads: so Git adds no such link, checks none out, and a server that checks
/// what it is pushed takes none. Neither does nv, where a commit or a tree is decoded
/// (`modulesLink` on the server).
pub fn modules_link(name: &[u8], mode: u32) -> bool {
  mode == MODE_LINK && crate::fsck::dotfile(name) == Some(crate::fsck::Dotfile::Modules)
}

/// A name as a file system may take it: past a `\\`, before a `:`, without what HFS+ ignores,
/// folded as Unicode folds case, and without the dots and spaces NTFS drops from the end.
pub(crate) fn dot_folded(name: &[u8]) -> String {
  let part = name.rsplit(|&b| b == b'\\').next().unwrap_or(name);
  let stem = part.split(|&b| b == b':').next().unwrap_or(part);
  // As in `reserved`: folding leaves ASCII as it is but for its case.
  match std::str::from_utf8(stem) {
    Ok(text) if text.is_ascii() => text.trim_end_matches(['.', ' ']).to_ascii_lowercase(),
    _ => dot_folded_in_full(stem),
  }
}

/// `dot_folded`, for any stem: folded as Unicode folds it.
fn dot_folded_in_full(stem: &[u8]) -> String {
  use unicode_normalization::UnicodeNormalization;
  let folded: String = String::from_utf8_lossy(stem)
    .chars()
    .filter(|c| !hfs_ignorable(*c))
    .collect::<String>()
    .nfkc()
    .collect::<String>()
    .to_lowercase()
    .to_uppercase()
    .to_lowercase();
  folded.trim_end_matches(['.', ' ']).to_string()
}

/// Whether a name `dot_folded` is `.<long>`, or one of NTFS's short names of it: the first six
/// of `long` and `~1` to `~4`, and where those are taken, what is left of `short` (Git's
/// `is_ntfs_dot_generic`), a `~` and digits, eight characters in all.
pub(crate) fn is_dot(trimmed: &[u8], long: &[u8], short: &[u8]) -> bool {
  let fallback = || {
    let Some(tilde) = trimmed.iter().position(|&b| b == b'~') else { return false };
    trimmed.len() == 8
      && short.starts_with(&trimmed[..tilde])
      && trimmed[tilde + 1] != b'0'
      && trimmed[tilde + 1..].iter().all(u8::is_ascii_digit)
  };
  let numbered = trimmed.len() == 8 && trimmed[..6] == long[..6] && trimmed[6] == b'~' && (b'1'..=b'4').contains(&trimmed[7]);
  trimmed.strip_prefix(b".") == Some(long) || numbered || fallback()
}

/// Why a path could not be in a commit that is read again, if it could not: what `Commit::decode`
/// refuses of one path. Asked of the paths a snapshot found changed before any of them is
/// recorded, so that a file's name on disk never becomes an object nothing can read.
pub fn unrecordable(path: &[u8], mode: Option<u32>) -> Option<String> {
  if !path_ok(path) {
    return Some(format!(
      "`{}` is not a path a tree may have: a name in it is one a file system takes for `.git` or `.nv`, or for a directory above, or it is longer than {MAX_PATH} bytes",
      String::from_utf8_lossy(&crate::gitcli::quoted(path, false))
    ));
  }
  let name = path.rsplit(|&b| b == b'/').next().unwrap_or(path);
  let mode = mode?;
  crate::fsck::entry_said(path, name, mode).or_else(|| crate::fsck::path_said(path))
}

/// What is said of an entry `modules_link` refuses.
pub fn modules_link_said(path: &[u8]) -> String {
  format!(
    "`{}` is a link where Git looks for `.gitmodules`: Git reads that file from wherever a link leads, and adds or checks out no such link",
    String::from_utf8_lossy(path)
  )
}

/// The modes an entry may have: a file (with whatever permissions Git has ever
/// written: 644, 755, and in its first weeks 664), a link, a directory, another
/// repository's commit. What kind of thing it is must be one of those.
/// Another repository's commit is named by Git's id and twelve zero bytes: other bytes there would
/// be a second nv id for one Git commit (seventeenth round). Held to where a commit or a tree comes in.
pub fn gitlink_ok(mode: u32, id: &Id) -> bool {
  mode != MODE_GITLINK || id[20..].iter().all(|&b| b == 0)
}

pub fn mode_ok(mode: u32) -> bool {
  match mode & 0o170000 {
    0o100000 => mode & !0o170777 == 0,
    _ => matches!(mode, MODE_LINK | MODE_DIR | MODE_GITLINK),
  }
}

pub type Dir = BTreeMap<Vec<u8>, Entry>;

pub fn encode(dir: &Dir) -> Vec<u8> {
  let mut out = Vec::new();
  for (name, entry) in dir {
    out.extend_from_slice(&entry.mode.to_le_bytes());
    out.extend_from_slice(&(name.len() as u32).to_le_bytes());
    out.extend_from_slice(name);
    out.extend_from_slice(&entry.id);
  }
  out
}

/// A tree, from its bytes. It is checked as a commit is: a tree may have come from a server, and
/// whatever its names say is where its files are written.
pub fn decode(mut bytes: &[u8]) -> Result<Dir> {
  let mut entries: Vec<(Vec<u8>, Entry)> = Vec::with_capacity(bytes.len() / 56);
  let mut last: Option<&[u8]> = None;
  while !bytes.is_empty() {
    let bad = || "a tree object is cut short".to_string();
    let mode = u32::from_le_bytes(bytes.get(..4).ok_or_else(bad)?.try_into().unwrap());
    let len = u32::from_le_bytes(bytes.get(4..8).ok_or_else(bad)?.try_into().unwrap()) as usize;
    let name = bytes.get(8..8usize.saturating_add(len)).ok_or_else(bad)?;
    let id: Id = bytes.get(8 + len..8 + len + 32).ok_or_else(bad)?.try_into().unwrap();
    if !name_ok(name) {
      return Err(format!("a tree names an entry `{}`, which no tree may have", String::from_utf8_lossy(name)));
    }
    if !mode_ok(mode) {
      return Err(format!("a tree gives `{}` a mode no file has", String::from_utf8_lossy(name)));
    }
    if !gitlink_ok(mode, &id) {
      return Err(format!("a tree names another repository's commit at `{}` by more than its Git id", String::from_utf8_lossy(name)));
    }
    if let Some(said) = crate::fsck::entry_said(name, name, mode) {
      return Err(format!("a tree has an entry no tree may have: {said}"));
    }
    // In order and once each, as every tree is written.
    if last.is_some_and(|last| last >= name) {
      return Err(format!("a tree has `{}` out of order, or twice", String::from_utf8_lossy(name)));
    }
    last = Some(name);
    entries.push((name.to_vec(), Entry { mode, id }));
    bytes = &bytes[8 + len + 32..];
  }
  Ok(entries.into_iter().collect())
}

pub fn load(store: &mut Store, id: &Id) -> Result<Dir> {
  let bytes = store.get(id)?.ok_or_else(|| format!("tree {} is not in the store", crate::hex(id)))?;
  decode(&bytes)
}

/// One path set to an entry, or removed.
pub type Change = (Vec<u8>, Option<Entry>);

/// The tree `root` with `changes` applied; `None` when nothing is left.
/// Only the directories on the changed paths are read and rewritten.
pub fn apply(store: &mut Store, root: Option<Id>, changes: &[Change]) -> Result<Option<Id>> {
  let mut sorted: Vec<(&[u8], Option<Entry>)> = changes.iter().map(|(p, e)| (p.as_slice(), *e)).collect();
  sorted.sort_by(|a, b| a.0.cmp(b.0));
  apply_dir(store, root, &sorted)
}

/// The changes under one name of a directory: to the entry itself, and to paths below it.
type Group<'a> = (Option<Option<Entry>>, Vec<(&'a [u8], Option<Entry>)>);

fn apply_dir(store: &mut Store, id: Option<Id>, changes: &[(&[u8], Option<Entry>)]) -> Result<Option<Id>> {
  if changes.is_empty() {
    return Ok(id);
  }
  let mut dir = match id {
    Some(id) => load(store, &id)?,
    None => Dir::new(),
  };
  // Group by first component. Sorting put `a` before `a/…`, but `a.b` may sit between them.
  let mut groups: BTreeMap<&[u8], Group> = BTreeMap::new();
  for &(path, entry) in changes {
    match path.iter().position(|&b| b == b'/') {
      None => groups.entry(path).or_default().0 = Some(entry),
      Some(slash) => groups.entry(&path[..slash]).or_default().1.push((&path[slash + 1..], entry)),
    }
  }
  for (name, (own, nested)) in groups {
    let below = match own {
      // The name becomes that directory, and the paths below it are changes to it.
      Some(Some(entry)) if entry.is_dir() && !nested.is_empty() => Some(entry.id),
      // The name becomes a file, or a directory as it is. Whatever else is said about
      // paths below a file can only be the removal of the directory that was there.
      Some(Some(entry)) => {
        dir.insert(name.to_vec(), entry);
        continue;
      }
      // What was there goes away, perhaps to make room for a directory of that name.
      Some(None) => {
        dir.remove(name);
        None
      }
      None => dir.get(name).filter(|e| e.is_dir()).map(|e| e.id),
    };
    if nested.is_empty() {
      continue;
    }
    match apply_dir(store, below, &nested)? {
      Some(id) => dir.insert(name.to_vec(), Entry { mode: MODE_DIR, id }),
      None => dir.remove(name),
    };
  }
  if dir.is_empty() {
    return Ok(None);
  }
  // The directory this one replaces differs from it in a few entries.
  store.put(Kind::Tree, &encode(&dir), id).map(Some)
}

/// Changes in the order every commit nv makes has them: by path, name by name, as a walk of the
/// trees finds them (`a/x` before `a.txt`). The same changes in another order are another commit
/// (mizchi/newvcs#67), so what lists them otherwise puts them in it.
pub fn in_order(mut changes: Vec<Change>) -> Vec<Change> {
  changes.sort_by(|(a, _), (b, _)| a.split(|&b| b == b'/').cmp(b.split(|&b| b == b'/')));
  changes
}

/// The changes that turn tree `a` into tree `b`. Subtrees with the same id
/// are the same subtree and are not opened.
pub fn diff(store: &mut Store, a: Option<Id>, b: Option<Id>) -> Result<Vec<Change>> {
  diff_keeping(store, a, b, &HashSet::new())
}

/// `diff`, except that a directory of `b` whose id is in `whole` is one
/// change, however many files it has: it was put there as that directory,
/// and is still exactly it.
pub fn diff_keeping(store: &mut Store, a: Option<Id>, b: Option<Id>, whole: &HashSet<Id>) -> Result<Vec<Change>> {
  diff_within(store, a, b, whole, usize::MAX)
}

/// `diff_keeping`, given up where the paths that differ come to more than `room` bytes: of trees
/// somebody else made, a few small objects can name more paths than there is memory for.
pub fn diff_within(store: &mut Store, a: Option<Id>, b: Option<Id>, whole: &HashSet<Id>, room: usize) -> Result<Vec<Change>> {
  struct Out {
    changes: Vec<Change>,
    room: usize,
  }
  impl Out {
    fn push(&mut self, change: Change) -> Result<()> {
      self.room = self.room.checked_sub(change.0.len() + 64).ok_or("two trees differ in more paths than are looked at")?;
      self.changes.push(change);
      Ok(())
    }
  }
  fn go(store: &mut Store, a: Option<Id>, b: Option<Id>, whole: &HashSet<Id>, at: &mut Vec<u8>, out: &mut Out) -> Result<()> {
    if a == b {
      return Ok(());
    }
    // No path is longer, with room for the directory a view is of: a tree that goes on was made
    // to be gone through without end.
    if at.len() > 2 * MAX_PATH {
      return Err(format!("a tree is deeper than a path may be long ({MAX_PATH} bytes)"));
    }
    let mut load_or_empty = |id: Option<Id>| match id {
      Some(id) => load(store, &id),
      None => Ok(Dir::new()),
    };
    let (old, new) = (load_or_empty(a)?, load_or_empty(b)?);
    let names: std::collections::BTreeSet<&Vec<u8>> = old.keys().chain(new.keys()).collect();
    for name in names {
      let (o, n) = (old.get(name).copied(), new.get(name).copied());
      if o == n {
        continue;
      }
      let len = at.len();
      if len > 0 {
        at.push(b'/');
      }
      at.extend_from_slice(name);
      let dir_of = |e: Option<Entry>| e.filter(Entry::is_dir).map(|e| e.id);
      if let Some(kept) = n.filter(|e| e.is_dir() && whole.contains(&e.id)) {
        // Whatever was there, file or directory, this takes its place.
        out.push((at.clone(), Some(kept)))?;
      } else {
        // A file that is gone or replaced by a directory is removed; one that appears or changed is set.
        match (o.filter(|e| !e.is_dir()), n.filter(|e| !e.is_dir())) {
          (_, Some(file)) => out.push((at.clone(), Some(file)))?,
          (Some(_), None) => out.push((at.clone(), None))?,
          (None, None) => {}
        }
        go(store, dir_of(o), dir_of(n), whole, at, out)?;
      }
      at.truncate(len);
    }
    Ok(())
  }
  let mut out = Out { changes: Vec::new(), room };
  go(store, a, b, whole, &mut Vec::new(), &mut out)?;
  Ok(out.changes)
}

/// `changes`, made on `root`, with every change to a whole directory opened
/// into the files it sets and removes. For whoever has to touch the files.
pub fn expand(store: &mut Store, root: Option<Id>, changes: &[Change]) -> Result<Vec<Change>> {
  let mut out: Vec<Change> = Vec::with_capacity(changes.len());
  // The same change is not listed twice: a directory made a file lists the removals of its files
  // beside it (`diff_keeping`), and opening the directory gives them again. A list of changes
  // names a path once (`Commit::decode` refuses one that does not).
  let mut listed: HashMap<Vec<u8>, Option<Entry>> = HashMap::new();
  let mut list = |out: &mut Vec<Change>, path: Vec<u8>, entry: Option<Entry>| {
    if listed.get(&path) != Some(&entry) {
      listed.insert(path.clone(), entry);
      out.push((path, entry));
    }
  };
  for (path, entry) in changes {
    let was = match root {
      Some(root) => lookup(store, root, path)?,
      None => None,
    };
    let (was_dir, now_dir) = (was.filter(Entry::is_dir).map(|e| e.id), entry.filter(Entry::is_dir).map(|e| e.id));
    if was_dir.is_none() && now_dir.is_none() {
      list(&mut out, path.clone(), *entry);
      continue;
    }
    // A file on either side is a change of its own; the directories are opened against each other.
    match (was.filter(|e| !e.is_dir()), entry.filter(|e| !e.is_dir())) {
      (_, Some(file)) => list(&mut out, path.clone(), Some(file)),
      (Some(_), None) => list(&mut out, path.clone(), None),
      (None, None) => {}
    }
    for (below, entry) in diff(store, was_dir, now_dir)? {
      list(&mut out, [path.as_slice(), b"/", below.as_slice()].concat(), entry);
    }
  }
  Ok(out)
}

/// The ids of the directories that `changes` set whole.
pub fn whole_dirs<'a>(changes: impl IntoIterator<Item = &'a Change>) -> impl Iterator<Item = Id> {
  changes.into_iter().filter_map(|(_, entry)| entry.filter(Entry::is_dir).map(|e| e.id))
}

/// The entry at `path`, if the tree has one. A command that asks about one path after another
/// reads each directory on their way once: what was read is kept (`Store::dir`).
pub fn lookup(store: &mut Store, root: Id, path: &[u8]) -> Result<Option<Entry>> {
  let mut entry = Entry { mode: MODE_DIR, id: root };
  for name in path.split(|&b| b == b'/').filter(|n| !n.is_empty()) {
    if !entry.is_dir() {
      return Ok(None);
    }
    match store.dir(&entry.id)?.get(name) {
      Some(e) => entry = *e,
      None => return Ok(None),
    }
  }
  Ok(Some(entry))
}

/// Does a view made of `prefixes` include `path`, or something below it?
/// An empty list is a view of everything.
pub fn in_view(prefixes: &[Vec<u8>], path: &[u8], is_dir: bool) -> bool {
  let under =
    |path: &[u8], prefix: &[u8]| path == prefix || (path.len() > prefix.len() && path.starts_with(prefix) && path[prefix.len()] == b'/');
  prefixes.is_empty() || prefixes.iter().any(|p| under(path, p) || (is_dir && under(p, path)))
}

/// Every file of the tree that the view includes, as `(path, entry)`.
/// Directories outside the view are never read.
pub fn walk(store: &mut Store, root: Id, prefixes: &[Vec<u8>], visit: &mut dyn FnMut(&[u8], Entry) -> Result<()>) -> Result<()> {
  fn go(
    store: &mut Store,
    id: Id,
    at: &mut Vec<u8>,
    prefixes: &[Vec<u8>],
    visit: &mut dyn FnMut(&[u8], Entry) -> Result<()>,
  ) -> Result<()> {
    for (name, entry) in load(store, &id)? {
      let len = at.len();
      if len > 0 {
        at.push(b'/');
      }
      at.extend_from_slice(&name);
      if in_view(prefixes, at, entry.is_dir()) {
        if entry.is_dir() {
          go(store, entry.id, at, prefixes, visit)?;
        } else {
          visit(at, entry)?;
        }
      }
      at.truncate(len);
    }
    Ok(())
  }
  go(store, root, &mut Vec::new(), prefixes, visit)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn store(name: &str) -> Store {
    let dir = crate::test_dir(&format!("newvcs-manifest-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    Store::create(&dir).unwrap()
  }

  fn file(n: u8) -> Option<Entry> {
    Some(Entry { mode: 0o100644, id: [n; 32] })
  }

  /// Nor is one rewritten to see whether it is `.gitmodules` or `.gitattributes`: the answer is
  /// the one folding in full gives, for a name with anything before it, after it or changed in it.
  #[test]
  fn an_ascii_name_is_a_dotfile_exactly_when_folding_says_so() {
    let in_full = |name: &[u8]| {
      let part = name.rsplit(|&b| b == b'\\').next().unwrap();
      let folded = dot_folded_in_full(part.split(|&b| b == b':').next().unwrap());
      let is = |long: &[u8], short: &[u8]| is_dot(folded.as_bytes(), long, short);
      is(b"gitmodules", b"gi7eba") || is(b"gitattributes", b"gi7d29")
    };
    let bases: [&[u8]; 9] =
      [b".gitmodules", b".GitAttributes", b"GITMOD~1", b"gitatt~4", b"gi7eba~1", b"GI7D29~9", b"gi7e~123", b"a.txt", b"gitmodules"];
    let ends: [&[u8]; 9] = [b"", b".", b" ", b"\\", b":", b"a", b"~", b"x\\", b":$DATA"];
    let mut seen = 0;
    for base in bases {
      for before in ends {
        for after in ends {
          for changed in 0..=base.len() {
            for letter in b".~\\:0a " {
              let mut name = [before, base, after].concat();
              if changed < base.len() {
                name[before.len() + changed] = *letter;
              }
              let said = crate::fsck::dotfile(&name).is_some();
              assert_eq!(said, in_full(&name), "{}", String::from_utf8_lossy(&name));
              seen += said as usize;
            }
          }
        }
      }
    }
    assert!(seen > 100, "{seen}");
  }

  /// An ASCII name is asked whether it is `.git` or `.nv` without being folded. Every name of up
  /// to five of the letters that matter gets the answer folding gives it.
  #[test]
  fn an_ascii_name_is_reserved_exactly_when_folding_says_so() {
    let letters = b".gitnvGN~10 x";
    let mut names: Vec<Vec<u8>> = vec![Vec::new()];
    let (mut from, mut reserved_seen) = (0, 0);
    for _ in 0..5 {
      let upto = names.len();
      for i in from..upto {
        for &letter in letters {
          let mut name = names[i].clone();
          name.push(letter);
          names.push(name);
        }
      }
      from = upto;
    }
    for name in names.iter().chain(&[b".git~1".to_vec(), b"GIT~12 . ".to_vec(), b".GiT. .".to_vec(), b"nv~007".to_vec(), b"git~".to_vec()])
    {
      assert_eq!(reserved(name), reserved_folded(name), "{}", String::from_utf8_lossy(name));
      reserved_seen += reserved(name) as usize;
    }
    assert!(reserved_seen > 40, "{reserved_seen}");
    // And a name that is not ASCII is folded as before.
    for name in [".g\u{200c}it", "\u{ff0e}git", ".G\u{130}T", "ｇit~1", ".ｎｖ"] {
      assert_eq!(reserved(name.as_bytes()), reserved_folded(name.as_bytes()), "{name}");
    }
    assert!(reserved(".g\u{200c}it".as_bytes()) && reserved("\u{ff0e}git".as_bytes()));
    // Round 15: the check of `.git` and `.gitmodules` folds as the check of two names against
    // each other does (`ı` is `i` there, through its capital), and that check leaves out what
    // HFS+ leaves out, as this one did.
    for name in [".g\u{131}t", ".G\u{131}T", "\u{131}"] {
      assert_eq!(reserved(name.as_bytes()), name != "\u{131}", "{name}");
    }
    assert!(modules_link(".g\u{131}tmodules".as_bytes(), 0o120000));
    for (one, other) in [("x", "x\u{200c}"), ("x", "\u{feff}X"), ("git", "g\u{131}t"), ("a\u{202a}b", "AB")] {
      assert_eq!(fold_name(one.as_bytes()), fold_name(other.as_bytes()), "{one} and {other}");
    }
  }

  fn paths(store: &mut Store, root: Id, prefixes: &[&str]) -> Vec<String> {
    let prefixes: Vec<Vec<u8>> = prefixes.iter().map(|p| p.as_bytes().to_vec()).collect();
    let mut out = Vec::new();
    walk(store, root, &prefixes, &mut |path, _| {
      out.push(String::from_utf8(path.to_vec()).unwrap());
      Ok(())
    })
    .unwrap();
    out
  }

  fn change(path: &str, entry: Option<Entry>) -> Change {
    (path.as_bytes().to_vec(), entry)
  }

  /// `.gitmodules` as a link is what Git will not add, check out or take in a push that is
  /// checked: Git reads the file to learn where to fetch from and what to run, and a link there
  /// is read from wherever it leads. Under any name a file system takes for it; a file is fine.
  #[test]
  fn a_link_at_gitmodules_is_no_entry() {
    for name in [
      &b".gitmodules"[..],
      b".GitModules",
      b".gitmodules ",
      b".gitmodules.",
      b".gitmodules::$DATA",
      b"GITMOD~1",
      b"gitmod~4",
      b"gi7eb~12",
      b"gi7eba~1",
      b"GI7EBA~9",
      b"sub\\.gitmodules",
      ".git\u{200c}modules".as_bytes(),
      ".\u{ff47}itmodules".as_bytes(),
    ] {
      assert!(modules_link(name, MODE_LINK), "{:?} was taken as a link", String::from_utf8_lossy(name));
      assert!(!modules_link(name, 0o100644), "{:?} was refused as a file", String::from_utf8_lossy(name));
    }
    for name in
      [&b".gitmodule"[..], b".gitmodules2", b"gitmodules", b".gitignore", b"gitmod~5", b"~1", b"x.gitmodules", b"gi7ebab~1", b"gi7eba~0"]
    {
      assert!(!modules_link(name, MODE_LINK), "{:?} was refused", String::from_utf8_lossy(name));
    }
    let id = [7u8; 32];
    let tree = |name: &[u8], mode: u32| encode(&Dir::from([(name.to_vec(), Entry { mode, id })]));
    assert!(decode(&tree(b".gitmodules", MODE_LINK)).is_err_and(|e| e.contains(".gitmodules")));
    assert!(decode(&tree(b".GITMODULES", MODE_LINK)).is_err());
    assert!(decode(&tree(b".gitmodules", 0o100644)).is_ok());
    assert!(decode(&tree(b".gitattributes", MODE_LINK)).is_ok());
    let commit = |path: &[u8], mode: u32| {
      crate::commit::Commit {
        parents: vec![],
        rest: b"author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n\nm\n".to_vec(),
        changes: vec![(path.to_vec(), Some(Entry { mode, id }))],
      }
      .encode()
    };
    assert!(crate::commit::Commit::decode(&commit(b"sub/.gitmodules", MODE_LINK)).is_err_and(|e| e.contains(".gitmodules")));
    assert!(crate::commit::Commit::decode(&commit(b".gitmodules", MODE_LINK)).is_err());
    assert!(crate::commit::Commit::decode(&commit(b".gitmodules", 0o100644)).is_ok());
    // Nor something below it: `.gitmodules` would be a directory, which Git's fsck refuses (round 20).
    assert!(crate::commit::Commit::decode(&commit(b".gitmodules/x", MODE_LINK)).is_err());
  }

  /// Twelfth round: names Windows takes for `.git`, `.nv` or a parent directory were taken, and
  /// pairs it takes for one file. A name is what comes before a `:` (what follows names a stream
  /// of the file), each part between backslashes, and without the dots and spaces at its end.
  #[test]
  fn names_windows_takes_for_others_are_refused_or_folded() {
    for name in [
      &b".git::$INDEX_ALLOCATION"[..],
      b".nv::$INDEX_ALLOCATION",
      b".git:x",
      b"nv~1:x",
      b".GIT :stream",
      b".git\\config",
      b".nv\\x",
      b"..\\..\\x",
      b"\\abs",
      b"a\\..",
      b"..:x",
      b".. ",
    ] {
      assert!(!name_ok(name), "{:?} was taken as a name", String::from_utf8_lossy(name));
    }
    for name in [&b"a:b"[..], b"a\\b", b"...", b"x.git", b"git"] {
      assert!(name_ok(name), "{:?} was refused", String::from_utf8_lossy(name));
    }
    // Twenty-fifth round: `.git` was held to Unicode compatibility folding, and `..` was not.
    for name in ["\u{ff0e}\u{ff0e}", "\u{2024}\u{2024}", "\u{2025}", "\u{ff0e}", "\u{2024}", "a\\\u{2025}"] {
      assert!(!name_ok(name.as_bytes()), "{name:?} was taken as a name");
    }
    for name in ["\u{2025}x", "\u{ff0e}\u{ff0e}\u{ff0e}", "x\u{ff0e}"] {
      assert!(name_ok(name.as_bytes()), "{name:?} was refused");
    }
    for (one, other) in [(&b"a"[..], &b"a::$DATA"[..]), (b"a", b"a."), (b"a", b"a "), (b"a", b"A.")] {
      assert_eq!(fold_name(one), fold_name(other), "{:?} and {:?}", String::from_utf8_lossy(one), String::from_utf8_lossy(other));
    }
    // `a:b` is a stream of the file `a` to NTFS: the same file.
    assert_eq!(fold_name(b"a:b"), fold_name(b"a"));
    // A name that is dots and spaces up to its `:` is folded whole, as the server folds it.
    assert_eq!(fold_name(b". :x"), b". :x".to_vec());
    // The dots and spaces at the end are NTFS's, and HFS+ leaves out its characters on its own:
    // no file system takes `a.` and a zero-width non-joiner for `a`, and the server folds them
    // in the same order.
    assert_eq!(fold_name("a.\u{200c}".as_bytes()), b"a.".to_vec());
    assert_ne!(fold_name("a.\u{200c}".as_bytes()), fold_name(b"a"));
  }

  #[test]
  fn changes_build_remove_and_reshape_a_tree() {
    let mut s = store("apply");
    let root = apply(&mut s, None, &[change("a/b/c.txt", file(1)), change("a/d.txt", file(2)), change("e.txt", file(3))]).unwrap().unwrap();
    assert_eq!(paths(&mut s, root, &[]), ["a/b/c.txt", "a/d.txt", "e.txt"]);
    assert_eq!(lookup(&mut s, root, b"a/b/c.txt").unwrap(), file(1));
    assert_eq!(lookup(&mut s, root, b"a/b/missing").unwrap(), None);

    // Removing the last file of a directory removes the directory.
    let root2 = apply(&mut s, Some(root), &[change("a/b/c.txt", None)]).unwrap().unwrap();
    assert_eq!(paths(&mut s, root2, &[]), ["a/d.txt", "e.txt"]);
    // A file becomes a directory in one step, and the neighbour `e.txt.bak` sorts between.
    let root3 =
      apply(&mut s, Some(root2), &[change("e.txt", None), change("e.txt/inner", file(4)), change("e.txt.bak", file(5))]).unwrap().unwrap();
    assert_eq!(paths(&mut s, root3, &[]), ["a/d.txt", "e.txt/inner", "e.txt.bak"]);
    // And a directory becomes a file: the removals below it must not take the new file with them.
    let root4 = apply(&mut s, Some(root3), &[change("e.txt", file(6)), change("e.txt/inner", None)]).unwrap().unwrap();
    assert_eq!(paths(&mut s, root4, &[]), ["a/d.txt", "e.txt", "e.txt.bak"]);
    assert_eq!(lookup(&mut s, root4, b"e.txt").unwrap(), file(6));
    assert_eq!(
      apply(&mut s, Some(root3), &[change("a/d.txt", None), change("e.txt/inner", None), change("e.txt.bak", None)]).unwrap(),
      None
    );
  }

  #[test]
  fn the_same_tree_has_the_same_id_however_it_was_built() {
    let mut s = store("ids");
    let once = apply(&mut s, None, &[change("x/1", file(1)), change("x/2", file(2)), change("y", file(3))]).unwrap();
    let first = apply(&mut s, None, &[change("y", file(3)), change("x/2", file(9))]).unwrap();
    let later = apply(&mut s, first, &[change("x/2", file(2)), change("x/1", file(1))]).unwrap();
    assert_eq!(once, later);
    // And an untouched subtree keeps its id when a sibling changes.
    let changed = apply(&mut s, once, &[change("y", file(7))]).unwrap().unwrap();
    assert_eq!(lookup(&mut s, changed, b"x").unwrap(), lookup(&mut s, once.unwrap(), b"x").unwrap());
  }

  #[test]
  fn a_diff_applied_to_the_old_tree_gives_the_new_one() {
    let mut s = store("diff");
    let a = apply(
      &mut s,
      None,
      &[
        change("keep/x", file(1)),
        change("d/one", file(2)),
        change("d/two", file(3)),
        change("was-file", file(4)),
        change("was-dir/in", file(5)),
      ],
    )
    .unwrap();
    let b = apply(
      &mut s,
      a,
      &[
        change("d/two", file(9)),
        change("d/three", file(8)),
        change("was-file", None),
        change("was-file/now", file(7)),
        change("was-dir", file(6)),
        change("was-dir/in", None),
      ],
    )
    .unwrap();
    let forward = diff(&mut s, a, b).unwrap();
    let names: Vec<String> =
      forward.iter().map(|(p, e)| format!("{}{}", if e.is_some() { '+' } else { '-' }, String::from_utf8_lossy(p))).collect();
    assert_eq!(names, ["+d/three", "+d/two", "+was-dir", "-was-dir/in", "-was-file", "+was-file/now"]);
    assert_eq!(apply(&mut s, a, &forward).unwrap(), b);
    let back = diff(&mut s, b, a).unwrap();
    assert_eq!(apply(&mut s, b, &back).unwrap(), a);
    assert_eq!(diff(&mut s, a, a).unwrap(), Vec::new());
    let from_nothing = diff(&mut s, None, b).unwrap();
    assert_eq!(apply(&mut s, None, &from_nothing).unwrap(), b);
  }

  #[test]
  fn a_view_walks_only_its_prefixes() {
    let mut s = store("view");
    let root = apply(
      &mut s,
      None,
      &[change("docs/a.md", file(1)), change("pkg/core/x.ts", file(2)), change("pkg/core2/y.ts", file(3)), change("pkg/ui/z.ts", file(4))],
    )
    .unwrap()
    .unwrap();
    assert_eq!(paths(&mut s, root, &["pkg/core"]), ["pkg/core/x.ts"]);
    assert_eq!(paths(&mut s, root, &["pkg/ui", "docs"]), ["docs/a.md", "pkg/ui/z.ts"]);
    assert_eq!(paths(&mut s, root, &["pkg/core/x.ts"]), ["pkg/core/x.ts"]);
    assert_eq!(paths(&mut s, root, &["nowhere"]), Vec::<String>::new());
  }

  /// A tree to stand in for a directory of another repository.
  fn library(s: &mut Store) -> Id {
    apply(s, None, &[change("a", file(1)), change("deep/b", file(2)), change("deep/c", file(3))]).unwrap().unwrap()
  }

  #[test]
  fn a_change_can_set_a_whole_directory() {
    let mut s = store("dir-change");
    let lib = library(&mut s);
    let dir = Some(Entry { mode: MODE_DIR, id: lib });
    let root = apply(&mut s, None, &[change("src/main", file(9)), change("vendor/lib", file(8))]).unwrap();
    // Where a file was, where nothing was, and with changes below it in the same list.
    let linked =
      apply(&mut s, root, &[change("vendor/lib", dir), change("other", dir), change("other/deep/b", None), change("other/new", file(7))])
        .unwrap()
        .unwrap();
    assert_eq!(lookup(&mut s, linked, b"vendor/lib").unwrap(), dir);
    assert_eq!(
      paths(&mut s, linked, &[]),
      ["other/a", "other/deep/c", "other/new", "src/main", "vendor/lib/a", "vendor/lib/deep/b", "vendor/lib/deep/c"]
    );
    // And a directory goes away in one change.
    let gone = apply(&mut s, Some(linked), &[change("vendor/lib", None)]).unwrap().unwrap();
    assert_eq!(paths(&mut s, gone, &[]), ["other/a", "other/deep/c", "other/new", "src/main"]);
  }

  #[test]
  fn a_directory_named_whole_stays_one_change_in_a_diff_and_opens_into_its_files() {
    let mut s = store("dir-diff");
    let lib = library(&mut s);
    let dir = Some(Entry { mode: MODE_DIR, id: lib });
    let before = apply(&mut s, None, &[change("src/main", file(9)), change("vendor/lib", file(8))]).unwrap();
    let after = apply(&mut s, before, &[change("vendor/lib", dir), change("src/main", file(10))]).unwrap();
    let kept: std::collections::HashSet<Id> = [lib].into();
    let whole = diff_keeping(&mut s, before, after, &kept).unwrap();
    assert_eq!(whole, [change("src/main", file(10)), change("vendor/lib", dir)]);
    assert_eq!(apply(&mut s, before, &whole).unwrap(), after);
    // Nobody named it whole: every file, as before.
    assert_eq!(diff(&mut s, before, after).unwrap().len(), 5);
    // Opened against what was there: the file it replaces goes, its files arrive.
    let files = expand(&mut s, before, &whole).unwrap();
    assert_eq!(files, diff(&mut s, before, after).unwrap());
    // Changed since: no longer that directory, so its changes are listed.
    let touched = apply(&mut s, after, &[change("vendor/lib/a", file(11))]).unwrap();
    assert_eq!(diff_keeping(&mut s, after, touched, &kept).unwrap(), [change("vendor/lib/a", file(11))]);
    // Another directory taking its place is opened against the one that was there.
    let other = apply(&mut s, Some(lib), &[change("a", file(12))]).unwrap().unwrap();
    let replaced = apply(&mut s, after, &[change("vendor/lib", Some(Entry { mode: MODE_DIR, id: other }))]).unwrap();
    let step = [change("vendor/lib", Some(Entry { mode: MODE_DIR, id: other }))];
    assert_eq!(expand(&mut s, after, &step).unwrap(), [change("vendor/lib/a", file(12))]);
    assert_eq!(apply(&mut s, after, &step).unwrap(), replaced);
  }

  #[test]
  fn a_tree_whose_names_lead_out_is_refused() {
    let tree = |name: &[u8], mode: u32| {
      let mut dir = Dir::new();
      dir.insert(name.to_vec(), Entry { mode, id: [7; 32] });
      encode(&dir)
    };
    for name in [
      &b"../../outside/pwned"[..],
      b"..",
      b".",
      b"",
      b"a/b",
      b".git",
      b".GIT",
      b".Git.",
      b".git ",
      ".g\u{200c}it".as_bytes(),
      "\u{feff}.git".as_bytes(),
      ".\u{ff47}it".as_bytes(),
      b"GIT~1",
      b".nv",
      b".NV",
      b"nv~1",
      b"a\0b",
    ] {
      assert!(decode(&tree(name, 0o100644)).is_err(), "{:?} was taken as a name", String::from_utf8_lossy(name));
    }
    assert!(decode(&tree(b"ok.txt", 0o104755)).is_err(), "a set-uid mode");
    assert!(decode(&tree(b"ok.txt", 0)).is_err(), "mode 0");
    for name in [&b".gitignore"[..], b".github", b"git", b".gitx", b"x.git", b".nvmrc", "caf\u{e9}".as_bytes()] {
      assert!(decode(&tree(name, 0o100644)).is_ok(), "{:?} was refused", String::from_utf8_lossy(name));
    }
    // Twice, and out of order.
    let mut twice = tree(b"same", 0o100644);
    twice.extend(tree(b"same", MODE_DIR));
    assert!(decode(&twice).is_err());
    let mut backwards = tree(b"b", 0o100644);
    backwards.extend(tree(b"a", 0o100644));
    assert!(decode(&backwards).is_err());
  }
}
