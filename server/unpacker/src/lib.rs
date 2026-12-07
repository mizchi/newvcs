//! What a client sent compressed, read by the Worker: one zstd frame to the bytes it holds.
//!
//! The server never compresses. It reads what a client compressed in order to hash it (a name is
//! worked out, not taken), to merge it, and to hand it to a client that asked for it as it is.
//!
//! The host writes the frame into memory it asked for with `alloc`, calls `unpack`, and reads
//! the answer at `answer()` before its next call. Nothing is believed of the frame: it says how
//! large its content is and how much memory reading it takes, and both are held to what the
//! host allows before a byte is written.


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
  // Before the decoder is given the frame: what it says of itself is held to what was said.
  let (window, size) = header(packed)?;
  if window > WINDOW || size.is_some_and(|size| size != raw as u64) {
    return None;
  }
  // One frame and nothing after it (libzstd reads frames one after another).
  if zstd_safe::find_frame_compressed_size(packed).ok()? != packed.len() {
    return None;
  }
  // Room for exactly what was said: a frame that holds more fails, one that holds less is short.
  let mut reader = zstd_safe::DCtx::try_create()?;
  let mut out = vec![0u8; raw];
  let read = reader.decompress(&mut out[..], packed).ok()?;
  (read == raw).then_some(out)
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

  /// A frame as `tools`' crafted ones: blocks put together by hand, as no encoder would.
  fn block(kind: u32, size: u32, last: bool, payload: &[u8]) -> Vec<u8> {
    let head = u32::from(last) | (kind << 1) | (size << 3);
    [&head.to_le_bytes()[..3], payload].concat()
  }

  fn frame(blocks: &[Vec<u8>], size: Option<u64>, window_log: Option<u8>) -> Vec<u8> {
    let single = window_log.is_none();
    let flag: u8 = match size {
      None => 0,
      Some(n) if single && n < 256 => 0,
      Some(n) if (256..65_536 + 256).contains(&n) => 1,
      Some(n) if n < 1 << 32 => 2,
      Some(_) => 3,
    };
    let mut out = vec![0x28, 0xB5, 0x2F, 0xFD, (flag << 6) | if single { 0x20 } else { 0 }];
    if let Some(log) = window_log {
      out.push((log - 10) << 3);
    }
    match (size, flag) {
      (Some(n), 0) if single => out.push(n as u8),
      (Some(n), 1) => out.extend_from_slice(&((n - 256) as u16).to_le_bytes()),
      (Some(n), 2) => out.extend_from_slice(&(n as u32).to_le_bytes()),
      (Some(n), 3) => out.extend_from_slice(&n.to_le_bytes()),
      _ => {}
    }
    out.extend(blocks.iter().flatten());
    out
  }

  /// What the client's decoder makes of a frame, when it is one frame and holds `raw` bytes.
  fn as_the_client_reads(packed: &[u8], raw: usize) -> Option<Vec<u8>> {
    let one = zstd::zstd_safe::find_frame_compressed_size(packed).ok()? == packed.len();
    let mut out = vec![0u8; raw];
    let mut reader = zstd::bulk::Decompressor::new().ok()?;
    let n = reader.decompress_to_buffer(packed, &mut out[..]).ok()?;
    (one && n == raw).then_some(out)
  }

  /// Round 20: frames a decoder written apart from the client's took, and the client refused: a
  /// block of literals that regenerates more than a block may hold, a block larger than the
  /// frame's window, a block larger than the frame's content. Taken, the ref could not be synced
  /// or cloned by anyone after them.
  #[test]
  fn a_frame_the_client_would_refuse_is_not_taken() {
    let n = 200_000u32;
    let literals = [(((n & 0xf) << 4) | 0b1101) as u8, ((n >> 4) & 0xff) as u8, (n >> 12) as u8, 0x51, 0];
    let big = frame(&[block(2, literals.len() as u32, true, &literals)], Some(u64::from(n)), None);
    let n = 3_000u32;
    let literals = [(((n & 0xf) << 4) | 0b0101) as u8, (n >> 4) as u8, 0x5a, 0];
    let window = frame(&[block(2, literals.len() as u32, true, &literals)], Some(u64::from(n)), Some(10));
    let text = b"hello world, this is it";
    let small = frame(&[block(2, text.len() as u32 + 2, true, &[&[(text.len() as u8) << 3], &text[..], &[0]].concat())], Some(text.len() as u64), None);
    for (packed, raw) in [(big, 200_000), (window, 3_000), (small, text.len())] {
      assert!(as_the_client_reads(&packed, raw).is_none());
      assert!(content(&packed, raw).is_none());
    }
  }

  /// Random frames of raw, RLE and literal-only blocks, made by hand: whatever is taken is what
  /// the client reads, and as the same bytes.
  #[test]
  fn what_is_taken_is_what_the_client_reads() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = move |below: u64| {
      seed ^= seed << 13;
      seed ^= seed >> 7;
      seed ^= seed << 17;
      seed % below
    };
    let sizes = [0u32, 1, 5, 31, 32, 100, 1023, 1024, 1025, 3000, 4096, 70_000, 131_072, 131_073, 140_000];
    let literals_head = |kind: u8, n: u32, short: bool| -> Vec<u8> {
      if n < 32 && short {
        vec![((n as u8) << 3) | kind]
      } else if n < 4096 {
        vec![(((n & 0xf) << 4) as u8) | 0b0100 | kind, (n >> 4) as u8]
      } else {
        vec![(((n & 0xf) << 4) as u8) | 0b1100 | kind, ((n >> 4) & 0xff) as u8, (n >> 12) as u8]
      }
    };
    let (mut taken, mut refused) = (0, 0);
    for _ in 0..3_000 {
      let count = 1 + next(3);
      let (mut blocks, mut bytes) = (Vec::new(), Vec::new());
      for k in 0..count {
        let last = k == count - 1;
        let n = sizes[next(sizes.len() as u64) as usize];
        let byte = next(256) as u8;
        match next(4) {
          0 => {
            let data: Vec<u8> = (0..n).map(|i| (i as u8).wrapping_mul(byte)).collect();
            blocks.push(block(0, n, last, &data));
            bytes.extend(data);
          }
          1 => {
            blocks.push(block(1, n, last, &[byte]));
            bytes.extend(std::iter::repeat_n(byte, n as usize));
          }
          2 => {
            let body = [literals_head(1, n, next(2) == 0), vec![byte, 0]].concat();
            blocks.push(block(2, body.len() as u32, last, &body));
            bytes.extend(std::iter::repeat_n(byte, n as usize));
          }
          _ => {
            let n = n.min(5_000);
            let data: Vec<u8> = (0..n).map(|i| (i as u8) ^ byte).collect();
            let body = [literals_head(0, n, next(2) == 0), data.clone(), vec![0]].concat();
            blocks.push(block(2, body.len() as u32, last, &body));
            bytes.extend(data);
          }
        }
      }
      let window_log = (next(5) < 2).then(|| [10u8, 11, 12, 14, 17, 20, 24][next(7) as usize]);
      let size = (window_log.is_none() || next(10) < 7).then_some(bytes.len() as u64);
      let packed = frame(&blocks, size, window_log);
      let ours = content(&packed, bytes.len());
      let theirs = as_the_client_reads(&packed, bytes.len());
      assert!(ours == theirs, "taken {}, read {}: a frame of {} blocks, window {window_log:?}, size said {size:?}", ours.is_some(), theirs.is_some(), count);
      if let Some(read) = ours {
        assert_eq!(read, bytes);
        taken += 1;
      } else {
        refused += 1;
      }
    }
    assert!(taken > 300 && refused > 300, "{taken} taken, {refused} refused");
  }
}
