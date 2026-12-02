//! The keys this user holds for servers. Who may read a repository and who may write to it is
//! the server's to say, and a key is how it knows who asks.
//!
//! A key is kept outside every workspace, in a file only its owner may read: a workspace is
//! cloned, forked and handed around, and a key is not. `NV_TOKEN` gives one for the length of a
//! command. A key is sent only to the address it was kept for, and never over plain http to
//! another machine.

use crate::Result;
use std::path::PathBuf;

/// Where the keys are kept: `NV_KEYS`, or `nv/keys` in the user's configuration directory.
pub fn file() -> Result<PathBuf> {
  let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
  if let Some(path) = set("NV_KEYS") {
    return Ok(path);
  }
  let base = set("XDG_CONFIG_HOME")
    .or_else(|| set("HOME").map(|home| home.join(".config")))
    .ok_or("there is no HOME to keep keys under: NV_KEYS names the file to keep them in")?;
  Ok(base.join("nv").join("keys"))
}

/// An address a key is kept for: a server, an owner on it, or a repository. As it is compared.
pub fn address(url: &str) -> Result<String> {
  let url = url.trim_end_matches('/');
  let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
  let parts: Vec<&str> = rest.map(|rest| rest.split('/').collect()).unwrap_or_default();
  let plain = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_graphic() && !b"?#@\\".contains(&b));
  if parts.is_empty() || parts.len() > 3 || !parts.iter().all(plain) {
    return Err(format!("`{url}` is not a server or a repository on one: http(s)://host[/<owner>[/<repo>]]"));
  }
  Ok(url.to_string())
}

/// Whether a key is what a request can carry: printable, and one word.
fn key_ok(key: &str) -> bool {
  !key.is_empty() && key.len() <= 512 && key.bytes().all(|b| b.is_ascii_graphic())
}

/// Each address and its key, as the file has them.
fn listed() -> Result<Vec<(String, String)>> {
  let path = file()?;
  let text = match std::fs::read_to_string(&path) {
    Ok(text) => text,
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
    Err(e) => return Err(format!("cannot read the keys in {}: {e}", path.display())),
  };
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?.permissions().mode();
    if mode & 0o077 != 0 {
      return Err(format!("{0} holds keys and others may read it: `chmod 600 {0}`, and no key in it is used until then", path.display()));
    }
  }
  Ok(text.lines().filter_map(|line| line.split_once(' ')).map(|(at, key)| (at.to_string(), key.trim().to_string())).collect())
}

/// Whether `url` is `at` or something below it.
fn under(url: &str, at: &str) -> bool {
  url.strip_prefix(at).is_some_and(|rest| rest.is_empty() || rest.starts_with('/') || rest.starts_with('?'))
}

/// Whether a key may travel to this address: over https, or to this machine.
fn private(url: &str) -> bool {
  let Some(rest) = url.strip_prefix("http://") else { return url.starts_with("https://") };
  let host = rest.split('/').next().unwrap_or_default();
  // The name, with nothing after it but a port.
  let name = match host.strip_prefix('[') {
    Some(v6) => match v6.split_once(']') {
      Some((name, after)) if after.is_empty() || after.starts_with(':') => name,
      _ => "",
    },
    None => host.split(':').next().unwrap_or_default(),
  };
  matches!(name, "localhost" | "127.0.0.1" | "::1")
}

/// The key to send with a request to `url`, if this user has one: `NV_TOKEN`, or the one kept
/// for the longest address the request is under.
pub fn for_request(url: &str) -> Result<Option<String>> {
  let given = std::env::var("NV_TOKEN").ok().filter(|key| !key.is_empty());
  let key = match given {
    Some(key) if key_ok(&key) => Some(key),
    Some(_) => return Err("NV_TOKEN is not a key: one word of printable characters".into()),
    None => listed()?.into_iter().filter(|(at, _)| under(url, at)).max_by_key(|(at, _)| at.len()).map(|(_, key)| key),
  };
  if key.is_some() && !private(url) {
    let server = url.split('/').take(3).collect::<Vec<_>>().join("/");
    return Err(format!("a key is not sent over http to another machine: {server} has to be reached by https"));
  }
  Ok(key)
}

/// Whether a key is kept for this very address.
pub fn kept(url: &str) -> Result<bool> {
  let at = address(url)?;
  Ok(listed()?.iter().any(|(known, _)| *known == at))
}

/// Keep `key` for `url`, in place of the one kept for it before. `None` forgets it. The file is
/// replaced whole, and is its owner's alone from the moment it exists.
pub fn keep(url: &str, key: Option<&str>) -> Result<PathBuf> {
  let at = address(url)?;
  if let Some(key) = key {
    if !key_ok(key) {
      return Err("that is not a key: one word of printable characters".into());
    }
    if !private(&at) {
      return Err(format!("a key is not sent over http to another machine: {at} has to be an https address"));
    }
  }
  let mut all = listed()?;
  all.retain(|(known, _)| *known != at);
  if let Some(key) = key {
    all.push((at, key.to_string()));
  }
  all.sort();
  let path = file()?;
  let dir = path.parent().ok_or_else(|| format!("{} is not a file in a directory", path.display()))?;
  let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
  std::fs::create_dir_all(dir).map_err(fail)?;
  let temp = dir.join(format!(".keys.tmp{}", std::process::id()));
  let text: String = all.iter().map(|(at, key)| format!("{at} {key}\n")).collect();
  let written = (|| -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
      use std::os::unix::fs::OpenOptionsExt;
      options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    std::fs::rename(&temp, &path)
  })();
  written.map_err(|e| {
    let _ = std::fs::remove_file(&temp);
    fail(e)
  })?;
  Ok(path)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn a_key_goes_only_below_the_address_it_was_kept_for() {
    assert!(under("https://h/a/b/push/main?after=1", "https://h/a/b"));
    assert!(under("https://h/a/b", "https://h/a/b"));
    assert!(under("https://h/a/b/refs/main", "https://h"));
    assert!(!under("https://h/a/bc/refs/main", "https://h/a/b"));
    assert!(!under("https://h.evil/a/b", "https://h"));
    assert!(!under("https://h:8443/a/b", "https://h"));
  }

  #[test]
  fn a_key_travels_by_https_or_stays_on_this_machine() {
    for url in ["https://example.com/a/b", "http://localhost:8799/a/b", "http://127.0.0.1/a", "http://[::1]:8799/a/b"] {
      assert!(private(url), "{url}");
    }
    for url in [
      "http://example.com/a/b",
      "http://localhost.example.com/a",
      "http://127.0.0.1.example.com/a",
      "ftp://localhost/a",
      "http://[::1].example.com/a",
    ] {
      assert!(!private(url), "{url}");
    }
  }

  #[test]
  fn an_address_is_a_server_an_owner_or_a_repository() {
    for url in ["https://h", "https://h/", "http://localhost:8799/a", "https://h/a/b"] {
      assert!(address(url).is_ok(), "{url}");
    }
    for url in ["h/a/b", "https://", "https://h/a/b/c", "https://h//b", "https://h/a b", "https://u@h/a", "https://h/a?x"] {
      assert!(address(url).is_err(), "{url}");
    }
  }
}
