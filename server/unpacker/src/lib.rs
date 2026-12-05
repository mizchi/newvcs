//! What a client sent compressed, read by the Worker: one zstd frame to the bytes it holds.
//!
//! The server never compresses. It reads what a client compressed in order to hash it (a name is
//! worked out, not taken), to merge it, and to hand it to a client that asked for it as it is.
//!
//! The host writes the frame into memory it asked for with `alloc`, calls `unpack`, and reads
//! the answer at `answer()` before its next call. Nothing is believed of the frame: it says how
//! large its content is and how much memory reading it takes, and both are held to what the
//! host allows before a byte is written.

use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
use ruzstd::io::Read;

static mut ANSWER: Vec<u8> = Vec::new();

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

/// The content of the one zstd frame at `at`, which is exactly `raw` bytes: 1 if it is, and the
/// answer is the content. 0 for anything else: bytes that are no frame, a frame that holds more
/// or less than `raw`, bytes after the frame, a frame that needs a dictionary or carries a checksum,
/// a frame that asks for a window of more than 16 MB.
#[unsafe(no_mangle)]
pub extern "C" fn unpack(at: *const u8, len: usize, raw: usize) -> u32 {
  let packed: &[u8] = if len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(at, len) } };
  match content(packed, raw) {
    Some(bytes) => {
      unsafe { *std::ptr::addr_of_mut!(ANSWER) = bytes };
      1
    }
    None => {
      unsafe { *std::ptr::addr_of_mut!(ANSWER) = Vec::new() };
      0
    }
  }
}

/// How much memory a frame may ask for before it has given anything: what it says its window is.
const WINDOW: u64 = 16 << 20;

/// What the frame's own header says of it: `(window, content size if said)`. `None` for bytes
/// that are no header of a frame this server reads: one that needs a dictionary is not.
fn header(packed: &[u8]) -> Option<(u64, Option<u64>)> {
  let rest = packed.strip_prefix(&[0x28, 0xB5, 0x2F, 0xFD])?;
  let (&said, rest) = rest.split_first()?;
  let (size_flag, single, reserved, dictionary) = (said >> 6, said & 0x20 != 0, said & 0x08 != 0, said & 0x03);
  // A checksum of the content is not read here (the decoder does not check one), and a client
  // never makes one: the content's name is its checksum. Taken unchecked, a wrong one was handed
  // to every client, which refused it (round 15).
  let checksum = said & 0x04 != 0;
  if reserved || dictionary != 0 || checksum {
    return None;
  }
  let (window, rest) = if single {
    (None, rest)
  } else {
    let (&w, rest) = rest.split_first()?;
    let base = 1u64 << (10 + (w >> 3));
    (Some(base + (base / 8) * u64::from(w & 7)), rest)
  };
  let width = match size_flag {
    0 if single => 1,
    0 => 0,
    1 => 2,
    2 => 4,
    _ => 8,
  };
  let field = rest.get(..width)?;
  let mut le = [0u8; 8];
  le[..width].copy_from_slice(field);
  let size = (width > 0).then(|| u64::from_le_bytes(le) + if width == 2 { 256 } else { 0 });
  Some((window.or(size)?, size))
}

fn content(packed: &[u8], raw: usize) -> Option<Vec<u8>> {
  // Before the decoder is given the frame: it makes room for the window as soon as it reads it.
  let (window, size) = header(packed)?;
  if window > WINDOW || size.is_some_and(|size| size != raw as u64) {
    return None;
  }
  let mut source = packed;
  let mut decoder = FrameDecoder::new();
  decoder.reset(&mut source).ok()?;
  let mut out = vec![0u8; raw];
  let mut filled = 0;
  loop {
    if !decoder.is_finished() {
      decoder.decode_blocks(&mut source, BlockDecodingStrategy::UptoBytes(1 << 16)).ok()?;
    }
    filled += decoder.read(&mut out[filled..]).ok()?;
    // More in the frame than it was said to hold.
    if filled == raw && decoder.can_collect() > 0 {
      return None;
    }
    if decoder.is_finished() && decoder.can_collect() == 0 {
      break;
    }
  }
  (filled == raw && source.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
  use super::content;

  #[test]
  fn a_frame_is_read_only_as_what_it_was_said_to_be() {
    let text: Vec<u8> = (0..40_000u32).flat_map(|i| format!("line {} of a file\n", i % 700).into_bytes()).collect();
    for bytes in [&b""[..], b"a", &text[..], &vec![0u8; 3 << 20][..]] {
      for level in [1, 3, 19] {
        let packed = zstd::bulk::compress(bytes, level).unwrap();
        assert_eq!(content(&packed, bytes.len()).as_deref(), Some(bytes));
        // Not as longer, not as shorter, not with anything after it, not cut short.
        assert_eq!(content(&packed, bytes.len() + 1), None);
        if !bytes.is_empty() {
          assert_eq!(content(&packed, bytes.len() - 1), None);
          assert_eq!(content(&packed[..packed.len() - 1], bytes.len()), None);
        }
        assert_eq!(content(&[&packed[..], b"x"].concat(), bytes.len()), None);
      }
    }
    assert_eq!(content(b"", 0), None);
    assert_eq!(content(b"not a frame at all", 5), None);
  }

  /// A frame that carries a checksum of its content: the client never makes one (the content's
  /// name is its checksum), and one that is wrong is refused by every client. Round 15: the
  /// server took a frame whose checksum was wrong, and no client could clone the ref after it.
  #[test]
  fn a_frame_with_a_checksum_is_not_taken() {
    let bytes = b"hello".to_vec();
    let mut packer = zstd::bulk::Compressor::new(3).unwrap();
    packer.set_parameter(zstd::zstd_safe::CParameter::ChecksumFlag(true)).unwrap();
    let mut packed = packer.compress(&bytes).unwrap();
    let last = packed.len() - 1;
    packed[last] ^= 0xff;
    assert_eq!(content(&packed, bytes.len()), None);
    packed[last] ^= 0xff;
    assert_eq!(content(&packed, bytes.len()), None);
    assert_eq!(content(&zstd::bulk::compress(&bytes, 3).unwrap(), bytes.len()).as_deref(), Some(&bytes[..]));
  }

  /// A frame made as a stream says no size, and may say any window. Nothing is believed of it.
  #[test]
  fn a_frame_that_says_nothing_of_its_size_is_held_to_what_was_said_of_it() {
    use std::io::Write;
    let bytes = vec![7u8; 5 << 20];
    let stream = |window: u32| {
      let mut encoder = zstd::stream::Encoder::new(Vec::new(), 3).unwrap();
      encoder.set_parameter(zstd::zstd_safe::CParameter::WindowLog(window)).unwrap();
      encoder.write_all(&bytes).unwrap();
      encoder.finish().unwrap()
    };
    let packed = stream(20);
    assert_eq!(content(&packed, bytes.len()).as_deref(), Some(&bytes[..]));
    // Five megabytes from a few hundred bytes, said to be one byte, or a megabyte: refused, and
    // early. (The whole of it is never made: `out` is as large as was said.)
    assert!(packed.len() < 2_000);
    assert_eq!(content(&packed, 1), None);
    assert_eq!(content(&packed, 1 << 20), None);
    assert_eq!(content(&packed, bytes.len() + 1), None);
    // A window of 128 MB is memory asked for before anything is given: refused unread.
    assert_eq!(content(&stream(27), bytes.len()), None);
  }
}
