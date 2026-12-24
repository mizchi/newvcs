//! A server that lies, in front of the real one: what the client takes from an answer it must
//! not take. Needs the server running, as `tests/remote.rs` does:
//!
//!   NV_SERVER=http://localhost:8799 cargo test --test lying_server
//!
//! The lying server passes every request on to the real one, and changes the answers it is
//! told to change. Without `NV_SERVER` the test says so and passes.

mod common;

use newvcs::commit::Commit;
use newvcs::manifest::{Dir, Entry, MODE_DIR};
use newvcs::store::{Kind, object_id};
use newvcs::{Id, hex};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

const NV: &str = env!("CARGO_BIN_EXE_nv");

/// `(method, path, status, body)` to the answer to send instead, or `None` to send it as it is.
type Lie = Box<dyn Fn(&str, &str, u16, &[u8]) -> Option<(u16, Vec<u8>)> + Send>;

thread_local! {
  /// The body of the request a lie is answering, for a lie that depends on what was asked: set
  /// and read on the thread that answers it, as tests run at once through proxies that would
  /// otherwise write over each other's (a review of the thirty-first round's pull request).
  static REQUEST: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Requests answered with a status and never passed on, each once: `(part of the path, status)`.
/// The part names the repository, as tests run at once through servers that share this.
static UNSENT: Mutex<Vec<(String, u16)>> = Mutex::new(Vec::new());

/// A server on a port of its own, passing requests on to `real` and answering as `lie` says.
fn lying(real: String, lie: Arc<Mutex<Lie>>) -> String {
  let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
  let address = format!("http://{}", listener.local_addr().unwrap());
  std::thread::spawn(move || {
    for stream in listener.incoming().flatten() {
      let (real, lie) = (real.clone(), lie.clone());
      std::thread::spawn(move || {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() {
          return;
        }
        let mut parts = line.split_whitespace();
        let (method, path) = (parts.next().unwrap_or("").to_string(), parts.next().unwrap_or("").to_string());
        let mut length = 0usize;
        // The key the client bears is passed on: the lies are about answers, not about who asks.
        let mut key = None;
        loop {
          let mut header = String::new();
          if reader.read_line(&mut header).is_err() || header.trim().is_empty() {
            break;
          }
          if let Some((name, value)) = header.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
              length = value.trim().parse().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("authorization") {
              key = Some(value.trim().to_string());
            }
          }
        }
        let mut body = vec![0; length];
        let _ = reader.read_exact(&mut body);
        let unsent = {
          let mut unsent = UNSENT.lock().unwrap();
          let at = unsent.iter().position(|(part, _)| format!("{method} {path}").contains(part.as_str()));
          at.map(|at| unsent.remove(at).1)
        };
        if let Some(status) = unsent {
          let mut stream = stream;
          let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: 5\r\nConnection: close\r\n\r\nbusy\n");
          return;
        }
        let request = ureq::request(&method, &format!("{real}{path}"));
        let request = match &key {
          Some(key) => request.set("Authorization", key),
          None => request,
        };
        let answer = if method == "GET" { request.call() } else { request.send_bytes(&body) };
        let (status, bytes) = match answer {
          Ok(r) | Err(ureq::Error::Status(_, r)) => {
            let status = r.status();
            let mut bytes = Vec::new();
            let _ = r.into_reader().read_to_end(&mut bytes);
            (status, bytes)
          }
          Err(_) => (502, Vec::new()),
        };
        REQUEST.with(|asked| *asked.borrow_mut() = body.clone());
        let (status, bytes) = (lie.lock().unwrap())(&method, &path, status, &bytes).unwrap_or((status, bytes));
        let mut stream = stream;
        let _ = write!(stream, "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
        let _ = stream.write_all(&bytes);
      });
    }
  });
  address
}

/// A request the test makes itself, with the key the test was given for the server.
fn keyed(request: ureq::Request) -> ureq::Request {
  match std::env::var("NV_TOKEN") {
    Ok(key) => request.set("Authorization", &format!("Bearer {key}")),
    Err(_) => request,
  }
}

fn sh(dir: &Path, script: &str) -> Output {
  let mut c = Command::new("sh");
  c.arg("-c").arg(script).current_dir(dir).env("NV", NV).env("NV_HTTP_TIMEOUT", "20");
  c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null");
  for (key, value) in
    [("AUTHOR_NAME", "A"), ("AUTHOR_EMAIL", "a@example.com"), ("COMMITTER_NAME", "C"), ("COMMITTER_EMAIL", "c@example.com")]
  {
    c.env(format!("GIT_{key}"), value);
  }
  common::bounded(&mut c)
}

fn text(out: &Output) -> String {
  format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn ok(dir: &Path, script: &str) -> String {
  let out = sh(dir, script);
  assert!(out.status.success(), "`{script}` failed ({}):\n{}", out.status, text(&out));
  String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn code_of(dir: &Path, script: &str) -> (i32, String) {
  let out = sh(dir, script);
  (out.status.code().unwrap_or(-1), text(&out))
}

/// A directory with a seed repository, and a function making a workspace of it on `url`.
fn setup(name: &str) -> Option<(PathBuf, String)> {
  let Ok(real) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: the lying server needs a real one behind it");
    return None;
  };
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("lying-{name}"));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(&dir, "git init -q -b main seed && cd seed && echo base > README && git add . && git commit -qm seed");
  let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  Some((dir, format!("{real}/t/lying-{name}-{stamp}")))
}

fn workspace(dir: &Path, name: &str, url: &str) {
  ok(
    dir,
    &format!(
      "$NV import seed st-{name} >/dev/null && $NV checkout st-{name} HEAD {name} >/dev/null && $NV remote {name} {url} main && $NV sync {name} >/dev/null"
    ),
  );
}

fn tip(url: &str) -> (String, u64) {
  let text = keyed(ureq::get(&format!("{url}/refs/main"))).call().unwrap().into_string().unwrap();
  let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
  (answer["tip"].as_str().unwrap().to_string(), answer["seq"].as_u64().unwrap())
}

fn honest() -> Lie {
  Box::new(|_, _, _, _| None)
}

#[test]
fn an_answer_to_a_push_that_moves_the_ref_back_is_not_taken() {
  let Some((dir, real)) = setup("push-back") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  let (first, _) = tip(&real);
  ok(&dir, "echo 2 > a/k2 && $NV commit a k2 >/dev/null && $NV push a >/dev/null");
  workspace(&dir, "b", &url);
  assert_eq!(ok(&dir, "cat b/k2"), "2");
  ok(&dir, "echo mine > b/mine && $NV commit b mine >/dev/null");
  // The push lands; the answer says the ref is where it was two commits ago.
  *lie.lock().unwrap() = Box::new(move |method, path, status, bytes| {
    if method != "POST" || !path.contains("/push/") || status != 200 {
      return None;
    }
    // The answer's head, in JSON, or the first frame where contents came with it.
    let framed_answer = serde_json::from_slice::<serde_json::Value>(bytes).is_err();
    let head = if framed_answer { frames_of(bytes).into_iter().next()? } else { bytes.to_vec() };
    let mut answer: serde_json::Value = serde_json::from_slice(&head).ok()?;
    answer["commit"] = serde_json::json!(first);
    answer["commits"] = serde_json::json!([first]);
    answer["seq"] = serde_json::json!(1);
    answer["since"] = serde_json::json!([]);
    let head = serde_json::to_vec(&answer).unwrap();
    Some((200, if framed_answer { framed(&[head]) } else { head }))
  });
  let (code, said) = code_of(&dir, "$NV push b 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("only goes forward"), "{said}");
  assert_eq!(ok(&dir, "cat b/k2"), "2", "the other writer's file is where it was");
  assert_eq!(ok(&dir, "cat b/mine"), "mine");
  // Told the truth again, the workspace goes on.
  *lie.lock().unwrap() = honest();
  ok(&dir, "$NV sync b >/dev/null");
  assert_eq!(ok(&dir, "cat b/k2; cat b/mine"), "2\nmine");
}

#[test]
fn a_tree_too_deep_is_refused_at_every_sync_and_the_workspace_goes_on() {
  let Some((dir, real)) = setup("deep") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let base = real.split("/t/").next().unwrap().to_string();
  let through = lying(base, lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  workspace(&dir, "b", &url);
  // A commit on the ref's tip setting `deep` to a chain of 20,000 directories.
  let (at, seq) = tip(&real);
  let leaf: Id = object_id(Kind::Blob, b"x\n");
  let mut trees: Vec<Vec<u8>> = Vec::new();
  let mut below = newvcs::manifest::encode(&Dir::from([(b"f".to_vec(), Entry { mode: 0o100644, id: leaf })]));
  for _ in 0..20_000 {
    let id = object_id(Kind::Tree, &below);
    trees.push(below);
    below = newvcs::manifest::encode(&Dir::from([(b"d".to_vec(), Entry { mode: MODE_DIR, id })]));
  }
  let top = object_id(Kind::Tree, &below);
  trees.push(below);
  let parent: Id = newvcs::unhex(&at).unwrap().try_into().unwrap();
  let commit = Commit {
    parents: vec![parent],
    rest: b"author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\ndeep\n".to_vec(),
    changes: vec![(b"deep".to_vec(), Some(Entry { mode: MODE_DIR, id: top }))],
  };
  let bytes = commit.encode();
  let id = hex(&object_id(Kind::Commit, &bytes));
  let framed: Vec<u8> = trees.iter().flat_map(|t| [(t.len() as u32).to_le_bytes().to_vec(), t.clone()].concat()).collect();
  let (id2, framed) = (id.clone(), Arc::new(framed));
  *lie.lock().unwrap() = Box::new(move |method, path, _, _| {
    if method == "GET" && path.contains("/since/") {
      let step = serde_json::json!({ "seq": seq + 1, "id": id2, "bytes": hex(&bytes) });
      return Some((200, serde_json::to_vec(&serde_json::json!({ "tip": id2, "seq": seq + 1, "since": [step] })).unwrap()));
    }
    if method == "GET" && path.ends_with("/refs/main") {
      return Some((200, serde_json::to_vec(&serde_json::json!({ "tip": id2, "seq": seq + 1 })).unwrap()));
    }
    if method == "POST" && path.contains("/fetch/trees") {
      return Some((200, framed.to_vec()));
    }
    None
  });
  for round in 0..2 {
    let (code, said) = code_of(&dir, "$NV sync b 2>&1");
    assert_eq!(code, 2, "round {round}: {said}");
    assert!(said.contains("longer than"), "round {round}: {said}");
  }
  // Nothing was begun that has to be finished: the workspace records and commits as before.
  ok(&dir, "echo more >> b/README && $NV commit b more >/dev/null");
  assert!(!dir.join("b/deep").exists());
}

#[test]
fn a_path_too_long_for_where_the_workspace_is_is_refused_before_anything_is_written() {
  let Some((dir, real)) = setup("long") else { return };
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  workspace(&dir, "b", &real);
  // A path the server takes (under 1,024 bytes) that this workspace cannot hold, being where it is.
  let root = std::fs::canonicalize(dir.join("b")).unwrap();
  let length = 1030 - root.as_os_str().len().min(500);
  let mut path = String::new();
  while path.len() + 101 < length {
    path.push_str(&"p".repeat(100));
    path.push('/');
  }
  path.push_str(&"f".repeat(length - path.len()));
  let content = b"long\n";
  let (at, _) = tip(&real);
  let commit = Commit {
    parents: vec![newvcs::unhex(&at).unwrap().try_into().unwrap()],
    rest: b"author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nlong\n".to_vec(),
    changes: vec![(path.clone().into_bytes(), Some(Entry { mode: 0o100644, id: object_id(Kind::Blob, content) }))],
  };
  let mut body = Vec::new();
  for part in [commit.encode(), content.to_vec()] {
    body.extend_from_slice(&(part.len() as u32).to_le_bytes());
    body.extend_from_slice(&part);
  }
  assert_eq!(keyed(ureq::post(&format!("{real}/push/main?commits=1"))).send_bytes(&body).map(|r| r.status()).unwrap_or(0), 200);
  for round in 0..2 {
    let (code, said) = code_of(&dir, "$NV sync b 2>&1");
    assert_eq!(code, 2, "round {round}: {said}");
    assert!(said.contains("longer than"), "round {round}: {said}");
  }
  ok(&dir, "echo more >> b/README && $NV commit b more >/dev/null");
}

#[test]
fn an_answer_larger_than_the_limit_is_not_read_to_its_end() {
  let Some((dir, real)) = setup("large") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  workspace(&dir, "b", &url);
  *lie.lock().unwrap() = Box::new(|method, path, _, _| (method == "GET" && path.contains("/since/")).then(|| (200, vec![b' '; 3 << 20])));
  let (code, said) = code_of(&dir, "NV_ANSWER_MB=1 $NV sync b 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("larger than 1 MB"), "{said}");
}

/// A lie that drops the answer to the next push, once: the push lands, and the client never hears.
fn drop_next_push(lie: &Arc<Mutex<Lie>>) {
  let once = Arc::new(std::sync::atomic::AtomicBool::new(false));
  *lie.lock().unwrap() = Box::new(move |method, path, status, _| {
    let push = method == "POST" && path.contains("/push/") && status == 200;
    (push && !once.swap(true, std::sync::atomic::Ordering::SeqCst)).then(|| (502, Vec::new()))
  });
}

/// Found by the model in `formal/sync`: what a workspace does after a push of its own landed
/// without it hearing so. Going back past that push, or amending what it carried, made the next
/// sync a conflict between two versions of this workspace's own; amending a commit that is on
/// the ref did the same with no lost answer at all.
#[test]
fn after_a_push_that_landed_unheard_nothing_goes_back_past_it() {
  let Some((dir, real)) = setup("unheard") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &url);
  ok(&dir, "for i in $(seq 1 20); do echo \"line $i\"; done > a/f && $NV commit a f >/dev/null && $NV push a >/dev/null");
  let line1 = |to: &str| format!("sed -i.orig '1s/.*/{to}/' a/f && rm a/f.orig");
  let conflict_free = |dir: &Path, what: &str| {
    let (code, said) = code_of(dir, "$NV sync a 2>&1");
    assert_eq!(code, 0, "{what}: {said}");
    assert!(!ok(dir, "cat a/f").contains("<<<<<<<"), "{what}: {said}");
  };
  for (what, back) in [
    ("restore pushed", "$NV restore a pushed"),
    ("restore before-sync", "$NV restore a before-sync"),
    ("amend", "cd a && $NV git commit -q -a --amend -m again"),
  ] {
    ok(&dir, "$NV sync a >/dev/null");
    if what == "restore before-sync" {
      // Something to undo: a sync that brought a commit of another writer's.
      ok(&dir, "rm -rf b && true");
      workspace(&dir, "b", &real);
      ok(&dir, "echo b > b/other && $NV commit b other >/dev/null && $NV push b >/dev/null");
      ok(&dir, &format!("{} && $NV commit a mine >/dev/null && $NV sync a >/dev/null", line1(&format!("{what} first"))));
    } else {
      ok(&dir, &format!("{} && $NV commit a mine >/dev/null", line1(&format!("{what} first"))));
    }
    drop_next_push(&lie);
    let (code, said) = code_of(&dir, "$NV push a 2>&1");
    assert_ne!(code, 0, "{what}: the answer was lost: {said}");
    *lie.lock().unwrap() = honest();
    // Going back past a push that may have landed is refused until the workspace knows.
    let (code, said) = code_of(&dir, &format!("{} && {back} 2>&1", line1(&format!("{what} second"))));
    assert_ne!(code, 0, "{what}: {said}");
    assert!(said.contains("may have landed"), "{what}: {said}");
    conflict_free(&dir, what);
    assert_eq!(ok(&dir, "head -1 a/f"), format!("{what} second"), "{what}: the edit made since is kept");
    ok(&dir, "$NV commit a second >/dev/null && $NV push a >/dev/null");
  }
  // A commit that is on the ref is not amended: the ref only goes forward.
  ok(&dir, &format!("{} && $NV commit a pushed >/dev/null && $NV push a >/dev/null", line1("pushed")));
  let (code, said) = code_of(&dir, &format!("{} && cd a && $NV git commit -q -a --amend -m amended 2>&1", line1("amended")));
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("cannot amend"), "{said}");
  conflict_free(&dir, "after a refused amend");
  assert_eq!(ok(&dir, "head -1 a/f"), "amended");
}

/// A push the server merged (`merge=union`) whose answer was lost: the next sync knows the
/// commit on the ref for the workspace's own though its list is not what was sent, takes the
/// merged list as it is, and makes nothing of it twice.
#[test]
fn a_push_the_server_merged_and_whose_answer_was_lost_is_known_as_ones_own() {
  let Some((dir, real)) = setup("union-unheard") else { return };
  ok(&dir, "cd seed && printf 'start\\n' > list && printf 'list merge=union\\n' > .gitattributes && git add . && git commit -qm union");
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  workspace(&dir, "b", &url);
  ok(&dir, "echo a >> a/list && $NV commit a 'a adds' >/dev/null && $NV push a >/dev/null");
  ok(&dir, "echo b >> b/list && $NV commit b 'b adds' >/dev/null");
  drop_next_push(&lie);
  let (code, said) = code_of(&dir, "$NV push b 2>&1");
  assert_ne!(code, 0, "the answer was lost: {said}");
  *lie.lock().unwrap() = honest();
  let (code, said) = code_of(&dir, "$NV sync b 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "cat b/list"), "start\nb\na", "{said}");
  assert!(ok(&dir, "$NV pending b").starts_with("nothing committed here that is not pushed"), "{said}");
  ok(&dir, "$NV sync a >/dev/null");
  assert_eq!(ok(&dir, "cat a/list"), "start\nb\na");
}

/// Found by the seventh pass of the thirteenth round (the reviewer of the server): after a push
/// not heard back from, the next push asks where the workspace stands. One lying answer to
/// `locate` was saved as where the workspace saw the ref: the workspace's own newest commit,
/// never pushed (A), or the push not heard back from as landed when the server had refused it
/// (B). From then on, against an honest server, every push, sync and fetch refused, and the
/// commits never reached the ref. An answer to `locate` is checked against the ref's own
/// history; one it does not hold is refused, and nothing of it is saved.
#[test]
fn a_lying_answer_to_locate_is_not_taken() {
  // A-log (the eighth pass): the log agrees with the lie, as a server lying about one can.
  for case in ["A", "B", "A-log"] {
    // A repository's name is lowercase (the thirtieth round).
    let Some((dir, real)) = setup(&format!("locate-{}", case.to_lowercase())) else { return };
    let lie = Arc::new(Mutex::new(honest()));
    let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
    let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
    workspace(&dir, "a", &url);
    ok(&dir, "printf 'one\\ntwo\\n' > a/f && $NV commit a b >/dev/null && $NV push a >/dev/null");
    if case == "B" {
      // Another writer changes the same line first: the push of c is refused, and its answer lost.
      workspace(&dir, "o", &real);
      ok(&dir, "printf 'ONE\\ntwo\\n' > o/f && $NV commit o other >/dev/null && $NV push o >/dev/null");
    }
    ok(&dir, "printf 'one-c\\ntwo\\n' > a/f && $NV commit a c >/dev/null");
    drop_next_push(&lie);
    let (code, said) = code_of(&dir, "$NV push a 2>&1");
    assert_ne!(code, 0, "{case}: the answer was lost: {said}");
    ok(&dir, "printf 'one-c\\ntwo-d\\n' > a/f && $NV commit a d >/dev/null");
    // The lie: for A, the first commit asked about (the newest, never pushed), one position on
    // from what the server found; for B, the second (the push it refused), likewise.
    let pick = if case == "B" { 1 } else { 0 };
    let told: Arc<Mutex<Option<(String, u64)>>> = Arc::new(Mutex::new(None));
    let agree = case == "A-log";
    *lie.lock().unwrap() = Box::new(move |method, path, status, body| {
      if agree && method == "GET" && path.contains("/log/") {
        let (id, seq) = told.lock().unwrap().clone()?;
        return Some((200, serde_json::json!([{ "seq": seq, "id": id }]).to_string().into_bytes()));
      }
      if method != "POST" || !path.contains("/locate/") || status != 200 {
        return None;
      }
      let asked = REQUEST.with(|asked| asked.borrow().clone());
      let id = hex(asked.get(pick * 32..pick * 32 + 32)?);
      let answer: serde_json::Value = serde_json::from_slice(body).ok()?;
      let seq = answer["seq"].as_u64()? + 1;
      *told.lock().unwrap() = Some((id.clone(), seq));
      Some((200, serde_json::json!({ "id": id, "seq": seq }).to_string().into_bytes()))
    });
    let (code, said) = code_of(&dir, "$NV push a 2>&1");
    *lie.lock().unwrap() = honest();
    assert_ne!(code, 0, "{case}: the lie was taken: {said}");
    // Honest again: the workspace is heard, and every line reaches the ref.
    let (code, said) = code_of(&dir, "$NV sync a 2>&1; $NV push a 2>&1");
    assert!(!said.contains("only goes forward") && !said.contains("never was at"), "{case}: {said} ({code})");
    if case == "B" {
      // The other writer's line met this one's: settled, then pushed.
      ok(&dir, "printf 'one-c\\ntwo-d\\n' > a/f && $NV commit a >/dev/null");
    }
    let (code, said) = code_of(&dir, "$NV push a 2>&1");
    assert_eq!(code, 0, "{case}: {said}");
    workspace(&dir, "check", &real);
    assert_eq!(ok(&dir, "cat check/f"), "one-c\ntwo-d", "{case}");
  }
}

/// Found by a review of mizchi/newvcs#86 (CodeRabbit): a commit of the workspace's own that no
/// push of it carried was taken as where it stood on the ref when the repository had it, from
/// any ref. A fork had pushed it to another ref, and answers to `locate` and `log` that agreed
/// named it on this one: it was saved as where the workspace stood and the note of the push not
/// heard back from was removed; the sync after refused the ref's true tip, which does not have it
/// behind it, and pushes and syncs were refused until `nv remote` was run again. The commit is
/// held to this ref's own history, from the ref's tip back to it.
#[test]
fn a_commit_a_fork_pushed_to_another_ref_is_not_where_the_workspace_stands() {
  let Some((dir, real)) = setup("fork-other-ref") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &url);
  // A: a push of it lands, and its answer is lost.
  ok(&dir, "echo a > a/fa && $NV commit a A >/dev/null");
  drop_next_push(&lie);
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_ne!(code, 0, "the answer was lost: {said}");
  *lie.lock().unwrap() = honest();
  // B: made after, and pushed by a fork to another ref of the same repository.
  ok(&dir, "echo b > a/fb && $NV commit a B >/dev/null");
  ok(&dir, &format!("$NV fork a f >/dev/null 2>&1 && $NV remote f {real} other >/dev/null && $NV push f >/dev/null"));
  let state = |dir: &Path| {
    let workspace = std::fs::read_to_string(dir.join("a/.nv/workspace")).unwrap();
    let placed: Vec<String> = workspace.lines().filter(|l| l.starts_with("pushed ") || l.starts_with("seq ")).map(str::to_string).collect();
    (placed, std::fs::read_to_string(dir.join("a/.nv/pushing")).ok())
  };
  let before = state(&dir);
  assert!(before.1.is_some(), "the push not heard back from is noted");
  // The lie: B, the newest commit asked about, one position on from what the server found, and
  // the log agrees.
  let told: Arc<Mutex<Option<(String, u64)>>> = Arc::new(Mutex::new(None));
  *lie.lock().unwrap() = Box::new(move |method, path, status, body| {
    if method == "GET" && path.contains("/log/main") {
      let (id, seq) = told.lock().unwrap().clone()?;
      return Some((200, serde_json::json!([{ "seq": seq, "id": id }]).to_string().into_bytes()));
    }
    if method != "POST" || !path.contains("/locate/main") || status != 200 {
      return None;
    }
    let asked = REQUEST.with(|asked| asked.borrow().clone());
    let id = hex(asked.get(..32)?);
    let answer: serde_json::Value = serde_json::from_slice(body).ok()?;
    let seq = answer["seq"].as_u64()? + 1;
    *told.lock().unwrap() = Some((id.clone(), seq));
    Some((200, serde_json::json!({ "id": id, "seq": seq }).to_string().into_bytes()))
  });
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  *lie.lock().unwrap() = honest();
  assert_ne!(code, 0, "the lie was taken: {said}");
  assert_eq!(state(&dir), before, "where the workspace stands, and the note, are as they were: {said}");
  assert!(said.contains("not taken, and nothing was touched"), "{said}");
  // Honest again: the workspace hears back from its push, and B reaches the ref after A.
  let (code, said) = code_of(&dir, "$NV sync a 2>&1 && $NV push a 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!dir.join("a/.nv/pushing").exists(), "{said}");
  workspace(&dir, "check", &real);
  assert_eq!(ok(&dir, "cat check/fa check/fb && $NV git -C check log --format=%s"), "a\nb\nB\nA\nseed", "each commit once");
}

/// The frames of an answer, and frames made into an answer.
fn frames_of(mut bytes: &[u8]) -> Vec<Vec<u8>> {
  let mut out = Vec::new();
  while bytes.len() >= 4 {
    let len = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
    out.push(bytes[4..4 + len].to_vec());
    bytes = &bytes[4 + len..];
  }
  out
}

fn framed(parts: &[Vec<u8>]) -> Vec<u8> {
  parts.iter().flat_map(|part| [(part.len() as u32).to_le_bytes().to_vec(), part.clone()].concat()).collect()
}

/// What a lie makes of a content's name and bytes, given what the content really is.
type How = fn(&[u8], &[u8], &[u8]) -> (Vec<u8>, Vec<u8>);

/// A content's name as a server gives it before a frame: its id, and how many bytes the frame holds.
fn said_to_hold(name: &[u8], raw: u32) -> Vec<u8> {
  [&name[..32], &raw.to_le_bytes()[..]].concat()
}

/// mizchi/newvcs#30: a server may hand a content over as a zstd frame and say how many bytes it
/// holds. Nothing of that is believed: not the size, not that it is a frame, not that what it
/// holds is the content asked for.
#[test]
fn a_content_handed_over_compressed_is_held_to_what_was_said_of_it() {
  let Some((dir, real)) = setup("frames") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  ok(&dir, "seq 1 20000 > a/numbers.txt && $NV commit a numbers >/dev/null && $NV push a >/dev/null");
  let wanted = std::fs::read(dir.join("a/numbers.txt")).unwrap();

  // What the server would hand over, with the one content's name and frame changed by `how`.
  let lying_frames = |how: How| -> Lie {
    let wanted = wanted.clone();
    Box::new(move |method, path, status, body| {
      // Asked for, or handed over with the commits that name it.
      let fetched = method == "POST" && path.contains("/fetch/objects");
      let inlined = method == "GET" && path.contains("/since/") && path.contains("inline=") && frames_of(body).len() == 3;
      ((fetched || inlined) && status == 200).then(|| {
        let mut parts = frames_of(body);
        assert_eq!(parts.len(), 3, "the head, and the one content's name and bytes");
        assert_eq!(parts[1].len(), 36, "the server hands the content over as a frame");
        let (name, bytes) = how(&parts[1], &parts[2], &wanted);
        (parts[1], parts[2]) = (name, bytes);
        (200, framed(&parts))
      })
    })
  };
  let cases: [(&str, How, &str); 6] = [
    (
      "said to hold more than a content sent compressed may",
      |name, bytes, _| (said_to_hold(name, (16 << 20) + 1), bytes.to_vec()),
      "16 MB",
    ),
    ("said to hold a byte more", |name, bytes, wanted| (said_to_hold(name, wanted.len() as u32 + 1), bytes.to_vec()), "not the zstd frame"),
    ("said to hold a byte less", |name, bytes, wanted| (said_to_hold(name, wanted.len() as u32 - 1), bytes.to_vec()), "not the zstd frame"),
    (
      "eight megabytes of nothing, said to be the file",
      |name, _, wanted| (said_to_hold(name, wanted.len() as u32), zstd::bulk::compress(&vec![0u8; 8 << 20], 3).unwrap()),
      "not the zstd frame",
    ),
    ("no frame at all", |name, _, wanted| (said_to_hold(name, wanted.len() as u32), b"not a frame".to_vec()), "not the zstd frame"),
    ("a name that is no name", |name, bytes, _| (name[..35].to_vec(), bytes.to_vec()), "names a content"),
  ];
  for (i, (what, how, why)) in cases.into_iter().enumerate() {
    let b = format!("b{i}");
    ok(&dir, &format!("$NV import seed st-{b} >/dev/null && $NV checkout st-{b} HEAD {b} >/dev/null && $NV remote {b} {url} main"));
    *lie.lock().unwrap() = lying_frames(how);
    let (code, said) = code_of(&dir, &format!("$NV sync {b} 2>&1"));
    assert_eq!(code, 2, "{what}: {said}");
    assert!(said.contains(why), "{what}: {said}");
    assert!(!dir.join(&b).join("numbers.txt").exists(), "{what}: nothing was written");
    // And with a server that says what is so, the same workspace has the file.
    *lie.lock().unwrap() = honest();
    ok(&dir, &format!("$NV sync {b} >/dev/null"));
    assert_eq!(std::fs::read(dir.join(&b).join("numbers.txt")).unwrap(), wanted, "{what}");
  }
  // A frame of some other content, of the size it says: it is that other content, under its own
  // name, and not the file that was asked for.
  ok(&dir, &format!("$NV import seed st-c >/dev/null && $NV checkout st-c HEAD c >/dev/null && $NV remote c {url} main"));
  *lie.lock().unwrap() = lying_frames(|name, _, wanted| {
    let other = vec![b'x'; wanted.len()];
    ([&name[..32], &(other.len() as u32).to_le_bytes()[..]].concat(), zstd::bulk::compress(&other, 3).unwrap())
  });
  let (code, said) = code_of(&dir, "$NV sync c 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(!dir.join("c/numbers.txt").exists(), "{said}");
}

/// Contents handed over with the commits in the answer to `since` are taken only as what a
/// commit of that answer names, and only under the id they hash to: bytes said to be a file and
/// not that file are not it, and the file is asked for; bytes no commit names are not kept.
#[test]
fn contents_handed_over_with_commits_are_only_what_the_commits_name() {
  let Some((dir, real)) = setup("inline") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  ok(&dir, "seq 1 20000 > a/numbers.txt && $NV commit a numbers >/dev/null && $NV push a >/dev/null");
  let wanted = std::fs::read(dir.join("a/numbers.txt")).unwrap();
  let junk: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
  let junk_id = object_id(Kind::Blob, &junk);
  // What the store keeps of contents is in its segment; beside it are copies of files to clone.
  let store_bytes = |name: &str| std::fs::metadata(dir.join(name).join("objects.seg")).unwrap().len();
  // The file's bytes changed for others of the same size, under its name; and beside it, a
  // content of its own name that no commit names.
  *lie.lock().unwrap() = Box::new(move |method, path, status, body| {
    (method == "GET" && path.contains("/since/") && path.contains("inline=") && status == 200 && frames_of(body).len() == 3).then(|| {
      let mut parts = frames_of(body);
      parts[1].truncate(32);
      parts[2] = vec![b'x'; 300_000];
      parts.push(junk_id.to_vec());
      parts.push(junk.clone());
      (200, framed(&parts))
    })
  });
  ok(&dir, &format!("$NV import seed st-b >/dev/null && $NV checkout st-b HEAD b >/dev/null && $NV remote b {url} main"));
  let before = store_bytes("st-b");
  let said = ok(&dir, "NV_TRACE_HTTP=1 $NV sync b 2>&1");
  assert_eq!(std::fs::read(dir.join("b/numbers.txt")).unwrap(), wanted, "{said}");
  assert!(said.contains("/fetch/objects"), "the file is asked for: {said}");
  assert!(store_bytes("st-b") < before + 100_000, "neither the lie nor the junk is kept: {said}");
}

/// Round 20: a server took a `.gitmodules` whose submodule `url` is an option (the way
/// submodules were once made to run commands), and every client wrote it, and exported it to
/// Git. A client holds what a server hands it to what Git's fsck holds it to, before it writes.
#[test]
fn a_gitmodules_git_refuses_is_refused_at_a_sync_and_nothing_is_written() {
  let Some((dir, real)) = setup("modules") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let base = real.split("/t/").next().unwrap().to_string();
  let through = lying(base, lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  workspace(&dir, "b", &url);
  let (at, seq) = tip(&real);
  let content = b"[submodule \"x\"]\n\tpath = x\n\turl = --upload-pack=touch${IFS}pwned\n".to_vec();
  let parent: Id = newvcs::unhex(&at).unwrap().try_into().unwrap();
  let commit = Commit {
    parents: vec![parent],
    rest: b"author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nmodules\n".to_vec(),
    changes: vec![(b".gitmodules".to_vec(), Some(Entry { mode: 0o100644, id: object_id(Kind::Blob, &content) }))],
  };
  let bytes = commit.encode();
  let id = hex(&object_id(Kind::Commit, &bytes));
  let answer = framed(&[b"{}".to_vec(), object_id(Kind::Blob, &content).to_vec(), content]);
  *lie.lock().unwrap() = Box::new(move |method, path, _, _| {
    if method == "GET" && path.contains("/since/") {
      let step = serde_json::json!({ "seq": seq + 1, "id": id, "bytes": hex(&bytes) });
      return Some((200, serde_json::to_vec(&serde_json::json!({ "tip": id, "seq": seq + 1, "since": [step] })).unwrap()));
    }
    if method == "GET" && path.ends_with("/refs/main") {
      return Some((200, serde_json::to_vec(&serde_json::json!({ "tip": id, "seq": seq + 1 })).unwrap()));
    }
    if method == "POST" && path.contains("/fetch/objects") {
      return Some((200, answer.clone()));
    }
    None
  });
  let (code, said) = code_of(&dir, "$NV sync b 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("fsck") && said.contains(".gitmodules"), "{said}");
  assert!(!dir.join("b/.gitmodules").exists());
  ok(&dir, "echo more >> b/README && $NV commit b more >/dev/null");
}

/// Twenty-second round (many writers): one answer of 503 from a server that is busy, to the
/// question where the ref is or where the workspace stands on it, was said as "the ref's history
/// does not reach any commit of this workspace", with a clone into a new workspace for advice.
/// A server that did not answer is said to have not answered, and the next try goes on.
#[test]
fn a_server_that_did_not_answer_where_the_ref_is_is_not_taken_for_another_history() {
  let Some((dir, real)) = setup("busy-place") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let repo = real.split("/t/").nth(1).unwrap().to_string();
  let url = format!("{through}/t/{repo}");
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  for (asked, what) in [("GET", "refs"), ("POST", "locate")] {
    let ws = format!("b-{what}");
    ok(&dir, &format!("$NV import seed st-{ws} >/dev/null && $NV checkout st-{ws} HEAD {ws} >/dev/null && $NV remote {ws} {url} main"));
    ok(&dir, &format!("echo mine > {ws}/mine-{what} && $NV commit {ws} mine >/dev/null"));
    UNSENT.lock().unwrap().push((format!("{asked} /t/{repo}/{what}/"), 503));
    let (code, said) = code_of(&dir, &format!("$NV push {ws} 2>&1"));
    assert_ne!(code, 0, "{what}: {said}");
    assert!(said.contains("503"), "{what}: {said}");
    assert!(!said.contains("does not reach") && !said.contains("nv clone"), "{what}: {said}");
    ok(&dir, &format!("$NV push {ws} >/dev/null"));
    assert_eq!(ok(&dir, &format!("cat {ws}/k1")), "1");
  }
}

/// Twenty-second round (many writers): a push answered 503, never passed on, printed "the
/// server's answer is not JSON"; the next push landed it, and said it had not been heard back
/// from and that there was nothing to push.
#[test]
fn a_push_the_server_was_too_busy_to_take_is_said_so_and_pushed_by_the_next() {
  let Some((dir, real)) = setup("busy-push") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let repo = real.split("/t/").nth(1).unwrap().to_string();
  let url = format!("{through}/t/{repo}");
  workspace(&dir, "a", &url);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null");
  UNSENT.lock().unwrap().push((format!("POST /t/{repo}/push/"), 503));
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("503") && !said.contains("not JSON"), "{said}");
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("nothing to push") && !said.contains("not heard back"), "{said}");
  assert!(ok(&dir, "$NV pending a").starts_with("nothing committed here that is not pushed"), "{said}");
  workspace(&dir, "c", &real);
  assert_eq!(ok(&dir, "cat c/k1"), "1");
}

/// Thirty-first round: a write of a large file the server could not take now (503, its storage
/// failed) was said as "the server refused a large file". A server that did not answer is said to
/// have not answered, nothing was pushed, and the same push again sends it.
#[test]
fn a_large_file_the_server_could_not_take_now_is_not_said_refused() {
  let Some((dir, real)) = setup("busy-large") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let repo = real.split("/t/").nth(1).unwrap().to_string();
  let url = format!("{through}/t/{repo}");
  workspace(&dir, "a", &url);
  ok(&dir, "head -c 1500000 /dev/urandom > a/big && $NV commit a big >/dev/null");
  UNSENT.lock().unwrap().push((format!("PUT /t/{repo}/objects/"), 503));
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("503") && !said.contains("refused"), "{said}");
  assert!(said.contains("again"), "{said}");
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_eq!(code, 0, "{said}");
  workspace(&dir, "c", &real);
  assert_eq!(ok(&dir, "cmp a/big c/big && echo same"), "same");
}

/// Twenty-third round (many writers): after a push answered 503, the next push asks where the
/// workspace stands; a 503 to its `log` question, which holds the answer to `locate` to the ref's
/// own history, was said as "the ref's own history does not hold" the workspace's commit. A server
/// that did not answer is said to have not answered, and the next push goes on.
#[test]
fn a_server_too_busy_to_list_its_history_is_not_taken_for_one_that_lied() {
  let Some((dir, real)) = setup("busy-log") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let repo = real.split("/t/").nth(1).unwrap().to_string();
  let url = format!("{through}/t/{repo}");
  ok(
    &dir,
    &format!(
      "$NV git init -q -b main a && echo 0 > a/k0 && $NV commit a init >/dev/null && $NV remote a {real} main >/dev/null && $NV push a >/dev/null 2>&1"
    ),
  );
  ok(&dir, &format!("$NV clone {url} main b >/dev/null 2>&1 && echo 1 > b/k1 && $NV commit b k1 >/dev/null"));
  UNSENT.lock().unwrap().push((format!("POST /t/{repo}/push/"), 503));
  let (code, said) = code_of(&dir, "$NV push b 2>&1");
  assert_ne!(code, 0, "{said}");
  UNSENT.lock().unwrap().push((format!("GET /t/{repo}/log/"), 503));
  let (code, said) = code_of(&dir, "$NV push b 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("503") && !said.contains("does not hold"), "{said}");
  // The push that sends it again says it pushed it, not that there was nothing to push.
  let (code, said) = code_of(&dir, "$NV push b 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("nothing to push") && said.contains("pushed 1 commit"), "{said}");
  ok(&dir, &format!("$NV clone {url} main c >/dev/null 2>&1"));
  assert_eq!(ok(&dir, "cat c/k1"), "1");
}

/// The twenty-seventh round: a sync whose request for a linked directory's trees was cut kept the
/// commits that named them, and every sync after it, of every workspace on that store, was refused
/// over a tree "not in the store", said to be a path too long, until the link changed on the ref.
#[test]
fn a_sync_whose_trees_did_not_come_asks_for_them_again() {
  let Some((dir, real)) = setup("trees-cut") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let repo = real.split("/t/").nth(1).unwrap().to_string();
  let url = format!("{through}/t/{repo}");
  workspace(&dir, "a", &real);
  workspace(&dir, "b", &url);
  ok(
    &dir,
    "$NV checkout st-a HEAD l >/dev/null && mkdir -p l/src && echo lib > l/src/g && $NV commit l lib >/dev/null && $NV name st-a /t/lib $(sed -n 's/^head *//p' l/.nv/workspace) && $NV link a vendor /t/lib src && $NV commit a 'link vendor' >/dev/null && $NV push a >/dev/null",
  );
  UNSENT.lock().unwrap().push((format!("POST /t/{repo}/fetch/trees"), 503));
  let (code, said) = code_of(&dir, "$NV sync b 2>&1");
  assert!(code != 0 && said.contains("503"), "{said}");
  let (code, said) = code_of(&dir, "$NV sync b 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "cat b/vendor/g"), "lib");
}

/// The twenty-seventh round: after a push whose answer was lost, the next push, of a commit that
/// clashed with the ref, said "pushed 1 commit" of the one the lost push had landed, and named it
/// among the commits of others the new one was put on.
#[test]
fn a_push_after_one_unheard_says_what_it_found_and_what_it_pushed() {
  let Some((dir, real)) = setup("unheard-clash") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &url);
  ok(&dir, "for i in 1 2 3 4 5 6; do echo \"line $i\"; done > a/s && $NV commit a s >/dev/null && $NV push a >/dev/null");
  workspace(&dir, "c", &real);
  ok(&dir, "echo c1 > c/c && $NV commit c 'c1 by C' >/dev/null && $NV push c >/dev/null");
  ok(&dir, "echo a1 > a/a && $NV commit a 'a1 by A' >/dev/null");
  drop_next_push(&lie);
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_ne!(code, 0, "the answer was lost: {said}");
  *lie.lock().unwrap() = honest();
  ok(&dir, "sed -i.orig 's/line 3/line 3 by C/' c/s && rm c/s.orig && $NV commit c 'c2 by C' >/dev/null && $NV push c >/dev/null");
  ok(&dir, "sed -i.orig 's/line 3/line 3 by A/' a/s && rm a/s.orig && echo a2 >> a/a && $NV commit a 'a2 by A' >/dev/null");
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("1 commit already on the ref") && !said.contains("pushed 1 commit"), "{said}");
  assert!(said.contains("c2 by C") && !said.contains("a1 by A;") && !said.contains("; a1 by A"), "{said}");
}

/// Eighty-sixth round (many writers): a push to begin a ref, not heard back from, sent again
/// after the push had found the ref not there; another writer began the ref meanwhile, and the
/// sending landed on that writer's commit. The push said it had been sent again and not settled,
/// nothing more sent; and the push after counted the commit among those it pushed.
#[test]
fn a_push_to_begin_a_ref_that_lands_on_anothers_beginning_is_settled() {
  let Some((dir, real)) = setup("begin-landed-apart") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &url);
  workspace(&dir, "b", &real);
  ok(&dir, "$NV push a >/dev/null 2>&1; true");
  ok(&dir, &format!("$NV remote a {url} feat >/dev/null 2>&1 && $NV remote b {real} feat >/dev/null 2>&1"));
  ok(&dir, "echo F1 > a/f1 && $NV commit a F1 >/dev/null && (NV_DIE_AT=push-noted $NV push a >/dev/null 2>&1; true)");
  ok(&dir, "echo G1 > a/g1 && $NV commit a G1 >/dev/null && echo B1 > b/b1 && $NV commit b B1 >/dev/null");
  // B begins the ref once A has found it not there, before A sends anything.
  let once = Arc::new(std::sync::atomic::AtomicBool::new(false));
  let (first, at) = (once.clone(), dir.clone());
  *lie.lock().unwrap() = Box::new(move |method, path, status, _| {
    if method == "GET" && path.contains("/refs/feat") && status == 404 && !first.swap(true, std::sync::atomic::Ordering::SeqCst) {
      ok(&at, "$NV push b >/dev/null");
    }
    None
  });
  let (code, pushed) = code_of(&dir, "$NV push a 2>&1");
  *lie.lock().unwrap() = honest();
  assert!(once.load(std::sync::atomic::Ordering::SeqCst), "{pushed}");
  assert!(!pushed.contains("not settled"), "{pushed}");
  let (again_code, again) = code_of(&dir, "$NV push a 2>&1");
  assert_eq!((code, again_code), (0, 0), "{pushed}\n---\n{again}");
  assert!(again.contains("nothing to push"), "{pushed}\n---\n{again}");
  let log = ok(&dir, &format!("$NV clone {real} feat o >/dev/null 2>&1 && cd o && $NV git log --format=%s | tr '\\n' ';'"));
  assert_eq!(log.trim(), "G1;F1;B1;seed;", "{pushed}\n---\n{again}");
}

/// Thirtieth round (many writers): an answer cut short on its way, or garbled, was said as "the
/// server's answer is not JSON". It is no answer, as a 502 is: a push may have landed or not, and
/// the next push asks which and sends nothing twice; a sync took nothing from it, and the next
/// one asks again.
#[test]
fn an_answer_cut_short_is_no_answer() {
  let Some((dir, real)) = setup("cut-answer") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  let cut_next = |lie: &Arc<Mutex<Lie>>, what: &'static str| {
    let once = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *lie.lock().unwrap() = Box::new(move |_, path, status, body| {
      let hit = path.contains(what) && status == 200 && body.len() > 2;
      (hit && !once.swap(true, std::sync::atomic::Ordering::SeqCst)).then(|| (200, body[..body.len() / 2].to_vec()))
    });
  };
  workspace(&dir, "a", &url);
  workspace(&dir, "b", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null");
  cut_next(&lie, "/push/");
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("may have landed") && !said.contains("not JSON"), "{said}");
  *lie.lock().unwrap() = honest();
  let (code, said) = code_of(&dir, "$NV push a 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(ok(&dir, "$NV pending a").starts_with("nothing committed here that is not pushed"), "{said}");
  // A sync whose answer was cut takes nothing, and the next one takes it all.
  ok(&dir, "$NV sync b >/dev/null && echo 2 > b/k2 && $NV commit b k2 >/dev/null && $NV push b >/dev/null");
  cut_next(&lie, "/since");
  let (code, said) = code_of(&dir, "$NV sync a 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(!said.contains("not JSON") && said.contains("again"), "{said}");
  assert!(!dir.join("a/k2").exists(), "{said}");
  *lie.lock().unwrap() = honest();
  let (code, said) = code_of(&dir, "$NV sync a 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "cat a/k2"), "2");
}

/// A sync cut short once it had noted what it would write, finished by the next sync or push with
/// a file left with both versions; the question of how far the ref has gone on since, asked only
/// to say so, answered with something that is no answer. The arrival is finished and its note
/// gone all the same, and what it wrote and left is said, as without the question (a review of the
/// thirty-second round's pull request: only the failed question was said).
#[test]
fn a_finished_arrival_is_said_when_the_question_after_it_fails() {
  for command in ["sync", "push"] {
    let Some((dir, real)) = setup(&format!("finished-then-{command}")) else { return };
    let lie = Arc::new(Mutex::new(honest()));
    let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
    let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
    workspace(&dir, "a", &real);
    workspace(&dir, "b", &url);
    ok(&dir, "echo b > b/README && $NV commit b 'b changes README' >/dev/null");
    ok(&dir, "echo a > a/README && echo a > a/other && $NV commit a 'a changes README' >/dev/null && $NV push a >/dev/null");
    let (code, said) = code_of(&dir, "NV_DIE_AT=arrive-noted $NV sync b 2>&1");
    assert_eq!(code, 137, "{command}: {said}");
    // The question asked once the arrival is finished: where the ref is, answered cut short.
    let once = Arc::new(std::sync::atomic::AtomicBool::new(false));
    *lie.lock().unwrap() = Box::new(move |method, path, status, body| {
      let hit = method == "GET" && path.ends_with("/refs/main") && status == 200 && body.len() > 2;
      (hit && !once.swap(true, std::sync::atomic::Ordering::SeqCst)).then(|| (200, body[..body.len() / 2].to_vec()))
    });
    let (code, said) = code_of(&dir, &format!("$NV {command} b 2>&1"));
    *lie.lock().unwrap() = honest();
    assert_eq!(code, 1, "{command}: {said}");
    assert!(said.contains("both sides changed the same lines of: README"), "{command}: {said}");
    assert_eq!(ok(&dir, "cat b/other"), "a", "{command}: the arrival was finished");
    assert!(!dir.join("b/.nv/arriving").exists(), "{command}: {said}");
  }
}

/// A push to begin the ref, with the history imported from Git ahead of the workspace's commit,
/// not heard back from, and the ref begun since by another on the first commit of that history.
/// Sent again, it leaves out the history the server says the ref has; refused then as standing on
/// a commit the ref has not, it is not the push as it was sent that was refused, and the note
/// that it may have landed stays (a review of the thirty-second round's pull request: it went).
#[test]
fn a_push_sent_again_without_its_history_and_refused_on_its_base_is_still_unheard() {
  let Some((dir, real)) = setup("resend-base") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  ok(
    &dir,
    "cd seed && echo h1 > h1 && git add h1 && git commit -qm h1 && cd .. && git clone -q seed seed0 && git -C seed0 reset -q --hard HEAD~1",
  );
  ok(&dir, &format!("$NV git clone -q seed w && $NV remote w {url} main && cd w && echo c > c && $NV commit . c >/dev/null"));
  let (code, said) = code_of(&dir, "cd w && NV_DIE_AT=push-noted $NV push . 2>&1");
  assert_eq!(code, 137, "{said}");
  ok(&dir, &format!("$NV git clone -q seed0 o && $NV remote o {real} main && $NV push o >/dev/null"));
  // The lie: the ref has h1, the commit the push sent again without its history stands on.
  *lie.lock().unwrap() = Box::new(|method, path, status, _| {
    let asked = REQUEST.with(|asked| asked.borrow().clone());
    (method == "POST" && path.contains("/locate/") && status == 404 && asked.len() == 32)
      .then(|| (200, serde_json::json!({ "id": hex(&asked), "seq": 1 }).to_string().into_bytes()))
  });
  let (code, said) = code_of(&dir, "cd w && NV_DIE_AT=push-asked-again $NV push . 2>&1");
  assert_eq!(code, 137, "{said}");
  assert!(dir.join("w/.nv/pushing").exists(), "the push as it was sent may still have landed: {said}");
  *lie.lock().unwrap() = honest();
  let (code, said) = code_of(&dir, "cd w && $NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "$NV sync o >/dev/null && cd o && $NV git log --format=%s"), "c\nh1\nseed");
}

/// A server that lies about issues and pull requests (`nv issue`, `nv pr`), from the third review
/// of the pull request that added them: a refusal's text reaches the terminal as it was sent, a
/// listing that never moves on never ends, and a head that is no commit makes `nv pr review` fall
/// over after it has written a review of it.
#[test]
fn issues_and_pull_requests_hold_a_lying_server_to_what_it_may_say() {
  let Some((dir, real)) = setup("comm-lies") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());

  // A refusal, by a rule or of the key, is shown without what a terminal takes for a command.
  for refusal in [r#"{"error":"no\u001b[2J\rway","rule":"comm"}"#, r#"{"error":"no\u001b[2J\rway"}"#] {
    for status in [401u16, 403] {
      *lie.lock().unwrap() =
        Box::new(move |_, path: &str, _, _| path.contains("/comm/comm?").then(|| (status, refusal.as_bytes().to_vec())));
      let (code, said) = code_of(&dir, &format!("$NV issue show {url} 1"));
      assert_eq!(code, 2, "{status} {refusal}: {said}");
      assert!(said.contains("no[2Jway"), "{status} {refusal}: {said:?}");
      assert!(!said.contains(['\u{1b}', '\r']), "{status} {refusal}: {said:?}");
    }
  }

  // A listing that says there is more after a page that does not move past where it started.
  *lie.lock().unwrap() = Box::new(|_, path: &str, _, _| {
    path.contains("/comm/comm?kind=issue").then(|| {
      let page = r#"{"items":[{"number":1,"kind":"issue","state":"open","title":"t","labels":[],"comments":0}],"more":true}"#;
      (200, page.as_bytes().to_vec())
    })
  });
  let (code, said) = code_of(&dir, &format!("timeout 60 $NV issue list {url}"));
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("did not move past"), "{said}");

  // A head whose tip is no commit: refused before a review of it is written.
  let pushed = Arc::new(Mutex::new(false));
  let seen = pushed.clone();
  *lie.lock().unwrap() = Box::new(move |method: &str, path: &str, _, _| {
    let item = r#"{"number":1,"kind":"pull","state":"open","title":"t","head":"h","base":"main","labels":[],"comments":0,"files":[]}"#;
    if path.contains("/comm/comm?number=1") {
      Some((200, item.as_bytes().to_vec()))
    } else if path.contains("/refs/h") {
      Some((200, r#"{"tip":"aaaaaaaaaaa\u00e9","seq":1}"#.as_bytes().to_vec()))
    } else if method == "POST" && path.contains("/push/comm") {
      *seen.lock().unwrap() = true;
      Some((200, br#"{"tip":"x","seq":1,"numbers":{}}"#.to_vec()))
    } else {
      None
    }
  });
  let (code, said) = code_of(&dir, &format!("$NV pr review {url} 1 approve"));
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is not a commit"), "{said}");
  assert!(!*pushed.lock().unwrap(), "a review of what is not a commit was sent: {said}");
}

/// On the ref's tip: a side commit and a line commit, and their merge, pushed with the server's
/// own key (`NV_TOKEN`), as following a Git writer pushes them. The side commit's id.
fn push_merge(real: &str) -> String {
  push_merge_keeping(real, true)
}

/// As `push_merge`, the merge taking the side commit's file, or keeping its first parent's tree
/// (`git merge -s ours`), where the side commit's file (`src/side.txt` then) is in no commit of
/// the line.
fn push_merge_keeping(real: &str, theirs: bool) -> String {
  let (at, seq) = tip(real);
  let tip: Id = newvcs::unhex(&at).unwrap().try_into().unwrap();
  let rest = |m: &str| format!("author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\n{m}\n").into_bytes();
  let file = |path: &str, content: &[u8]| (path.as_bytes().to_vec(), Some(Entry { mode: 0o100644, id: object_id(Kind::Blob, content) }));
  let x = Commit { parents: vec![tip], rest: rest("side"), changes: vec![file(if theirs { "side.txt" } else { "src/side.txt" }, b"x\n")] }
    .encode();
  let y = Commit { parents: vec![tip], rest: rest("on the line"), changes: vec![file("line.txt", b"y\n")] }.encode();
  let (x_id, y_id) = (object_id(Kind::Commit, &x), object_id(Kind::Commit, &y));
  let changes = if theirs { vec![file("side.txt", b"x\n")] } else { vec![] };
  let m = Commit { parents: vec![y_id, x_id], rest: rest("merged"), changes }.encode();
  let body = framed(&[x, y, m.clone(), b"x\n".to_vec(), b"y\n".to_vec()]);
  let answer = keyed(ureq::post(&format!("{real}/push/main?after={seq}&commits=3"))).send_bytes(&body);
  assert!(answer.is_ok(), "the merge did not land: {answer:?}");
  hex(&x_id)
}

#[test]
fn a_merge_on_the_ref_is_synced_with_its_side_commits_and_git_names_it_as_the_server_does() {
  let Some((dir, real)) = setup("merge") else { return };
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  push_merge(&real);
  ok(&dir, "$NV sync a >/dev/null");
  assert_eq!(ok(&dir, "cat a/side.txt a/line.txt"), "x\ny");
  // A workspace that comes to the ref from nothing has the same.
  workspace(&dir, "b", &real);
  // Git's clone from the server, and nv's own Git ids of the same commits, every parent named.
  let key = std::env::var("NV_TOKEN").unwrap_or_default();
  ok(&dir, &format!("git -c 'http.extraHeader=Authorization: Bearer {key}' clone -q {real} clone"));
  let git = ok(&dir, "git -C clone log --format='%H %P %s'");
  assert_eq!(git.lines().next().unwrap().split(' ').count(), 4, "the clone's tip is a merge: {git}");
  for ws in ["a", "b"] {
    assert_eq!(ok(&dir, &format!("$NV git -C {ws} log --format='%H %P %s'")), git, "{ws}");
  }
  // A commit on the merge is pushed as any other, and the clone takes it as a fast-forward.
  ok(&dir, "echo 2 > b/k2 && $NV commit b k2 >/dev/null && $NV push b >/dev/null && $NV sync a >/dev/null");
  ok(&dir, &format!("git -C clone -c 'http.extraHeader=Authorization: Bearer {key}' pull -q --ff-only"));
  let git = ok(&dir, "git -C clone log --format='%H %P %s'");
  assert_eq!(ok(&dir, "$NV git -C a log --format='%H %P %s'"), git);
  assert_eq!(ok(&dir, "cat a/k2"), "2");
}

#[test]
fn a_merge_whose_side_commits_a_server_withholds_or_changes_is_refused_and_nothing_moves() {
  let Some((dir, real)) = setup("merge-lies") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  workspace(&dir, "b", &url);
  let before = ok(&dir, "$NV git -C b log --format=%H");
  let side = push_merge(&real);
  for withheld in [true, false] {
    let side = side.clone();
    *lie.lock().unwrap() = Box::new(move |method, path, status, bytes| {
      if method != "GET" || !path.contains("/sides/") || status != 200 {
        return None;
      }
      if withheld {
        return Some((200, br#"{"sides":[],"more":false}"#.to_vec()));
      }
      // The side commit's id, and another commit's bytes.
      let mut answer: serde_json::Value = serde_json::from_slice(bytes).ok()?;
      let other = Commit {
        parents: vec![],
        rest: b"author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nother\n".to_vec(),
        changes: vec![],
      };
      answer["sides"] = serde_json::json!([{ "id": side, "bytes": hex(&other.encode()) }]);
      Some((200, serde_json::to_vec(&answer).unwrap()))
    });
    let (code, said) = code_of(&dir, "$NV sync b 2>&1");
    assert_ne!(code, 0, "withheld {withheld}: {said}");
    assert!(said.contains("side commit"), "withheld {withheld}: {said}");
    assert_eq!(ok(&dir, "$NV git -C b log --format=%H"), before, "withheld {withheld}");
    assert!(!dir.join("b/side.txt").exists());
  }
  *lie.lock().unwrap() = honest();
  ok(&dir, "$NV sync b >/dev/null");
  assert_eq!(ok(&dir, "cat b/side.txt b/line.txt"), "x\ny");
}

#[test]
fn a_side_commits_content_whose_fetch_failed_is_asked_for_again_by_the_next_fetch() {
  let Some((dir, real)) = setup("merge-retry") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &real);
  ok(&dir, "echo 1 > a/k1 && $NV commit a k1 >/dev/null && $NV push a >/dev/null");
  // A view of `src`, where the side commit's file is: `nv fetch` there does not go on to fetch what
  // Git's ids need, so what it fetched is all there is.
  ok(
    &dir,
    &format!(
      "$NV import seed st-b >/dev/null && $NV checkout st-b HEAD b src >/dev/null && $NV remote b {url} main && $NV sync b >/dev/null"
    ),
  );
  push_merge_keeping(&real, false);
  // The side commit's file is the only content of the arrival that is not inlined with it.
  let side = hex(&object_id(Kind::Blob, b"x\n"));
  let asked = Arc::new(Mutex::new(Vec::<String>::new()));
  let (side2, asked2) = (side.clone(), asked.clone());
  *lie.lock().unwrap() = Box::new(move |method, path, _, _| {
    if method != "POST" || !path.contains("/fetch/objects") {
      return None;
    }
    let body = String::from_utf8_lossy(&REQUEST.with(|r| r.borrow().clone())).to_string();
    let mut asked = asked2.lock().unwrap();
    asked.push(body.clone());
    // The first time it is asked for, the server is busy.
    (body.contains(&side2) && asked.iter().filter(|b| b.contains(&side2)).count() == 1).then(|| (503, b"{\"error\":\"busy\"}".to_vec()))
  });
  // `nv fetch` takes every commit's contents in view, the side commits' too.
  let (code, said) = code_of(&dir, "$NV fetch b 2>&1");
  assert_ne!(code, 0, "{said}");
  ok(&dir, "$NV fetch b >/dev/null");
  let times = asked.lock().unwrap().iter().filter(|b| b.contains(&side)).count();
  assert_eq!(times, 2, "the side commit's content is asked for again: {:?}", asked.lock().unwrap());
  ok(&dir, "$NV sync b >/dev/null");
  assert!(!dir.join("b/src/side.txt").exists(), "the merge kept the line's tree");
}

/// mizchi/newvcs#53: after a push that landed and was not heard back from, the next push, with
/// nothing new to send, says that the commits it found on the ref are its own, and that they
/// landed: not "0 commits taken" as if nothing had been sent. With a commit made since, it sends
/// that one, and says both.
#[test]
fn a_push_after_one_that_landed_unheard_says_it_landed() {
  let Some((dir, real)) = setup("unheard-again") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  workspace(&dir, "a", &url);
  ok(&dir, "echo a0 > a/a && $NV commit a 'a0' >/dev/null && $NV push a >/dev/null");
  for then in ["nothing new", "a commit since"] {
    ok(&dir, &format!("echo '{then}' >> a/a && $NV commit a 'before: {then}' >/dev/null"));
    drop_next_push(&lie);
    let (code, said) = code_of(&dir, "$NV push a 2>&1");
    assert_ne!(code, 0, "{then}: the answer was lost: {said}");
    *lie.lock().unwrap() = honest();
    if then == "a commit since" {
      ok(&dir, "echo since >> a/a && $NV commit a 'since' >/dev/null");
    }
    let (code, said) = code_of(&dir, "$NV push a 2>&1");
    assert_eq!(code, 0, "{then}: {said}");
    assert!(said.contains("1 commit already on the ref, landed by an earlier push"), "{then}: {said}");
    assert_eq!(said.contains("pushed 1 commit"), then == "a commit since", "{then}: {said}");
  }
}

/// A review of mizchi/newvcs#118: the first push of a ref begun on history imported from Git,
/// landed and not heard back from. The next push counts the workspace's own commit as found, not
/// the history the ref was given with it, as a push heard back from counts them apart.
#[test]
fn a_first_push_with_history_that_landed_unheard_counts_only_its_own_commits() {
  let Some((dir, real)) = setup("unheard-history") else { return };
  let lie = Arc::new(Mutex::new(honest()));
  let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
  let url = format!("{through}/t/{}", real.split("/t/").nth(1).unwrap());
  ok(
    &dir,
    "git init -q -b main repo && cd repo && echo r > r && git add r && git -c user.name=t -c user.email=t@example.com commit -qm imported",
  );
  ok(&dir, &format!("$NV git clone -q repo w && $NV remote w {url} main >/dev/null && echo mine > w/m && $NV commit w mine >/dev/null"));
  drop_next_push(&lie);
  let (code, said) = code_of(&dir, "$NV push w 2>&1");
  assert_ne!(code, 0, "the answer was lost: {said}");
  *lie.lock().unwrap() = honest();
  let (code, said) = code_of(&dir, "$NV push w 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("1 commit already on the ref"), "{said}");
}

/// mizchi/newvcs#52: a push that never arrived, then a sync that stopped at a file both sides
/// changed. The sync's undoing was refused for the push not heard back from, naming `nv push` as
/// what hears back, and the push was refused for the file still to be settled, naming the undoing.
/// The push asks after the one not heard back from before it refuses, and so does a sync: what the
/// sync made again on the tip is withdrawn, and the sync can be undone.
#[test]
fn a_stopped_sync_after_a_push_that_never_arrived_can_be_undone() {
  for hears in ["push", "sync"] {
    let Some((dir, real)) = setup(&format!("stopped-unheard-{hears}")) else { return };
    let lie = Arc::new(Mutex::new(honest()));
    let through = lying(real.split("/t/").next().unwrap().to_string(), lie.clone());
    let repo = real.split("/t/").nth(1).unwrap().to_string();
    let url = format!("{through}/t/{repo}");
    workspace(&dir, "a", &url);
    ok(&dir, "echo base > a/f && $NV commit a f >/dev/null && $NV push a >/dev/null");
    workspace(&dir, "b", &real);
    ok(&dir, "$NV sync b >/dev/null && echo theirs > b/f && $NV commit b theirs >/dev/null && $NV push b >/dev/null");
    ok(&dir, "echo mine > a/f && $NV commit a mine >/dev/null");
    UNSENT.lock().unwrap().push((format!("POST /t/{repo}/push/"), 503));
    let (code, said) = code_of(&dir, "$NV push a 2>&1");
    assert_ne!(code, 0, "{said}");
    let (code, said) = code_of(&dir, "$NV sync a 2>&1");
    assert_eq!(code, 1, "{said}");
    let (code, said) = code_of(&dir, &format!("$NV {hears} a 2>&1"));
    assert_eq!(code, 2, "{said}");
    assert!(said.contains("still hold both versions") && said.contains("it is withdrawn, and never lands"), "{said}");
    let (code, said) = code_of(&dir, "$NV restore a before-sync 2>&1");
    assert_eq!(code, 0, "{said}");
    assert_eq!(ok(&dir, "cat a/f"), "mine", "{said}");
    // And on from there: the same stop, settled, and pushed.
    assert_eq!(code_of(&dir, "$NV sync a 2>&1").0, 1);
    ok(&dir, "echo both > a/f && $NV commit a >/dev/null && $NV push a >/dev/null && $NV sync b >/dev/null");
    assert_eq!(ok(&dir, "cat b/f"), "both");
  }
}
