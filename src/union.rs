//! Git's three-way merge of a text file, and the `.gitattributes` rule that asks for `union`,
//! as functions of bytes alone. This file is compiled into nv and, as it is, into the server's
//! WebAssembly (`server/merger`), so that a list the server merges is byte for byte the list
//! `nv sync` would have made. It may use nothing of nv's.

use bstr::ByteSlice;
use gix_attributes::StateRef;
use gix_glob::pattern::Case;
use gix_glob::wildmatch::Mode;

/// Git's three-way merge of a text file, by gitoxide. `false` when the two sides changed the
/// same lines: the text then holds both, between Git's markers. With `union` (`merge=union`),
/// it holds both without markers, ours first, and is merged.
pub fn merge_text(base: &[u8], ours: &[u8], theirs: &[u8], our_name: &str, their_name: &str, how: Text) -> (Vec<u8>, bool) {
  use gix_merge::blob::{Resolution, builtin_driver::text};
  let mut merged = Vec::new();
  let mut input = imara_diff::InternedInput::default();
  let labels = text::Labels { ancestor: None, current: Some(our_name.into()), other: Some(their_name.into()) };
  let mut options = text::Options::default();
  match how {
    Text::Union => options.conflict = text::Conflict::ResolveWithUnion,
    Text::Marked(size) => {
      if let text::Conflict::Keep { marker_size, .. } = &mut options.conflict
        && let Some(size) = std::num::NonZeroU8::new(size.min(MARKER_AT_MOST) as u8)
      {
        *marker_size = size;
      }
    }
  }
  let how = text(&mut merged, &mut input, labels, ours, base, theirs, options);
  (merged, how != Resolution::Conflict)
}

/// What a text merge does with lines both sides changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Text {
  /// Both sides' lines, ours first, and merged (`merge=union`).
  Union,
  /// Both between markers of this length, and not merged.
  Marked(usize),
}

/// The length of Git's conflict markers where no attribute gives another.
pub const MARKER: usize = 7;
/// The longest marker written: what the merge borrowed from gitoxide counts in.
pub const MARKER_AT_MOST: usize = 255;

/// The union merge of a file, as a sync makes it: the names on markers do not matter, since
/// there are none.
pub fn merge_union(base: &[u8], ours: &[u8], theirs: &[u8]) -> Vec<u8> {
  merge_text(base, ours, theirs, "yours", "theirs", Text::Union).0
}

/// What `.gitattributes` says of how a path is merged: Git's `merge` attribute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Merge {
  /// Unspecified, `merge` set or `merge=text`: the three-way text merge.
  Text,
  /// `merge=union`: both sides' lines, without markers.
  Union,
  /// `-merge`, `merge=binary` or `binary`: not merged.
  Binary,
  /// `merge=<name>`: the driver the configuration names `merge.<name>.driver`.
  Driver(String),
}

/// Whether `.gitattributes` gives a path Git's `union` merge, by the files of the tree and no
/// other: what the server can read, and so what a push may state. `attributes(dir)` is the content of
/// the `.gitattributes` in that directory (`b""` for the top), if there is one. The file's own
/// directory first, the top last; in a file, the last line first; the first rule that matches
/// and says anything of `merge` decides, and `binary` says `-merge`.
pub fn is_union(attributes: impl FnMut(&[u8]) -> Option<Vec<u8>>, path: &[u8]) -> bool {
  merge_of(attributes, &Beyond::default(), path) == Merge::Union
}

/// What a line sets an attribute to: set, `-`, `!`, or a value.
#[derive(Clone)]
enum State {
  Set,
  Unset,
  Unspecified,
  Value(String),
}

impl State {
  fn of(state: &StateRef<'_>) -> State {
    match state {
      StateRef::Set => State::Set,
      StateRef::Unset => State::Unset,
      StateRef::Unspecified => State::Unspecified,
      StateRef::Value(value) => State::Value(value.as_bstr().to_str_lossy().into_owned()),
    }
  }
}

/// What the attribute `want` is, where filling this attribute fills it: Git fills an attribute
/// once, from the line of highest priority that names it, and a macro filled as set fills its own
/// attributes that are not filled yet, in its turn (second pass of the thirteenth round: `*.txt m`
/// then `f.txt -m` left `m` unset, and `merge` unspecified, where nv took the earlier line's union).
fn fill(
  name: &str,
  state: &State,
  macros: &[(String, Vec<(String, State)>)],
  filled: &mut std::collections::HashSet<String>,
  depth: usize,
  want: &str,
) -> Option<State> {
  if !filled.insert(name.to_string()) {
    return None;
  }
  if name == want {
    return Some(state.clone());
  }
  if !matches!(state, State::Set) || depth >= 8 {
    return None;
  }
  // `binary` is Git's own macro: `-diff -merge -text`.
  let builtin = [("diff".to_string(), State::Unset), ("merge".to_string(), State::Unset), ("text".to_string(), State::Unset)];
  let said: &[(String, State)] = match macros.iter().rev().find(|(m, _)| m == name) {
    Some((_, said)) => said,
    None if name == "binary" => &builtin,
    None => return None,
  };
  said.iter().rev().find_map(|(n, s)| fill(n, s, macros, filled, depth + 1, want))
}

/// An attributes file as Git reads one from disk (`attr.c`, Git 2.43): a line of 2,048 bytes or
/// more, its line ending not counted, is ignored, and so is a file of 100 MB or more.
pub fn as_git_reads(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
  const LINE: usize = 2_048;
  if bytes.len() >= 100 << 20 {
    return std::borrow::Cow::Borrowed(&[]);
  }
  let long = |line: &[u8]| line.strip_suffix(b"\r").unwrap_or(line).len() >= LINE;
  if !bytes.split(|&b| b == b'\n').any(long) {
    return std::borrow::Cow::Borrowed(bytes);
  }
  let mut out = Vec::with_capacity(bytes.len());
  for line in bytes.split(|&b| b == b'\n').filter(|line| !long(line)) {
    out.extend_from_slice(line);
    out.push(b'\n');
  }
  std::borrow::Cow::Owned(out)
}

/// The macros the top `.gitattributes` defines (`[attr]<name> <attributes>`): Git takes them from
/// there and from no other file of the tree.
fn macros_of(top: &[u8]) -> Vec<(String, Vec<(String, State)>)> {
  let mut out = Vec::new();
  for (kind, assignments, _) in gix_attributes::parse(&as_git_reads(top)).flatten() {
    let gix_attributes::parse::Kind::Macro(name) = kind else { continue };
    let said = assignments.flatten().map(|a| (a.name.as_str().to_string(), State::of(&a.state))).collect();
    out.push((name.as_str().to_string(), said));
  }
  out
}

/// The `merge` attribute of a path, as `is_union` reads it: the lines that match it from the
/// nearest file to the top, each file's from its last line up, each line's from its last
/// attribute back, as Git fills them; `Text` where none says anything of `merge`.
pub fn merge_of(attributes: impl FnMut(&[u8]) -> Option<Vec<u8>>, beyond: &Beyond, path: &[u8]) -> Merge {
  match state_of(attributes, beyond, path, "merge") {
    Some(State::Value(value)) => match value.as_str() {
      "union" => Merge::Union,
      "text" => Merge::Text,
      "binary" => Merge::Binary,
      name => Merge::Driver(name.to_string()),
    },
    Some(State::Unset) => Merge::Binary,
    Some(State::Set | State::Unspecified) | None => Merge::Text,
  }
}

/// How long the conflict markers of a path are: Git's attribute `conflict-marker-size`, read as
/// Git reads it. A value that is not a whole number above zero is the usual seven (a newer Git
/// says so of `3x`, where Git 2.43 read the 3: nv does as the newer), and a marker is
/// `MARKER_AT_MOST` at most.
pub fn marker_size_of(attributes: impl FnMut(&[u8]) -> Option<Vec<u8>>, beyond: &Beyond, path: &[u8]) -> usize {
  match state_of(attributes, beyond, path, "conflict-marker-size") {
    Some(State::Value(value)) => match value.parse::<i32>() {
      Ok(size) if size > 0 => (size as usize).min(MARKER_AT_MOST),
      _ => MARKER,
    },
    _ => MARKER,
  }
}

/// The filter `.gitattributes` names for a path (`filter=<name>`), read as `merge_of` reads
/// `merge`. Set without a name, unset or unspecified is no filter, as to Git.
pub fn filter_of(attributes: impl FnMut(&[u8]) -> Option<Vec<u8>>, beyond: &Beyond, path: &[u8]) -> Option<String> {
  match state_of(attributes, beyond, path, "filter") {
    Some(State::Value(name)) => Some(name),
    _ => None,
  }
}

/// Whether the attributes of a path say its changes are not shown as lines: `-diff`, or Git's own
/// `binary` (`-diff -merge -text`). A driver named by `diff=<name>` is not looked up: it is text.
pub fn diff_unset(attributes: impl FnMut(&[u8]) -> Option<Vec<u8>>, beyond: &Beyond, path: &[u8]) -> bool {
  matches!(state_of(attributes, beyond, path, "diff"), Some(State::Unset))
}

/// The driver `diff=<name>` names for a path, if any.
pub fn diff_driver_of(attributes: impl FnMut(&[u8]) -> Option<Vec<u8>>, beyond: &Beyond, path: &[u8]) -> Option<String> {
  match state_of(attributes, beyond, path, "diff") {
    Some(State::Value(name)) => Some(name),
    _ => None,
  }
}

/// What the attribute files say `want` is for a path; `None` where no line that matches the path
/// says anything of it.
fn state_of(mut attributes: impl FnMut(&[u8]) -> Option<Vec<u8>>, beyond: &Beyond, path: &[u8], want: &str) -> Option<State> {
  let mut ends: Vec<usize> = path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| at).collect();
  // A macro is the one the file of highest priority defines: the user's file is asked last.
  let mut macros = macros_of(beyond.below.as_deref().unwrap_or_default());
  macros.extend(macros_of(&attributes(b"").unwrap_or_default()));
  macros.extend(macros_of(beyond.above.as_deref().unwrap_or_default()));
  let mut filled = std::collections::HashSet::new();
  // What a file's lines that match the path say of `want`, the path being `relative` to where
  // the file is.
  let mut said_in = |bytes: &[u8], relative: &[u8]| {
    let bytes = as_git_reads(bytes);
    let lines: Vec<_> = gix_attributes::parse(&bytes).flatten().collect();
    for (kind, assignments, _) in lines.into_iter().rev() {
      let gix_attributes::parse::Kind::Pattern(pattern) = kind else { continue };
      let base = relative.rfind_byte(b'/').map(|at| at + 1);
      if !pattern.matches_repo_relative_path(relative.as_bstr(), base, Some(false), Case::Sensitive, Mode::NO_MATCH_SLASH_LITERAL) {
        continue;
      }
      let said: Vec<(String, State)> = assignments.flatten().map(|a| (a.name.as_str().to_string(), State::of(&a.state))).collect();
      if let Some(state) = said.iter().rev().find_map(|(n, s)| fill(n, s, &macros, &mut filled, 0, want)) {
        return Some(state);
      }
    }
    None
  };
  if let Some(state) = beyond.above.as_deref().and_then(|bytes| said_in(bytes, path)) {
    return Some(state);
  }
  loop {
    let (dir, relative) = match ends.pop() {
      Some(end) => (&path[..end], &path[end + 1..]),
      None => (&path[..0], path),
    };
    if let Some(state) = said_in(&attributes(dir).unwrap_or_default(), relative) {
      return Some(state);
    }
    if dir.is_empty() {
      break;
    }
  }
  beyond.below.as_deref().and_then(|bytes| said_in(bytes, path))
}

/// The attribute files Git reads that are not of the tree: one above every `.gitattributes`
/// (`.git/info/attributes`), and one below them all (the user's own). Both speak of paths from
/// the top, and both may define macros. The server has neither, and a push states none of them.
#[derive(Default)]
pub struct Beyond {
  pub above: Option<Vec<u8>>,
  pub below: Option<Vec<u8>>,
}

/// The directories whose `.gitattributes` can speak of a path, the top first: `b""`, then each
/// directory on the way down. What a push names for the server to read.
pub fn attribute_dirs(path: &[u8]) -> Vec<&[u8]> {
  let mut dirs = vec![&path[..0]];
  dirs.extend(path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| &path[..at]));
  dirs
}

#[cfg(test)]
mod tests {
  use super::*;

  /// Git ignores a line of 2,048 bytes or more, and a file of 100 MB or more (`attr.c`, Git
  /// 2.43: "ignoring overly long attributes line"). Round 20:
  /// the server merged by union on a line Git ignores, where Git would have left a conflict.
  #[test]
  fn a_line_git_ignores_says_nothing() {
    let long = [&b"*.log"[..], &vec![b' '; 2_100], b"merge=union\n"].concat();
    assert!(!is_union(|dir: &[u8]| dir.is_empty().then(|| long.clone()), b"f.log"));
    // Just short of it is read: 2,047 bytes before the newline.
    let short = [&b"*.log"[..], &vec![b' '; 2_047 - 5 - 11], b"merge=union\n"].concat();
    assert!(is_union(|dir: &[u8]| dir.is_empty().then(|| short.clone()), b"f.log"));
    let exact = [&b"*.log"[..], &vec![b' '; 2_048 - 5 - 11], b"merge=union\n"].concat();
    assert!(!is_union(|dir: &[u8]| dir.is_empty().then(|| exact.clone()), b"f.log"));
    // The lines around a long one are read. As Git reads the file on disk: a line's CRLF is not
    // counted, and a NUL ends nothing (a blob Git reads otherwise, and `fsck` refuses one with
    // such a line: so does the server, `fsck::gitattributes_said`).
    let around = [&long[..], b"*.txt merge=union\n"].concat();
    assert!(is_union(|dir: &[u8]| dir.is_empty().then(|| around.clone()), b"f.txt"));
    let crlf = [&b"*.log"[..], &vec![b' '; 2_047 - 5 - 11], b"merge=union\r\n"].concat();
    assert!(is_union(|dir: &[u8]| dir.is_empty().then(|| crlf.clone()), b"f.log"));
    let nul = b"a\0\n*.txt merge=union\n".to_vec();
    assert!(is_union(|dir: &[u8]| dir.is_empty().then(|| nul.clone()), b"f.txt"));
  }

  #[test]
  fn the_nearest_rule_that_speaks_of_merge_decides() {
    let files = |dir: &[u8]| match dir {
      b"" => Some(b"*.txt merge=union\nlist merge=union\n".to_vec()),
      b"sub" => Some(b"a.txt -merge\nb.txt text\n".to_vec()),
      _ => None,
    };
    assert!(is_union(files, b"list"));
    assert!(is_union(files, b"x.txt"));
    assert!(!is_union(files, b"sub/a.txt"), "the nearer file says otherwise");
    assert!(is_union(files, b"sub/b.txt"), "a rule about something else does not decide");
    assert!(!is_union(files, b"plain"));
    assert_eq!(attribute_dirs(b"a/b/c"), vec![&b""[..], b"a", b"a/b"]);
  }

  /// As `git check-attr merge` answers (Git 2.43) with a file in `.git/info/attributes` and one
  /// of the user's: the first is above every `.gitattributes` and the second below them all,
  /// both speak of paths from the top, and a macro is the one the highest of the three defines.
  #[test]
  fn the_files_that_are_not_of_the_tree_are_above_and_below_it() {
    let files = |dir: &[u8]| {
      match dir {
      b"" => Some(
        b"top.txt merge=top\n[attr]m merge=top-macro\n[attr]n merge=top-macro\nmac.txt m\nmac2.txt n\nmac3.txt only-below\nquiet.txt text\nunset.txt !merge\n"
          .to_vec(),
      ),
      b"sub" => Some(b"a.txt -merge\ndeep.txt text\n".to_vec()),
      _ => None,
    }
    };
    let beyond = Beyond {
      above: Some(b"sub/a.txt merge=above\n[attr]n merge=above-macro\n/top.txt merge=above\na.txt merge=above-any\n".to_vec()),
      below: Some(
        b"*.txt merge=below\n[attr]m merge=below-macro\n[attr]only-below merge=from-below\nsub/deep.txt merge=below-deep\n".to_vec(),
      ),
    };
    let driver = |name: &str| Merge::Driver(name.to_string());
    let of = |path: &[u8]| merge_of(files, &beyond, path);
    assert_eq!(of(b"top.txt"), driver("above"));
    assert_eq!(of(b"sub/a.txt"), driver("above-any"), "above the nearest file of the tree, the last line first");
    assert_eq!(of(b"x/a.txt"), driver("above-any"));
    assert_eq!(of(b"mac.txt"), driver("top-macro"));
    assert_eq!(of(b"mac2.txt"), driver("above-macro"));
    assert_eq!(of(b"mac3.txt"), driver("from-below"));
    assert_eq!(of(b"quiet.txt"), driver("below"), "a line of the tree that says nothing of merge does not decide");
    assert_eq!(of(b"unset.txt"), Merge::Text, "`!merge` in the tree is said, and the file below is not asked");
    assert_eq!(of(b"other.txt"), driver("below"));
    assert_eq!(of(b"sub/deep.txt"), driver("below-deep"));
    assert_eq!(of(b"other.md"), Merge::Text);
    // The tree's files alone, as the server reads them, say none of this.
    assert_eq!(merge_of(files, &Beyond::default(), b"other.txt"), Merge::Text);
    assert!(!is_union(files, b"sub/a.txt"));
  }

  /// As `git check-attr merge` answers (thirteenth round): a line that ends in CRLF is the line
  /// without it, a macro's too; and `[attr]` in a file below the top is no line at all, so the
  /// top's macro stands and the lower file's defines nothing.
  #[test]
  fn a_macro_on_a_crlf_line_is_one_and_one_below_the_top_is_none() {
    let files = |dir: &[u8]| match dir {
      b"" => Some(b"[attr]u merge=union\r\n*.txt u\r\n*.md merge=union\r\n".to_vec()),
      b"sub" => Some(b"[attr]u -merge\n[attr]v merge=union\n*.log v\n*.dat u\n".to_vec()),
      _ => None,
    };
    let of = |path: &[u8]| merge_of(files, &Beyond::default(), path);
    assert_eq!(of(b"f.txt"), Merge::Union);
    assert_eq!(of(b"f.md"), Merge::Union);
    assert_eq!(of(b"sub/x.txt"), Merge::Union);
    assert_eq!(of(b"sub/x.dat"), Merge::Union);
    assert_eq!(of(b"sub/x.log"), Merge::Text);
  }

  #[test]
  fn the_length_of_markers_is_the_whole_number_a_value_is() {
    for (value, size) in [
      ("=10", 10),
      ("=3x", MARKER),
      ("=+12", 12),
      ("=0", MARKER),
      ("=-4", MARKER),
      ("=abc", MARKER),
      ("", MARKER),
      ("=300", 255),
      ("=99999999999", MARKER),
    ] {
      let rules = format!("f.txt conflict-marker-size{value}\n").into_bytes();
      let read = |dir: &[u8]| dir.is_empty().then(|| rules.clone());
      assert_eq!(marker_size_of(read, &Beyond::default(), b"f.txt"), size, "{value}");
    }
    assert_eq!(marker_size_of(|_: &[u8]| None, &Beyond::default(), b"f.txt"), MARKER);
    let marked = merge_text(b"1\n", b"a\n", b"b\n", "yours", "theirs", Text::Marked(3));
    assert_eq!(marked, (b"<<< yours\na\n===\nb\n>>> theirs\n".to_vec(), false));
  }

  /// As `git check-attr filter` answers: a name, through a macro too; taken off by a nearer or
  /// later line; set without a name is no filter.
  #[test]
  fn a_filter_is_the_name_the_nearest_rule_gives() {
    let files = |dir: &[u8]| match dir {
      b"" => Some(b"[attr]big filter=lfs -text\n*.bin filter=lfs\n*.dat big\n*.set filter\nkeep.bin -filter\nwas.bin !filter\n".to_vec()),
      b"sub" => Some(b"*.bin -filter\n*.up filter=up\n".to_vec()),
      _ => None,
    };
    let of = |path: &[u8]| filter_of(files, &Beyond::default(), path);
    assert_eq!(of(b"a.bin").as_deref(), Some("lfs"));
    assert_eq!(of(b"deep/er/a.bin").as_deref(), Some("lfs"));
    assert_eq!(of(b"a.dat").as_deref(), Some("lfs"));
    assert_eq!(of(b"sub/a.up").as_deref(), Some("up"));
    for none in [&b"a.set"[..], b"keep.bin", b"was.bin", b"sub/a.bin", b"a.txt", b"a.up"] {
      assert_eq!(of(none), None, "{}", String::from_utf8_lossy(none));
    }
  }

  /// As `git check-attr merge` answers for the same files (thirteenth round: macros were not
  /// read, and the server merged by union a path Git gives a driver).
  #[test]
  fn a_macro_set_says_what_its_attributes_say() {
    let files = |dir: &[u8]| {
      match dir {
      b"" => Some(
        b"[attr]m merge=x\n[attr]n -merge\n[attr]both m n\n*.txt merge=union\nf.txt m\ng.txt n\nh.txt both\ni.txt m merge=union\nj.txt merge=y m\nk.txt -m\n".to_vec(),
      ),
      b"sub" => Some(b"[attr]m merge=z\nl.txt m\n".to_vec()),
      _ => None,
    }
    };
    let of = |path: &[u8]| merge_of(files, &Beyond::default(), path);
    assert_eq!(of(b"f.txt"), Merge::Driver("x".into()));
    assert_eq!(of(b"g.txt"), Merge::Binary);
    assert_eq!(of(b"h.txt"), Merge::Binary);
    assert_eq!(of(b"i.txt"), Merge::Union);
    assert_eq!(of(b"j.txt"), Merge::Driver("x".into()));
    assert_eq!(of(b"k.txt"), Merge::Union, "a macro unset is not expanded");
    assert_eq!(of(b"sub/l.txt"), Merge::Driver("x".into()), "a macro is defined at the top only");
    // A later line that unsets the macro, makes it unspecified or gives it a value leaves it
    // unexpanded (second pass), here and through another macro.
    for top in [
      &b"[attr]m merge=union\n*.txt m\nf.txt -m\n"[..],
      b"[attr]m merge=union\nf.txt m\nf.txt !m\n",
      b"[attr]m merge=union\nf.txt m\n*.txt m=foo\n",
      b"[attr]m merge=x\n[attr]n m\nf.txt n\nf.txt -n\n",
    ] {
      assert_eq!(
        merge_of(|dir: &[u8]| dir.is_empty().then(|| top.to_vec()), &Beyond::default(), b"f.txt"),
        Merge::Text,
        "{}",
        String::from_utf8_lossy(top)
      );
    }
    let top = b"*.txt merge=union\nf.txt binary\nf.txt !binary\n".to_vec();
    assert_eq!(merge_of(|dir: &[u8]| dir.is_empty().then(|| top.clone()), &Beyond::default(), b"f.txt"), Merge::Union);
  }

  /// Inputs on which gix-merge 0.23 gave other bytes than `git merge-file` 2.43: two conflicts
  /// with three lines or fewer between them are one, and a side that ends without a line end.
  #[test]
  fn a_merge_is_the_bytes_git_merge_file_gives() {
    let (base, ours, theirs) = (&b"l0\nl2\nl5\n"[..], &b"ar921\nl2\na906\n"[..], &b"br387\nl2\nbr790\nb944\n"[..]);
    assert_eq!(
      merge_text(base, ours, theirs, "ours", "theirs", Text::Marked(MARKER)),
      (b"<<<<<<< ours\nar921\nl2\na906\n=======\nbr387\nl2\nbr790\nb944\n>>>>>>> theirs\n".to_vec(), false)
    );
    assert_eq!(merge_union(base, ours, theirs), b"ar921\nl2\na906\nbr387\nl2\nbr790\nb944\n");
    assert_eq!(
      merge_union(b"l3\nl3\nl1\nl2\nl0\n", b"l3\nl3\nl1\nl0\na288\n", b"l3\nl3\nl2\nl0\nb85"),
      b"l3\nl3\nl1\nl0\na288\nl2\nl0\nb85"
    );
  }

  #[test]
  fn a_union_keeps_both_sides_ours_first() {
    assert_eq!(merge_union(b"start\n", b"start\nbob\n", b"start\nann\n"), b"start\nbob\nann\n");
  }
}
