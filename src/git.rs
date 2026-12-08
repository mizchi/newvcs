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
  c
}

/// A value of Git's configuration for the repository in `root`, from where Git takes one and in
/// its order: the environment (`GIT_CONFIG_COUNT` and its keys and values, then
/// `GIT_CONFIG_PARAMETERS`), the repository's
/// `.git/config`, then the user's. Read from the files; no process is started. A file one of
/// them includes (`include.path`, or `includeIf` where its condition holds) is read where it is
/// named. The system's file is read last (`GIT_CONFIG_SYSTEM`, or `/etc/gitconfig`, as the Git
/// of a distribution has it), unless `GIT_CONFIG_NOSYSTEM` says not to.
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
  config_env(root, section, key).or_else(own).or_else(|| config_files(root, section, key))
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
/// than nought is true; `false`, `no`, `off`, nought or nothing is false; anything else is none.
pub fn config_bool(value: &str) -> Option<bool> {
  let value = value.trim();
  if ["true", "yes", "on"].iter().any(|word| value.eq_ignore_ascii_case(word)) {
    return Some(true);
  }
  if value.is_empty() || ["false", "no", "off"].iter().any(|word| value.eq_ignore_ascii_case(word)) {
    return Some(false);
  }
  value.parse::<i64>().ok().map(|n| n != 0)
}

fn home() -> Option<std::path::PathBuf> {
  std::env::var_os("HOME").map(std::path::PathBuf::from)
}

/// A path as a configuration names one: `~/` is the user's home, and one that is not absolute
/// is beside the file that names it (`beside`; the environment has no such place, and names
/// nothing with one).
fn config_path(named: &str, beside: Option<&Path>) -> Option<std::path::PathBuf> {
  match named.strip_prefix("~/") {
    Some(rest) => Some(home()?.join(rest)),
    None if Path::new(named).is_absolute() => Some(named.into()),
    None => Some(beside?.join(named)),
  }
}

/// What the environment sets, in the order Git reads it, a later pair said after an earlier one:
/// pair `n` of `GIT_CONFIG_COUNT` is `GIT_CONFIG_KEY_<n>` and `GIT_CONFIG_VALUE_<n>`; then what
/// `GIT_CONFIG_PARAMETERS` holds, which is how `git -c <key>=<value>` hands configuration to the
/// commands it starts (twenty-eighth round: it was not read, and a commit failed for want of an
/// identity Git had).
fn env_pairs() -> Vec<(String, String)> {
  let mut out = Vec::new();
  if let Some(count) = std::env::var("GIT_CONFIG_COUNT").ok().and_then(|count| count.trim().parse::<u64>().ok()) {
    // One look over the environment, however many pairs the count claims.
    let mut pairs: Vec<(u64, String)> = std::env::vars_os()
      .filter_map(|(name, value)| {
        let n: u64 = name.to_str()?.strip_prefix("GIT_CONFIG_KEY_")?.parse().ok()?;
        (n < count).then_some((n, value.into_string().ok()?))
      })
      .collect();
    pairs.sort();
    out.extend(pairs.into_iter().filter_map(|(n, named)| Some((named, std::env::var(format!("GIT_CONFIG_VALUE_{n}")).ok()?))));
  }
  if let Ok(text) = std::env::var("GIT_CONFIG_PARAMETERS") {
    out.extend(parameters(&text));
  }
  out
}

/// The pairs of `GIT_CONFIG_PARAMETERS`, as Git's `git_config_from_parameters` reads them: each
/// quoted as the shell quotes, `'<key>'='<value>'`, or in the older form `'<key>=<value>'`; a key
/// with no value is a switch that is on. Where Git would find the text bogus, and stop, what is
/// read of it ends.
fn parameters(text: &str) -> Vec<(String, String)> {
  // One word as `sq_quote` writes it: between single quotes, with `'\''` and `'\!'` for a quote
  // and a bang; and what follows the closing quote.
  fn word(text: &str) -> Option<(String, &str)> {
    let mut rest = text.strip_prefix('\'')?;
    let mut out = String::new();
    loop {
      let end = rest.find('\'')?;
      out.push_str(&rest[..end]);
      rest = &rest[end + 1..];
      match rest.as_bytes() {
        [b'\\', escaped @ (b'\'' | b'!'), b'\'', ..] => {
          out.push(*escaped as char);
          rest = &rest[3..];
        }
        _ => return Some((out, rest)),
      }
    }
  }
  let mut out = Vec::new();
  let mut rest = text.trim_start();
  while !rest.is_empty() {
    let Some((key, after)) = word(rest) else { break };
    let pair = match after.strip_prefix('=') {
      Some(after) if after.starts_with('\'') => {
        let Some((value, after)) = word(after) else { break };
        rest = after;
        (key, value)
      }
      Some(after) => {
        rest = after;
        (key, "true".to_string())
      }
      None => {
        rest = after;
        match key.split_once('=') {
          Some((key, value)) => (key.to_string(), value.to_string()),
          None => (key, "true".to_string()),
        }
      }
    };
    if !rest.is_empty() && !rest.starts_with(|c: char| c.is_ascii_whitespace()) {
      break;
    }
    out.push(pair);
    rest = rest.trim_start();
  }
  out
}

/// What the environment sets for a key: the pair said last, and a pair that includes a file says
/// what the file says.
fn config_env(root: &Path, section: &str, key: &str) -> Option<String> {
  env_pairs().into_iter().rev().find_map(|(named, value)| {
    let (in_section, name) = config_key(&named)?;
    if let Some(condition) = includes(&in_section).filter(|_| name.eq_ignore_ascii_case("path")) {
      let applies = condition.is_none_or(|condition| include_applies(&condition, root, None));
      return config_in_file(&config_path(&value, None)?, root, section, key, 1).filter(|_| applies);
    }
    (same_section(&in_section, section) && name.eq_ignore_ascii_case(key)).then_some(value)
  })
}

/// Whether two sections are one to Git: the name whatever its case, the part in quotes as written.
fn same_section(a: &str, b: &str) -> bool {
  let parts = |s: &str| s.split_once(' ').map_or((s.to_string(), String::new()), |(name, sub)| (name.to_string(), sub.trim().to_string()));
  let ((a, a_sub), (b, b_sub)) = (parts(a), parts(b));
  a.eq_ignore_ascii_case(&b) && a_sub == b_sub
}

/// Whether a section includes files: `Some(None)` for `include`, and for `includeIf "<condition>"`
/// the condition.
fn includes(section: &str) -> Option<Option<String>> {
  let (name, sub) = section.split_once(' ').map_or((section, None), |(name, sub)| (name, Some(sub.trim())));
  match sub {
    None => name.eq_ignore_ascii_case("include").then_some(None),
    Some(sub) => name
      .eq_ignore_ascii_case("includeif")
      .then(|| Some(sub.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(sub).to_string())),
  }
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

fn config_files(root: &Path, section: &str, key: &str) -> Option<String> {
  config_sources(root).into_iter().find_map(|file| config_in_file(&file, root, section, key, 0))
}

/// The files of the configuration, the one that says over the others first: the repository's,
/// the user's, the system's.
fn config_sources(root: &Path) -> Vec<std::path::PathBuf> {
  let home = home();
  let global = match std::env::var_os("GIT_CONFIG_GLOBAL") {
    Some(file) => vec![std::path::PathBuf::from(file)],
    None => {
      let xdg = std::env::var_os("XDG_CONFIG_HOME").map(std::path::PathBuf::from).or_else(|| home.as_ref().map(|h| h.join(".config")));
      home.iter().map(|h| h.join(".gitconfig")).chain(xdg.map(|x| x.join("git").join("config"))).collect()
    }
  };
  std::iter::once(root.join(".git").join("config")).chain(global).chain(system_config()).collect()
}

/// Whether a section is a remote's (`remote "<name>"`).
/// The one `hasconfig:` condition there is. Another is false, and what it would include is not
/// read for addresses either.
const HASCONFIG_URL: &str = "hasconfig:remote.*.url:";

fn remote_section(header: &str) -> bool {
  // As Git reads a section's header: any white space between the section and its subsection.
  header.split_once(char::is_whitespace).is_some_and(|(name, sub)| name.eq_ignore_ascii_case("remote") && !sub.trim().is_empty())
}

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
  for file in config_sources(root) {
    urls_in(&file, root, &mut Vec::new(), &mut urls);
  }
  for (named, value) in env_pairs() {
    match config_key(&named) {
      Some((section, key)) if remote_section(&section) && key.eq_ignore_ascii_case("url") => urls.push(value),
      Some((section, key)) if key.eq_ignore_ascii_case("path") => {
        let holds = includes(&section).is_some_and(|condition| {
          condition.is_none_or(|condition| condition.starts_with(HASCONFIG_URL) || include_applies(&condition, root, None))
        });
        if let Some(file) = config_path(&value, None).filter(|_| holds) {
          urls_in(&file, root, &mut Vec::new(), &mut urls);
        }
      }
      _ => {}
    }
  }
  urls
}

fn urls_in(file: &Path, root: &Path, within: &mut Vec<std::path::PathBuf>, urls: &mut Vec<String>) {
  let Ok(file) = std::fs::canonicalize(file) else { return };
  if within.len() > INCLUDES_DEEP || within.contains(&file) {
    return;
  }
  let Ok(text) = std::fs::read_to_string(&file) else { return };
  within.push(file.clone());
  config_lines(&text, &remote_section, &mut |line| match line {
    ConfigLine::Value { name, value } => {
      if name.eq_ignore_ascii_case("url") {
        urls.push(value);
      }
    }
    ConfigLine::Include { path, condition } => {
      let holds = condition.is_none_or(|condition| condition.starts_with(HASCONFIG_URL) || include_applies(condition, root, file.parent()));
      if let Some(named) = config_path(&path, file.parent()).filter(|_| holds) {
        urls_in(&named, root, within, urls);
      }
    }
  });
  within.pop();
}

/// Whether Git takes a variable of the environment as true, as `git_env_bool` does: `true`, `yes`,
/// `on` or a number other than nought; unset, empty and anything else is false.
fn env_true(name: &str) -> bool {
  std::env::var(name).is_ok_and(|value| {
    let value = value.trim();
    ["true", "yes", "on"].iter().any(|word| value.eq_ignore_ascii_case(word)) || value.parse::<i64>().is_ok_and(|n| n != 0)
  })
}

/// The system's configuration file, read under every other. Git built for a distribution keeps it
/// in `/etc`; one built with another prefix keeps it under that, and there only
/// `GIT_CONFIG_SYSTEM` says where.
fn system_config() -> Option<std::path::PathBuf> {
  (!env_true("GIT_CONFIG_NOSYSTEM")).then(|| std::env::var_os("GIT_CONFIG_SYSTEM").map_or_else(|| "/etc/gitconfig".into(), Into::into))
}

/// The attributes Git reads for every repository, under the tree's own: the system's file
/// (`/etc/gitattributes`, unless `GIT_ATTR_NOSYSTEM` says not to), then the user's, which says
/// over it. `None` where there is neither.
pub fn outer_attributes(root: &Path) -> Option<Vec<u8>> {
  let system = (!env_true("GIT_ATTR_NOSYSTEM")).then(|| std::fs::read("/etc/gitattributes").ok()).flatten();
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

/// The last value a configuration file gives the repository in `root`, what it includes read
/// where it includes it. A file that is not there says nothing, as to Git.
fn config_in_file(file: &Path, root: &Path, section: &str, key: &str, depth: usize) -> Option<String> {
  included_in(file, root, section, key, &mut vec![std::path::PathBuf::new(); depth])
}

/// `within` is the files on the way here. One of them is not read again from inside itself (Git
/// stops with an error there, at the tenth; this says what the files say without the circle),
/// so that a file naming itself several times is read once and not once for every way round.
fn included_in(file: &Path, root: &Path, section: &str, key: &str, within: &mut Vec<std::path::PathBuf>) -> Option<String> {
  // The file it is, however it was named: `more/../top` is `top`.
  let file = &std::fs::canonicalize(file).ok()?;
  if within.len() > INCLUDES_DEEP || within.contains(file) {
    return None;
  }
  let text = std::fs::read_to_string(file).ok()?;
  within.push(file.clone());
  let found = config_in(&text, section, key, &mut |named, condition| {
    if condition.is_some_and(|condition| !include_applies(condition, root, file.parent())) {
      return None;
    }
    included_in(&config_path(named, file.parent())?, root, section, key, within)
  });
  within.pop();
  found
}

/// A line of a configuration file that says something: a value of a section that was wanted, or
/// a file the section includes (`path` under `include`, or under `includeIf` with its condition).
enum ConfigLine<'a> {
  Value { name: &'a str, value: String },
  Include { path: String, condition: Option<&'a str> },
}

/// The lines of a configuration file's text that say something, in order, values read as Git
/// reads them. Only the values of a section `wanted` takes are read; includes always are.
fn config_lines(text: &str, wanted: &dyn Fn(&str) -> bool, each: &mut dyn FnMut(ConfigLine)) {
  let (mut inside, mut including) = (false, None);
  let mut lines = text.lines();
  while let Some(line) = lines.next() {
    let line = line.trim_start();
    if let Some(rest) = line.strip_prefix('[') {
      let header = rest.split(']').next().unwrap_or_default().trim();
      inside = wanted(header);
      including = includes(header);
      continue;
    }
    if !(inside || including.is_some()) || line.starts_with(['#', ';']) {
      continue;
    }
    let (name, mut value) = match line.split_once('=') {
      Some((name, value)) => (name.trim(), value.to_string()),
      // A name alone is a switch that is on.
      None => (line.split(['#', ';']).next().unwrap_or_default().trim(), "true".to_string()),
    };
    // A line that ends in a backslash goes on in the next.
    while value.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1 {
      value.pop();
      match lines.next() {
        Some(more) => value.push_str(more),
        None => break,
      }
    }
    if let Some(condition) = including.as_ref().filter(|_| name.eq_ignore_ascii_case("path")) {
      each(ConfigLine::Include { path: config_text(&value), condition: condition.as_deref() });
    }
    if inside {
      each(ConfigLine::Value { name, value: config_text(&value) });
    }
  }
}

/// The last value a configuration file's text gives `key` in `section` (`core`, or
/// `merge "name"` with a subsection as the file writes it). A file it includes is asked through
/// `included`, with the condition it is included under if there is one, where the line that
/// names it stands: what it says is said there.
fn config_in(text: &str, section: &str, key: &str, included: &mut dyn FnMut(&str, Option<&str>) -> Option<String>) -> Option<String> {
  let mut found = None;
  config_lines(text, &|header| same_section(header, section), &mut |line| match line {
    ConfigLine::Include { path, condition } => {
      if let Some(value) = included(&path, condition) {
        found = Some(value);
      }
    }
    ConfigLine::Value { name, value } => {
      if name.eq_ignore_ascii_case(key) {
        found = Some(value);
      }
    }
  });
  found
}

/// A value as Git reads one from a configuration file: blanks around it dropped, what is
/// between double quotes kept as it is, a comment (`#`, `;`) outside quotes cut off, and after a
/// backslash a quote or a backslash as written, `n`, `t` and `b` for the characters they name.
fn config_text(raw: &str) -> String {
  let mut out = String::new();
  // How much of `out` is to stay: blanks after it, outside quotes, are dropped at the end.
  let mut kept = 0;
  let mut quoted = false;
  let mut chars = raw.trim_start().chars();
  while let Some(c) = chars.next() {
    match c {
      '"' => {
        quoted = !quoted;
        kept = out.len();
        continue;
      }
      '#' | ';' if !quoted => break,
      '\\' => match chars.next() {
        Some('n') => out.push('\n'),
        Some('t') => out.push('\t'),
        Some('b') => out.push('\u{8}'),
        Some(other) => out.push(other),
        None => {}
      },
      c => out.push(c),
    }
    if quoted || !c.is_whitespace() {
      kept = out.len();
    }
  }
  out.truncate(kept);
  out
}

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
    Some(path) => Some(match (path.strip_prefix("~/"), &home) {
      (Some(rest), Some(home)) => home.join(rest),
      _ => root.join(path),
    }),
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
      if status.starts_with('D') {
        changes.push((path, None));
        continue;
      }
      let mode = u32::from_str_radix(new_mode, 8).map_err(|_| format!("unexpected mode `{new_mode}`"))?;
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
    let id = Commit { parents, rest: rest.to_vec(), changes }.store(store)?;
    store.set_root(id, root)?;
    store.map_git(Kind::Commit, id, commit_oid)?;
    done.commits += 1;
    if tree != tree_oid {
      done.mismatches.push(format!("{hash}: tree {} instead of {}", hex(&tree), hex(&tree_oid)));
    } else if git_hash("commit", &git_commit_bytes(&tree, &parent_oids, rest)) != commit_oid {
      done.mismatches.push(format!("{hash}: commit object differs"));
    }
  }
  // A history's worth of new objects is worth a new index of them at once; a few commits' worth is not.
  if done.commits + done.blobs >= 4096 {
    store.checkpoint()?;
  } else {
    store.flush()?;
  }
  Ok(done)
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
  use super::{config_in, config_in_file, config_key, config_text, include_applies, includes, joined_attributes};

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
      assert_eq!(config_text(raw), wanted, "{raw}");
    }
    let text = "[user]\n\tname = A # me\n[Alias]\n\tco = checkout\n\tlong = log \\\n  --oneline\n; note\n\tco = switch\n[merge \"both\"]\n\tdriver = sh x %A\n[core]\n\tbare\n";
    assert_eq!(config_in(text, "alias", "co", &mut |_, _| None).as_deref(), Some("switch"));
    assert_eq!(config_in(text, "alias", "long", &mut |_, _| None).as_deref(), Some("log   --oneline"));
    assert_eq!(config_in(text, "user", "name", &mut |_, _| None).as_deref(), Some("A"));
    assert_eq!(config_in(text, "merge \"both\"", "driver", &mut |_, _| None).as_deref(), Some("sh x %A"));
    assert_eq!(config_in(text, "core", "bare", &mut |_, _| None).as_deref(), Some("true"));
    assert_eq!(config_in(text, "alias", "none", &mut |_, _| None), None);
    // The part in quotes is a name as written; the section's own is one whatever its case.
    assert_eq!(config_in(text, "Merge \"both\"", "Driver", &mut |_, _| None).as_deref(), Some("sh x %A"));
    assert_eq!(config_in(text, "merge \"Both\"", "driver", &mut |_, _| None), None);
    assert_eq!(config_key("merge.a.b.driver"), Some(("merge \"a.b\"".to_string(), "driver")));
    assert_eq!(config_key("core.autocrlf"), Some(("core".to_string(), "autocrlf")));
    assert_eq!(config_key("core"), None);
  }

  /// The conditions of an `includeIf`, as Git decides them (case 84 has them against Git).
  #[test]
  fn an_include_under_a_condition_is_read_where_the_condition_holds() {
    let dir = std::env::temp_dir().join(format!("nv-config-includeif-{}", std::process::id()));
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
    assert_eq!(includes("Include"), Some(None));
    assert_eq!(includes("includeIf \"gitdir:/x/\""), Some(Some("gitdir:/x/".to_string())));
    assert_eq!(includes("include \"x\""), None);
    assert_eq!(includes("user"), None);
    let text = "[a]\n\tk = file\n[includeIf \"onbranch:feat/\"]\n\tpath = one\n[includeif \"onbranch:main\"]\n\tpath = two\n";
    let asked = |named: &str, condition: Option<&str>| condition.is_some_and(&holds).then(|| named.to_string());
    assert_eq!(config_in(text, "a", "k", &mut { asked }).as_deref(), Some("one"));
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// A file a configuration includes says what it says where it is included: before what
  /// follows the line, after what precedes it. One that includes itself, however often, is
  /// read once and the lookup ends; one that is not there says nothing.
  #[test]
  fn an_included_file_is_read_where_it_is_named_and_a_circle_ends() {
    let dir = std::env::temp_dir().join(format!("nv-config-includes-{}", std::process::id()));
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
    let of = |key: &str| config_in_file(&dir.join("top"), &dir, "a", key, 0);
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
