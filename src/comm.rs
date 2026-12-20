//! Issues and pull requests (`docs/comm.md`): files on a ref of the repository under the rule
//! `comm`, each new, named by its writer so that no two writers ever name the same one. Writing
//! one is a push of one commit of one file on the ref's tip as last seen: the server lands it on
//! whatever the ref has taken since, as it lands any push of paths nobody else changed, and
//! numbers what opens an issue or a pull request as it lands. Reading is what the server folded
//! from what landed, and the files themselves, each with the label of the key that landed it.

use crate::remote::{self, repository};
use crate::store::{Kind, object_id};
use crate::{Id, Result};

/// The ref issues and pull requests are on.
pub const REF: &str = "comm";

/// An issue or a pull request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Area {
  Issue,
  Pull,
}

impl Area {
  fn dir(self) -> &'static str {
    match self {
      Area::Issue => "issues",
      Area::Pull => "pulls",
    }
  }
  fn kind(self) -> &'static str {
    match self {
      Area::Issue => "issue",
      Area::Pull => "pull",
    }
  }
  fn called(self) -> &'static str {
    match self {
      Area::Issue => "an issue",
      Area::Pull => "a pull request",
    }
  }
  /// The command of its kind.
  pub fn command(self) -> &'static str {
    match self {
      Area::Issue => "issue",
      Area::Pull => "pr",
    }
  }
}

/// A name no other writer makes: the time in milliseconds, then 80 random bits, in 26 characters
/// of Crockford base 32 (a ULID). The time is the writer's claim and orders nothing.
pub fn ulid() -> String {
  use std::io::Read;
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
  let mut random = [0u8; 10];
  if std::fs::File::open("/dev/urandom").and_then(|mut r| r.read_exact(&mut random)).is_err() {
    // Where there is no such device: the moment, the process and where its stack is, hashed.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mixed = blake3::hash(format!("{nanos} {} {}", std::process::id(), &random as *const _ as usize).as_bytes());
    random.copy_from_slice(&mixed.as_bytes()[..10]);
  }
  let mut n: u128 = (now & ((1 << 48) - 1)) << 80;
  for (i, b) in random.iter().enumerate() {
    n |= (*b as u128) << (8 * (9 - i));
  }
  const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  (0..26).rev().map(|i| ALPHABET[((n >> (5 * i)) & 31) as usize] as char).collect()
}

fn answered(what: &str, status: u16, answer: &[u8]) -> Result<serde_json::Value> {
  let said: serde_json::Value = serde_json::from_slice(answer).unwrap_or(serde_json::Value::Null);
  if status == 200 {
    return Ok(said);
  }
  let why =
    said["error"].as_str().map(str::to_string).unwrap_or_else(|| String::from_utf8_lossy(&answer[..answer.len().min(200)]).into_owned());
  Err(format!("{what} ({status}): {}", one_line(&why)))
}

fn id_of(text: &str) -> Option<Id> {
  crate::unhex(text).and_then(|bytes| bytes.try_into().ok())
}

fn frame(out: &mut Vec<u8>, bytes: &[u8]) {
  out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
  out.extend_from_slice(bytes);
}

/// A file of one: header lines, an empty line, its text.
fn file(headers: &[(&str, &str)], text: &str) -> Result<Vec<u8>> {
  let mut out = String::new();
  for (key, value) in headers {
    if value.is_empty() || value.contains(['\n', '\r', '\0']) {
      return Err(format!("`{key}` is one line, not empty"));
    }
    out.push_str(&format!("{key}: {value}\n"));
  }
  out.push('\n');
  out.push_str(text);
  if !text.is_empty() && !text.ends_with('\n') {
    out.push('\n');
  }
  Ok(out.into_bytes())
}

/// Land one file on the ref: one commit of it on the tip as the server says it is now. Where the
/// ref took more since, the server lands it on that too: nobody else names this path. A push the
/// server could not place (the ref was put back while it was on its way) is made again on where
/// the ref is then, a few times.
fn land(at: &str, path: &str, bytes: &[u8], message: &str) -> Result<serde_json::Value> {
  let mut tries = 0;
  loop {
    match land_once(at, path, bytes, message)? {
      Ok(landed) => return Ok(landed),
      Err(why) if tries == 4 => return Err(why),
      Err(_) => tries += 1,
    }
  }
}

fn land_once(at: &str, path: &str, bytes: &[u8], message: &str) -> Result<Result<serde_json::Value>> {
  let (status, answer) = remote::send(("GET", &format!("{at}/refs/{REF}")), None)?;
  let (parent, seq) = match status {
    404 => (None, 0),
    _ => {
      let head = answered(&format!("the server did not say where `{REF}` is"), status, &answer)?;
      let tip = head["tip"].as_str().and_then(id_of).ok_or("the server's answer names no tip")?;
      (Some(tip), head["seq"].as_u64().ok_or("the server's answer names no position")?)
    }
  };
  let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
  // Who wrote it is the label of the key that lands it, which the server keeps: this is a claim.
  let rest = format!("author nv <nv@comm.invalid> {now} +0000\ncommitter nv <nv@comm.invalid> {now} +0000\n\n{message}\n");
  let commit = crate::commit::Commit {
    parents: parent.into_iter().collect::<Vec<Id>>(),
    rest: rest.into_bytes(),
    changes: vec![(path.as_bytes().to_vec(), Some(crate::manifest::Entry { mode: 0o100644, id: object_id(Kind::Blob, bytes) }))],
  };
  let mut body = Vec::new();
  frame(&mut body, &commit.encode());
  frame(&mut body, bytes);
  let (status, answer) = remote::send(("POST", &format!("{at}/push/{REF}?after={seq}")), Some(&body))?;
  let said = answered("the server did not take it", status, &answer);
  if status == 409 {
    return Ok(said);
  }
  said.map(Ok)
}

/// Open an issue or a pull request: its number, as the server gave it.
pub fn open(url: &str, area: Area, title: &str, text: &str, refs: Option<(&str, &str)>) -> Result<u64> {
  let at = repository(url)?;
  let mut headers = vec![("kind", "open"), ("title", title)];
  if let Some((head, base)) = refs {
    headers.push(("head", head));
    headers.push(("base", base));
  }
  let path = format!("{}/{}/open.md", area.dir(), ulid());
  let landed = land(&at, &path, &file(&headers, text)?, &format!("open {}: {title}", area.kind()))?;
  landed["numbers"][&path].as_u64().ok_or_else(|| "the server landed it and said no number".to_string())
}

/// One of them by its number, as the server folded it: held to be of this kind.
fn item(at: &str, area: Area, number: u64) -> Result<serde_json::Value> {
  let (status, answer) = remote::send(("GET", &format!("{at}/comm/{REF}?number={number}")), None)?;
  let item = answered(&format!("#{number}"), status, &answer)?;
  if item["kind"].as_str() != Some(area.kind()) {
    let other = if area == Area::Issue { Area::Pull } else { Area::Issue };
    return Err(format!("#{number} is {}, not {}: `nv {} ...`", other.called(), area.called(), other.command()));
  }
  Ok(item)
}

/// Add a file of this kind to the one numbered so.
pub fn write(url: &str, area: Area, number: u64, kind: &str, headers: &[(&str, &str)], text: &str) -> Result<()> {
  let at = repository(url)?;
  let item = item(&at, area, number)?;
  let dir = item["dir"].as_str().ok_or("the server's answer names no directory")?;
  let mut all = vec![("kind", kind)];
  all.extend_from_slice(headers);
  land(&at, &format!("{dir}/{}.md", ulid()), &file(&all, text)?, &format!("{kind} #{number}")).map(|_| ())
}

/// A review of a pull request, on the commit its head is at now.
pub fn review(url: &str, number: u64, verdict: &str, text: &str) -> Result<String> {
  let at = repository(url)?;
  let item = item(&at, Area::Pull, number)?;
  let head = item["head"].as_str().ok_or("the pull request names no head")?;
  let (status, answer) = remote::send(("GET", &format!("{at}/refs/{head}")), None)?;
  let tip =
    answered(&format!("`{}`", one_line(head)), status, &answer)?["tip"].as_str().ok_or("the server's answer names no tip")?.to_string();
  // What is reviewed is a commit: a tip that is no id is refused before a review of it is written.
  if id_of(&tip).is_none() {
    return Err(format!("the server said `{}` is at `{}`, which is not a commit", one_line(head), one_line(&tip)));
  }
  write(url, Area::Pull, number, "review", &[("verdict", verdict), ("commit", &tip)], text)?;
  Ok(tip)
}

/// A pull request's head and base, as it was opened: what a candidate that merges it is pinned
/// from and for.
pub fn refs(url: &str, number: u64) -> Result<(String, String)> {
  let at = repository(url)?;
  let item = item(&at, Area::Pull, number)?;
  let side = |which: &str| item[which].as_str().map(str::to_string).ok_or_else(|| format!("the pull request names no {which}"));
  Ok((side("head")?, side("base")?))
}

/// Every one of this kind, in a state or in any, a page at a time.
pub fn list(url: &str, area: Area, state: Option<&str>) -> Result<Vec<serde_json::Value>> {
  let at = repository(url)?;
  let mut all = Vec::new();
  let mut after = 0;
  loop {
    let state = state.map(|s| format!("&state={s}")).unwrap_or_default();
    let (status, answer) = remote::send(("GET", &format!("{at}/comm/{REF}?kind={}&after={after}{state}", area.kind())), None)?;
    let page = answered("the server listed nothing", status, &answer)?;
    let items = page["items"].as_array().cloned().unwrap_or_default();
    match items.last().and_then(|i| i["number"].as_u64()) {
      // A page that says there is more goes past where it began, or the listing would not end.
      Some(last) if page["more"].as_bool() == Some(true) && last > after => after = last,
      _ if page["more"].as_bool() == Some(true) => {
        return Err(format!("the server said there are more after #{after} and its page did not move past it"));
      }
      _ => {
        all.extend(items);
        return Ok(all);
      }
    }
    all.extend(items);
  }
}

/// Text someone else wrote, as it is shown: without what a terminal takes for a command (an
/// escape, a carriage return, a backspace), which could rewrite or hide what was shown above it.
/// Line ends and tabs stay where a body may have them.
pub fn printable(text: &str) -> String {
  text.chars().filter(|c| matches!(c, '\n' | '\t') || !c.is_control()).collect()
}

/// One line of someone else's text: a line end or a tab in it is a space.
pub fn one_line(text: &str) -> String {
  printable(text).replace(['\n', '\t'], " ")
}

/// A line of the listing.
pub fn line(item: &serde_json::Value) -> String {
  let s = |k: &str| one_line(item[k].as_str().unwrap_or_default());
  let labels: Vec<String> = item["labels"].as_array().into_iter().flatten().filter_map(|l| l.as_str()).map(one_line).collect();
  let refs = if s("kind") == "pull" { format!(" ({} -> {})", s("head"), s("base")) } else { String::new() };
  let comments = item["comments"].as_u64().unwrap_or_default();
  format!(
    "#{} {:6} {}{refs}, by {}, {comments} comment{}{}",
    item["number"].as_u64().unwrap_or_default(),
    s("state"),
    s("title"),
    s("by"),
    if comments == 1 { "" } else { "s" },
    if labels.is_empty() { String::new() } else { format!(" [{}]", labels.join(", ")) }
  )
}

/// One file of an issue or a pull request as it landed: its name (`open`, or an event's id), the
/// label of the key that landed it, and what it says.
pub struct Landed {
  pub name: String,
  pub by: String,
  pub bytes: Vec<u8>,
}

/// A file's kind, its other header lines in order, and its body.
fn parse(bytes: &[u8]) -> (String, Vec<(String, String)>, String) {
  let text = String::from_utf8_lossy(bytes);
  let (header, body) = text.split_once("\n\n").unwrap_or((&text, ""));
  let mut kind = String::new();
  let mut said = Vec::new();
  for line in header.lines() {
    let (key, value) = line.split_once(": ").unwrap_or((line, ""));
    if key == "kind" {
      kind = value.to_string();
    } else {
      said.push((key.to_string(), value.to_string()));
    }
  }
  (kind, said, body.to_string())
}

/// The name of the file a header `of` names: `open.md` or `<event>.md`, without `.md`.
fn named(of: &str) -> &str {
  of.strip_suffix(".md").unwrap_or(of)
}

/// The one numbered so, whole, from its files in the order they landed: what opened it and each
/// comment with the last edit of its text to land, a hidden comment without its text, and every
/// other file with what it says. An edit is of what opened it or of a comment, a hide of a
/// comment; one of anything else is kept, and shown as changing nothing (`docs/comm.md`).
pub fn render(number: u64, item: &serde_json::Value, files: &[Landed]) -> String {
  let parsed: Vec<_> = files.iter().map(|f| parse(&f.bytes)).collect();
  let kinds: std::collections::HashMap<&str, &str> =
    files.iter().zip(&parsed).map(|(f, (kind, ..))| (f.name.as_str(), kind.as_str())).collect();
  let header = |said: &[(String, String)], key: &str| said.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
  // What an edit or a hide may be of, and what each one changes: the last to land wins.
  let editable = |name: &str| name == "open" || kinds.get(name) == Some(&"comment");
  let mut edits: std::collections::HashMap<&str, (&str, &str)> = std::collections::HashMap::new();
  let mut hides: std::collections::HashMap<&str, (&str, Option<String>)> = std::collections::HashMap::new();
  for (f, (kind, said, body)) in files.iter().zip(&parsed) {
    let Some(of) = said.iter().find(|(k, _)| k == "of").map(|(_, v)| named(v)) else { continue };
    match kind.as_str() {
      "edit" if editable(of) && header(said, "body").as_deref() != Some("kept") => {
        edits.insert(of, (f.by.as_str(), body.as_str()));
      }
      "hide" if of != "open" && kinds.get(of) == Some(&"comment") => {
        hides.insert(of, (f.by.as_str(), header(said, "reason")));
      }
      _ => {}
    }
  }
  let mut out = format!("#{number} {}\n{}\n", one_line(item["title"].as_str().unwrap_or_default()), line(item));
  for (f, (kind, said, body)) in files.iter().zip(&parsed) {
    let shown: Vec<String> = said.iter().map(|(k, v)| one_line(&format!("{k}: {v}"))).collect();
    out.push_str(&format!("\n--- {}, {}, {}", one_line(&f.name), one_line(&f.by), one_line(kind)));
    if !shown.is_empty() {
      out.push_str(&format!(" ({})", shown.join("; ")));
    }
    let mut text = Some(body.as_str());
    if let Some((by, reason)) = hides.get(f.name.as_str()) {
      out.push_str(&format!(", hidden by {}", one_line(by)));
      if let Some(reason) = reason {
        out.push_str(&format!(" ({})", one_line(reason)));
      }
      text = None;
    } else if let Some((by, edited)) = edits.get(f.name.as_str()) {
      out.push_str(&format!(", edited by {}", one_line(by)));
      text = Some(edited);
    }
    if matches!(kind.as_str(), "edit" | "hide") {
      // Its body, where it has one, is shown in the place of what it edits.
      text = None;
      let of = header(said, "of").map(|v| named(&v).to_string()).unwrap_or_default();
      let applies = if kind == "edit" { editable(&of) } else { of != "open" && kinds.get(of.as_str()) == Some(&"comment") };
      if !applies {
        out.push_str(&format!(
          ", changes nothing: {}",
          if kind == "edit" { "an edit is of what opened it or of a comment" } else { "a hide is of a comment" }
        ));
      }
    }
    out.push('\n');
    if let Some(text) = text.filter(|t| !t.is_empty()) {
      let text = printable(text);
      out.push_str(&text);
      if !text.ends_with('\n') {
        out.push('\n');
      }
    }
  }
  out
}

/// The files of one, each read from the server and held to its id before it is used: the server
/// is not trusted to.
fn files(at: &str, item: &serde_json::Value) -> Result<Vec<Landed>> {
  let mut out = Vec::new();
  for f in item["files"].as_array().into_iter().flatten() {
    let id = f["id"].as_str().unwrap_or_default();
    let path = f["path"].as_str().unwrap_or_default();
    let (status, answer) = remote::send(("GET", &format!("{at}/objects/{id}")), None)?;
    if status != 200 {
      return Err(format!("the server did not hand over {} ({status})", one_line(path)));
    }
    if id_of(id).is_none_or(|id| object_id(Kind::Blob, &answer) != id) {
      return Err(format!("what the server handed over as {} is not that content", one_line(id)));
    }
    let name = path.rsplit('/').next().and_then(|n| n.strip_suffix(".md")).unwrap_or(path).to_string();
    out.push(Landed { name, by: f["by"].as_str().unwrap_or_default().to_string(), bytes: answer });
  }
  Ok(out)
}

/// The one numbered so, whole: where it stands, and each of its files as it landed, with who
/// landed it and what it says, edits and hides applied (`render`).
pub fn show(url: &str, area: Area, number: u64) -> Result<String> {
  let at = repository(url)?;
  let item = item(&at, area, number)?;
  Ok(render(number, &item, &files(&at, &item)?))
}

/// The kind of the file of the one numbered so that is named `name` (`open`, or an event's id),
/// as the server listed its files; an error that says so where it has none of that name.
fn kind_of(item: &serde_json::Value, number: u64, name: &str) -> Result<String> {
  item["files"]
    .as_array()
    .into_iter()
    .flatten()
    .find(|f| f["path"].as_str().and_then(|p| p.rsplit('/').next()) == Some(&format!("{name}.md")))
    .map(|f| f["kind"].as_str().unwrap_or_default().to_string())
    .ok_or_else(|| format!("#{number} has no file `{}`: `nv ... show` names each", one_line(name)))
}

/// Replace the text of what opened it (`open`) or of a comment (its id): an `edit` of it.
pub fn edit(url: &str, area: Area, number: u64, of: &str, text: &str) -> Result<()> {
  let at = repository(url)?;
  let item = item(&at, area, number)?;
  let kind = kind_of(&item, number, of)?;
  if of != "open" && kind != "comment" {
    return Err(format!("`{of}` of #{number} is a {}: an edit is of what opened it (`open`) or of a comment", one_line(&kind)));
  }
  let dir = item["dir"].as_str().ok_or("the server's answer names no directory")?;
  let file = file(&[("kind", "edit"), ("of", &format!("{of}.md"))], text)?;
  land(&at, &format!("{dir}/{}.md", ulid()), &file, &format!("edit #{number}")).map(|_| ())
}

/// Change the title, the text kept: an `edit` of what opened it with `body: kept`.
pub fn retitle(url: &str, area: Area, number: u64, title: &str) -> Result<()> {
  let at = repository(url)?;
  let item = item(&at, area, number)?;
  let dir = item["dir"].as_str().ok_or("the server's answer names no directory")?;
  let file = file(&[("kind", "edit"), ("of", "open.md"), ("title", title), ("body", "kept")], "")?;
  land(&at, &format!("{dir}/{}.md", ulid()), &file, &format!("edit #{number}")).map(|_| ())
}

/// What a comment may be hidden as, as `gh` says it (`minimizeComment`'s classifier).
pub const HIDE_REASONS: [&str; 6] = ["spam", "abuse", "off-topic", "outdated", "duplicate", "resolved"];

/// Hide a comment, for a reason or none: a `hide` of it. It stays on `comm`.
pub fn hide(url: &str, area: Area, number: u64, of: &str, reason: Option<&str>) -> Result<()> {
  if let Some(reason) = reason.filter(|r| !HIDE_REASONS.contains(r)) {
    return Err(format!("a comment is hidden as {}, not as `{}`", HIDE_REASONS.map(|r| format!("`{r}`")).join(", "), one_line(reason)));
  }
  let at = repository(url)?;
  let item = item(&at, area, number)?;
  let kind = kind_of(&item, number, of)?;
  if of == "open" || kind != "comment" {
    return Err(format!(
      "`{of}` of #{number} is {}: a hide is of a comment",
      if of == "open" { "what opened it".to_string() } else { format!("a {}", one_line(&kind)) }
    ));
  }
  let dir = item["dir"].as_str().ok_or("the server's answer names no directory")?;
  let of = format!("{of}.md");
  let mut headers = vec![("kind", "hide"), ("of", of.as_str())];
  if let Some(reason) = reason {
    headers.push(("reason", reason));
  }
  land(&at, &format!("{dir}/{}.md", ulid()), &file(&headers, "")?, &format!("hide a comment of #{number}")).map(|_| ())
}

#[cfg(test)]
mod tests {
  use super::*;

  /// What others wrote is shown without what a terminal takes for a command: an escape, a
  /// carriage return, a backspace (a comment that rewrites the lines above it is not shown as one).
  #[test]
  fn what_others_wrote_is_shown_without_control_characters() {
    let item = serde_json::json!({
      "number": 1, "kind": "pull", "state": "open", "title": "a\u{1b}[2Jb\rc", "by": "bob\u{8}",
      "head": "h\u{1b}]0;x\u{7}", "base": "main", "labels": ["l\u{1b}[31m"], "comments": 0,
    });
    let shown = line(&item);
    assert!(!shown.chars().any(|c| c.is_control()), "{shown:?}");
    assert!(shown.contains("a[2Jbc"), "{shown:?}");
    assert_eq!(printable("one\n\ttwo\u{1b}[1A\r\n"), "one\n\ttwo[1A\n");
  }

  /// An item shown whole is its files with their edits and hides applied (`docs/comm.md`, "A
  /// file"): the last edit to land of what opened it or of a comment is shown in its place, with
  /// who made it; an edit that keeps the body (`body: kept`) leaves it; a hidden comment is shown
  /// as hidden, without its text. An edit or a hide of anything else is kept and changes nothing,
  /// and says so. The files that edit and hide are listed where they landed, without a body.
  #[test]
  fn edits_are_shown_in_place_and_hidden_comments_without_their_text() {
    let item = serde_json::json!({
      "number": 1, "kind": "issue", "state": "open", "title": "new", "by": "bob", "labels": [], "comments": 3,
    });
    const C1: &str = "01JF0000000000000000000001";
    const C2: &str = "01JF0000000000000000000002";
    const R1: &str = "01JF0000000000000000000003";
    const H1: &str = "01JF0000000000000000000009";
    let f = |name: &str, by: &str, text: &str| Landed { name: name.into(), by: by.into(), bytes: text.as_bytes().to_vec() };
    let files = [
      f("open", "bob", "kind: open\ntitle: old\n\nfirst body\n"),
      f(C1, "alice", "kind: comment\n\nbuy things\n"),
      f(C2, "carol", "kind: comment\n\ntypo heer\n"),
      f(R1, "dave", "kind: review\nverdict: comment\ncommit: 00\n\nreview text\n"),
      f("01JF0000000000000000000004", "bob", "kind: edit\nof: open.md\n\nsecond body\n"),
      f("01JF0000000000000000000005", "carol", &format!("kind: edit\nof: {C2}.md\n\ntypo here\n")),
      f("01JF0000000000000000000006", "erin", "kind: edit\nof: open.md\ntitle: new\nbody: kept\n\n"),
      f("01JF0000000000000000000007", "erin", &format!("kind: edit\nof: {C2}.md\nbody: kept\n\n")),
      f("01JF0000000000000000000008", "dave", &format!("kind: edit\nof: {R1}.md\n\nreview rewritten\n")),
      f(H1, "carol", &format!("kind: hide\nof: {C1}.md\nreason: spam\n\n")),
      f("01JF000000000000000000000A", "dave", "kind: hide\nof: open.md\n\n"),
      f("01JF000000000000000000000B", "dave", &format!("kind: hide\nof: {H1}.md\n\n")),
    ];
    let shown = render(1, &item, &files);
    // The last edit of a body, in its place, with who made it; `body: kept` leaves it.
    assert!(shown.contains("second body") && !shown.contains("first body"), "{shown}");
    assert!(shown.contains("typo here") && !shown.contains("typo heer"), "{shown}");
    assert!(shown.find("second body").unwrap() < shown.find(C1).unwrap(), "{shown}");
    let open_line = shown.lines().find(|l| l.starts_with("--- open,")).unwrap();
    assert!(open_line.contains("edited by bob"), "{shown}");
    let c2_line = shown.lines().find(|l| l.starts_with(&format!("--- {C2},"))).unwrap();
    assert!(c2_line.contains("edited by carol"), "{shown}");
    // A hidden comment: said, and its text not shown.
    let c1_line = shown.lines().find(|l| l.starts_with(&format!("--- {C1},"))).unwrap();
    assert!(c1_line.contains("hidden by carol (spam)"), "{shown}");
    assert!(!shown.contains("buy things"), "{shown}");
    // An edit of a review, a hide of what opened it, a hide of a hide: kept, and changing nothing.
    assert!(shown.contains("review text") && !shown.contains("review rewritten"), "{shown}");
    assert_eq!(shown.matches("changes nothing").count(), 3, "{shown}");
    assert!(!open_line.contains("hidden"), "{shown}");
    // The edits and hides themselves, where they landed, without a body.
    assert!(
      shown.lines().any(|l| l.starts_with("--- 01JF0000000000000000000006, erin, edit (of: open.md; title: new; body: kept)")),
      "{shown}"
    );
  }

  /// What the server says when it refuses is shown the same way, in its JSON answer or not.
  #[test]
  fn a_refusal_is_shown_without_control_characters() {
    for answer in [&br#"{"error":"no\u001b[2J\r\nway"}"#[..], &b"no\x1b[2J\r\nway"[..]] {
      let said = answered("it", 400, answer).unwrap_err();
      assert!(!said.chars().any(|c| c.is_control()), "{said:?}");
      assert!(said.ends_with("): no[2J way"), "{said:?}");
    }
  }
}
