//! nv's union merge for the Worker. The merge and the attribute rule are `src/union.rs` of nv
//! itself, included as they are: one implementation, so that what the server merges is what a
//! sync would have. And nv's line diff, `src/textdiff.rs`, so that the diff the server shows of a
//! pull request is the one `git diff` and `nv git diff` print.
//!
//! The host writes its input into memory it asked for with `alloc`, calls, and reads the answer
//! at `answer()`, `answer_len()` bytes long, before its next call.

#[path = "../../../src/union.rs"]
#[allow(dead_code)]
mod union;

#[path = "../../../src/textdiff.rs"]
#[allow(dead_code)]
mod textdiff;

#[path = "../../../src/renames.rs"]
mod renames;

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

fn slice<'a>(at: *const u8, len: usize) -> &'a [u8] {
  if len == 0 { &[] } else { unsafe { std::slice::from_raw_parts(at, len) } }
}

#[unsafe(no_mangle)]
pub extern "C" fn answer() -> *const u8 {
  unsafe { (*std::ptr::addr_of!(ANSWER)).as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "C" fn answer_len() -> usize {
  unsafe { (*std::ptr::addr_of!(ANSWER)).len() }
}

/// The union merge of three versions of a file; the answer is the merged bytes.
#[unsafe(no_mangle)]
pub extern "C" fn merge_union(base: *const u8, base_len: usize, ours: *const u8, ours_len: usize, theirs: *const u8, theirs_len: usize) -> usize {
  let merged = union::merge_union(slice(base, base_len), slice(ours, ours_len), slice(theirs, theirs_len));
  let len = merged.len();
  unsafe { *std::ptr::addr_of_mut!(ANSWER) = merged };
  len
}

/// Whether the rules give `path` the union merge. `files` is each directory's `.gitattributes`
/// that there is, as frames: a little-endian u32 length and the directory, then one and its
/// content. 1 for union, 0 for not, 2 for files that are not frames.
#[unsafe(no_mangle)]
pub extern "C" fn is_union(path: *const u8, path_len: usize, files: *const u8, files_len: usize) -> u32 {
  asked_of(slice(path, path_len), slice(files, files_len), |found, path| union::is_union(found, path))
}

/// Whether the rules say `path`'s changes are not shown as lines (`-diff`, `binary`), by the same
/// files as `is_union`: 1 for so, 0 for not, 2 for files that are not frames.
#[unsafe(no_mangle)]
pub extern "C" fn diff_unset(path: *const u8, path_len: usize, files: *const u8, files_len: usize) -> u32 {
  asked_of(slice(path, path_len), slice(files, files_len), |found, path| union::diff_unset(found, &union::Beyond::default(), path))
}

/// Frames: each a little-endian u32 length and that many bytes. `None` where they are not.
fn frames(mut rest: &[u8]) -> Option<Vec<&[u8]>> {
  let mut out = Vec::new();
  while !rest.is_empty() {
    let len = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    out.push(rest.get(4..4 + len)?);
    rest = &rest[4 + len..];
  }
  Some(out)
}

/// A question of a path's attributes, `files` each directory's `.gitattributes` there is as
/// frames, the directory and then its content.
fn asked_of(path: &[u8], files: &[u8], ask: impl Fn(&dyn Fn(&[u8]) -> Option<Vec<u8>>, &[u8]) -> bool) -> u32 {
  let Some(frames) = frames(files) else { return 2 };
  if frames.len() % 2 != 0 {
    return 2;
  }
  let pairs: Vec<(&[u8], &[u8])> = frames.chunks(2).map(|pair| (pair[0], pair[1])).collect();
  let found = |dir: &[u8]| pairs.iter().find(|(d, _)| *d == dir).map(|(_, bytes)| bytes.to_vec());
  u32::from(ask(&found, path))
}

/// Which files removed and which added are one file moved, as Git pairs them. `input` is frames:
/// first eight bytes, the little-endian u32 counts of removed and added; then for each removed
/// and then each added, five: its path, its mode (four bytes), what names its content, one byte
/// that is 1 where its attributes say it is not diffed, and its bytes. The answer is the pairs, a
/// little-endian u32 each of the removed one, the added one and the score (of 60,000); the return
/// is how many, or `u32::MAX` for input that is not so framed.
#[unsafe(no_mangle)]
pub extern "C" fn rename_pairs(input: *const u8, input_len: usize) -> u32 {
  let Some(all) = frames(slice(input, input_len)) else { return u32::MAX };
  let Some((counts, sides)) = all.split_first() else { return u32::MAX };
  let ([r0, r1, r2, r3, a0, a1, a2, a3], true) = (<[u8; 8]>::try_from(*counts).unwrap_or_default(), counts.len() == 8) else { return u32::MAX };
  let (removed, added) = (u32::from_le_bytes([r0, r1, r2, r3]) as usize, u32::from_le_bytes([a0, a1, a2, a3]) as usize);
  if removed.checked_add(added).and_then(|n| n.checked_mul(5)) != Some(sides.len()) {
    return u32::MAX;
  }
  let mut moved = Vec::with_capacity(removed + added);
  for side in sides.chunks(5) {
    let (Ok(mode), [binary]) = (<[u8; 4]>::try_from(side[1]), side[3]) else { return u32::MAX };
    moved.push(renames::Moved { path: side[0], mode: u32::from_le_bytes(mode), content: side[2], binary: *binary == 1, bytes: side[4] });
  }
  let pairs = renames::rename_pairs(&moved[..removed], &moved[removed..]);
  let out: Vec<u8> = pairs.iter().flat_map(|&(i, j, score)| [i as u32, j as u32, score]).flat_map(u32::to_le_bytes).collect();
  unsafe { *std::ptr::addr_of_mut!(ANSWER) = out };
  pairs.len() as u32
}

/// The hunks of a unified diff from `a` to `b`, as `git diff` writes them after the `+++` line;
/// the answer is those bytes.
#[unsafe(no_mangle)]
pub extern "C" fn diff_hunks(a: *const u8, a_len: usize, b: *const u8, b_len: usize) -> usize {
  let hunks = textdiff::hunks(slice(a, a_len), slice(b, b_len));
  let len = hunks.len();
  unsafe { *std::ptr::addr_of_mut!(ANSWER) = hunks };
  len
}
