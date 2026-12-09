//! Line differences, written the way `git diff` writes them.
//!
//! Which lines changed is Git's answer (`changed`): where several shortest edit scripts exist,
//! the one Git's default heuristics choose. Hunks carry three lines of context, hunks whose
//! context would touch are one hunk, and each header names the nearest line above that starts
//! like a definition.

/// The lines of `bytes`, each with its line ending if it has one.
pub fn lines(bytes: &[u8]) -> Vec<&[u8]> {
  // Found with `memchr`: a blame splits every version of a file it passes through.
  bstr::ByteSlice::lines_with_terminator(bytes).collect()
}

/// Which lines of `a` are removed and which of `b` are added to turn one into the other, as Git
/// 2.43 chooses them by default: a shortest edit script by Myers' algorithm, then each run of lines
/// that could sit in several places put where Git's indentation heuristic puts it
/// (`xdl_change_compact`). Both are gitoxide's (`imara-diff`), given the whole of both files: the
/// heuristic looks at lines on either side of a run, those both files start or end with included,
/// and placed with less than that it chose other lines than Git (mizchi/newvcs#60).
pub fn changed(a: &[&[u8]], b: &[&[u8]]) -> (Vec<bool>, Vec<bool>) {
  // A file that is new, or gone, is all difference.
  if a.is_empty() || b.is_empty() {
    return (vec![true; a.len()], vec![true; b.len()]);
  }
  let mut input = imara_diff::InternedInput::default();
  input.update_before(a.iter().copied());
  input.update_after(b.iter().copied());
  let mut diff = imara_diff::Diff::compute(imara_diff::Algorithm::Myers, &input);
  diff.postprocess_lines(&input);
  ((0..a.len() as u32).map(|at| diff.is_removed(at)).collect(), (0..b.len() as u32).map(|at| diff.is_added(at)).collect())
}

/// `changed`, as Git finds it for a diff written with no lines of context (`blame`'s): before it
/// compares, Git leaves out what both end with, in blocks of 1,024 bytes, from the first line
/// that starts after the last block's first byte (`trim_common_tail`, `xdiff-interface.c`). What
/// it leaves out is unchanged, and a run of lines that could sit in several places is placed
/// without looking at it. `a` and `b` are the bytes, `al` and `bl` their `lines`.
pub fn changed_without_context(a: &[u8], al: &[&[u8]], b: &[u8], bl: &[&[u8]]) -> (Vec<bool>, Vec<bool>) {
  const BLOCK: usize = 1024;
  let smaller = a.len().min(b.len());
  let mut trimmed = 0;
  while BLOCK + trimmed <= smaller && a[a.len() - trimmed - BLOCK..a.len() - trimmed] == b[b.len() - trimmed - BLOCK..b.len() - trimmed] {
    trimmed += BLOCK;
  }
  let from = a.len() - trimmed;
  let recovered = match memchr_newline(&a[from..]) {
    Some(at) => at + 1,
    None => trimmed,
  };
  // What is left out starts a line, and is the same whole lines on both sides.
  let tail = lines(&a[a.len() - (trimmed - recovered)..]).len();
  let (mut removed, mut added) = changed(&al[..al.len() - tail], &bl[..bl.len() - tail]);
  removed.resize(al.len(), false);
  added.resize(bl.len(), false);
  (removed, added)
}

fn memchr_newline(bytes: &[u8]) -> Option<usize> {
  bstr::ByteSlice::find_byte(bytes, b'\n')
}

const CONTEXT: usize = 3;

/// `(removed lines, added lines)`.
pub fn counts(a: &[u8], b: &[u8]) -> (usize, usize) {
  let (removed, added) = changed(&lines(a), &lines(b));
  (removed.iter().filter(|r| **r).count(), added.iter().filter(|r| **r).count())
}

/// The hunks of a unified diff from `a` to `b`: everything after the `+++` line.
pub fn hunks(a: &[u8], b: &[u8]) -> Vec<u8> {
  hunks_with(a, b, CONTEXT, 0)
}

/// The same with `context` lines of context, and hunks joined where no more than `between`
/// unchanged lines beyond two contexts part them (Git's `diff.context` and
/// `diff.interHunkContext`).
pub fn hunks_with(a: &[u8], b: &[u8], context: usize, between: usize) -> Vec<u8> {
  let (al, bl) = (lines(a), lines(b));
  let (removed, added) = changed(&al, &bl);
  // The two files walked together: `(kind, index in a, index in b)`.
  let mut rows: Vec<(u8, usize, usize)> = Vec::new();
  let (mut i, mut j) = (0, 0);
  while i < al.len() || j < bl.len() {
    if i < al.len() && removed[i] {
      rows.push((b'-', i, j));
      i += 1;
    } else if j < bl.len() && added[j] {
      rows.push((b'+', i, j));
      j += 1;
    } else {
      rows.push((b' ', i, j));
      i += 1;
      j += 1;
    }
  }
  let mut out = Vec::new();
  let mut at = 0;
  while let Some(first) = rows[at..].iter().position(|r| r.0 != b' ').map(|p| p + at) {
    // A hunk runs until more unchanged lines follow a change than two contexts hold.
    let mut last = first;
    let mut k = first + 1;
    while k < rows.len() && k - last <= 2 * context + between + 1 {
      if rows[k].0 != b' ' {
        last = k;
      }
      k += 1;
    }
    let (from, to) = (first.saturating_sub(context), (last + 1 + context).min(rows.len()));
    let hunk = &rows[from..to];
    let old_count = hunk.iter().filter(|r| r.0 != b'+').count();
    let new_count = hunk.iter().filter(|r| r.0 != b'-').count();
    let range = |start: usize, count: usize| match count {
      // An empty range is named by the line before it.
      0 => format!("{start},0"),
      1 => format!("{}", start + 1),
      _ => format!("{},{count}", start + 1),
    };
    out.extend_from_slice(format!("@@ -{} +{} @@", range(hunk[0].1, old_count), range(hunk[0].2, new_count)).as_bytes());
    // The nearest line above the hunk that starts like the beginning of something.
    let heading = al[..hunk[0].1].iter().rev().find(|l| l.first().is_some_and(|&c| c.is_ascii_alphabetic() || c == b'_' || c == b'$'));
    if let Some(line) = heading {
      let text = line.strip_suffix(b"\n").unwrap_or(line);
      let text = &text[..text.len().min(80)];
      out.push(b' ');
      out.extend_from_slice(text.trim_ascii_end());
    }
    out.push(b'\n');
    for &(kind, i, j) in hunk {
      let line = if kind == b'+' { bl[j] } else { al[i] };
      out.push(kind);
      out.extend_from_slice(line);
      if !line.ends_with(b"\n") {
        out.extend_from_slice(b"\n\\ No newline at end of file\n");
      }
    }
    at = to;
    if rows[to..].iter().all(|r| r.0 == b' ') {
      break;
    }
  }
  out
}

/// Git's full score for two contents being one file that changed.
pub const SAME: u32 = 60_000;
/// From this score up, Git calls a removed file and an added file a rename.
pub const RENAME: u32 = 30_000;

/// A content cut into spans as Git cuts it when it looks for renames (a line, or 64 bytes of
/// one), each as Git's hash of it and its length, in the order of the hashes, the lengths of one
/// hash added up. Two spans of one hash are one span to Git, and so they are here. What follows
/// the last line feed, under 64 bytes, is a span as well, as Git 2.56 counts it (2.43 did not:
/// a rename it scored 72% is 79% to 2.56, which macOS CI runs).
///
/// `binary`: the attributes say the file is not diffed (`-diff`, `binary`). Git then cuts it as
/// it cuts bytes that are not text, carriage returns and all, whatever it holds.
pub fn spans(bytes: &[u8], binary_by_attributes: bool) -> Vec<(u32, u32)> {
  let text = !binary_by_attributes && !binary(bytes);
  let mut all: Vec<(u32, u32)> = Vec::new();
  let (mut first, mut second, mut length) = (0u32, 0u32, 0u32);
  for (i, &b) in bytes.iter().enumerate() {
    // A carriage return before a line feed is not part of a text line.
    if text && b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
      continue;
    }
    let was = first;
    first = ((first << 7) ^ (second >> 25)).wrapping_add(b as u32);
    second = (second << 7) ^ (was >> 25);
    length += 1;
    if length < 64 && b != b'\n' {
      continue;
    }
    all.push((first.wrapping_add(second.wrapping_mul(0x61)) % 107_927, length));
    (first, second, length) = (0, 0, 0);
  }
  if length > 0 {
    all.push((first.wrapping_add(second.wrapping_mul(0x61)) % 107_927, length));
  }
  all.sort_unstable_by_key(|span| span.0);
  all.dedup_by(|later, kept| {
    let same = later.0 == kept.0;
    if same {
      kept.1 = kept.1.saturating_add(later.1);
    }
    same
  });
  all
}

/// Whether two contents of these sizes can reach `least`, whatever they hold.
pub fn sizes_allow(from: usize, to: usize, least: u32) -> bool {
  let (larger, smaller) = (from.max(to) as u64, from.min(to) as u64);
  larger * (SAME - least) as u64 >= (larger - smaller) * SAME as u64
}

/// Git's score for `from` having become `to`, from their spans and sizes: the bytes of `from`'s
/// spans that `to` has too, over the larger of the two sizes.
pub fn score(from: &[(u32, u32)], to: &[(u32, u32)], from_size: usize, to_size: usize) -> u32 {
  if to_size == 0 {
    return 0;
  }
  let (mut copied, mut at) = (0u64, 0);
  for (hash, length) in from {
    while at < to.len() && to[at].0 < *hash {
      at += 1;
    }
    if at < to.len() && to[at].0 == *hash {
      copied += (*length).min(to[at].1) as u64;
      at += 1;
    }
  }
  (copied * SAME as u64 / from_size.max(to_size) as u64) as u32
}

/// How much of `from` is still in `to`, the way Git estimates it when it looks for renames.
pub fn similarity(from: &[u8], to: &[u8]) -> u32 {
  if from.is_empty() && to.is_empty() {
    return SAME;
  }
  // Too different in size to reach the threshold whatever they hold.
  if !sizes_allow(from.len(), to.len(), RENAME) {
    return 0;
  }
  score(&spans(from, false), &spans(to, false), from.len(), to.len())
}

/// Content Git would not show a text diff for.
pub fn binary(bytes: &[u8]) -> bool {
  bytes[..bytes.len().min(8000)].contains(&0)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).unwrap()
  }

  /// Applying what `changed` says to `a` gives `b`.
  fn applies(a: &str, b: &str) {
    let (al, bl) = (lines(a.as_bytes()), lines(b.as_bytes()));
    let (removed, added) = changed(&al, &bl);
    let kept: Vec<&[u8]> = al.iter().zip(&removed).filter(|(_, r)| !**r).map(|(l, _)| *l).collect();
    let same: Vec<&[u8]> = bl.iter().zip(&added).filter(|(_, r)| !**r).map(|(l, _)| *l).collect();
    assert_eq!(kept, same, "{a:?} -> {b:?}");
  }

  #[test]
  fn what_is_marked_turns_one_text_into_the_other() {
    let cases = ["", "a\n", "a\nb\nc\n", "a\nx\nc\n", "x\na\nb\nc\ny\n", "c\nb\na\n", "a\na\na\n", "a\nb\na\nb\na\n", "no newline"];
    for a in cases {
      for b in cases {
        applies(a, b);
      }
    }
    // And no more is marked than has to be.
    assert_eq!(counts(b"a\nb\nc\nd\n", b"a\nc\nd\ne\n"), (1, 1));
    assert_eq!(counts(b"same\n", b"same\n"), (0, 0));
  }

  #[test]
  fn a_change_in_the_middle_is_one_hunk_with_context_and_a_heading() {
    let a =
      "import os\n\ndef first(x):\n    return x + 1\n\ndef second(x):\n    y = x * 2\n    return y\n\ndef third(x):\n    return x - 1\n";
    let b = a.replace("x * 2", "x * 3");
    assert_eq!(
      text(hunks(a.as_bytes(), b.as_bytes())),
      "@@ -4,7 +4,7 @@ def first(x):\n     return x + 1\n \n def second(x):\n-    y = x * 2\n+    y = x * 3\n     return y\n \n def third(x):\n"
    );
  }

  #[test]
  fn appended_lines_new_files_and_missing_newlines() {
    assert_eq!(text(hunks(b"one\ntwo\nthree\n", b"one\ntwo\nthree\nfour\n")), "@@ -1,3 +1,4 @@\n one\n two\n three\n+four\n");
    assert_eq!(text(hunks(b"", b"new\n")), "@@ -0,0 +1 @@\n+new\n");
    assert_eq!(text(hunks(b"gone\nboth\n", b"")), "@@ -1,2 +0,0 @@\n-gone\n-both\n");
    assert_eq!(
      text(hunks(b"end", b"end, changed")),
      "@@ -1 +1 @@\n-end\n\\ No newline at end of file\n+end, changed\n\\ No newline at end of file\n"
    );
    // A line added after an identical one is reported as the later of the two.
    assert_eq!(text(hunks(b"a\nx\nb\n", b"a\nx\nx\nb\n")), "@@ -1,3 +1,4 @@\n a\n x\n+x\n b\n");
  }

  #[test]
  fn similarity_is_the_share_of_the_old_content_still_there() {
    assert_eq!(similarity(b"same\n", b"same\n"), SAME);
    // One line of two survives: half of the larger size.
    assert_eq!(similarity(b"fn a() {}\n", b"fn a() {}\nfn b() {}\n"), SAME / 2);
    assert_eq!(similarity(b"one\ntwo\n", b"three\nfour\n"), 0);
    // A tenth the size cannot be a rename, without looking inside.
    assert_eq!(similarity(b"x\n", &b"x\n".repeat(10)), 0);
    assert!(similarity(b"a\r\nb\r\n", b"a\nb\n") >= RENAME);
    // The order of lines is nothing to the score, and the hash of a span is Git's.
    assert_eq!(spans(b"one\ntwo\n", false), spans(b"two\none\n", false));
    assert_eq!(spans(b"a\n", false), vec![(12_426, 2)]);
    // Not diffed, by its attributes: cut as bytes, the carriage return kept.
    assert_eq!(spans(b"a\r\n", false), spans(b"a\n", false));
    assert_ne!(spans(b"a\r\n", true), spans(b"a\n", true));
  }

  #[test]
  fn a_last_line_without_a_line_feed_is_a_span_as_git_2_56_counts_it() {
    // The scores macOS CI's Git 2.56 gave these renames (case 122); 2.43 gave 72% to the first.
    let percent = |a: &[u8], b: &[u8]| similarity(a, b) * 100 / SAME;
    assert_eq!(
      percent(
        b"line 1 of r\nline 2 of r\nline 3 of r\nline 4 of r\nline 5 of r",
        b"LINE 1 of r\nline 2 of r\nline 3 of r\nline 4 of r\nline 5 of r"
      ),
      79
    );
    assert_eq!(percent(b"X\nthe same last line, long enough to matter", b"Y\nthe same last line, long enough to matter"), 95);
  }

  #[test]
  fn changes_far_apart_are_separate_hunks_and_near_ones_are_one() {
    let a: String = (1..=30).map(|i| format!("line {i}\n")).collect();
    let far = a.replace("line 3\n", "LINE 3\n").replace("line 25\n", "LINE 25\n");
    assert_eq!(text(hunks(a.as_bytes(), far.as_bytes())).matches("@@ -").count(), 2);
    let near = a.replace("line 3\n", "LINE 3\n").replace("line 10\n", "LINE 10\n");
    assert_eq!(text(hunks(a.as_bytes(), near.as_bytes())).matches("@@ -").count(), 1);
    let apart = a.replace("line 3\n", "LINE 3\n").replace("line 11\n", "LINE 11\n");
    assert_eq!(text(hunks(a.as_bytes(), apart.as_bytes())).matches("@@ -").count(), 2);
  }

  #[test]
  fn a_long_text_is_compared_without_remembering_every_step() {
    // New, and gone: every line, and no search.
    let long: Vec<u8> = (0..200_000).flat_map(|i| format!("line {i}\n").into_bytes()).collect();
    assert_eq!(counts(b"", &long), (0, 200_000));
    assert_eq!(counts(&long, b""), (200_000, 0));
    // Two long texts that share every other line.
    let other: Vec<u8> =
      (0..60_000).flat_map(|i| if i % 2 == 0 { format!("line {i}\n") } else { format!("other {i}\n") }.into_bytes()).collect();
    let first: Vec<u8> = (0..60_000).flat_map(|i| format!("line {i}\n").into_bytes()).collect();
    assert_eq!(counts(&first, &other), (30_000, 30_000));
  }
}
