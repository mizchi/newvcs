//! Which files a workspace does not see: Git's `.gitignore` rules, matched by
//! gitoxide's `gix-ignore`. The rules are Git's and nothing here adds to them.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use bstr::ByteSlice;
use gix_glob::pattern::Case;
use gix_glob::search::pattern::List;
use gix_ignore::search::{Ignore, pattern_matching_relative_path};

use crate::workspace::to_path;

/// The ignore files in force at one place of a walk: where a Git repository
/// shares the directory, the files Git reads that are not in the tree; the
/// workspace's own `.nv/exclude`; then the `.gitignore` of each directory
/// from the root down.
///
/// A directory's `.gitignore` is read and parsed the first time a rule is
/// asked for below it, not when the walk enters it: rules are for what is not
/// tracked, and most directories hold only tracked files (#55: with 60 rules
/// in each of 850 directories, parsing them all was 4 ms of a 20 ms
/// `status`). What is parsed is shared by the walks of every thread that took
/// a copy before or after.
#[derive(Clone)]
pub struct Ignores {
  root: PathBuf,
  lists: Vec<Arc<Rules>>,
  /// As Git matches them where it shares the directory (`core.ignorecase`), or, with no Git, as
  /// the file system tells names apart: on one that does not, `Secret.env` is the file `secret.env`.
  case: Case,
}

/// One file of rules, parsed when first needed.
struct Rules {
  /// The `.gitignore` to read, for one in the tree; none for a file read at once.
  file: Option<PathBuf>,
  parsed: OnceLock<List<Ignore>>,
  /// Rules that name files and nothing else: a directory of the same name is not what they say.
  files_only: bool,
}

/// How names are matched against rules in this workspace.
fn case_of(root: &Path) -> Case {
  let folds = if crate::colocated::shared(root) {
    crate::git::config_value(root, "core", "ignorecase").is_some_and(|value| value.eq_ignore_ascii_case("true"))
  } else {
    // The workspace's own directory, asked for in capitals.
    root.join(crate::workspace::META.to_ascii_uppercase()).join("workspace").is_file()
  };
  if folds { Case::Fold } else { Case::Sensitive }
}

/// No rules: a file that could not be read, or whose rules could not be taken in.
fn none() -> List<Ignore> {
  List { patterns: Vec::new(), source: None, base: None }
}

impl Ignores {
  pub fn new(root: &Path) -> Self {
    let mut lists = Vec::new();
    let mut read = |bytes: &[u8], source: PathBuf, files_only: bool| {
      let list = List::from_bytes(bytes, source, None, Ignore::default()).unwrap_or_else(|_| none());
      lists.push(Arc::new(Rules { file: None, parsed: OnceLock::from(list), files_only }));
    };
    // Beside a Git repository, what Git leaves out is left out here: the user's file for
    // every repository, then this clone's own. A `.gitignore` in the tree outranks both.
    if crate::colocated::as_git(root) {
      let files = crate::git::global_excludes(root).into_iter().chain([root.join(".git").join("info").join("exclude")]);
      for file in files {
        if let Ok(bytes) = std::fs::read(&file) {
          read(&bytes, file, false);
        }
      }
    }
    if let Ok(bytes) = std::fs::read(root.join(crate::workspace::META).join("exclude")) {
      read(&bytes, root.join(".nv/exclude"), false);
    }
    // Files Git stopped tracking and left on disk: left out as Git leaves them out. A directory
    // made where one was is not that file, and what is written in it is not left out (fifty-sixth
    // round: `/util` matched the directory `util`, and every file in it was in no state).
    // Only those Git's index does not have again: one given back with `git add -N` and no commit
    // is tracked to Git, by a look that does not follow Git too (fifty-seventh round: `nv status`
    // showed nothing of a write to it).
    let untracked = root.join(crate::workspace::META).join(crate::colocated::UNTRACKED_BY_GIT);
    if let Some(bytes) = crate::colocated::untracked_by_git_rules(root) {
      read(&bytes, untracked, true);
    }
    Ignores { root: root.to_path_buf(), lists, case: case_of(root) }
  }

  /// Take in the `.gitignore` of a directory being entered: noted, and read when a rule is first
  /// asked for. `leave` is owed.
  pub fn enter(&mut self, dir: &[u8]) -> bool {
    let file = self.root.join(to_path(dir)).join(".gitignore");
    self.lists.push(Arc::new(Rules { file: Some(file), parsed: OnceLock::new(), files_only: false }));
    true
  }

  pub fn leave(&mut self) {
    self.lists.pop();
  }

  /// Whether the rules taken in so far ignore this path. The last rule that
  /// matches decides, and a `!` rule decides against: the files from the
  /// deepest up, as `gix_ignore::Search` asks them.
  pub fn ignored(&self, path: &[u8], is_dir: bool) -> bool {
    let path = path.as_bstr();
    let basename = path.rfind(b"/").map(|at| at + 1);
    // A file Git stopped tracking is left out whatever a `.gitignore` says of it: a `!` rule for
    // it does not make Git track it again (sixty-sixth round: `!keep.log` outranked the note, and
    // the file was published again).
    if !is_dir
      && self
        .lists
        .iter()
        .filter(|rules| rules.files_only)
        .any(|rules| pattern_matching_relative_path(self.parsed(rules), path, basename, Some(false), self.case).is_some())
    {
      return true;
    }
    self
      .lists
      .iter()
      .rev()
      .filter(|rules| !rules.files_only)
      .find_map(|rules| pattern_matching_relative_path(self.parsed(rules), path, basename, Some(is_dir), self.case))
      .is_some_and(|found| !found.pattern.is_negative())
  }

  fn parsed<'a>(&self, rules: &'a Rules) -> &'a List<Ignore> {
    rules.parsed.get_or_init(|| {
      let Some(file) = &rules.file else { return none() };
      let Some(bytes) = crate::workspace::read_regular(file) else { return none() };
      List::from_bytes(&bytes, file.clone(), Some(&self.root), Ignore::default()).unwrap_or_else(|_| none())
    })
  }
}

/// `is_ignored` for many paths: a directory found to be ignored is remembered,
/// so that the thousand files a build writes into one cost one question.
pub struct Checker {
  root: PathBuf,
  ignored_dirs: std::collections::HashSet<Vec<u8>>,
}

impl Checker {
  pub fn new(root: &Path) -> Self {
    Checker { root: root.to_path_buf(), ignored_dirs: Default::default() }
  }

  pub fn ignored(&mut self, path: &[u8]) -> bool {
    let parent = path.iter().rposition(|&b| b == b'/').map_or(&path[..0], |at| &path[..at]);
    if self
      .ignored_dirs
      .iter()
      .any(|dir| parent == dir.as_slice() || (parent.len() > dir.len() && parent.starts_with(dir) && parent[dir.len()] == b'/'))
    {
      return true;
    }
    if !is_ignored(&self.root, path) {
      return false;
    }
    // Ignored through its directory, or only by its own name?
    if !parent.is_empty() && is_ignored(&self.root, parent) {
      self.ignored_dirs.insert(parent.to_vec());
    }
    true
  }
}

/// `is_ignored` for each of many paths, the rules outside the tree read once and each
/// directory's taken in once, however many of the paths are in it.
pub fn are_ignored(root: &Path, paths: &[Vec<u8>]) -> Vec<bool> {
  let base = Ignores::new(root);
  // Each directory: its rules taken in, and whether it is ignored itself.
  let mut dirs: std::collections::HashMap<Vec<u8>, (Ignores, bool)> = Default::default();
  let mut top = base.clone();
  top.enter(b"");
  dirs.insert(Vec::new(), (top, false));
  let mut answers = Vec::with_capacity(paths.len());
  for path in paths {
    let parent = path.iter().rposition(|&b| b == b'/').map_or(&path[..0], |at| &path[..at]);
    // Every directory from the top down to the parent, each from the one above it.
    let mut at = 0;
    loop {
      let next = parent[at..].iter().position(|&b| b == b'/').map_or(parent.len(), |end| at + end);
      let dir = &parent[..next];
      if !dir.is_empty() && !dirs.contains_key(dir) {
        let above = dir.iter().rposition(|&b| b == b'/').map_or(&dir[..0], |end| &dir[..end]);
        let (rules, ignored) = dirs.get(above).cloned().expect("the directory above is taken in first");
        let ignored = ignored || rules.ignored(dir, true);
        let mut rules = rules;
        rules.enter(dir);
        dirs.insert(dir.to_vec(), (rules, ignored));
      }
      if next >= parent.len() {
        break;
      }
      at = next + 1;
    }
    let (rules, ignored) = &dirs[parent];
    let is_dir = std::fs::symlink_metadata(root.join(to_path(path))).is_ok_and(|meta| meta.is_dir());
    answers.push(*ignored || rules.ignored(path, is_dir));
  }
  answers
}

/// Whether a path of the workspace is ignored: by a rule for it, or by being
/// inside a directory that is.
pub fn is_ignored(root: &Path, path: &[u8]) -> bool {
  let mut ignores = Ignores::new(root);
  ignores.enter(b"");
  // A link to a directory is a link: a rule for directories does not speak of it.
  let is_dir = std::fs::symlink_metadata(root.join(to_path(path))).is_ok_and(|meta| meta.is_dir());
  for (at, _) in path.iter().enumerate().filter(|(_, b)| **b == b'/') {
    if ignores.ignored(&path[..at], true) {
      return true;
    }
    ignores.enter(&path[..at]);
  }
  ignores.ignored(path, is_dir)
}
