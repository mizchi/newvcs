//! What Git's `fsck` holds the two files it reads from a tree to: `.gitmodules` and
//! `.gitattributes`, under any name a file system takes for them (Git 2.43, `fsck.c`). A Git
//! remote that checks what it is pushed (GitHub does) refuses a history that breaks one of these,
//! and a `.gitmodules` that breaks one is how submodules were made to run commands. The server
//! holds a push to the same (`server/src/fsck.ts`), and a client what it takes from a server:
//! `tests/dotfile-cases.txt` has both sides' verdicts, which the Rust side's test checks against
//! Git's own `fsck`.

/// Which of the two a name is, as Git's `is_hfs_dotgit…` and `is_ntfs_dotgit…` take it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dotfile {
  Modules,
  Attributes,
}

/// Whether `name` is one of the two, to a file system: in any case, with the characters HFS+
/// ignores, with what NTFS drops from the end or after a `:`, or as one of NTFS's short names.
pub fn dotfile(name: &[u8]) -> Option<Dotfile> {
  let trimmed = crate::manifest::dot_folded(name);
  let trimmed = trimmed.as_bytes();
  [(Dotfile::Modules, &b"gitmodules"[..], &b"gi7eba"[..]), (Dotfile::Attributes, b"gitattributes", b"gi7d29")]
    .into_iter()
    .find(|(_, long, short)| crate::manifest::is_dot(trimmed, long, short))
    .map(|(kind, _, _)| kind)
}

/// What is wrong, to Git, with an entry of a tree at a name `dotfile` knows: either is read as a
/// file, so a directory or another repository's commit there is refused (`gitmodulesBlob`,
/// `gitattributesBlob`, or missing), and a link at `.gitmodules` (`gitmodulesSymlink`).
pub fn entry_said(path: &[u8], name: &[u8], mode: u32) -> Option<String> {
  let kind = dotfile(name)?;
  let what = match mode {
    crate::manifest::MODE_DIR => "a directory",
    crate::manifest::MODE_GITLINK => "another repository's commit",
    crate::manifest::MODE_LINK if kind == Dotfile::Modules => return Some(crate::manifest::modules_link_said(path)),
    _ => return None,
  };
  Some(format!(
    "`{}` is {what} where Git reads the file `{}`, and Git's fsck refuses it",
    String::from_utf8_lossy(path),
    if kind == Dotfile::Modules { ".gitmodules" } else { ".gitattributes" }
  ))
}

/// What is wrong with a path that has one of the two as a directory on its way.
pub fn path_said(path: &[u8]) -> Option<String> {
  let parts: Vec<&[u8]> = path.split(|&b| b == b'/').collect();
  let at = parts[..parts.len().saturating_sub(1)].iter().position(|part| dotfile(part).is_some())?;
  entry_said(&parts[..=at].join(&b'/'), parts[at], crate::manifest::MODE_DIR)
}

/// What is wrong with the content of a file at `path`, a name `dotfile` knows, if anything.
pub fn content_said(path: &[u8], kind: Dotfile, bytes: &[u8]) -> Option<String> {
  let why = match kind {
    Dotfile::Modules => modules_said(bytes)?,
    Dotfile::Attributes => attributes_said(bytes)?,
  };
  Some(format!("`{}` is a file Git's fsck refuses: {why}", String::from_utf8_lossy(path)))
}

/// `.gitattributes` as a blob: no line of 2,048 bytes or more before the first NUL, its CR
/// counted (`gitattributesLineLength`), and 100 MB at most (`gitattributesLarge`).
fn attributes_said(bytes: &[u8]) -> Option<String> {
  if bytes.len() > 100 << 20 {
    return Some("an attributes file of more than 100 MB".into());
  }
  let text = bytes.split(|&b| b == 0).next().unwrap_or_default();
  text.split(|&b| b == b'\n').any(|line| line.len() >= 2_048).then(|| "a line of 2,048 bytes or more".into())
}

/// `.gitmodules`, read as Git reads its configuration, as far as it can be read: of each
/// `submodule.<name>.<key>`, the name may have no `..` between slashes (`gitmodulesName`), the
/// `url` may not be an option or one that writes a newline where Git asks for credentials
/// (`gitmodulesUrl`), the `path` may not be an option (`gitmodulesPath`), and `update` may not be
/// a command (`gitmodulesUpdate`). What does not parse is not refused (`gitmodulesParse` is no
/// error): what came before it is still held to these.
fn modules_said(bytes: &[u8]) -> Option<String> {
  let mut said = None;
  read_config(bytes, |var, value| {
    if said.is_some() {
      return;
    }
    let Some(rest) = var.strip_prefix(b"submodule.") else { return };
    let Some(dot) = rest.iter().rposition(|&b| b == b'.') else { return };
    let (name, key) = (c_str(&rest[..dot]), &rest[dot + 1..]);
    let value = value.map(c_str);
    said = if !name_ok(name) {
      Some(format!("a submodule named {:?}", String::from_utf8_lossy(name)))
    } else if key == b"url" && value.is_some_and(|url| !url_ok(url)) {
      Some(format!("the url of submodule {:?}", String::from_utf8_lossy(name)))
    } else if key == b"path" && value.is_some_and(|path| path.first() == Some(&b'-')) {
      Some(format!("the path of submodule {:?} is an option", String::from_utf8_lossy(name)))
    } else if key == b"update" && value.is_some_and(|update| update.first() == Some(&b'!')) {
      Some(format!("submodule {:?} is updated by a command", String::from_utf8_lossy(name)))
    } else {
      None
    };
  });
  said
}

/// What C reads of bytes: up to the first NUL.
fn c_str(bytes: &[u8]) -> &[u8] {
  bytes.split(|&b| b == 0).next().unwrap_or_default()
}

fn dir_sep(b: u8) -> bool {
  b == b'/' || b == b'\\'
}

/// `check_submodule_name`: not empty, and no `..` as a component.
fn name_ok(name: &[u8]) -> bool {
  !name.is_empty() && !name.split(|&b| dir_sep(b)).any(|part| part == b"..")
}

/// `check_submodule_url`.
fn url_ok(url: &[u8]) -> bool {
  if url.first() == Some(&b'-') {
    return false;
  }
  let dot = |p: &[u8]| p.len() >= 2 && p[0] == b'.' && dir_sep(p[1]);
  let dotdot = |p: &[u8]| p.len() >= 3 && p[0] == b'.' && p[1] == b'.' && dir_sep(p[2]);
  if dot(url) || dotdot(url) || url.starts_with(b"git://") {
    if c_str(&url_decode(url)).contains(&b'\n') {
      return false;
    }
    let (mut next, mut ups) = (url, 0);
    loop {
      if dotdot(next) {
        ups += 1;
        next = &next[3..];
      } else if dot(next) {
        next = &next[2..];
      } else {
        break;
      }
    }
    return !(ups > 0 && matches!(next.first(), Some(b':' | b'/')));
  }
  let curl = [&b"http::"[..], b"https::", b"ftp::", b"ftps::"]
    .iter()
    .find_map(|prefix| url.strip_prefix(*prefix))
    .or_else(|| [&b"http://"[..], b"https://", b"ftp://", b"ftps://"].iter().any(|prefix| url.starts_with(prefix)).then_some(url));
  match curl {
    Some(curl) => credential_ok(curl),
    None => true,
  }
}

/// `credential_from_url_gently`, quietly, and a host that is not empty.
fn credential_ok(url: &[u8]) -> bool {
  let Some(proto_end) = url.windows(3).position(|w| w == b"://").filter(|&at| at > 0) else { return false };
  let cp = &url[proto_end + 3..];
  let at = cp.iter().position(|&b| b == b'@');
  let colon = cp.iter().position(|&b| b == b':');
  let slash = cp.iter().position(|b| b"/?#".contains(b)).unwrap_or(cp.len());
  let mut parts: Vec<Vec<u8>> = vec![url[..proto_end].to_vec()];
  let host = match at {
    Some(at) if at < slash => {
      match colon {
        Some(colon) if colon < at => {
          parts.push(url_decode(&cp[..colon]));
          parts.push(url_decode(&cp[colon + 1..at]));
        }
        _ => parts.push(url_decode(&cp[..at])),
      }
      url_decode(&cp[at + 1..slash])
    }
    _ => url_decode(&cp[..slash]),
  };
  let mut path = &cp[slash..];
  while path.first() == Some(&b'/') {
    path = &path[1..];
  }
  if !path.is_empty() {
    parts.push(url_decode(path));
  }
  let host_ok = !c_str(&host).is_empty();
  parts.push(host);
  host_ok && parts.iter().all(|part| !c_str(part).contains(&b'\n'))
}

/// `url_decode_mem`: what is before the first `:` as it is, `%xx` decoded after it, but for
/// `%00`, which Git leaves as it is.
fn url_decode(url: &[u8]) -> Vec<u8> {
  let url = c_str(url);
  let start = match url.iter().position(|&b| b == b':') {
    Some(colon) if colon > 0 => colon,
    _ => 0,
  };
  let mut out = url[..start].to_vec();
  let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
  let mut at = start;
  while at < url.len() {
    if url[at] == b'%'
      && at + 2 < url.len()
      && let (Some(high), Some(low)) = (hex(url[at + 1]), hex(url[at + 2]))
      && high << 4 | low != 0
    {
      out.push(high << 4 | low);
      at += 3;
      continue;
    }
    out.push(url[at]);
    at += 1;
  }
  out
}

/// Git's configuration format, read as `git_parse_source` reads it: each variable, as
/// `section[.subsection].key` with section and key in lower case, and its value (`None` for a
/// key with no `=`). Reading stops where the text stops being configuration.
fn read_config(bytes: &[u8], mut each: impl FnMut(&[u8], Option<&[u8]>)) {
  let mut source = Source { bytes, at: 0, eof: false };
  let space = |c: u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r');
  let key_char = |c: u8| c.is_ascii_alphanumeric() || c == b'-';
  let mut var: Vec<u8> = Vec::new();
  let mut base = 0;
  let mut comment = false;
  loop {
    // A byte-order mark is read as what it is, in a blob: no configuration (Git skips one only
    // in a file).
    let c = source.next();
    if c == b'\n' {
      if source.eof {
        return;
      }
      comment = false;
      continue;
    }
    if comment || space(c) {
      continue;
    }
    if c == b'#' || c == b';' {
      comment = true;
      continue;
    }
    if c == b'[' {
      var.clear();
      let ok = loop {
        let c = source.next();
        if source.eof {
          break false;
        }
        if c == b']' {
          break true;
        }
        if space(c) {
          // `[section "subsection"]`: the subsection as it is, escapes taken out.
          let mut c = c;
          while space(c) {
            if c == b'\n' {
              return;
            }
            c = source.next();
          }
          if c != b'"' {
            return;
          }
          var.push(b'.');
          loop {
            let mut c = source.next();
            if c == b'\n' {
              return;
            }
            if c == b'"' {
              break;
            }
            if c == b'\\' {
              c = source.next();
              if c == b'\n' {
                return;
              }
            }
            var.push(c);
          }
          break source.next() == b']';
        }
        if !key_char(c) && c != b'.' {
          break false;
        }
        var.push(c.to_ascii_lowercase());
      };
      if !ok || var.is_empty() {
        return;
      }
      var.push(b'.');
      base = var.len();
      continue;
    }
    if !c.is_ascii_alphabetic() {
      return;
    }
    var.truncate(base);
    var.push(c.to_ascii_lowercase());
    let mut c;
    loop {
      c = source.next();
      if source.eof || !key_char(c) {
        break;
      }
      var.push(c.to_ascii_lowercase());
    }
    while c == b' ' || c == b'\t' {
      c = source.next();
    }
    if c == b'\n' {
      each(&var, None);
      if source.eof {
        return;
      }
      continue;
    }
    if c != b'=' {
      return;
    }
    let Some(value) = value(&mut source) else { return };
    each(&var, Some(&value));
    if source.eof {
      return;
    }
  }
}

/// `parse_value`: up to the end of the line, quotes and escapes taken out, white space at either
/// end dropped, a comment ended by the line. `None` where Git stops reading.
fn value(source: &mut Source) -> Option<Vec<u8>> {
  let (mut out, mut spaces, mut quote, mut comment) = (Vec::new(), 0, false, false);
  loop {
    let mut c = source.next();
    if c == b'\n' {
      return (!quote).then_some(out);
    }
    if comment {
      continue;
    }
    if matches!(c, b' ' | b'\t' | b'\r') && !quote {
      if !out.is_empty() {
        spaces += 1;
      }
      continue;
    }
    if !quote && (c == b';' || c == b'#') {
      comment = true;
      continue;
    }
    out.extend(std::iter::repeat_n(b' ', spaces));
    spaces = 0;
    if c == b'\\' {
      c = match source.next() {
        b'\n' => continue,
        b't' => b'\t',
        b'b' => 8,
        b'n' => b'\n',
        c @ (b'\\' | b'"') => c,
        _ => return None,
      };
      out.push(c);
      continue;
    }
    if c == b'"' {
      quote = !quote;
      continue;
    }
    out.push(c);
  }
}

/// `get_next_char`: a CRLF is a newline, and the end is a newline.
struct Source<'a> {
  bytes: &'a [u8],
  at: usize,
  eof: bool,
}

impl Source<'_> {
  fn next(&mut self) -> u8 {
    let Some(&c) = self.bytes.get(self.at) else {
      self.eof = true;
      return b'\n';
    };
    self.at += 1;
    if c == b'\r' && self.bytes.get(self.at) == Some(&b'\n') {
      self.at += 1;
      return b'\n';
    }
    c
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// The same names as `server/test/fsck.test.ts`: either file is read as a file, so nothing else
  /// is taken there, nor on the way to a path (round 20: a directory `.gitmodules` was taken).
  #[test]
  fn nothing_but_a_file_is_where_git_reads_gitmodules_or_gitattributes() {
    for name in [
      ".gitmodules",
      ".GITMODULES",
      "GITMOD~1",
      "gi7eba~1",
      ".gitattributes",
      ".GitAttributes ",
      "GITATT~2",
      "gi7d29~3",
      ".gitattributes::$DATA",
    ] {
      let name = name.as_bytes();
      assert!(dotfile(name).is_some(), "{name:?}");
      assert!(entry_said(name, name, crate::manifest::MODE_DIR).is_some());
      assert!(entry_said(name, name, crate::manifest::MODE_GITLINK).is_some());
      assert!(entry_said(name, name, 0o100644).is_none());
    }
    assert!(entry_said(b".gitattributes", b".gitattributes", crate::manifest::MODE_LINK).is_none());
    assert!(entry_said(b".gitmodules", b".gitmodules", crate::manifest::MODE_LINK).is_some());
    for name in [".gitattribute", "gitattributes", "GITATT~5", ".gitignore"] {
      assert!(dotfile(name.as_bytes()).is_none(), "{name}");
    }
    assert!(path_said(b".gitmodules/x").is_some());
    assert!(path_said(b"a/.GITATTRIBUTES/b/c").is_some());
    assert!(path_said(b"a/.gitattributes").is_none());
    assert!(crate::manifest::unrecordable(b".gitattributes/x", Some(0o100644)).is_some());
    assert!(crate::manifest::unrecordable(b"a/.gitattributes", Some(0o100644)).is_none());
  }

  /// The cases both sides are held to: `.gitmodules` and `.gitattributes` put together from
  /// pieces by a fixed sequence, each judged by Git's own `fsck` (Git 2.43) and by `content_said`,
  /// which have to agree. Written to `tests/dotfile-cases.txt`, which `server/test/fsck.test.ts`
  /// reads: what the server refuses is what a client refuses. `NV_WRITE_CASES=1` writes it anew.
  #[test]
  fn what_is_refused_of_the_files_git_reads_is_what_git_s_fsck_refuses() {
    let mut seed: u64 = 0x2545F4914F6CDD1D;
    let mut next = |n: usize| {
      seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
      ((seed >> 33) as usize) % n
    };
    let headers: [&[u8]; 26] = [
      b"[submodule \"x\"]",
      b"[submodule \"a/../b\"]",
      b"[submodule \"..\"]",
      b"[submodule \"\"]",
      b"[submodule \"a\\\\..\\\\b\"]",
      b"[submodule \"a\\\\..\"]",
      b"[Submodule \"x\"]",
      b"[submodule.X]",
      b"[submodule.a..b]",
      b"[submodule \"x\" ]",
      b"[submodule  \"x\"]",
      b"[submodule\t\"x\"]",
      b"[submodule \"x\\\"y\"]",
      b"[core]",
      b"[submodule]",
      b"[submodule \"../x\"]",
      b"[submodule \"x/..\"]",
      b"[submodule \"...\"]",
      b"[ \"x\"]",
      b"[submodule \"x",
      b"\xef\xbb\xbf[submodule \"x\"]",
      b"\xef\xbb[submodule \"x\"]",
      b"[submodule \"x\\0y/..\"]",
      b"[submodule \"x\"] # c",
      b"[submodule \"x\"]url=-x",
      b"[sub_module \"x\"]",
    ];
    let keys: [&[u8]; 9] = [b"url", b"URL", b"path", b"update", b"Update", b"branch", b"ur-l", b"url2", b"1url"];
    let values: [&[u8]; 60] = [
      b"--upload-pack=x",
      b"-x",
      b"\"-x\"",
      b" -x",
      b"\\-x",
      b"https://e.com/x",
      b"https://",
      b"https:///x",
      b"https://%0a/x",
      b"https://e.com/%0a",
      b"https://u%0a@e.com/x",
      b"https://u:p%0a@e.com/x",
      b"https://u:p@/x",
      b"https://@e.com",
      b"https://e.com:%0a",
      b"https://%00/x",
      b"https://e.com/%00%0a",
      b"https://e.com/x\\ny",
      b"https://e.com?%0a",
      b"https://e.com#x%0a",
      b"https://u@e.com@f/x",
      b"http::https://e.com",
      b"http::https://",
      b"https::%0a://e",
      b"ftp://e.com",
      b"ftps://",
      b"ftp://%0A",
      b"git://e.com/x",
      b"git://e.com/%0a",
      b"git://%0a",
      b"../x",
      b"./x",
      b"../../x",
      b"..\\\\x",
      b"../:x",
      b"..//x",
      b"../:",
      b"./../x",
      b"././:x",
      b"../%0a",
      b"./%0a",
      b"..%2f..%2fx",
      b"x:y",
      b"ssh://e.com/x",
      b"e.com:x",
      b"!cmd",
      b"\"!cmd\"",
      b" !cmd",
      b"none",
      b"a # comment",
      b"\"a ; b\"",
      b"\"unterminated",
      b"a\\",
      b"\"a\\tb\"",
      b"%0a",
      b"HTTPS://e.com/%0a",
      b"http://e.com/a%0",
      b"http://e.com/a%0g%0a",
      b"https:\\\\e.com",
      b"",
    ];
    let ends: [&[u8]; 3] = [b"\n", b"\r\n", b""];
    let around: [&[u8]; 6] = [b"", b"# comment\n", b"; c\n", b"!!!\n", b"[core]\n\tx = 1\n", b"\n\n"];
    let mut modules: Vec<Vec<u8>> = Vec::new();
    for header in headers {
      for value in [&b"-x"[..], b"https://e.com/x", b"https://%0a/x"] {
        modules.push([header, b"\n\turl = ", value, b"\n"].concat());
      }
    }
    for key in keys {
      for value in values {
        modules.push([&b"[submodule \"x\"]\n\t"[..], key, b" = ", value, b"\n"].concat());
      }
    }
    for _ in 0..2_000 {
      let entry = |next: &mut dyn FnMut(usize) -> usize| {
        let eq: &[u8] = [&b" = "[..], b"=", b"\t=\t", b"", b" "][next(5)];
        [headers[next(headers.len())], b"\n\t", keys[next(keys.len())], eq, values[next(values.len())], ends[next(ends.len())]].concat()
      };
      let mut text = around[next(around.len())].to_vec();
      text.extend(entry(&mut next));
      if next(3) == 0 {
        text.extend_from_slice(around[next(around.len())]);
        text.extend(entry(&mut next));
      }
      modules.push(text);
    }
    let mut attributes: Vec<Vec<u8>> = Vec::new();
    for length in [0usize, 1, 2_046, 2_047, 2_048, 2_049, 4_000] {
      for (before, end) in
        [(&b""[..], &b"\n"[..]), (b"", b"\r\n"), (b"", b""), (b"a\n", b"\n"), (b"a\0\n", b"\n"), (b"\0", b"\n"), (b"\xef\xbb\xbf", b"\n")]
      {
        let line = vec![b'x'; length];
        attributes.push([before, &line[..], end, b"*.txt text\n"].concat());
        attributes.push([before, &line[..], end].concat());
      }
    }
    modules.sort();
    modules.dedup();
    attributes.sort();
    attributes.dedup();

    let verdicts = |name: &str, cases: &[Vec<u8>]| -> Vec<bool> {
      let dir = std::env::temp_dir().join(format!("nv-fsck-cases-{}-{name}", std::process::id()));
      let _ = std::fs::remove_dir_all(&dir);
      let git = |args: &[&str], input: Option<&[u8]>| {
        use std::io::Write;
        let mut child = std::process::Command::new("git")
          .args(args)
          .current_dir(&dir)
          .env("GIT_CONFIG_GLOBAL", "/dev/null")
          .env("GIT_CONFIG_SYSTEM", "/dev/null")
          .stdin(std::process::Stdio::piped())
          .stdout(std::process::Stdio::piped())
          .stderr(std::process::Stdio::piped())
          .spawn()
          .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let input = input.map(<[u8]>::to_vec).unwrap_or_default();
        let writer = std::thread::spawn(move || stdin.write_all(&input));
        let out = child.wait_with_output().unwrap();
        writer.join().unwrap().unwrap();
        out
      };
      std::fs::create_dir_all(&dir).unwrap();
      assert!(git(&["init", "-q", "--bare"], None).status.success());
      let mut stream = Vec::new();
      for (n, case) in cases.iter().enumerate() {
        stream.extend_from_slice(format!("blob\nmark :{}\ndata {}\n", n + 1, case.len()).as_bytes());
        stream.extend_from_slice(case);
        stream
          .extend_from_slice(format!("\ncommit refs/heads/c\ncommitter a <a@b> 0 +0000\ndata 0\nM 100644 :{} {name}\n", n + 1).as_bytes());
      }
      let imported = git(&["fast-import", "--quiet"], Some(&stream));
      assert!(imported.status.success(), "{}", String::from_utf8_lossy(&imported.stderr));
      let fsck = git(&["fsck", "--no-dangling"], None);
      let said = String::from_utf8_lossy(&fsck.stderr).into_owned() + &String::from_utf8_lossy(&fsck.stdout);
      let _ = std::fs::remove_dir_all(&dir);
      let refused: std::collections::HashSet<String> = said
        .lines()
        .filter(|line| line.starts_with("error in blob ") && line.contains(": git"))
        .map(|line| line["error in blob ".len()..][..40].to_string())
        .collect();
      cases.iter().map(|case| refused.contains(&crate::hex(&crate::git::git_hash("blob", case)))).collect()
    };
    let mut listed = String::new();
    let mut differ = Vec::new();
    for (kind, name, cases) in [(Dotfile::Modules, ".gitmodules", &modules), (Dotfile::Attributes, ".gitattributes", &attributes)] {
      let git = verdicts(name, cases);
      for (case, git) in cases.iter().zip(git) {
        let ours = content_said(name.as_bytes(), kind, case).is_some();
        if ours != git {
          differ.push(format!("{name} {:?}: Git {}, here {}", String::from_utf8_lossy(case), git, ours));
        }
        let hex: String = case.iter().map(|b| format!("{b:02x}")).collect();
        listed.push_str(&format!("{} {hex} {}\n", if kind == Dotfile::Modules { "m" } else { "a" }, u8::from(git)));
      }
    }
    assert!(
      differ.is_empty(),
      "{} of {} differ from Git's fsck:\n{}",
      differ.len(),
      modules.len() + attributes.len(),
      differ[..differ.len().min(30)].join("\n")
    );
    let refused = listed.lines().filter(|line| line.ends_with(" 1")).count();
    assert!(refused > 300 && refused < listed.lines().count() - 300, "the cases are of both kinds: {refused} refused");
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("dotfile-cases.txt");
    if std::env::var_os("NV_WRITE_CASES").is_some() {
      std::fs::write(&file, &listed).unwrap();
    }
    let kept = std::fs::read_to_string(&file).unwrap_or_default();
    assert!(
      kept == listed,
      "the cases of tests/dotfile-cases.txt changed: both sides have to change together (NV_WRITE_CASES=1 writes the list anew)"
    );
  }
}
