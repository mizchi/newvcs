//! A second copy of a store, kept by appending, and the way back from it.
//!
//! The store is one segment that only grows, and two maps beside it that only grow (Git's ids,
//! the roots of commits). A copy of them is brought up to date by appending what the store
//! appended since: the cost is the bytes written since the last copy, never the store's size.
//! The refs are a handful of small files, copied whole. What is derived (the sorted indexes, the
//! ready copies of files and trees) is not copied: it is worked out again where it is needed.
//!
//! Bytes cut from the end of the store take the commits written last with them. `recover` puts
//! back, from a copy, every object the store does not have, read and hashed one by one, and the
//! Git ids, roots and refs that name them.

use std::fs::File;
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::path::Path;

use crate::Result;
use crate::store::Store;

/// The files that only grow, and the length of a record of each (1 for the segment: its records
/// have no one length, and what it holds whole is what the store says it does).
const GROWING: [(&str, u64); 3] = [("objects.seg", 1), ("git.map", 53), ("roots.map", 65)];

/// How much of the end of a copy is compared with the store before anything is appended to it.
const COMPARED: u64 = 64 * 1024;

pub struct Mirrored {
  /// Bytes appended to the copy's segment, and to its maps.
  pub bytes: u64,
  pub map_bytes: u64,
  pub refs: usize,
  pub segment: u64,
}

/// Bring the copy of `store` in `to` up to date, making it if `to` does not exist or is empty.
pub fn mirror(store_dir: &Path, to: &Path) -> Result<Mirrored> {
  // The maps first and the segment after: a Git id or a root is written only once its object is,
  // so what is copied of the maps names nothing the copied segment does not have.
  let lengths: Vec<u64> = GROWING
    .iter()
    .map(|(name, record)| {
      let len = std::fs::metadata(store_dir.join(name)).map_or(0, |m| m.len());
      len - len % record
    })
    .collect();
  let whole = Store::open(store_dir)?.whole();
  let empty = std::fs::read_dir(to).map_or(true, |mut entries| entries.next().is_none());
  if !empty && !to.join("objects.seg").is_file() {
    return Err(format!("{} is not a copy of a store, and not empty: nothing was written", to.display()));
  }
  std::fs::create_dir_all(to).map_err(|e| format!("cannot create {}: {e}", to.display()))?;
  let segment = File::options().append(true).create(true).read(true).open(to.join("objects.seg")).map_err(|e| e.to_string())?;
  // One copier at a time, as one appender at a time holds a store's segment.
  crate::limits::lock(&segment, &format!("the copy {}", to.display()))?;
  // Every file is looked at before any is written: a copy is never made shorter, nor made a copy
  // of two stores.
  let mut plan = Vec::new();
  for ((name, _), length) in GROWING.into_iter().zip(lengths) {
    let from = store_dir.join(name);
    let have = if name == "objects.seg" { whole } else { length };
    let into = File::options().append(true).create(true).read(true).open(to.join(name)).map_err(|e| e.to_string())?;
    let copied = into.metadata().map_err(|e| e.to_string())?.len();
    let source = File::open(&from).map_err(|e| format!("cannot open {}: {e}", from.display()))?;
    // Where the two have bytes in common, the last of them are the same, or this is not a copy of this store.
    let common = copied.min(have);
    let start = common.saturating_sub(COMPARED);
    let (mut theirs, mut ours) = (vec![0u8; (common - start) as usize], vec![0u8; (common - start) as usize]);
    source.read_exact_at(&mut ours, start).map_err(|e| e.to_string())?;
    into.read_exact_at(&mut theirs, start).map_err(|e| e.to_string())?;
    if ours != theirs {
      return Err(format!(
        "{} is not a copy of {}: its {name} is not what the store has there. Nothing was written.",
        to.display(),
        store_dir.display()
      ));
    }
    if copied > have {
      return Err(format!(
        "the store has less of {name} than its copy in {} ({have} bytes against {copied}): bytes were cut from it. Nothing was written.\nTo put back what the store lost: nv recover {} {}",
        to.display(),
        store_dir.display(),
        to.display()
      ));
    }
    plan.push((source, into, copied, have));
  }
  // The objects first, and on disk, before what names them: a Git id, a root, a ref.
  let (mut bytes, mut map_bytes) = (0, 0);
  for (index, (source, mut into, from, upto)) in plan.into_iter().enumerate() {
    let mut at = from;
    let mut buffer = vec![0u8; (8 << 20).min((upto - from) as usize)];
    while at < upto {
      let n = buffer.len().min((upto - at) as usize);
      source.read_exact_at(&mut buffer[..n], at).map_err(|e| e.to_string())?;
      into.write_all(&buffer[..n]).map_err(|e| format!("cannot write to {}: {e}", to.display()))?;
      at += n as u64;
    }
    into.sync_all().map_err(|e| e.to_string())?;
    *if index == 0 { &mut bytes } else { &mut map_bytes } += upto - from;
  }
  // The refs as the store has them: each file replaced whole, and those it no longer has removed.
  // (The copy is not opened as a store for this: with no index of its own, that would read it all.)
  let refs = refs_in(&store_dir.join("refs"));
  for (name, _) in refs_in(&to.join("refs")) {
    if !refs.iter().any(|(kept, _)| *kept == name) {
      let _ = std::fs::remove_file(to.join("refs").join(&name));
    }
  }
  for (name, text) in &refs {
    let file = to.join("refs").join(name);
    if std::fs::read(&file).ok().as_ref() != Some(text) {
      std::fs::create_dir_all(file.parent().expect("under refs")).map_err(|e| e.to_string())?;
      crate::write_whole(&file, text)?;
    }
  }
  Ok(Mirrored { bytes, map_bytes, refs: refs.len(), segment: whole })
}

/// Append to `file` what `copy` has after it, up to `upto`, where `file` is what `copy` begins with:
/// the store's file held as an append holds it, and a record cut short at its end cut off first.
/// Whether anything was appended; nothing is, where the two differ.
fn append_rest(file: &Path, copy: &Path, record: u64, upto: u64, segment: bool) -> Result<bool> {
  let mut target =
    File::options().read(true).append(true).create(true).open(file).map_err(|e| format!("cannot open {}: {e}", file.display()))?;
  crate::limits::lock(&target, &format!("the store {}", file.parent().unwrap_or(file).display()))?;
  let result = (|| {
    // The whole records of the store's file: for the segment, as a store opened now finds them.
    let len = target.metadata().map_err(|e| e.to_string())?.len();
    let whole = if segment { Store::open(file.parent().expect("in a store"))?.whole() } else { len - len % record };
    if whole >= upto {
      return Ok(false);
    }
    let source = File::open(copy).map_err(|e| format!("cannot open {}: {e}", copy.display()))?;
    let start = whole.saturating_sub(COMPARED);
    let (mut ours, mut theirs) = (vec![0u8; (whole - start) as usize], vec![0u8; (whole - start) as usize]);
    target.read_exact_at(&mut ours, start).map_err(|e| e.to_string())?;
    source.read_exact_at(&mut theirs, start).map_err(|e| e.to_string())?;
    if ours != theirs {
      return Ok(false);
    }
    if len > whole {
      target.set_len(whole).map_err(|e| format!("cannot cut the torn end of {}: {e}", file.display()))?;
    }
    let mut at = whole;
    let mut buffer = vec![0u8; (8 << 20).min((upto - whole) as usize)];
    while at < upto {
      let n = buffer.len().min((upto - at) as usize);
      source.read_exact_at(&mut buffer[..n], at).map_err(|e| e.to_string())?;
      target.write_all(&buffer[..n]).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
      at += n as u64;
    }
    target.sync_all().map_err(|e| e.to_string())?;
    Ok(true)
  })();
  use std::os::fd::AsRawFd;
  // SAFETY: the descriptor is open for as long as `target` is.
  unsafe { libc::flock(target.as_raw_fd(), libc::LOCK_UN) };
  result
}

/// Every ref file below `dir`: its name and what it holds. A name with `~` is a ref half written.
fn refs_in(dir: &Path) -> Vec<(String, Vec<u8>)> {
  let mut found = Vec::new();
  let mut todo = vec![(dir.to_path_buf(), String::new())];
  while let Some((dir, name)) = todo.pop() {
    for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
      let Ok(part) = entry.file_name().into_string() else { continue };
      if part.contains('~') {
        continue;
      }
      let name = if name.is_empty() { part } else { format!("{name}/{part}") };
      if entry.file_type().is_ok_and(|t| t.is_dir()) {
        todo.push((entry.path(), name));
      } else if let Ok(text) = std::fs::read(entry.path()) {
        found.push((name, text));
      }
    }
  }
  found.sort();
  found
}

#[derive(Default)]
pub struct Recovered {
  pub objects: usize,
  pub damaged: Vec<String>,
  pub git_ids: usize,
  pub roots: usize,
  pub refs: Vec<String>,
}

/// Put back into `store` what its copy in `from` has and it does not: objects, each read from the
/// copy and hashed before it is written; their Git ids and roots; and refs the store has lost, or
/// that name an object it does not have.
pub fn recover(store_dir: &Path, from: &Path) -> Result<Recovered> {
  let mut copy = Store::open(from)?;
  let mut done = Recovered::default();
  // Where the store is what the copy begins with, as after bytes were cut from its end, the
  // copy's own bytes go after it: the store stays a store the copy is a copy of, and copying on
  // goes on. Each object put back that way is then read and hashed.
  let before: std::collections::HashSet<crate::Id> = Store::open(store_dir)?.ids().into_iter().collect();
  let mut appended = false;
  for (name, record) in GROWING {
    let upto = if name == "objects.seg" {
      copy.whole()
    } else {
      let len = std::fs::metadata(from.join(name)).map_or(0, |m| m.len());
      len - len % record
    };
    appended |= append_rest(&store_dir.join(name), &from.join(name), record, upto, name == "objects.seg")?;
  }
  let mut store = Store::open(store_dir)?;
  if appended {
    for id in store.ids() {
      if before.contains(&id) {
        continue;
      }
      match (store.kind_of(&id)?, store.get(&id)) {
        (Some(kind), Ok(Some(bytes))) if crate::store::object_id(kind, &bytes) == id => done.objects += 1,
        _ => done.damaged.push(crate::hex(&id)),
      }
    }
  }
  let mut written = 0usize;
  for id in copy.ids() {
    if store.contains(&id) {
      continue;
    }
    let kind = copy.kind_of(&id)?;
    match (kind, copy.get(&id)) {
      (Some(kind), Ok(Some(bytes))) if crate::store::object_id(kind, &bytes) == id => {
        store.put(kind, &bytes, None)?;
        written += bytes.len();
        done.objects += 1;
      }
      _ => done.damaged.push(crate::hex(&id)),
    }
    // Not everything at once in memory.
    if written > 64 << 20 {
      store.flush()?;
      written = 0;
    }
  }
  store.flush()?;
  for (id, oid) in copy.with_git_ids() {
    if store.git_of(&id).is_none()
      && store.contains(&id)
      && let Some(kind) = store.kind_of(&id)?
    {
      store.map_git(kind, id, oid)?;
      done.git_ids += 1;
    }
  }
  for (commit, root) in copy.all_roots() {
    if store.root_known(&commit).is_none() && store.contains(&commit) && root.is_none_or(|root| store.contains(&root)) {
      store.set_root(commit, root)?;
      done.roots += 1;
    }
  }
  store.flush()?;
  // A ref the store still has, naming something it has, is the store's: it may be newer.
  for (name, id) in copy.refs_under("") {
    let kept = store.read_ref(&name);
    if kept.is_none_or(|kept| !store.contains(&kept)) && store.contains(&id) {
      store.set_ref(&name, id)?;
      done.refs.push(name);
    }
  }
  Ok(done)
}
