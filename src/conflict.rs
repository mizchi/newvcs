//! A file a sync left with both versions, kept in the store: the versions it was merged from and
//! what the sync wrote. Never in a tree or a commit, so never in Git or on a server; the
//! workspace notes which conflict each file it left unsettled stands for (`docs/conflicts.md`).

use crate::manifest::Entry;
use crate::store::{Kind, Store};
use crate::{Id, Result, hex, unhex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
  /// How long the markers the sync wrote are.
  pub markers: usize,
  /// The id of the bytes the sync wrote, as a blob: the file is untouched while it holds them.
  pub written: Id,
  /// What the two sides had in common, where the file was there.
  pub base: Option<Entry>,
  pub ours: Option<Entry>,
  pub theirs: Option<Entry>,
}

const HEADER: &str = "nv conflict\n";

impl Conflict {
  pub fn encode(&self) -> Vec<u8> {
    let side = |name: &str, entry: Option<Entry>| match entry {
      Some(entry) => format!("{name} {:o} {}\n", entry.mode, hex(&entry.id)),
      None => String::new(),
    };
    format!(
      "{HEADER}markers {}\nwritten {}\n{}{}{}",
      self.markers,
      hex(&self.written),
      side("base", self.base),
      side("ours", self.ours),
      side("theirs", self.theirs)
    )
    .into_bytes()
  }

  /// `None` for bytes that are not a conflict as `encode` writes one.
  pub fn decode(bytes: &[u8]) -> Option<Conflict> {
    let text = std::str::from_utf8(bytes).ok()?.strip_prefix(HEADER)?;
    let id = |s: &str| -> Option<Id> { Id::try_from(unhex(s)?.as_slice()).ok() };
    let (mut markers, mut written) = (None, None);
    let mut sides: [Option<Entry>; 3] = [None; 3];
    for line in text.lines() {
      let (key, value) = line.split_once(' ')?;
      match key {
        "markers" => markers = Some(value.parse().ok()?),
        "written" => written = Some(id(value)?),
        "base" | "ours" | "theirs" => {
          let (mode, at) = value.split_once(' ')?;
          let entry = Entry { mode: u32::from_str_radix(mode, 8).ok()?, id: id(at)? };
          let slot = ["base", "ours", "theirs"].iter().position(|k| *k == key)?;
          if sides[slot].replace(entry).is_some() {
            return None;
          }
        }
        _ => return None,
      }
    }
    let [base, ours, theirs] = sides;
    Some(Conflict { markers: markers?, written: written?, base, ours, theirs })
  }

  pub fn store(&self, store: &mut Store) -> Result<Id> {
    store.put(Kind::Blob, &self.encode(), None)
  }

  pub fn load(store: &mut Store, id: &Id) -> Result<Conflict> {
    let bytes = store.get(id)?.ok_or_else(|| format!("conflict {} is not in the store", hex(id)))?;
    Conflict::decode(&bytes).ok_or_else(|| format!("{} is not a conflict", hex(id)))
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_conflict_reads_back_as_it_was_written_and_nothing_else_reads_as_one() {
    let e = |n: u8, mode: u32| Entry { mode, id: [n; 32] };
    for conflict in [
      Conflict { markers: 7, written: [9; 32], base: Some(e(1, 0o100644)), ours: Some(e(2, 0o100755)), theirs: Some(e(3, 0o100644)) },
      Conflict { markers: 12, written: [9; 32], base: None, ours: Some(e(2, 0o100644)), theirs: None },
    ] {
      assert_eq!(Conflict::decode(&conflict.encode()), Some(conflict));
    }
    let one = Conflict { markers: 7, written: [9; 32], base: None, ours: Some(e(2, 0o100644)), theirs: Some(e(3, 0o100644)) }.encode();
    let text = String::from_utf8(one).unwrap();
    for broken in [
      text.replacen("nv conflict", "nv conflicts", 1),
      text.replacen("markers 7\n", "", 1),
      text.replacen("written", "wrote", 1),
      format!("{text}ours 100644 {}\n", hex(&[4; 32])),
      text.replacen("100644", "1x0644", 1),
    ] {
      assert_eq!(Conflict::decode(broken.as_bytes()), None, "{broken}");
    }
  }
}
