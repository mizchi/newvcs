//! Git in, Git ids out.
//!
//! Import reads a Git repository through the `git` command: the history in
//! topological order with each commit's changes against its first parent,
//! and the blobs those changes name. Every object keeps Git's id next to its
//! own (`Store::map_git`), so nothing has to be hashed with SHA-1 on the way in.
//!
//! The way back is the proof that nothing was lost. A Git tree is written
//! from a manifest directory, a Git commit from the derived root tree, the
//! parents' Git ids and the bytes kept verbatim; the SHA-1 of each must be
//! the id Git gave the original.

use crate::commit::{Commit, root_of};
use crate::manifest::{Entry, MODE_GITLINK, load};
use crate::store::{GitOid, Kind, Store};
use crate::{Id, Result, hex, unhex};
use sha1::{Digest, Sha1};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

/// The real Git, for a repository. When nv is itself standing in for `git`
/// on `PATH` (tools/git-shim), `NV_REAL_GIT` says where the real one is.
pub fn git(repo: &Path) -> Command {
  let mut c = Command::new(std::env::var_os("NV_REAL_GIT").unwrap_or_else(|| "git".into()));
  // A partial clone would otherwise fetch what it lacks, one object at a time.
  c.env("GIT_NO_LAZY_FETCH", "1").arg("-C").arg(repo);
  // What a commit holds is what its ids name. A replacement (`git replace`) is how a person may
  // choose to look at history; read through, it made nv publish one content under a commit whose
  // Git id names another (sixty-fifth round). `git push` does not follow one either.
  c.env("GIT_NO_REPLACE_OBJECTS", "1");
  // The repository is the one named. Inside a hook, or a command a rebase runs, the environment
  // names another repository, index or work tree, and Git would obey it over `-C`.
  for name in [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
  ] {
    c.env_remove(name);
  }
  // Nor does a pathspec mean to nv's own Git what the user's environment would have it mean:
  // `check-ignore` refuses every magic but none (thirtieth round: with `GIT_LITERAL_PATHSPECS`,
  // `nv commit` of a new file failed), and nv names paths, never patterns. The commit Git makes
  // for nv gives these back, for the hooks it runs (`with_users_pathspecs`).
  for name in PATHSPEC_ENV {
    c.env_remove(name);
  }
  c
}

/// What the environment may say of how every pathspec is read.
pub const PATHSPEC_ENV: [&str; 4] = ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS"];

/// Give a command made by `git` back what the user's environment says of pathspecs.
pub fn with_users_pathspecs(c: &mut Command) -> &mut Command {
  for name in PATHSPEC_ENV {
    if let Some(value) = std::env::var_os(name) {
      c.env(name, value);
    }
  }
  // And whether replacements are followed: a hook looks at history as the user does.
  match std::env::var_os("GIT_NO_REPLACE_OBJECTS") {
    Some(theirs) => c.env("GIT_NO_REPLACE_OBJECTS", theirs),
    None => c.env_remove("GIT_NO_REPLACE_OBJECTS"),
  };
  c
}

/// A value of Git's configuration for the repository in `root`, from where Git takes one and in
/// its order: the environment (`GIT_CONFIG_COUNT` and its keys and values, then
/// `GIT_CONFIG_PARAMETERS`), the repository's
/// `.git/config`, then the user's. Read from the files; no process is started. A file one of
/// them includes (`include.path`, or `includeIf` where its condition holds) is read where it is
/// named. The system's file is read last (`system_config`), unless `GIT_CONFIG_NOSYSTEM` says not to.
pub fn config_value(root: &Path, section: &str, key: &str) -> Option<String> {
  configured(root, section, key, || None)
}

/// Whether Git's configuration for the repository in `root` may set a filter: a `[filter` section
/// in any of its files, or a key `filter.` in the environment. A file that includes another, or
/// a key in the environment that includes one, may: it is not followed here, and is taken as
/// setting one. Read from the files; no process is started (PR 46's review: only the
/// repository's own file was read, and a filter of the user's was not followed).
pub fn may_set_filters(root: &Path) -> bool {
  let sets = |text: &str| {
    let text = text.to_ascii_lowercase();
    text.contains("[filter") || text.contains("[include")
  };
  if config_sources(root).iter().any(|file| std::fs::read_to_string(file).is_ok_and(|text| sets(&text))) {
    return true;
  }
  std::env::var("GIT_CONFIG_PARAMETERS").is_ok_and(|text| {
    let text = text.to_ascii_lowercase();
    text.contains("filter.") || text.contains("include")
  }) || std::env::vars().any(|(name, value)| {
    let value = value.to_ascii_lowercase();
    name.starts_with("GIT_CONFIG_KEY_") && (value.starts_with("filter.") || value.starts_with("include"))
  })
}

/// As `config_value`, with what nv keeps of its own for a workspace with no Git beside it
/// (`own`) where Git has the repository's file: under the environment, over the user's files.
pub fn configured(root: &Path, section: &str, key: &str, own: impl FnOnce() -> Option<String>) -> Option<String> {
  configured_as_given(root, section, key, own).map(|value| value.unwrap_or_else(|| "true".to_string()))
}

/// A key as `git config` takes one (`core.autocrlf`, `merge.<name>.driver`), as the section a
/// file writes it under and the key in it.
pub fn config_key(dotted: &str) -> Option<(String, &str)> {
  let (section, rest) = dotted.split_once('.')?;
  Some(match rest.rsplit_once('.') {
    Some((sub, key)) => (format!("{section} \"{sub}\""), key),
    None => (section.to_string(), rest),
  })
}

/// A value as Git reads a boolean (`git_parse_maybe_bool`): `true`, `yes`, `on` or a number other
/// than nought, as Git reads a number (`1k` is one), is true; `false`, `no`, `off`, nought (`0k`)
/// or nothing is false; anything else, blanks around a word included, is none.
pub fn config_bool(value: &str) -> Option<bool> {
  crate::gitconfig::maybe_bool(Some(value.as_bytes()))
}

fn home() -> Option<std::path::PathBuf> {
  std::env::var_os("HOME").map(std::path::PathBuf::from)
}

/// A path of the configuration as Git's `interpolate_path` reads it: `~` up to the first slash
/// is `HOME`, `~user` that user's home, and what follows is put after it as it is written
/// (thirtieth round: `~//excl` was read as `/excl`). None where there is no such home, which Git
/// fails to expand.
pub fn expand_user(path: &str) -> Option<String> {
  let Some(rest) = path.strip_prefix('~') else { return Some(path.to_string()) };
  let (user, after) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
  let home = if user.is_empty() { home()?.to_string_lossy().into_owned() } else { users_home(user)? };
  Some(format!("{home}{after}"))
}

/// The home directory the password database gives a user.
fn users_home(user: &str) -> Option<String> {
  let name = std::ffi::CString::new(user).ok()?;
  let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
  let mut found: *mut libc::passwd = std::ptr::null_mut();
  let mut buf = vec![0 as libc::c_char; 16 * 1024];
  // SAFETY: as in `passwd_name`: the entry's fields point into `buf`, which outlives them here.
  let failed = unsafe { libc::getpwnam_r(name.as_ptr(), &mut entry, buf.as_mut_ptr(), buf.len(), &mut found) };
  if failed != 0 || found.is_null() || entry.pw_dir.is_null() {
    return None;
  }
  Some(unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) }.to_string_lossy().into_owned())
}

/// Whether the condition of an `includeIf` holds for the repository in `root`, as Git decides
/// it. `gitdir:` and `gitdir/i:` are a pattern for where its `.git` is, or would be for a
/// workspace with no Git beside it: `~/` is the user's home, `./` the directory of the file that
/// says so (`beside`), `**/` is put before a pattern that starts with none of these or a slash,
/// and `**` after one that ends in a slash. `onbranch:` is a pattern for the branch it is on.
/// `hasconfig:remote.*.url:` is a pattern for the address of any remote the configuration sets.
/// A condition of another kind does not hold, as to a Git that does not know it.
fn include_applies(condition: &str, root: &Path, beside: Option<&Path>) -> bool {
  use gix_glob::wildmatch::Mode;
  let Some((kind, pattern)) = condition.split_once(':') else { return false };
  let matches = |pattern: &str, text: &str, mode: Mode| gix_glob::wildmatch(pattern.as_bytes().into(), text.as_bytes().into(), mode);
  let closed = |pattern: String| if pattern.ends_with('/') { pattern + "**" } else { pattern };
  match kind {
    "gitdir" | "gitdir/i" => {
      let under = |dir: &Path, rest: &str| format!("{}/{rest}", dir.to_string_lossy().trim_end_matches('/'));
      // The home as it is named and as it really is: either may be how the place is written.
      let patterns: Vec<String> = match (pattern.strip_prefix("~/"), pattern.strip_prefix("./")) {
        (Some(rest), _) => home()
          .iter()
          .flat_map(|home| [std::fs::canonicalize(home).ok(), Some(home.clone())])
          .flatten()
          .map(|home| under(&home, rest))
          .collect(),
        (_, Some(rest)) => beside.iter().map(|dir| under(dir, rest)).collect(),
        _ if pattern.starts_with('/') => vec![pattern.to_string()],
        _ => vec![format!("**/{pattern}")],
      };
      let mode = if kind == "gitdir/i" { Mode::NO_MATCH_SLASH_LITERAL | Mode::IGNORE_CASE } else { Mode::NO_MATCH_SLASH_LITERAL };
      let places: Vec<String> = [std::fs::canonicalize(root).ok(), std::path::absolute(root).ok()]
        .into_iter()
        .flatten()
        .map(|at| at.join(".git").to_string_lossy().into_owned())
        .collect();
      patterns.into_iter().map(closed).any(|pattern| places.iter().any(|place| matches(&pattern, place, mode)))
    }
    "onbranch" => {
      let head =
        std::fs::read_to_string(root.join(".git").join("HEAD")).or_else(|_| std::fs::read_to_string(root.join(".nv").join("git-head")));
      let Some(branch) = head.as_deref().ok().and_then(|head| head.trim().strip_prefix("ref: ")) else { return false };
      matches(&closed(pattern.to_string()), branch.strip_prefix("refs/heads/").unwrap_or(branch), Mode::NO_MATCH_SLASH_LITERAL)
    }
    // Of what the configuration has, Git asks only this.
    "hasconfig" => pattern
      .strip_prefix("remote.*.url:")
      .is_some_and(|pattern| remote_urls(root).iter().any(|url| matches(pattern, url, Mode::NO_MATCH_SLASH_LITERAL))),
    _ => false,
  }
}

/// One entry of Git's configuration, as Git hands it on: its key in Git's form (section and
/// variable in lower case, a subsection as written), its value (none for a key given without
/// `=`), and where it was said: the file as Git names it and the line, or the environment.
#[derive(Debug, Clone)]
pub struct ConfigEntry {
  pub key: String,
  pub value: Option<Vec<u8>>,
  pub file: Option<String>,
  pub line: usize,
}

/// The key `git config` would print for a section as a file writes it (`core`, `merge "name"`)
/// and a variable in it: `merge.name.driver`.
fn key_of(section: &str, key: &str) -> String {
  match section.split_once(' ') {
    Some((name, sub)) => {
      let sub = sub.trim();
      let sub = sub.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(sub);
      format!("{}.{sub}.{}", name.to_ascii_lowercase(), key.to_ascii_lowercase())
    }
    None => format!("{}.{}", section.to_ascii_lowercase(), key.to_ascii_lowercase()),
  }
}

/// A value as nv takes it: a key given without `=` is a switch that is on, and bytes that are
/// not UTF-8 are Latin-1, as Git's commit takes them (`gitconfig::latin1_fixed`).
pub fn value_text(value: Option<&[u8]>) -> String {
  value.map_or_else(|| "true".to_string(), |bytes| crate::gitconfig::latin1_fixed(bytes).0)
}

/// What reading the configuration gathers: every entry of the files, in the order Git reads them
/// (the system's, the user's, the repository's, what each includes where it includes it), then
/// every entry of the environment; and, read strictly, why Git would die.
struct Reading<'a> {
  root: &'a Path,
  strict: bool,
  /// Reading for the addresses of remotes: an `includeIf "hasconfig:…"` is taken as holding.
  for_remotes: bool,
  /// How many files deep the include being read is.
  depth: usize,
  /// The files on the way to the one being read, for a reading that is not strict: one of them
  /// is not read again from inside itself.
  within: Vec<std::path::PathBuf>,
  files: Vec<ConfigEntry>,
  env: Vec<ConfigEntry>,
}

impl Reading<'_> {
  /// A file of configuration, `named` as Git names it in what it says. One that is not there
  /// says nothing, as to Git.
  fn file(&mut self, named: &str, in_env: bool) -> std::result::Result<(), String> {
    use crate::gitconfig::Stop;
    let path = Path::new(named);
    let Ok(bytes) = std::fs::read(path) else { return Ok(()) };
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !self.strict && self.within.contains(&real) {
      return Ok(());
    }
    self.within.push(real.clone());
    let beside = real.parent().map(Path::to_path_buf);
    let mut failed = None;
    let read = crate::gitconfig::parse(&bytes, &mut |key, value, line| {
      let entry = ConfigEntry { key: key.to_string(), value: value.map(<[u8]>::to_vec), file: Some(named.to_string()), line };
      if in_env {
        self.env.push(entry)
      } else {
        self.files.push(entry)
      }
      match self.include(key, value, Some(named), beside.as_deref(), in_env) {
        Ok(()) => Ok(()),
        Err(Included::Error(said)) => Err(Stop::Bad { line, said }),
        Err(Included::Die(why)) => Err(Stop::Die(why)),
      }
    });
    self.within.pop();
    match read {
      Ok(()) => {}
      Err(Stop::Bad { line, said }) => failed = Some(format!("{said}fatal: bad config line {line} in file {named}")),
      Err(Stop::Die(why)) => failed = Some(why),
    }
    failed.map_or(Ok(()), Err)
  }

  /// What an entry includes, if it is `include.path`, or `includeIf.<condition>.path` where the
  /// condition holds: the file is read here, where the entry stands.
  fn include(
    &mut self,
    key: &str,
    value: Option<&[u8]>,
    from: Option<&str>,
    beside: Option<&Path>,
    in_env: bool,
  ) -> std::result::Result<(), Included> {
    let applies = if key == "include.path" {
      true
    } else if let Some(condition) = key.strip_prefix("includeif.").and_then(|rest| rest.strip_suffix(".path")) {
      if condition.starts_with("hasconfig:") && self.for_remotes {
        condition.starts_with(HASCONFIG_URL)
      } else {
        include_applies(condition, self.root, beside)
      }
    } else {
      return Ok(());
    };
    if !applies {
      return Ok(());
    }
    let Some(value) = value else { return Err(Included::Error("error: missing value for 'include.path'\n".into())) };
    let named = value_text(Some(value));
    let Some(expanded) = expand_user(&named) else {
      return Err(Included::Error(format!("error: could not expand include path '{named}'\n")));
    };
    let path = match expanded {
      expanded if Path::new(&expanded).is_absolute() => expanded,
      // Beside the file that names it, as that file was named.
      _ => match from {
        Some(from) => match from.rfind('/') {
          Some(slash) => format!("{}{named}", &from[..=slash]),
          None => named.clone(),
        },
        None => return Err(Included::Error("error: relative config includes must come from files\n".into())),
      },
    };
    if !Path::new(&path).exists() {
      return Ok(());
    }
    // A directory is no file Git can read (thirtieth round: nv went on, an empty path included).
    if Path::new(&path).is_dir() {
      return Err(Included::Error(format!("warning: unable to access '{path}': Is a directory\n")));
    }
    self.depth += 1;
    if self.depth > INCLUDES_DEEP {
      self.depth -= 1;
      if !self.strict {
        return Ok(());
      }
      return Err(Included::Die(format!(
        "fatal: exceeded maximum include depth ({INCLUDES_DEEP}) while including\n\t{path}\nfrom\n\t{}\nThis might be due to circular includes.",
        from.unwrap_or("the command line")
      )));
    }
    let read = self.file(&path, in_env);
    self.depth -= 1;
    read.map_err(Included::Die)
  }

  /// What the environment says: the pairs of `GIT_CONFIG_COUNT`, then those of
  /// `GIT_CONFIG_PARAMETERS`, which is how `git -c <key>=<value>` hands configuration to the
  /// commands it starts (twenty-eighth round). What Git cannot read of it is an error there.
  fn environment(&mut self) -> std::result::Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let fail = |said: String| format!("error: {said}\nfatal: unable to parse command-line config");
    let mut pairs: Vec<(Vec<u8>, Option<Vec<u8>>)> = Vec::new();
    if let Some(count) = std::env::var_os("GIT_CONFIG_COUNT") {
      let count = crate::gitconfig::count(&count.to_string_lossy()).map_err(fail)?;
      for n in 0..count {
        let Some(key) = std::env::var_os(format!("GIT_CONFIG_KEY_{n}")) else {
          return Err(fail(format!("missing config key GIT_CONFIG_KEY_{n}")));
        };
        let Some(value) = std::env::var_os(format!("GIT_CONFIG_VALUE_{n}")) else {
          return Err(fail(format!("missing config value GIT_CONFIG_VALUE_{n}")));
        };
        pairs.push((key.as_bytes().to_vec(), Some(value.as_bytes().to_vec())));
      }
    }
    // Read whole before anything of it is taken: Git parses it as it goes, and stops at what it
    // cannot, but the pairs of the count before it are taken by then all the same.
    let parameters = std::env::var_os("GIT_CONFIG_PARAMETERS").map(|text| crate::gitconfig::parameters(text.as_bytes()));
    let taken = |pairs: Vec<(Vec<u8>, Option<Vec<u8>>)>, this: &mut Self| -> std::result::Result<(), String> {
      for (key, value) in pairs {
        let key = crate::gitconfig::canonical_key(&key).map_err(fail)?;
        this.env.push(ConfigEntry { key: key.clone(), value: value.clone(), file: None, line: 0 });
        match this.include(&key, value.as_deref(), None, None, true) {
          Ok(()) => {}
          Err(Included::Error(said)) => return Err(format!("{said}fatal: unable to parse command-line config")),
          Err(Included::Die(why)) => return Err(why),
        }
      }
      Ok(())
    };
    taken(pairs, self)?;
    match parameters {
      Some(Ok(pairs)) => taken(pairs, self),
      Some(Err(said)) => Err(fail(said)),
      None => Ok(()),
    }
  }
}

/// Why an include was not read.
enum Included {
  /// An error of the entry that names it: Git says this and gives up on the line.
  Error(String),
  /// What Git says as it dies, whole.
  Die(String),
}

/// The files of the configuration in the order Git reads them, each as Git names it: the
/// system's, the user's (`$XDG_CONFIG_HOME/git/config`, then `~/.gitconfig`, or the one
/// `GIT_CONFIG_GLOBAL` names), the repository's.
fn config_sources(root: &Path) -> Vec<String> {
  let home = home();
  let global: Vec<std::path::PathBuf> = match std::env::var_os("GIT_CONFIG_GLOBAL") {
    Some(file) => vec![std::path::PathBuf::from(file)],
    None => {
      let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|xdg| !xdg.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
      xdg.map(|x| x.join("git").join("config")).into_iter().chain(home.iter().map(|h| h.join(".gitconfig"))).collect()
    }
  };
  system_config()
    .into_iter()
    .chain(global)
    .chain(std::iter::once(root.join(".git").join("config")))
    .map(|path| path.to_string_lossy().into_owned())
    .collect()
}

/// Everything Git's configuration for `root` says, files then environment; read strictly, the
/// first thing Git would die of stops it, and is what is said.
fn read_config(root: &Path, strict: bool, for_remotes: bool) -> (Vec<ConfigEntry>, Vec<ConfigEntry>, Option<String>) {
  let mut reading = Reading { root, strict, for_remotes, depth: 0, within: Vec::new(), files: Vec::new(), env: Vec::new() };
  let mut failed = None;
  for file in config_sources(root) {
    if let Err(why) = reading.file(&file, false) {
      failed = Some(why);
      if strict {
        break;
      }
    }
  }
  if (failed.is_none() || !strict)
    && let Err(why) = reading.environment()
  {
    failed = failed.or(Some(why));
  }
  (reading.files, reading.env, failed)
}

/// Every value Git's configuration for `root` gives a key that may be given many times
/// (`merge.suppressDest`), in the order Git reads them.
pub fn config_values(root: &Path, section: &str, key: &str) -> Vec<Option<String>> {
  let wanted = key_of(section, key);
  let (files, env, _) = read_config(root, false, false);
  files.iter().chain(&env).filter(|entry| entry.key == wanted).map(|entry| entry.value.as_deref().map(|v| value_text(Some(v)))).collect()
}

/// The value Git's configuration gives the last of these keys it sets (each in Git's form, the
/// section and the variable in lower case), as a key with two names is read.
pub fn config_last(root: &Path, keys: &[&str]) -> Option<String> {
  let (files, env, _) = read_config(root, false, false);
  files.iter().chain(&env).rev().find(|entry| keys.contains(&entry.key.as_str())).map(|entry| value_text(entry.value.as_deref()))
}

/// The value of a key as Git's configuration gives it, bytes as they are: the environment's,
/// then what nv keeps of its own (`own`), then the files'; `Some(None)` for a key given without
/// `=`.
pub fn configured_bytes(root: &Path, section: &str, key: &str, own: impl FnOnce() -> Option<String>) -> Option<Option<Vec<u8>>> {
  let wanted = key_of(section, key);
  let (files, env, _) = read_config(root, false, false);
  let last = |entries: &[ConfigEntry]| entries.iter().rev().find(|entry| entry.key == wanted).map(|entry| entry.value.clone());
  last(&env).or_else(|| own().map(|own| Some(own.into_bytes()))).or_else(|| last(&files))
}

/// The value of a key as `git config <key>` prints it; `Some(None)` for a key given without `=`,
/// which Git prints as an empty line.
pub fn configured_as_given(root: &Path, section: &str, key: &str, own: impl FnOnce() -> Option<String>) -> Option<Option<String>> {
  configured_bytes(root, section, key, own).map(|value| value.map(|bytes| value_text(Some(&bytes))))
}

/// Keys Git reads as text for every command (`git_default_config`): given without a value, each
/// is an error Git dies of.
const TEXT_FOR_EVERY_COMMAND: &[&str] = &[
  "user.name",
  "user.email",
  "author.name",
  "author.email",
  "committer.name",
  "committer.email",
  "core.checkstat",
  "core.attributesfile",
  "core.hookspath",
  "core.abbrev",
  "core.disambiguate",
  "core.notesref",
  "core.editor",
  "core.commentchar",
  "core.commentstring",
  "core.askpass",
  "core.excludesfile",
  "core.whitespace",
  "core.fsync",
  "core.fsyncmethod",
  "core.createobject",
  "core.checkroundtripencoding",
  "i18n.commitencoding",
  "i18n.logoutputencoding",
  "branch.autosetuprebase",
  "push.default",
  "mailmap.file",
  "mailmap.blob",
];

/// Keys Git reads as a path for every command (`git_config_pathname`): a home it cannot find
/// (`~user`) is an error Git dies of.
const PATH_FOR_EVERY_COMMAND: &[&str] = &["core.excludesfile", "core.attributesfile", "core.hookspath", "mailmap.file"];

/// Keys Git reads as a path only for some commands.
fn path_for(command: &str) -> &'static [&'static str] {
  match command {
    "commit" => &["commit.template"],
    _ => &[],
  }
}

/// How Git reads a value it dies of where it cannot read it.
#[derive(Clone, Copy)]
enum ReadAs {
  /// `git_config_bool`.
  Bool,
  /// `git_config_int`.
  Int,
  /// `git_config_int`, and less than nought an error of the entry (`diff.context`).
  NotNegative,
  /// `git_config_ulong`.
  Ulong,
  /// `git_config_bool_or_int`: a word of a boolean, or else a number.
  BoolOrInt,
  /// One of these words (in any case where `true`), or else a boolean (`core.autocrlf`'s
  /// `input`; `git_config_colorbool`'s `never`, `always` and `auto`).
  WordOrBool(&'static [&'static str], bool),
  /// One of these words, or an error of the entry that says this.
  Word(&'static [&'static str], &'static str),
  /// `core.abbrev`: `auto`, a false word, or a number from 4 to 40.
  Abbrev,
  /// `status.showUntrackedFiles`, as Git 2.46 and later read it: a boolean (false is `no`, true
  /// `normal`), or `no`, `normal` or `all`.
  Untracked,
  /// As the key's own reader reads it (`own_reading`).
  Own,
}

/// Which commands read a key.
#[derive(Clone, Copy)]
enum Readers {
  Every,
  /// Every command that reads the repository's settings: not `branch`, `tag` or `init`.
  Settings,
  Only(&'static [&'static str]),
}

const STATUSES: Readers = Readers::Only(&["status", "commit"]);
const DIFFS: Readers = Readers::Only(&["status", "commit", "log", "diff", "show", "merge", "pull"]);
const LOGS: Readers = Readers::Only(&["log", "show"]);
const MERGES: Readers = Readers::Only(&["merge", "pull"]);
const COLOUR: ReadAs = ReadAs::WordOrBool(&["never", "always", "auto"], true);
const RENAMES: ReadAs = ReadAs::WordOrBool(&["copies", "copy"], true);

/// The keys whose values Git reads as something it dies of where it cannot read it, and the
/// commands that read each, as Git 2.43 was found to die of `bogus` in each (thirtieth round: nv
/// went on, and committed): `git_default_config` for every command, the repository's settings,
/// and what each command reads of its own. `advice.*` is in `ADVICE`. Where Git 2.56 reads a key
/// otherwise, it is as 2.56 has it: `core.bigFileThreshold` is read only where Git hashes or
/// diffs a file's content, which depends on what is on disk, and is not here; `merge.stat` and
/// `merge.diffstat` Git dies of no value of; `core.maxTreeDepth` is not read by a `branch` that
/// lists branches, so it is taken to be among the repository's settings (case 152).
const CHECKED: &[(&str, ReadAs, Readers)] = &[
  ("core.filemode", ReadAs::Bool, Readers::Every),
  ("core.ignorecase", ReadAs::Bool, Readers::Every),
  ("core.trustctime", ReadAs::Bool, Readers::Every),
  ("core.quotepath", ReadAs::Bool, Readers::Every),
  ("core.symlinks", ReadAs::Bool, Readers::Every),
  ("core.bare", ReadAs::Bool, Readers::Every),
  ("core.precomposeunicode", ReadAs::Bool, Readers::Every),
  ("core.protecthfs", ReadAs::Bool, Readers::Every),
  ("core.protectntfs", ReadAs::Bool, Readers::Every),
  ("core.sparsecheckout", ReadAs::Bool, Readers::Every),
  ("core.preloadindex", ReadAs::Bool, Readers::Every),
  ("core.fsyncobjectfiles", ReadAs::Bool, Readers::Every),
  ("core.warnambiguousrefs", ReadAs::Bool, Readers::Every),
  ("user.useconfigonly", ReadAs::Bool, Readers::Every),
  ("color.pager", ReadAs::Bool, Readers::Every),
  ("color.advice", COLOUR, Readers::Every),
  ("core.autocrlf", ReadAs::WordOrBool(&["input"], true), Readers::Every),
  ("core.safecrlf", ReadAs::WordOrBool(&["warn"], true), Readers::Every),
  ("core.logallrefupdates", ReadAs::WordOrBool(&["always"], true), Readers::Every),
  ("branch.autosetupmerge", ReadAs::WordOrBool(&["always", "inherit", "simple"], false), Readers::Every),
  (
    "branch.autosetuprebase",
    ReadAs::Word(&["never", "local", "remote", "always"], "malformed value for branch.autosetuprebase"),
    Readers::Every,
  ),
  (
    "push.default",
    ReadAs::Word(
      &["nothing", "matching", "simple", "upstream", "tracking", "current"],
      "malformed value for push.default: {}\nerror: must be one of nothing, matching, simple, upstream or current",
    ),
    Readers::Every,
  ),
  ("core.compression", ReadAs::Int, Readers::Every),
  ("core.loosecompression", ReadAs::Int, Readers::Every),
  ("core.abbrev", ReadAs::Abbrev, Readers::Every),
  ("core.deltabasecachelimit", ReadAs::Ulong, Readers::Every),
  ("core.packedgitlimit", ReadAs::Ulong, Readers::Every),
  ("core.packedgitwindowsize", ReadAs::Ulong, Readers::Every),
  ("core.commitgraph", ReadAs::Bool, Readers::Settings),
  ("core.multipackindex", ReadAs::Bool, Readers::Settings),
  ("fetch.writecommitgraph", ReadAs::Bool, Readers::Settings),
  ("feature.manyfiles", ReadAs::Bool, Readers::Settings),
  ("feature.experimental", ReadAs::Bool, Readers::Settings),
  ("core.maxtreedepth", ReadAs::Int, Readers::Settings),
  ("index.version", ReadAs::Int, Readers::Settings),
  // A boolean (true: as many as the machine has) or a number (`repo_config_get_index_threads`).
  (
    "index.threads",
    ReadAs::BoolOrInt,
    Readers::Only(&["status", "commit", "diff", "add", "checkout", "switch", "merge", "pull", "blame", "reset"]),
  ),
  ("color.ui", COLOUR, Readers::Only(&["status", "commit", "log", "diff", "branch", "add", "show", "merge", "pull", "tag"])),
  ("color.branch", COLOUR, Readers::Only(&["branch"])),
  ("color.status", COLOUR, STATUSES),
  ("status.short", ReadAs::Bool, STATUSES),
  ("status.branch", ReadAs::Bool, STATUSES),
  ("status.relativepaths", ReadAs::Bool, STATUSES),
  ("status.aheadbehind", ReadAs::Bool, STATUSES),
  ("status.showstash", ReadAs::Bool, STATUSES),
  ("status.displaycommentprefix", ReadAs::Bool, STATUSES),
  ("status.renames", RENAMES, STATUSES),
  ("status.renamelimit", ReadAs::Int, STATUSES),
  ("status.submodulesummary", ReadAs::BoolOrInt, STATUSES),
  ("status.showuntrackedfiles", ReadAs::Untracked, STATUSES),
  ("color.diff", COLOUR, DIFFS),
  ("diff.noprefix", ReadAs::Bool, DIFFS),
  ("diff.mnemonicprefix", ReadAs::Bool, DIFFS),
  ("diff.relative", ReadAs::Bool, DIFFS),
  ("diff.suppressblankempty", ReadAs::Bool, DIFFS),
  ("diff.autorefreshindex", ReadAs::Bool, DIFFS),
  ("diff.renames", RENAMES, DIFFS),
  ("diff.context", ReadAs::NotNegative, DIFFS),
  ("diff.interhunkcontext", ReadAs::NotNegative, DIFFS),
  ("diff.statgraphwidth", ReadAs::Int, DIFFS),
  ("diff.statnamewidth", ReadAs::Int, DIFFS),
  ("diff.renamelimit", ReadAs::Int, DIFFS),
  ("diff.algorithm", ReadAs::Word(&["myers", "default", "minimal", "patience", "histogram"], ""), DIFFS),
  (
    "diff.colormoved",
    ReadAs::Word(
      &["no", "default", "blocks", "zebra", "dimmed-zebra", "dimmed_zebra", "plain", "false", "true"],
      "color moved setting must be one of 'no', 'default', 'blocks', 'zebra', 'dimmed-zebra', 'plain'",
    ),
    DIFFS,
  ),
  ("diff.indentheuristic", ReadAs::Bool, Readers::Only(&["status", "commit", "log", "diff", "show", "merge", "pull", "blame"])),
  ("log.showroot", ReadAs::Bool, LOGS),
  ("log.follow", ReadAs::Bool, LOGS),
  ("log.mailmap", ReadAs::Bool, LOGS),
  ("log.abbrevcommit", ReadAs::Bool, LOGS),
  ("log.showsignature", ReadAs::Bool, LOGS),
  ("grep.linenumber", ReadAs::Bool, LOGS),
  ("blame.blankboundary", ReadAs::Bool, Readers::Only(&["blame"])),
  ("blame.showroot", ReadAs::Bool, Readers::Only(&["blame"])),
  ("blame.showemail", ReadAs::Bool, Readers::Only(&["blame"])),
  ("commit.verbose", ReadAs::BoolOrInt, Readers::Only(&["commit"])),
  ("commit.status", ReadAs::Bool, Readers::Only(&["commit"])),
  ("commit.gpgsign", ReadAs::Bool, Readers::Only(&["commit", "merge", "pull"])),
  ("merge.log", ReadAs::BoolOrInt, MERGES),
  ("merge.autostash", ReadAs::Bool, MERGES),
  ("add.ignoreerrors", ReadAs::Bool, Readers::Only(&["add"])),
  ("add.ignore-errors", ReadAs::Bool, Readers::Only(&["add"])),
  ("checkout.guess", ReadAs::Bool, Readers::Only(&["checkout", "switch"])),
  ("checkout.workers", ReadAs::Int, Readers::Only(&["checkout", "switch"])),
  ("checkout.thresholdforparallelism", ReadAs::Int, Readers::Only(&["checkout", "switch", "restore"])),
  ("diff.wserrorhighlight", ReadAs::Own, DIFFS),
  ("diff.colormovedws", ReadAs::Own, DIFFS),
  (
    "diff.ignoresubmodules",
    ReadAs::Own,
    Readers::Only(&["status", "commit", "log", "diff", "show", "merge", "pull", "checkout", "switch", "restore"]),
  ),
  ("log.diffmerges", ReadAs::Own, LOGS),
  ("grep.patterntype", ReadAs::Own, Readers::Only(&["log", "show", "grep"])),
];

/// How Git reads a key of its own way (`ReadAs::Own`), and how it dies of a value it cannot: as
/// Git 2.50 has it (thirty-first round: nv went on where Git died of each given `true`).
fn own_reading(key: &str, value: Option<&[u8]>) -> Option<Unread> {
  let missing = || Some(Unread::Entry(format!("error: missing value for '{key}'\n")));
  let text = value.map(|value| value_text(Some(value)));
  match key {
    // A list of words, each followed by a comma or the end (`parse_ws_error_highlight`).
    "diff.wserrorhighlight" => {
      let Some(text) = text else { return missing() };
      let mut rest = text.as_str();
      while !rest.is_empty() {
        let word = ["none", "default", "all", "new", "old", "context"]
          .into_iter()
          .find(|word| rest.strip_prefix(word).is_some_and(|after| after.is_empty() || after.starts_with(',')));
        let Some(word) = word else {
          return Some(Unread::Entry(format!("error: unknown value for config '{key}': {text}\n")));
        };
        rest = &rest[word.len()..];
        rest = rest.strip_prefix(',').unwrap_or(rest);
      }
      None
    }
    // Words split at commas and trimmed, each said where it is none (`parse_color_moved_ws`).
    "diff.colormovedws" => {
      let Some(text) = text else { return missing() };
      let mut said = String::new();
      let (mut indent, mut spaces) = (false, false);
      for word in text.split(',').map(|word| word.trim_matches(|c: char| c.is_ascii_whitespace())) {
        match word {
          "no" => (indent, spaces) = (false, false),
          "ignore-space-change" | "ignore-space-at-eol" | "ignore-all-space" => spaces = true,
          "allow-indentation-change" => indent = true,
          _ => said.push_str(&format!(
            "error: unknown color-moved-ws mode '{word}', possible values are 'ignore-space-change', 'ignore-space-at-eol', 'ignore-all-space', 'allow-indentation-change'\n"
          )),
        }
      }
      if indent && spaces {
        said.push_str("error: color-moved-ws: allow-indentation-change cannot be combined with other whitespace modes\n");
      }
      (!said.is_empty()).then_some(Unread::Entry(said))
    }
    "diff.ignoresubmodules" => match text {
      None => missing(),
      Some(text) if ["all", "untracked", "dirty", "none"].contains(&text.as_str()) => None,
      Some(text) => Some(Unread::Said(format!("fatal: bad --ignore-submodules argument: {text}"))),
    },
    "log.diffmerges" => match text {
      None => missing(),
      Some(text) => {
        let words = ["off", "none", "1", "first-parent", "separate", "c", "combined", "cc", "dense-combined", "r", "remerge", "m", "on"];
        (!words.contains(&text.as_str())).then(|| Unread::Entry(String::new()))
      }
    },
    // Without a value Git reads nothing there, and falls over: not something to say as it does.
    "grep.patterntype" => text
      .filter(|text| !["default", "basic", "extended", "fixed", "perl"].contains(&text.as_str()))
      .map(|text| Unread::Said(format!("fatal: bad grep.patterntype argument: {text}"))),
    _ => None,
  }
}

/// A key as Git names it where it dies of its value: as asked for, where that is not as written
/// in lower case (`git_config_get_int`).
fn named_as(key: &str) -> &str {
  match key {
    "checkout.thresholdforparallelism" => "checkout.thresholdForParallelism",
    _ => key,
  }
}

/// The advice Git knows, each read as a boolean by every command: Git 2.43's, found by asking it,
/// and those later Gits added that nv was told of (`forceDeleteBranch`, `mergeConflict`,
/// `defaultBranchName`, `refSyntax`, `rebaseTodoError`, `sparseIndexExpanded`,
/// `submoduleMergeConflict`, `fetchRemoteHEADWarn`). An advice Git does not know it passes over.
const ADVICE: &[&str] = &[
  "addembeddedrepo",
  "addemptypathspec",
  "addignoredfile",
  "ambiguousfetchrefspec",
  "amworkdir",
  "checkoutambiguousremotebranchname",
  "commitbeforemerge",
  "detachedhead",
  "diverging",
  "fetchshowforcedupdates",
  "graftfiledeprecated",
  "ignoredhook",
  "implicitidentity",
  "nestedtag",
  "objectnamewarning",
  "pushalreadyexists",
  "pushfetchfirst",
  "pushneedsforce",
  "pushnonffcurrent",
  "pushnonffmatching",
  "pushrefneedsupdate",
  "pushunqualifiedrefname",
  "pushupdaterejected",
  "pushnonfastforward",
  "resetnorefresh",
  "resolveconflict",
  "rmhints",
  "sequencerinuse",
  "setupstreamfailure",
  "skippedcherrypicks",
  "statusaheadbehindwarning",
  "statushints",
  "statusuoption",
  "submodulesnotupdated",
  "submodulealternateerrorstrategydie",
  "suggestdetachinghead",
  "updatesparsepath",
  "waitingforeditor",
  "worktreeaddorphan",
  "forcedeletebranch",
  "mergeconflict",
  "defaultbranchname",
  "refsyntax",
  "rebasetodoerror",
  "sparseindexexpanded",
  "submodulemergeconflict",
  "fetchremoteheadwarn",
];

/// How Git dies of a value it cannot read.
enum Unread {
  /// `die_bad_bool`.
  Bool,
  /// `die_bad_number`.
  Number(crate::gitconfig::BadNumber),
  /// An error of the entry (what Git says first, if anything), and the command dies of the entry.
  Entry(String),
  /// What Git dies with, all of it.
  Said(String),
}

/// Whether Git reads `value` as `read` reads it, and how it dies where it does not.
fn unread(read: ReadAs, value: Option<&[u8]>) -> Option<Unread> {
  use crate::gitconfig::{bool_text, maybe_bool, parse_signed, parse_unsigned};
  let int = |value: Option<&[u8]>| parse_signed(value.unwrap_or_default(), i32::MAX as i64).map_err(Unread::Number);
  let word_is = |words: &[&str], value: &[u8], any_case: bool| {
    words.iter().any(|word| if any_case { value.eq_ignore_ascii_case(word.as_bytes()) } else { value == word.as_bytes() })
  };
  match read {
    ReadAs::Bool => maybe_bool(value).is_none().then_some(Unread::Bool),
    ReadAs::Int => int(value).err(),
    ReadAs::NotNegative => match int(value) {
      Ok(n) if n < 0 => Some(Unread::Entry(String::new())),
      Ok(_) => None,
      Err(bad) => Some(bad),
    },
    ReadAs::Ulong => parse_unsigned(value.unwrap_or_default(), u64::MAX).err().map(Unread::Number),
    ReadAs::BoolOrInt => match bool_text(value) {
      Some(_) => None,
      None => int(value).err(),
    },
    ReadAs::WordOrBool(words, any_case) => match value {
      Some(value) if word_is(words, value, any_case) => None,
      _ => maybe_bool(value).is_none().then_some(Unread::Bool),
    },
    ReadAs::Word(words, error) => {
      let fits = value.is_some_and(|value| word_is(words, value, error.is_empty()));
      let said = || if error.is_empty() { String::new() } else { format!("error: {}\n", error.replace("{}", &value_text(value))) };
      (!fits).then(|| Unread::Entry(said()))
    }
    ReadAs::Abbrev => match value {
      Some(value) if value.eq_ignore_ascii_case(b"auto") => None,
      _ if bool_text(value) == Some(false) => None,
      _ => match int(value) {
        Ok(n) if !(4..=40).contains(&n) => Some(Unread::Entry(format!("error: abbrev length out of range: {n}\n"))),
        Ok(_) => None,
        Err(bad) => Some(bad),
      },
    },
    ReadAs::Untracked => {
      let mode = match maybe_bool(value) {
        Some(false) => Some(&b"no"[..]),
        Some(true) => Some(&b"normal"[..]),
        None => value,
      };
      let known = mode.is_some_and(|mode| matches!(mode, b"no" | b"normal" | b"all"));
      (!known).then(|| Unread::Entry(format!("error: Invalid untracked files mode '{}'\n", value_text(value))))
    }
    // Read by the key, in `config_failure`.
    ReadAs::Own => None,
  }
}

/// How Git reads the value of `key` for `command`, if it dies of one it cannot read.
fn checked_as(key: &str, command: &str) -> Option<ReadAs> {
  if let Some(advice) = key.strip_prefix("advice.") {
    return ADVICE.contains(&advice).then_some(ReadAs::Bool);
  }
  let (_, read, readers) = CHECKED.iter().find(|(name, ..)| *name == key)?;
  let reads = match readers {
    Readers::Every => true,
    Readers::Settings => !matches!(command, "branch" | "tag" | "init"),
    Readers::Only(commands) => commands.contains(&command),
  };
  reads.then_some(*read)
}

/// Keys Git reads as text only for some commands.
fn text_for(command: &str) -> &'static [&'static str] {
  match command {
    // `status.showUntrackedFiles` with no value is true to Git 2.56, and so `normal` (2.43 died).
    "commit" => &["commit.cleanup", "commit.template"],
    "merge" | "pull" => &["commit.cleanup", "merge.conflictstyle", "merge.default", "merge.suppressdest"],
    "checkout" | "switch" => &["merge.conflictstyle"],
    "init" | "clone" => &["init.defaultbranch", "init.templatedir"],
    _ => &[],
  }
}

/// What Git would say of its configuration for `root` before it ran `command`, and die of: what
/// it cannot read of a file or of the environment, a key it reads as text given without a
/// value, a comment character of more than one. `Ok` has what it says and goes on from (a key of
/// a file with no section). Read before anything is done, so that nothing is (twenty-ninth
/// round: nv read past all of it, and committed).
pub fn config_failure(root: &Path, command: &str) -> std::result::Result<Vec<String>, String> {
  if let Some(why) = env_failure() {
    return Err(why);
  }
  let (files, env, failed) = read_config(root, true, false);
  if let Some(why) = failed {
    return Err(why);
  }
  let mut said = Vec::new();
  // `git config` reads what it is asked for, and nothing as text.
  if command == "config" {
    return Ok(said);
  }
  let dies = |entry: &ConfigEntry, error: String| {
    let why = match &entry.file {
      Some(file) => format!("bad config variable '{}' in file '{file}' at line {}", entry.key, entry.line),
      None => format!("unable to parse '{}' from command-line config", entry.key),
    };
    Err(format!("error: {error}\nfatal: {why}"))
  };
  for entry in files.iter().chain(&env) {
    if !entry.key.contains('.') {
      said.push(format!("error: key does not contain a section: {}", entry.key));
      continue;
    }
    let key = entry.key.as_str();
    if entry.value.is_none() && (TEXT_FOR_EVERY_COMMAND.contains(&key) || text_for(command).contains(&key)) {
      return dies(entry, format!("missing value for '{key}'"));
    }
    if let Some(read) = checked_as(key, command)
      && let Some(unread) =
        if matches!(read, ReadAs::Own) { own_reading(key, entry.value.as_deref()) } else { unread(read, entry.value.as_deref()) }
    {
      let value = entry.value.as_deref().map(|value| value_text(Some(value))).unwrap_or_default();
      return Err(match unread {
        Unread::Bool => format!("fatal: bad boolean config value '{value}' for '{key}'"),
        Unread::Number(bad) => {
          let file = entry.file.as_ref().map(|file| format!(" in file {file}")).unwrap_or_default();
          format!("fatal: bad numeric config value '{value}' for '{}'{file}: {}", named_as(key), bad.said())
        }
        Unread::Said(said) => said,
        Unread::Entry(said) => match &entry.file {
          Some(file) => format!("{said}fatal: bad config variable '{key}' in file '{file}' at line {}", entry.line),
          None => format!("{said}fatal: unable to parse '{key}' from command-line config"),
        },
      });
    }
    if let Some(value) = &entry.value
      && (PATH_FOR_EVERY_COMMAND.contains(&key) || path_for(command).contains(&key))
    {
      let value = value_text(Some(value));
      if expand_user(&value).is_none() {
        return Err(format!("fatal: failed to expand user dir in: '{value}'"));
      }
    }
    // A comment string of any length, as Git 2.45 and later take it (2.43 took one ASCII
    // character and died of more): only an empty one, or one with a line feed in it, is died of,
    // with Git's words, which name the key as it is read (`core.commentchar`).
    if (key == "core.commentchar" || key == "core.commentstring")
      && let Some(value) = &entry.value
    {
      if value.is_empty() {
        return dies(entry, format!("{key} must have at least one character"));
      }
      if value.contains(&b'\n') {
        return dies(entry, format!("{key} cannot contain newline"));
      }
    }
  }
  Ok(said)
}

/// What a line of a message begins with to be a comment, as the last of `core.commentChar` and
/// `core.commentString` that the configuration sets says (one setting to Git 2.55, as its
/// source reads them); none where neither is set. `auto` is as it is given.
pub fn comment_string(root: &Path) -> Option<String> {
  let (files, env, _) = read_config(root, false, false);
  files
    .iter()
    .chain(&env)
    .filter(|entry| entry.key == "core.commentchar" || entry.key == "core.commentstring")
    .filter_map(|entry| entry.value.as_deref().map(|value| value_text(Some(value))))
    .next_back()
}

/// What Git says, and dies of, when it first merges a file by its lines and its configuration
/// sets a merge driver's command, name or what it does within a merge without a value
/// (`read_merge_config`).
pub fn merge_driver_failure(root: &Path) -> Option<String> {
  let (files, env, _) = read_config(root, false, false);
  files.iter().chain(&env).find_map(|entry| {
    let field = entry.key.strip_prefix("merge.").and_then(|rest| rest.rsplit_once('.')).map(|(_, field)| field)?;
    if entry.value.is_some() || !matches!(field, "driver" | "name" | "recursive") {
      return None;
    }
    let error = if field == "driver" { format!("{}: lacks value", entry.key) } else { format!("missing value for '{}'", entry.key) };
    let why = match &entry.file {
      Some(file) => format!("bad config variable '{}' in file '{file}' at line {}", entry.key, entry.line),
      None => format!("unable to parse '{}' from command-line config", entry.key),
    };
    Some(format!("error: {error}\nfatal: {why}"))
  })
}

/// What Git says, and dies of, when it begins a merge of trees (`init_merge_options`), which a
/// fast-forward is not: the last value of each of these keys, read as a number (thirty-first
/// round: nv merged where Git died of `merge.verbosity=true`).
pub fn merge_options_failure(root: &Path) -> Option<String> {
  let (files, env, _) = read_config(root, false, false);
  ["merge.verbosity", "diff.renamelimit", "merge.renamelimit"].into_iter().find_map(|key| {
    let entry = files.iter().chain(&env).rfind(|entry| entry.key == key)?;
    let Some(Unread::Number(bad)) = unread(ReadAs::Int, entry.value.as_deref()) else { return None };
    let value = entry.value.as_deref().map(|value| value_text(Some(value))).unwrap_or_default();
    let file = entry.file.as_ref().map(|file| format!(" in file {file}")).unwrap_or_default();
    Some(format!("fatal: bad numeric config value '{value}' for '{key}'{file}: {}", bad.said()))
  })
}

/// The one `hasconfig:` condition there is. Another is false, and what it would include is not
/// read for addresses either.
const HASCONFIG_URL: &str = "hasconfig:remote.*.url:";

/// Every remote's address the configuration of the repository in `root` sets, as Git gathers
/// them for `includeIf "hasconfig:remote.*.url:"`: from the environment and from every file, with
/// what each includes, an `includeIf` under `hasconfig:` taken as holding. (Git stops with an
/// error where a file such an `includeIf` includes sets an address; this takes the address.)
fn remote_urls(root: &Path) -> Vec<String> {
  let mut urls = Vec::new();
  // With no Git beside it, the workspace's `origin` is what `nv git remote` says it is: the Git
  // repository `nv git clone` made it from, or the server `nv remote` set. Git's clone writes
  // that into the configuration; nv keeps it in `.nv`.
  if !root.join(".git").exists() {
    let meta = root.join(".nv");
    let set = std::fs::read_to_string(meta.join("workspace"))
      .ok()
      .and_then(|text| text.lines().find_map(|line| line.strip_prefix("remote ").map(str::to_string)));
    let cloned = std::fs::read_to_string(meta.join("git-origin")).ok().map(|origin| origin.trim().to_string());
    urls.extend(set.or(cloned).filter(|url| !url.is_empty()));
  }
  let (files, env, _) = read_config(root, false, true);
  for entry in files.iter().chain(&env) {
    let remote = entry.key.strip_prefix("remote.").and_then(|rest| rest.strip_suffix(".url")).is_some_and(|name| !name.is_empty());
    if let (true, Some(value)) = (remote, &entry.value) {
      urls.push(value_text(Some(value)));
    }
  }
  urls
}

/// Whether Git takes a variable of the environment as true, as `git_env_bool` does: `true`, `yes`,
/// `on` or a number other than nought; unset and empty are false. What Git cannot read as either
/// it dies of, and is taken here as true: what nv refuses where a variable is on, it refuses then
/// too, rather than go ahead as if it were off.
pub fn env_true(name: &str) -> bool {
  use std::os::unix::ffi::OsStrExt;
  std::env::var_os(name).is_some_and(|value| crate::gitconfig::maybe_bool(Some(value.as_bytes())) != Some(false))
}

/// What Git dies of in a variable of the environment it reads as a boolean before it reads its
/// configuration (`git_env_bool`).
fn env_failure() -> Option<String> {
  use std::os::unix::ffi::OsStrExt;
  let name = "GIT_CONFIG_NOSYSTEM";
  let value = std::env::var_os(name)?;
  match crate::gitconfig::maybe_bool(Some(value.as_bytes())) {
    Some(_) => None,
    None => Some(format!("fatal: bad boolean environment value '{}' for '{name}'", value.to_string_lossy())),
  }
}

/// The system's configuration file, read under every other: the one `GIT_CONFIG_SYSTEM` names, or
/// that of the Git that would be run (`system_file`).
fn system_config() -> Option<std::path::PathBuf> {
  static FOUND: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
  if env_true("GIT_CONFIG_NOSYSTEM") {
    return None;
  }
  let named = std::env::var_os("GIT_CONFIG_SYSTEM").map(Into::into);
  Some(named.unwrap_or_else(|| FOUND.get_or_init(|| system_file("GIT_CONFIG_SYSTEM", "gitconfig")).clone()))
}

/// Where the Git that would be run keeps a file of the system's. A distribution's Git, in
/// `/usr/bin`, keeps it in `/etc`, and so it is where no Git is found. One built with another
/// prefix keeps it in `etc` under that (mizchi/newvcs#65). Where that file is not there and `/etc`
/// has one, the Git may have been built to read `/etc` (Nix's) or to read neither, and is asked
/// (`git var <var>`), which costs the command a process; nothing else does.
fn system_file(var: &str, name: &str) -> std::path::PathBuf {
  const ASKING: &str = "NV_ASKING_GIT";
  let etc = Path::new("/etc").join(name);
  let real = std::env::var_os("NV_REAL_GIT").unwrap_or_else(|| "git".into());
  let found = if Path::new(&real).components().count() > 1 {
    Some(std::path::PathBuf::from(&real))
  } else {
    std::env::var_os("PATH").and_then(|dirs| std::env::split_paths(&dirs).map(|dir| dir.join(&real)).find(|at| at.is_file()))
  };
  // Asked by a Git that is nv again, it is not asked in turn.
  let Some(git) = found.filter(|_| std::env::var_os(ASKING).is_none()) else { return etc };
  if git.parent() == Some(Path::new("/usr/bin")) || git.parent() == Some(Path::new("/bin")) {
    return etc;
  }
  let beside = |git: &Path| git.parent().and_then(Path::parent).map(|prefix| prefix.join("etc").join(name)).filter(|file| file.exists());
  // A Git reached through a link (Homebrew's) has its files beside the link; one linked to from
  // elsewhere (`~/bin/git`), beside what the link leads to.
  let own = beside(&git).or_else(|| std::fs::canonicalize(&git).ok().and_then(|git| beside(&git)));
  if let Some(own) = own {
    return own;
  }
  if !etc.exists() {
    return etc;
  }
  let said = Command::new(&git).args(["var", var]).env(ASKING, "1").stdin(Stdio::null()).stderr(Stdio::null()).output();
  let said = said.ok().filter(|out| out.status.success()).and_then(|out| {
    use std::os::unix::ffi::OsStrExt;
    let line = out.stdout.split(|&b| b == b'\n').next().unwrap_or_default().to_vec();
    (!line.is_empty()).then(|| std::path::PathBuf::from(std::ffi::OsStr::from_bytes(&line)))
  });
  // One from before `git var` said it (2.41) is taken to read `/etc`.
  said.unwrap_or(etc)
}

/// The directory below which Git stops looking for a repository from `start` (a directory as the
/// file system has it): the longest of `GIT_CEILING_DIRECTORIES` above it. An entry that is not
/// absolute is passed over; one before an empty entry is the directory it resolves to, and one
/// that resolves to none is passed over; one after an empty entry is taken as written
/// (twenty-ninth round: nv found the workspace above a ceiling, and committed).
pub fn ceiling_of(start: &Path) -> Option<std::path::PathBuf> {
  let list = std::env::var_os("GIT_CEILING_DIRECTORIES")?;
  let mut resolve = true;
  let mut best: Option<std::path::PathBuf> = None;
  for entry in std::env::split_paths(&list) {
    if entry.as_os_str().is_empty() {
      resolve = false;
      continue;
    }
    if !entry.is_absolute() {
      continue;
    }
    let entry = if resolve {
      match std::fs::canonicalize(&entry) {
        Ok(entry) => entry,
        Err(_) => continue,
      }
    } else {
      entry
    };
    if start != entry && start.starts_with(&entry) && best.as_ref().is_none_or(|best| entry.as_os_str().len() > best.as_os_str().len()) {
      best = Some(entry);
    }
  }
  best
}

/// The address Git makes up where none is given (`ident_default_email`): the login, `@`, and
/// the machine's name, from `/etc/mailname`, or the host's name where it has a dot, or the name
/// the resolver gives it where that has one; and whether it is made of nothing Git trusts
/// (`<host>.(none)`), which Git refuses to commit with.
pub fn default_email() -> (String, bool) {
  let login = passwd_login().unwrap_or_else(|| "unknown".to_string());
  if let Ok(text) = std::fs::read_to_string("/etc/mailname")
    && let Some(line) = text.lines().next()
  {
    return (format!("{login}@{line}"), false);
  }
  let mut buf = [0 as libc::c_char; 256];
  // SAFETY: the buffer is longer than said, and `gethostname` writes into it alone.
  if unsafe { libc::gethostname(buf.as_mut_ptr(), buf.len() - 1) } != 0 {
    return (format!("{login}@(none)"), true);
  }
  // SAFETY: the buffer was zeroed and is longer than what was written.
  let host = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }.to_string_lossy().into_owned();
  if host.contains('.') {
    return (format!("{login}@{host}"), false);
  }
  match canonical_name(&host).filter(|name| name.contains('.')) {
    Some(name) => (format!("{login}@{name}"), false),
    None => (format!("{login}@{host}.(none)"), true),
  }
}

/// The name the resolver gives a host (`getaddrinfo` with `AI_CANONNAME`).
fn canonical_name(host: &str) -> Option<String> {
  let host = std::ffi::CString::new(host).ok()?;
  // SAFETY: the hints are zeroed but for the flag, and what `getaddrinfo` hands back is read
  // before it is freed.
  unsafe {
    let mut hints: libc::addrinfo = std::mem::zeroed();
    hints.ai_flags = libc::AI_CANONNAME;
    let mut found: *mut libc::addrinfo = std::ptr::null_mut();
    if libc::getaddrinfo(host.as_ptr(), std::ptr::null(), &hints, &mut found) != 0 {
      return None;
    }
    let name = (!found.is_null() && !(*found).ai_canonname.is_null())
      .then(|| std::ffi::CStr::from_ptr((*found).ai_canonname).to_string_lossy().into_owned());
    libc::freeaddrinfo(found);
    name
  }
}

/// The attributes Git reads for every repository, under the tree's own: the system's file
/// (`system_file`, unless `GIT_ATTR_NOSYSTEM` says not to), then the user's, which says over it.
/// `None` where there is neither.
pub fn outer_attributes(root: &Path) -> Option<Vec<u8>> {
  static FOUND: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
  let system = (!env_true("GIT_ATTR_NOSYSTEM"))
    .then(|| std::fs::read(FOUND.get_or_init(|| system_file("GIT_ATTR_SYSTEM", "gitattributes"))).ok())
    .flatten();
  joined_attributes(system, global_attributes(root).and_then(|file| std::fs::read(file).ok()))
}

/// Two files of attributes as one, the second said after the first.
fn joined_attributes(first: Option<Vec<u8>>, second: Option<Vec<u8>>) -> Option<Vec<u8>> {
  match (first, second) {
    (Some(mut first), Some(second)) => {
      if !first.is_empty() && !first.ends_with(b"\n") {
        first.push(b'\n');
      }
      first.extend_from_slice(&second);
      Some(first)
    }
    (first, second) => first.or(second),
  }
}

/// How deep Git follows a file that includes a file that includes a file.
const INCLUDES_DEEP: usize = 10;

/// A name or an address as Git puts it in a commit (`strbuf_addstr_without_crud`): what Git calls
/// crud taken off both ends, and `<`, `>` and line ends taken out, so that what the environment or
/// the configuration says can never make a header Git's fsck, or a server, refuses (third pass).
pub fn ident_part(text: &str) -> String {
  let crud = |c: char| c as u32 <= 32 || matches!(c, ',' | ':' | ';' | '<' | '>' | '"' | '\\' | '\'');
  text.trim_matches(crud).chars().filter(|c| !matches!(c, '\n' | '<' | '>')).collect()
}

/// What a date given in the environment is to nv: one it writes as Git would, one Git refuses, or
/// one in a form nv does not read (and Git may).
#[derive(Debug, PartialEq)]
pub enum Stamp {
  Taken(String),
  Refused,
  NotRead,
}

impl Stamp {
  pub fn taken(self) -> Option<String> {
    match self {
      Stamp::Taken(stamp) => Some(stamp),
      _ => None,
    }
  }
}

/// A date as Git takes one from `GIT_AUTHOR_DATE` and the like, written as a commit has it
/// (`seconds zone`). Only forms whose reading by Git is known are taken: seconds since 1970 of
/// nine or ten digits before 2100, with a zone `+hhmm` or `+hh:mm` of under 24 hours and 60
/// minutes, or none, or one out of range (this machine's zone, as Git has it); `@seconds` with such
/// a zone; ISO 8601 to the second, from 1970 to 2099, with `Z`, such a zone, or none; and the same
/// as mail writes it (`mailed`). Seconds
/// too few, a minus or a year out of that range are refused as Git refuses them; any other form is
/// not read (fourth and fifth pass: dates Git refuses were taken, dates before 1970 written
/// negative, and zones Git reads otherwise were dropped).
pub fn stamp(date: &str) -> Stamp {
  let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
  // `Some(Some(zone))` a zone; `Some(None)` one given out of range; `None` not one at all.
  let zone_of = |zone: &str| -> Option<Option<String>> {
    let zone = if zone.len() == 6 && zone.as_bytes()[3] == b':' { zone.replacen(':', "", 1) } else { zone.to_string() };
    let bytes = zone.as_bytes();
    if bytes.len() != 5 || !(bytes[0] == b'+' || bytes[0] == b'-') || !digits(&zone[1..]) {
      return None;
    }
    let (hours, minutes): (u32, u32) = (zone[1..3].parse().ok()?, zone[3..5].parse().ok()?);
    Some((hours < 24 && minutes < 60).then(|| if &zone[1..] == "0000" { "+0000".to_string() } else { zone }))
  };
  let in_range = |seconds: i64| (0..4_102_444_800).contains(&seconds);
  let words: Vec<&str> = date.split_whitespace().collect();
  let Some(first) = words.first().copied() else { return Stamp::NotRead };
  let is_seconds = |text: &str| digits(text) || (text.starts_with('-') && digits(&text[1..]));
  if let Some(after) = first.strip_prefix('@') {
    if words.len() > 2 {
      return Stamp::NotRead;
    }
    if after.starts_with('-') && digits(&after[1..]) {
      return Stamp::Refused;
    }
    // After `@`, Git takes zones it takes nowhere else: only one in range is read.
    return match (digits(after), words.get(1).map(|zone| zone_of(zone))) {
      (true, Some(Some(Some(zone)))) => match after.parse::<i64>() {
        Ok(seconds) if in_range(seconds) => Stamp::Taken(format!("{seconds} {zone}")),
        _ => Stamp::NotRead,
      },
      // With no zone, as seconds without the `@` are: nine digits or more, from 1973 on.
      (true, None) => match after.parse::<i64>() {
        Ok(seconds) if after.len() >= 9 && (100_000_000..4_102_444_800).contains(&seconds) => {
          Stamp::Taken(format!("{seconds} {}", local_zone(seconds)))
        }
        Ok(seconds) if seconds >= 4_102_444_800 => Stamp::NotRead,
        _ => Stamp::Refused,
      },
      _ => Stamp::NotRead,
    };
  }
  // As mail writes it (RFC 2822): read as the same moment written in ISO 8601, and judged so.
  if let Some(iso) = mailed(date) {
    return stamp(&iso);
  }
  if is_seconds(first) {
    if words.len() > 2 {
      return Stamp::NotRead;
    }
    let zone = match words.get(1).map(|zone| zone_of(zone)) {
      None => None,
      Some(Some(zone)) => zone,
      Some(None) => return Stamp::NotRead,
    };
    let Ok(seconds) = first.parse::<i64>() else { return Stamp::Refused };
    if first.starts_with('-') || first.len() < 9 || seconds < 100_000_000 {
      return Stamp::Refused;
    }
    if !in_range(seconds) {
      return Stamp::Refused;
    }
    let zone = zone.unwrap_or_else(|| local_zone(seconds));
    return Stamp::Taken(format!("{seconds} {zone}"));
  }
  // ISO 8601: `YYYY-MM-DDTHH:MM:SS` (or a space for the T), then the zone, joined or apart.
  let (iso, zone) = match words[..] {
    [one] if one.len() >= 19 && one.is_char_boundary(19) => (one[..19].to_string(), Some(&one[19..]).filter(|z| !z.is_empty())),
    [one, zone] if one.len() == 19 => (one.to_string(), Some(zone)),
    [day, time] if day.len() == 10 && time.len() >= 8 && time.is_char_boundary(8) => {
      (format!("{day}T{}", &time[..8]), Some(&time[8..]).filter(|z| !z.is_empty()))
    }
    [day, time, zone] if day.len() == 10 && time.len() == 8 => (format!("{day}T{time}"), Some(zone)),
    _ => return Stamp::NotRead,
  };
  let b = iso.as_bytes();
  let shape = b.len() == 19
    && b[4] == b'-'
    && b[7] == b'-'
    && (b[10] == b'T' || b[10] == b' ')
    && b[13] == b':'
    && b[16] == b':'
    && [0..4, 5..7, 8..10, 11..13, 14..16, 17..19].iter().all(|r| digits(&iso[r.clone()]));
  if !shape {
    return Stamp::NotRead;
  }
  let number = |range: std::ops::Range<usize>| iso[range].parse::<i64>().unwrap_or(-1);
  let (year, month, day, hour, minute, second) =
    (number(0..4), number(5..7), number(8..10), number(11..13), number(14..16), number(17..19));
  if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 59 {
    return Stamp::NotRead;
  }
  let zone = match zone {
    None => None,
    Some("Z") => Some("+0000".to_string()),
    Some(zone) => match zone_of(zone) {
      Some(Some(zone)) => Some(zone),
      _ => return Stamp::NotRead,
    },
  };
  // Days since the epoch, by the civil calendar.
  let (y, m) = if month <= 2 { (year - 1, month + 9) } else { (year, month - 3) };
  let era = y.div_euclid(400);
  let of_era = y.rem_euclid(400);
  let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + (153 * m + 2) / 5 + day - 1 - 719_468;
  let wall = days * 86_400 + hour * 3600 + minute * 60 + second;
  let zone = zone.unwrap_or_else(|| local_zone(wall - offset_of(&local_zone(wall))));
  let seconds = wall - offset_of(&zone);
  // Git judges the year as written; a time it takes that falls outside 1970 to 2099 once its zone
  // is taken off is not read (sixth pass: Git takes `1970-01-01T00:00:00+01:00`, and writes it
  // wrapped round).
  if !(1970..=2099).contains(&year) {
    return Stamp::Refused;
  }
  if !in_range(seconds) {
    return Stamp::NotRead;
  }
  Stamp::Taken(format!("{seconds} {zone}"))
}

/// A date as mail writes it (RFC 2822), written in ISO 8601: `[Thu,] 7 Apr 2005 22:13:13`, then
/// `+0200`, `+02:00`, `GMT`, `UT`, `UTC`, `Z` or nothing (this machine's zone). Names of days and
/// months whole or in three letters, in any case; the day of the week is not held to the date, as
/// Git does not hold it; a year of four digits, or of two from 70 (1970 to 1999). A day the month
/// does not have, and every other form, is not this (mizchi/newvcs#15: none of it was read).
fn mailed(date: &str) -> Option<String> {
  const MONTHS: [&str; 12] =
    ["january", "february", "march", "april", "may", "june", "july", "august", "september", "october", "november", "december"];
  const DAYS: [&str; 7] = ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
  let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
  let named = |word: &str, names: &[&str]| names.iter().position(|name| word == *name || (word.len() == 3 && name.starts_with(word)));
  let text = date.replace(',', " ").to_ascii_lowercase();
  let mut words: Vec<&str> = text.split_whitespace().collect();
  if words.first().is_some_and(|word| named(word, &DAYS).is_some()) {
    words.remove(0);
  }
  let (day, month, year, time, zone) = match words[..] {
    [day, month, year, time] => (day, month, year, time, None),
    [day, month, year, time, zone] => (day, month, year, time, Some(zone)),
    _ => return None,
  };
  if !(1..=2).contains(&day.len()) || !digits(day) {
    return None;
  }
  let month = named(month, &MONTHS)? as i64 + 1;
  let year: i64 = match year.len() {
    4 if digits(year) => year.parse().ok()?,
    2 if digits(year) => 1900 + year.parse::<i64>().ok().filter(|y| *y >= 70)?,
    _ => return None,
  };
  let t = time.as_bytes();
  if t.len() != 8 || t[2] != b':' || t[5] != b':' || !digits(&time[0..2]) || !digits(&time[3..5]) || !digits(&time[6..8]) {
    return None;
  }
  let day: i64 = day.parse().ok()?;
  let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
  let days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month as usize - 1];
  if !(1..=days).contains(&day) {
    return None;
  }
  let zone = match zone {
    None => "",
    Some("gmt" | "ut" | "utc" | "z") => "Z",
    Some(zone) if zone.starts_with(['+', '-']) => zone,
    Some(_) => return None,
  };
  Some(format!("{year:04}-{month:02}-{day:02}T{time}{zone}"))
}

/// Seconds east of UTC that a zone written `+hhmm` is.
fn offset_of(zone: &str) -> i64 {
  let number = |text: &str| text.parse::<i64>().unwrap_or(0);
  (number(&zone[1..3]) * 3600 + number(&zone[3..5]) * 60) * if zone.starts_with('-') { -1 } else { 1 }
}

/// This machine's zone at a moment, as `+hhmm`.
pub fn local_zone(seconds: i64) -> String {
  // SAFETY: `localtime_r` writes into the struct it is handed and nothing else.
  let east = unsafe {
    let mut tm: libc::tm = std::mem::zeroed();
    let at: libc::time_t = seconds as libc::time_t;
    libc::localtime_r(&at, &mut tm);
    tm.tm_gmtoff
  };
  let (sign, east) = if east < 0 { ('-', -east) } else { ('+', east) };
  format!("{sign}{:02}{:02}", east / 3600, east / 60 % 60)
}

/// What the environment says of a commit's author or committer (`role`): a variable set is taken
/// even when empty, as Git takes it (fourth pass: an empty one was read as unset).
pub fn ident_env(role: &str, key: &str) -> Option<String> {
  std::env::var(format!("GIT_{role}_{key}")).ok()
}

/// The name Git takes when none is set: the user's entry in the password database, up to its
/// first comma, `&` standing for the login name with its first letter raised.
/// The login of the user this runs as.
fn passwd_login() -> Option<String> {
  let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
  let mut found: *mut libc::passwd = std::ptr::null_mut();
  let mut buf = vec![0 as libc::c_char; 16 * 1024];
  // SAFETY: as in `passwd_name`.
  let failed = unsafe { libc::getpwuid_r(libc::getuid(), &mut entry, buf.as_mut_ptr(), buf.len(), &mut found) };
  if failed != 0 || found.is_null() || entry.pw_name.is_null() {
    return None;
  }
  Some(unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }.to_string_lossy().into_owned())
}

pub fn passwd_name() -> Option<String> {
  let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
  let mut found: *mut libc::passwd = std::ptr::null_mut();
  let mut buf = vec![0 as libc::c_char; 16 * 1024];
  let failed = unsafe { libc::getpwuid_r(libc::getuid(), &mut entry, buf.as_mut_ptr(), buf.len(), &mut found) };
  if failed != 0 || found.is_null() {
    return None;
  }
  let text =
    |field: *const libc::c_char| (!field.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(field) }.to_string_lossy().into_owned());
  let login = text(entry.pw_name).unwrap_or_default();
  let gecos = text(entry.pw_gecos).unwrap_or_default();
  let mut name = String::new();
  for c in gecos.chars().take_while(|&c| c != ',') {
    if c == '&' {
      let mut letters = login.chars();
      if let Some(first) = letters.next() {
        name.extend(first.to_uppercase());
        name.push_str(letters.as_str());
      }
    } else {
      name.push(c);
    }
  }
  Some(name)
}

/// The file of patterns Git ignores in every repository of this user's.
pub fn global_excludes(root: &Path) -> Option<std::path::PathBuf> {
  users_file(root, "excludesfile", "ignore")
}

/// The file of attributes Git reads for every repository of this user's, below the tree's own.
fn global_attributes(root: &Path) -> Option<std::path::PathBuf> {
  users_file(root, "attributesfile", "attributes")
}

/// A file of the user's that `core.<key>` names, or else `git/<name>` where the user's
/// configuration is kept. A name that does not say where it starts is read from the top of the
/// working tree, where Git stands when it opens it, and not from where this command was started.
fn users_file(root: &Path, key: &str, name: &str) -> Option<std::path::PathBuf> {
  let home = home();
  match config_value(root, "core", key) {
    // Empty, it names no file; one Git cannot expand it dies of first (`config_failure`).
    Some(path) if path.is_empty() => None,
    Some(path) => Some(root.join(expand_user(&path)?)),
    None => {
      let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).or_else(|| home.map(|h| h.join(".config")))?;
      Some(xdg.join("git").join(name))
    }
  }
}

pub fn git_hash(kind: &str, bytes: &[u8]) -> GitOid {
  let mut h = Sha1::new();
  h.update(format!("{kind} {}\0", bytes.len()).as_bytes());
  h.update(bytes);
  h.finalize().into()
}

/// Git's objects, as Git hands them out: read from the file Git wrote an object to where it is
/// one (as a commit and its files are, just made), and asked of `git cat-file --batch` once one is
/// not, which is kept open for the rest (mizchi/newvcs#56: starting it was a twelfth of a commit
/// beside Git).
pub struct Objects {
  repo: std::path::PathBuf,
  loose: Option<std::path::PathBuf>,
  batch: Option<(Child, ChildStdin, BufReader<ChildStdout>)>,
}

impl Objects {
  pub fn open(repo: &Path) -> Result<Objects> {
    Ok(Objects { repo: repo.to_path_buf(), loose: loose_objects(repo), batch: None })
  }

  pub fn read(&mut self, oid: &str) -> Result<Vec<u8>> {
    if let Some(dir) = &self.loose {
      match read_loose(dir, oid) {
        Some(bytes) => return Ok(bytes),
        // Packed, as the rest of a history is as a rule: Git is asked from now on.
        None => self.loose = None,
      }
    }
    let failed = |e: std::io::Error| format!("cannot read from git: {e}");
    if self.batch.is_none() {
      let mut child = git(&self.repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run git: {e}"))?;
      let (input, output) = (child.stdin.take().expect("piped"), BufReader::new(child.stdout.take().expect("piped")));
      self.batch = Some((child, input, output));
    }
    let (_, input, output) = self.batch.as_mut().expect("started");
    writeln!(input, "{oid}").map_err(failed)?;
    let mut header = String::new();
    output.read_line(&mut header).map_err(failed)?;
    let size: usize =
      header.split_whitespace().nth(2).and_then(|s| s.parse().ok()).ok_or_else(|| format!("git does not have object {oid}"))?;
    let mut bytes = vec![0; size + 1];
    output.read_exact(&mut bytes).map_err(failed)?;
    bytes.pop();
    Ok(bytes)
  }
}

impl Drop for Objects {
  fn drop(&mut self) {
    if let Some((child, _, _)) = &mut self.batch {
      let _ = child.kill();
      let _ = child.wait();
    }
  }
}

/// Where a repository keeps its loose objects, if what Git would hand out for an id is surely
/// what the file of that id holds: `None` where an object may stand in for another
/// (`refs/replace`), which Git honours and a file does not say.
fn loose_objects(repo: &Path) -> Option<std::path::PathBuf> {
  let dot = repo.join(".git");
  let dir = if dot.is_dir() {
    dot
  } else if repo.join("objects").is_dir() && repo.join("HEAD").is_file() {
    repo.to_path_buf()
  } else {
    return None;
  };
  let replaced = std::fs::read_dir(dir.join("refs").join("replace")).is_ok_and(|mut entries| entries.next().is_some())
    || std::fs::read(dir.join("packed-refs")).is_ok_and(|packed| packed.windows(13).any(|w| w == b" refs/replace"));
  (!replaced).then(|| dir.join("objects"))
}

/// The object a loose file holds, once it is found to be the one asked for: inflated, its kind
/// and length as its header says, and hashed to the id it is filed under.
fn read_loose(dir: &Path, oid: &str) -> Option<Vec<u8>> {
  let want = unhex(oid).filter(|b| b.len() == 20)?;
  let file = std::fs::File::open(dir.join(&oid[..2]).join(&oid[2..])).ok()?;
  let mut all = Vec::new();
  flate2::read::ZlibDecoder::new(std::io::BufReader::new(file)).read_to_end(&mut all).ok()?;
  let nul = all.iter().position(|&b| b == 0)?;
  let header = std::str::from_utf8(&all[..nul]).ok()?;
  let (kind, size) = header.split_once(' ')?;
  if !["blob", "tree", "commit", "tag"].contains(&kind) || size.parse::<usize>().ok()? != all.len() - nul - 1 {
    return None;
  }
  if Sha1::digest(&all).as_slice() != want.as_slice() {
    return None;
  }
  all.drain(..=nul);
  Some(all)
}

/// The tree a commit of `repo` names, where the commit is a loose object there (as one Git has
/// just made is): read from its file, no process started. `None` where it is not.
pub fn loose_commit_tree(repo: &Path, commit: &str) -> Option<String> {
  let raw = read_loose(&loose_objects(repo)?, commit)?;
  let first = raw.split(|&b| b == b'\n').next()?;
  let tree = std::str::from_utf8(first.strip_prefix(b"tree ")?).ok()?;
  (tree.len() == 40 && tree.bytes().all(|b| b.is_ascii_hexdigit())).then(|| tree.to_string())
}

fn oid(hex_text: &str) -> Result<GitOid> {
  unhex(hex_text).and_then(|b| b.try_into().ok()).ok_or_else(|| format!("`{hex_text}` is not a git object id"))
}

fn padded(oid: GitOid) -> Id {
  let mut id = [0u8; 32];
  id[..20].copy_from_slice(&oid);
  id
}

/// Everything of a commit object after its `tree` and `parent` lines, and
/// the tree and parents those lines named.
fn split_commit(raw: &[u8]) -> Result<(GitOid, Vec<GitOid>, &[u8])> {
  let mut rest = raw;
  let mut tree = None;
  let mut parents = Vec::new();
  loop {
    let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
    let line = std::str::from_utf8(&rest[..end]).unwrap_or("");
    if let Some(t) = line.strip_prefix("tree ").filter(|_| tree.is_none() && parents.is_empty()) {
      tree = Some(oid(t)?);
    } else if let Some(p) = line.strip_prefix("parent ").filter(|_| tree.is_some()) {
      parents.push(oid(p)?);
    } else {
      break;
    }
    rest = &rest[(end + 1).min(rest.len())..];
  }
  Ok((tree.ok_or("a commit without a tree line")?, parents, rest))
}

/// A change as `git log --raw` prints it: the modes, ids and status, and the path.
type RawChange = (String, Vec<u8>);

/// A commit as `git log --raw` gives it: its id, its parents' ids, and what it changed.
type Logged = (String, Vec<String>, Vec<RawChange>);

#[derive(Default, Debug)]
pub struct Imported {
  pub commits: usize,
  pub blobs: usize,
  pub already: usize,
  /// Commits whose tree or commit object did not come back with Git's id.
  pub mismatches: Vec<String>,
}

/// Import the history reachable from `rev`, oldest first, checking as it
/// goes that each commit maps back to the id Git gave it.
pub fn import(store: &mut Store, repo: &Path, rev: &str, limit: Option<usize>) -> Result<Imported> {
  import_beyond(store, repo, rev, limit, &[])
}

/// `import`, of the commits `rev` has that the commits `have` do not: for a
/// store that is known to hold those already. Git is then asked about the
/// new commits only, however long the history behind them.
pub fn import_beyond(store: &mut Store, repo: &Path, rev: &str, limit: Option<usize>, have: &[String]) -> Result<Imported> {
  import_tips(store, repo, &[rev], limit, have)
}

/// `import_beyond`, of everything behind several commits at once: one question to Git for all
/// of them, where a repository's hundreds of tags would otherwise each ask for the whole history.
pub fn import_tips(store: &mut Store, repo: &Path, revs: &[&str], limit: Option<usize>, have: &[String]) -> Result<Imported> {
  // `C <hash> <parents>`, then per change a `:modes ids status` record and a path record.
  let logged = |tail: &[String]| -> Result<Vec<Logged>> {
    let mut log = git(repo);
    log.args([
      "log",
      "--reverse",
      "--topo-order",
      "--raw",
      "--no-renames",
      "--abbrev=40",
      "--diff-merges=first-parent",
      "--root",
      "-z",
      "--format=C %H %P",
    ]);
    log.args(revs).args(tail);
    let out = log.output().map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
      return Err(format!("git log failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let mut history: Vec<Logged> = Vec::new();
    let mut records = out.stdout.split(|&b| b == 0);
    while let Some(record) = records.next() {
      let record = match record.iter().position(|&b| b != b'\n') {
        Some(start) => &record[start..],
        None => continue,
      };
      if let Some(line) = record.strip_prefix(b"C ") {
        let line = String::from_utf8_lossy(line);
        let mut ids = line.split_whitespace().map(str::to_string);
        let hash = ids.next().ok_or("a commit without its id")?;
        history.push((hash, ids.collect(), Vec::new()));
      } else if let Some(meta) = record.strip_prefix(b":") {
        let path = records.next().ok_or("a change without a path")?.to_vec();
        history.last_mut().ok_or("a change before any commit")?.2.push((String::from_utf8_lossy(meta).into_owned(), path));
      }
    }
    Ok(history)
  };
  // One commit, made on the very commit already had: by far the usual case, a commit just made.
  // Asked for by itself, its parents with it. Asked for as "everything behind it that is not
  // behind the other", Git sorts history to answer, and without a commit-graph that is a walk of
  // all of it; that is asked only when the commit stands on something else.
  let alone = match (revs, have) {
    ([_], [had]) => Some(logged(&["--no-walk".to_string()])?).filter(|one| one.len() == 1 && one[0].1 == [had.clone()]),
    _ => None,
  };
  let history: Vec<(String, Vec<RawChange>)> = match alone {
    Some(one) => one,
    None => logged(&have.iter().map(|oid| format!("^{oid}")).collect::<Vec<_>>())?,
  }
  .into_iter()
  .map(|(hash, _, changes)| (hash, changes))
  .collect();
  let mut history = history;
  if let Some(limit) = limit {
    history.truncate(limit);
  }

  let mut objects = Objects::open(repo)?;
  let mut done = Imported::default();
  let mut memo = TreeMemo::default();
  // The last blob seen under each file name: a moved or copied file is a
  // new path to Git, and its old self is still the best base for a delta.
  let mut by_name: std::collections::HashMap<Vec<u8>, Id> = std::collections::HashMap::new();
  for (hash, raw_changes) in history {
    let commit_oid = oid(&hash)?;
    if store.of_git(&commit_oid).is_some() {
      done.already += 1;
      continue;
    }
    let mut changes = Vec::with_capacity(raw_changes.len());
    for (meta, path) in raw_changes {
      let f: Vec<&str> = meta.split(' ').collect();
      let [_, new_mode, old, new, status] = f[..] else { return Err(format!("unexpected change record `{meta}`")) };
      let mode = if status.starts_with('D') {
        None
      } else {
        Some(u32::from_str_radix(new_mode, 8).map_err(|_| format!("unexpected mode `{new_mode}`"))?)
      };
      // A name Git takes and no tree of nv's may have (`.NV` in a directory, a path past 1,024
      // bytes) is found before anything of the commit is stored: stored, its tree would be an
      // object nothing reads again (thirty-first round: one raw commit of `t/.NV` stopped every
      // command of nv's there for good). Everything before it is in; it and what follows are not.
      if let Some(why) = crate::manifest::unrecordable(&path, mode) {
        return Err(format!("{CANNOT_TAKE_IN}{hash}: {why}"));
      }
      let Some(mode) = mode else {
        changes.push((path, None));
        continue;
      };
      let new_oid = oid(new)?;
      let id = if mode == MODE_GITLINK {
        padded(new_oid)
      } else if let Some(id) = store.of_git(&new_oid) {
        id
      } else {
        let bytes = objects.read(new)?;
        // The version this one replaces is the best guess at something similar.
        let name = path.rsplit(|&b| b == b'/').next().unwrap_or(&path).to_vec();
        let base = oid(old).ok().and_then(|o| store.of_git(&o)).or_else(|| by_name.get(&name).copied());
        let id = store.put(Kind::Blob, &bytes, base)?;
        by_name.insert(name, id);
        store.map_git(Kind::Blob, id, new_oid)?;
        done.blobs += 1;
        id
      };
      changes.push((path, Some(Entry { mode, id })));
    }

    let raw = objects.read(&hash)?;
    let (tree_oid, parent_oids, rest) = split_commit(&raw)?;
    let mut parents = Vec::with_capacity(parent_oids.len());
    for p in &parent_oids {
      parents.push(store.of_git(p).ok_or_else(|| format!("parent {} of {hash} was not imported", hex(p)))?);
    }

    // The way back, before the commit is stored: the tree its changes give must have Git's id.
    let parent_root = match parents.first() {
      Some(parent) => root_of(store, parent)?,
      None => None,
    };
    let mut root = crate::manifest::apply(store, parent_root, &changes)?;
    let mut tree = git_tree_of(store, root, &mut memo, &mut |_, _| Ok(()))?;
    if tree != tree_oid {
      // `git log --raw` reports modes as Git would write them today. Trees
      // from Git's first weeks hold others (100664), and the id is over what
      // they hold. The tree objects themselves say.
      let mut fixes = Vec::new();
      true_modes(store, &mut objects, &tree_oid, root, &mut Vec::new(), &mut memo, &mut fixes)?;
      if !fixes.is_empty() {
        for (path, entry) in fixes {
          match changes.iter_mut().find(|(p, _)| *p == path) {
            Some(change) => change.1 = entry,
            None => changes.push((path, entry)),
          }
        }
        root = crate::manifest::apply(store, parent_root, &changes)?;
        tree = git_tree_of(store, root, &mut memo, &mut |_, _| Ok(()))?;
      }
    }
    // A tree Git holds and would not write today (a name twice, names out of order, a mode with a
    // zero before it) has an id no tree of nv's gives back: taken in, the commit would have a Git
    // id nothing derives again, and `nv verify` and every export would fail for good (fifty-seventh
    // round). Not stored: it is a commit nv cannot take in, and stood on.
    if tree != tree_oid {
      return Err(format!(
        "{CANNOT_TAKE_IN}{hash}: its tree {} is not one Git writes (a name twice, names out of order, or a mode written another way), and nv's tree for it would be {}",
        hex(&tree_oid),
        hex(&tree)
      ));
    }
    if git_hash("commit", &git_commit_bytes(&tree, &parent_oids, rest)) != commit_oid {
      return Err(format!("{CANNOT_TAKE_IN}{hash}: its commit object is not one nv can give back"));
    }
    let id = Commit { parents, rest: rest.to_vec(), changes }.store(store)?;
    store.set_root(id, root)?;
    store.map_git(Kind::Commit, id, commit_oid)?;
    done.commits += 1;
  }
  // A history's worth of new objects is worth a new index of them at once; a few commits' worth is not.
  if done.commits + done.blobs >= 4096 {
    store.checkpoint()?;
  } else {
    store.flush()?;
  }
  Ok(done)
}

/// How an import that met a commit nv cannot take in begins what it says: then come the commit's
/// id, and why.
pub const CANNOT_TAKE_IN: &str = "nv cannot take in Git's commit ";

/// A path of Git's that no tree of nv's may have, and its mode in Git's tree.
pub type LeftOut = (Vec<u8>, u32);

/// What nv can hold of Git's commit `to`, which it cannot take in: a private commit of nv's on
/// `from` (Git's commit and nv's commit for what nv held of it), whose tree is `to`'s without
/// the paths no tree of nv's may have. Those are returned beside it: `left_out` were the ones
/// `from` had, brought along by what changed; where they are not known, Git's tree is listed once
/// to find them. Asked of Git: what changed between the two trees, and the contents nv lacks.
/// The commit is not Git's and is given no Git id: nothing may take it for `to`.
pub fn stand_in(
  store: &mut Store,
  repo: &Path,
  from: Option<(&str, Id)>,
  left_out: Option<Vec<LeftOut>>,
  to: &str,
  rest: Vec<u8>,
) -> Result<(Id, Vec<LeftOut>)> {
  let mut left: std::collections::BTreeMap<Vec<u8>, u32> = std::collections::BTreeMap::new();
  match left_out {
    Some(known) => left.extend(known),
    None if from.is_some() => {
      let out = git(repo).args(["ls-tree", "-r", "-z", "--full-tree", to]).output().map_err(|e| format!("cannot run git: {e}"))?;
      if !out.status.success() {
        return Err(format!("git ls-tree failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
      }
      for record in out.stdout.split(|&b| b == 0).filter(|record| !record.is_empty()) {
        let Some(tab) = record.iter().position(|&b| b == b'\t') else { continue };
        let mode = std::str::from_utf8(&record[..tab]).ok().and_then(|m| m.split(' ').next()).and_then(|m| u32::from_str_radix(m, 8).ok());
        let path = &record[tab + 1..];
        if let Some(mode) = mode.filter(|mode| crate::manifest::unrecordable(path, Some(*mode)).is_some()) {
          left.insert(path.to_vec(), mode);
        }
      }
    }
    None => {}
  }
  let from_tree = from.map_or_else(|| hex(&empty_tree()), |(oid, _)| oid.to_string());
  let out = git(repo)
    .args(["diff-tree", "-r", "-z", "--raw", "--no-renames", "--no-abbrev", &from_tree, to])
    .output()
    .map_err(|e| format!("cannot run git: {e}"))?;
  if !out.status.success() {
    return Err(format!("git diff-tree failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
  }
  let mut objects = Objects::open(repo)?;
  let mut changes = Vec::new();
  let mut records = out.stdout.split(|&b| b == 0).filter(|record| !record.is_empty());
  while let Some(record) = records.next() {
    let Some(meta) = record.strip_prefix(b":") else { continue };
    let meta = String::from_utf8_lossy(meta).into_owned();
    let path = records.next().ok_or("a change without a path")?.to_vec();
    let f: Vec<&str> = meta.split(' ').collect();
    let [_, new_mode, old, new, status] = f[..] else { return Err(format!("unexpected change record `{meta}`")) };
    let mode = if status.starts_with('D') {
      None
    } else {
      Some(u32::from_str_radix(new_mode, 8).map_err(|_| format!("unexpected mode `{new_mode}`"))?)
    };
    // Whether nv's commit on `from` has the path: Git's had it, as something nv does not leave out.
    let had = u32::from_str_radix(f[0], 8)
      .ok()
      .filter(|&mode| mode != 0)
      .is_some_and(|mode| crate::manifest::unrecordable(&path, Some(mode)).is_none());
    if crate::manifest::unrecordable(&path, mode).is_some() {
      match mode {
        Some(mode) => left.insert(path.clone(), mode),
        None => left.remove(&path),
      };
      // What it was before, nv had, and Git's commit has no longer (a review of the thirty-first
      // round: a file `t/.gitmodules` made a link stayed a file in nv's commit).
      if had {
        changes.push((path, None));
      }
      continue;
    }
    // A path nv left out and can have again (a link `t/.gitmodules` made a file) is nv's again,
    // or an edit to it is never recorded (a review of the thirty-first round), and one Git
    // removed is nobody's.
    left.remove(&path);
    let Some(mode) = mode else {
      if had {
        changes.push((path, None));
      }
      continue;
    };
    let new_oid = oid(new)?;
    let id = if mode == MODE_GITLINK {
      padded(new_oid)
    } else if let Some(id) = store.of_git(&new_oid) {
      id
    } else {
      let bytes = objects.read(new)?;
      let base = oid(old).ok().and_then(|o| store.of_git(&o));
      let id = store.put(Kind::Blob, &bytes, base)?;
      store.map_git(Kind::Blob, id, new_oid)?;
      id
    };
    changes.push((path, Some(Entry { mode, id })));
  }
  let parent = from.map(|(_, id)| id);
  let parent_root = match parent {
    Some(parent) => root_of(store, &parent)?,
    None => None,
  };
  let root = crate::manifest::apply(store, parent_root, &changes)?;
  let id = Commit { parents: parent.into_iter().collect(), rest, changes }.store(store)?;
  store.set_root(id, root)?;
  store.flush()?;
  Ok((id, left.into_iter().collect()))
}

/// Where a Git tree object and the manifest directory meant to equal it
/// disagree on a file's mode only, the mode Git has: as changes to apply.
/// Directories whose Git ids already agree are not opened.
fn true_modes(
  store: &mut Store,
  objects: &mut Objects,
  git_tree: &GitOid,
  dir: Option<Id>,
  at: &mut Vec<u8>,
  memo: &mut TreeMemo,
  out: &mut Vec<crate::manifest::Change>,
) -> Result<()> {
  let Some(dir) = dir else { return Ok(()) };
  let ours = load(store, &dir)?;
  let raw = objects.read(&hex(git_tree))?;
  let mut rest = raw.as_slice();
  while !rest.is_empty() {
    let bad = || "a git tree object is cut short".to_string();
    let space = rest.iter().position(|&b| b == b' ').ok_or_else(bad)?;
    let nul = rest.iter().position(|&b| b == 0).ok_or_else(bad)?;
    let mode = std::str::from_utf8(&rest[..space]).ok().and_then(|m| u32::from_str_radix(m, 8).ok()).ok_or_else(bad)?;
    let name = &rest[space + 1..nul];
    let oid: GitOid = rest.get(nul + 1..nul + 21).ok_or_else(bad)?.try_into().unwrap();
    rest = &rest[nul + 21..];
    let Some(entry) = ours.get(name) else { continue };
    let len = at.len();
    if len > 0 {
      at.push(b'/');
    }
    at.extend_from_slice(name);
    if entry.is_dir() {
      if mode == crate::manifest::MODE_DIR && git_tree_of(store, Some(entry.id), memo, &mut |_, _| Ok(()))? != oid {
        true_modes(store, objects, &oid, Some(entry.id), at, memo, out)?;
      }
    } else if entry.mode != mode && mode != crate::manifest::MODE_DIR {
      out.push((at.clone(), Some(Entry { mode, id: entry.id })));
    }
    at.truncate(len);
  }
  Ok(())
}

/// An annotated tag as stored: what it names, and Git's tag object after its `object` line.
pub fn tag_parts(bytes: &[u8]) -> Result<(Id, &[u8])> {
  let (target, rest) = bytes.split_at_checked(32).ok_or("a tag object is cut short")?;
  Ok((Id::try_from(target).map_err(|_| "a tag object is cut short")?, rest))
}

pub fn git_tag_bytes(target: &GitOid, rest: &[u8]) -> Vec<u8> {
  [format!("object {}\n", hex(target)).as_bytes(), rest].concat()
}

/// Store an annotated tag of `target`; `rest` is Git's tag object after its first line.
pub fn put_tag(store: &mut Store, target: &Id, rest: &[u8]) -> Result<Id> {
  store.put(Kind::Tag, &[target.as_slice(), rest].concat(), None)
}

/// Git's id for a commit or an annotated tag.
pub fn git_id_of(store: &mut Store, id: &Id) -> Result<GitOid> {
  if store.kind_of(id)? != Some(Kind::Tag) {
    return git_commit_of(store, id, &mut TreeMemo::default(), &mut |_, _| Ok(()));
  }
  if let Some(oid) = store.git_of(id) {
    return Ok(oid);
  }
  let bytes = store.get(id)?.ok_or("a tag is missing from the store")?;
  let (target, rest) = tag_parts(&bytes)?;
  let oid = git_hash("tag", &git_tag_bytes(&git_id_of(store, &target)?, rest));
  store.map_git(Kind::Tag, *id, oid)?;
  Ok(oid)
}

/// The commit or tag whose Git id is `oid`, deriving the ids of what the store's refs reach and
/// has none yet: history a sync brought has no Git ids until something asks for them (forty-second
/// round: `nv checkout <store> <40 digits>` did not find a commit it had). It costs the commits
/// with no id, which a ref whose ids are known costs nothing of.
pub fn by_git_id(store: &mut Store, oid: &GitOid) -> Option<Id> {
  if let Some(id) = store.of_git(oid) {
    return Some(id);
  }
  for (_, tip) in store.refs_under("") {
    // A commit whose files never came (a partial view, a history a server sent without them) has
    // no Git id to derive: that ref is passed over, not the command failed.
    if git_id_of(store, &tip).is_ok()
      && let Some(id) = store.of_git(oid)
    {
      return Some(id);
    }
  }
  None
}

/// The commit a ref's object stands for: itself, or what a tag names.
pub fn peel(store: &mut Store, id: Id) -> Result<Id> {
  let mut at = id;
  while store.kind_of(&at)? == Some(Kind::Tag) {
    let bytes = store.get(&at)?.ok_or("a tag is missing from the store")?;
    at = tag_parts(&bytes)?.0;
  }
  Ok(at)
}

/// What a Git repository's refs point at, after importing the history behind each.
pub struct Refs {
  /// `(name, commit)` for branches; for tags, the commit or the annotated tag's own object.
  pub heads: Vec<(String, Id)>,
  pub tags: Vec<(String, Id)>,
  /// The branch Git's HEAD is on, if it is on one.
  pub current: Option<String>,
}

/// Import everything a Git repository's branches and tags reach.
pub fn import_refs(store: &mut Store, repo: &Path) -> Result<Refs> {
  let run = |args: &[&str]| -> Result<String> {
    let out = git(repo).args(args).output().map_err(|e| format!("cannot run git: {e}"))?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
  };
  if run(&["rev-parse", "--git-dir"])?.trim().is_empty() {
    return Err(format!("{} is not a git repository", repo.display()));
  }
  let mut refs = Refs { heads: Vec::new(), tags: Vec::new(), current: None };
  let current = run(&["symbolic-ref", "-q", "--short", "HEAD"])?;
  refs.current = Some(current.trim().to_string()).filter(|c| !c.is_empty());
  let listed = run(&["for-each-ref", "--format=%(refname) %(objectname) %(*objectname)", "refs/heads", "refs/tags"])?;
  // The commits the refs name (through an annotated tag, the commit it names), all asked for at once.
  let named = |line: &str| -> Option<String> {
    let mut fields = line.split(' ').skip(1);
    let object = fields.next()?;
    Some(fields.next().filter(|peeled| !peeled.is_empty()).unwrap_or(object).to_string())
  };
  let mut tips: Vec<String> = listed.lines().filter_map(named).collect();
  tips.sort();
  tips.dedup();
  tips.retain(|tip| oid(tip).is_ok_and(|tip| store.of_git(&tip).is_none()));
  if !tips.is_empty() {
    import_tips(store, repo, &tips.iter().map(String::as_str).collect::<Vec<_>>(), None, &[])?;
  }
  for line in listed.lines() {
    let mut fields = line.split(' ');
    let (Some(name), Some(object)) = (fields.next(), fields.next()) else { continue };
    // The commit an annotated tag names, if this is one.
    let commit = fields.next().filter(|peeled| !peeled.is_empty()).unwrap_or(object);
    let Some(mut id) = store.of_git(&oid(commit)?) else { continue };
    if commit != object {
      // An annotated tag is an object of its own, kept as Git has it.
      let out = git(repo).args(["cat-file", "tag", object]).output().map_err(|e| format!("cannot run git: {e}"))?;
      let line = out.stdout.iter().position(|&b| b == b'\n').map_or(0, |at| at + 1);
      // A tag of a tag is taken as a tag of the commit.
      if out.status.success() && out.stdout.starts_with(format!("object {commit}\n").as_bytes()) {
        id = put_tag(store, &id, &out.stdout[line..])?;
        store.map_git(Kind::Tag, id, oid(object)?)?;
      }
    }
    if let Some(branch) = name.strip_prefix("refs/heads/") {
      refs.heads.push((branch.to_string(), id));
    } else if let Some(tag) = name.strip_prefix("refs/tags/") {
      refs.tags.push((tag.to_string(), id));
    }
  }
  Ok(refs)
}

pub fn git_commit_bytes(tree: &GitOid, parents: &[GitOid], rest: &[u8]) -> Vec<u8> {
  let mut out = format!("tree {}\n", hex(tree)).into_bytes();
  for p in parents {
    out.extend_from_slice(format!("parent {}\n", hex(p)).as_bytes());
  }
  out.extend_from_slice(rest);
  out
}

/// Git tree ids already worked out in this run, by manifest directory.
#[derive(Default)]
pub struct TreeMemo {
  known: std::collections::HashMap<Id, GitOid>,
  /// Work every tree out again instead of taking the store's record of it:
  /// for checking the store against itself.
  from_scratch: bool,
}

/// Git's empty tree.
fn empty_tree() -> GitOid {
  git_hash("tree", b"")
}

/// The Git tree id of a manifest directory. `emit` is handed every Git
/// object that had to be built, for a caller that wants to write them out.
pub fn git_tree_of(
  store: &mut Store,
  root: Option<Id>,
  memo: &mut TreeMemo,
  emit: &mut dyn FnMut(&str, &[u8]) -> Result<()>,
) -> Result<GitOid> {
  let Some(id) = root else { return Ok(empty_tree()) };
  if let Some(known) = memo.known.get(&id) {
    return Ok(*known);
  }
  // A directory Git has been given before needs no rebuilding, and no writing out.
  if !memo.from_scratch
    && let Some(known) = store.git_of(&id)
  {
    return Ok(known);
  }
  let dir = load(store, &id)?;
  // Git orders a tree's entries as if directory names ended in a slash.
  let mut entries: Vec<(Vec<u8>, Entry)> = dir.into_iter().collect();
  entries.sort_by_cached_key(|(name, e)| {
    let mut key = name.clone();
    if e.is_dir() {
      key.push(b'/');
    }
    key
  });
  let mut bytes = Vec::new();
  for (name, entry) in entries {
    let oid: GitOid = if entry.is_dir() {
      git_tree_of(store, Some(entry.id), memo, emit)?
    } else if entry.mode == MODE_GITLINK {
      entry.id[..20].try_into().expect("twenty bytes")
    } else {
      git_blob_of(store, &entry.id, emit)?
    };
    bytes.extend_from_slice(format!("{:o} ", entry.mode).as_bytes());
    bytes.extend_from_slice(&name);
    bytes.push(0);
    bytes.extend_from_slice(&oid);
  }
  let oid = git_hash("tree", &bytes);
  emit("tree", &bytes)?;
  memo.known.insert(id, oid);
  if !memo.from_scratch {
    store.map_git(Kind::Tree, id, oid)?;
  }
  Ok(oid)
}

/// Git's id of a blob: known from import, or hashed now and remembered.
pub fn git_blob_of(store: &mut Store, id: &Id, emit: &mut dyn FnMut(&str, &[u8]) -> Result<()>) -> Result<GitOid> {
  if let Some(oid) = store.git_of(id) {
    return Ok(oid);
  }
  let bytes = store.get(id)?.ok_or_else(|| match crate::remote::unfetched(store) {
    // Said beside the missing content, not as its cause: the fetch was of the history the
    // workspace stands on, and the content may be of another (a review of mizchi/newvcs#46).
    Some(why) => {
      format!("Git's id needs the content {}, which is not in this store; an earlier fetch of this store's history failed: {why}", hex(id))
    }
    None => format!("blob {} is not in the store", hex(id)),
  })?;
  let oid = git_hash("blob", &bytes);
  emit("blob", &bytes)?;
  store.map_git(Kind::Blob, *id, oid)?;
  Ok(oid)
}

/// Git's id of a commit, with every Git object it needs that Git has not
/// been told of handed to `emit`: parents first.
pub fn git_commit_of(store: &mut Store, id: &Id, memo: &mut TreeMemo, emit: &mut dyn FnMut(&str, &[u8]) -> Result<()>) -> Result<GitOid> {
  if let Some(oid) = store.git_of(id) {
    return Ok(oid);
  }
  let commit = Commit::load(store, id)?;
  let mut parents = Vec::with_capacity(commit.parents.len());
  for p in &commit.parents {
    parents.push(git_commit_of(store, p, memo, emit)?);
  }
  let root = root_of(store, id)?;
  let tree = git_tree_of(store, root, memo, emit)?;
  let bytes = git_commit_bytes(&tree, &parents, &commit.rest);
  let oid = git_hash("commit", &bytes);
  emit("commit", &bytes)?;
  store.map_git(Kind::Commit, *id, oid)?;
  Ok(oid)
}

/// Recompute the Git id of every imported commit from the store alone.
/// Returns `(commits checked, the ones that differ)`.
pub fn verify(store: &mut Store) -> Result<(usize, Vec<String>)> {
  let commits = store.with_git_ids();
  let mut memo = TreeMemo { from_scratch: true, ..TreeMemo::default() };
  let (mut checked, mut wrong) = (0, Vec::new());
  for (id, expected) in commits {
    // The map holds blobs and trees too.
    if store.kind_of(&id)? != Some(Kind::Commit) {
      continue;
    }
    let Some(bytes) = store.get(&id)? else { continue };
    let commit = Commit::decode(&bytes)?;
    let mut parents = Vec::new();
    for p in &commit.parents {
      parents.push(store.git_of(p).ok_or("a parent without a git id")?);
    }
    let root = root_of(store, &id)?;
    let tree = git_tree_of(store, root, &mut memo, &mut |_, _| Ok(()))?;
    checked += 1;
    if git_hash("commit", &git_commit_bytes(&tree, &parents, &commit.rest)) != expected {
      wrong.push(hex(&expected));
    }
  }
  Ok((checked, wrong))
}

/// Asks a Git repository which objects it has: `git cat-file --batch-check`, kept open. An
/// object that is a loose file is seen to be there without asking, and where loose files are all
/// the repository has (no pack, and no other repository's objects beside its own), one that is
/// not there is not asked after either: Git looks long for an object it does not have, and an
/// export into a new repository asked about nothing else (mizchi/newvcs#34: 88 system calls an
/// object, 2 million for 300 commits of oxc).
struct Has {
  child: Child,
  input: ChildStdin,
  output: BufReader<ChildStdout>,
  loose: Option<std::path::PathBuf>,
  only_loose: bool,
}

impl Has {
  fn open(repo: &Path) -> Result<Has> {
    let mut child = git(repo)
      .args(["cat-file", "--batch-check"])
      .stdin(Stdio::piped())
      .stdout(Stdio::piped())
      .spawn()
      .map_err(|e| format!("cannot run git: {e}"))?;
    let (input, output) = (child.stdin.take().expect("piped"), BufReader::new(child.stdout.take().expect("piped")));
    let loose = objects_dir(repo);
    // Anything in `pack`, or a word of objects kept elsewhere, and Git is asked as before.
    let only_loose = loose.as_ref().is_some_and(|dir| {
      let no_packs = match std::fs::read_dir(dir.join("pack")) {
        Ok(mut listing) => listing.next().is_none(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
      };
      let elsewhere = ["alternates", "http-alternates"].iter().any(|name| std::fs::symlink_metadata(dir.join("info").join(name)).is_ok());
      let told = ["GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_OBJECT_DIRECTORY"].iter().any(|name| std::env::var_os(name).is_some());
      no_packs && !elsewhere && !told
    });
    Ok(Has { child, input, output, loose, only_loose })
  }

  fn object(&mut self, oid: &GitOid) -> Result<bool> {
    if let Some(dir) = &self.loose {
      let name = hex(oid);
      if dir.join(&name[..2]).join(&name[2..]).is_file() {
        return Ok(true);
      }
      if self.only_loose {
        return Ok(false);
      }
    }
    let failed = |e: std::io::Error| format!("cannot ask git: {e}");
    writeln!(self.input, "{}", hex(oid)).map_err(failed)?;
    let mut answer = String::new();
    self.output.read_line(&mut answer).map_err(failed)?;
    Ok(!answer.trim_end().ends_with("missing"))
  }
}

impl Drop for Has {
  fn drop(&mut self) {
    let _ = self.child.kill();
    let _ = self.child.wait();
  }
}

/// Where a repository keeps its loose objects, when that is where one would guess.
fn objects_dir(repo: &Path) -> Option<std::path::PathBuf> {
  [repo.join(".git").join("objects"), repo.join("objects")]
    .into_iter()
    .find(|dir| dir.is_dir() && dir.parent().is_some_and(|git| git.join("HEAD").is_file()))
}

/// A loose object, written as Git writes one: no process is started for it.
fn write_loose(dir: &Path, kind: &str, bytes: &[u8]) -> std::io::Result<()> {
  use std::os::unix::fs::PermissionsExt;
  let name = hex(&git_hash(kind, bytes));
  let (fan, path) = (dir.join(&name[..2]), dir.join(&name[..2]).join(&name[2..]));
  if path.exists() {
    return Ok(());
  }
  std::fs::create_dir_all(&fan)?;
  let mut packed = flate2::write::ZlibEncoder::new(Vec::with_capacity(bytes.len() / 2 + 64), flate2::Compression::fast());
  packed.write_all(format!("{kind} {}\0", bytes.len()).as_bytes())?;
  packed.write_all(bytes)?;
  // Under another name first: Git must never find half an object under its id.
  let temp = fan.join(format!("tmp_obj_nv{}", std::process::id()));
  std::fs::write(&temp, packed.finish()?)?;
  std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o444))?;
  std::fs::rename(&temp, &path)
}

fn write_object(repo: &Path, kind: &str, bytes: &[u8]) -> Result<()> {
  if let Some(dir) = objects_dir(repo) {
    return write_loose(&dir, kind, bytes).map_err(|e| format!("cannot write a {kind} object into {}: {e}", dir.display()));
  }
  let mut child = git(repo)
    .args(["hash-object", "-w", "-t", kind, "--stdin"])
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .spawn()
    .map_err(|e| format!("cannot run git: {e}"))?;
  child.stdin.take().expect("piped").write_all(bytes).map_err(|e| e.to_string())?;
  if child.wait().map_err(|e| e.to_string())?.success() { Ok(()) } else { Err(format!("git refused a {kind} object")) }
}

/// Write a directory into a Git repository as a tree, with the trees and
/// blobs under it that the repository lacks. A tree it has is not opened:
/// having a tree means having everything below it.
fn export_tree(store: &mut Store, repo: &Path, has: &mut Has, dir: Option<Id>, memo: &mut TreeMemo, written: &mut usize) -> Result<GitOid> {
  let oid = git_tree_of(store, dir, memo, &mut |_, _| Ok(()))?;
  // Git answers that it has the empty tree whether or not the object is there, and `git fsck`
  // then finds it missing: that one is written without asking.
  if oid != empty_tree() && has.object(&oid)? {
    return Ok(oid);
  }
  let mut entries: Vec<(Vec<u8>, Entry)> = match dir {
    Some(dir) => load(store, &dir)?.into_iter().collect(),
    None => Vec::new(),
  };
  entries.sort_by_cached_key(|(name, e)| [name.as_slice(), if e.is_dir() { b"/" } else { b"" }].concat());
  let mut bytes = Vec::new();
  for (name, entry) in entries {
    let child: GitOid = if entry.is_dir() {
      export_tree(store, repo, has, Some(entry.id), memo, written)?
    } else if entry.mode == MODE_GITLINK {
      entry.id[..20].try_into().expect("twenty bytes")
    } else {
      let blob = git_blob_of(store, &entry.id, &mut |_, _| Ok(()))?;
      if !has.object(&blob)? {
        let content = store.get(&entry.id)?.ok_or_else(|| format!("blob {} is not in the store", hex(&entry.id)))?;
        write_object(repo, "blob", &content)?;
        *written += 1;
      }
      blob
    };
    bytes.extend_from_slice(format!("{:o} ", entry.mode).as_bytes());
    bytes.extend_from_slice(&name);
    bytes.push(0);
    bytes.extend_from_slice(&child);
  }
  write_object(repo, "tree", &bytes)?;
  *written += 1;
  Ok(oid)
}

/// Write a commit into a Git repository, with every commit, tree and blob
/// behind it that the repository lacks, and point a ref at it. What the
/// repository has is asked of the repository, not assumed: a commit made
/// here has a Git id from the moment it is printed, and is in no Git
/// repository until it is written to one.
pub fn export(store: &mut Store, id: &Id, repo: &Path, refname: &str) -> Result<(GitOid, usize)> {
  let mut has = Has::open(repo)?;
  let mut memo = TreeMemo::default();
  let mut written = 0;
  // The commits to write, found walking back until the repository has one: parents before children.
  let mut missing: Vec<Id> = Vec::new();
  let mut seen = std::collections::HashSet::new();
  let mut todo = vec![*id];
  while let Some(at) = todo.pop() {
    if !seen.insert(at) {
      continue;
    }
    let oid = git_commit_of(store, &at, &mut memo, &mut |_, _| Ok(()))?;
    if has.object(&oid)? {
      continue;
    }
    missing.push(at);
    todo.extend(Commit::parents_of(store, &at)?);
  }
  // Reached later means older, or beside: written last to first, a commit's parents are there before it.
  for at in missing.iter().rev() {
    let commit = Commit::load(store, at)?;
    let root = root_of(store, at)?;
    let tree = export_tree(store, repo, &mut has, root, &mut memo, &mut written)?;
    let mut parents = Vec::with_capacity(commit.parents.len());
    for p in &commit.parents {
      parents.push(git_commit_of(store, p, &mut memo, &mut |_, _| Ok(()))?);
    }
    write_object(repo, "commit", &git_commit_bytes(&tree, &parents, &commit.rest))?;
    written += 1;
  }
  let oid = git_commit_of(store, id, &mut memo, &mut |_, _| Ok(()))?;
  let status = git(repo).args(["update-ref", refname, &hex(&oid)]).status().map_err(|e| e.to_string())?;
  if !status.success() {
    return Err(format!("git could not set {refname} to {}", hex(&oid)));
  }
  Ok((oid, written))
}

#[cfg(test)]
mod config_tests {
  use super::{ConfigEntry, Reading, config_key, include_applies, joined_attributes, key_of, value_text};
  use std::path::Path;

  /// The last value a file gives a key, read as the configuration is for `root`.
  fn file_value(file: &Path, root: &Path, section: &str, key: &str) -> Option<String> {
    let mut reading = Reading { root, strict: false, for_remotes: false, depth: 0, within: Vec::new(), files: Vec::new(), env: Vec::new() };
    let _ = reading.file(&file.to_string_lossy(), false);
    let wanted = key_of(section, key);
    reading.files.iter().rev().find(|entry: &&ConfigEntry| entry.key == wanted).map(|entry| value_text(entry.value.as_deref()))
  }

  /// The last value a text gives a key.
  fn text_value(text: &str, section: &str, key: &str) -> Option<String> {
    let wanted = key_of(section, key);
    let mut found = None;
    crate::gitconfig::parse(text.as_bytes(), &mut |named, value, _| {
      if named == wanted {
        found = Some(value_text(value));
      }
      Ok(())
    })
    .unwrap();
    found
  }

  /// The system's attributes are said first and the user's after them, so that the user's say
  /// over them; a system file with no last newline does not run into the user's first line.
  #[test]
  fn the_systems_attributes_are_under_the_users() {
    use crate::union::{Beyond, Merge, merge_of};
    let system = b"*.lst merge=system\nb.lst merge=both-system".to_vec();
    let user = b"a.lst merge=user\nb.lst merge=both-user\n".to_vec();
    let beyond = Beyond { above: None, below: joined_attributes(Some(system.clone()), Some(user.clone())) };
    let merge = |path: &[u8]| merge_of(|_: &[u8]| None, &beyond, path);
    assert_eq!(merge(b"a.lst"), Merge::Driver("user".into()));
    assert_eq!(merge(b"b.lst"), Merge::Driver("both-user".into()));
    assert_eq!(merge(b"c.lst"), Merge::Driver("system".into()));
    assert_eq!(joined_attributes(Some(system.clone()), None), Some(system));
    assert_eq!(joined_attributes(None, Some(user.clone())), Some(user));
    assert_eq!(joined_attributes(None, None), None);
  }

  /// A value is read as Git reads it (mizchi/newvcs#37: an alias with quotes in it lost one).
  #[test]
  fn a_configuration_value_is_read_as_git_reads_it() {
    for (raw, wanted) in [
      (" checkout", "checkout"),
      (" log --format=\\\"%h %s\\\"  ", "log --format=\"%h %s\""),
      (" \"commit -m\" ", "commit -m"),
      (" \"  kept  \" ", "  kept  "),
      (" status -sb # short", "status -sb"),
      (" \"a # b\" ; c", "a # b"),
      (" a\\\\b\\tc", "a\\b\tc"),
      // Outside quotes a semicolon begins a comment, which is why such an alias is written in them.
      (" !f() { echo \\\"$1\\\"; }; f", "!f() { echo \"$1\""),
      (" \"!f() { echo \\\"$1\\\"; }; f\"", "!f() { echo \"$1\"; }; f"),
      ("", ""),
    ] {
      assert_eq!(text_value(&format!("[a]\n\tk ={raw}\n"), "a", "k").as_deref(), Some(wanted), "{raw}");
    }
    let text = "[user]\n\tname = A # me\n[Alias]\n\tco = checkout\n\tlong = log \\\n  --oneline\n; note\n\tco = switch\n[merge \"both\"]\n\tdriver = sh x %A\n[core]\n\tbare\n";
    assert_eq!(text_value(text, "alias", "co").as_deref(), Some("switch"));
    assert_eq!(text_value(text, "alias", "long").as_deref(), Some("log   --oneline"));
    assert_eq!(text_value(text, "user", "name").as_deref(), Some("A"));
    assert_eq!(text_value(text, "merge \"both\"", "driver").as_deref(), Some("sh x %A"));
    assert_eq!(text_value(text, "core", "bare").as_deref(), Some("true"));
    assert_eq!(text_value(text, "alias", "none"), None);
    // The part in quotes is a name as written; the section's own is one whatever its case.
    assert_eq!(text_value(text, "Merge \"both\"", "Driver").as_deref(), Some("sh x %A"));
    assert_eq!(text_value(text, "merge \"Both\"", "driver"), None);
    assert_eq!(config_key("merge.a.b.driver"), Some(("merge \"a.b\"".to_string(), "driver")));
    assert_eq!(config_key("core.autocrlf"), Some(("core".to_string(), "autocrlf")));
    assert_eq!(config_key("core"), None);
  }

  /// The conditions of an `includeIf`, as Git decides them (case 84 has them against Git).
  #[test]
  fn an_include_under_a_condition_is_read_where_the_condition_holds() {
    let dir = crate::test_dir("nv-config-includeif");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("repo").join(".nv")).unwrap();
    std::fs::write(dir.join("repo").join(".nv").join("git-head"), "ref: refs/heads/feat/x\n").unwrap();
    let (dir, root) = (std::fs::canonicalize(&dir).unwrap(), dir.join("repo"));
    let holds = |condition: &str| include_applies(condition, &root, Some(&dir));
    for condition in
      ["gitdir:repo/", "gitdir:./repo/", "gitdir:**/repo/.git", "gitdir/i:REPO/", "onbranch:feat/", "onbranch:feat/*", "onbranch:f?at/x"]
    {
      assert!(holds(condition), "{condition}");
    }
    assert!(holds(&format!("gitdir:{}/", dir.display())));
    for condition in
      ["gitdir:Repo/", "gitdir:repo", "gitdir:./elsewhere/", "onbranch:feat", "onbranch:main", "hasconfig:remote.*.url:x", "gitdir", ""]
    {
      assert!(!holds(condition), "{condition}");
    }
    assert!(!include_applies("gitdir:./repo/", &root, None), "the environment is beside nothing");
    std::fs::write(dir.join("one"), "[a]\n\tk = one\n").unwrap();
    std::fs::write(dir.join("two"), "[a]\n\tk = two\n").unwrap();
    let text = "[a]\n\tk = file\n[includeIf \"onbranch:feat/\"]\n\tpath = one\n[includeif \"onbranch:main\"]\n\tpath = two\n[include \"x\"]\n\tpath = two\n";
    std::fs::write(dir.join("top"), text).unwrap();
    assert_eq!(file_value(&dir.join("top"), &root, "a", "k").as_deref(), Some("one"));
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A file a configuration includes says what it says where it is included: before what
  /// follows the line, after what precedes it. One that includes itself, however often, is
  /// read once and the lookup ends; one that is not there says nothing.
  #[test]
  fn an_included_file_is_read_where_it_is_named_and_a_circle_ends() {
    let dir = crate::test_dir("nv-config-includes");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("more")).unwrap();
    let around = "\tpath = top\n\tpath = more/inner\n".repeat(6);
    std::fs::write(
      dir.join("top"),
      format!("[a]\n\tearly = top\n\tlate = early in top\n[include]\n\tpath = nowhere\n{around}[a]\n\tlate = top\n"),
    )
    .unwrap();
    std::fs::write(
      dir.join("more").join("inner"),
      format!("[a]\n\tearly = inner\n\tlate = inner\n\tonly = inner\n[include]\n\tpath = ../top\n{around}"),
    )
    .unwrap();
    let of = |key: &str| file_value(&dir.join("top"), &dir, "a", key);
    assert_eq!(of("early").as_deref(), Some("inner"));
    assert_eq!(of("late").as_deref(), Some("top"));
    assert_eq!(of("only").as_deref(), Some("inner"));
    assert_eq!(of("none"), None);
    let _ = std::fs::remove_dir_all(&dir);
  }
}

#[cfg(test)]
mod ident_tests {
  use super::ident_part;

  #[test]
  fn names_and_addresses_are_cleaned_as_git_cleans_them() {
    assert_eq!(ident_part("A <b>"), "A b");
    assert_eq!(ident_part("A>"), "A");
    assert_eq!(ident_part("<a@b>"), "a@b");
    assert_eq!(ident_part(" A\nB, "), "AB");
    assert_eq!(ident_part("\"a@b\";"), "a@b");
    assert_eq!(ident_part("J. R. Writer."), "J. R. Writer.");
  }
}

#[cfg(test)]
mod stamp_tests {
  use super::{Stamp, stamp};

  /// What Git reads otherwise than nv could is not read, rather than read wrongly (fifth pass).
  #[test]
  fn a_date_in_a_form_nv_does_not_read_is_not_read() {
    for date in [
      "Nov 14 2023 22:13:20 +0100",
      "14 Nov 2023 22:13 +0100",
      "31 Feb 2023 22:13:20 +0100",
      "14 Nov 23 22:13:20 +0100",
      "2023-11-14T22:13:20.123Z",
      "14.11.2023 22:13:20",
      "2023-11-14 22:13",
      "1700000000,5",
      "1700000000.5 +0000",
      "@1700000000.5 GMT",
      "2023-11-14T23:60:59",
      "20261128T100000Z",
      "1795000000 0100",
      "1795000000 +01",
      "@123456789 EST",
      "@999999999 +2400",
      "@100000000 +9999",
      "@4102444800 Z",
      "1970-01-01T00:00:00+01:00",
      "2099-12-31T23:59:59-01:00",
    ] {
      assert_eq!(stamp(date), Stamp::NotRead, "{date}");
    }
    assert_eq!(stamp("1795000000 +01:00"), Stamp::Taken("1795000000 +0100".into()));
    // As mail writes it (mizchi/newvcs#15).
    assert_eq!(stamp("Thu, 07 Apr 2005 22:13:13 +0200"), Stamp::Taken("1112904793 +0200".into()));
    assert_eq!(stamp("7 april 2005 22:13:13 GMT"), Stamp::Taken("1112911993 +0000".into()));
    assert_eq!(stamp("07 Apr 99 22:13:13 +0200"), Stamp::Taken("923515993 +0200".into()));
    assert_eq!(stamp("07 Apr 1969 22:13:13 +0200"), Stamp::Refused);
    assert_eq!(stamp("100000000 -0000"), Stamp::Taken("100000000 +0000".into()));
    for date in ["1969-12-31T23:59:59Z", "2100-01-01T00:00:00Z", "@0", "@99999999", "-5 +0000", "4102444800 +0000"] {
      assert_eq!(stamp(date), Stamp::Refused, "{date}");
    }
  }
}
