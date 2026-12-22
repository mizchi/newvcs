//! A pack Git sends, read for the Worker (`docs/artifacts.md`, "Following Git's writes"). The
//! pack's format is Git's and nothing more, so its entries, their zlib and both kinds of delta are
//! gitoxide's (`gix-pack`'s decoding of pack data); what is here is the order objects are read in,
//! and the sizes each is held to before it is unpacked.
//!
//! The host writes the pack into memory it asked for with `alloc` and calls `open`; then `next`,
//! until it says the pack is done, reads one object at a time into `answer()`, `answer_len()`
//! bytes long, before its next call: a byte for the kind, the object's SHA-1, and its bytes. What
//! went wrong is said there too, as text, where `open` or `next` answers -1.

use gix_pack::{cache, data};
use std::collections::{HashMap, HashSet, VecDeque};

/// What a pack may be and hold: each object, unpacked; what all of it unpacks to (every object and
/// every delta inflated, and every object a delta makes); how many objects.
#[derive(Clone, Copy)]
pub struct Limits {
  pub object: u64,
  pub unpacked: u64,
  pub objects: u32,
  /// What making one delta may take: its chain's largest object twice, and every delta of the
  /// chain inflated (`gix-pack`'s `resolve_deltas`). Its own limit, not the object's times a
  /// number: a chain of deltas each near the size it makes needs more than three objects.
  pub chain: u64,
}

/// One object of the pack, as Git has it.
pub struct Object {
  pub kind: gix_object::Kind,
  pub id: gix_hash::ObjectId,
  pub data: Vec<u8>,
}

/// The objects a delta waits for: its base, by where it is in the pack or by its id.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Base {
  At(u64),
  Id(gix_hash::ObjectId),
}

/// How many bytes of objects already made are kept, to make the deltas that stand on them.
const CACHE_BYTES: usize = 16 << 20;

/// The size a delta says it makes: the second of the two sizes it starts with.
fn delta_result_size(delta: &[u8]) -> Option<u64> {
  let mut at = 0;
  let mut size = || {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
      let byte = *delta.get(at)?;
      at += 1;
      n |= u64::from(byte & 0x7f) << shift;
      if byte & 0x80 == 0 {
        return Some(n);
      }
    }
    None
  };
  size()?;
  size()
}

/// A pack being read.
pub struct Reading<'a> {
  file: data::File<&'a [u8]>,
  limits: Limits,
  inflate: gix_zlib::Inflate,
  cache: cache::lru::MemoryCappedHashmap,
  /// The objects not deltas, in the order the pack has them, where the next is found and how many are left.
  next_at: u64,
  left: u32,
  end: u64,
  /// The deltas that wait for an object not read yet, by that object.
  waiting: HashMap<Base, Vec<u64>>,
  /// Deltas whose base is read, to be read next.
  ready: VecDeque<u64>,
  /// Where each object read is in the pack, by its id; and where they are.
  read: HashMap<gix_hash::ObjectId, u64>,
  read_at: HashSet<u64>,
  unpacked: u64,
}

const HASH: gix_hash::Kind = gix_hash::Kind::Sha1;

impl<'a> Reading<'a> {
  /// A pack checked as a whole: its checksum, and how many objects it says it has.
  pub fn open(pack: &'a [u8], limits: Limits) -> Result<Self, String> {
    if pack.len() < 12 + 20 || &pack[..4] != b"PACK" {
      return Err("not a pack".into());
    }
    let end = pack.len() - 20;
    let mut hasher = gix_hash::hasher(HASH);
    hasher.update(&pack[..end]);
    let sum = hasher.try_finalize().map_err(|e| e.to_string())?;
    if sum.as_bytes() != &pack[end..] {
      return Err("the pack's checksum is not what it holds".into());
    }
    let file = data::File::from_data(pack, std::path::PathBuf::new(), HASH)
      .map_err(|e| format!("not a pack Git reads: {e}"))?
      // Each object is held to its size before it is made, below; what is left to refuse here is
      // a chain that needs more to make than it may.
      .with_alloc_limit_bytes(usize::try_from(limits.chain).ok());
    if file.num_objects() > limits.objects {
      return Err(format!("a pack of {} objects, where {} are taken", file.num_objects(), limits.objects));
    }
    Ok(Reading {
      left: file.num_objects(),
      file,
      limits,
      inflate: gix_zlib::Inflate::default(),
      cache: cache::lru::MemoryCappedHashmap::new(CACHE_BYTES),
      next_at: 12,
      end: end as u64,
      waiting: HashMap::new(),
      ready: VecDeque::new(),
      read: HashMap::new(),
      read_at: HashSet::new(),
      unpacked: 0,
    })
  }

  /// How many bytes it unpacked so far.
  pub fn unpacked(&self) -> u64 {
    self.unpacked
  }

  /// The next object, or `None` once every one is read.
  pub fn next_object(&mut self) -> Result<Option<Object>, String> {
    loop {
      if let Some(at) = self.ready.pop_front() {
        return self.delta(at).map(Some);
      }
      if self.left == 0 {
        if self.next_at != self.end {
          return Err("bytes past the last object of the pack".into());
        }
        if !self.waiting.is_empty() {
          let n: usize = self.waiting.values().map(Vec::len).sum();
          return Err(format!("{n} deltas stand on objects not in the pack"));
        }
        return Ok(None);
      }
      if let Some(object) = self.entry()? {
        return Ok(Some(object));
      }
    }
  }

  /// The next entry of the pack: an object, or a delta set to wait for its base.
  fn entry(&mut self) -> Result<Option<Object>, String> {
    let at = self.next_at;
    if at >= self.end {
      return Err("the pack is cut short: it says it has more objects".into());
    }
    let entry = self.file.entry(at).map_err(|e| format!("not an object at {at} of the pack: {e}"))?;
    self.left -= 1;
    let size = entry.decompressed_size;
    if size > self.limits.object {
      return Err(format!("an object of {size} bytes, larger than {} that an object may be", self.limits.object));
    }
    self.charge(size)?;
    let mut bytes = vec![0; size as usize];
    let used =
      self.file.decompress_entry(&entry, &mut self.inflate, &mut bytes).map_err(|e| format!("an object at {at} of the pack: {e}"))?;
    self.next_at = entry.data_offset + used as u64;
    if self.next_at > self.end {
      return Err("the pack is cut short: an object runs into its checksum".into());
    }
    use data::entry::Header::*;
    let base = match entry.header {
      Tree | Blob | Commit | Tag => {
        let kind = entry.header.as_kind().expect("not a delta");
        return self.made(at, kind, bytes).map(Some);
      }
      OfsDelta { base_distance } => Base::At(
        data::entry::Header::verified_base_pack_offset(at, base_distance).ok_or_else(|| format!("a delta at {at} stands on nothing"))?,
      ),
      RefDelta { base_id } => Base::Id(base_id),
    };
    // What the delta makes, by the size it says, before it is made: a base's size and then its own,
    // each seven bits a byte (Git's `patch-delta.c`).
    let made = delta_result_size(&bytes).ok_or_else(|| format!("a delta at {at} of the pack says no size"))?;
    if made > self.limits.object {
      return Err(format!("a delta at {at} makes an object of {made} bytes, larger than {} that an object may be", self.limits.object));
    }
    let known = match base {
      Base::At(base) => self.read_at.contains(&base),
      Base::Id(id) => self.read.contains_key(&id),
    };
    if known {
      self.ready.push_back(at);
    } else {
      self.waiting.entry(base).or_default().push(at);
    }
    Ok(None)
  }

  /// A delta made into the object it says.
  fn delta(&mut self, at: u64) -> Result<Object, String> {
    let entry = self.file.entry(at).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let file = &self.file;
    let read = &self.read;
    let resolve = |id: &gix_hash::oid, _: &mut Vec<u8>| -> gix_error::Result<Option<data::decode::entry::ResolvedBase>> {
      Ok(match read.get(id) {
        Some(&o) => Some(data::decode::entry::ResolvedBase::InPack(file.entry(o)?)),
        None => None,
      })
    };
    let outcome = file.decode_entry(entry, &mut out, &mut self.inflate, &resolve, &mut self.cache).map_err(|e| {
      let said = e.to_string();
      if said.contains("limit") || said.contains("too large") || said.contains("exhaust") {
        format!(
          "a delta at {at} needs more than the {} bytes making a delta may take: its chain's largest object twice, and its chain's deltas",
          self.limits.chain
        )
      } else {
        format!("a delta at {at} of the pack: {said}")
      }
    })?;
    if outcome.object_size > self.limits.object {
      return Err(format!(
        "a delta at {at} makes an object of {} bytes, larger than {} that an object may be",
        outcome.object_size, self.limits.object
      ));
    }
    self.charge(outcome.object_size)?;
    self.made(at, outcome.kind, out)
  }

  /// What a pack unpacks to, counted against what it may.
  fn charge(&mut self, bytes: u64) -> Result<(), String> {
    self.unpacked += bytes;
    if self.unpacked > self.limits.unpacked {
      return Err(format!("the pack unpacks to more than {} bytes", self.limits.unpacked));
    }
    Ok(())
  }

  /// An object read: named, and the deltas that waited for it made ready.
  fn made(&mut self, at: u64, kind: gix_object::Kind, data: Vec<u8>) -> Result<Object, String> {
    let id = gix_object::compute_hash(HASH, kind, &data).map_err(|e| e.to_string())?;
    self.read.insert(id, at);
    self.read_at.insert(at);
    for base in [Base::At(at), Base::Id(id)] {
      if let Some(deltas) = self.waiting.remove(&base) {
        self.ready.extend(deltas);
      }
    }
    Ok(Object { kind, id, data })
  }
}

// --- For the Worker ------------------------------------------------------------------------------

static mut ANSWER: Vec<u8> = Vec::new();
static mut PACK: Vec<u8> = Vec::new();
static mut READING: Option<Reading<'static>> = None;

/// Memory for `len` bytes of input, to be given back with `dealloc`.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
  let mut bytes = Vec::<u8>::with_capacity(len.max(1));
  let at = bytes.as_mut_ptr();
  std::mem::forget(bytes);
  at
}

/// # Safety
/// `at` and `len` are what `alloc` gave and was given.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dealloc(at: *mut u8, len: usize) {
  drop(unsafe { Vec::from_raw_parts(at, 0, len.max(1)) });
}

#[unsafe(no_mangle)]
pub extern "C" fn answer() -> *const u8 {
  unsafe { (*std::ptr::addr_of!(ANSWER)).as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "C" fn answer_len() -> usize {
  unsafe { (*std::ptr::addr_of!(ANSWER)).len() }
}

fn say(bytes: Vec<u8>) {
  unsafe { *std::ptr::addr_of_mut!(ANSWER) = bytes };
}

/// The pack `alloc` gave memory for, `len` bytes, taken to be read; 0, or -1 and why.
///
/// # Safety
/// `at` and `len` are what `alloc` gave and was given, and are not used by the host again.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn open(at: *mut u8, len: usize, object: f64, unpacked: f64, objects: u32, chain: f64) -> i32 {
  unsafe {
    *std::ptr::addr_of_mut!(READING) = None;
    *std::ptr::addr_of_mut!(PACK) = Vec::from_raw_parts(at, len, len.max(1));
    let pack: &'static [u8] = &*std::ptr::addr_of!(PACK);
    match Reading::open(pack, Limits { object: object as u64, unpacked: unpacked as u64, objects, chain: chain as u64 }) {
      Ok(r) => {
        *std::ptr::addr_of_mut!(READING) = Some(r);
        0
      }
      Err(why) => {
        say(why.into_bytes());
        -1
      }
    }
  }
}

/// The next object into the answer: 1, or 0 once the pack is read whole, or -1 and why.
#[unsafe(no_mangle)]
pub extern "C" fn next() -> i32 {
  let reading = unsafe { &mut *std::ptr::addr_of_mut!(READING) };
  let Some(r) = reading.as_mut() else {
    say(b"no pack is open".to_vec());
    return -1;
  };
  match r.next_object() {
    Ok(Some(o)) => {
      let mut out = Vec::with_capacity(21 + o.data.len());
      out.push(match o.kind {
        gix_object::Kind::Commit => 1,
        gix_object::Kind::Tree => 2,
        gix_object::Kind::Blob => 3,
        gix_object::Kind::Tag => 4,
      });
      out.extend_from_slice(o.id.as_bytes());
      out.extend_from_slice(&o.data);
      say(out);
      1
    }
    Ok(None) => {
      unsafe { *std::ptr::addr_of_mut!(UNPACKED) = r.unpacked() };
      *reading = None;
      0
    }
    Err(why) => {
      *reading = None;
      say(why.into_bytes());
      -1
    }
  }
}

/// How many bytes the pack read last unpacked, once it is read whole.
#[unsafe(no_mangle)]
pub extern "C" fn unpacked() -> f64 {
  unsafe { *std::ptr::addr_of!(UNPACKED) as f64 }
}

static mut UNPACKED: u64 = 0;

#[cfg(test)]
mod tests {
  /// A delta starts with the size of its base and the size it makes, seven bits a byte, low first.
  #[test]
  fn a_delta_says_the_size_it_makes_second() {
    assert_eq!(super::delta_result_size(&[0x05, 0x07, 0x90]), Some(7));
    assert_eq!(super::delta_result_size(&[0x80, 0x01, 0xe8, 0x07]), Some(1000));
    assert_eq!(super::delta_result_size(&[0x05]), None);
    assert_eq!(super::delta_result_size(&[0x05, 0x80]), None);
    assert_eq!(super::delta_result_size(&[0x80; 20]), None);
  }
}
