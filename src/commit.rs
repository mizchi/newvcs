//! A commit as a list of changes.
//!
//! Git names a commit by the hash of its whole tree, so nobody can make a
//! commit without knowing, at least by hash, every directory of the
//! repository. Here a commit is its parents and the paths it changed
//! relative to its first parent, and nothing else. A writer who holds one
//! subdirectory can commit to it; the full tree is derived afterwards by
//! whoever has the parent's tree (`manifest::apply`), and cached.
//!
//! A change sets a path to a file, removes what is there, or sets it to a
//! whole directory by that directory's id. The last is what a link is
//! (`links`): one change however many files the directory has, for which
//! the directory's tree objects have to be in the store.
//!
//! `rest` is everything of a Git commit object after its `tree` and `parent`
//! lines, byte for byte: author, committer, signatures, message. With the
//! derived tree it is enough to write the Git commit back unchanged.

use crate::manifest::{Change, Entry};
use crate::store::{Kind, Store};
use crate::{Id, Result};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Commit {
  pub parents: Vec<Id>,
  pub rest: Vec<u8>,
  pub changes: Vec<Change>,
}

fn put_u32(out: &mut Vec<u8>, n: usize) {
  out.extend_from_slice(&(n as u32).to_le_bytes());
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
  fn take(&mut self, n: usize) -> Result<&'a [u8]> {
    if self.0.len() < n {
      return Err("a commit object is cut short".to_string());
    }
    let (head, tail) = self.0.split_at(n);
    self.0 = tail;
    Ok(head)
  }
  fn u32(&mut self) -> Result<usize> {
    Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()) as usize)
  }
}

/// What follows a commit's tree and parents in Git's commit (`restOk` on the server): an author
/// line first, and in the header, up to the first empty line, no `tree` or `parent` line and no
/// NUL. What else Git's header may hold (a committer, an encoding, a signature) is kept.
pub fn rest_ok(rest: &[u8]) -> bool {
  let end = rest.windows(2).position(|pair| pair == b"\n\n").unwrap_or(rest.len());
  let header = &rest[..end];
  header.starts_with(b"author ")
    && !header.contains(&0)
    && !header.split(|&b| b == b'\n').any(|line| line.starts_with(b"tree ") || line.starts_with(b"parent "))
}

/// A commit's header and message without its signatures (`gpgsig`, `gpgsig-sha256`, each with the
/// lines that go on from it): what a server that puts a commit on a newer tip leaves of it, as
/// Git's rebase does, since a signature is made over the parent and the tree (`unsigned` on the
/// server, thirty-second round). A commit made again is known by what it says less that.
pub fn unsigned(rest: &[u8]) -> std::borrow::Cow<'_, [u8]> {
  let end = rest.windows(2).position(|pair| pair == b"\n\n").map_or(rest.len(), |at| at + 1);
  let signature = |line: &[u8]| line.starts_with(b"gpgsig ") || line.starts_with(b"gpgsig-sha256 ");
  if !rest[..end].split_inclusive(|&b| b == b'\n').any(signature) {
    return std::borrow::Cow::Borrowed(rest);
  }
  let mut out = Vec::with_capacity(rest.len());
  let mut dropping = false;
  for line in rest[..end].split_inclusive(|&b| b == b'\n') {
    if dropping && line.starts_with(b" ") {
      continue;
    }
    dropping = signature(line);
    if !dropping {
      out.extend_from_slice(line);
    }
  }
  out.extend_from_slice(&rest[end..]);
  std::borrow::Cow::Owned(out)
}

/// Whether a commit's header is one Git's `fsck` takes, as Git checks an author or committer line
/// (`fsck_ident`): a name, ` <email>`, a date of digits not padded with zeros, and a time zone of a
/// sign and four digits, then the end of the line; the author first, the committer next, neither
/// again, and the header ended. Asked of what a server hands over, not of what a store has: a
/// history Git wrote is read as Git wrote it (second pass of the thirteenth round).
pub fn header_as_git_takes(rest: &[u8]) -> bool {
  header_refusal(rest).is_none()
}

/// What is wrong with a commit's header and message as Git's `fsck` takes them, or `None` where
/// nothing is (`headerRefusal` in `server/src/commit.ts`): said for the one thing wrong, so that a
/// refusal tells which commit to rewrite and how (hundred and first round: a server refused all of
/// them with one sentence, naming no commit).
pub fn header_refusal(rest: &[u8]) -> Option<String> {
  let (header, ended) = match rest.windows(2).position(|pair| pair == b"\n\n") {
    Some(end) => (&rest[..end + 1], true),
    None => (rest, rest.ends_with(b"\n")),
  };
  // Nor a NUL anywhere, the message included: Git's commit refuses one and its `fsck --strict`
  // calls it `nulInCommit` (sixty-third round: a server took one, and the history failed fsck).
  if rest.contains(&0) {
    return Some("it holds a NUL, which Git's commit will not write and its `fsck --strict` calls `nulInCommit`".into());
  }
  if !ended {
    return Some("its header is not ended by a new line".into());
  }
  let lines: Vec<&[u8]> = header.strip_suffix(b"\n").unwrap_or(header).split(|&b| b == b'\n').collect();
  if lines.iter().any(|line| line.starts_with(b"tree ") || line.starts_with(b"parent ")) {
    return Some("its header has a `tree` or `parent` line of its own".into());
  }
  let ident = |line: &[u8], field: &[u8]| -> bool {
    let Some(p) = line.strip_prefix(field) else { return false };
    let stop = |p: &[u8]| p.iter().position(|b| b"<>\n".contains(b)).unwrap_or(p.len());
    if p.first() == Some(&b'<') {
      return false;
    }
    let at = stop(p);
    if p.get(at) != Some(&b'<') || at == 0 || p[at - 1] != b' ' {
      return false;
    }
    let p = &p[at + 1..];
    let at = stop(p);
    if p.get(at) != Some(&b'>') {
      return false;
    }
    let Some(p) = p[at + 1..].strip_prefix(b" ") else { return false };
    // The date as Git's fsck reads it: spaces and tabs before it (the thirteenth round's third
    // pass: two spaces were refused, where Git takes them), then digits, with no zero first unless
    // it is the whole number. No sign and no other white space (a review of mizchi/newvcs#44: a
    // sign, VT, FF or CR were taken, which Git 2.43's `fsck --strict` calls a bad date).
    let p = &p[p.iter().take_while(|b| matches!(b, b' ' | b'\t')).count()..];
    if p.first() == Some(&b'0') && p.get(1) != Some(&b' ') {
      return false;
    }
    let digits = p.iter().take_while(|b| b.is_ascii_digit()).count();
    // At most what a 64-bit time_t holds: past it, Git's fsck finds the date overflows.
    let value = std::str::from_utf8(&p[..digits]).ok().and_then(|d| d.parse::<u64>().ok());
    if digits == 0 || !value.is_some_and(|v| v <= i64::MAX as u64) {
      return false;
    }
    let Some(tz) = p[digits..].strip_prefix(b" ") else { return false };
    tz.len() == 5 && (tz[0] == b'+' || tz[0] == b'-') && tz[1..].iter().all(u8::is_ascii_digit)
  };
  let as_git = |field: &str| {
    format!(
      "its {field} line is not `{field} name <email> date zone` as Git's `fsck` reads one (a name before the email, a date of digits at most 2^63-1, a zone of a sign and four digits)"
    )
  };
  if !ident(lines[0], b"author ") {
    return Some(if lines[0].starts_with(b"author ") { as_git("author") } else { "its header does not begin with an author line".into() });
  }
  if !lines.get(1).is_some_and(|line| ident(line, b"committer ")) {
    return Some(as_git("committer"));
  }
  if lines[2..].iter().any(|line| line.starts_with(b"author ") || line.starts_with(b"committer ")) {
    return Some("it says who made it twice: a second `author` or `committer` line".into());
  }
  None
}

impl Commit {
  /// How many bytes `encode` makes of it, without making them.
  pub fn encoded_len(&self) -> usize {
    let changes: usize = self.changes.iter().map(|(path, entry)| 4 + path.len() + if entry.is_some() { 1 + 4 + 32 } else { 1 }).sum();
    4 + 32 * self.parents.len() + 4 + self.rest.len() + 4 + changes
  }

  pub fn encode(&self) -> Vec<u8> {
    let mut out = Vec::new();
    put_u32(&mut out, self.parents.len());
    for p in &self.parents {
      out.extend_from_slice(p);
    }
    put_u32(&mut out, self.rest.len());
    out.extend_from_slice(&self.rest);
    put_u32(&mut out, self.changes.len());
    for (path, entry) in &self.changes {
      put_u32(&mut out, path.len());
      out.extend_from_slice(path);
      match entry {
        Some(e) => {
          out.push(1);
          out.extend_from_slice(&e.mode.to_le_bytes());
          out.extend_from_slice(&e.id);
        }
        None => out.push(0),
      }
    }
    out
  }

  /// What a commit says before its changes: its parents, and who made it and why. Read from the
  /// front of the object and held to what `decode` holds them to.
  fn head(c: &mut Cursor) -> Result<(Vec<Id>, Vec<u8>)> {
    let mut parents = Vec::new();
    for _ in 0..c.u32()? {
      parents.push(c.take(32)?.try_into().unwrap());
    }
    let len = c.u32()?;
    let rest = c.take(len)?.to_vec();
    // Git's commit is the tree, the parents, and then these bytes: a `parent` line among them would
    // be a parent of the Git commit that the ref does not have (thirteenth round).
    if !rest_ok(&rest) {
      return Err("what a commit says of who made it and why is not a commit's header and message".to_string());
    }
    Ok((parents, rest))
  }

  /// A commit's parents and what it says of who made it and why, its changes left unread: what
  /// a walk over history needs, at a cost that does not grow with what the commit changed
  /// (mizchi/newvcs#34: a log over one commit of 20,000 files decoded and checked every path of
  /// it three times). No path comes out of this, so none goes unchecked: whoever wants the
  /// changes takes them from `load`.
  pub fn told(store: &mut Store, id: &Id) -> Result<(Vec<Id>, Vec<u8>)> {
    let bytes = store.get(id)?.ok_or_else(|| format!("commit {} is not in the store", crate::hex(id)))?;
    Commit::head(&mut Cursor(&bytes))
  }

  /// A commit's parents, as `told` reads them.
  pub fn parents_of(store: &mut Store, id: &Id) -> Result<Vec<Id>> {
    Ok(Commit::told(store, id)?.0)
  }

  pub fn decode(bytes: &[u8]) -> Result<Commit> {
    let mut c = Cursor(bytes);
    let (parents, rest) = Commit::head(&mut c)?;
    let mut changes = Vec::new();
    for _ in 0..c.u32()? {
      let len = c.u32()?;
      let path = c.take(len)?.to_vec();
      // A change is spelled one way: 0 removes, 1 sets. Any other byte would give one commit
      // many ids.
      let entry = match c.take(1)?[0] {
        0 => None,
        1 => Some(Entry { mode: u32::from_le_bytes(c.take(4)?.try_into().unwrap()), id: c.take(32)?.try_into().unwrap() }),
        other => return Err(format!("a commit has a change of a kind there is none of ({other})")),
      };
      // A commit may have come from anyone. Its paths will be written by whoever takes it in.
      if !crate::manifest::path_ok(&path) {
        return Err(format!(
          "a commit names `{}`, which is not a path a tree may have",
          String::from_utf8_lossy(&crate::gitcli::quoted(&path, false))
        ));
      }
      if entry.is_some_and(|entry| !crate::manifest::mode_ok(entry.mode)) {
        return Err(format!("a commit gives `{}` a mode no file has", String::from_utf8_lossy(&crate::gitcli::quoted(&path, false))));
      }
      if entry.is_some_and(|entry| !crate::manifest::gitlink_ok(entry.mode, &entry.id)) {
        return Err(format!("a commit names another repository's commit at `{}` by more than its Git id", String::from_utf8_lossy(&path)));
      }
      // Nor anything but a file where Git reads `.gitmodules` or `.gitattributes`, there or on
      // the way to the path (round 20: a directory there was taken, and Git's fsck refused it).
      if let Some(entry) = entry
        && let Some(said) = crate::fsck::entry_said(&path, path.rsplit(|&b| b == b'/').next().unwrap_or(&path), entry.mode)
          .or_else(|| crate::fsck::path_said(&path))
      {
        return Err(format!("a commit sets what no tree may have: {said}"));
      }
      changes.push((path, entry));
    }
    let mut named: Vec<&[u8]> = changes.iter().map(|(path, _)| path.as_slice()).collect();
    named.sort_unstable();
    if named.windows(2).any(|pair| pair[0] == pair[1]) {
      return Err("a commit says two things of one path".to_string());
    }
    // Nor sets a path as something that is not a directory and sets something below it: no tree
    // holds both, and taking the changes in order would write through a link.
    // A directory set whole is everything below it, as a file is: nothing else in the commit says
    // what is below it, set or removed (twenty-sixth round: files set beside the directory they
    // were in, set whole, were on a client's tree and not on the server's).
    let leaves: std::collections::HashSet<&[u8]> =
      changes.iter().filter(|(_, e)| e.is_some_and(|e| !e.is_dir())).map(|(path, _)| path.as_slice()).collect();
    let wholes: std::collections::HashSet<&[u8]> =
      changes.iter().filter(|(_, e)| e.is_some_and(|e| e.is_dir())).map(|(path, _)| path.as_slice()).collect();
    for (path, entry) in &changes {
      if entry.is_none() && wholes.is_empty() {
        continue;
      }
      let mut at = path.len();
      while let Some(slash) = path[..at].iter().rposition(|&b| b == b'/') {
        if wholes.contains(&path[..slash]) || (entry.is_some() && leaves.contains(&path[..slash])) {
          return Err(format!(
            "a commit sets `{}` and something below it, `{}`",
            String::from_utf8_lossy(&path[..slash]),
            String::from_utf8_lossy(path)
          ));
        }
        at = slash;
      }
    }
    Ok(Commit { parents, rest, changes })
  }

  pub fn load(store: &mut Store, id: &Id) -> Result<Commit> {
    let bytes = store.get(id)?.ok_or_else(|| format!("commit {} is not in the store", crate::hex(id)))?;
    Commit::decode(&bytes)
  }

  /// Written only as it can be read again: a commit that `decode` would refuse (a path no tree
  /// may have, come from a file's name on disk) is an error here, not an object every later
  /// command stops at.
  pub fn store(&self, store: &mut Store) -> Result<Id> {
    for (path, entry) in &self.changes {
      if let Some(why) = crate::manifest::unrecordable(path, entry.map(|e| e.mode)) {
        return Err(why);
      }
    }
    store.put(Kind::Commit, &self.encode(), None)
  }
}

/// The root tree of a commit: its first parent's tree with its changes
/// applied. Remembered once computed.
pub fn root_of(store: &mut Store, id: &Id) -> Result<Option<Id>> {
  // Walk back to a commit whose root is known, then forward again.
  let mut todo = Vec::new();
  let mut at = *id;
  let mut root = loop {
    // A root the store names and does not have was lost to a machine going down (the roots map
    // reached the disk and the trees did not): worked out again, which writes the trees again.
    if let Some(root) = store.root_known(&at).filter(|root| root.is_none_or(|root| store.contains(&root))) {
      break root;
    }
    let commit = Commit::load(store, &at)?;
    let parent = commit.parents.first().copied();
    todo.push((at, commit));
    match parent {
      Some(p) => at = p,
      None => break None,
    }
  };
  while let Some((id, commit)) = todo.pop() {
    root = crate::manifest::apply(store, root, &commit.changes)?;
    store.set_root(id, root)?;
  }
  Ok(root)
}

#[cfg(test)]
mod tests {
  const TEST_REST: &[u8] = b"author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\nm\n";

  /// As the server's `unsigned` leaves a commit it puts on a newer tip (`server/test/refs.test.ts`):
  /// the signature and the lines that go on from it, and nothing of the message.
  #[test]
  fn a_commit_unsigned_keeps_all_but_its_signature() {
    let header = "author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n";
    let signed = format!(
      "{header}gpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEzBAAB\n -----END PGP SIGNATURE-----\nencoding UTF-8\n\nsigned q\n gpgsig x\n"
    );
    assert_eq!(&*super::unsigned(signed.as_bytes()), format!("{header}encoding UTF-8\n\nsigned q\n gpgsig x\n").as_bytes());
    let sha256 = format!("{header}gpgsig-sha256 -----BEGIN SSH SIGNATURE-----\n abc\n -----END SSH SIGNATURE-----\n\nm\n");
    assert_eq!(&*super::unsigned(sha256.as_bytes()), format!("{header}\nm\n").as_bytes());
    assert!(matches!(super::unsigned(TEST_REST), std::borrow::Cow::Borrowed(_)));
  }

  /// Another repository's commit is its Git id and twelve zero bytes: other bytes there would be a
  /// second nv id for one Git commit (seventeenth round), in a commit and in a tree.
  #[test]
  fn another_repositorys_commit_is_named_by_its_git_id_alone() {
    let mut padded = [0x12u8; 32];
    let commit = |id| Commit {
      parents: vec![],
      rest: TEST_REST.to_vec(),
      changes: vec![(b"sub".to_vec(), Some(crate::manifest::Entry { mode: crate::manifest::MODE_GITLINK, id }))],
    };
    assert!(Commit::decode(&commit(padded).encode()).is_err());
    let mut dir = crate::manifest::Dir::new();
    dir.insert(b"sub".to_vec(), crate::manifest::Entry { mode: crate::manifest::MODE_GITLINK, id: padded });
    assert!(crate::manifest::decode(&crate::manifest::encode(&dir)).is_err());
    padded[20..].fill(0);
    assert!(Commit::decode(&commit(padded).encode()).is_ok());
    dir.insert(b"sub".to_vec(), crate::manifest::Entry { mode: crate::manifest::MODE_GITLINK, id: padded });
    assert!(crate::manifest::decode(&crate::manifest::encode(&dir)).is_ok());
  }

  /// mizchi/newvcs#34: the front of a commit read by itself is what the whole commit says there,
  /// and is refused where the whole commit would be for what stands there.
  #[test]
  fn the_front_of_a_commit_is_read_as_the_whole_reads_it() {
    let dir = crate::test_dir("nv-commit-told");
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = Store::create(&dir).unwrap();
    let blob = store.put(Kind::Blob, b"x", None).unwrap();
    let entry = crate::manifest::Entry { mode: 0o100644, id: blob };
    let first =
      Commit { parents: vec![], rest: TEST_REST.to_vec(), changes: vec![(b"a/b.txt".to_vec(), Some(entry))] }.store(&mut store).unwrap();
    let changes = (0..5000).map(|i| (format!("d/f{i:05}").into_bytes(), Some(entry))).collect();
    let second = Commit { parents: vec![first, blob], rest: TEST_REST.to_vec(), changes }.store(&mut store).unwrap();
    for id in [first, second] {
      let whole = Commit::load(&mut store, &id).unwrap();
      assert_eq!(Commit::told(&mut store, &id).unwrap(), (whole.parents.clone(), whole.rest));
      assert_eq!(Commit::parents_of(&mut store, &id).unwrap(), whole.parents);
    }
    // A header no commit may have, and an object cut short in its front.
    let mut bad = Vec::new();
    put_u32(&mut bad, 0);
    put_u32(&mut bad, 7);
    bad.extend_from_slice(b"parent ");
    put_u32(&mut bad, 0);
    let bad = store.put(Kind::Commit, &bad, None).unwrap();
    assert!(Commit::told(&mut store, &bad).is_err() && Commit::load(&mut store, &bad).is_err());
    let short = store.put(Kind::Commit, &[1, 0, 0, 0, 9], None).unwrap();
    assert!(Commit::told(&mut store, &short).is_err());
    assert!(Commit::told(&mut store, &[7; 32]).is_err(), "a commit that is not there");
    let _ = std::fs::remove_dir_all(&dir);
  }

  /// Second pass: headers that pass `rest_ok` and that Git's `fsck` refuses.
  #[test]
  fn a_header_git_would_not_take_is_refused_for_what_is_wrong_with_it() {
    // Hundred and first round, as `headerRefusal` on the server: one sentence was said for all of them.
    let good = "author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n";
    assert_eq!(header_refusal(format!("{good}\nm\n").as_bytes()), None);
    let cases: [(String, &str); 8] = [
      (format!("{good}\nm\0x\n"), "nulInCommit"),
      ("author <e@x> 1 +0000\ncommitter a <a@b> 1 +0000\n\nm\n".into(), "its author line"),
      ("author t <t@e>\ncommitter a <a@b> 1 +0000\n\nm\n".into(), "its author line"),
      ("author a <a@b> 1 +0000\ncommitter a <a@b>\n\nm\n".into(), "its committer line"),
      ("author a <a@b> 1 +0000\n\nm\n".into(), "its committer line"),
      (format!("{good}author a <a@b> 1 +0000\n\nm\n"), "says who made it twice"),
      ("author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000".into(), "not ended"),
      (format!("{good}parent 00\n\nm\n"), "`tree` or `parent`"),
    ];
    for (rest, reason) in cases {
      let said = header_refusal(rest.as_bytes()).unwrap_or_default();
      assert!(said.contains(reason), "{rest:?}: {said}");
      assert!(!header_as_git_takes(rest.as_bytes()));
    }
  }

  #[test]
  fn a_header_is_held_to_what_git_takes_where_a_server_hands_it_over() {
    assert!(header_as_git_takes(TEST_REST));
    assert!(header_as_git_takes(b"author a <a@b> 9223372036854775807 +0000\ncommitter a <a@b> 1 +0000\n\nm\n"));
    assert!(header_as_git_takes(b"author  <a@b> 0 +0000\ncommitter c <c@d> 1700000000 -0500\nencoding latin1\n\nm\n"));
    // Git's fsck takes spaces and tabs before the date (the thirteenth round's third pass), and
    // nothing else: no sign, no other white space, and no zero first unless it is the whole
    // number, after them too (Git 2.43's `fsck --strict`; a review of mizchi/newvcs#44).
    for date in ["  1700000000", " \t1", "\t\t1", "  0"] {
      let rest = format!("author a <a@b> {date} +0000\ncommitter a <a@b> 1 +0000\n\nm\n");
      assert!(header_as_git_takes(rest.as_bytes()), "{date}");
    }
    for date in [
      "0123",
      "-1",
      "  ",
      "+",
      " -9223372036854775808",
      " 9223372036854775808",
      "1\t",
      "+5",
      "-0",
      "  -0",
      "-18446744073709551615",
      "  0123",
      "\t0123",
      "  00",
      "\u{b}1",
      "\u{c}1",
      "\r1",
      " \r1",
    ] {
      let rest = format!("author a <a@b> {date} +0000\ncommitter a <a@b> 1 +0000\n\nm\n");
      assert!(!header_as_git_takes(rest.as_bytes()), "{date}");
    }
    for rest in [
      &b"author a <a@b> 1 +0000\n\nm\n"[..],
      b"author a <a@b> 1 +0000\ncommitter garbage\n\nm\n",
      b"author a <a@b> x +0000\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a <a@b> 01 +0000\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a <a@b> 99999999999999999999999 +0000\ncommitter a <a@b> 1 +0000\n\nm\n",
      // Past what a time_t holds, which Git's fsck calls an overflow (third pass).
      b"author a <a@b> 9223372036854775808 +0000\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a <a@b> 18446744073709551615 +0000\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a <a@b> 1 +00\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a <a@b> 1 +0000\r\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a <a@b> 1 +0000\nauthor a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author R\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a<a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a <a<b> 1 +0000\ncommitter a <a@b> 1 +0000\n\nm\n",
      b"author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000",
      b"author a <a@b> 1 +0000\nParent 0123\ncommitter a <a@b> 1 +0000\n\nm\n",
      // A NUL in the message, which Git's commit refuses and its `fsck --strict` calls
      // `nulInCommit` (sixty-third round: a server took it, and the history failed Git's fsck).
      b"author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n\nm\0x\n",
      b"author a <a@b> 1 +0000\ncommitter a <a@b> 1 +0000\n\n\0",
    ] {
      assert!(!header_as_git_takes(rest), "{}", String::from_utf8_lossy(rest));
    }
  }

  /// The server and the client have to take the same headers: one the server takes and a client
  /// refuses is a ref nobody can sync again (mizchi/newvcs#6). Both are held to one list of
  /// headers and verdicts, `tests/header-cases.txt`, which `server/test/commit.test.ts` reads
  /// too. Made from pieces put together by a fixed sequence; `NV_WRITE_CASES=1` writes it anew.
  #[test]
  fn the_server_and_the_client_take_the_same_headers() {
    let mut seed: u64 = 0x9E3779B97F4A7C15;
    let mut next = |n: usize| {
      seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
      ((seed >> 33) as usize) % n
    };
    let names: [&[u8]; 14] =
      [b"a", b"A U Thor", b"", b" ", b"<", b"a>", b"\xe9", b"a\tb", b"a\rb", b" lead", b"trail ", b".", b"a b c", b"\x00"];
    let mails: [&[u8]; 9] = [b"a@b", b"", b"a b", b"<", b">", b"a<b", b"\xff", b"a\nb", b" "];
    let dates: [&[u8]; 14] = [
      b"1",
      b"0",
      b"01",
      b"00",
      b"1700000000",
      b"9223372036854775807",
      b"9223372036854775808",
      b"99999999999999999999999",
      b"-1",
      b"x",
      b"",
      b"1 ",
      b" 1",
      b"1.5",
    ];
    let zones: [&[u8]; 12] =
      [b"+0000", b"-0500", b"+2400", b"+9999", b"+00", b"0000", b"+00000", b"+0a00", b" +0000", b"+0000 ", b"", b"\xb10000"];
    let seps: [&[u8]; 6] = [b" ", b"", b"  ", b"\t", b"\n", b" <"];
    let extras: [&[u8]; 10] = [
      b"",
      b"encoding latin1\n",
      b"gpgsig -----BEGIN\n x\n",
      b"author a <a@b> 1 +0000\n",
      b"committer a <a@b> 1 +0000\n",
      b"tree 0123\n",
      b"parent 0123\n",
      b"Parent 0123\n",
      b" author a\n",
      b"\r\n",
    ];
    let ends: [&[u8]; 7] = [b"\n\nm\n", b"\n", b"", b"\n\n", b"\n\nauthor x\nparent y\n", b"\r\n\r\nm\n", b"\n\n\n"];
    let fields: [&[u8]; 8] = [b"author ", b"committer ", b"Author ", b"author", b"committer", b"", b"author  ", b"tagger "];
    let mut listed = String::new();
    for _ in 0..3000 {
      // Mostly well formed, with one or two pieces out of place: what is nearly a header is
      // where two readings of the rule would part.
      let odd = |next: &mut dyn FnMut(usize) -> usize, n: usize| if next(5) == 0 { next(n) } else { 0 };
      let mut rest = Vec::new();
      for (role, field) in [(0, 0usize), (1, 1)] {
        let field = if next(12) == 0 { next(fields.len()) } else { field };
        rest.extend_from_slice(fields[field]);
        rest.extend_from_slice(names[odd(&mut next, names.len())]);
        rest.extend_from_slice(seps[odd(&mut next, seps.len())]);
        rest.push(b'<');
        rest.extend_from_slice(mails[odd(&mut next, mails.len())]);
        rest.push(b'>');
        rest.extend_from_slice(seps[odd(&mut next, seps.len())]);
        rest.extend_from_slice(dates[if next(4) == 0 { next(dates.len()) } else { 4 }]);
        rest.extend_from_slice(seps[odd(&mut next, seps.len())]);
        rest.extend_from_slice(zones[odd(&mut next, zones.len())]);
        if role == 0 {
          if next(15) != 0 {
            rest.push(b'\n');
          }
          rest.extend_from_slice(extras[odd(&mut next, extras.len())]);
        }
      }
      if next(8) == 0 {
        rest.push(b'\n');
        rest.extend(extras[next(extras.len())].strip_suffix(b"\n").unwrap_or(b"x"));
      }
      rest.extend_from_slice(ends[odd(&mut next, ends.len())]);
      listed.push_str(&format!("{} {} {}\n", crate::hex(&rest), rest_ok(&rest) as u8, header_as_git_takes(&rest) as u8));
    }
    let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("header-cases.txt");
    if std::env::var_os("NV_WRITE_CASES").is_some() {
      std::fs::write(&file, &listed).unwrap();
    }
    let kept = std::fs::read_to_string(&file).unwrap();
    assert!(
      kept == listed,
      "the verdicts on tests/header-cases.txt changed: both sides have to change together (NV_WRITE_CASES=1 writes the list anew)"
    );
    let taken = listed.lines().filter(|line| line.ends_with(" 1 1")).count();
    assert!(taken > 150 && taken < 2700, "the cases are of both kinds: {taken} of 3000 taken");
  }

  /// Thirteenth round: what follows a commit's tree and parents in Git's commit was taken as any
  /// bytes, and a `parent` line there gave every client a parent the ref did not have.
  #[test]
  fn a_commit_whose_header_is_not_one_is_refused() {
    let with = |rest: &[u8]| Commit { parents: vec![], rest: rest.to_vec(), changes: vec![] }.encode();
    for rest in [
      &b"parent 0123456789012345678901234567890123456789\nauthor a <a> 1 +0000\ncommitter a <a> 1 +0000\n\nm\n"[..],
      b"author a <a> 1 +0000\nparent 0123456789012345678901234567890123456789\ncommitter a <a> 1 +0000\n\nm\n",
      b"author a <a> 1 +0000\ntree 0123456789012345678901234567890123456789\n\nm\n",
      b"",
      b"committer a <a> 1 +0000\n\nm\n",
      b"author a\0 <a> 1 +0000\ncommitter a <a> 1 +0000\n\nm\n",
    ] {
      assert!(Commit::decode(&with(rest)).is_err(), "{}", String::from_utf8_lossy(rest));
    }
    // A message may say anything, a `parent` line included; and Git's other headers stay.
    assert!(Commit::decode(&with(b"author a <a> 1 +0000\ncommitter a <a> 1 +0000\nencoding latin1\n\nparent of x\n")).is_ok());
  }
  use super::*;

  /// Twelfth round: a commit that set `l` as a link and `l/x` as a file was served, and a client
  /// taking the changes in order would have written through the link. Nor is a change spelled in
  /// more than one way: its kind is 0 or 1, as one commit has one id.
  #[test]
  fn a_commit_that_sets_a_file_and_something_below_it_is_refused() {
    let set = |path: &[u8], mode: u32| (path.to_vec(), Some(Entry { mode, id: [1; 32] }));
    let commit = |changes: Vec<Change>| Commit { parents: vec![], rest: TEST_REST.to_vec(), changes }.encode();
    for (first, mode) in [(&b"l"[..], 0o120000), (b"a", 0o100644), (b"s", 0o160000)] {
      let below = [first, b"/x"].concat();
      assert!(Commit::decode(&commit(vec![set(first, mode), set(&below, 0o100644)])).is_err(), "{:?}", String::from_utf8_lossy(first));
    }
    // Twenty-sixth round: a directory set whole is everything below it, in either order, and
    // nothing else in the commit may say what is below it.
    let removed = |path: &[u8]| (path.to_vec(), None);
    for below in [set(b"d/A", 0o100644), set(b"d/e/f", 0o120000), removed(b"d/x"), set(b"d/e", crate::manifest::MODE_DIR)] {
      for changes in [vec![set(b"d", crate::manifest::MODE_DIR), below.clone()], vec![below.clone(), set(b"d", crate::manifest::MODE_DIR)]]
      {
        assert!(Commit::decode(&commit(changes)).is_err(), "{:?}", String::from_utf8_lossy(&below.0));
      }
    }
    assert!(
      Commit::decode(&commit(vec![set(b"d", crate::manifest::MODE_DIR), set(b"dd/x", 0o100644), set(b"e", crate::manifest::MODE_DIR)]))
        .is_ok()
    );
    // A file put where a directory was, and the other way round, are one change each and fine.
    assert!(Commit::decode(&commit(vec![set(b"a", 0o100644), (b"a/x".to_vec(), None)])).is_ok());
    assert!(Commit::decode(&commit(vec![(b"a".to_vec(), None), set(b"a/x", 0o100644)])).is_ok());
    assert!(Commit::decode(&commit(vec![set(b"a", 0o100644), set(b"ab/x", 0o100644)])).is_ok());
    let mut bytes = commit(vec![set(b"a", 0o100644)]);
    let kind = bytes.len() - 32 - 4 - 1;
    assert_eq!(bytes[kind], 1);
    bytes[kind] = 2;
    assert!(Commit::decode(&bytes).is_err(), "a change of kind 2");
  }

  /// A commit is bytes that may have come from anyone: one that names a path no tree may have is no commit.
  #[test]
  fn a_commit_that_names_a_path_no_tree_may_have_is_refused() {
    let with = |path: &[u8], mode: u32| {
      // Another repository's commit is its Git id and twelve zero bytes.
      let mut id = [1; 32];
      if mode == crate::manifest::MODE_GITLINK {
        id[20..].fill(0);
      }
      Commit { parents: vec![], rest: TEST_REST.to_vec(), changes: vec![(path.to_vec(), Some(Entry { mode, id }))] }.encode()
    };
    for path in [
      &b""[..],
      b"d/",
      b"../escape.txt",
      b"src/../../escape.txt",
      b"./a.txt",
      b"a//b",
      b"/etc/hosts",
      b".git/hooks/pre-commit",
      b"sub/.GIT/config",
      b".nv/workspace",
      b"sub/.Nv/x",
      b"a\0b",
    ] {
      assert!(Commit::decode(&with(path, 0o100644)).is_err(), "{:?} was taken as a path", String::from_utf8_lossy(path));
    }
    let long = vec![b'x'; 300];
    assert!(Commit::decode(&with(&long, 0o100644)).is_err());
    for mode in [0, 0o777, 0o200644, 0o120777, 0o40755] {
      assert!(Commit::decode(&with(b"a.txt", mode)).is_err(), "{mode:o} was taken as a mode");
    }
    // What Git has: a name that is not text, a file that is a link, a directory, another repository's commit.
    for (path, mode) in [
      (&b"caf\xff.txt"[..], 0o100644),
      (b"bin/run", 0o100755),
      (b"link", 0o120000),
      (b"vendor/lib", 0o40000),
      (b"sub", 0o160000),
      (b".gitignore", 0o100644),
      (b"a/.github/x", 0o100644),
      (b"old", 0o100664),
    ] {
      assert!(Commit::decode(&with(path, mode)).is_ok(), "{:?} was refused", String::from_utf8_lossy(path));
    }
    // One path, said twice.
    let twice = Commit { parents: vec![], rest: TEST_REST.to_vec(), changes: vec![(b"a".to_vec(), None), (b"a".to_vec(), None)] }.encode();
    assert!(Commit::decode(&twice).is_err());
  }

  #[test]
  fn a_commit_survives_encoding() {
    let commit = Commit {
      parents: vec![[1; 32], [2; 32]],
      rest: b"author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\nmessage\n".to_vec(),
      changes: vec![(b"a/b".to_vec(), Some(Entry { mode: 0o100755, id: [3; 32] })), (b"gone".to_vec(), None)],
    };
    assert_eq!(Commit::decode(&commit.encode()).unwrap(), commit);
    assert!(Commit::decode(&commit.encode()[..20]).is_err());
  }

  /// The same commit is built in `server/test/commit.test.ts`; both sides must name it alike.
  #[test]
  fn the_id_of_a_commit_is_pinned_for_the_server() {
    let commit = Commit {
      parents: vec![[0x11; 32]],
      rest: b"author a <a@example.com> 1 +0000\ncommitter a <a@example.com> 1 +0000\n\nmessage\n".to_vec(),
      changes: vec![(b"dir/file.txt".to_vec(), Some(Entry { mode: 0o100644, id: [0x22; 32] })), (b"gone".to_vec(), None)],
    };
    let id = crate::store::object_id(Kind::Commit, &commit.encode());
    assert_eq!(crate::hex(&id), "22d0e51d694ac215a59f6b3aeaddcab4bf0b93a02f93d37d2c44d36d808093ae");
  }

  #[test]
  fn roots_are_derived_along_the_first_parent() {
    let dir = crate::test_dir("newvcs-commit");
    let _ = std::fs::remove_dir_all(&dir);
    let mut store = Store::create(&dir).unwrap();
    let file = |n: u8| Some(Entry { mode: 0o100644, id: [n; 32] });
    let first = Commit { parents: vec![], rest: TEST_REST.to_vec(), changes: vec![(b"a".to_vec(), file(1)), (b"d/b".to_vec(), file(2))] }
      .store(&mut store)
      .unwrap();
    let second = Commit { parents: vec![first], rest: TEST_REST.to_vec(), changes: vec![(b"a".to_vec(), None)] }.store(&mut store).unwrap();
    let third =
      Commit { parents: vec![second], rest: TEST_REST.to_vec(), changes: vec![(b"d/b".to_vec(), None)] }.store(&mut store).unwrap();
    // Asked for the newest first: the two before it are derived on the way.
    assert_eq!(root_of(&mut store, &third).unwrap(), None);
    let root = root_of(&mut store, &second).unwrap().unwrap();
    assert_eq!(crate::manifest::lookup(&mut store, root, b"d/b").unwrap(), file(2));
    assert_eq!(crate::manifest::lookup(&mut store, root, b"a").unwrap(), None);
    let _ = std::fs::remove_dir_all(&dir);
  }
}
