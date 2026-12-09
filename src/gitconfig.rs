//! Git's configuration as Git reads it, byte for byte: a file as `git_parse_source` in Git's
//! `config.c` takes it, and the environment as `git_config_from_parameters` does
//! (`GIT_CONFIG_COUNT` and its keys and values, then `GIT_CONFIG_PARAMETERS`).
//!
//! Each entry is handed on as Git hands it to a callback: its key in Git's canonical form (the
//! section and the variable in lower case, a subsection as written), and its value, or none for a
//! key given without `=`. What Git cannot read stops the reading where Git stops, with the line
//! Git names (twenty-ninth round: a bad escape, an unterminated quote, a key with `_` in it, a
//! count that is no number were all read past; and a key on its section's line, the old
//! `[section.sub]` form, a byte order mark, a tab before a subsection were not read).

/// What is handed each entry of a file: its key, its value (none where it has no `=`) and its line.
pub type Each<'a> = dyn FnMut(&str, Option<&[u8]>, usize) -> Result<(), Stop> + 'a;

/// A key and its value as the environment gives them (none where it gives no `=`).
pub type Pair = (Vec<u8>, Option<Vec<u8>>);

/// Why reading stopped.
#[derive(Debug, PartialEq)]
pub enum Stop {
  /// The text is not configuration from this line on; `said` is what Git printed as an error
  /// before it gave up there (an include with no path).
  Bad { line: usize, said: String },
  /// What Git says as it dies, whole (an include too deep).
  Die(String),
}

/// What reading the environment found wrong: the `error:` line Git prints before it dies with
/// "unable to parse command-line config".
pub type EnvError = String;

/// White space to Git (`sane_ctype`): a space, a tab, a line feed or a carriage return; not a
/// vertical tab or a form feed.
pub fn is_space(c: u8) -> bool {
  matches!(c, b' ' | b'\t' | b'\n' | b'\r')
}

/// A character a section's or a variable's name may have.
pub fn is_key_char(c: u8) -> bool {
  c.is_ascii_alphanumeric() || c == b'-'
}

struct Source<'a> {
  bytes: &'a [u8],
  at: usize,
  eof: bool,
  line: usize,
}

impl Source<'_> {
  /// `get_next_char`: a carriage return before a line feed is the line feed, and the end is a
  /// line feed that counts a line each time it is read.
  fn next(&mut self) -> u8 {
    let mut c = self.bytes.get(self.at).copied();
    if c.is_some() {
      self.at += 1;
    }
    if c == Some(b'\r') && self.bytes.get(self.at) == Some(&b'\n') {
      self.at += 1;
      c = Some(b'\n');
    }
    match c {
      Some(b'\n') => {
        self.line += 1;
        b'\n'
      }
      Some(c) => c,
      None => {
        self.eof = true;
        self.line += 1;
        b'\n'
      }
    }
  }
}

/// `parse_value`: blanks around the value dropped and each blank between words made a space,
/// what is between double quotes kept as written, a comment outside quotes cut off, and after a
/// backslash a line feed (the value goes on), `t`, `b`, `n`, `\` or `"`; any other is no value.
fn value(s: &mut Source) -> Option<Vec<u8>> {
  // Blanks inside a value are kept as they are, and those at its end are not (Git 2.45 and
  // later, by its release notes; 2.43 made each run of them
  // one space for every blank, and wrote a tab as a space). `trim` is where the value ends if
  // nothing but blanks follows.
  let (mut quote, mut comment, mut trim) = (false, false, 0);
  let mut out = Vec::new();
  loop {
    let c = s.next();
    if c == b'\n' {
      if quote {
        s.line -= 1;
        return None;
      }
      if trim != 0 {
        out.truncate(trim);
      }
      return Some(out);
    }
    if comment {
      continue;
    }
    if is_space(c) && !quote {
      if trim == 0 {
        trim = out.len();
      }
      if !out.is_empty() {
        out.push(c);
      }
      continue;
    }
    if !quote && (c == b';' || c == b'#') {
      comment = true;
      continue;
    }
    trim = 0;
    if c == b'\\' {
      let escaped = match s.next() {
        b'\n' => continue,
        b't' => b'\t',
        b'b' => 8,
        b'n' => b'\n',
        c @ (b'\\' | b'"') => c,
        _ => return None,
      };
      out.push(escaped);
      continue;
    }
    if c == b'"' {
      quote = !quote;
      continue;
    }
    out.push(c);
  }
}

/// `get_extended_base_var`: the subsection of `[section "subsection"]`, after the blanks that
/// follow the section's name.
fn subsection(s: &mut Source, name: &mut Vec<u8>, mut c: u8) -> Result<(), ()> {
  loop {
    if c == b'\n' {
      s.line -= 1;
      return Err(());
    }
    c = s.next();
    if !is_space(c) {
      break;
    }
  }
  if c != b'"' {
    return Err(());
  }
  name.push(b'.');
  loop {
    let mut c = s.next();
    if c == b'\n' {
      s.line -= 1;
      return Err(());
    }
    if c == b'"' {
      break;
    }
    if c == b'\\' {
      c = s.next();
      if c == b'\n' {
        s.line -= 1;
        return Err(());
      }
    }
    name.push(c);
  }
  if s.next() != b']' { Err(()) } else { Ok(()) }
}

/// `get_base_var`: a section's header, its name in lower case; in the old form `[section.sub]`
/// the whole of it.
fn section(s: &mut Source, name: &mut Vec<u8>) -> Result<(), ()> {
  loop {
    let c = s.next();
    if s.eof {
      return Err(());
    }
    if c == b']' {
      return Ok(());
    }
    if is_space(c) {
      return subsection(s, name, c);
    }
    if !is_key_char(c) && c != b'.' {
      return Err(());
    }
    name.push(c.to_ascii_lowercase());
  }
}

/// The entries of a configuration file's bytes, each handed to `each` in order with its key, its
/// value and its line. Where `each` fails, reading stops as it does in Git: an error of the entry
/// is a bad line there.
pub fn parse(bytes: &[u8], each: &mut Each<'_>) -> Result<(), Stop> {
  // A byte order mark is passed over; part of one is no configuration.
  let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
  let mut s = Source { bytes, at: 0, eof: false, line: 1 };
  let mut comment = false;
  let mut var: Vec<u8> = Vec::new();
  let mut base = 0;
  loop {
    let c = s.next();
    if c == b'\n' {
      if s.eof {
        return Ok(());
      }
      comment = false;
      continue;
    }
    if comment || is_space(c) {
      continue;
    }
    if c == b'#' || c == b';' {
      comment = true;
      continue;
    }
    if c == b'[' {
      var.clear();
      if section(&mut s, &mut var).is_err() || var.is_empty() {
        break;
      }
      var.push(b'.');
      base = var.len();
      continue;
    }
    if !c.is_ascii_alphabetic() {
      break;
    }
    var.truncate(base);
    var.push(c.to_ascii_lowercase());
    // `get_value`: the rest of the name, blanks, and `=` and a value or the end of the line.
    let mut c;
    loop {
      c = s.next();
      if s.eof || !is_key_char(c) {
        break;
      }
      var.push(c.to_ascii_lowercase());
    }
    while c == b' ' || c == b'\t' {
      c = s.next();
    }
    let mut found = None;
    if c != b'\n' {
      if c != b'=' {
        break;
      }
      match value(&mut s) {
        Some(value) => found = Some(value),
        None => break,
      }
    }
    // The line feed is read: the entry is on the line before.
    let line = s.line - 1;
    match each(&String::from_utf8_lossy(&var), found.as_deref(), line) {
      Ok(()) => {}
      Err(Stop::Bad { said, .. }) => return Err(Stop::Bad { line, said }),
      Err(die) => return Err(die),
    }
  }
  Err(Stop::Bad { line: s.line, said: String::new() })
}

/// `git_config_parse_key`: a key as the environment or the command line gives it, in Git's form
/// (section and variable in lower case), or the error Git gives.
pub fn canonical_key(key: &[u8]) -> Result<String, EnvError> {
  let shown = String::from_utf8_lossy(key);
  if key.is_empty() {
    return Err("empty config key".into());
  }
  let last = match key.iter().rposition(|&b| b == b'.') {
    Some(0) | None => return Err(format!("key does not contain a section: {shown}")),
    Some(last) => last,
  };
  if last + 1 == key.len() {
    return Err(format!("key does not contain variable name: {shown}"));
  }
  let mut out = Vec::with_capacity(key.len());
  let mut dot = false;
  for (i, &c) in key.iter().enumerate() {
    if c == b'.' {
      dot = true;
    }
    if !dot || i > last {
      if !is_key_char(c) || (i == last + 1 && !c.is_ascii_alphabetic()) {
        return Err(format!("invalid key: {shown}"));
      }
      out.push(c.to_ascii_lowercase());
    } else if c == b'\n' {
      return Err(format!("invalid key (newline): {shown}"));
    } else {
      out.push(c);
    }
  }
  Ok(String::from_utf8_lossy(&out).into_owned())
}

/// `sq_dequote_step`: a word between single quotes, with `'\''` and `'\!'` for a quote and a
/// bang, and what follows it (`None` at the end of the text).
fn dequoted(text: &[u8]) -> Option<(Vec<u8>, Option<&[u8]>)> {
  let mut rest = text.strip_prefix(b"'")?;
  let mut out = Vec::new();
  loop {
    let end = rest.iter().position(|&b| b == b'\'')?;
    out.extend_from_slice(&rest[..end]);
    rest = &rest[end + 1..];
    match rest {
      [] => return Some((out, None)),
      [b'\\', escaped @ (b'\'' | b'!'), b'\'', ..] => {
        out.push(*escaped);
        rest = &rest[3..];
      }
      _ => return Some((out, Some(rest))),
    }
  }
}

/// The pairs `GIT_CONFIG_PARAMETERS` holds, as Git's `parse_config_env_list` reads them: each
/// quoted as the shell quotes, `'<key>'='<value>'` (`'<key>'=` for a key with no value), or the
/// older `'<key>=<value>'` (`'<key>'` alone for no value). The keys are as given.
pub fn parameters(text: &[u8]) -> Result<Vec<Pair>, EnvError> {
  const BOGUS: &str = "bogus format in GIT_CONFIG_PARAMETERS";
  let mut out = Vec::new();
  let mut cur = Some(text);
  while let Some(text) = cur.filter(|text| !text.is_empty()) {
    let (key, after) = dequoted(text).ok_or(BOGUS)?;
    cur = after;
    match after {
      None => out.push(old_style(&key)?),
      Some(after) if is_space(after[0]) => out.push(old_style(&key)?),
      Some(after) if after[0] == b'=' => {
        let after = &after[1..];
        let value = if after.first() == Some(&b'\'') {
          let (value, next) = dequoted(after).ok_or(BOGUS)?;
          if next.is_some_and(|next| !is_space(next[0])) {
            return Err(BOGUS.into());
          }
          cur = next;
          Some(value)
        } else if after.first().is_none_or(|&c| is_space(c)) {
          cur = Some(after);
          None
        } else {
          return Err(BOGUS.into());
        };
        out.push((key, value));
      }
      Some(_) => return Err(BOGUS.into()),
    }
    cur = cur.map(|rest| {
      let blanks = rest.iter().take_while(|&&c| is_space(c)).count();
      &rest[blanks..]
    });
  }
  Ok(out)
}

/// `git_config_parse_parameter`: `<key>=<value>` in one word, the key's blanks trimmed; no `=`
/// is no value.
fn old_style(word: &[u8]) -> Result<(Vec<u8>, Option<Vec<u8>>), EnvError> {
  let (key, value) = match word.iter().position(|&b| b == b'=') {
    Some(at) => (&word[..at], Some(word[at + 1..].to_vec())),
    None => (word, None),
  };
  // The key is taken as it stands, blanks and all, as Git 2.55 takes it (read from its source;
  // 2.52 rewrote this splitting, by its release notes), and 2.56 by what it printed (2.43 took the
  // blanks off its ends).
  if key.is_empty() {
    return Err(format!("bogus config parameter: {}", String::from_utf8_lossy(word)));
  }
  Ok((key.to_vec(), value))
}

/// `GIT_CONFIG_COUNT` as `strtoul` reads it and Git holds it: leading blanks and a sign, digits,
/// and nothing after them.
pub fn count(text: &str) -> Result<usize, EnvError> {
  let bogus = || "bogus count in GIT_CONFIG_COUNT".to_string();
  let trimmed = text.trim_start_matches([' ', '\t', '\n', '\r', '\x0b', '\x0c']);
  let (negative, digits) = match trimmed.as_bytes().first() {
    Some(b'-') => (true, &trimmed[1..]),
    Some(b'+') => (false, &trimmed[1..]),
    _ => (false, trimmed),
  };
  let len = digits.bytes().take_while(u8::is_ascii_digit).count();
  if len == 0 {
    // No digits: the end is where the text began.
    return if text.is_empty() { Ok(0) } else { Err(bogus()) };
  }
  if len != digits.len() {
    return Err(bogus());
  }
  let n: u128 = digits.parse().unwrap_or(u128::MAX);
  if negative && n != 0 || n > i32::MAX as u128 {
    return Err("too many entries in GIT_CONFIG_COUNT".into());
  }
  Ok(n as usize)
}

/// Why Git could not read a number (`die_bad_number`): its words for it.
#[derive(Debug, PartialEq, Clone, Copy)]
pub enum BadNumber {
  InvalidUnit,
  OutOfRange,
}

impl BadNumber {
  pub fn said(self) -> &'static str {
    match self {
      BadNumber::InvalidUnit => "invalid unit",
      BadNumber::OutOfRange => "out of range",
    }
  }
}

/// `strtoimax(text, &end, 0)` as C reads it: leading white space, a sign, `0x` for hexadecimal
/// and a leading `0` for octal; the number (none where there are no digits, `Err` where it does
/// not fit) and what follows it.
type Strtoimax<'a> = (Option<Result<i128, ()>>, &'a [u8]);
fn strtoimax(text: &[u8]) -> Strtoimax<'_> {
  let mut at = text.iter().take_while(|c| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)).count();
  let negative = match text.get(at) {
    Some(b'-') => {
      at += 1;
      true
    }
    Some(b'+') => {
      at += 1;
      false
    }
    _ => false,
  };
  let (radix, start) = match (text.get(at), text.get(at + 1), text.get(at + 2)) {
    (Some(b'0'), Some(b'x' | b'X'), Some(c)) if c.is_ascii_hexdigit() => (16, at + 2),
    (Some(b'0'), ..) => (8, at),
    _ => (10, at),
  };
  let len = text[start..].iter().take_while(|c| (**c as char).is_digit(radix)).count();
  if len == 0 {
    return (None, text);
  }
  let mut n: i128 = 0;
  let mut over = false;
  for &c in &text[start..start + len] {
    n = n * radix as i128 + (c as char).to_digit(radix).unwrap_or(0) as i128;
    if n > i64::MAX as i128 + 1 {
      over = true;
      n = i64::MAX as i128 + 1;
    }
  }
  let n = if negative { -n } else { n };
  let fits = !over && n >= i64::MIN as i128 && n <= i64::MAX as i128;
  (Some(if fits { Ok(n) } else { Err(()) }), &text[start + len..])
}

/// `get_unit_factor`: nothing, or `k`, `m` or `g` in either case.
fn unit_factor(end: &[u8]) -> Option<i128> {
  match end.to_ascii_lowercase().as_slice() {
    b"" => Some(1),
    b"k" => Some(1 << 10),
    b"m" => Some(1 << 20),
    b"g" => Some(1 << 30),
    _ => None,
  }
}

/// A number as Git's `git_parse_signed` reads one, within `max` either way (`git_config_int` is
/// within an `int`): a unit after it multiplies it, and anything else after it is no number.
pub fn parse_signed(value: &[u8], max: i64) -> Result<i64, BadNumber> {
  if value.is_empty() {
    return Err(BadNumber::InvalidUnit);
  }
  let (n, end) = strtoimax(value);
  let n = match n {
    None => return Err(BadNumber::InvalidUnit),
    Some(Err(())) => return Err(BadNumber::OutOfRange),
    Some(Ok(n)) => n,
  };
  let factor = unit_factor(end).ok_or(BadNumber::InvalidUnit)?;
  let n = n * factor;
  if n > max as i128 || n < -(max as i128) - 1 {
    return Err(BadNumber::OutOfRange);
  }
  Ok(n as i64)
}

/// A number as Git's `git_parse_unsigned` reads one, at most `max`: no minus sign anywhere.
pub fn parse_unsigned(value: &[u8], max: u64) -> Result<u64, BadNumber> {
  if value.is_empty() || value.contains(&b'-') {
    return Err(BadNumber::InvalidUnit);
  }
  let (n, end) = strtoimax(value);
  let n = match n {
    None => return Err(BadNumber::InvalidUnit),
    Some(Err(())) => return Err(BadNumber::OutOfRange),
    Some(Ok(n)) => n,
  };
  let factor = unit_factor(end).ok_or(BadNumber::InvalidUnit)?;
  if n * factor > max as i128 {
    return Err(BadNumber::OutOfRange);
  }
  Ok((n * factor) as u64)
}

/// `git_parse_maybe_bool_text`: no value is true, an empty one false, and `true`, `yes`, `on`,
/// `false`, `no` and `off` in any case; anything else is none of these.
pub fn bool_text(value: Option<&[u8]>) -> Option<bool> {
  let Some(value) = value else { return Some(true) };
  if value.is_empty() {
    return Some(false);
  }
  let is = |words: &[&str]| words.iter().any(|word| value.eq_ignore_ascii_case(word.as_bytes()));
  if is(&["true", "yes", "on"]) {
    Some(true)
  } else if is(&["false", "no", "off"]) {
    Some(false)
  } else {
    None
  }
}

/// `git_parse_maybe_bool`: as `bool_text`, or a number as `git_config_int` reads it, true where
/// it is not nought (`0k` is false, `1k` true).
pub fn maybe_bool(value: Option<&[u8]>) -> Option<bool> {
  bool_text(value).or_else(|| value.and_then(|value| parse_signed(value, i32::MAX as i64).ok()).map(|n| n != 0))
}

/// Git's `find_invalid_utf8`: where the first byte is that does not begin a character UTF-8 may
/// have, as Git holds it (no surrogates, nothing past U+10FFFF, no non-characters).
fn invalid_utf8(bytes: &[u8]) -> Option<usize> {
  const MAX: [u32; 4] = [0x7f, 0x7ff, 0xffff, 0x10ffff];
  let mut at = 0;
  while at < bytes.len() {
    let mut c = bytes[at];
    let bad = at;
    at += 1;
    if c < 0x80 {
      continue;
    }
    let mut more = 0usize;
    while c & 0x40 != 0 {
      c <<= 1;
      more += 1;
    }
    if !(1..=3).contains(&more) {
      return Some(bad);
    }
    let mut point = ((c & 0x7f) >> more) as u32;
    let (min, max) = (MAX[more - 1] + 1, MAX[more]);
    if bytes.len() < at + more {
      return Some(bad);
    }
    for _ in 0..more {
      let b = bytes[at];
      at += 1;
      point = (point << 6) | (b & 0x3f) as u32;
      if b & 0xc0 != 0x80 {
        return Some(bad);
      }
    }
    if point < min || point > max || point & 0x1ff800 == 0xd800 || point & 0xfffe == 0xfffe || (0xfdd0..=0xfdef).contains(&point) {
      return Some(bad);
    }
  }
  None
}

/// Text as Git's `verify_utf8` leaves it in a commit: each byte that does not begin a character
/// taken as Latin-1 and written in UTF-8; and whether there was any (Git then warns that the
/// commit did not conform to UTF-8).
pub fn latin1_fixed(bytes: &[u8]) -> (String, bool) {
  let mut out = Vec::with_capacity(bytes.len());
  let mut rest = bytes;
  let mut fixed = false;
  while let Some(bad) = invalid_utf8(rest) {
    fixed = true;
    out.extend_from_slice(&rest[..bad]);
    let c = rest[bad];
    out.extend_from_slice(&[0xc0 + (c >> 6), 0x80 + (c & 0x3f)]);
    rest = &rest[bad + 1..];
  }
  out.extend_from_slice(rest);
  // What Git takes for UTF-8 Rust does too, and the bytes put in place are characters.
  (String::from_utf8(out).unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()), fixed)
}

#[cfg(test)]
mod tests {
  use super::*;

  fn entries(text: &[u8]) -> Result<Vec<(String, Option<String>, usize)>, Stop> {
    let mut out = Vec::new();
    parse(text, &mut |key, value, line| {
      out.push((key.to_string(), value.map(|v| String::from_utf8_lossy(v).into_owned()), line));
      Ok(())
    })?;
    Ok(out)
  }

  fn one(key: &str, value: Option<&str>, line: usize) -> (String, Option<String>, usize) {
    (key.to_string(), value.map(str::to_string), line)
  }

  #[test]
  fn files_are_read_as_git_reads_them() {
    assert_eq!(
      entries(b"[user] name = Inline\n\temail = p@x\n").unwrap(),
      [one("user.name", Some("Inline"), 1), one("user.email", Some("p@x"), 2)]
    );
    assert_eq!(entries(b"[merge \"mf\"]driver=true").unwrap(), [one("merge.mf.driver", Some("true"), 1)]);
    assert_eq!(entries(b"[merge.MF]\n\tdriver = true\n").unwrap(), [one("merge.mf.driver", Some("true"), 2)]);
    assert_eq!(entries(b"[merge\t\"m\\f\"]\n\tdriver\n").unwrap(), [one("merge.mf.driver", None, 2)]);
    assert_eq!(entries(b"\xef\xbb\xbf[User]\n\tName = a\tb  c \n").unwrap(), [one("user.name", Some("a\tb  c"), 2)]);
    assert_eq!(entries(b"[a]\n\tx = \"q;r\" # c\n\ty = 1\\\n 2\r\n").unwrap(), [one("a.x", Some("q;r"), 2), one("a.y", Some("1 2"), 4)]);
    assert_eq!(entries(b"[a]\n\tx = \"\" y\n").unwrap(), [one("a.x", Some("y"), 2)]);
    assert_eq!(entries(b"x = 1\n").unwrap(), [one("x", Some("1"), 1)]);
  }

  #[test]
  fn what_git_cannot_read_stops_where_git_stops() {
    let bad = |text: &[u8]| match entries(text) {
      Err(Stop::Bad { line, .. }) => line,
      other => panic!("{other:?}"),
    };
    assert_eq!(bad(b"[user]\n\tname = bad\\qescape\n"), 2);
    assert_eq!(bad(b"[user]\n\tname = \"unterminated\n[core]\n"), 2);
    assert_eq!(bad(b"[user]\n\tna_me = x\n"), 2);
    assert_eq!(bad(b"[ merge \"mf\" ]\n\tdriver = true\n"), 1);
    assert_eq!(bad(b"[merge \"mf\" ]\n"), 1);
    assert_eq!(bad(b"[]\n"), 1);
    assert_eq!(bad(b"\xef\xbb[a]\n"), 1);
    assert_eq!(bad(b"[a]\n\t1x = 1\n"), 2);
    assert_eq!(bad(b"[user]\n\tname # c\n"), 2);
    assert_eq!(bad(b"[a\n"), 1);
  }

  #[test]
  fn the_environment_is_read_as_git_reads_it() {
    let pairs = |text: &str| {
      parameters(text.as_bytes()).map(|pairs| {
        pairs.into_iter().map(|(k, v)| (String::from_utf8(k).unwrap(), v.map(|v| String::from_utf8(v).unwrap()))).collect::<Vec<_>>()
      })
    };
    let p = |k: &str, v: Option<&str>| (k.to_string(), v.map(str::to_string));
    assert_eq!(pairs("'a.b'= 'c.d'='e'  ").unwrap(), [p("a.b", None), p("c.d", Some("e"))]);
    assert_eq!(pairs("' a.b = x' 'user.name'").unwrap(), [p(" a.b ", Some(" x")), p("user.name", None)]);
    assert_eq!(pairs("'q'='o'\\''b'").unwrap(), [p("q", Some("o'b"))]);
    for bogus in ["user.name=bare", "'user.name'='x'junk", " 'merge.ff'='false'", "'a'=x"] {
      assert_eq!(pairs(bogus), Err("bogus format in GIT_CONFIG_PARAMETERS".to_string()), "{bogus}");
    }
    assert_eq!(count(""), Ok(0));
    assert_eq!(count(" 1"), Ok(1));
    assert!(count("1 ").is_err() && count("x").is_err() && count(" ").is_err());
    assert_eq!(count("-1"), Err("too many entries in GIT_CONFIG_COUNT".to_string()));
    assert_eq!(canonical_key(b"Merge.MF.Driver").unwrap(), "merge.MF.driver");
    assert_eq!(canonical_key(b"username"), Err("key does not contain a section: username".to_string()));
    assert_eq!(canonical_key(b"a.1b"), Err("invalid key: a.1b".to_string()));
  }

  #[test]
  fn numbers_and_booleans_are_read_as_git_reads_them() {
    let int = |text: &str| parse_signed(text.as_bytes(), i32::MAX as i64);
    assert_eq!(int("0k"), Ok(0));
    assert_eq!(int("1k"), Ok(1024));
    assert_eq!(int("1G"), Ok(1 << 30));
    assert_eq!(int("0x10"), Ok(16));
    assert_eq!(int("010"), Ok(8));
    assert_eq!(int(" +1"), Ok(1));
    assert_eq!(int("-1"), Ok(-1));
    assert_eq!(int("2147483647"), Ok(i32::MAX as i64));
    for bad in ["", "08", "1 ", "0kb", " true", "0x", "k"] {
      assert_eq!(int(bad), Err(BadNumber::InvalidUnit), "{bad:?}");
    }
    for big in ["2147483648", "3000000000", "2g", "99999999999999999999999"] {
      assert_eq!(int(big), Err(BadNumber::OutOfRange), "{big:?}");
    }
    assert_eq!(parse_unsigned(b"1k", u64::MAX), Ok(1024));
    assert_eq!(parse_unsigned(b"-0", u64::MAX), Err(BadNumber::InvalidUnit));
    let b = |text: &str| maybe_bool(Some(text.as_bytes()));
    assert_eq!(
      (b("0k"), b("1k"), b("Yes"), b(""), b("00"), b("0x0")),
      (Some(false), Some(true), Some(true), Some(false), Some(false), Some(false))
    );
    assert_eq!((b("true "), b(" true"), b("08"), b("bogus"), b("3000000000")), (None, None, None, None, None));
    assert_eq!(maybe_bool(None), Some(true));
  }

  #[test]
  fn bytes_that_are_not_utf8_are_latin1_as_a_commit_has_them() {
    assert_eq!(latin1_fixed(b"caf\xe9"), ("caf\u{e9}".to_string(), true));
    assert_eq!(latin1_fixed(b"\xff\xfe"), ("\u{ff}\u{fe}".to_string(), true));
    assert_eq!(latin1_fixed("é".as_bytes()), ("é".to_string(), false));
    assert!(latin1_fixed("\u{fffe}".as_bytes()).1);
  }
}
