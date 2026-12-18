//! Line endings, as `.gitattributes` asks for them: `text`, `text=auto`,
//! `eol=lf`, `eol=crlf`, `-text` and `binary`, and the older `crlf`, `-crlf` and
//! `crlf=input` (thirtieth round: passed over, and other bytes stored). A file whose rules say CRLF
//! is written to a workspace with CRLF and read back as LF, so that what is
//! stored is what Git would store. Where Git shares the directory, its own
//! `.git/info/attributes` and the user's attributes file are asked as well,
//! as Git asks them.
//!
//! The attribute files are parsed and their patterns matched by gitoxide
//! (`gix-attributes`, `gix-glob`). Which rule wins and what it does to the
//! bytes is here, after Git's `convert.c`, on a system whose own line ending
//! is LF. For a workspace of Git's, `core.autocrlf` and `core.eol` are read as
//! Git reads them (`configured`); for one of nv's alone, neither is.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use bstr::ByteSlice;
use gix_attributes::StateRef;
use gix_glob::pattern::Case;
use gix_glob::wildmatch::Mode;

/// What the rules ask for one file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
  /// Bytes in, bytes out.
  AsIs,
  /// Stored with LF. `auto`: only if the content looks like text.
  /// `crlf`: written to a workspace with CRLF.
  Text { auto: bool, crlf: bool },
}

/// What a line says of one attribute that bears on line endings, as far as it matters here.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Said {
  Set,
  Unset,
  /// `!name`: as if no rule had spoken, and still said: no line below is asked.
  Unspecified,
  /// `text=auto`.
  Auto,
  /// `text=input`: text, with LF in a workspace too.
  Input,
  /// `eol=crlf`, `eol=lf`.
  Crlf,
  Lf,
  /// A value that means nothing to Git (`eol=bogus`): said all the same.
  Other,
}

/// An attribute that bears on line endings: `text`, `eol`, `crlf` (Git's older spelling of
/// `text`, asked where `text` says nothing Git understands), or a macro that may set them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Name {
  Text,
  Eol,
  Crlf,
  /// A macro, by its place in `Macros`.
  Macro(usize),
}

/// The macros that may set `text` or `eol`: Git's own `binary` (`-diff -merge -text`) first,
/// then those the top `.gitattributes` defines (`[attr]<name> <attributes>`); Git takes them
/// from there and from no file below it. A name defined twice is as its last definition. Given
/// more files than the top one (the user's before it, Git's own after), the later file's
/// definition is the name's, as the file Git asks first is.
struct Macros {
  names: Vec<String>,
  said: Vec<Vec<(Name, Said)>>,
}

impl Macros {
  fn of(files: &[&[u8]]) -> Macros {
    let mut names = vec!["binary".to_string()];
    let files: Vec<_> = files.iter().map(|file| crate::union::as_git_reads(file)).collect();
    let lines: Vec<_> = files.iter().flat_map(|file| gix_attributes::parse(file).flatten()).collect();
    for (kind, _, _) in &lines {
      if let gix_attributes::parse::Kind::Macro(name) = kind
        && !names.iter().any(|n| n == name.as_str())
      {
        names.push(name.as_str().to_string());
      }
    }
    let mut macros = Macros { names, said: Vec::new() };
    macros.said = vec![vec![(Name::Text, Said::Unset)]];
    macros.said.resize(macros.names.len(), Vec::new());
    for (kind, assignments, _) in lines {
      if let gix_attributes::parse::Kind::Macro(name) = kind
        && let Some(at) = macros.names.iter().position(|n| n == name.as_str())
      {
        macros.said[at] = macros.said_by(assignments);
      }
    }
    macros
  }

  /// What a line's attributes say, of those that bear on line endings, in the line's order.
  fn said_by(&self, assignments: gix_attributes::parse::Iter<'_>) -> Vec<(Name, Said)> {
    let mut out = Vec::new();
    for assignment in assignments.flatten() {
      let name = match assignment.name.as_str() {
        "text" => Name::Text,
        "eol" => Name::Eol,
        "crlf" => Name::Crlf,
        other => match self.names.iter().position(|n| n == other) {
          Some(at) => Name::Macro(at),
          None => continue,
        },
      };
      let said = match assignment.state {
        StateRef::Set => Said::Set,
        StateRef::Unset => Said::Unset,
        StateRef::Unspecified => Said::Unspecified,
        StateRef::Value(value) => match (name, value.as_bstr().as_bytes()) {
          (Name::Text | Name::Crlf, b"auto") => Said::Auto,
          (Name::Text | Name::Crlf, b"input") => Said::Input,
          (Name::Eol, b"crlf") => Said::Crlf,
          (Name::Eol, b"lf") => Said::Lf,
          _ => Said::Other,
        },
      };
      out.push((name, said));
    }
    out
  }
}

struct Rule {
  pattern: gix_glob::Pattern,
  said: Vec<(Name, Said)>,
}

/// The rules of one attributes file that say something about line endings.
fn rules(bytes: &[u8], macros: &Macros) -> Vec<Rule> {
  let mut out = Vec::new();
  for (kind, assignments, _) in gix_attributes::parse(&crate::union::as_git_reads(bytes)).flatten() {
    let gix_attributes::parse::Kind::Pattern(pattern) = kind else { continue };
    let said = macros.said_by(assignments);
    if !said.is_empty() {
      out.push(Rule { pattern, said });
    }
  }
  out
}

/// What has been said of a path so far, as Git fills attributes: each once, by the line of
/// highest priority that names it; in a line, from its last attribute back; and a macro said
/// as set says what it stands for, of what is not said yet, in its turn.
#[derive(Default)]
struct Filled {
  text: Option<Said>,
  eol: Option<Said>,
  crlf: Option<Said>,
  /// The macros said, by place: the first 64 in bits, more in a list made when there are any.
  macros: u64,
  more: Vec<usize>,
}

impl Filled {
  fn has(&self, name: Name) -> bool {
    match name {
      Name::Text => self.text.is_some(),
      Name::Eol => self.eol.is_some(),
      Name::Crlf => self.crlf.is_some(),
      Name::Macro(at) if at < 64 => self.macros & (1 << at) != 0,
      Name::Macro(at) => self.more.contains(&at),
    }
  }

  fn fill(&mut self, name: Name, said: Said, macros: &Macros, depth: usize) {
    if self.has(name) {
      return;
    }
    match name {
      Name::Text => self.text = Some(said),
      Name::Eol => self.eol = Some(said),
      Name::Crlf => self.crlf = Some(said),
      Name::Macro(at) => {
        if at < 64 {
          self.macros |= 1 << at;
        } else {
          self.more.push(at);
        }
        if said == Said::Set && depth < 8 {
          for (name, said) in macros.said[at].iter().rev() {
            self.fill(*name, *said, macros, depth + 1);
          }
        }
      }
    }
  }
}

/// The line-ending rules of a tree, by the directory whose `.gitattributes`
/// states them.
pub struct Eols {
  /// Where to read a directory's file from when it is first asked about.
  /// `None`: every file there is was handed over at the start.
  root: Option<PathBuf>,
  dirs: HashMap<Vec<u8>, Vec<Rule>>,
  /// The macros of the top file, once it was read.
  macros: Option<Macros>,
  /// What a file no rule speaks of is: as it is, unless Git's `core.autocrlf` says otherwise.
  otherwise: How,
  /// Whether a file the rules call text, and give no `eol`, is written with CRLF (`configured`).
  text_crlf: bool,
  /// The rules of the files that are not of the tree, where Git shares the directory: Git's own
  /// (`.git/info/attributes`), asked before the tree's with the path from the top, and the
  /// user's (`core.attributesFile`), asked after them. Read when the top file is.
  above: Vec<Rule>,
  below: Vec<Rule>,
  /// Where a `.gitattributes` that is not on disk is read from instead, for what goes in.
  from_index: Option<FromIndex>,
  /// Whether each stored content asked about is text with CRLF in it (`stored_crlf`).
  crlf_stored: HashMap<crate::Id, bool>,
  /// For what comes out to the files (`of_checkout`): the index is asked before the disk, as Git
  /// asks it when it checks files out, with the `.gitattributes` the move itself sets, by their
  /// directories (`None`, one the move takes out of the index).
  checkout: Option<HashMap<Vec<u8>, Option<crate::Id>>>,
  /// Directories whose `.gitattributes` is taken for gone from the index too (`without`).
  gone: std::collections::HashSet<Vec<u8>>,
  /// With `checkout`: whether a directory the move sets no file of is read from the disk alone,
  /// as for a merge that stops with the index it leaves (`of_stopped_merge`).
  disk_beside_moving: bool,
}

/// A `.gitattributes` gone from the disk is read from the index, as Git reads the attributes of
/// what goes into its index (sixteenth round: nv read none, and stored a file with the CRLF Git
/// takes out): the workspace's index, with what `nv git` staged over it. Opened when a file is
/// first missed, and the store only when one is found there.
struct FromIndex {
  root: PathBuf,
  store: PathBuf,
  opened: Option<(crate::index::Index, crate::gitcli::Staged)>,
  /// What `nv git` staged, alone: read when a file with CRLF in it is first stored by `text=auto`.
  staged: Option<crate::gitcli::Staged>,
  /// The store, once a file was found in the index: opened once for every file read from it.
  contents: Option<crate::store::Store>,
}

/// The `.gitattributes` of a directory as the index has it, for what reads the attributes of
/// the working tree and falls back to the index where the disk has none, as Git does for a diff.
pub struct AttributesInIndex(FromIndex);

impl AttributesInIndex {
  pub fn of_workspace(root: &Path, store: &Path) -> Self {
    AttributesInIndex(FromIndex { root: root.to_path_buf(), store: store.to_path_buf(), opened: None, staged: None, contents: None })
  }

  pub fn read(&mut self, dir: &[u8]) -> Option<Vec<u8>> {
    self.0.read(dir)
  }
}

impl FromIndex {
  /// What Git's index has at `path`, where `nv git` staged something there: `Some(None)` where it
  /// staged a removal.
  fn staged_at(&mut self, path: &[u8]) -> Option<Option<crate::Id>> {
    let staged = self.staged.get_or_insert_with(|| crate::gitcli::staged_of(&self.root));
    staged.get(path).map(|entry| entry.map(|entry| entry.id))
  }

  fn read(&mut self, dir: &[u8]) -> Option<Vec<u8>> {
    let (index, staged) =
      self.opened.get_or_insert_with(|| (crate::index::Index::open(&self.root.join(".nv")), crate::gitcli::staged_of(&self.root)));
    let path = if dir.is_empty() { b".gitattributes".to_vec() } else { [dir, b"/.gitattributes"].concat() };
    let entry = match staged.get(&path) {
      Some(entry) => (*entry)?,
      None => index.get(&path)?.entry,
    };
    // 100664, a mode Git once wrote, is a file to Git as well.
    if !matches!(entry.mode, 0o100644 | 0o100755 | 0o100664) {
      return None;
    }
    self.blob(&entry.id)
  }

  fn blob(&mut self, id: &crate::Id) -> Option<Vec<u8>> {
    if self.contents.is_none() {
      self.contents = crate::store::Store::open(&self.store).ok();
    }
    self.contents.as_mut()?.get(id).ok()?.map(|bytes| bytes.to_vec())
  }
}

/// The attribute files of a workspace that are not of its tree: `(Git's own, the user's)`.
/// Only where Git shares the directory: there Git wrote the files by these rules and stores
/// them by these rules. Elsewhere the files of a workspace are clones of a tree written by the
/// tree's rules alone, and are read by those.
fn beyond(root: &Path) -> (Vec<u8>, Vec<u8>) {
  if !crate::colocated::shared(root) {
    return Default::default();
  }
  (
    std::fs::read(root.join(".git").join("info").join("attributes")).unwrap_or_default(),
    crate::git::outer_attributes(root).unwrap_or_default(),
  )
}

/// What the configuration of the Git repository in `root`, if there is one, makes of line
/// endings: what `core.autocrlf` makes of a file with no rule, and whether a file the rules call
/// text (`text`, `text=auto`) and give no `eol` is written with CRLF, as Git's
/// `text_eol_is_crlf` decides: where `core.autocrlf` is true, or where it is neither true nor
/// `input` and `core.eol` is `crlf` (twenty-eighth round: such a file was written with LF).
fn configured(root: &Path) -> (How, bool) {
  static KNOWN: std::sync::OnceLock<std::sync::Mutex<HashMap<PathBuf, (How, bool)>>> = std::sync::OnceLock::new();
  if !crate::colocated::as_git(root) {
    return (How::AsIs, false);
  }
  let mut known = KNOWN.get_or_init(Default::default).lock().expect("not poisoned");
  *known.entry(root.to_path_buf()).or_insert_with(|| {
    let autocrlf = crate::git::config_value(root, "core", "autocrlf");
    match autocrlf.as_deref().map(str::trim) {
      Some(value) if value.eq_ignore_ascii_case("input") => (How::Text { auto: true, crlf: false }, false),
      Some(value) if crate::git::config_bool(value) == Some(true) => (How::Text { auto: true, crlf: true }, true),
      _ => (How::AsIs, crate::git::config_value(root, "core", "eol").is_some_and(|eol| eol.trim().eq_ignore_ascii_case("crlf"))),
    }
  })
}

/// Whether the files of the workspace at `root` are converted on their way in or out: by
/// `core.autocrlf` or `core.eol=crlf`, or by a rule of `text`, `eol`, `crlf`,
/// `working-tree-encoding`, `filter` or `ident` in any `.gitattributes` the index has, in
/// `.git/info/attributes`, or in the user's or the system's attributes file. For the safe range
/// (`crate::safe`), which takes any such rule as a conversion, whatever files it names.
/// `everywhere`: the `.gitattributes` of every directory of the index is looked for too, on disk;
/// otherwise only the one at the top, which costs nothing in the size of the tree.
pub fn converted_somewhere(root: &Path, everywhere: bool) -> bool {
  let (otherwise, text_crlf) = configured(root);
  if !matches!(otherwise, How::AsIs) || text_crlf {
    return true;
  }
  let converts = |text: &[u8]| {
    String::from_utf8_lossy(text).lines().filter(|line| !line.trim_start().starts_with('#')).any(|line| {
      line.split_whitespace().skip(1).any(|attr| {
        let name = attr.split('=').next().unwrap_or(attr);
        !attr.starts_with('-')
          && !attr.starts_with('!')
          && matches!(name, "text" | "eol" | "crlf" | "working-tree-encoding" | "filter" | "ident")
      })
    })
  };
  if crate::git::outer_attributes(root).is_some_and(|text| converts(&text)) {
    return true;
  }
  let mut files = vec![b".gitattributes".to_vec()];
  if everywhere && let Ok(ws) = crate::workspace::Workspace::open(root) {
    // Each directory the index has a file in, whether or not the index has its `.gitattributes`:
    // Git reads one that is not tracked as well.
    let mut dirs: Vec<Vec<u8>> = ws
      .load_index()
      .entries()
      .into_iter()
      .filter_map(|(path, _)| path.iter().rposition(|&b| b == b'/').map(|at| path[..at].to_vec()))
      .collect();
    dirs.sort();
    dirs.dedup();
    let mut all: Vec<Vec<u8>> = Vec::new();
    for dir in dirs {
      let mut at = dir.len();
      loop {
        all.push(dir[..at].to_vec());
        match dir[..at].iter().rposition(|&b| b == b'/') {
          Some(slash) => at = slash,
          None => break,
        }
      }
    }
    all.sort();
    all.dedup();
    files.extend(all.into_iter().map(|dir| [dir.as_slice(), b"/.gitattributes"].concat()));
  }
  let read = |path: &[u8]| std::fs::read(root.join(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path))).ok();
  files
    .iter()
    .filter_map(|path| read(path))
    .chain(std::fs::read(root.join(".git").join("info").join("attributes")).ok())
    .any(|text| converts(&text))
}

/// The note a workspace keeps once a command of the safe range found its files converted: a state
/// recorded then holds them as the rules wrote them, and going back to it once nothing converts
/// writes them otherwise.
pub const CONVERTED_ONCE: &str = "converted-once";

/// Where the safe range is on, note in the workspace at `root` that it recorded something while
/// line endings were converted (the configuration, or a rule at the top or outside the tree): its
/// restores are outside the range from then on. Every command that records a state comes here, by
/// the log of it (forty-seventh round: the hook, the watcher, `checkpoint` and `adopt` noted
/// nothing, and a restore to what they recorded gave LF where the file had CRLF).
pub fn note_if_converted(root: &Path) -> crate::Result<()> {
  let note = root.join(".nv").join(CONVERTED_ONCE);
  if !crate::safe::on().unwrap_or(false) || note.exists() || !converted_somewhere(root, false) {
    return Ok(());
  }
  crate::write_whole(&note, b"")
}

impl Eols {
  /// The rules in the files of a workspace, read as they are needed.
  pub fn of_worktree(root: &Path) -> Self {
    let (otherwise, text_crlf) = configured(root);
    Eols {
      root: Some(root.to_path_buf()),
      dirs: HashMap::new(),
      macros: None,
      otherwise,
      text_crlf,
      above: Vec::new(),
      below: Vec::new(),
      from_index: None,
      crlf_stored: HashMap::new(),
      checkout: None,
      gone: Default::default(),
      disk_beside_moving: false,
    }
  }

  /// `of_worktree`, for what goes in from the files of a workspace: a `.gitattributes` gone from
  /// the disk is read from the index (`FromIndex`).
  pub fn of_workspace(root: &Path, store: &Path) -> Self {
    let mut eols = Eols::of_worktree(root);
    eols.from_index = Some(FromIndex { root: root.to_path_buf(), store: store.to_path_buf(), opened: None, staged: None, contents: None });
    eols
  }

  /// The rules by which a move of the workspace writes its files, as Git's checkout reads them:
  /// the `.gitattributes` of the index the move leaves first (`moving`, those the move sets, by
  /// directory; then what the index has now), and the disk's only where the index has none
  /// (twenty-sixth round: a switch wrote a file by an edit of the attributes not committed).
  pub fn of_checkout(root: &Path, store: &Path, moving: HashMap<Vec<u8>, Option<crate::Id>>) -> Self {
    let mut eols = Eols::of_workspace(root, store);
    eols.checkout = Some(moving);
    eols
  }

  /// These rules, with the `.gitattributes` of `dirs` read as no file at all: one gone from the
  /// disk that a pass of Git's staging has taken out of the index by the time it reads a file.
  pub fn without(mut self, dirs: impl IntoIterator<Item = Vec<u8>>) -> Self {
    self.gone.extend(dirs);
    self
  }

  /// The rules by which a merge that stops writes its files, as Git's merge writes them: a
  /// `.gitattributes` the merge writes is read as written, markers and all, and before any other
  /// file (fortieth round: nv read the one on disk before the merge, and wrote a file the other
  /// side added with LF where the rules it brought say CRLF); any other as the disk has it.
  pub fn of_stopped_merge(root: &Path, store: &Path, moving: HashMap<Vec<u8>, Option<crate::Id>>) -> Self {
    let mut eols = Eols::of_checkout(root, store, moving);
    eols.disk_beside_moving = true;
    eols
  }

  /// The rules of the given `.gitattributes` files: `(directory, content)`.
  pub fn of_files(files: impl IntoIterator<Item = (Vec<u8>, Arc<Vec<u8>>)>) -> Self {
    let files: Vec<(Vec<u8>, Arc<Vec<u8>>)> = files.into_iter().collect();
    let macros = Macros::of(&[files.iter().find(|(dir, _)| dir.is_empty()).map_or(&[][..], |(_, bytes)| bytes.as_slice())]);
    let dirs = files.into_iter().map(|(dir, bytes)| (dir, rules(&bytes, &macros))).filter(|(_, rules)| !rules.is_empty()).collect();
    Eols {
      root: None,
      dirs,
      macros: Some(macros),
      otherwise: How::AsIs,
      text_crlf: false,
      above: Vec::new(),
      below: Vec::new(),
      from_index: None,
      crlf_stored: HashMap::new(),
      checkout: None,
      gone: Default::default(),
      disk_beside_moving: false,
    }
  }

  /// The bytes to store for the file at `path` of a workspace, if they are not the file's own,
  /// where what is tracked of it now is `known`. As Git: under `text=auto` or `core.autocrlf`, a
  /// file whose tracked content is text with CRLF in it keeps its CRLF (seventeenth round, A8:
  /// nv took it out, and called the file changed where Git called it clean).
  pub fn to_store_at(&mut self, path: &[u8], bytes: &[u8], known: Option<crate::Id>) -> Option<Vec<u8>> {
    let how = self.how(path);
    if matches!(how, How::Text { auto: true, .. }) && bytes.find(b"\r\n").is_some() {
      // Git's index is the workspace's with what `nv git` staged over it (twentieth round: a file
      // staged with CRLF and not yet committed was taken to have none).
      let known = match self.from_index.as_mut().and_then(|from| from.staged_at(path)) {
        Some(staged) => staged,
        None => known,
      };
      if known.is_some_and(|id| self.stored_crlf(id)) {
        return None;
      }
    }
    to_store(how, bytes)
  }

  /// Whether the stored content `id` is text with CRLF in it, as Git's `has_crlf_in_index` asks.
  /// The store is opened only for this, and only where there is one to read.
  fn stored_crlf(&mut self, id: crate::Id) -> bool {
    if let Some(known) = self.crlf_stored.get(&id) {
      return *known;
    }
    let Some(from) = &self.from_index else { return false };
    let has = crate::store::Store::open(&from.store).ok().and_then(|mut store| store.get(&id).ok().flatten()).is_some_and(|bytes| {
      bytes.contains(&b'\r') && {
        let s = stats(&bytes);
        !looks_binary(&s) && s.crlf > 0
      }
    });
    self.crlf_stored.insert(id, has);
    has
  }

  /// No file will be converted, whatever its path.
  pub fn none(&self) -> bool {
    self.root.is_none() && self.dirs.is_empty()
  }

  /// A `.gitattributes` in the workspace was written: read them again.
  pub fn forget(&mut self) {
    if self.root.is_some() {
      self.dirs.clear();
      self.macros = None;
      self.above.clear();
      self.below.clear();
    }
  }

  /// The rules of a directory's file, read when first asked for; the top file before any, since
  /// its macros are what the others' lines are read with.
  fn read(&mut self, dir: &[u8]) {
    let Some(root) = self.root.clone() else { return };
    let from_index = &mut self.from_index;
    let checkout = &self.checkout;
    let gone = &self.gone;
    let disk_beside_moving = self.disk_beside_moving;
    let mut file = |dir: &[u8]| {
      if gone.contains(dir) {
        return None;
      }
      let disk = || crate::workspace::read_regular(&root.join(crate::workspace::to_path(dir)).join(".gitattributes"));
      match checkout {
        Some(moving) => match moving.get(dir) {
          Some(Some(id)) => from_index.as_mut().and_then(|from| from.blob(id)).or_else(disk),
          Some(None) => disk(),
          None if disk_beside_moving => disk(),
          None => from_index.as_mut().and_then(|from| from.read(dir)).or_else(disk),
        },
        None => disk().or_else(|| from_index.as_mut().and_then(|from| from.read(dir))),
      }
    };
    if self.macros.is_none() {
      let top = file(b"").unwrap_or_default();
      let (above, below) = beyond(&root);
      let macros = Macros::of(&[&below, &top, &above]);
      self.dirs.insert(Vec::new(), rules(&top, &macros));
      (self.above, self.below) = (rules(&above, &macros), rules(&below, &macros));
      self.macros = Some(macros);
    }
    if !self.dirs.contains_key(dir) {
      let found = file(dir).map(|bytes| rules(&bytes, self.macros.as_ref().expect("read above"))).unwrap_or_default();
      self.dirs.insert(dir.to_vec(), found);
    }
  }

  pub fn how(&mut self, path: &[u8]) -> How {
    if self.none() {
      return How::AsIs;
    }
    // In a file, the last line first; a line is matched only where it would say something
    // not said yet.
    fn ask(rules: &[Rule], relative: &[u8], filled: &mut Filled, macros: &Macros) {
      let base = relative.rfind_byte(b'/').map(|at| at + 1);
      for rule in rules.iter().rev() {
        if rule.said.iter().any(|(name, _)| !filled.has(*name))
          && rule.pattern.matches_repo_relative_path(relative.as_bstr(), base, Some(false), Case::Sensitive, Mode::NO_MATCH_SLASH_LITERAL)
        {
          for (name, said) in rule.said.iter().rev() {
            filled.fill(*name, *said, macros, 0);
          }
        }
      }
    }
    // Git's own file before any of the tree's; then the file's own directory first, the root
    // last; the user's file after them all.
    let mut ends: Vec<usize> = path.iter().enumerate().filter(|(_, b)| **b == b'/').map(|(at, _)| at).collect();
    let mut filled = Filled::default();
    self.read(b"");
    if let (false, Some(macros)) = (self.above.is_empty(), &self.macros) {
      ask(&self.above, path, &mut filled, macros);
    }
    // `text` that says something Git understands is the answer; anything else (nothing, `!text`,
    // a value Git does not know) is `crlf`'s to answer, as in Git's `convert_attrs`.
    let decided = |said: Option<Said>| matches!(said, Some(Said::Set | Said::Unset | Said::Auto | Said::Input));
    while !(filled.eol.is_some() && (decided(filled.text) || filled.crlf.is_some())) {
      let (dir, relative) = match ends.pop() {
        Some(end) => (&path[..end], &path[end + 1..]),
        None => (&path[..0], path),
      };
      self.read(dir);
      let Some(macros) = &self.macros else { break };
      ask(self.dirs.get(dir).map_or(&[][..], Vec::as_slice), relative, &mut filled, macros);
      if dir.is_empty() {
        ask(&self.below, path, &mut filled, macros);
        break;
      }
    }
    let crlf = match filled.eol {
      Some(Said::Crlf) => Some(true),
      Some(Said::Lf) => Some(false),
      _ => None,
    };
    let text = if decided(filled.text) { filled.text } else { filled.crlf.filter(|said| decided(Some(*said))) };
    match (text, crlf) {
      (Some(Said::Unset), _) => How::AsIs,
      (Some(Said::Auto), crlf) => How::Text { auto: true, crlf: crlf.unwrap_or(self.text_crlf) },
      (Some(Said::Set), crlf) => How::Text { auto: false, crlf: crlf.unwrap_or(self.text_crlf) },
      // `text=input` (or `crlf=input`) is LF in a workspace, unless `eol` says otherwise.
      (Some(Said::Input), crlf) => How::Text { auto: false, crlf: crlf.unwrap_or(false) },
      // `eol` alone makes a file text.
      (_, Some(crlf)) => How::Text { auto: false, crlf },
      _ => self.otherwise,
    }
  }
}

#[derive(Default)]
struct Stats {
  lone_lf: usize,
  lone_cr: usize,
  crlf: usize,
  nul: usize,
  printable: usize,
  unprintable: usize,
}

fn stats(bytes: &[u8]) -> Stats {
  let mut s = Stats::default();
  let mut at = 0;
  while at < bytes.len() {
    match bytes[at] {
      b'\r' if bytes.get(at + 1) == Some(&b'\n') => {
        s.crlf += 1;
        at += 1;
      }
      b'\r' => s.lone_cr += 1,
      b'\n' => s.lone_lf += 1,
      0 => {
        s.nul += 1;
        s.unprintable += 1;
      }
      // Backspace, tab, escape and form feed are things text has.
      8 | 9 | 27 | 12 => s.printable += 1,
      127 => s.unprintable += 1,
      b if b < 32 => s.unprintable += 1,
      _ => s.printable += 1,
    }
    at += 1;
  }
  // A DOS end-of-file mark does not make a file binary.
  if bytes.last() == Some(&0x1a) {
    s.unprintable -= 1;
  }
  s
}

/// Git's guess at whether content is not text.
fn looks_binary(s: &Stats) -> bool {
  s.lone_cr > 0 || s.nul > 0 || (s.printable >> 7) < s.unprintable
}

/// The bytes to write into a workspace, if they are not the stored ones.
pub fn to_worktree(how: How, bytes: &[u8]) -> Option<Vec<u8>> {
  let How::Text { auto, crlf: true } = how else { return None };
  // Nothing to do without a line feed; the scan is only worth it when there is one.
  bytes.find_byte(b'\n')?;
  let s = stats(bytes);
  if s.lone_lf == 0 || (auto && (s.lone_cr > 0 || s.crlf > 0 || looks_binary(&s))) {
    return None;
  }
  let mut out = Vec::with_capacity(bytes.len() + s.lone_lf);
  let mut before = 0u8;
  for &byte in bytes {
    if byte == b'\n' && before != b'\r' {
      out.push(b'\r');
    }
    out.push(byte);
    before = byte;
  }
  Some(out)
}

/// The bytes to store for a file of a workspace, if they are not the file's own.
pub fn to_store(how: How, bytes: &[u8]) -> Option<Vec<u8>> {
  let How::Text { auto, .. } = how else { return None };
  bytes.find(b"\r\n")?;
  if auto && looks_binary(&stats(bytes)) {
    return None;
  }
  let mut out = Vec::with_capacity(bytes.len());
  for (at, &byte) in bytes.iter().enumerate() {
    if byte != b'\r' || bytes.get(at + 1) != Some(&b'\n') {
      out.push(byte);
    }
  }
  Some(out)
}

/// What Git warns of a file whose line endings would not come back as they are from what is
/// stored of it (`core.safecrlf`, which warns unless told otherwise): CRLF that the store turns to
/// LF and a checkout would not give back, or LF that a checkout would make CRLF.
/// `stored` is what `to_store` made of `raw`.
pub fn round_trip_warning(how: How, raw: &[u8], stored: Option<&[u8]>) -> Option<&'static str> {
  if !matches!(how, How::Text { .. }) {
    return None;
  }
  let stored = stored.unwrap_or(raw);
  let back = to_worktree(how, stored);
  let back = back.as_deref().unwrap_or(stored);
  if back == raw {
    return None;
  }
  let (before, after) = (stats(raw), stats(back));
  if before.crlf > 0 && after.crlf == 0 {
    Some("CRLF will be replaced by LF")
  } else if before.lone_lf > 0 && after.lone_lf == 0 {
    Some("LF will be replaced by CRLF")
  } else {
    None
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn eols(files: &[(&str, &str)]) -> Eols {
    Eols::of_files(files.iter().map(|(dir, text)| (dir.as_bytes().to_vec(), Arc::new(text.as_bytes().to_vec()))))
  }

  /// As Git fills attributes (case 72 has Git's own answers): a macro of the top file says what
  /// it stands for; taken off or forgotten by a nearer line it says nothing, and the lines below
  /// are not asked; a value that means nothing is said all the same; a macro in a file below the
  /// top is no line.
  #[test]
  fn a_macro_says_what_it_stands_for_and_an_attribute_is_filled_once() {
    let mut e = eols(&[
      (
        "",
        "[attr]win text eol=crlf\n[attr]raw -text\n[attr]nest win\n*.bat win\n*.dat raw\n*.n nest\nkeep.bat -win\nlate.bat !win\n*.mix win -text\n*.mix2 -text win\n*.e eol=crlf\nx.e eol=bogus\n*.b2 text\nx.b2 binary\n*.in text=input eol=crlf\n",
      ),
      ("sub", "[attr]win -text\n*.cmd win\n"),
    ]);
    let crlf = How::Text { auto: false, crlf: true };
    for path in [&b"a.bat"[..], b"a.n", b"a.mix2", b"a.e", b"sub/a.cmd", b"sub/b.bat"] {
      assert_eq!(e.how(path), crlf, "{}", String::from_utf8_lossy(path));
    }
    for path in [&b"keep.bat"[..], b"late.bat", b"a.dat", b"a.mix", b"x.e", b"x.b2", b"other"] {
      assert_eq!(e.how(path), How::AsIs, "{}", String::from_utf8_lossy(path));
    }
    assert_eq!(e.how(b"a.b2"), How::Text { auto: false, crlf: false });
    // `text=input` with `eol=crlf` is CRLF: `eol` decides, as in Git (case 136).
    assert_eq!(e.how(b"a.in"), crlf);
    // A file below the top alone has rules, and no macro of its own making.
    let mut below = eols(&[("sub", "[attr]win text eol=crlf\n*.bat win\n*.txt eol=crlf\n")]);
    assert_eq!(below.how(b"sub/a.bat"), How::AsIs);
    assert_eq!(below.how(b"sub/a.txt"), crlf);
  }

  #[test]
  fn the_nearest_file_and_the_last_line_decide_each_attribute() {
    let mut e = eols(&[
      ("", "* text=auto\n*.bat text eol=crlf\n*.png binary\nfixtures/** eol=lf\n"),
      ("fixtures/crlf", "*.js eol=crlf\nraw.js -text\n"),
    ]);
    assert_eq!(e.how(b"src/main.rs"), How::Text { auto: true, crlf: false });
    assert_eq!(e.how(b"run.bat"), How::Text { auto: false, crlf: true });
    assert_eq!(e.how(b"deep/down/run.bat"), How::Text { auto: false, crlf: true });
    assert_eq!(e.how(b"logo.png"), How::AsIs);
    assert_eq!(e.how(b"fixtures/a.js"), How::Text { auto: true, crlf: false });
    // `eol` from the nearer file, `text=auto` still from the root's.
    assert_eq!(e.how(b"fixtures/crlf/a.js"), How::Text { auto: true, crlf: true });
    assert_eq!(e.how(b"fixtures/crlf/raw.js"), How::AsIs);
    assert!(eols(&[("", "*.rs diff=rust\n")]).none());
    assert_eq!(eols(&[("", "*.txt eol=crlf\n")]).how(b"a.txt"), How::Text { auto: false, crlf: true });
  }

  #[test]
  fn lines_end_as_asked_on_the_way_out_and_with_lf_on_the_way_in() {
    let (crlf, auto) = (How::Text { auto: false, crlf: true }, How::Text { auto: true, crlf: true });
    assert_eq!(to_worktree(crlf, b"a\nb\n"), Some(b"a\r\nb\r\n".to_vec()));
    // A line that has its CR keeps the one it has.
    assert_eq!(to_worktree(crlf, b"a\r\nb\n"), Some(b"a\r\nb\r\n".to_vec()));
    assert_eq!(to_worktree(crlf, b"no newline"), None);
    assert_eq!(to_worktree(How::Text { auto: false, crlf: false }, b"a\n"), None);
    assert_eq!(to_worktree(How::AsIs, b"a\n"), None);
    // Guessing, a file with CRs of its own or with a NUL is left alone.
    assert_eq!(to_worktree(auto, b"a\nb\n"), Some(b"a\r\nb\r\n".to_vec()));
    assert_eq!(to_worktree(auto, b"a\r\nb\n"), None);
    assert_eq!(to_worktree(auto, b"a\n\0b\n"), None);

    assert_eq!(to_store(crlf, b"a\r\nb\r\n"), Some(b"a\nb\n".to_vec()));
    assert_eq!(to_store(How::Text { auto: false, crlf: false }, b"a\r\nb\n"), Some(b"a\nb\n".to_vec()));
    assert_eq!(to_store(crlf, b"a\nb\n"), None);
    assert_eq!(to_store(crlf, b"a\rb\r\n"), Some(b"a\rb\n".to_vec()));
    assert_eq!(to_store(auto, b"a\r\n\0"), None);
    assert_eq!(to_store(How::AsIs, b"a\r\n"), None);
  }
}
