//! Git's merge drivers: a path whose `.gitattributes` says `merge=<name>` is merged by the
//! command the configuration gives as `merge.<name>.driver`, as Git merges it. The command is
//! run by the shell in the workspace, given the ancestor's version, ours and theirs as files
//! (`%O`, `%A`, `%B`), the size of conflict markers (`%L`), the path (`%P`) and the names of the
//! three sides (`%S`, `%X`, `%Y`); it leaves the result in `%A`, and exits 0 where that is clean.
//! A name the configuration does not define is the text merge, as with Git.
//!
//! The configuration is, as Git orders it, the environment's (`GIT_CONFIG_COUNT`), the workspace's
//! own (`nv git config merge.<name>.driver <command>`) or Git's beside it, then the user's, each
//! with the files it includes: never the repository's files, so that what a merge runs is what
//! whoever merges chose to run. The attribute that names a driver is read where Git reads one:
//! `.git/info/attributes` beside Git, the tree's `.gitattributes`, then the user's own file. The server runs none: a path a driver merges is a path
//! whose push is refused when the ref changed it too, and the sync that follows runs the driver.

use crate::Result;
use crate::union::Merge;
use std::path::Path;

/// The command a driver's name stands for in this workspace's configuration, if any.
pub fn command(root: &Path, name: &str) -> Option<String> {
  let key = format!("merge.{name}.driver");
  let own = std::fs::read_to_string(root.join(".nv").join("git-config")).unwrap_or_default();
  crate::git::configured(root, &format!("merge \"{name}\""), "driver", || {
    own.lines().rev().find_map(|l| l.strip_prefix(key.as_str())?.strip_prefix('=').map(str::to_string))
  })
}

/// How a path in the workspace is merged, by the attributes Git would read for it there:
/// `.git/info/attributes`, the `.gitattributes` on disk, the user's own file.
pub fn merge_of(root: &Path, path: &[u8]) -> Merge {
  let file = |dir: &[u8]| crate::workspace::read_regular(&root.join(crate::workspace::to_path(dir)).join(".gitattributes"));
  crate::union::merge_of(file, &beyond(root), path)
}

/// Of `paths`, those whose changes the attributes Git would read in the workspace say are not
/// shown as lines (`-diff`, `binary`): a patch says they differ, and a stat counts their bytes.
/// Each attributes file is read once.
pub fn not_diffed<'a>(root: &Path, store: &Path, paths: impl IntoIterator<Item = &'a [u8]>) -> std::collections::HashSet<Vec<u8>> {
  let mut read: std::collections::HashMap<Vec<u8>, Option<Vec<u8>>> = std::collections::HashMap::new();
  let beyond = beyond(root);
  let mut found = std::collections::HashSet::new();
  // A `.gitattributes` gone from the disk is read from the index, as Git reads it (twenty-sixth
  // round: a directory removed took its `binary` with it, and a patch was shown).
  let mut in_index = crate::eol::AttributesInIndex::of_workspace(root, store);
  for path in paths {
    let file = |dir: &[u8]| {
      read
        .entry(dir.to_vec())
        .or_insert_with(|| {
          crate::workspace::read_regular(&root.join(crate::workspace::to_path(dir)).join(".gitattributes")).or_else(|| in_index.read(dir))
        })
        .clone()
    };
    if crate::union::diff_unset(file, &beyond, path) {
      found.insert(path.to_vec());
    }
  }
  found
}

/// The driver the attributes Git would read in the workspace name for a path's diffs
/// (`diff=<name>`), which says, among other things, which lines start a function.
pub fn diff_driver(root: &Path, store: &Path, path: &[u8]) -> Option<String> {
  let mut in_index = crate::eol::AttributesInIndex::of_workspace(root, store);
  let file = |dir: &[u8]| {
    crate::workspace::read_regular(&root.join(crate::workspace::to_path(dir)).join(".gitattributes")).or_else(|| in_index.read(dir))
  };
  crate::union::diff_driver_of(file, &beyond(root), path)
}

/// How long the conflict markers of a path are (`conflict-marker-size`), by the same files.
pub fn marker_size(root: &Path, path: &[u8]) -> usize {
  let file = |dir: &[u8]| crate::workspace::read_regular(&root.join(crate::workspace::to_path(dir)).join(".gitattributes"));
  crate::union::marker_size_of(file, &beyond(root), path)
}

/// The lengths of the markers of one side that the text has: lines that are `fill`, some number
/// of times, a space and the side's name (and, where not `whole`, anything after). A line of a
/// file written with CRLF ends before the CR, as it does in what is stored of it.
fn markers(bytes: &[u8], fill: u8, name: &[u8], whole: bool) -> Vec<usize> {
  let mut found = Vec::new();
  for line in bytes.split(|&b| b == b'\n') {
    if line.first() != Some(&fill) {
      continue;
    }
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let length = line.iter().take_while(|&&b| b == fill).count();
    let named = line[length..].strip_prefix(b" ").and_then(|rest| rest.strip_prefix(name));
    if named.is_some_and(|after| !whole || after.is_empty()) && !found.contains(&length) {
      found.push(length);
    }
  }
  found
}

/// Whether a file's text holds both versions between the markers a sync writes for its path:
/// a line that is the marker before `yours` and one that is the marker after `theirs`, of the
/// length the attributes give the path. A file with no such line of any length is not asked
/// about: nearly all are none, and their attributes are not read.
pub fn holds_both(root: &Path, path: &[u8], bytes: &[u8]) -> bool {
  let yours = markers(bytes, b'<', b"yours", true);
  if yours.is_empty() {
    return false;
  }
  let theirs = markers(bytes, b'>', b"theirs", true);
  if theirs.is_empty() {
    return false;
  }
  lengths(root, path).into_iter().flatten().any(|size| yours.contains(&size) && theirs.contains(&size))
}

/// Whether a file a sync left to settle still has a line that begins as one of its markers does.
pub fn holds_a_marker(root: &Path, path: &[u8], bytes: &[u8]) -> bool {
  let (yours, theirs) = (markers(bytes, b'<', b"yours", false), markers(bytes, b'>', b"theirs", false));
  if yours.is_empty() && theirs.is_empty() {
    return false;
  }
  lengths(root, path).into_iter().flatten().any(|size| yours.contains(&size) || theirs.contains(&size))
}

/// `holds_a_marker`, of markers of one length: the one a sync noted it wrote them with.
pub fn holds_a_marker_of(bytes: &[u8], size: usize) -> bool {
  markers(bytes, b'<', b"yours", false).contains(&size) || markers(bytes, b'>', b"theirs", false).contains(&size)
}

/// The lengths a path's markers are looked for with: the one the attributes give it now, and,
/// while it is a file a sync left to settle, the one that sync wrote them with. The attributes
/// may say another by then (a `.gitattributes` that came with the same sync, or was edited
/// since), and the file is still the one the sync left.
fn lengths(root: &Path, path: &[u8]) -> [Option<usize>; 2] {
  [Some(marker_size(root, path)), crate::workspace::markers_noted(root, path)]
}

/// What a refusal over `holds_both` adds: how a file that is meant to hold such lines says so.
/// What a refusal of files with a sync's markers in them says: that they have such lines, not
/// that a sync left them (dogfooding: an example quoting them was said to hold both versions).
pub fn marked_said(paths: &str) -> String {
  format!(
    "these have lines that are the markers a sync writes where it cannot merge (<<<<<<< yours ... >>>>>>> theirs): {paths}\nIf a sync left them, edit them to what they should be, then commit. {MEANT}"
  )
}

pub const MEANT: &str = "A file that is meant to hold such lines says so as it does to Git: `<path> conflict-marker-size=<another length>` in `.gitattributes`, and markers of seven are text there.";

/// The attribute files that are not of the tree: Git's own beside the workspace, and the user's
/// (`core.attributesFile`, or `git/attributes` where the user's configuration is kept).
fn beyond(root: &Path) -> crate::union::Beyond {
  crate::union::Beyond {
    above: std::fs::read(root.join(".git").join("info").join("attributes")).ok(),
    below: crate::git::outer_attributes(root),
  }
}

/// The files among `paths` that the attributes Git would read in the workspace put under a
/// filter (`filter=<name>`), with the filter's name. Each attributes file is read once.
pub fn filtered<'a>(root: &Path, paths: impl IntoIterator<Item = &'a [u8]>) -> Vec<(&'a [u8], String)> {
  use bstr::ByteSlice;
  let file = |dir: &[u8]| crate::workspace::read_regular(&root.join(crate::workspace::to_path(dir)).join(".gitattributes"));
  // Only a file that says `filter`, or one that may set a macro the top file defines, can put a
  // path under one: the others are not parsed for every path, as nearly all are neither.
  let top = file(b"");
  let mut beyond = beyond(root);
  let macros = [&top, &beyond.above, &beyond.below].into_iter().flatten().any(|bytes| bytes.find(b"[attr]").is_some());
  let speaks = |bytes: &Vec<u8>| macros || bytes.find(b"filter").is_some();
  (beyond.above, beyond.below) = (beyond.above.filter(speaks), beyond.below.filter(speaks));
  let mut read: std::collections::HashMap<Vec<u8>, Option<Vec<u8>>> = std::collections::HashMap::new();
  read.insert(Vec::new(), top);
  let mut found = Vec::new();
  for path in paths {
    let attributes = |dir: &[u8]| read.entry(dir.to_vec()).or_insert_with(|| file(dir)).as_ref().filter(|bytes| speaks(bytes)).cloned();
    if let Some(name) = crate::union::filter_of(attributes, &beyond, path) {
      found.push((path, name));
    }
  }
  found
}

/// What is said of files under a filter that a command was about to publish as they are on disk:
/// the paths (the first few), and why not and what there is to do about it.
pub fn filtered_said(found: &[(&[u8], String)]) -> (String, String) {
  let shown: Vec<String> =
    found.iter().take(5).map(|(path, name)| format!("`{}` (filter={name})", String::from_utf8_lossy(path))).collect();
  let more = match found.len() - shown.len() {
    0 => String::new(),
    n => format!(" and {n} more"),
  };
  let why = format!(
    "`.gitattributes` puts {} under a filter, and with no Git beside this workspace no filter is run, so the file would be published as it is on disk where Git publishes what the filter makes of it. Where the filter matters, work in the Git repository's own directory (`nv adopt` makes it a workspace too, and Git commits there); to publish the file as it is, take `filter` off the path in `.gitattributes`",
    if found.len() == 1 { "it" } else { "them" },
  );
  (format!("{}{more}", shown.join(", ")), why)
}

/// The three-way merge of a file, as Git's attributes and configuration ask for it: by the
/// driver the path names where the configuration defines it, else as text (`union` where it says
/// so). `false` where the result is not clean: it then holds what the driver left, or both
/// versions between markers.
pub fn merge_file(root: &Path, path: &[u8], base: &[u8], ours: &[u8], theirs: &[u8], names: [&str; 3]) -> Result<(Vec<u8>, bool)> {
  let merge = merge_of(root, path);
  if let Merge::Driver(name) = &merge
    && let Some(command) = command(root, name)
  {
    return run(root, &command, path, base, ours, theirs, names);
  }
  Ok(crate::union::merge_text(base, ours, theirs, names[1], names[2], text_of(root, path, &merge)))
}

/// How the text merge of a path is made: by union where its attributes say so, else with
/// markers of the length they give.
fn text_of(root: &Path, path: &[u8], merge: &Merge) -> crate::union::Text {
  match merge {
    Merge::Union => crate::union::Text::Union,
    _ => crate::union::Text::Marked(marker_size(root, path)),
  }
}

/// `merge_file` for a sync, where a file is unsettled for as long as it holds markers (there is
/// no index to say so): a driver that says it could not merge and leaves no markers is not
/// believed to have left anything to settle by, and the file is merged as text instead, both
/// versions between markers. The names are the sync's, and a driver that writes markers of its
/// own is given them (`%X`, `%Y`) to write.
pub fn merge_file_marked(root: &Path, path: &[u8], base: &[u8], ours: &[u8], theirs: &[u8]) -> Result<(Vec<u8>, bool)> {
  let names = ["base", "yours", "theirs"];
  let (text, clean) = match merge_file(root, path, base, ours, theirs, names) {
    // A driver killed by a signal said nothing of the file: merged as text, as one that failed.
    Err(why) if why.contains(KILLED) => (Vec::new(), false),
    other => other?,
  };
  let before_yours = [vec![b'<'; marker_size(root, path)], b" yours".to_vec()].concat();
  let marked = text.split(|&b| b == b'\n').any(|line| line.starts_with(&before_yours));
  // Markers are what a sync leaves to settle by, whatever the driver said of them (thirteenth
  // round: a driver that left them and exited 0 had them committed, and the push refused).
  if marked {
    return Ok((text, false));
  }
  if clean {
    return Ok((text, true));
  }
  Ok(crate::union::merge_text(base, ours, theirs, names[1], names[2], text_of(root, path, &merge_of(root, path))))
}

/// What the error of a driver killed by a signal says, for a sync to know it by.
const KILLED: &str = " died, by ";

/// Whether an error of `merge_file` is that of a driver killed by a signal, or one that exited
/// as a shell does when what it ran was.
pub fn was_killed(why: &str) -> bool {
  why.contains(KILLED)
}

/// A value as Git puts it on a driver's command line: in single quotes, a quote as `'\''`.
fn quoted(value: &str) -> String {
  format!("'{}'", value.replace('\'', "'\\''"))
}

fn run(root: &Path, command: &str, path: &[u8], base: &[u8], ours: &[u8], theirs: &[u8], names: [&str; 3]) -> Result<(Vec<u8>, bool)> {
  use std::sync::atomic::{AtomicUsize, Ordering};
  static SEQ: AtomicUsize = AtomicUsize::new(0);
  // The three versions, as files in the workspace's own directory, named relative to the
  // workspace, where the command runs: what a driver is handed is nothing of the tree's.
  let seq = SEQ.fetch_add(1, Ordering::Relaxed);
  let dir = format!(".nv/merge-{}-{seq}", std::process::id());
  // What a command stopped part-way left of its own, where only one command at a time runs in a
  // workspace: gone before anything else (thirteenth round: left there for good).
  if seq == 0 {
    let own = format!("merge-{}-", std::process::id());
    for entry in std::fs::read_dir(root.join(".nv")).into_iter().flatten().flatten() {
      let name = entry.file_name().to_string_lossy().into_owned();
      if name.starts_with("merge-") && !name.starts_with(&own) {
        let _ = std::fs::remove_dir_all(entry.path());
      }
    }
  }
  let at = root.join(&dir);
  std::fs::create_dir_all(&at).map_err(|e| format!("cannot make {}: {e}", at.display()))?;
  let done = (|| -> Result<(Vec<u8>, bool)> {
    let (o, a, b) = (format!("{dir}/O"), format!("{dir}/A"), format!("{dir}/B"));
    for (file, bytes) in [(&o, base), (&a, ours), (&b, theirs)] {
      std::fs::write(root.join(file), bytes).map_err(|e| format!("cannot write {file}: {e}"))?;
    }
    let path_text = String::from_utf8_lossy(path).into_owned();
    let mut line = String::new();
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
      if c != '%' {
        line.push(c);
        continue;
      }
      match chars.next() {
        Some('O') => line.push_str(&quoted(&o)),
        Some('A') => line.push_str(&quoted(&a)),
        Some('B') => line.push_str(&quoted(&b)),
        Some('L') => line.push_str(&marker_size(root, path).to_string()),
        Some('P') => line.push_str(&quoted(&path_text)),
        Some('S') => line.push_str(&quoted(names[0])),
        Some('X') => line.push_str(&quoted(names[1])),
        Some('Y') => line.push_str(&quoted(names[2])),
        Some('%') => line.push('%'),
        Some(other) => {
          line.push('%');
          line.push(other);
        }
        None => line.push('%'),
      }
    }
    let mut child = std::process::Command::new("sh");
    child.arg("-c").arg(&line).current_dir(root).stdin(std::process::Stdio::null());
    let what = format!("the merge driver for {path_text} (`{command}`)");
    let status = crate::limits::run(&mut child, crate::limits::merge_driver(), &what)?;
    // Killed by a signal, it said nothing of the file: what it left in %A is not a result, and
    // Git takes the merge as failed (thirteenth round: a half-written %A was taken as the conflict).
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
      return Err(format!("{what}{KILLED}signal {signal}: nothing of the merge was taken from it"));
    }
    // And as Git takes an exit above 128, the way a shell says what it ran was killed (second
    // pass: a driver killed inside `sh` had its half-written result taken).
    if let Some(code) = status.code().filter(|code| *code > 128) {
      return Err(format!("{what}{KILLED}an exit of {code}: nothing of the merge was taken from it"));
    }
    let result = result_of(root, &a).map_err(|e| format!("{what} left no result: {e}"))?;
    Ok((result, status.success()))
  })();
  let _ = std::fs::remove_dir_all(&at);
  done
}

/// What a driver left in `%A` (`a`, named from `root`, where it ran). A driver that put a link
/// there is read through it, as Git reads it; and as Git's `%A` is a file in the top directory,
/// a link of a relative name leads from there, not from `.nv`, where nv's is. What the link
/// leads to must be a file: a pipe would have the merge wait on it for ever.
fn result_of(root: &Path, a: &str) -> std::io::Result<Vec<u8>> {
  use std::io::Read;
  use std::os::unix::fs::OpenOptionsExt;
  let at = root.join(a);
  let at = match std::fs::read_link(&at) {
    Ok(to) => root.join(to),
    Err(_) => at,
  };
  let mut file = std::fs::File::options().read(true).custom_flags(libc::O_NONBLOCK).open(&at)?;
  if !file.metadata()?.is_file() {
    return Err(std::io::Error::other(format!("{} is not a file", at.display())));
  }
  let mut bytes = Vec::new();
  file.read_to_end(&mut bytes)?;
  Ok(bytes)
}

#[cfg(test)]
mod tests {
  use super::*;

  /// A file holds both versions by the markers of the length its attributes give, and a line
  /// that only looks like one (another length, another name, text before it) is text.
  #[test]
  fn a_marker_is_one_of_the_length_the_path_was_given() {
    let root = crate::test_dir("nv-drivers-markers");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let seven = b"a\n<<<<<<< yours\nb\n=======\nc\n>>>>>>> theirs\nd\n";
    let three = b"a\n<<< yours\nb\n===\nc\n>>> theirs\nd\n";
    assert!(holds_both(&root, b"f.txt", seven) && holds_a_marker(&root, b"f.txt", seven));
    assert!(!holds_both(&root, b"f.txt", three) && !holds_a_marker(&root, b"f.txt", three));
    std::fs::write(root.join(".gitattributes"), "*.md conflict-marker-size=3\n").unwrap();
    assert!(holds_both(&root, b"f.md", three) && !holds_both(&root, b"f.md", seven));
    assert!(holds_a_marker(&root, b"f.md", b"<<< yours and more\n") && !holds_a_marker(&root, b"f.md", b"<<<<<<< yours\n"));
    // One marker of the two is a file being settled still, and not one a commit refuses.
    assert!(!holds_both(&root, b"f.txt", b"<<<<<<< yours\nb\n") && holds_a_marker(&root, b"f.txt", b"x\n>>>>>>> theirs\n"));
    for text in [&b"<<<<<<< mine\n>>>>>>> theirs\n"[..], b" <<<<<<< yours\n>>>>>>> theirs\n", b"<<<<<<<yours\n>>>>>>> theirs\n", b""] {
      assert!(!holds_both(&root, b"f.txt", text), "{}", String::from_utf8_lossy(text));
    }
    let _ = std::fs::remove_dir_all(&root);
  }

  /// A driver's result left as a link is read through it, from the top directory as Git's would
  /// be; one that leads to a pipe is no result, and the merge does not wait on it.
  #[test]
  fn a_result_left_as_a_link_is_read_from_the_top() {
    let root = crate::test_dir("nv-drivers-link");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(".nv/merge-1-0")).unwrap();
    std::fs::write(root.join("kept.txt"), "kept\n").unwrap();
    std::os::unix::fs::symlink("kept.txt", root.join(".nv/merge-1-0/A")).unwrap();
    assert_eq!(result_of(&root, ".nv/merge-1-0/A").unwrap(), b"kept\n");
    std::fs::remove_file(root.join(".nv/merge-1-0/A")).unwrap();
    std::os::unix::fs::symlink(root.join("kept.txt"), root.join(".nv/merge-1-0/A")).unwrap();
    assert_eq!(result_of(&root, ".nv/merge-1-0/A").unwrap(), b"kept\n");
    let fifo = std::ffi::CString::new(root.join("pipe").into_os_string().into_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    std::fs::remove_file(root.join(".nv/merge-1-0/A")).unwrap();
    std::os::unix::fs::symlink("pipe", root.join(".nv/merge-1-0/A")).unwrap();
    assert!(result_of(&root, ".nv/merge-1-0/A").is_err());
    let _ = std::fs::remove_dir_all(&root);
  }

  /// Beside Git, `.git/info/attributes` is read, above the `.gitattributes` on disk: whatever
  /// the user's own file says, which is below both.
  #[test]
  fn gits_own_attributes_file_is_read_beside_it() {
    let root = crate::test_dir("nv-drivers-info");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join(".git").join("info")).unwrap();
    std::fs::write(root.join(".gitattributes"), "list.txt -merge\nplain.txt merge=tree\n").unwrap();
    assert_eq!(merge_of(&root, b"list.txt"), Merge::Binary);
    std::fs::write(root.join(".git").join("info").join("attributes"), "list.txt merge=union\n").unwrap();
    assert_eq!(merge_of(&root, b"list.txt"), Merge::Union);
    assert_eq!(merge_of(&root, b"plain.txt"), Merge::Driver("tree".to_string()));
    let _ = std::fs::remove_dir_all(&root);
  }
}
