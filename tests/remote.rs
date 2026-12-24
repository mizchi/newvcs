//! Three workspaces, three stores, one server. Needs the server running:
//!
//!   (cd server && pnpm dev -- --port 8799) &
//!   NV_SERVER=http://localhost:8799 cargo test --test remote
//!
//! Without `NV_SERVER` the test says so and passes.

mod common;

use newvcs::remote::{self, Synced};
use newvcs::store::Store;
use newvcs::workspace::{self, Look, Workspace};
use newvcs::{Id, git};
use std::path::{Path, PathBuf};
use std::process::Command;

const AUTHOR: &str = "t <t@example.com>";

fn sh(dir: &Path, script: &str) -> String {
  let out = common::bounded(
    Command::new("sh")
      .arg("-ec")
      .arg(script)
      .current_dir(dir)
      .env("GIT_AUTHOR_NAME", "a")
      .env("GIT_AUTHOR_EMAIL", "a@example.com")
      .env("GIT_COMMITTER_NAME", "c")
      .env("GIT_COMMITTER_EMAIL", "c@example.com")
      .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
      .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
      .env("GIT_CONFIG_GLOBAL", "/dev/null")
      .env("GIT_CONFIG_SYSTEM", "/dev/null"),
  );
  assert!(out.status.success(), "{script}\n{}", String::from_utf8_lossy(&out.stderr));
  String::from_utf8(out.stdout).unwrap()
}

/// One participant: its own import of the Git repository, and a workspace of it.
struct Peer {
  store: Store,
  ws: Workspace,
  dir: PathBuf,
}

impl Peer {
  fn new(root: &Path, name: &str, prefixes: &[&str], url: &str) -> Peer {
    let mut store = Store::create(&root.join(format!("store-{name}"))).unwrap();
    git::import(&mut store, &root.join("repo"), "HEAD", None).unwrap();
    let head = store.resolve(sh(&root.join("repo"), "git rev-parse HEAD").trim()).unwrap();
    let dir = root.join(format!("ws-{name}"));
    workspace::checkout(&mut store, head, &dir, prefixes.iter().map(|p| p.as_bytes().to_vec()).collect()).unwrap();
    let mut ws = Workspace::open(&dir).unwrap();
    ws.set_remote(url, "main").unwrap();
    Peer { store, ws, dir }
  }
  fn write(&self, path: &str, text: &str) {
    std::fs::create_dir_all(self.dir.join(path).parent().unwrap()).unwrap();
    std::fs::write(self.dir.join(path), text).unwrap();
  }
  fn read(&self, path: &str) -> Option<String> {
    std::fs::read_to_string(self.dir.join(path)).ok()
  }
  fn commit(&mut self, message: &str) -> Id {
    workspace::commit(&mut self.store, &mut self.ws, AUTHOR, message, Look::Everywhere).unwrap().expect("there is something to commit")
  }
  /// Starting a ref needs a commit of the workspace's own; with nothing changed there is none to make.
  fn commit_empty_is_none(&mut self) {
    assert_eq!(workspace::commit(&mut self.store, &mut self.ws, AUTHOR, "nothing", Look::Everywhere).unwrap(), None);
  }
  fn push(&mut self) -> Result<remote::Pushed, String> {
    remote::push(&mut self.store, &mut self.ws, AUTHOR)
  }
  fn sync(&mut self) -> Result<Synced, String> {
    remote::sync(&mut self.store, &mut self.ws, AUTHOR)
  }
}

#[test]
fn three_workspaces_write_to_one_ref() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(
    &root.join("repo"),
    r##"
    git init -q -b main .
    mkdir -p docs pkg/core pkg/ui
    echo "# readme" > README.md && echo "guide" > docs/guide.md
    echo "export const a = 1;" > pkg/core/a.ts && echo "export const b = 2;" > pkg/ui/b.ts
    git add -A && git commit -q -m "first"
    "##,
  );
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/remote-test-{unique}", server.trim_end_matches('/'));
  // Three imports of one history give the same ids: the first to push gives it to the server, and
  // the others find themselves on it.
  let mut ann = Peer::new(&root, "ann", &[], &url);
  let mut bob = Peer::new(&root, "bob", &["pkg/core"], &url);
  let mut cat = Peer::new(&root, "cat", &[], &url);

  // Ann starts the ref, and gives it the history the three imported (thirty-second round): its
  // first commit and four contents, which the other two find there.
  ann.write("pkg/ui/b.ts", "export const b = 20;\n");
  ann.commit("ann: ui");
  let pushed = ann.push().unwrap();
  assert_eq!((pushed.updated, pushed.rebased, pushed.history, pushed.contents_sent), (1, 0, 1, 5));

  // Bob, who holds pkg/core alone and has never looked at the ref, has a commit of his own.
  bob.write("pkg/core/a.ts", "export const a = 10;\n");
  bob.commit("bob: core");
  let pushed = bob.push().unwrap();
  assert_eq!((pushed.updated, pushed.rebased), (0, 1), "bob asked where he stood, and the server put his commit on ann's");
  // Ann's change is outside his view: he knows of it and fetched none of it.
  assert!(!bob.dir.join("pkg/ui").exists());
  assert_eq!(bob.ws.base, bob.ws.pushed);

  // Ann catches up and has Bob's file; Cat arrives late and has both.
  let got = ann.sync().unwrap();
  assert_eq!(got, Synced { commits: 1, written: 1, contents_fetched: 1, ..Synced::default() });
  assert_eq!(ann.read("pkg/core/a.ts").unwrap(), "export const a = 10;\n");
  let got = cat.sync().unwrap();
  assert_eq!((got.commits, got.written, got.contents_fetched), (2, 2, 2));
  assert_eq!(cat.read("pkg/ui/b.ts").unwrap(), "export const b = 20;\n");
  assert_eq!(ann.ws.head, cat.ws.head);
  assert_eq!(ann.ws.head, bob.ws.head);

  // Ann and Bob both commit from the same tip. Ann arrives first; Bob does not look before pushing.
  ann.write("docs/guide.md", "a longer guide\n");
  ann.write("docs/old.md", "to be removed\n");
  ann.commit("ann: docs");
  ann.push().unwrap();
  bob.write("pkg/core/extra.ts", "export const e = 5;\n");
  bob.commit("bob: extra");
  let pushed = bob.push().unwrap();
  assert_eq!((pushed.updated, pushed.rebased), (0, 1), "the server put bob's changes on ann's commit");
  assert_eq!(pushed.synced.outside_view, 2, "ann's two docs are not bob's to fetch");
  assert_eq!(bob.read("pkg/core/extra.ts").unwrap(), "export const e = 5;\n");

  // Work that is recorded but not published rides along through a sync.
  ann.push().unwrap();
  ann.write("docs/old.md", "still being written\n");
  cat.write("pkg/ui/b.ts", "export const b = 21;\n");
  cat.commit("cat: ui again");
  cat.push().unwrap();
  let got = ann.sync().unwrap();
  assert_eq!((got.written, got.removed), (1, 0));
  assert_eq!(ann.read("docs/old.md").unwrap(), "still being written\n");
  assert_eq!(ann.read("pkg/ui/b.ts").unwrap(), "export const b = 21;\n");
  assert_ne!(ann.ws.head, ann.ws.base, "her unpublished edit is a snapshot on the new tip");
  ann.commit("ann: old doc");
  ann.push().unwrap();

  // The same file changed on both sides: the later push is refused, and says where.
  cat.sync().unwrap();
  ann.write("README.md", "# ann's readme\n");
  ann.commit("ann: readme");
  ann.push().unwrap();
  cat.write("README.md", "# cat's readme\n");
  std::fs::remove_file(cat.dir.join("docs/old.md")).unwrap();
  let before = cat.commit("cat: readme");
  let refused = cat.push().unwrap_err();
  assert!(refused.contains("README.md") && !refused.contains("docs/old.md"), "{refused}");
  assert_eq!(cat.ws.base, Some(before), "nothing of cat's workspace moved");
  assert_eq!(cat.read("README.md").unwrap(), "# cat's readme\n");
  // Syncing brings ann's in and leaves the one file both rewrote with both versions in it; cat's removal stays cat's.
  let left = cat.sync().unwrap();
  assert_eq!(left.conflicts, vec!["README.md".to_string()], "{left:?}");
  assert!(cat.read("README.md").unwrap().contains("<<<<<<< yours\n# cat's readme\n=======\n# ann's readme\n>>>>>>> theirs"));
  assert!(cat.read("docs/old.md").is_none());

  // Everyone who is caught up has the same commit, and Git takes it.
  bob.sync().unwrap();
  assert_eq!(ann.ws.head, bob.ws.head);
  let tip = ann.ws.head.unwrap();
  git::export(&mut ann.store, &tip, &root.join("repo"), "refs/heads/shared").unwrap();
  let changed = sh(&root.join("repo"), "git diff --name-status main shared");
  assert_eq!(changed, "M\tREADME.md\nM\tdocs/guide.md\nA\tdocs/old.md\nM\tpkg/core/a.ts\nA\tpkg/core/extra.ts\nM\tpkg/ui/b.ts\n");
  assert_eq!(sh(&root.join("repo"), "git rev-list --count main..shared").trim(), "7");
  sh(&root.join("repo"), "git fsck --strict --no-dangling");
  // Bob's store, which never held a file outside pkg/core that changed, agrees on the Git id of the tip's commit chain start.
  assert_eq!(bob.read("README.md"), None);
}

#[test]
fn writers_who_all_start_the_ref_at_once_all_get_in() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-race");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(
    &root.join("repo"),
    "git init -q -b main . && for i in 0 1 2 3 4 5; do echo $i > f$i.txt; done && git add -A && git commit -q -m first",
  );
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/remote-race-{unique}", server.trim_end_matches('/'));
  // Six workspaces, each with a commit, none of which has seen a ref: there is none yet.
  let mut peers: Vec<Peer> = (0..6).map(|i| Peer::new(&root, &format!("p{i}"), &[], &url)).collect();
  for (i, peer) in peers.iter_mut().enumerate() {
    peer.write(&format!("f{i}.txt"), "changed\n");
    peer.commit(&format!("p{i}"));
  }
  let results: Vec<Result<remote::Pushed, String>> = std::thread::scope(|scope| {
    let handles: Vec<_> = peers.iter_mut().map(|peer| scope.spawn(move || peer.push())).collect();
    handles.into_iter().map(|h| h.join().unwrap()).collect()
  });
  let pushed: Vec<remote::Pushed> = results.into_iter().map(|r| r.expect("no two touched the same path")).collect();
  // One started the ref; the rest were put on top by the server.
  assert_eq!(pushed.iter().map(|p| p.updated).sum::<usize>(), 1);
  assert_eq!(pushed.iter().map(|p| p.rebased).sum::<usize>(), 5);
  // And each can go on from there.
  for (i, peer) in peers.iter_mut().enumerate() {
    peer.sync().unwrap();
    peer.write(&format!("f{i}.txt"), "changed again\n");
    peer.commit("again");
    peer.push().unwrap();
  }
  for peer in peers.iter_mut() {
    peer.sync().unwrap();
  }
  let head = peers[0].ws.head;
  assert!(peers.iter().all(|p| p.ws.head == head));
  for i in 0..6 {
    assert_eq!(peers[3].read(&format!("f{i}.txt")).unwrap(), "changed again\n");
  }
}

/// mizchi/newvcs#30: the server kept every content as it is. What goes into a push is sent as a
/// zstd frame where that is smaller, kept as the frame, and comes back as the frame.
#[test]
fn what_a_push_holds_goes_compressed_and_comes_back_whole() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-packed");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main . && echo readme > README.md && git add -A && git commit -q -m first");
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{server}/t/packed-{}-{unique}", std::process::id());
  let (mut writer, mut reader) = (Peer::new(&root, "writer", &[], &url), Peer::new(&root, "reader", &[], &url));
  writer.commit_empty_is_none();
  // Source as source is, bytes that do not compress, a file of nothing, one of two bytes.
  let source: String = (0..12_000).map(|i| format!("  let value_{} = compute({i}, {});\n", i % 311, i % 7)).collect();
  let mut noise = Vec::with_capacity(200_000);
  let mut state = 0x9E37_79B9_7F4A_7C15u64;
  while noise.len() < 200_000 {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    noise.extend_from_slice(&state.to_le_bytes());
  }
  writer.write("src/lib.rs", &source);
  std::fs::write(writer.dir.join("noise.bin"), &noise).unwrap();
  writer.write("empty", "");
  writer.write("tiny", "x\n");
  // And three megabytes of a snapshot: large as a file, small as a frame, so it goes with the push.
  let snapshot: String = (0..90_000).map(|i| format!("Passed: fixtures/case_{}.ts ({i})\n", i % 4000)).collect();
  assert!(snapshot.len() > 3 << 20);
  writer.write("tasks/all.snap", &snapshot);
  writer.commit("five files");
  let pushed = writer.push().unwrap();
  // And the README of the commit imported from Git that the ref begins on, which the server did not
  // have (thirty-second round).
  assert_eq!((pushed.contents_sent, pushed.large_sent), (6, 0), "a large file that compresses goes with the push");
  let stored = || -> serde_json::Value {
    serde_json::from_str(&sh(&root, &format!("curl -sf -H \"Authorization: Bearer $NV_TOKEN\" {url}/storage/now"))).unwrap()
  };
  let raw = (source.len() + noise.len() + 2 + snapshot.len() + "readme\n".len()) as u64;
  assert_eq!((stored()["contents"].as_u64(), stored()["raw"].as_u64(), stored()["direct"].as_u64()), (Some(6), Some(raw), Some(0)));
  // The source went as a frame a tenth its size; what does not compress, and what is too small
  // to be worth it, went as it is.
  let bytes = stored()["bytes"].as_u64().unwrap();
  assert!(bytes > noise.len() as u64 && bytes < (noise.len() + (source.len() + snapshot.len()) / 10) as u64, "{bytes} bytes kept of {raw}");
  // And they come back as they were, to a workspace that has none of them.
  reader.sync().unwrap();
  assert_eq!(reader.read("src/lib.rs").unwrap(), source);
  assert_eq!(std::fs::read(reader.dir.join("noise.bin")).unwrap(), noise);
  assert_eq!((reader.read("empty").unwrap().as_str(), reader.read("tiny").unwrap().as_str()), ("", "x\n"));
  assert_eq!(reader.read("tasks/all.snap").unwrap(), snapshot);
  // A change to the source is a frame again, and the reader has the new one.
  writer.write("src/lib.rs", &source.replace("value_7 ", "seventh "));
  writer.commit("renamed");
  writer.push().unwrap();
  reader.sync().unwrap();
  assert_eq!(reader.read("src/lib.rs").unwrap(), source.replace("value_7 ", "seventh "));
  assert!(stored()["bytes"].as_u64().unwrap() < bytes + source.len() as u64 / 10);
}

#[test]
fn a_sync_of_more_files_than_one_request_names_brings_them_all() {
  // Round 28: the server takes 4,096 ids in one request that reads, so that no reader holds a
  // repository for seconds; a workspace that wants more asks in parts.
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-many-ids");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main . && echo readme > README.md && git add -A && git commit -q -m first");
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{server}/t/many-ids-{}-{unique}", std::process::id());
  let (mut writer, mut reader) = (Peer::new(&root, "writer", &[], &url), Peer::new(&root, "reader", &[], &url));
  writer.commit_empty_is_none();
  // A megabyte of them comes with the answer to the sync (some 500), and more than 4,096 are left.
  let mut state = 0x2545_F491_4F6C_DD1Du64;
  let file = |i: usize, state: &mut u64| -> String {
    (0..160)
      .map(|_| {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        format!("{i} {:016x}\n", *state)
      })
      .collect()
  };
  let files: Vec<String> = (0..5_000).map(|i| file(i, &mut state)).collect();
  for (i, text) in files.iter().enumerate() {
    writer.write(&format!("d{}/f{i}", i % 50), text);
  }
  writer.commit("five thousand files");
  writer.push().unwrap();
  let synced = reader.sync().unwrap();
  assert!(synced.contents_fetched >= 5_000, "{synced:?}");
  for (i, text) in files.iter().enumerate() {
    assert_eq!(reader.read(&format!("d{}/f{i}", i % 50)).as_deref(), Some(text.as_str()), "d{}/f{i}", i % 50);
  }
}

/// Git, cloning `url` over smart HTTP, has the commit nv's store makes of `tip`, id for id, and
/// what it holds whole by `fsck` (`docs/comm.md`, step 4), in `root/git-clone`. Without
/// `NV_TOKEN`, nothing is checked, and it says so.
fn git_clones_as_nv_has_it(root: &Path, url: &str, store: &mut Store, tip: &Id) -> bool {
  let Ok(admin) = std::env::var("NV_TOKEN") else { return false };
  let expected = git::git_commit_of(store, tip, &mut git::TreeMemo::default(), &mut |_, _| Ok(())).unwrap();
  let dir = root.join("git-clone");
  let _ = std::fs::remove_dir_all(&dir);
  let (code, said) = script(
    root,
    &format!(
      "git -c http.extraHeader='Authorization: Bearer {admin}' clone -q {url} git-clone 2>&1 && git -C git-clone fsck --strict --no-dangling 2>&1 && git -C git-clone rev-parse HEAD"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with(&format!("{}\n", newvcs::hex(&expected))), "{said}");
  true
}

#[test]
fn a_large_file_goes_to_the_bucket_by_itself_and_comes_back_whole() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-large");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main . && echo readme > README.md && git add -A && git commit -q -m first");
  // Not by the process's number alone: a server that keeps its repositories between runs has
  // one of that name sooner or later, and the push meets a run of weeks ago.
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{server}/t/large-{}-{unique}", std::process::id());
  let (mut writer, mut reader) = (Peer::new(&root, "writer", &[], &url), Peer::new(&root, "reader", &[], &url));
  writer.commit_empty_is_none();
  // Fifty small files and one of three megabytes that does not compress.
  for i in 0..50 {
    writer.write(&format!("src/f{i}.txt"), &format!("file {i}\n"));
  }
  let mut big = Vec::with_capacity(3 << 20);
  let mut state = 0x9E37_79B9_7F4A_7C15u64;
  while big.len() < 3 << 20 {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    big.extend_from_slice(&state.to_le_bytes());
  }
  std::fs::write(writer.dir.join("model.bin"), &big).unwrap();
  writer.commit("fifty small files and a large one");
  let pushed = writer.push().unwrap();
  // And the README of the commit imported from Git that the ref begins on, which the server did not
  // have (thirty-second round).
  assert_eq!((pushed.contents_sent, pushed.large_sent), (52, 1), "the large file went by itself");
  // The repository has fifty-two contents in two objects of the bucket: one pack, one large file.
  let storage: serde_json::Value =
    serde_json::from_str(&sh(&root, &format!("curl -s -H \"Authorization: Bearer $NV_TOKEN\" {url}/storage/now"))).unwrap();
  assert_eq!(
    (storage["contents"].as_u64(), storage["packs"].as_u64(), storage["direct"].as_u64()),
    (Some(52), Some(1), Some(1)),
    "{storage}"
  );
  let synced = reader.sync().unwrap();
  assert_eq!((synced.contents_fetched, synced.large_fetched), (51, 1));
  assert_eq!(std::fs::read(reader.dir.join("model.bin")).unwrap(), big);
  assert_eq!(reader.read("src/f49.txt").as_deref(), Some("file 49\n"));
  // And Git has it, the large file streamed from the bucket.
  let tip = writer.ws.base.unwrap();
  git_clones_as_nv_has_it(&root, &url, &mut writer.store, &tip);
  assert_eq!(std::fs::read(root.join("git-clone/model.bin")).unwrap(), big);
}

#[test]
fn a_push_past_what_the_server_takes_in_one_body_sends_the_rest_by_itself() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-bounded");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main . && echo readme > README.md && git add -A && git commit -q -m first");
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{server}/t/bounded-{}-{unique}", std::process::id());
  let (mut writer, mut reader) = (Peer::new(&root, "writer", &[], &url), Peer::new(&root, "reader", &[], &url));
  writer.commit_empty_is_none();
  // Three files of nine megabytes that are nearly all zeros: a few hundred bytes each as frames,
  // twenty-seven megabytes for the server to unpack, past the 16 MB and 32 times what a push
  // sends that it takes (seventeenth round).
  let zeros = |last: u8| {
    let mut bytes = vec![0u8; 9 << 20];
    *bytes.last_mut().unwrap() = last;
    bytes
  };
  for n in 1..=3u8 {
    std::fs::write(writer.dir.join(format!("zeros-{n}.bin")), zeros(n)).unwrap();
  }
  writer.commit("three files of zeros");
  let pushed = writer.push().unwrap();
  // And the README of the commit imported from Git that the ref begins on, which the server did not
  // have (thirty-second round).
  assert_eq!((pushed.contents_sent, pushed.large_sent), (4, 2), "{pushed:?}");
  // And thirty-four of a megabyte less a little that do not compress: each goes with a push, and
  // all of them are past the 32 MB a push's body may be.
  let mut state = 0x9E37_79B9_7F4A_7C15u64;
  let mut noise = || {
    let mut bytes = Vec::with_capacity(1 << 20);
    while bytes.len() < (1 << 20) - 64 {
      state ^= state << 13;
      state ^= state >> 7;
      state ^= state << 17;
      bytes.extend_from_slice(&state.to_le_bytes());
    }
    bytes.truncate((1 << 20) - 64);
    bytes
  };
  let noisy: Vec<Vec<u8>> = (0..34).map(|_| noise()).collect();
  for (i, bytes) in noisy.iter().enumerate() {
    std::fs::write(writer.dir.join(format!("noise-{i}.bin")), bytes).unwrap();
  }
  writer.commit("thirty-four megabytes of noise");
  let pushed = writer.push().unwrap();
  assert_eq!(pushed.contents_sent, 34, "{pushed:?}");
  assert!((1..=4).contains(&pushed.large_sent), "{pushed:?}");
  // What went by itself comes back as what went with the push does.
  reader.sync().unwrap();
  for n in 1..=3u8 {
    assert!(std::fs::read(reader.dir.join(format!("zeros-{n}.bin"))).unwrap() == zeros(n), "zeros-{n}.bin");
  }
  for (i, bytes) in noisy.iter().enumerate() {
    assert!(&std::fs::read(reader.dir.join(format!("noise-{i}.bin"))).unwrap() == bytes, "noise-{i}.bin");
  }
}

#[test]
fn a_linked_directory_is_pushed_as_one_change_and_its_files_are_not_sent_again() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let server = server.trim_end_matches('/');
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-link");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main . && echo readme > README.md && git add -A && git commit -q -m first");
  let unique =
    format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
  let (lib_name, app_url) = (format!("/t/lib-{unique}"), format!("{server}/t/app-{unique}"));

  // A library: thirty files and one large one, on the server under its own name.
  let mut one = Peer::new(&root, "one", &[], &format!("{server}{lib_name}"));
  one.commit_empty_is_none();
  for i in 0..30 {
    one.write(&format!("lib/src/f{i}.rs"), &format!("pub fn f{i}() {{}}\n"));
  }
  // Large as it is sent: bytes that do not compress (a megabyte and a half of a pattern is a
  // frame of a few kilobytes, and goes with the push).
  let mut big = Vec::with_capacity(3 << 19);
  let mut state = 0x2545_F491_4F6C_DD1Du64;
  while big.len() < 3 << 19 {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    big.extend_from_slice(&state.to_le_bytes());
  }
  std::fs::write(one.dir.join("lib/src/data.bin"), &big).unwrap();
  let lib_commit = one.commit("the library");
  // And the README of the commit imported from Git that the ref begins on, which the server did not
  // have (thirty-second round).
  assert_eq!(one.push().unwrap().contents_sent, 32);
  newvcs::links::name(&one.store, &lib_name, lib_commit).unwrap();

  // An application in the same store links the library's directory, and pushes to its own repository.
  let head = one.store.resolve(sh(&root.join("repo"), "git rev-parse HEAD").trim()).unwrap();
  workspace::checkout(&mut one.store, head, &root.join("ws-app"), vec![]).unwrap();
  let mut app = Workspace::open(&root.join("ws-app")).unwrap();
  app.set_remote(&app_url, "main").unwrap();
  assert_eq!(newvcs::links::link(&mut one.store, &mut app, "vendor/lib", &lib_name, "lib/src", AUTHOR).unwrap().0, 31);
  workspace::commit(&mut one.store, &mut app, AUTHOR, "link the library", Look::Everywhere).unwrap().unwrap();
  let pushed = remote::push(&mut one.store, &mut app, AUTHOR).unwrap();
  // Only the file that lists the links was sent, and the README of the commit imported from Git that
  // the ref begins on (thirty-second round). The library's files changed hands on the server.
  assert_eq!((pushed.contents_sent, pushed.large_sent, pushed.adopted, pushed.history), (2, 0, 31, 1), "{pushed:?}");

  // Someone who has never seen the library gets the directory, large file and all.
  let mut two = Peer::new(&root, "two", &[], &app_url);
  let synced = two.sync().unwrap();
  assert_eq!((synced.written, synced.contents_fetched, synced.large_fetched), (32, 32, 1), "{synced:?}");
  assert_eq!(two.read("vendor/lib/f7.rs").as_deref(), Some("pub fn f7() {}\n"));
  assert_eq!(std::fs::read(two.dir.join("vendor/lib/data.bin")).unwrap(), big);

  // A change inside the directory is an ordinary change, and comes back to the one who linked it.
  two.write("vendor/lib/f7.rs", "pub fn f7() { changed() }\n");
  two.commit("change the library here");
  two.push().unwrap();
  remote::sync(&mut one.store, &mut app, AUTHOR).unwrap();
  assert_eq!(std::fs::read_to_string(root.join("ws-app/vendor/lib/f7.rs")).unwrap(), "pub fn f7() { changed() }\n");

  // The whole of it: the file that came with the import went to both repositories as the history
  // their refs begin on (thirty-second round: before, the library's repository never had it and the
  // writer sent it here), and the application's has every other file already. Only the list goes.
  assert_eq!(newvcs::links::link(&mut one.store, &mut app, "third/all", &lib_name, "", AUTHOR).unwrap().0, 32);
  workspace::commit(&mut one.store, &mut app, AUTHOR, "link all of it", Look::Everywhere).unwrap().unwrap();
  let pushed = remote::push(&mut one.store, &mut app, AUTHOR).unwrap();
  assert_eq!((pushed.contents_sent, pushed.adopted), (1, 0), "{pushed:?}");
  two.sync().unwrap();
  assert_eq!(two.read("third/all/README.md").as_deref(), Some("readme\n"));
  assert_eq!(two.read("third/all/lib/src/f29.rs").as_deref(), Some("pub fn f29() {}\n"));
  // Git has the directories set whole as directories, the library's files in them.
  let tip = app.base.unwrap();
  if git_clones_as_nv_has_it(&root, &app_url, &mut one.store, &tip) {
    assert_eq!(std::fs::read(root.join("git-clone/vendor/lib/data.bin")).unwrap(), big);
  }

  // Twenty-sixth round: a link not committed yet is the writer's change like any other, and a
  // sync puts it back on top of what arrives. It was written as one file, the directory's own
  // files were in the way of it, and the workspace was stuck: every command named the sync that
  // was cut short, and the sync refused again.
  assert_eq!(newvcs::links::link(&mut one.store, &mut app, "fourth/lib", &lib_name, "lib/src", AUTHOR).unwrap().0, 31);
  two.write("two.txt", "two\n");
  two.commit("two: unrelated");
  two.push().unwrap();
  remote::sync(&mut one.store, &mut app, AUTHOR).unwrap();
  assert_eq!(std::fs::read_to_string(root.join("ws-app/two.txt")).unwrap(), "two\n");
  assert_eq!(std::fs::read_to_string(root.join("ws-app/fourth/lib/f3.rs")).unwrap(), "pub fn f3() {}\n");
  workspace::commit(&mut one.store, &mut app, AUTHOR, "link it again", Look::Everywhere).unwrap().unwrap();
  remote::push(&mut one.store, &mut app, AUTHOR).unwrap();
  two.sync().unwrap();
  assert_eq!(two.read("fourth/lib/f3.rs").as_deref(), Some("pub fn f3() {}\n"));
}

#[test]
fn a_linked_directory_of_more_directories_than_one_answer_holds_comes_whole() {
  // Round 29: one request for the top of a linked directory had the server look up and hand back
  // every directory below it (200,401: half a minute while the repository's other requests
  // waited). It hands back 4,096 at most now, and the workspace asks for what it still lacks.
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let server = server.trim_end_matches('/');
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-link-many-dirs");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main . && echo readme > README.md && git add -A && git commit -q -m first");
  let unique =
    format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
  let (lib_name, app_url) = (format!("/t/lib-many-{unique}"), format!("{server}/t/app-many-{unique}"));
  let mut one = Peer::new(&root, "one", &[], &format!("{server}{lib_name}"));
  one.commit_empty_is_none();
  // 5,000 directories of one file each, in fifty of a hundred: 5,051 directories below `lib`.
  for i in 0..5_000 {
    one.write(&format!("lib/g{}/d{i}/f", i / 100), &format!("{i}\n"));
  }
  let lib_commit = one.commit("the library");
  one.push().unwrap();
  newvcs::links::name(&one.store, &lib_name, lib_commit).unwrap();
  let head = one.store.resolve(sh(&root.join("repo"), "git rev-parse HEAD").trim()).unwrap();
  workspace::checkout(&mut one.store, head, &root.join("ws-app"), vec![]).unwrap();
  let mut app = Workspace::open(&root.join("ws-app")).unwrap();
  app.set_remote(&app_url, "main").unwrap();
  assert_eq!(newvcs::links::link(&mut one.store, &mut app, "vendor/lib", &lib_name, "lib", AUTHOR).unwrap().0, 5_000);
  workspace::commit(&mut one.store, &mut app, AUTHOR, "link the library", Look::Everywhere).unwrap().unwrap();
  remote::push(&mut one.store, &mut app, AUTHOR).unwrap();

  let mut two = Peer::new(&root, "two", &[], &app_url);
  let synced = two.sync().unwrap();
  // And the file that lists the links.
  assert_eq!(synced.written, 5_001, "{synced:?}");
  for i in [0, 99, 4_095, 4_096, 4_999] {
    assert_eq!(two.read(&format!("vendor/lib/g{}/d{i}/f", i / 100)), Some(format!("{i}\n")));
  }
}

#[test]
fn a_push_of_more_commits_than_a_server_takes_is_refused_before_anything_is_sent() {
  // Round 29: a server takes 4,096 commits in one push. A push lands whole, so more are refused
  // here, with a way to make them fewer, and nothing is sent.
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-many-commits");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main . && echo readme > README.md && git add -A && git commit -q -m first");
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{server}/t/many-commits-{}-{unique}", std::process::id());
  let mut writer = Peer::new(&root, "writer", &[], &url);
  writer.write("a.txt", "0\n");
  writer.commit("first");
  writer.push().unwrap();
  for i in 1..=4_097 {
    writer.write("a.txt", &format!("{i}\n"));
    writer.commit(&format!("commit {i}"));
  }
  let refused = writer.push().unwrap_err();
  assert!(refused.contains("4097 commits are not pushed") && refused.contains("`nv git reset --soft HEAD~2`"), "{refused}");
  // Nothing of it reached the ref.
  let mut reader = Peer::new(&root, "reader", &[], &url);
  reader.sync().unwrap();
  assert_eq!(reader.read("a.txt").as_deref(), Some("0\n"));
}

#[test]
fn a_commit_git_would_not_take_is_refused_before_anything_is_sent_and_named_by_its_git_id() {
  // Hundred and first round: a history imported from Git with a NUL in one message was taken in,
  // and the server then refused the push in one sentence that named neither the commit nor why.
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-nul-message");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  let made = sh(
    &root.join("repo"),
    "git init -q -b main . && echo readme > README.md && git add -A && git commit -q -m first && \
     c=$(git cat-file commit HEAD | sed 's/^first$/first\\x00after a NUL/' | git hash-object -t commit -w --literally --stdin) && \
     git update-ref refs/heads/main $c && echo $c",
  );
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{server}/t/nul-message-{}-{unique}", std::process::id());
  let mut writer = Peer::new(&root, "writer", &[], &url);
  let refused = writer.push().unwrap_err();
  assert!(refused.contains(&made.trim()[..12]) && refused.contains("NUL") && refused.contains("nothing was sent"), "{refused}");
}

/// A server, a repository with `shared.txt` of twenty lines, and peers of it on a new ref.
fn shared_file(name: &str) -> Option<(PathBuf, String)> {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return None;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("remote-{name}"));
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(
    &root.join("repo"),
    "git init -q -b main . && for i in $(seq 1 20); do echo \"line $i\"; done > shared.txt && echo one > a.txt && git add -A && git commit -q -m first",
  );
  let unique =
    format!("{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
  Some((root, format!("{}/t/{name}-{unique}", server.trim_end_matches('/'))))
}

fn replace_line(peer: &Peer, path: &str, line: usize, with: &str) {
  let text = peer.read(path).unwrap();
  let lines: Vec<String> = text.lines().enumerate().map(|(i, l)| if i + 1 == line { with.to_string() } else { l.to_string() }).collect();
  peer.write(path, &(lines.join("\n") + "\n"));
}

#[test]
fn a_push_of_several_commits_cannot_write_over_what_landed_meanwhile() {
  let Some((root, url)) = shared_file("lost-update") else { return };
  let (mut ann, mut bob, mut cat) =
    (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url), Peer::new(&root, "cat", &[], &url));
  ann.write("a.txt", "one\ninit\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  // Ann changes a line near the top. Bob, who has not seen that, makes two commits; the second changes a line near the bottom.
  replace_line(&ann, "shared.txt", 2, "ANN IMPORTANT");
  ann.commit("ann: shared");
  ann.push().unwrap();
  bob.write("b.txt", "b\n");
  bob.commit("bob: b");
  replace_line(&bob, "shared.txt", 19, "BOB");
  bob.commit("bob: shared");
  let refused = bob.push().unwrap_err();
  assert!(refused.contains("shared.txt") && refused.contains("nv sync"), "{refused}");
  // The ref has not moved, and nothing of Bob's is gone.
  cat.sync().unwrap();
  assert!(cat.read("shared.txt").unwrap().contains("ANN IMPORTANT") && !cat.read("shared.txt").unwrap().contains("BOB"));
  assert!(cat.read("b.txt").is_none());
  // Syncing merges the two, and then the push goes through.
  let synced = bob.sync().unwrap();
  assert_eq!((synced.merged, synced.conflicts.len()), (1, 0), "{synced:?}");
  assert!(synced.before.is_some());
  let merged = bob.read("shared.txt").unwrap();
  assert!(merged.contains("ANN IMPORTANT") && merged.contains("BOB"), "{merged}");
  // The sync can be undone, and then it really is undone: the files, with a file that was never
  // recorded among them, and what the workspace believes of the ref. Its push is refused as before,
  // and nothing of ann's is undone by a commit made here.
  bob.write("wip.txt", "not recorded\n");
  workspace::restore_before_sync(&mut bob.store, &mut bob.ws, AUTHOR, Look::Everywhere).unwrap();
  assert!(!bob.read("shared.txt").unwrap().contains("ANN IMPORTANT") && bob.read("shared.txt").unwrap().contains("BOB"));
  bob.write("b.txt", "b again\n");
  bob.commit("bob continues");
  assert!(bob.push().unwrap_err().contains("shared.txt"));
  cat.sync().unwrap();
  assert!(cat.read("shared.txt").unwrap().contains("ANN IMPORTANT"), "ann's change is still everyone's");
  let synced = bob.sync().unwrap();
  assert_eq!((synced.merged, synced.conflicts.len()), (1, 0), "{synced:?}");
  let merged = bob.read("shared.txt").unwrap();
  assert!(merged.contains("ANN IMPORTANT") && merged.contains("BOB"), "{merged}");
  bob.push().unwrap();
  cat.sync().unwrap();
  assert_eq!(cat.read("shared.txt").unwrap(), merged);
  assert_eq!(cat.read("b.txt").as_deref(), Some("b again\n"));
  ann.sync().unwrap();
  assert_eq!(ann.read("shared.txt").unwrap(), merged);
}

/// Twenty-sixth round: a rebuild while a sync's file was unsettled forgot which commit the file
/// was held out of. The commit with no message that settles it was refused, and the push went
/// ahead and landed the commit without the writer's change to the file.
#[test]
fn a_rebuild_waits_until_what_a_sync_held_out_is_settled_and_committed() {
  let Some((root, url)) = shared_file("rebuild-unsettled") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("a.txt", "one\nann\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  replace_line(&ann, "shared.txt", 2, "ann's two");
  ann.commit("ann: two");
  ann.push().unwrap();
  replace_line(&bob, "shared.txt", 2, "bob's two");
  bob.write("other.txt", "other\n");
  bob.commit("bob: two, and other");
  let synced = bob.sync().unwrap();
  assert_eq!(synced.conflicts, vec!["shared.txt".to_string()]);
  let chain = workspace::pending(&mut bob.store, &bob.ws).unwrap();
  let last = chain.last().unwrap().0;
  // Unsettled, and then settled and not committed: refused both times, and nothing made again.
  for settled in [false, true] {
    if settled {
      let text = bob.read("shared.txt").unwrap();
      let kept: String = text
        .lines()
        .filter(|l| !l.starts_with("<<<<<<<") && !l.starts_with("=======") && !l.starts_with(">>>>>>>"))
        .map(|l| format!("{l}\n"))
        .collect();
      bob.write("shared.txt", &kept);
    }
    let refused = workspace::rebuild(
      &mut bob.store,
      &mut bob.ws,
      &[(last, b"author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nbob: again\n".to_vec())],
      AUTHOR,
    )
    .unwrap_err();
    assert!(refused.contains("shared.txt") && refused.contains("nv commit"), "{refused}");
    assert_eq!(workspace::pending(&mut bob.store, &bob.ws).unwrap().last().unwrap().0, last);
  }
  assert!(bob.push().unwrap_err().contains("shared.txt"));
}

#[test]
fn the_same_lines_changed_on_both_sides_are_left_for_a_person_with_both_versions() {
  let Some((root, url)) = shared_file("conflict") else { return };
  let (mut ann, mut bob, mut cat) =
    (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url), Peer::new(&root, "cat", &[], &url));
  replace_line(&ann, "shared.txt", 5, "ann's five");
  ann.commit("ann");
  ann.push().unwrap();
  bob.sync().unwrap();
  replace_line(&ann, "shared.txt", 10, "ann's ten");
  ann.commit("ann again");
  ann.push().unwrap();
  replace_line(&bob, "shared.txt", 10, "bob's ten");
  bob.write("other.txt", "other\n");
  bob.commit("bob");
  assert!(bob.push().is_err());
  let synced = bob.sync().unwrap();
  assert_eq!((synced.merged, synced.conflicts.clone()), (0, vec!["shared.txt".to_string()]), "{synced:?}");
  let text = bob.read("shared.txt").unwrap();
  assert!(text.contains("<<<<<<< yours\nbob's ten\n=======\nann's ten\n>>>>>>> theirs\n"), "{text}");
  // While it is unsettled nothing moves: a second sync would forget that the file holds both
  // versions, and the next commit and push would publish them. Someone else pushing meanwhile changes nothing.
  cat.sync().unwrap();
  cat.write("unrelated.txt", "cat\n");
  cat.commit("cat, meanwhile");
  cat.push().unwrap();
  for refused in [bob.sync().map(|_| ()), bob.push().map(|_| ())] {
    assert!(refused.unwrap_err().contains("still hold both versions"), "a sync or a push went ahead over an unsettled file");
  }
  assert!(bob.read("unrelated.txt").is_none());
  // One marker left behind is still a file not settled.
  let half: String = text.lines().filter(|l| !l.starts_with("<<<<<<<") && !l.starts_with("=======")).map(|l| format!("{l}\n")).collect();
  bob.write("shared.txt", &half);
  assert_eq!(workspace::unsettled(&bob.ws), vec!["shared.txt".to_string()]);
  bob.write("shared.txt", &text);
  // Until someone settles it, it is known as unsettled, and a commit by the command is refused.
  assert_eq!(workspace::unsettled(&bob.ws), vec!["shared.txt".to_string()]);
  let nv = env!("CARGO_BIN_EXE_nv");
  let refused = common::bounded(Command::new(nv).args(["commit", bob.dir.to_str().unwrap(), "too soon"]));
  assert!(!refused.status.success() && String::from_utf8_lossy(&refused.stderr).contains("shared.txt"));
  // Bob's other file is still his commit. He settles the file, commits and pushes.
  assert_eq!(bob.read("other.txt").as_deref(), Some("other\n"));
  replace_line(&bob, "shared.txt", 10, "REMOVE");
  let settled: String = bob
    .read("shared.txt")
    .unwrap()
    .lines()
    .filter(|l| !l.starts_with("=======") && !l.starts_with(">>>>>>>") && *l != "REMOVE" && *l != "ann's ten")
    .map(|l| format!("{l}\n"))
    .collect();
  bob.write("shared.txt", &settled);
  bob.commit("settle");
  bob.push().unwrap();
  cat.sync().unwrap();
  assert_eq!(cat.read("shared.txt").unwrap(), settled);
  assert!(settled.contains("bob's ten") && settled.contains("ann's five") && !settled.contains("<<<<<<<"), "{settled}");
  assert_eq!(cat.read("other.txt").as_deref(), Some("other\n"));
  // Bob's files as they were before the sync are not somewhere to go back to by themselves: on top
  // of what the workspace is now on, they would be ann's work undone, and the next commit would say so.
  // Bob has pushed since: there is no catching-up left to undo, and none is offered.
  let refused = workspace::restore_to(&mut bob.store, &mut bob.ws, synced.before.unwrap(), AUTHOR, Look::Everywhere).unwrap_err();
  assert!(refused.contains("nv since") && !refused.contains("before-sync"), "{refused}");
  assert!(bob.read("shared.txt").unwrap().contains("ann's five"));
}

/// What a file left with both versions was merged from is kept in the store (`docs/conflicts.md`):
/// the version the two sides had in common, this workspace's and the ref's, and the bytes the sync
/// wrote, by which the file is known to be untouched.
#[test]
fn the_versions_a_file_left_with_both_was_merged_from_are_kept() {
  let Some((root, url)) = shared_file("conflict-kept") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  let common = bob.read("shared.txt").unwrap();
  replace_line(&ann, "shared.txt", 10, "ann's ten");
  ann.commit("ann");
  ann.push().unwrap();
  replace_line(&bob, "shared.txt", 10, "bob's ten");
  let mine = bob.read("shared.txt").unwrap();
  bob.commit("bob");
  let synced = bob.sync().unwrap();
  assert_eq!(synced.conflicts, vec!["shared.txt".to_string()]);
  let conflict = workspace::conflict_of(&mut bob.store, &bob.ws, b"shared.txt").unwrap().expect("a conflict noted for the file");
  let blob = |store: &mut newvcs::store::Store, entry: Option<newvcs::manifest::Entry>| {
    String::from_utf8(store.get(&entry.expect("a side").id).unwrap().unwrap().to_vec()).unwrap()
  };
  assert_eq!(blob(&mut bob.store, conflict.base), common);
  assert_eq!(blob(&mut bob.store, conflict.ours), mine);
  assert_eq!(blob(&mut bob.store, conflict.theirs), ann.read("shared.txt").unwrap());
  assert_eq!(conflict.markers, 7);
  let on_disk = bob.read("shared.txt").unwrap();
  assert_eq!(conflict.written, newvcs::store::object_id(newvcs::store::Kind::Blob, on_disk.as_bytes()));
  // Settled, the file has no conflict any more.
  bob.write("shared.txt", &mine);
  assert!(workspace::unsettled(&bob.ws).is_empty());
  assert_eq!(workspace::conflict_of(&mut bob.store, &bob.ws, b"shared.txt").unwrap(), None);
}

/// Ninety-ninth round (states, D): a sync cut short once it had noted the markers of a file left
/// with both versions, and before it listed the file. A command that looked at what was left to
/// settle found nothing listed, and let go of the notes the sync had written for it (the markers'
/// length, and the versions the file was merged from): `nv commit`, which then refused for the sync
/// cut short. The sync that finishes the cut keeps what was merged.
#[test]
fn a_command_refused_after_a_cut_sync_keeps_what_the_sync_noted_of_its_conflicts() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, next) in ["status .", "commit . settle", "snapshot .", "mark . m"].into_iter().enumerate() {
    let (_root, run) = two_writers(&format!("cut-notes-{n}"));
    assert_eq!(run("w1", "printf 'l1\\nl2\\nl3\\n' > a && $NV commit . c1 >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run("w2", "$NV sync . >/dev/null && printf 'l1\\nTHEIRS\\nl3\\n' > a && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0,
      0
    );
    let (_, said) = run(
      "w1",
      &format!(
        "printf 'l1\\nMINE\\nl3\\n' > a && $NV commit . mine >/dev/null; NV_DIE_AT=unsettled-noted $NV sync . >/dev/null 2>&1; $NV {next} >/dev/null 2>&1; ls .nv | grep conflicts | tr '\\n' ' '; echo; $NV sync . 2>&1; ls .nv | grep conflicts | tr '\\n' ' '; echo; cut -f1 .nv/conflicts-sides"
      ),
    );
    let lines: Vec<&str> = said.lines().collect();
    assert!(
      lines[0].contains("conflicts-markers") && lines[0].contains("conflicts-sides"),
      "{next}: the sync's notes were let go of: {said}"
    );
    assert!(said.lines().last() == Some("a"), "{next}: what a was merged from is not kept once the sync is finished: {said}");
  }
}

/// Ninety-ninth round (states, A): `nv restore . pushed` that could not write one file (immutable
/// here; a directory made in its window does the same), with an edit not committed beside the
/// commit not pushed, said only that what was on disk was kept: not that the commit was set aside,
/// nor that the file it could not write still holds what was set aside, which the next commit
/// then published under another message.
#[test]
fn a_restore_pushed_that_cannot_write_a_file_says_what_it_set_aside() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for edit in [true, false] {
    let (_root, run) = two_writers(&format!("aside-partly-{edit}"));
    assert_eq!(run("w1", "mkdir d && echo x1 > d/x && echo y1 > d/y && $NV commit . c1 >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w1", "echo x2 > d/x && $NV commit . local >/dev/null").0, 0);
    if edit {
      assert_eq!(run("w1", "echo EDIT > d/y").0, 0);
    }
    if run("w1", "chattr +i d/x").0 != 0 {
      eprintln!("no chattr here: left out");
      return;
    }
    let (code, said) = run("w1", "$NV restore . pushed");
    let _ = run("w1", "chattr -i d/x");
    assert_eq!(code, 1, "{said}");
    assert!(said.contains("set aside as"), "edit {edit}: what was set aside is not said: {said}");
    assert!(
      said.contains("What could not be written still holds what was set aside"),
      "edit {edit}: the file not written is not said to hold it: {said}"
    );
  }
}

/// mizchi/newvcs#37: a path `.gitattributes` says is not to be merged (`-merge`) was merged line by
/// line all the same. Changed on both sides it is now what a file without lines is: the sync says
/// which, and touches nothing.
#[test]
fn a_file_said_not_to_be_merged_is_not_merged_by_a_sync() {
  let Some((root, url)) = shared_file("not-merged") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write(".gitattributes", "shared.txt -merge\n");
  ann.commit("the lock file is not for merging");
  ann.push().unwrap();
  bob.sync().unwrap();
  // Lines far apart: as text, the two would merge cleanly.
  replace_line(&ann, "shared.txt", 2, "ann's two");
  ann.commit("ann");
  ann.push().unwrap();
  replace_line(&bob, "shared.txt", 18, "bob's eighteen");
  bob.write("other.txt", "other\n");
  bob.commit("bob");
  assert!(bob.push().is_err());
  let refused = bob.sync().unwrap_err();
  assert!(refused.contains("cannot be merged as text: shared.txt") && refused.contains("Nothing was touched"), "{refused}");
  let text = bob.read("shared.txt").unwrap();
  assert!(text.contains("bob's eighteen") && !text.contains("ann's two"), "{text}");
  // A change on one side alone is taken as it is, as any file's.
  let (mut cat, _) = (Peer::new(&root, "cat", &[], &url), ());
  replace_line(&ann, "shared.txt", 3, "ann's three");
  ann.commit("ann again");
  ann.push().unwrap();
  cat.sync().unwrap();
  assert!(cat.read("shared.txt").unwrap().contains("ann's three"));
}

#[test]
fn a_file_with_both_versions_is_not_pushed_whatever_became_of_the_note() {
  // mizchi/newvcs#28: the note of what a sync left unsettled removed by hand.
  let Some((root, url)) = shared_file("note-removed") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  replace_line(&ann, "shared.txt", 5, "ann's five");
  ann.commit("ann");
  ann.push().unwrap();
  bob.sync().unwrap();
  replace_line(&ann, "shared.txt", 10, "ann's ten");
  ann.commit("ann again");
  ann.push().unwrap();
  replace_line(&bob, "shared.txt", 10, "bob's ten");
  bob.commit("bob");
  assert_eq!(bob.sync().unwrap().conflicts, vec!["shared.txt".to_string()]);
  std::fs::remove_file(bob.dir.join(".nv").join("conflicts")).unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  let dir = bob.dir.to_str().unwrap();
  // As the refusals say: the commit completed with no message, then a push.
  let committed = common::bounded(Command::new(nv).args(["commit", dir]));
  let pushed = common::bounded(Command::new(nv).args(["push", dir]));
  let said = format!("{}{}", String::from_utf8_lossy(&committed.stderr), String::from_utf8_lossy(&pushed.stderr));
  assert!(!committed.status.success() || !pushed.status.success(), "{said}");
  // The note is gone, so no sync is said to have left them: refused for their markers.
  assert!(said.contains("markers"), "{said}");
  ann.sync().unwrap();
  assert!(!ann.read("shared.txt").unwrap().contains("<<<<<<<"));
  // The same through `nv git`.
  for script in ["$NV git commit -qam 'with the markers'; $NV git push", "$NV git add -A; $NV git commit -qm m; $NV push ."] {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(script)
        .current_dir(&bob.dir)
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", "b")
        .env("GIT_AUTHOR_EMAIL", "b@example.com")
        .env("GIT_COMMITTER_NAME", "b")
        .env("GIT_COMMITTER_EMAIL", "b@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null"),
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("markers"), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    ann.sync().unwrap();
    assert!(!ann.read("shared.txt").unwrap().contains("<<<<<<<"), "{script}");
  }
}

#[test]
fn a_ref_started_with_several_commits_has_them_all() {
  let Some((root, url)) = shared_file("start-many") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("c1.txt", "c1\n");
  ann.commit("c1");
  ann.write("c2.txt", "c2\n");
  ann.commit("c2");
  let pushed = ann.push().unwrap();
  // And the two files of the commit imported from Git that the ref begins on (thirty-second round).
  assert_eq!((pushed.updated, pushed.history, pushed.contents_sent), (2, 1, 4), "{pushed:?}");
  let synced = bob.sync().unwrap();
  assert_eq!((synced.commits, synced.written), (2, 2), "{synced:?}");
  assert_eq!((bob.read("c1.txt").as_deref(), bob.read("c2.txt").as_deref()), (Some("c1\n"), Some("c2\n")));
  // Two versions of one file in two commits, synced in one go: the store has the later one only.
  ann.write("c1.txt", "c1 second\n");
  ann.commit("c1 again");
  ann.write("c1.txt", "c1 third\n");
  ann.commit("c1 once more");
  ann.push().unwrap();
  bob.sync().unwrap();
  // Writing the history into Git needs the one in between, which came with the commits: nothing
  // is left to fetch.
  assert_eq!(remote::fetch_for_export(&mut bob.store, &bob.ws).unwrap(), 0);
  let tip = bob.ws.base.unwrap();
  git::export(&mut bob.store, &tip, &root.join("repo"), "refs/heads/from-bob").unwrap();
  sh(&root.join("repo"), "git fsck --strict --no-dangling");
  assert_eq!(
    sh(&root.join("repo"), "git show from-bob~1:c1.txt && git show from-bob:c1.txt && git rev-list --count main..from-bob"),
    "c1 second\nc1 third\n4\n"
  );
  // And what the second writer then does lands on it.
  bob.write("c3.txt", "c3\n");
  bob.commit("c3");
  bob.push().unwrap();
  ann.sync().unwrap();
  assert_eq!(ann.read("c3.txt").as_deref(), Some("c3\n"));
}

#[test]
fn a_push_or_sync_killed_at_any_moment_is_finished_by_the_next() {
  let Some((root, url)) = shared_file("killed") else { return };
  let (mut one, mut two) = (Peer::new(&root, "one", &[], &url), Peer::new(&root, "two", &[], &url));
  one.write("one-0.txt", "0\n");
  one.commit("start");
  one.push().unwrap();
  two.sync().unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  let (dir_one, dir_two) = (one.dir.clone(), two.dir.clone());
  drop((one, two));
  let run = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).env("NV", nv).env("ONE", &dir_one).env("TWO", &dir_two);
    command.env("GIT_AUTHOR_NAME", "a").env("GIT_AUTHOR_EMAIL", "a@example.com").env("GIT_CONFIG_GLOBAL", "/dev/null");
    let out = common::bounded(command.env("GIT_COMMITTER_NAME", "c").env("GIT_COMMITTER_EMAIL", "c@example.com"));
    (out.status.success(), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
  };
  // The ref moves under the first workspace each round, so each of its pushes has to catch up; and each is
  // killed somewhere on the way. Whatever was left, the next push or sync has to get through.
  for round in 1..=40 {
    let (fine, said) = run(&format!(
      "echo {round} > $TWO/two-{round}.txt && echo {round} >> $TWO/shared.txt && $NV commit $TWO two-{round} && $NV push $TWO"
    ));
    assert!(fine, "round {round}, the other writer: {said}");
    // With a file and an edit not committed (mizchi/newvcs#27: a killed push was once seen to leave
    // an uncommitted edit as a commit).
    let (_, _) = run(&format!(
      "echo {round} > $ONE/one-{round}.txt && $NV commit $ONE one-{round} >/dev/null; echo u > $ONE/u.txt; echo edit >> $ONE/one-{round}.txt; $NV push $ONE >/dev/null 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,0.002+rand(0.05))'; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null; true"
    ));
    let (fine, said) = run("$NV push $ONE || ($NV sync $ONE && $NV push $ONE)");
    assert!(fine, "round {round}, after the kill: {said}");
    let (fine, said) = run("$NV sync $TWO");
    assert!(fine, "round {round}, the other writer catching up: {said}");
    let (_, said) = run(&format!(
      "ls $TWO/u.txt 2>/dev/null; cat $TWO/one-{round}.txt; $NV since $ONE base 2>/dev/null; cat $ONE/u.txt $ONE/one-{round}.txt"
    ));
    assert_eq!(said, format!("{round}\nM one-{round}.txt\nA u.txt\nu\n{round}\nedit\n"), "round {round}: what was not committed stays so");
    run(&format!("rm $ONE/u.txt && echo {round} > $ONE/one-{round}.txt"));
  }
  let (_, listing) = run("ls $ONE | grep -c . ; ls $TWO | grep -c . ; cmp $ONE/shared.txt $TWO/shared.txt && echo same");
  assert_eq!(listing, "83\n83\nsame\n", "both have forty files of each writer, the three they began with, and the same shared file");
  // The last round's clean-up, taking the uncommitted edit back, is recorded first.
  let (fine, said) = run("$NV snapshot $ONE >/dev/null; $NV status $ONE 2>/dev/null; $NV status $TWO 2>/dev/null");
  assert!(fine && said.is_empty(), "nothing is left as a difference: {said}");
}

#[test]
fn a_merge_keeps_what_each_side_did_to_a_files_mode() {
  let Some((root, url)) = shared_file("mode") else { return };
  let (mut ann, mut bob, mut cat) =
    (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url), Peer::new(&root, "cat", &[], &url));
  ann.write("a.txt", "one\nstart\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  // Ann makes the file one to run; Bob, who has not seen that, changes a line of it.
  sh(&ann.dir, "chmod +x shared.txt");
  ann.commit("ann: executable");
  ann.push().unwrap();
  replace_line(&bob, "shared.txt", 15, "bob's line");
  bob.commit("bob: a line");
  assert!(bob.push().is_err());
  assert_eq!(bob.sync().unwrap().merged, 1);
  bob.push().unwrap();
  for peer in [&mut ann, &mut cat] {
    peer.sync().unwrap();
    assert_eq!(sh(&peer.dir, "test -x shared.txt && grep -c \"bob's line\" shared.txt").trim(), "1", "both the mode and the line");
  }
  // Where the text has to be settled by a person, the mode does not: it is on the file already.
  sh(&ann.dir, "chmod -x shared.txt");
  replace_line(&ann, "shared.txt", 8, "ann's eight");
  ann.commit("ann: not executable, and a line");
  ann.push().unwrap();
  replace_line(&bob, "shared.txt", 8, "bob's eight");
  bob.commit("bob: the same line");
  assert!(bob.push().is_err());
  assert_eq!(bob.sync().unwrap().conflicts, vec!["shared.txt".to_string()]);
  assert_eq!(sh(&bob.dir, "test -x shared.txt && echo runs || echo plain").trim(), "plain");
  let settled: String = bob
    .read("shared.txt")
    .unwrap()
    .lines()
    .filter(|l| !l.starts_with("<<<<<<<") && !l.starts_with("=======") && !l.starts_with(">>>>>>>") && *l != "ann's eight")
    .map(|l| format!("{l}\n"))
    .collect();
  bob.write("shared.txt", &settled);
  bob.commit("settled");
  bob.push().unwrap();
  cat.sync().unwrap();
  assert_eq!(sh(&cat.dir, "test -x shared.txt && echo runs || echo plain; grep -c \"bob's eight\" shared.txt").trim(), "plain\n1");
  sh(&cat.dir, "chmod +x shared.txt");
  cat.commit("cat: executable again");
  cat.push().unwrap();
  for peer in [&mut ann, &mut bob] {
    peer.sync().unwrap();
  }
  // The other way about: the one who syncs changed the mode, the other the text.
  sh(&cat.dir, "chmod -x shared.txt");
  cat.commit("cat: not executable");
  replace_line(&ann, "shared.txt", 3, "ann's line");
  ann.commit("ann: a line");
  ann.push().unwrap();
  assert!(cat.push().is_err());
  cat.sync().unwrap();
  cat.push().unwrap();
  bob.sync().unwrap();
  assert_eq!(sh(&bob.dir, "test -x shared.txt || grep -c \"ann's line\" shared.txt").trim(), "1");
}

/// The messages of the ref's commits as a fresh workspace finds them, newest first.
fn history(peer: &mut Peer) -> Vec<String> {
  let mut out = Vec::new();
  let mut at = peer.ws.pushed;
  while let Some(id) = at {
    let commit = newvcs::commit::Commit::load(&mut peer.store, &id).unwrap();
    out.push(String::from_utf8_lossy(&commit.rest).lines().last().unwrap_or_default().to_string());
    at = commit.parents.first().copied();
  }
  out
}

#[test]
fn a_push_leaves_what_was_edited_after_the_commit_as_it_is() {
  let Some((root, url)) = shared_file("after-commit") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("seed.txt", "s\n");
  ann.commit("start");
  ann.push().unwrap();
  // Committed, then edited again, then pushed: the edit is not a conflict with one's own commit.
  ann.write("f.txt", "v1\n");
  ann.commit("c1");
  ann.write("f.txt", "v2\n");
  let pushed = ann.push().unwrap();
  assert!(pushed.synced.conflicts.is_empty(), "{pushed:?}");
  assert_eq!(ann.read("f.txt").as_deref(), Some("v2\n"));
  assert_eq!(workspace::status(&ann.ws, Look::Everywhere).unwrap().0.len(), 0, "the edit is recorded, on top of the commit");
  assert_ne!(ann.ws.head, ann.ws.base);
  // Committed, then removed, then pushed: the file stays removed, and nothing is pushed twice.
  ann.commit("c1 again as v2");
  ann.push().unwrap();
  ann.write("g.txt", "g\n");
  ann.commit("c2");
  std::fs::remove_file(ann.dir.join("g.txt")).unwrap();
  ann.push().unwrap();
  assert_eq!(ann.read("g.txt"), None);
  let again = ann.push().unwrap();
  assert_eq!((again.updated, again.rebased), (0, 0), "{again:?}");
  // The same with bytes that are not text: the push is not reported refused when it landed.
  ann.commit("g removed");
  ann.push().unwrap();
  std::fs::write(ann.dir.join("x.bin"), [0u8, 1, 2, 3]).unwrap();
  ann.commit("bin");
  std::fs::write(ann.dir.join("x.bin"), [0u8, 9, 9, 9]).unwrap();
  ann.push().unwrap();
  assert_eq!(std::fs::read(ann.dir.join("x.bin")).unwrap(), [0u8, 9, 9, 9]);
  ann.commit("bin 2");
  ann.push().unwrap();
  let mut fresh = Peer::new(&root, "fresh", &[], &url);
  fresh.sync().unwrap();
  assert_eq!(std::fs::read(fresh.dir.join("x.bin")).unwrap(), [0u8, 9, 9, 9]);
  assert_eq!(fresh.read("f.txt").as_deref(), Some("v2\n"));
  assert_eq!(fresh.read("g.txt"), None);
  assert_eq!(history(&mut fresh)[..7], ["bin 2", "bin", "g removed", "c2", "c1 again as v2", "c1", "start"]);
}

#[test]
fn a_workspace_moved_back_does_not_undo_what_others_pushed() {
  let Some((root, url)) = shared_file("moved-back") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("one.txt", "one\n");
  ann.commit("a: one");
  ann.push().unwrap();
  bob.sync().unwrap();
  let at_one = bob.ws.head.unwrap();
  ann.write("two.txt", "two\n");
  ann.commit("a: two");
  ann.push().unwrap();
  bob.sync().unwrap();
  // Bob goes back a commit, as `git reset --hard HEAD~1` does.
  workspace::switch(&mut bob.store, &mut bob.ws, at_one).unwrap();
  assert_eq!(bob.read("two.txt"), None);
  ann.write("three.txt", "three\n");
  ann.commit("a: three");
  ann.push().unwrap();
  // Catching up brings back what the ref has; Bob's own commit then goes on top, and removes nothing.
  bob.sync().unwrap();
  assert_eq!(bob.read("two.txt").as_deref(), Some("two\n"));
  bob.write("mine.txt", "mine\n");
  bob.commit("b: mine");
  bob.push().unwrap();
  ann.sync().unwrap();
  assert_eq!((ann.read("two.txt").as_deref(), ann.read("mine.txt").as_deref()), (Some("two\n"), Some("mine\n")));
  assert_eq!(history(&mut ann)[..4], ["b: mine", "a: three", "a: two", "a: one"]);
}

#[test]
fn work_that_cannot_go_on_top_is_set_aside_and_the_workspace_goes_on() {
  let Some((root, url)) = shared_file("set-aside") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("f.txt", "1\n2\n3\n");
  ann.commit("add f");
  ann.push().unwrap();
  bob.sync().unwrap();
  // Bob removes the file and Ann changes it: not something to merge as text.
  std::fs::remove_file(bob.dir.join("f.txt")).unwrap();
  bob.write("other.txt", "bob\n");
  bob.commit("b");
  ann.write("f.txt", "1\n2\n3\n4\n");
  ann.commit("a");
  ann.push().unwrap();
  assert!(bob.push().is_err());
  let refused = bob.sync().unwrap_err();
  assert!(refused.contains("nv restore <dir> pushed"), "{refused}");
  // Setting the work aside is the way out the message names, and it works.
  let aside = workspace::set_aside(&mut bob.store, &mut bob.ws, AUTHOR, Look::Everywhere).unwrap();
  let kept = aside.kept.expect("the work is kept under an id");
  assert_eq!((bob.read("f.txt").as_deref(), bob.read("other.txt")), (Some("1\n2\n3\n"), None));
  bob.sync().unwrap();
  assert_eq!(bob.read("f.txt").as_deref(), Some("1\n2\n3\n4\n"));
  // What was set aside can still be read.
  let listed = workspace::since(&mut bob.store, &bob.ws, kept, Look::Everywhere).unwrap();
  assert!(listed.iter().any(|(path, _)| path == b"other.txt"), "{listed:?}");
  bob.write("other.txt", "bob\n");
  bob.commit("b again");
  bob.push().unwrap();
}

#[test]
fn a_change_of_mind_after_a_commit_survives_the_commit_moving() {
  let Some((root, url)) = shared_file("change-of-mind") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("p1", "base1\n");
  ann.write("gone", "g\n");
  ann.commit("base");
  ann.push().unwrap();
  bob.sync().unwrap();
  bob.write("bx", "x\n");
  bob.commit("bx");
  bob.push().unwrap();
  // Committed, then put back as it was and not committed; a file added and then removed again.
  ann.write("p1", "n\n");
  ann.write("added", "a\n");
  std::fs::remove_file(ann.dir.join("gone")).unwrap();
  ann.commit("n");
  ann.write("p1", "base1\n");
  std::fs::remove_file(ann.dir.join("added")).unwrap();
  ann.write("gone", "g\n");
  ann.sync().unwrap();
  // The files are as Ann left them, and nv knows they differ from the commit.
  assert_eq!((ann.read("p1").as_deref(), ann.read("added"), ann.read("gone").as_deref()), (Some("base1\n"), None, Some("g\n")));
  let base = ann.ws.base.unwrap();
  let pending: Vec<String> = workspace::since(&mut ann.store, &ann.ws, base, Look::Everywhere)
    .unwrap()
    .into_iter()
    .map(|(path, what)| format!("{what} {}", String::from_utf8_lossy(&path)))
    .collect();
  assert_eq!(pending, ["D added", "A gone", "M p1"]);
  ann.push().unwrap();
  ann.commit("back");
  ann.push().unwrap();
  bob.sync().unwrap();
  assert_eq!((bob.read("p1").as_deref(), bob.read("added"), bob.read("gone").as_deref()), (Some("base1\n"), None, Some("g\n")));
}

#[test]
fn a_branch_goes_where_a_sync_or_a_push_takes_its_workspace() {
  let Some((root, url)) = shared_file("branch-along") else { return };
  let mut bob = Peer::new(&root, "bob", &[], &url);
  bob.write("start", "s\n");
  bob.commit("start");
  bob.push().unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  let g = root.join("g");
  let run = |script: &str| sh(&root, &format!("NV={nv}; cd g 2>/dev/null || true; {script}"));
  sh(&root, &format!("{nv} git clone -q repo g && {nv} remote g {url} main && {nv} sync g >/dev/null"));
  run(
    "$NV git switch -q -c other && $NV git switch -q main && echo 1 > g1 && $NV git add -A && $NV git commit -qm g1 && $NV push . >/dev/null",
  );
  bob.sync().unwrap();
  bob.write("bB.txt", "b\n");
  bob.commit("bB");
  bob.push().unwrap();
  // This push is put on a newer tip: the commit gets another id, and the branch has to follow it.
  run("echo 2 > g2 && $NV git add -A && $NV git commit -qm g2 && $NV push . >/dev/null");
  run("echo 3 > g3 && $NV git add -A && $NV git commit -qm g3 && echo 4 > g4 && $NV git add -A && $NV git commit -qm g4");
  assert_eq!(run("$NV git rev-parse main; $NV git rev-parse HEAD").lines().collect::<std::collections::HashSet<_>>().len(), 1);
  run("$NV git switch -q other && $NV git switch -q main");
  assert_eq!(run("$NV git log --format=%s | head -3 | tr '\\n' ' '; ls g3 g4 bB.txt | tr '\\n' ' '"), "g4 g3 g2 bB.txt g3 g4 ");
  // `nv git add`, another edit, then `nv commit`: the index is not left saying the file is gone.
  run("echo 7 > f7 && $NV git add f7 && echo 7b > f7 && $NV commit . c1 >/dev/null");
  assert_eq!(run("$NV git status --short; echo 8 > f8; $NV git add -A; $NV git status --short"), "A  f8\n");
  run("$NV git commit -qm c2 && $NV push . >/dev/null");
  bob.sync().unwrap();
  assert_eq!((bob.read("f7").as_deref(), bob.read("f8").as_deref()), (Some("7b\n"), Some("8\n")));
  assert!(g.join("f7").exists());
}

fn committed(peer: &mut Peer, path: &str) -> Option<String> {
  let root = newvcs::commit::root_of(&mut peer.store, &peer.ws.base.unwrap()).unwrap()?;
  let entry = newvcs::manifest::lookup(&mut peer.store, root, path.as_bytes()).unwrap()?;
  Some(String::from_utf8_lossy(&peer.store.get(&entry.id).unwrap().unwrap()).into_owned())
}

fn pending(peer: &mut Peer) -> Vec<String> {
  let base = peer.ws.base.unwrap();
  workspace::since(&mut peer.store, &peer.ws, base, Look::Everywhere)
    .unwrap()
    .into_iter()
    .map(|(path, what)| format!("{what} {}", String::from_utf8_lossy(&path)))
    .collect()
}

#[test]
fn a_sync_merges_what_was_committed_and_keeps_what_was_not_apart() {
  let Some((root, url)) = shared_file("two-layers") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("start", "s\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  // Bob changes a line near the bottom of the shared file and pushes.
  replace_line(&bob, "shared.txt", 19, "line 19 bob");
  bob.commit("b 19");
  bob.push().unwrap();
  // Ann commits a change near the top, then changes her mind without committing; and edits further down, uncommitted.
  replace_line(&ann, "shared.txt", 2, "line 2 ann");
  ann.commit("a commits line 2");
  replace_line(&ann, "shared.txt", 2, "line 2");
  replace_line(&ann, "shared.txt", 10, "line 10 not committed");
  let synced = ann.sync().unwrap();
  assert!(synced.conflicts.is_empty(), "{synced:?}");
  // The commit holds what was committed, merged with Bob's; the files hold Ann's later edits on top, as pending changes.
  let in_commit = committed(&mut ann, "shared.txt").unwrap();
  assert!(in_commit.contains("line 2 ann\n") && in_commit.contains("line 19 bob\n") && !in_commit.contains("not committed"), "{in_commit}");
  let on_disk = ann.read("shared.txt").unwrap();
  assert!(on_disk.contains("line 2\n") && on_disk.contains("line 10 not committed\n") && on_disk.contains("line 19 bob\n"), "{on_disk}");
  assert_eq!(pending(&mut ann), ["M shared.txt"]);
  // Pushed, the ref has the commit and not the uncommitted edits.
  ann.push().unwrap();
  bob.sync().unwrap();
  let bobs = bob.read("shared.txt").unwrap();
  assert!(bobs.contains("line 2 ann\n") && !bobs.contains("not committed"), "{bobs}");
  assert_eq!(pending(&mut ann), ["M shared.txt"]);

  // Both made the file executable; Ann also committed an edit and then took it back, uncommitted.
  let exec = |peer: &Peer| {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(peer.dir.join("a.txt"), std::fs::Permissions::from_mode(0o755)).unwrap();
  };
  ann.commit("a: the rest");
  ann.push().unwrap();
  bob.sync().unwrap();
  exec(&bob);
  bob.commit("b +x");
  bob.push().unwrap();
  exec(&ann);
  let before = ann.read("a.txt").unwrap();
  ann.write("a.txt", &format!("{before}ann\n"));
  ann.commit("a: +x and a line");
  ann.write("a.txt", &before);
  ann.sync().unwrap();
  assert_eq!(ann.read("a.txt").unwrap(), before);
  assert_eq!(pending(&mut ann), ["M a.txt"], "the files differ from the commit, and nv knows");

  // Bob removes a file Ann has committed an edit to and then removed without committing: not something to merge.
  ann.commit("a: line taken back");
  ann.push().unwrap();
  bob.sync().unwrap();
  std::fs::remove_file(bob.dir.join("start")).unwrap();
  bob.commit("b removes start");
  bob.push().unwrap();
  ann.write("start", "s\nedited\n");
  ann.commit("a edits start");
  std::fs::remove_file(ann.dir.join("start")).unwrap();
  let refused = ann.sync().unwrap_err();
  assert!(refused.contains("cannot be merged as text") && refused.contains("start"), "{refused}");
  assert_eq!(ann.read("start"), None, "nothing was touched");
}

#[test]
fn what_a_seventh_reviewer_found_in_pushing_stays_fixed() {
  let Some((root, url)) = shared_file("seventh") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  // A workspace that looked for the ref before there was one has somewhere to set its work aside to.
  assert_eq!(bob.sync().unwrap(), Synced::default());
  ann.write("a.txt", "one\nann\n");
  ann.commit("a1");
  ann.push().unwrap();
  std::fs::remove_file(bob.dir.join("a.txt")).unwrap();
  bob.commit("b removes");
  assert!(bob.sync().is_err());
  workspace::set_aside(&mut bob.store, &mut bob.ws, AUTHOR, Look::Everywhere).unwrap();
  bob.sync().unwrap();
  assert_eq!(bob.read("a.txt").as_deref(), Some("one\nann\n"));
  // A push that landed says so, though catching up afterwards cannot be done.
  ann.write("shared.txt", "all new\n");
  ann.commit("a rewrites shared");
  ann.push().unwrap();
  bob.write("b.txt", "b\n");
  bob.commit("b adds b.txt");
  std::fs::remove_file(bob.dir.join("shared.txt")).unwrap();
  let said = bob.push().unwrap_err();
  assert!(said.contains("the push landed"), "{said}");
  ann.sync().unwrap();
  assert_eq!(ann.read("b.txt").as_deref(), Some("b\n"));
  bob.write("shared.txt", "all new\n");
  // Sent again, the push gets the answer it got: the commit is on the ref once.
  bob.push().unwrap();
  bob.push().unwrap();
  assert_eq!(history(&mut bob).iter().filter(|said| *said == "b adds b.txt").count(), 1);
  // Undoing a catching-up is not offered once the workspace has committed since.
  ann.write("c.txt", "c\n");
  ann.commit("a adds c");
  ann.push().unwrap();
  bob.write("mine.txt", "m\n");
  bob.sync().unwrap();
  bob.commit("made after the sync");
  let refused = workspace::restore_before_sync(&mut bob.store, &mut bob.ws, AUTHOR, Look::Everywhere).unwrap_err();
  assert!(refused.contains("since it last caught up"), "{refused}");
  assert_eq!(bob.read("mine.txt").as_deref(), Some("m\n"));
}

#[test]
fn a_git_repository_follows_a_sync_and_a_merge_is_not_pushed() {
  let Some((root, url)) = shared_file("adopted-sync") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("start", "s\n");
  ann.commit("start");
  ann.push().unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  // A Git repository with nv beside it, on the same ref.
  sh(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && {nv} adopt . >/dev/null && {nv} remote . {url} main && {nv} sync . >/dev/null"
    ),
  );
  // Two commits to one file arrive at once: Git's history needs both versions of it.
  ann.write("a.txt", "a1\n");
  ann.commit("a1");
  ann.push().unwrap();
  ann.write("a.txt", "a2\n");
  ann.commit("a2");
  ann.push().unwrap();
  assert_eq!(
    sh(
      &root,
      &format!(
        "cd c && {nv} sync . >/dev/null 2>&1; {nv} check . | tail -1; git log --format=%s | head -2 | tr '\\n' ' '; git status --porcelain; cat a.txt"
      )
    ),
    "in step\na2 a1 a2\n"
  );
  // A merge of two local lines of commits is not something a ref can hold: refused, nothing sent.
  sh(&root, &format!("{nv} git clone -q repo g && {nv} remote g {url} main && {nv} sync g >/dev/null"));
  let run = |script: &str| sh(&root, &format!("NV={nv}; cd g; {script}"));
  run(
    "$NV git switch -q -c feat && echo f > bf.txt && $NV git add bf.txt && $NV git commit -qm bf && $NV git switch -q main && echo m > bm.txt && $NV git add bm.txt && $NV git commit -qm bm && $NV git merge -q -m mrg feat",
  );
  assert!(run("$NV push . 2>&1 || true").contains("is a merge"));
  ann.sync().unwrap();
  assert_eq!(ann.read("bf.txt"), None);
}

#[test]
fn what_an_eighth_reviewer_found_in_syncing_stays_fixed() {
  let Some((root, url)) = shared_file("eighth") else { return };
  let (mut ann, mut bob, mut cat) =
    (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url), Peer::new(&root, "cat", &[], &url));
  // Ann looked for the ref before there was one; Bob starts it; Ann's work cannot go on top and is set aside.
  assert_eq!(ann.sync().unwrap(), Synced::default());
  bob.write("shared.txt", "other\n");
  bob.commit("b");
  bob.push().unwrap();
  std::fs::remove_file(ann.dir.join("shared.txt")).unwrap();
  ann.commit("a removes shared");
  assert!(ann.push().is_err() && ann.sync().is_err());
  let pushed = workspace::state_named(&mut ann.store, &ann.ws, "pushed").expect("somewhere to set the work aside to");
  assert_eq!(Some(pushed), ann.ws.start);
  workspace::set_aside(&mut ann.store, &mut ann.ws, AUTHOR, Look::Everywhere).unwrap();
  ann.sync().unwrap();
  assert_eq!(ann.read("shared.txt").as_deref(), Some("other\n"));
  cat.sync().unwrap();

  // A push that landed while catching up could not be done: the next commit stands on it, with no conflict against oneself.
  cat.write("other.txt", "c0\n");
  cat.commit("c: adds other.txt");
  cat.push().unwrap();
  ann.sync().unwrap();
  bob.sync().unwrap();
  cat.write("other.txt", "cat\n");
  cat.commit("c: other.txt");
  cat.push().unwrap();
  bob.write("shared.txt", "other\nv1\n");
  bob.commit("b1: v1");
  // Not committed, and not something to merge with the edit the ref has taken.
  std::fs::remove_file(bob.dir.join("other.txt")).unwrap();
  let said = bob.push().unwrap_err();
  assert!(said.contains("the push landed"), "{said}");
  // The removal is given up, and work goes on.
  let base = bob.ws.base.unwrap();
  workspace::restore_to(&mut bob.store, &mut bob.ws, base, AUTHOR, Look::Everywhere).unwrap();
  bob.write("shared.txt", "other\nv2\n");
  bob.commit("b2: v2");
  let synced = bob.push().or_else(|_| bob.sync().map(|synced| remote::Pushed { synced, ..Default::default() })).unwrap();
  assert!(synced.synced.conflicts.is_empty(), "{synced:?}");
  bob.push().unwrap();
  ann.sync().unwrap();
  assert_eq!((ann.read("shared.txt").as_deref(), ann.read("other.txt").as_deref()), (Some("other\nv2\n"), Some("cat\n")));
  assert_eq!(history(&mut ann)[..3], ["b2: v2", "b1: v1", "c: other.txt"]);

  // A commit that makes the very change the ref already has is not kept as a commit of nothing.
  cat.sync().unwrap();
  cat.write("shared.txt", "other\nsame\n");
  cat.write("more.txt", "m\n");
  cat.commit("c: same, and more");
  cat.push().unwrap();
  ann.write("shared.txt", "other\nsame\n");
  ann.commit("a: the same edit");
  let synced = ann.sync().unwrap();
  assert_eq!(synced.superseded, 1, "{synced:?}");
  assert_eq!(ann.ws.base, ann.ws.pushed);
  let again = ann.push().unwrap();
  assert_eq!((again.updated, again.rebased), (0, 0), "{again:?}");
}

/// Seventy-second round: Git's index holding a conflict unsettled (`git cherry-pick -n`, `git merge
/// --squash` that stopped), `nv push` landed and its catch-up wrote the ref's change into the file
/// holding Git's markers and settled Git's index for it, and the commit that concluded Git's work
/// left the branch's change out. A sync refused; a push refuses too, before anything is sent.
#[test]
fn a_push_waits_for_a_conflict_gits_index_holds() {
  for (n, stop) in ["git cherry-pick -n side", "git merge -q --squash side"].iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("push-unsettled-{n}")) else { return };
    let mut ann = Peer::new(&root, "ann", &[], &url);
    ann.write("x.txt", "x\n");
    ann.commit("start");
    ann.push().unwrap();
    let nv = env!("CARGO_BIN_EXE_nv");
    sh(
      &root,
      &format!(
        "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && {nv} adopt . >/dev/null && {nv} remote . {url} main && {nv} sync . >/dev/null"
      ),
    );
    let c = |script: &str| sh(&root, &format!("NV={nv}; cd c; {script}"));
    c("git switch -qc side && echo side > x.txt && echo s > s.txt && git add -A && git commit -qm side && git switch -q main");
    c("echo mine > x.txt && git commit -qam mine && $NV push . >/dev/null");
    ann.sync().unwrap();
    ann.write("x.txt", "ann\n");
    ann.commit("ann");
    ann.push().unwrap();
    c("echo n > n.txt && git add n.txt && git commit -qm n");
    c(&format!("{stop} >/dev/null 2>&1 || true"));
    let before = c("git ls-files -s x.txt; cat x.txt");
    let said = c("$NV push . 2>&1 && echo 'exit 0' || echo \"exit $?\"");
    assert!(!said.contains("exit 0") && said.contains("Git is in the middle of"), "{stop}: {said}");
    assert_eq!(c("git ls-files -s x.txt; cat x.txt"), before, "{stop}: {said}");
  }
}

#[test]
fn git_beside_nv_is_never_left_where_its_next_commit_undoes_someone() {
  let Some((root, url)) = shared_file("git-along") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("start", "s\n");
  ann.commit("start");
  ann.push().unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && {nv} adopt . >/dev/null && {nv} remote . {url} main && {nv} sync . >/dev/null"
    ),
  );
  let c = |script: &str| sh(&root, &format!("NV={nv}; cd c; {script}"));
  // Ann changes a line; the Git user changes the same one, syncs, and undoes the sync.
  replace_line(&ann, "shared.txt", 5, "line 5 ann");
  ann.commit("a5");
  ann.push().unwrap();
  c(
    "sed -i.orig 's/^line 5$/line 5 c/' shared.txt && rm shared.txt.orig && git commit -qam c5 && { $NV sync . >/dev/null 2>&1 || true; } && $NV restore . before-sync >/dev/null",
  );
  // Git is back where nv is, at once: a plain commit now is a commit on c5, not a revert of a5.
  assert_eq!(c("git log -1 --format=%s; git status --porcelain"), "c5\n");
  c(
    "echo typo >> other.txt && git add other.txt && git commit -qm 'fix typo' && ($NV push . >/dev/null 2>&1 || true) && ($NV sync . >/dev/null 2>&1 || true)",
  );
  ann.sync().ok();
  assert!(
    ann.read("shared.txt").unwrap().contains("line 5 ann") || ann.read("shared.txt").unwrap().contains("<<<<<<<"),
    "Ann's line is not silently gone"
  );

  // A sync killed while it brings Git along: the next command finishes it, index and all. (In a
  // Git repository of its own, with no work of its own: what is checked is only that Git follows.)
  sh(
    &root,
    &format!(
      "git clone -q repo d && cd d && git config user.name d && git config user.email d@example.com && {nv} adopt . >/dev/null && {nv} remote . {url} main && {nv} sync . >/dev/null"
    ),
  );
  let c = |script: &str| sh(&root, &format!("NV={nv}; cd d; {script}"));
  for round in 0..40 {
    ann.sync().unwrap();
    ann.write("f1", &format!("f1 {round}\n"));
    ann.write("f2", &format!("f2 {round}\n"));
    ann.commit(&format!("a {round}"));
    ann.push().unwrap();
    let pause = 20 + (round * 7) % 90;
    c(&format!(
      "$NV sync . >/dev/null 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,{pause}/1000)'; kill -9 $pid 2>/dev/null || true; wait $pid 2>/dev/null || true"
    ));
    c("$NV sync . >/dev/null 2>&1 || $NV restore . before-sync >/dev/null 2>&1 || true");
    let state = c("$NV check . | tail -1; git status --porcelain | grep -v '^??' || true");
    assert_eq!(state, "in step\n", "round {round}: Git is not where nv is");
  }
}

#[test]
fn a_push_that_landed_unheard_is_known_for_this_workspaces_own() {
  let Some((root, url)) = shared_file("unheard") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("afile", "A\n");
  ann.commit("a0");
  ann.push().unwrap();
  bob.sync().unwrap();
  bob.write("fb", "v0\n");
  bob.commit("b0");
  bob.push().unwrap();
  ann.sync().unwrap();
  ann.write("afile", "A2\n");
  ann.commit("a1");
  ann.push().unwrap();
  // Bob's push lands on the newer tip, and Bob never hears so (killed): his workspace is as before it.
  bob.write("fb", "v1\n");
  bob.commit("b1");
  let before = std::fs::read(bob.dir.join(".nv/workspace")).unwrap();
  bob.push().unwrap();
  std::fs::write(bob.dir.join(".nv/workspace"), &before).unwrap();
  bob.ws = Workspace::open(&bob.dir).unwrap();
  // Another commit of his own on top, and a sync: no conflict with himself.
  bob.write("fb", "v2\n");
  bob.commit("b2");
  let synced = bob.sync().unwrap();
  assert!(synced.conflicts.is_empty(), "{synced:?}");
  assert_eq!(bob.read("fb").as_deref(), Some("v2\n"));
  bob.push().unwrap();
  ann.sync().unwrap();
  assert_eq!((ann.read("fb").as_deref(), ann.read("afile").as_deref()), (Some("v2\n"), Some("A2\n")));
  let said = history(&mut ann);
  assert_eq!(said.iter().filter(|s| *s == "b1").count(), 1, "{said:?}");
  assert_eq!(said[0], "b2", "{said:?}");
}

#[test]
fn what_a_tenth_reviewer_found_in_pushing_stays_fixed() {
  let Some((root, url)) = shared_file("tenth") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let mut bob = Peer::new(&root, "bob", &[], &url);
  bob.write("start", "s\n");
  bob.commit("start");
  bob.push().unwrap();
  sh(&root, &format!("{nv} git clone -q repo a && {nv} remote a {url} main && {nv} sync a >/dev/null"));
  let a = |script: &str| sh(&root, &format!("NV={nv}; cd a; {script}"));
  // After a look in Git's terms, a command killed in its first moments never makes what is not
  // committed the workspace's commit.
  a("sed -i.orig 's/^line 1$/committed/' shared.txt && rm shared.txt.orig && $NV commit . c1 >/dev/null && $NV push . >/dev/null");
  for round in 0..60 {
    a(&format!(
      "sed -i.orig 's/^line 3.*$/line 3 not committed {round}/' shared.txt && rm shared.txt.orig && $NV mark . m >/dev/null && $NV git status --short >/dev/null"
    ));
    let pause = round % 7;
    a(&format!(
      "$NV push . >/dev/null 2>&1 & p=$!; perl -e 'select(undef,undef,undef,{pause}/1000)'; kill -9 $p 2>/dev/null || true; wait $p 2>/dev/null || true"
    ));
    assert_eq!(a("$NV git log -1 --format=%s"), "c1\n", "round {round}: the last commit is not the one made");
    assert!(a("$NV since . base").contains("shared.txt"), "round {round}: the edit is no longer pending");
  }
  a("$NV push . >/dev/null 2>&1 || true");
  bob.sync().unwrap();
  assert!(!bob.read("shared.txt").unwrap().contains("not committed"), "nothing uncommitted reached the ref");

  // A commit a sync put on another's tip, pushed and landed unheard, then a commit of the same lines: no conflict with oneself.
  a("($NV restore . base >/dev/null 2>&1 || true) && ($NV sync . >/dev/null 2>&1 || true)");
  bob.sync().unwrap();
  bob.write("g.txt", "b\n");
  bob.commit("b1");
  bob.push().unwrap();
  a(
    "sed -i.orig 's/^line 7$/A1/' shared.txt && rm shared.txt.orig && $NV commit . a1 >/dev/null && $NV sync . >/dev/null && cp .nv/workspace ../a-before && $NV push . >/dev/null && cp ../a-before .nv/workspace",
  );
  a("sed -i.orig 's/^A1$/A1b/' shared.txt && rm shared.txt.orig && $NV commit . a3 >/dev/null");
  let said = a("$NV push . 2>&1 || $NV sync . 2>&1; true");
  assert!(!said.contains("same lines"), "{said}");
  a("$NV push . >/dev/null 2>&1 || true");
  bob.sync().unwrap();
  assert!(bob.read("shared.txt").unwrap().contains("A1b\n"));

  // A file with a sync's markers is not committed with `nv git` (the oracle of formal/stop), nor pushed.
  let refused = a(
    "printf 'x\\n<<<<<<< yours\\nmine\\n=======\\ntheirs\\n>>>>>>> theirs\\n' > m.txt && $NV git add m.txt && $NV git commit -qm markers 2>&1 || true",
  );
  assert!(refused.contains("markers"), "{refused}");
  let refused = a("$NV commit . markers 2>&1 || true");
  assert!(refused.contains("markers"), "{refused}");
}

#[test]
fn what_an_eleventh_reviewer_found_in_syncing_stays_fixed() {
  let Some((root, url)) = shared_file("eleventh") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let mut bob = Peer::new(&root, "bob", &[], &url);
  bob.write("start", "s\n");
  bob.commit("start");
  bob.push().unwrap();
  for name in ["a", "c"] {
    sh(&root, &format!("{nv} git clone -q repo {name} && {nv} remote {name} {url} main && {nv} sync {name} >/dev/null"));
  }
  let run = |name: &str, script: &str| {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("NV={nv}; cd {name}; {script}"))
        .current_dir(&root)
        .env("GIT_AUTHOR_NAME", "a")
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", "c")
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
  };
  // After a sync that left a conflict, the commit there is the ref's, made by someone else: amending
  // it would put this workspace's resolution in that writer's commit, and a later sync would take
  // the two for one another's. Refused, as Git refuses it in a merge that stopped.
  replace_line(&bob, "shared.txt", 1, "B1");
  replace_line(&bob, "shared.txt", 3, "B1");
  bob.commit("b");
  bob.push().unwrap();
  let line = |n: usize, to: &str| format!("sed -i.orig '{n}s/.*/{to}/' shared.txt && rm shared.txt.orig");
  run("a", &format!("{} && $NV commit . a1 >/dev/null", line(1, "A1")));
  assert_ne!(run("a", "$NV push . 2>&1").0, 0);
  let (code, said) = run("a", "$NV sync . 2>&1");
  assert_eq!(code, 1, "{said}");
  // Settled by hand: the conflicting lines become one, and the rest is as the sync merged it.
  run(
    "a",
    "awk '/^<<<<<<< /{print \"A1 resolved\"; skip=1; next} /^>>>>>>> /{skip=0; next} !skip' shared.txt > s && mv s shared.txt && $NV git add -A",
  );
  let (code, said) = run("a", "$NV git commit --amend -m A1resolved 2>&1");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("cannot amend"), "{said}");
  let (code, said) = run("a", "$NV git commit -qm resolved 2>&1 && $NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  // A third writer's change to another line is not undone by anyone's next sync.
  let (code, said) = run("c", &format!("$NV sync . >/dev/null && {} && $NV commit . c1 >/dev/null && $NV push . 2>&1", line(3, "C1")));
  assert_eq!(code, 0, "{said}");
  let (code, said) =
    run("a", &format!("{} && $NV commit . a2 >/dev/null && ($NV push . 2>&1 || ($NV sync . 2>&1 && $NV push . 2>&1))", line(5, "A2")));
  assert_eq!(code, 0, "{said}");
  bob.sync().unwrap();
  let shared = bob.read("shared.txt").unwrap();
  assert_eq!(shared.lines().take(5).collect::<Vec<_>>(), ["A1 resolved", "line 2", "C1", "line 4", "A2"], "{shared}");

  // Markers are not committed (the oracle of formal/stop: `nv git commit` took them, and only the
  // push refused): the commit refuses, and what was staged stays staged.
  let (code, said) = run(
    "a",
    "printf 'x\\n<<<<<<< yours\\nmine\\n=======\\ntheirs\\n>>>>>>> theirs\\n' > m.txt && $NV git add m.txt && $NV git commit -qm markers 2>&1",
  );
  // Refused as what nv does not do, with its own words: Git commits them (dogfooding).
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("markers") && said.starts_with("nv: "), "{said}");
  assert!(run("a", "$NV git diff --cached --name-only").1.contains("m.txt"));
  run("a", "echo more > more.txt && $NV git add more.txt");
  let (code, said) = run("a", "echo settled > m.txt && $NV git add m.txt && $NV git commit -qm settled && $NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  bob.sync().unwrap();
  assert_eq!((bob.read("m.txt").as_deref(), bob.read("more.txt").as_deref()), (Some("settled\n"), Some("more\n")));

  // Beside Git, a lock Git left behind: the sync is refused before it writes a file, not after.
  sh(
    &root,
    &format!(
      "git clone -q repo g && cd g && git config user.name g && git config user.email g@example.com && {nv} adopt . >/dev/null && {nv} remote . {url} main && {nv} sync . >/dev/null"
    ),
  );
  bob.write("from-bob.txt", "b\n");
  bob.commit("from bob");
  bob.push().unwrap();
  let before = run("g", "ls; git status --porcelain; git rev-parse HEAD; cksum < .git/index").1;
  let (code, said) = run("g", "touch .git/HEAD.lock && $NV sync . 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains(".git/HEAD.lock"), "{said}");
  assert_eq!(run("g", "rm .git/HEAD.lock; ls; git status --porcelain; git rev-parse HEAD; cksum < .git/index").1, before);
  let (code, said) = run("g", "$NV sync . >/dev/null 2>&1 && cat from-bob.txt && git status --porcelain");
  assert_eq!((code, said.as_str()), (0, "b\n"));
}

/// Found by the model in `formal/sync`: a push that landed unheard, then more work on the same
/// lines, then a sync after another writer changed the file elsewhere.
#[test]
fn work_after_a_push_that_landed_unheard_is_merged_on_what_that_push_left() {
  let Some((root, url)) = shared_file("model-landed") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let mut bob = Peer::new(&root, "bob", &[], &url);
  bob.write("start", "s\n");
  bob.commit("start");
  bob.push().unwrap();
  sh(&root, &format!("{nv} git clone -q repo a && {nv} remote a {url} main && {nv} sync a >/dev/null"));
  let a = |script: &str| sh(&root, &format!("NV={nv}; cd a; {script}"));
  let line = |n: usize, to: &str| format!("sed -i.orig '{n}s/.*/{to}/' shared.txt && rm shared.txt.orig");
  // The push lands, and this workspace never hears so.
  let unheard = "cp .nv/workspace ../a-before && $NV push . >/dev/null && cp ../a-before .nv/workspace";
  for (round, (again, wanted)) in [("line 1", "line 1"), ("A again", "A again")].into_iter().enumerate() {
    a(&format!("{} && $NV commit . c1 >/dev/null && {unheard}", line(1, &format!("A {round}"))));
    a(&format!("{} && $NV commit . c2 >/dev/null", line(1, again)));
    bob.sync().unwrap();
    replace_line(&bob, "shared.txt", 20, &format!("bob {round}"));
    bob.commit("bob");
    bob.push().unwrap();
    // Line 1 is what this workspace made it last, on top of its own push; nobody else touched it.
    let said = a("($NV sync . 2>&1 || true); head -1 shared.txt; tail -1 shared.txt; cat .nv/conflicts 2>/dev/null || true");
    assert!(said.ends_with(&format!("{wanted}\nbob {round}\n")), "round {round}: {said}");
    a("$NV push . >/dev/null");
    bob.sync().unwrap();
    assert_eq!(bob.read("shared.txt").unwrap().lines().next(), Some(wanted), "round {round}");
  }
}

/// What a committer reads at each step says where the ref is and what to do next, in the words
/// of the commands it is to use: round 1 of `eval/commit-agents` found each of these missing.
#[test]
fn what_a_committer_reads_names_the_ref_and_what_to_do_next() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-words");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/words-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src
      printf 'one\ntwo\nthree\n' > f.txt
      printf '[checks.unit]\nrun = "true"\n\n[commit]\neach = true\n' > nv.toml
      git add -A && git commit -q -m seed && cd ..
      {nv} git clone -q src ann && {nv} git clone -q src bob
      {nv} remote ann {url} main && {nv} remote bob {url} main
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  // Ann starts the ref: the push says how many commits, which ref, and where it is now.
  let (_, said) =
    run("ann", "sed -i.orig 's/one/ann one/' f.txt && rm f.txt.orig && $NV commit . 'Ann edits one' >/dev/null && $NV push .");
  let tip = run("ann", "$NV git log -1 --format=%h").1;
  assert!(
    said.contains("nothing else came from the ref") && !said.contains("0 files written") && !said.contains("linked directories"),
    "a push that brought nothing, from a workspace of no links, says so and no more: {said}"
  );
  assert!(
    said.contains(&format!("pushed 1 commit: 1 as they were, 0 put on a newer tip; `main` on {url} is now at {}", tip.trim())),
    "{said}"
  );
  // Git's status speaks of the ref nv pushes to, not of the repository it was cloned from.
  let (_, said) = run("ann", "$NV git status");
  assert!(said.contains(&format!("Your branch is up to date with 'main' at {url}, as last seen.")), "{said}");
  let (_, said) = run("ann", "echo four >> f.txt && $NV commit . 'Ann adds four' >/dev/null && $NV git status");
  assert!(said.contains(&format!("Your branch is ahead of 'main' at {url} by 1 commit, as last seen.\n  (use \"nv push\"")), "{said}");
  // Bob changed the same line: refused, with how far the ref went and what to do.
  let (code, said) =
    run("bob", "sed -i.orig 's/one/bob one/' f.txt && rm f.txt.orig && $NV commit . 'Bob edits one' >/dev/null && $NV push .");
  assert_eq!(code, 2, "{said}");
  assert!(
    said.contains("the ref took 1 commit since this workspace last saw it") && said.contains("f.txt") && said.contains("`nv sync`"),
    "{said}"
  );
  // The sync leaves both versions, and says how the settling becomes a commit where each
  // passing state is committed by itself.
  let (code, said) = run("bob", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("once the conditions pass on them, each commit of yours that changed them gets its own version"), "{said}");
  assert!(said.contains("caught up 1 commit:"), "{said}");
  // Until it is settled, `nv pending` says the file is in none of the commits it lists.
  let (_, said) = run("bob", "$NV pending .");
  assert!(said.contains("still holding both versions, and so in none of the commits above: f.txt"), "{said}");
  // A range is refused in words that say what to use instead.
  let (code, said) = run("ann", "$NV git log HEAD~1..HEAD");
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("a range of commits (`HEAD~1..HEAD`)") && said.contains("`nv pending`"), "{said}");
}

/// A file `.gitattributes` gives `merge=union` that two writers each add, new on both sides, is
/// merged by the server as Git and `nv sync` merge it, on an empty base, and the push lands. It
/// was refused: of 1,100 random union pushes of the thirteenth round's third pass, 8 were.
#[test]
fn a_union_file_new_on_both_sides_is_merged_on_the_server_as_a_sync_merges_it() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-union-new");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/union-new-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src
      printf 'start\n' > plain && printf '*.log merge=union\n' > .gitattributes
      git add -A && git commit -q -m seed && cd ..
      for w in ann bob cat; do {nv} git clone -q src $w && {nv} remote $w {url} main; done
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let read = |dir: &str, path: &str| std::fs::read_to_string(root.join(dir).join(path)).unwrap();
  let (code, said) = run("ann", "printf 'ann 1\nann 2\n' > notes.log && $NV commit . 'Ann starts the notes' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("bob", "printf 'bob 1\n' > notes.log && $NV commit . 'Bob starts the notes' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("merged on the server (merge=union): notes.log"), "{said}");
  // As `git merge` with the union driver makes it: the side merged into first, on nothing.
  assert_eq!(read("bob", "notes.log"), "bob 1\nann 1\nann 2\n", "the workspace has what landed");
  // A writer who syncs over the same gets the same bytes from the sync.
  let (code, said) = run("cat", "printf 'cat 1\n' > notes.log && $NV commit . 'Cat starts the notes' >/dev/null && $NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(read("cat", "notes.log"), "cat 1\nbob 1\nann 1\nann 2\n", "{said}");
  let (code, said) = run("ann", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(read("ann", "notes.log"), "bob 1\nann 1\nann 2\n");
}

/// Thirtieth round: the answer to a push the server merged was cut wrong where the merged path's
/// name is not ASCII, and `nv push` said "the server's answer is not JSON" of a push that had
/// landed. The length of the answer was worked out in characters of JavaScript's, not in bytes.
#[test]
fn a_push_merged_on_the_server_is_answered_whole_whatever_its_path_is_named() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-union-named");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/union-named-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src
      printf 'start\n' > 'notes-é.log' && printf '*.log merge=union\n' > .gitattributes
      git add -A && git commit -q -m seed && cd ..
      for w in ann bob; do {nv} git clone -q src $w && {nv} remote $w {url} main; done
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run("ann", "printf 'ann\n' >> notes-é.log && $NV commit . 'Ann adds' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("bob", "printf 'bob\n' >> notes-é.log && $NV commit . 'Bob adds' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("merged on the server (merge=union)") && said.contains("notes-"), "{said}");
  assert_eq!(std::fs::read_to_string(root.join("bob/notes-é.log")).unwrap(), "start\nbob\nann\n", "the workspace has what landed");
}

/// Two writers who each add an entry to a list `.gitattributes` gives `merge=union` do not leave
/// each other a conflict, nor a sync to make: the server merges the list as `nv sync` would, the
/// push lands, and the conditions are run on what it made (rounds 2 and 3 of `eval/commit-agents`).
#[test]
fn entries_added_to_a_union_list_by_two_writers_are_both_kept_and_checked() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-union");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/union-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src
      printf 'start\n' > list && printf 'start\n' > plain && printf 'list merge=union\n' > .gitattributes
      printf 'auto = true\n[checks.unit]\nrun = "test $(grep -c . list) -ge 2 && ! grep -q \\"<<<<<<<\\" list"\n\n[commit]\neach = true\n' > nv.toml
      git add -A && git commit -q -m seed && cd ..
      for w in ann bob cat dan; do {nv} git clone -q src $w && {nv} remote $w {url} main; done
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let read = |dir: &str, path: &str| std::fs::read_to_string(root.join(dir).join(path)).unwrap();
  let (code, said) = run("ann", "echo ann >> list && $NV commit . 'Ann adds an entry' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  // Bob added to the list too, and never looked: the server keeps both entries, Bob's first, as
  // the sync would have, and Bob's commit lands on Ann's.
  let (code, said) = run("bob", "echo bob >> list && $NV commit . 'Bob adds an entry' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(
    said.contains("pushed 1 commit: 0 as they were, 1 put on a newer tip") && said.contains("merged on the server (merge=union): list"),
    "{said}"
  );
  assert!(
    said.contains("1 file content sent (and 2 the server merged list with)"),
    "what the base was, and the rules, are counted apart: {said}"
  );
  assert!(said.contains("caught up 1 commit:"), "Ann's, not Bob's own as it landed: {said}");
  // And whose commit Bob's was merged with: his message was written before it (twelfth round: a
  // sync that merges says so, a push the server merged did not).
  assert!(said.contains("merged with what these commits did: Ann adds an entry. Your commit's message was written before them"), "{said}");
  assert!(said.contains("the conditions are run on what landed: `nv pending <dir> --wait` says how they end"), "{said}");
  assert_eq!(read("bob", "list"), "start\nbob\nann\n", "the workspace has what landed");
  let tip = run("bob", "$NV git log -1 --format=%h").1;
  assert!(said.contains(&format!("is now at {}", tip.trim())) && !tip.trim().is_empty(), "the push names the tip: {said}");
  assert!(said.contains(&format!("1 put on a newer tip (yours: {})", tip.trim())), "and its own commits as they landed: {said}");
  let (_, said) = run("bob", "$NV pending . --wait");
  assert!(said.starts_with("nothing committed here that is not pushed"), "its own commit is known as landed: {said}");
  assert!(said.ends_with("settled: what is recorded is committed, and passed unit\n"), "what the server made is run on: {said}");
  assert_eq!(run("bob", "$NV git log --format=%s -2").1, "Bob adds an entry\nAnn adds an entry\n");
  // Cat's chain of two, one of which adds to the list, the other to a file nobody else changed.
  let (code, said) = run(
    "cat",
    "echo cat >> list && $NV commit . 'Cat adds an entry' >/dev/null && echo more >> plain && $NV commit . 'Cat edits plain' >/dev/null && $NV push .",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(read("cat", "list"), "start\ncat\nbob\nann\n");
  assert_eq!(run("cat", "$NV git log --format=%s -3").1, "Cat edits plain\nCat adds an entry\nBob adds an entry\n");
  // Everyone who syncs gets the same list, and the same ids.
  let (code, said) = run("ann", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(read("ann", "list"), "start\ncat\nbob\nann\n");
  assert_eq!(run("ann", "$NV git log -1 --format=%H").1, run("cat", "$NV git log -1 --format=%H").1);
  // Where the conditions run behind writes, a sync that puts a commit of one's own on a newer
  // tip says that they are run on it, and where to hear how they end.
  run("cat", "echo c > cat-only && $NV commit . 'Cat adds a file' >/dev/null && $NV push . >/dev/null");
  let (code, said) = run("ann", "echo a > ann-only && $NV commit . 'Ann adds a file' >/dev/null && $NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("the conditions are run on what the sync made: `nv pending <dir> --wait` says how they end"), "{said}");
  let (code, said) = run("ann", "$NV pending . --wait");
  assert!(code == 0 && said.ends_with("passed unit\n"), "{said}");
  // A file without the attribute still clashes, and the push is refused as before.
  run("ann", "echo a2 >> plain && $NV commit . 'Ann edits plain' >/dev/null && $NV push .");
  let (code, said) = run("bob", "echo b2 >> plain && $NV commit . 'Bob edits plain' >/dev/null && $NV push .");
  assert_eq!(code, 2, "{said}");
  let (code, said) = run("bob", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("both sides changed the same lines of: plain"), "{said}");
  // Rules that changed under the pusher are not taken on its word: Dan's list was union when he
  // started, the ref's is not any more, and his push is refused.
  let (code, said) = run(
    "ann",
    "$NV sync . >/dev/null; : > .gitattributes && echo ann2 >> list && $NV commit . 'Ann ends the union' >/dev/null && $NV push .",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("dan", "echo dan >> list && $NV commit . 'Dan adds an entry' >/dev/null && $NV push .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("has changes to the same paths: list"), "{said}");
}

/// With no agent to make the commits again: `nv publish` waits for what is coming, makes the
/// commits not pushed into one at each note, the last under the message it is given, and
/// pushes them.
#[test]
fn publish_makes_a_commit_at_each_note_and_pushes_them() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-publish");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/publish-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && echo start > a
      printf '1\n2\n3\n' > lines
      printf '[checks.unit]\nrun = "true"\n\n[commit]\neach = true\n\n[body]\nrun = "[ -z \\"$NV_BODIES\\" ] || echo \\"$NV_SUBJECT\\" >> \\"$NV_BODIES\\"; echo \\"why $NV_SUBJECT\\"; grep -c ^diff"\n' > nv.toml
      git add -A && git commit -q -m seed && cd ..
      {nv} git clone -q src ws && {nv} remote ws {url} main
      "##
    ),
  );
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join("ws"))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", "dev")
        .env("GIT_AUTHOR_EMAIL", "dev@example.com")
        .env("GIT_COMMITTER_NAME", "dev")
        .env("GIT_COMMITTER_EMAIL", "dev@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  // Two states before a note, one after it: two commits, the first at the note.
  run("echo 1 > b && $NV checkpoint . >/dev/null && echo 2 > c && $NV note . 'Add b and c' && $NV checkpoint . >/dev/null");
  run("echo 3 > d && $NV checkpoint . >/dev/null");
  assert_eq!(run("$NV pending .").1.matches("  git ").count(), 3);
  let (code, said) = run("$NV publish . --message 'Add d'");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("$NV git log --format=%s -3").1, "Add d\nAdd b and c\nseed\n", "{said}");
  assert_eq!(run("$NV git show --name-only --format= HEAD~1").1, "b\nc\n");
  // A body for each, from the `[body]` hook, given the note and the change.
  assert_eq!(run("$NV git log -1 --format=%B HEAD~1").1, "Add b and c\n\nwhy Add b and c\n2\n\n");
  assert!(run("$NV pending .").1.starts_with("nothing committed here that is not pushed"));
  // Without a message for what came after the last note, it goes with the note's commit.
  run("echo 4 > e && $NV note . 'Add e' && $NV checkpoint . >/dev/null && echo 5 > f && $NV checkpoint . >/dev/null");
  let (code, said) = run("$NV publish .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("$NV git log --format=%s -2").1, "Add e\nAdd d\n", "{said}");
  assert_eq!(run("$NV git show --name-only --format= HEAD").1, "e\nf\n");
  // Nothing to publish is said, and is not an error.
  let (code, said) = run("$NV publish .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("nothing to publish"), "{said}");
  // A publish that stopped over a clash, and is run again once it is settled: the commit gets
  // one body, about what it is now, not the one it got the first time as well.
  sh(
    &root,
    &format!(
      "{nv} git clone -q src other && {nv} remote other {url} main && cd other && {nv} sync . >/dev/null && echo theirs > a && {nv} commit . 'Theirs' >/dev/null && {nv} push . >/dev/null"
    ),
  );
  run("echo mine > a && $NV note . 'Change a' && $NV checkpoint . >/dev/null");
  let (code, said) = run("$NV publish .");
  assert_eq!(code, 1, "{said}");
  run("echo 'mine and theirs' > a && $NV checkpoint . >/dev/null");
  let (code, said) = run("$NV publish .");
  assert_eq!(code, 0, "{said}");
  // The body written once, and below it what was settled, against whose commit.
  let theirs = run("cd ../other && $NV git log -1 --format=%h").1.trim().to_string();
  assert_eq!(
    run("$NV git log -1 --format=%B").1,
    format!("Change a\n\nwhy Change a\n1\n\nSettled: a with {theirs} (Theirs)\n\n"),
    "{said}"
  );
  // A publish whose push the ref refused and whose sync merged by itself writes the body again,
  // of the change as it lands on the new tip: a body of the old base would say what may no
  // longer hold.
  sh(
    &root,
    &format!(
      "cd other && {nv} sync . >/dev/null && printf 'x\\n2\\n3\\n' > lines && {nv} commit . 'Their lines' >/dev/null && {nv} push . >/dev/null"
    ),
  );
  run("printf '1\\n2\\nmine\\n' > lines && $NV note . 'Add lines' && $NV checkpoint . >/dev/null");
  let (code, said) = run("NV_BODIES=bodies.log $NV publish .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(std::fs::read_to_string(root.join("ws/bodies.log")).unwrap().lines().filter(|l| *l == "Add lines").count(), 2, "{said}");
  assert_eq!(run("cat lines").1, "x\n2\nmine\n");
  // A file removed here and edited on the ref is not text to merge, and the sync inside the
  // publish touches nothing. That is a stop for the writer as a clash is, not a command that
  // failed: exit 1, the commits made and kept, and a way on for a writer whose commits the
  // conditions make, which "commit" is not.
  sh(
    &root,
    &format!(
      "cd other && {nv} sync . >/dev/null && echo 'theirs again' > a && {nv} commit . 'Theirs again' >/dev/null && {nv} push . >/dev/null"
    ),
  );
  run("rm bodies.log a && $NV note . 'Remove a' && $NV checkpoint . >/dev/null");
  let (code, said) = run("$NV publish .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("cannot be merged as text: a"), "{said}");
  assert!(said.contains("the commits are made, and not pushed") && said.contains("nothing was touched"), "{said}");
  assert!(said.contains("`nv git show origin/main:<path> > <path>`") && said.contains("`nv checkpoint"), "{said}");
  assert!(!said.contains("and commit,"), "{said}");
  assert!(!root.join("ws/a").exists() && run("$NV pending .").1.contains("Remove a"), "{said}");
  // The way it names is one that works: the path as the ref has it, a publish, the change on top.
  let (code, said) = run("$NV fetch . >/dev/null && $NV git show origin/main:a > a && $NV checkpoint . >/dev/null && $NV publish .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("published 2 commits as 0 commits"), "{said}");
  assert_eq!(run("cat a").1, "theirs again\n");
  let (code, said) = run("rm a && $NV note . 'Remove a' && $NV checkpoint . >/dev/null && $NV publish .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("$NV git log --format=%s -2").1, "Remove a\nTheirs again\n", "{said}");
}

/// The way on that a stopped publish names is one the workspace has. Where no conditions are
/// declared nothing makes the commits but the writer, and `nv checkpoint`, which the way on
/// named for every workspace, has nothing to run there and says so (a reviewer of the pull
/// request). There the commit is `nv commit`'s.
#[test]
fn a_publish_that_stopped_names_a_way_on_the_workspace_has() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("publish-way-on");
  assert_eq!(run("w1", "echo theirs >> a.txt && $NV commit . 'Theirs' >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w2", "rm a.txt && $NV commit . 'Remove a' >/dev/null && $NV publish .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("cannot be merged as text: a.txt") && said.contains("nothing was touched"), "{said}");
  assert!(said.contains("`nv commit <dir> <message>`") && !said.contains("nv checkpoint"), "{said}");
  // And it works.
  let (code, said) = run(
    "w2",
    "$NV fetch . >/dev/null && $NV git show origin/main:a.txt > a.txt && $NV commit . 'As the ref has it' >/dev/null && $NV publish .",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "tail -1 a.txt").1, "theirs\n");
  // Conditions that do not commit what passes them (`[commit] each` is not set): `nv
  // checkpoint` runs them and commits nothing, and following the way on to the letter left the
  // commits as they were, to stop the next publish the same way (the same reviewer, on the fix).
  assert_eq!(
    run("w1", "$NV sync . >/dev/null && echo 'theirs again' >> a.txt && $NV commit . 'Theirs again' >/dev/null && $NV push . >/dev/null").0,
    0
  );
  let (code, said) = run(
    "w2",
    "printf '[checks.unit]\\nrun = \"true\"\\n' > nv.toml && $NV commit . 'Conditions' >/dev/null && rm a.txt && $NV commit . 'Remove a again' >/dev/null && $NV publish .",
  );
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("`nv commit <dir> <message>`") && !said.contains("nv checkpoint"), "{said}");
  let (code, said) = run(
    "w2",
    "$NV fetch . >/dev/null && $NV git show origin/main:a.txt > a.txt && $NV commit . 'As the ref has it again' >/dev/null && $NV publish .",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "tail -1 a.txt").1, "theirs again\n");
  // Where the path is the file that declares the conditions, what it says here is not what it
  // will say once it is as the ref has it: gone, there are none, and `nv checkpoint` has nothing
  // to run. The way on is the command that commits whatever the file then says (the same
  // reviewer, on that fix).
  assert_eq!(run("w1", "$NV sync . >/dev/null && rm nv.toml && $NV commit . 'No conditions' >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run(
    "w2",
    "printf '[checks.unit]\nrun = \"true\"\n\n[commit]\neach = true\n' > nv.toml && $NV commit . 'Each' >/dev/null && $NV publish .",
  );
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("cannot be merged as text: nv.toml"), "{said}");
  assert!(said.contains("`nv commit <dir> <message>`") && !said.contains("nv checkpoint"), "{said}");
  let (code, said) =
    run("w2", "$NV fetch . >/dev/null && rm nv.toml && $NV commit . 'As the ref has it: none' >/dev/null && $NV publish .");
  assert_eq!(code, 0, "{said}");
}

/// A sync leaves out of the workspace's own commit a file it leaves holding both versions; the
/// settling, committed as a checkpoint, used to be a commit of its own, and the commit put on the
/// tip stayed short of its change, under a message that said otherwise, and untested (round 12
/// of `eval/commit-agents`). The settling goes into that commit now, while it is not pushed: the
/// commit is whole again, under its message. Never into a commit that is not the workspace's.
#[test]
fn settling_a_clash_completes_the_commit_the_sync_left_it_out_of() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-settle-into");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/settle-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf '# list\n- (none yet)\n' > README.md
      printf '[checks.unit]\nrun = "! grep -q none README.md"\n\n[commit]\neach = true\n' > nv.toml
      git add -A && git commit -q -m seed && cd ..
      for w in ann bob cat; do {nv} git clone -q src $w && {nv} remote $w {url} main; done
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "ann",
    "printf '# list\\n- ann\\n' > README.md && echo a > a.py && $NV checkpoint . >/dev/null && $NV rebuild . 1 'Add a' >/dev/null && $NV push .",
  );
  assert_eq!(code, 0, "{said}");
  // Bob's commit holds b.py and his line of the list; the list clashes with Ann's.
  let (code, said) = run(
    "bob",
    "printf '# list\\n- bob\\n' > README.md && echo b > b.py && $NV checkpoint . >/dev/null && $NV rebuild . 1 'Add b' >/dev/null && $NV push .",
  );
  assert_eq!(code, 2, "{said}");
  let (code, said) = run("bob", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  // Bob's message was written before his commit was put on Ann's, which changes a file it
  // changes: what it says may not hold any more, and that is said until it is written again.
  assert!(said.contains("now on top of commits that change the same files: Add a"), "{said}");
  let moved = "its message was written before it was put on top of: Add a";
  let said = run("bob", "$NV pending .").1;
  // It is for the committer to read, not a stop: what to do of it is said, and that a push goes.
  assert!(said.contains(moved) && said.contains("a push does not wait on it"), "{said}");
  // Settled, and committed as the conditions pass: one commit, whole, under its own message.
  let (code, said) = run("bob", "printf '# list\\n- ann\\n- bob\\n' > README.md && $NV checkpoint . >/dev/null && $NV pending .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said.matches("  git ").count(), 1, "the settling went into Bob's commit: {said}");
  assert!(said.contains("Add b  (passed unit)") && said.contains("M README.md") && said.contains("A b.py"), "{said}");
  assert!(said.contains(moved), "the settling does not answer for the message: {said}");
  let (_, said) = run("bob", "$NV rebuild . 1 'Add b' >/dev/null && $NV pending .");
  assert!(!said.contains(moved), "a message written again is written on the new base: {said}");
  // A sync that puts Bob's commit on a newer tip cleanly says that the conditions now run on it.
  let (code, _) = run("ann", "echo z > z.py && $NV checkpoint . >/dev/null && $NV rebuild . 1 'Add z' >/dev/null && $NV push .");
  assert_eq!(code, 0);
  let (code, said) = run("bob", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("the conditions have not run on what the sync made: `nv checkpoint <dir>` runs them"), "{said}");
  let (code, said) = run("bob", "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("bob", "$NV git show --name-only --format=%s HEAD").1, "Add b\n\nREADME.md\nb.py\n");
  // The history says what was settled, and against whose commit, through the rebuild: what a
  // reader of it could not find out in the twelfth round's reader experiment.
  let ann_add = run("ann", "$NV git log --format='%h %s' | grep 'Add a$' | cut -d' ' -f1").1.trim().to_string();
  let said = run("bob", "$NV git log -1 --format=%B").1;
  assert!(said.contains(&format!("Settled: README.md with {ann_add} (Add a)")), "{said}");
  // Cat clashes with nothing of his own committed: what he settles is a commit of his, on the
  // ref's tip, never a change to Bob's.
  let (code, said) = run("cat", "printf '# list\\n- cat\\n' > README.md && $NV sync .");
  assert_eq!(code, 1, "{said}");
  run("cat", "printf '# list\\n- ann\\n- bob\\n- cat\\n' > README.md && $NV checkpoint . >/dev/null");
  assert_eq!(run("cat", "$NV git log --format=%s -2").1, "checkpoint: unit passed\nAdd b\n");
  assert_eq!(run("cat", "$NV git show --name-only --format= HEAD~1").1, "README.md\nb.py\n", "Bob's commit is as he pushed it");
  // A settling that is a commit of its own says what it settled too: against both of theirs.
  let bob_add = run("cat", "$NV git log -1 --format=%h HEAD~1").1.trim().to_string();
  let said = run("cat", "$NV git log -1 --format=%B").1;
  assert!(said.contains(&format!("Settled: README.md with {ann_add} (Add a), {bob_add} (Add b)")), "{said}");
}

/// What a twelfth-round reviewer lost by killing a sync: an arrival cut short is finished by the
/// next command from what was recorded, and that wrote over a file the killed sync had already
/// written and the writer had edited since. Both kills are made here as a kill leaves them.
#[test]
fn finishing_an_arrival_keeps_what_was_written_after_the_kill() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-arrival-killed");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/arrival-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf 'one\ntwo\nthree\n' > f.txt && printf 'x\n' > g.txt
      git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  // Ann changes the first line; Bob's store, which is Ann's, has her commit, and Bob's sync to it is killed after
  // it wrote f.txt. Bob goes on working, in f.txt, before anything finishes the arrival.
  let (code, said) = run("ann", "sed -i.orig 's/^one$/ONE/' f.txt && rm f.txt.orig && $NV commit . 'Ann edits f' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  let field = |name: &str| run("ann", &format!("sed -n 's/^{name} //p' .nv/workspace")).1.trim().to_string();
  let (tip, seq) = (field("pushed"), field("seq"));
  run("bob", &format!("printf '{tip} {seq}\\n' > .nv/arriving && printf 'ONE\\ntwo\\nthree\\n' > f.txt && echo bob-after-kill >> f.txt"));
  let (code, said) = run("bob", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("bob", "cat f.txt").1, "ONE\ntwo\nthree\nbob-after-kill\n", "the edit made after the kill is kept: {said}");
  assert!(run("bob", "$NV since . base").1.contains("M f.txt"), "and is the workspace's own, not yet committed");
  // Killed later, once the workspace stood on the new commit and before it noted the files the
  // sync left with both versions: finishing must not take the conflict for settled.
  run("ann", "perl -pi -e 's/^two$/ann-two/' f.txt && $NV commit . 'Ann edits two' >/dev/null && $NV push . >/dev/null");
  let (code, said) =
    run("bob", "perl -pi -e 's/^two$/bob-two/' f.txt && $NV commit . 'Bob edits two' >/dev/null && $NV push . ; $NV sync .");
  assert_ne!(code, 0, "{said}");
  let (tip, seq) = (field("pushed"), field("seq"));
  run("bob", &format!("printf '{tip} {seq}\\n' > .nv/arriving"));
  let (code, said) = run("bob", "$NV push .");
  assert_ne!(code, 0, "a file still holding both versions is not pushed: {said}");
  assert!(run("bob", "cat .nv/conflicts").1.contains("f.txt"), "and the sync still knows it left it so");
  // Killed after it noted the file left with both versions and before the workspace stood on
  // the new commit: the next sync finishes the arrival before it asks for the file to be
  // settled, or nothing could ever finish it (`nv commit` waits for the sync).
  run("bob", "$NV restore . before-sync >/dev/null");
  run("ann", "perl -pi -e 's/^ann-two$/ann-again/' f.txt && $NV commit . 'Ann again' >/dev/null && $NV push . >/dev/null");
  let (tip, seq) = (field("pushed"), field("seq"));
  run("bob", &format!("printf '{tip} {seq}\\n' > .nv/arriving && printf 'f.txt\\n' > .nv/conflicts"));
  let (code, said) = run("bob", "$NV sync .");
  assert_eq!(code, 1, "the arrival is finished, and the clash said: {said}");
  assert!(run("bob", "ls .nv").1.lines().all(|f| f != "arriving"), "{said}");
  assert!(run("bob", "grep -c '^<<<<<<< yours' f.txt").1.trim() == "1", "{said}");
}

/// A sync that clashes, killed at random moments, and finished by the next: wherever the kill
/// fell, a file left with both versions is one the workspace knows it left so, and is not pushed.
/// (Twelfth round: killed after the workspace stood on the new commit and before it noted the
/// file, the next push went through with the markers in it.)
#[test]
fn a_clashing_sync_killed_anywhere_still_knows_what_it_left_unsettled() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-clash-killed");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/clash-killed-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf 'one\ntwo\nthree\n' > f.txt && git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null)
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let mut unsettled_seen = 0;
  for round in 0..40 {
    let bob = format!("bob{round}");
    run(".", &format!("$NV fork ann {bob} >/dev/null"));
    run(&bob, &format!("perl -pi -e 's/^two.*/bob {round}/' f.txt && $NV commit . 'Bob {round}' >/dev/null"));
    run("ann", &format!("perl -pi -e 's/^two.*/ann {round}/' f.txt && $NV commit . 'Ann {round}' >/dev/null && $NV push . >/dev/null"));
    let pause = 5 + (round * 37) % 60;
    run(
      &bob,
      &format!(
        "$NV sync . >/dev/null 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,{pause}/1000)'; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null; true"
      ),
    );
    // Whatever the kill left, the next command finishes it.
    run(&bob, "$NV sync . >/dev/null 2>&1; true");
    if run(&bob, "grep -c '^<<<<<<< yours' f.txt").1.trim() != "0" {
      unsettled_seen += 1;
      let (code, said) = run(&bob, "$NV push .");
      assert_ne!(code, 0, "round {round}: a file holding both versions was pushed: {said}");
      assert!(run(&bob, "cat .nv/conflicts").1.contains("f.txt"), "round {round}: the sync forgot it left f.txt unsettled");
    }
    // Ann is the ref's tip again for the next round.
    run("ann", "$NV sync . >/dev/null 2>&1; true");
  }
  assert!(unsettled_seen > 0, "no round left a file unsettled: the test tried nothing");
}

/// A push whose answer was never heard (a publish killed after the push landed): `nv publish`
/// finds out where it stands and goes on, and a sync that finds the ref at the workspace's own
/// last commit says the push landed. (Twelfth round: every later publish and note was refused,
/// and the sync said nothing came.) The kill is made here as it leaves things.
#[test]
fn a_publish_after_a_push_never_heard_finds_where_it_stands() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-unheard-publish");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/unheard-publish-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && echo start > a && printf '[checks.unit]\nrun = "true"\n\n[commit]\neach = true\n' > nv.toml
      git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ws >/dev/null && {nv} remote ws {url} main
      (cd ws && {nv} push . >/dev/null)
      "##
    ),
  );
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join("ws"))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", "dev")
        .env("GIT_AUTHOR_EMAIL", "dev@example.com")
        .env("GIT_COMMITTER_NAME", "dev")
        .env("GIT_COMMITTER_EMAIL", "dev@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  // Made again and pushed; the push lands, and its answer is lost: the workspace is as it was
  // before the push, with the note a push leaves until it hears back.
  let unheard = |name: &str| {
    run(&format!(
      "echo {name} > {name} && $NV checkpoint . >/dev/null 2>&1 && $NV rebuild . 1 'Add {name}' >/dev/null && cp .nv/workspace ../before"
    ));
    let base = run("sed -n 's/^base //p' .nv/workspace").1.trim().to_string();
    let (code, said) = run("$NV push .");
    assert_eq!(code, 0, "{said}");
    run(&format!("cp ../before .nv/workspace && printf '1 {base}\\n' > .nv/pushing"));
  };
  unheard("b");
  let (code, said) = run("echo c > c && $NV note . 'Add c' >/dev/null; $NV checkpoint . >/dev/null 2>&1; $NV publish .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("$NV git log --format=%s -3").1, "Add c\nAdd b\nseed\n", "{said}");
  assert!(run("ls .nv").1.lines().all(|f| f != "pushing"), "the push is known to have landed");
  // Pointed at the ref anew, the workspace locates itself on it: the ref's tip is its own last
  // commit, and the sync says the push landed rather than leaving everything refused.
  unheard("d");
  let (code, said) = run(&format!("$NV remote . {url} main && $NV sync ."));
  assert_eq!(code, 0, "{said}");
  assert!(run("ls .nv").1.lines().all(|f| f != "pushing"), "the sync found the push on the ref: {said}");
  let (code, said) = run("$NV pending .");
  assert!(code == 0 && said.starts_with("nothing committed here that is not pushed"), "{said}");
}

/// A publish whose push never reached the server, and a checkpoint after it: the commit the
/// runner made is under its provisional message, so `nv push` would not send it, and the push
/// not heard back from was sent again by nothing (twenty-eighth round: publish named push, push
/// named rebuild, rebuild named sync or push, and sync, restore and remote changed nothing).
/// Publish and push send that push again by itself, and go on.
#[test]
fn a_push_that_never_reached_the_server_is_sent_again_past_a_later_checkpoint() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-unheard-checkpoint");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/unheard-checkpoint-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && echo one > a && printf '[checks.unit]\nrun = "true"\n\n[commit]\neach = true\n' > nv.toml
      git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ws >/dev/null && {nv} remote ws {url} main
      (cd ws && {nv} push . >/dev/null)
      cp -r ws ws2
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", "dev")
        .env("GIT_AUTHOR_EMAIL", "dev@example.com")
        .env("GIT_COMMITTER_NAME", "dev")
        .env("GIT_COMMITTER_EMAIL", "dev@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let stuck = |dir: &str| {
    run(dir, "echo two >> a && $NV checkpoint . >/dev/null && NV_DIE_AT=push-noted $NV publish . --message first-step >/dev/null; true");
    assert!(run(dir, "ls .nv").1.lines().any(|f| f == "pushing"), "killed before the push was sent");
    run(dir, "echo three >> a && $NV checkpoint . >/dev/null");
  };
  stuck("ws");
  let (code, said) = run("ws", "$NV publish . --message second-step");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("ws", "$NV git log --format=%s -3").1, "second-step\nfirst-step\nseed\n", "{said}");
  assert!(run("ws", "ls .nv").1.lines().all(|f| f != "pushing"), "{said}");
  // `nv push` sends what was sent, and still keeps back what is under the provisional message.
  run("ws2", "$NV sync . >/dev/null");
  stuck("ws2");
  let (code, said) = run("ws2", "$NV push .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("provisional message"), "{said}");
  assert!(run("ws2", "ls .nv").1.lines().all(|f| f != "pushing"), "{said}");
  let (code, said) = run("ws2", "$NV publish . --message fourth");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("ws2", "$NV git log --format=%s -5").1, "fourth\nfirst-step\nsecond-step\nfirst-step\nseed\n", "{said}");
}

/// Commits of one's own that a sync makes one, on the ref's newer tip, keep every line they had
/// (twelfth round: `nv publish` caught up and published two noted steps under the second alone).
#[test]
fn commits_a_sync_makes_one_keep_all_their_lines() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-fold-lines");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/fold-lines-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf '1\n2\n3\n4\n5\n' > f && git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  run("ann", "perl -pi -e 's/^5$/ann/' f && $NV commit . 'Ann edits five' >/dev/null && $NV push . >/dev/null");
  run(
    "bob",
    "perl -pi -e 's/^1$/bob/' f && $NV commit . 'Step A\n\nWhy A.' >/dev/null && echo g > g && $NV commit . 'Step B\n\nWhy B.' >/dev/null",
  );
  let (code, said) = run("bob", "$NV push . ; $NV sync .");
  assert_eq!(code, 0, "{said}");
  // Put on the tip one by one, each with its message: a supervisor's commits stay as it made
  // them (round 17: two noted steps came out of a sync as one).
  assert_eq!(run("bob", "$NV git log -3 --format=%s").1, "Step B\nStep A\nAnn edits five\n", "{said}");
  assert_eq!(run("bob", "$NV git log -1 --format=%b").1.trim(), "Why B.");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD~1").1.trim(), "f");
  assert_eq!(run("bob", "cat f").1, "bob\n2\n3\n4\nann\n");
  assert!(!said.contains("now one commit"), "{said}");
  // Where they cannot be put on it one by one (the first clashes with theirs, the second makes
  // the line what theirs has, and changes another), they are one commit as before, under the
  // lines of all of them. (A first commit the second takes back altogether comes to nothing on
  // the tip, and is dropped rather than named: mizchi/newvcs#93.)
  run("bob", "$NV push . >/dev/null");
  run("ann", "$NV sync . >/dev/null; perl -pi -e 's/^3$/ann3/' f && $NV commit . 'Ann edits three' >/dev/null && $NV push . >/dev/null");
  let (code, said) = run(
    "bob",
    "perl -pi -e 's/^3$/bob3/' f && $NV commit . 'Step C' >/dev/null && perl -pi -e 's/^bob3$/ann3/; s/^bob$/bob1/' f && echo k > k && $NV commit . 'Step D' >/dev/null && $NV push . ; $NV sync .",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("bob", "$NV git log -2 --format=%s").1, "Step C; Step D\nAnn edits three\n", "{said}");
  assert!(said.contains("under the lines of all of them"), "{said}");
  // Commits that came are counted though the store, which Ann's fork shares, had them already
  // (twelfth round: "caught up 0 commits", from two reviewers).
  run(
    "ann",
    "$NV sync . >/dev/null; echo 7 > h && $NV commit . 'Ann adds h' >/dev/null && echo 8 > i && $NV commit . 'Ann adds i' >/dev/null && $NV push . >/dev/null",
  );
  let (code, said) = run("bob", "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("caught up 2 commits"), "{said}");
  run("ann", "echo 9 > j && $NV commit . 'Ann adds j' >/dev/null && $NV push . >/dev/null");
  let (code, said) = run("bob", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("caught up 1 commit"), "{said}");
}

/// A clash in a file only one of the commits put on the tip changed: the commits stay commits of
/// their own, and the settling goes into the one that changed the file, with those after it made
/// again on top (round 17: the supervisor's two commits were made one by the sync that clashed).
#[test]
fn a_settling_goes_into_the_commit_that_changed_the_file() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-settle-in-place");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/settle-in-place-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf '# list\n- (none yet)\n' > README.md
      printf '[checks.unit]\nrun = "! grep -q none README.md && ! grep -q markers README.md"\n\n[commit]\neach = true\n' > nv.toml
      git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  run(
    "ann",
    "printf '# list\\n- ann\\n' > README.md && echo a > a.py && $NV checkpoint . >/dev/null && $NV rebuild . 1 'Add a' >/dev/null && $NV push . >/dev/null",
  );
  run(
    "bob",
    "printf '# list\\n- bob\\n' > README.md && echo x > x.py && $NV checkpoint . >/dev/null && echo y > y.py && $NV checkpoint . >/dev/null \
     && $NV rebuild . 1 'Add x' 2 'Add y' >/dev/null",
  );
  let (code, said) = run("bob", "$NV push . ; $NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(!said.contains("now one commit"), "{said}");
  let (_, said) = run("bob", "$NV pending .");
  assert_eq!(said.matches("  git ").count(), 2, "still two commits: {said}");
  // Settled, and committed as the conditions pass: into "Add x", which changed README.md.
  run("bob", "printf '# list\\n- ann\\n- bob\\n' > README.md && $NV checkpoint . >/dev/null");
  let (_, said) = run("bob", "$NV pending .");
  assert_eq!(said.matches("  git ").count(), 2, "{said}");
  assert_eq!(run("bob", "$NV git log -3 --format=%s").1, "Add y\nAdd x\nAdd a\n", "{said}");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD~1").1, "README.md\nx.py\n", "{said}");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD").1, "y.py\n");
  assert!(run("bob", "$NV git log -1 --format=%B HEAD~1").1.contains("Settled: README.md with"), "the trailer is on the commit it settled");
  let (code, said) = run("bob", "$NV push .");
  assert_eq!(code, 0, "{said}");
}

/// A path whose `.gitattributes` names a merge driver is merged by a sync as Git merges it: by the
/// command the workspace's configuration gives that driver, and only where it is defined there.
/// A driver that says it could not merge leaves what it wrote, held out as a file with both
/// versions is, for whoever settles it.
#[test]
fn a_sync_merges_by_the_driver_the_attributes_name() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-merge-driver");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/merge-driver-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      printf 'cat "$2" "$3" | awk %s > "$2.new" && mv "$2.new" "$2"\n' "'!seen[\$0]++'" > both.sh
      printf 'echo "could not" > "$1"; exit 1\n' > refuse.sh
      git init -q -b main src && cd src && printf 'a\nb\n' > list.txt && echo one > hard.txt
      printf 'list.txt merge=both\nhard.txt merge=refuse\n' > .gitattributes
      git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  run("ann", "printf 'a\\nb\\nann\\n' > list.txt && $NV commit . 'Ann lists' >/dev/null && $NV push . >/dev/null");
  run("bob", "printf 'a\\nb\\nbob\\n' > list.txt && $NV commit . 'Bob lists' >/dev/null");
  // Undefined here, the driver is no driver: the text merge, which leaves both versions.
  let (code, said) = run("bob", "$NV push . ; $NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("both sides changed the same lines of: list.txt"), "{said}");
  run("bob", "$NV restore . before-sync >/dev/null");
  // Defined, it merges, and the sync is clean.
  let (code, said) = run("bob", "$NV git config merge.both.driver 'sh ../both.sh %O %A %B' && $NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(std::fs::read_to_string(root.join("bob/list.txt")).unwrap(), "a\nb\nbob\nann\n");
  let (code, said) = run("bob", "$NV push .");
  assert_eq!(code, 0, "{said}");
  // A driver that says it could not merge and leaves no markers is not taken at its word: the
  // file is merged as text, both versions between markers, held out until it is settled.
  run("ann", "$NV sync . >/dev/null; echo 'one by ann' > hard.txt && $NV commit . 'Ann hard' >/dev/null && $NV push . >/dev/null");
  run("bob", "echo 'one by bob' > hard.txt && $NV commit . 'Bob hard' >/dev/null");
  let (code, said) = run("bob", "$NV git config merge.refuse.driver 'sh ../refuse.sh %A' && $NV push . ; $NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("hard.txt"), "{said}");
  assert!(std::fs::read_to_string(root.join("bob/hard.txt")).unwrap().starts_with("<<<<<<< yours\none by bob\n"));
  let (code, said) = run("bob", "$NV commit . 'Bob hard, settled'");
  assert_ne!(code, 0, "held out until it is settled: {said}");
  assert!(said.contains("hard.txt"), "{said}");
  // No file of the driver's is left behind in the workspace.
  assert_eq!(run("bob", "ls .nv | grep -c '^merge-' || true").1.trim(), "0");
  // Settled, the file completes the commit it came with, under its message: the commit was not
  // dropped by the sync for having nothing in it but the file left with both versions (agent
  // bench: settled, it was a commit of its own, under a message the writer had to give again).
  let (code, said) = run("bob", "echo 'one by both' > hard.txt && $NV commit . && $NV git log -2 --format=%s");
  assert_eq!(code, 0, "{said}");
  assert!(said.trim_end().ends_with("Bob hard\nAnn hard"), "{said}");
  assert_eq!(run("bob", "$NV git show HEAD:hard.txt").1.trim(), "one by both");
}

/// Without a runner behind writes, `nv commit` given no message is how a settling completes the
/// commit it belongs to, as `git rebase --continue` keeps the message of the commit that stopped:
/// no commit is left on the ref without the files the sync held out of it (`eval/agent-bench`,
/// where a writer that gave a message made a commit of the settling after two that fail).
#[test]
fn a_commit_given_no_message_completes_the_commit_a_settling_belongs_to() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-settle-by-commit");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/settle-by-commit-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf '# list\n- (none yet)\n' > README.md
      git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  run("ann", "printf '# list\\n- ann\\n' > README.md && $NV commit . 'Add a' >/dev/null && $NV push . >/dev/null");
  run(
    "bob",
    "printf '# list\\n- x\\n' > README.md && echo x > x.py && $NV commit . 'Add x' >/dev/null \
     && printf '# list\\n- x\\n- y\\n' > README.md && echo y > y.py && $NV commit . 'Add y' >/dev/null",
  );
  let (code, said) = run("bob", "$NV push . ; $NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("`nv commit <dir>` with no message"), "the sync says how: {said}");
  assert!(said.contains("each commit of yours that changed them"), "and what becomes of the commits: {said}");
  // What each commit is held out of until the settling, and where the settling goes.
  let (_, said) = run("bob", "$NV pending .");
  assert_eq!(said.matches("README.md (held out until it is settled)").count(), 2, "{said}");
  assert!(
    said.contains("each commit above that changed them gets its own version of them") && said.contains("Add y the settled one"),
    "{said}"
  );
  // Given no message with more than the settling, the settling completes the commit and the rest
  // stays as it is, uncommitted, and is named (sixteenth round: refused, and refused again with a
  // message, nothing of nv's own went on).
  // What was staged goes in with the settling, as at Git's rebase stopped there (dogfooding: a
  // rename staged with it stayed out, and the commit named the new name in a file it settled).
  let (code, said) =
    run("bob", "printf '# list\\n- ann\\n- x\\n- y\\n' > README.md && echo z > z.py && $NV git mv y.py w.py && $NV commit .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("completes Add y") && said.contains("z.py stay as they are") && !said.contains("w.py"), "{said}");
  assert_eq!(run("bob", "$NV git status --porcelain").1, "?? z.py\n");
  run("bob", "rm z.py");
  assert_eq!(run("bob", "$NV git log -3 --format=%s").1, "Add y\nAdd x\nAdd a\n");
  assert_eq!(run("bob", "$NV git ls-tree --name-only HEAD").1, "README.md\nw.py\nx.py\n");
  assert!(run("bob", "$NV git log -1 --format=%B").1.contains("Settled: README.md with"));
  // The earlier commit is not left without its line: it has the file as the settling has it, less
  // what the later commit added, and says it was settled as well.
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD~1").1, "README.md\nx.py\n");
  assert_eq!(run("bob", "$NV git show HEAD~1:README.md").1, "# list\n- ann\n- x\n");
  assert!(run("bob", "$NV git log -1 --format=%B HEAD~1").1.contains("Settled: README.md with"));
  assert_eq!(run("bob", "$NV git status --porcelain").1, "");
  let (code, said) = run("bob", "$NV push .");
  assert_eq!(code, 0, "{said}");
  // With nothing left to complete, a commit needs a message as ever.
  let (code, said) = run("bob", "echo w > w.py && $NV commit .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("a commit needs a message"), "{said}");
}

/// Where a workspace pushes to a ref of nv's, Git's verbs for the ref are nv's: `nv git push` is
/// `nv push` and `nv git pull --rebase` is `nv sync`, with what they say and Git's exit codes,
/// and not a push to, or a pull from, the repository the workspace was cloned from, which is not
/// where its work goes (`eval/agent-bench`: a writer that knows Git reached for `nv help` first).
/// What nv cannot be (a pull that merges, a fetch) is refused, and says what to use.
#[test]
fn git_verbs_for_the_ref_are_nvs_push_and_sync() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-git-verbs");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/git-verbs-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf 'a\nb\n' > list && echo x > x
      git add -A && git commit -q -m seed && cd ..
      {nv} git clone -q src ann && {nv} remote ann {url} main && (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  run("ann", "printf 'a\\nb\\nann\\n' > list && $NV commit . 'Ann lists' >/dev/null && $NV git push");
  run("bob", "printf 'A\\nb\\n' > list && $NV commit . 'Bob capitalises a' >/dev/null");
  // Refused as `nv push` is (both changed `list`), with Git's exit code for a push refused.
  let (code, said) = run("bob", "$NV git push");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("the push was refused"), "{said}");
  // A pull that would merge is not what nv does with a ref: refused, saying what is.
  let (code, said) = run("bob", "$NV git pull");
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("not supported") && said.contains("git pull --rebase"), "{said}");
  let (code, said) = run("bob", "$NV git pull --rebase");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("caught up 1 commit"), "{said}");
  let (code, said) = run("bob", "$NV git push origin main");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit"), "{said}");
  run("ann", "$NV git pull --rebase -q >/dev/null");
  assert_eq!(run("ann", "$NV git log --format=%s").1, "Bob capitalises a\nAnn lists\nseed\n");
  assert_eq!(std::fs::read_to_string(root.join("ann/list")).unwrap(), "A\nb\nann\n");
  // A ref it does not push to is not this one.
  let (code, said) = run("bob", "$NV git push origin other");
  assert_eq!(code, 125, "{said}");
  // A commit of nothing but a file that clashes, settled as Git's rebase is: `git add`, then
  // `git rebase --continue`, which completes it under its own message.
  run("bob", "$NV git pull --rebase -q >/dev/null");
  run("ann", "printf 'ANN\\nb\\nann\\n' > list && $NV git commit -q -am 'Ann shouts' && $NV git push -q");
  run("bob", "printf 'BOB\\nb\\nann\\n' > list && $NV git commit -q -am 'Bob shouts'");
  let (code, said) = run("bob", "$NV git push");
  assert_eq!(code, 1, "{said}");
  let (code, said) = run("bob", "$NV git pull --rebase");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("both sides changed the same lines of: list"), "{said}");
  // The files it left with both versions are what Git's rebase would list as unmerged.
  assert_eq!(run("bob", "$NV git diff --name-only --diff-filter=U").1, "list\n");
  // Undone as Git's rebase is, to what was there before.
  let (code, said) = run("bob", "$NV git rebase --abort");
  assert_eq!(code, 0, "{said}");
  assert_eq!(std::fs::read_to_string(root.join("bob/list")).unwrap(), "BOB\nb\nann\n");
  run("bob", "$NV git pull --rebase -q >/dev/null");
  let (code, said) = run("bob", "printf 'ANN BOB\\nb\\nann\\n' > list && $NV git add list && $NV git rebase --continue");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("bob", "$NV git log -2 --format=%s").1, "Bob shouts\nAnn shouts\n");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD").1, "list\n");
  let (code, said) = run("bob", "$NV git push");
  assert_eq!(code, 0, "{said}");
}

/// `git fetch` toward the ref brings the ref's commits into the store and changes no file and
/// nothing the workspace stands on; `origin/<ref>` names the tip it fetched, for log, show, diff
/// and status, until a sync or a push sees a newer one.
#[test]
fn git_fetch_names_the_refs_tip_without_touching_the_files() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-git-fetch");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/git-fetch-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf 'a\nb\n' > list && echo x > x
      git add -A && git commit -q -m seed && cd ..
      {nv} git clone -q src ann && {nv} remote ann {url} main && (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  run("ann", "printf 'a\\nb\\nann\\n' > list && $NV git commit -q -am 'Ann lists' && $NV git push -q");
  // Before any fetch, `origin/main` is the ref as the workspace last saw it.
  assert_eq!(run("ann", "$NV git log -1 --format=%s origin/main").1, "Ann lists\n");
  assert_eq!(run("bob", "$NV git log --format=%s origin/main").1, "seed\n");
  let (code, said) = run("bob", "$NV git fetch");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("main") && said.contains("origin/main"), "{said}");
  // Nothing on disk, and nothing the workspace stands on, moved.
  assert_eq!(std::fs::read_to_string(root.join("bob/list")).unwrap(), "a\nb\n");
  assert_eq!(run("bob", "$NV git log --format=%s").1, "seed\n");
  assert_eq!(run("bob", "$NV git status --porcelain").1, "");
  // What it fetched is there to look at.
  assert_eq!(run("bob", "$NV git log --format=%s origin/main").1, "Ann lists\nseed\n");
  assert_eq!(run("bob", "$NV git show origin/main:list").1, "a\nb\nann\n");
  assert_eq!(run("bob", "$NV git diff --name-only HEAD origin/main").1, "list\n");
  let (_, said) = run("bob", "$NV git status");
  assert!(said.contains("behind") && said.contains("by 1 commit"), "{said}");
  run("bob", "printf 'A\\nb\\n' > list && $NV git commit -q -am 'Bob capitalises a'");
  assert_eq!(run("bob", "$NV git status -sb").1, "## main...origin/main [ahead 1, behind 1]\n");
  // A second fetch with nothing new says nothing and changes nothing.
  let (code, said) = run("bob", "$NV git fetch -q origin");
  assert_eq!((code, said.as_str()), (0, ""));
  // Options it does not speak, and a ref it does not push to, are refused.
  for line in ["$NV git fetch --all", "$NV git fetch origin other"] {
    let (code, said) = run("bob", line);
    assert_eq!(code, 125, "{line}: {said}");
  }
  // A sync takes the newer tip, and a push names it too.
  let (code, said) = run("bob", "$NV git pull --rebase");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("bob", "$NV git status -sb").1, "## main...origin/main [ahead 1]\n");
  run("bob", "$NV git push -q");
  assert_eq!(run("bob", "$NV git log --format=%s origin/main").1, "Bob capitalises a\nAnn lists\nseed\n");
  assert_eq!(run("bob", "$NV git status -sb").1, "## main...origin/main\n");
}

/// A `git pull --rebase` that stopped speaks Git's verbs for what comes next, and `git commit -m`
/// there gives the commit the settling completes a message of its own, as at a rebase stopped at
/// that commit, though commits of this workspace's came after it.
#[test]
fn git_commit_at_a_stopped_pull_gives_the_commit_it_completes_a_message() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-git-commit-stopped");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/git-commit-stopped-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf 'a\nb\n' > list && echo x > x
      git add -A && git commit -q -m seed && cd ..
      {nv} git clone -q src ann && {nv} remote ann {url} main && (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  run("ann", "printf 'ANN\\nb\\n' > list && $NV git commit -q -am 'Ann shouts' && $NV git push -q");
  run("bob", "printf 'BOB\\nb\\n' > list && echo y > y && $NV git add -A && $NV git commit -q -m 'Bob shouts and adds y'");
  run("bob", "echo z > z && $NV git add z && $NV git commit -q -m 'Bob adds z'");
  let (code, said) = run("bob", "$NV git pull --rebase");
  assert_eq!(code, 1, "{said}");
  // Told in the verbs it was asked in.
  assert!(said.contains("git add") && said.contains("git rebase --continue") && said.contains("git commit -m"), "{said}");
  let (code, said) =
    run("bob", "printf 'ANN BOB\\nb\\n' > list && $NV git add list && $NV git commit -q -m 'Bob shouts with Ann and adds y'");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("bob", "$NV git log --format=%s").1, "Bob adds z\nBob shouts with Ann and adds y\nAnn shouts\nseed\n");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD~1").1, "list\ny\n");
  assert_eq!(run("bob", "$NV git log -1 --format=%an HEAD~1").1, "bob\n");
  assert_eq!(run("bob", "$NV git status --porcelain").1, "");
  let (code, said) = run("bob", "$NV git push");
  assert_eq!(code, 0, "{said}");
}

/// Where a sync made the commits one, it says so, and not that each will get its version of the
/// files it left with both versions.
#[test]
fn a_sync_that_folds_says_what_the_settling_completes() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-fold-and-clash");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/fold-and-clash-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf '1\n2\n3\n4\n5\n6\n7\n' > f && printf 'one\n' > g
      git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  // The first commit's line 1 does not merge with Ann's by itself, and the second's does: the two
  // are one. (A first commit undone by the second altogether comes to nothing on the tip, and is
  // dropped rather than named: mizchi/newvcs#93.)
  run(
    "ann",
    "printf 'ann\\n2\\n3\\n4\\n5\\n6\\n7\\n' > f && echo 'one by ann' > g && $NV commit . 'Ann' >/dev/null && $NV push . >/dev/null",
  );
  run(
    "bob",
    "printf 'bob\\n2\\n3\\n4\\n5\\n6\\n7\\n' > f && $NV commit . 'Bob tries' >/dev/null && printf 'ann\\n2\\n3\\n4\\n5\\n6\\nbob\\n' > f && echo 'one by bob' > g && echo h > h && $NV commit . 'Bob instead' >/dev/null",
  );
  let (code, said) = run("bob", "$NV push . ; $NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("now one commit") && said.contains("both sides changed the same lines of: g"), "{said}");
  assert!(!said.contains("each commit of yours"), "{said}");
  assert!(said.contains("they complete the commit of yours"), "{said}");
}

#[test]
fn a_settling_goes_into_the_last_commit_that_changed_the_file() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-settle-in-last");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/settle-in-last-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf '# list\n- (none yet)\n' > README.md
      printf '[checks.unit]\nrun = "! grep -q none README.md && ! grep -q markers README.md"\n\n[commit]\neach = true\n' > nv.toml
      git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  run(
    "ann",
    "printf '# list\\n- ann\\n' > README.md && echo a > a.py && $NV checkpoint . >/dev/null && $NV rebuild . 1 'Add a' >/dev/null && $NV push . >/dev/null",
  );
  run(
    "bob",
    "printf '# list\\n- x\\n' > README.md && echo x > x.py && $NV checkpoint . >/dev/null \
     && printf '# list\\n- x\\n- y\\n' > README.md && echo y > y.py && $NV checkpoint . >/dev/null \
     && $NV rebuild . 1 'Add x' 2 'Add y' >/dev/null",
  );
  let (code, said) = run("bob", "$NV push . ; $NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(!said.contains("now one commit"), "{said}");
  let (_, said) = run("bob", "$NV pending .");
  assert_eq!(said.matches("  git ").count(), 2, "still two commits: {said}");
  // Both are held out of README.md until it is settled; the later is the one completed.
  assert_eq!(said.matches("README.md (held out until it is settled)").count(), 2, "{said}");
  assert!(said.contains("and Add y the settled one"), "{said}");
  run("bob", "printf '# list\\n- ann\\n- x\\n- y\\n' > README.md && $NV checkpoint . >/dev/null");
  let (_, said) = run("bob", "$NV pending .");
  assert_eq!(said.matches("  git ").count(), 2, "{said}");
  assert_eq!(run("bob", "$NV git log -3 --format=%s").1, "Add y\nAdd x\nAdd a\n", "{said}");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD~1").1, "README.md\nx.py\n", "{said}");
  assert_eq!(run("bob", "$NV git show HEAD~1:README.md").1, "# list\n- ann\n- x\n");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD").1, "README.md\ny.py\n");
  assert!(run("bob", "$NV git log -1 --format=%B HEAD").1.contains("Settled: README.md with"), "the trailer is on the commit it settled");
  assert!(run("bob", "$NV git log -1 --format=%B HEAD~1").1.contains("Settled: README.md with"));
  let (code, said) = run("bob", "$NV push .");
  assert_eq!(code, 0, "{said}");
  // A commit that changed nothing but such a file is not folded into the others either: it is
  // on the tip with nothing in it until the settling, which gives it its version, as a rebase
  // stopped at it would have it settled (`eval/agent-bench`, `bst-cst`: a writer's commit of a
  // shared lemma alone folded all its commits, in every round).
  run(
    "ann",
    "$NV sync . >/dev/null; printf '# list\\n- ann2\\n' > README.md && $NV checkpoint . >/dev/null && $NV rebuild . 1 'Ann again' >/dev/null && $NV push . >/dev/null",
  );
  run(
    "bob",
    "printf '# list\\n- z\\n' > README.md && $NV checkpoint . >/dev/null && printf '# list\\n- z\\n- w\\n' > README.md && echo w > w.py && $NV checkpoint . >/dev/null \
     && $NV rebuild . 1 'Note z' 2 'Add w' >/dev/null",
  );
  let (code, said) = run("bob", "$NV push . ; $NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(!said.contains("now one commit"), "{said}");
  let (_, said) = run("bob", "$NV pending .");
  assert_eq!(said.matches("  git ").count(), 2, "{said}");
  assert_eq!(said.matches("README.md (held out until it is settled)").count(), 2, "{said}");
  // Settled as a commit of its own, the first would be pushed with nothing in it: refused.
  let (code, said) = run("bob", "printf '# list\\n- ann2\\n- z\\n- w\\n' > README.md && $NV commit . 'Settle the list'");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("Note z") && said.contains("with no message"), "{said}");
  let (code, said) = run("bob", "$NV commit .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("bob", "$NV git log -3 --format=%s").1, "Add w\nNote z\nAnn again\n");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD~1").1, "README.md\n");
  assert_eq!(run("bob", "$NV git show HEAD~1:README.md").1, "# list\n- ann2\n- z\n");
  assert_eq!(run("bob", "$NV git show --name-only --format= HEAD").1, "README.md\nw.py\n");
  let (code, said) = run("bob", "$NV push .");
  assert_eq!(code, 0, "{said}");
}

/// Two writers on a fresh ref, both made from one Git repository of a six-line `a.txt` and a
/// `b.txt`, and a way to run a script in either, with what it printed, stderr and all.
fn two_writers(name: &str) -> (PathBuf, impl Fn(&str, &str) -> (i32, String) + use<>) {
  let server = std::env::var("NV_SERVER").expect("NV_SERVER");
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("remote-{name}"));
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/{name}-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main seed && cd seed && printf '1\n2\n3\n4\n5\n6\n' > a.txt && echo x > b.txt
      git add -A && git commit -q -m init && cd ..
      {nv} git clone -q seed w1 && {nv} remote w1 {url} main && (cd w1 && {nv} push . >/dev/null)
      {nv} git clone -q seed w2 && {nv} remote w2 {url} main && (cd w2 && {nv} sync . >/dev/null)
      "##
    ),
  );
  let at = root.clone();
  let run = move |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(at.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  (root, run)
}

/// A push that landed and could not then write its note of having landed (a full disk, here a
/// directory in its place) says the push landed, as every other failure after landing does. It
/// said only that the note could not be written, and the commit read as not pushed (seventieth
/// round).
#[test]
fn a_push_that_landed_says_so_where_its_note_cannot_be_written() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_, run) = two_writers("landed-note-unwritten");
  assert_eq!(run("w1", "echo c > c.txt && $NV commit . 'add c' >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run(
    "w2",
    "echo 7 >> a.txt && $NV commit . a7 >/dev/null && mkdir c.txt && echo z > c.txt/z && mkdir -p .nv/landed-apart/x && $NV push .",
  );
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("the push landed"), "{said}");
}

/// A push refused after a soft reset below what a sync brought asks the ref where the workspace's
/// commits stand, and finds the commit the reset went to. Kept as what the workspace last saw of
/// the ref, it hid the sync behind it: a state from before the sync was gone back to, and the
/// next push took the other writer's work off the ref (seventieth round).
#[test]
fn a_refused_push_does_not_open_a_way_back_past_a_sync() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for target in ["m0", "~1"] {
    let (_, run) = two_writers(&format!("refused-push-floor-{}", target.len()));
    assert_eq!(
      run("w1", "echo LA >> a.txt && $NV commit . 'A adds LA' >/dev/null && $NV push . >/dev/null && $NV mark . m0 >/dev/null").0,
      0
    );
    assert_eq!(run("w2", "echo LB >> b.txt && echo nb > nb.txt && $NV commit . 'B adds' >/dev/null && $NV push . >/dev/null").0, 0);
    let (code, said) = run("w1", "$NV sync . >/dev/null && $NV git reset -q --soft HEAD~1 && $NV git commit -qam squash && $NV push .");
    assert_ne!(code, 0, "{said}");
    let (code, said) = run("w1", &format!("$NV restore . {target}"));
    assert_ne!(code, 0, "{target}: a state from before the sync was gone back to: {said}");
    assert_eq!(run("w1", "cat nb.txt").1, "nb\n", "{target}: {said}");
  }
}

/// A sync that fails once it has begun to write the ref's files (a full disk, here a file where a
/// directory is to be made) did something: it says it was cut short and how it is finished, and
/// exits 1, not the 2 of a refusal that did nothing (seventy-first round).
#[test]
fn a_sync_that_fails_after_writing_says_it_was_cut_short() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_, run) = two_writers("sync-fails-part-way");
  let pushed = "perl -pi -e 's/^1$/B1/' a.txt && mkdir d && echo x > d/x.txt && $NV commit . 'B' >/dev/null && $NV push . >/dev/null";
  assert_eq!(run("w2", pushed).0, 0);
  assert_eq!(run("w1", "echo y > b.txt && $NV commit . 'A' >/dev/null").0, 0);
  let (_, said) = run("w1", "(NV_PAUSE_AT=arrive-writing $NV sync . 2>&1; echo \"exit $?\") & sleep 1; echo in-the-way > d; wait");
  assert!(said.contains("exit 1"), "{said}");
  assert!(said.contains("cut short") && said.contains("nv sync"), "{said}");
  let (code, said) = run("w1", "rm d && $NV sync . && cat a.txt d/x.txt b.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("B1\n") && said.contains("x\ny\n"), "{said}");
}

/// As a refused push, so a sync that stops, and a sync undone: after a soft reset below what a
/// sync brought, the place asked of the ref is the commit the reset went to. Kept as what the
/// workspace last saw of the ref, it opened a way back past the sync, and the next push took the
/// other writer's work off the ref (seventy-first round).
#[test]
fn a_stopped_or_undone_sync_does_not_open_a_way_back_past_a_sync() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let stops = [
    ("rmedit", "rm a.txt && $NV commit . 'A removes a.txt' >/dev/null", "perl -pi -e 's/^5$/B5/' a.txt", "$NV sync ."),
    ("untracked", "echo mine > nd", "mkdir nd && echo x > nd/x.txt", "$NV sync ."),
    ("undone", "true", "echo c > c.txt", "$NV sync . && $NV restore . before-sync"),
    ("publish", "echo mine > nd", "mkdir nd && echo x > nd/x.txt", "$NV publish . --message pub"),
  ];
  for (how, mine, theirs, then) in stops {
    let (_, run) = two_writers(&format!("stopped-sync-floor-{how}"));
    assert_eq!(
      run("w1", "echo LA >> a.txt && $NV commit . 'A adds LA' >/dev/null && $NV push . >/dev/null && $NV mark . m0 >/dev/null").0,
      0
    );
    assert_eq!(run("w2", "echo LB >> b.txt && echo nb > nb.txt && $NV commit . 'B adds' >/dev/null && $NV push . >/dev/null").0, 0);
    let (code, said) =
      run("w1", &format!("$NV sync . >/dev/null && $NV git reset -q --soft HEAD~1 && $NV git commit -qam squash && {mine}"));
    assert_eq!(code, 0, "{how}: {said}");
    assert_eq!(run("w2", &format!("{theirs} && $NV commit . 'B again' >/dev/null && $NV push . >/dev/null")).0, 0, "{how}");
    let (code, said) = run("w1", then);
    assert_eq!(code != 0, how != "undone", "{how}: {said}");
    run("w1", "rm -f nd");
    // A fetch now says where the ref is, which the stop brought already: not "fetched 0 commits"
    // as though nothing had (seventy-first round).
    let (code, said) = run("w1", "$NV fetch .");
    assert_eq!(code, 0, "{how}: {said}");
    assert!(!said.contains("fetched 0"), "{how}: {said}");
    let (code, said) = run("w1", "$NV restore . m0");
    assert_ne!(code, 0, "{how}: a state from before the sync was gone back to: {said}");
    assert_eq!(run("w1", "cat nb.txt").1, "nb\n", "{how}: {said}");
  }
}

/// A commit not pushed in two workspaces (a copy, or a fork): one settles it against the ref and
/// pushes it, the other syncs and settles the same file for a commit of its own after it. The
/// copy's commit, its version of the file being what the ref has now, holds nothing: it goes, as
/// Git's rebase drops a commit its settling left empty, and is not on the ref twice under one
/// message (twenty-eighth round). Since the thirtieth, the settled commit is known for the copy's
/// own, and there is nothing to settle again.
#[test]
fn a_commit_its_settling_leaves_empty_is_dropped_not_pushed_again() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("settled-empty-dropped");
  run("w1", "perl -pi -e 's/^2$/A2/' a.txt && $NV commit . msg-C >/dev/null");
  sh(&root, "cp -a w1 w3");
  run("w2", "perl -pi -e 's/^2$/B2/' a.txt && $NV commit . msg-b >/dev/null && $NV push . >/dev/null");
  run("w1", "$NV sync . >/dev/null; printf '1\\nA2\\nB2\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . >/dev/null && $NV push . >/dev/null");
  // The copy knows the settled commit for its copy of msg-C (thirtieth round: it settled the
  // file again, and the commit its settling left empty was dropped): msg-F goes on top clean.
  let (code, said) = run("w3", "perl -pi -e 's/^5$/F5/' a.txt && $NV commit . msg-F >/dev/null && $NV sync . && $NV push .");
  assert_eq!(code, 0, "{said}");
  let (_, log) = run("w3", "$NV git log --format=%s");
  assert_eq!(log, "msg-F\nmsg-C\nmsg-b\ninit\n", "{said}");
  let (_, file) = run("w3", "cat a.txt");
  assert_eq!(file, "1\nA2\nB2\n3\n4\nF5\n6\n");
}

/// What a thirteenth reviewer found with several writers on one ref, through Git's verbs: what
/// `git add` staged is not carried across a pull to be committed over what the pull brought; a
/// pull that stopped is finished or undone before anything moves; undoing it undoes its staging;
/// and finishing it commits what was staged, whatever else is in the directory.
#[test]
fn what_a_thirteenth_reviewer_found_with_many_writers_stays_fixed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  // Staged, then pulled: Git refuses the pull, and so does nv, where the ref changed the file.
  let (_, run) = two_writers("thirteenth-staged");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/1 by w1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^6$/6 by w2/' a.txt && $NV git add a.txt").0, 0);
  let (code, said) = run("w2", "$NV git pull --rebase");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("cannot pull with rebase: Your index contains uncommitted changes."), "{said}");
  let (code, said) = run("w2", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("staged") && said.contains("a.txt"), "{said}");
  assert_eq!(run("w2", "cat a.txt").1, "1\n2\n3\n4\n5\n6 by w2\n");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "M  a.txt\n");
  let (code, said) = run("w2", "$NV git commit -qm w2 && $NV git pull --rebase -q && $NV git push -q");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w1", "$NV git pull --rebase -q && cat a.txt").1, "1 by w1\n2\n3\n4\n5\n6 by w2\n");
  // A file staged that the ref did not change is no reason to refuse nv's own sync: it stays staged.
  assert_eq!(run("w2", "echo y > b.txt && $NV git add b.txt").0, 0);
  assert_eq!(run("w1", "echo 7 >> a.txt && $NV git commit -qam seven && $NV git push -q").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "M  b.txt\n");

  // A pull that stopped, settled and added: nothing moves until it is finished, and finishing it
  // commits what was added, untracked files or not.
  let (_, run) = two_writers("thirteenth-stopped");
  assert_eq!(run("w1", "echo W1a >> a.txt && $NV git commit -qam w1a && $NV git push -q").0, 0);
  assert_eq!(run("w2", "echo W2a >> a.txt && $NV git commit -qam w2a").0, 0);
  assert_eq!(run("w2", "$NV git pull --rebase").0, 1);
  assert_eq!(run("w2", "perl -ni -e 'print unless /^[<=>]{7}/' a.txt").0, 0);
  assert_eq!(run("w1", "echo W1b >> b.txt && $NV git commit -qam w1b && $NV git push -q").0, 0);
  // Settled on disk and not added: as unfinished as added and not committed.
  for (what, step) in [("settled", ":"), ("added", "$NV git add a.txt")] {
    assert_eq!(run("w2", step).0, 0);
    for verb in ["$NV git pull --rebase", "$NV git push", "$NV push .", "$NV sync ."] {
      let (code, said) = run("w2", verb);
      assert_ne!(code, 0, "{what}: {verb}\n{said}");
      assert!(said.contains("a.txt"), "{what}: {verb}\n{said}");
    }
  }
  assert_eq!(run("w2", "$NV git log --format=%s").1, "w2a\nw1a\ninit\n");
  assert_eq!(run("w2", "echo notes > u.txt && $NV git rebase --continue").0, 0);
  assert_eq!(run("w2", "$NV git status --porcelain").1, "?? u.txt\n");
  assert_eq!(run("w2", "$NV git log --format=%s").1, "w2a\nw1a\ninit\n");
  let (code, said) = run("w2", "$NV git pull --rebase -q && $NV git push -q");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w1", "$NV git pull --rebase -q && cat a.txt b.txt").1, "1\n2\n3\n4\n5\n6\nW2a\nW1a\nx\nW1b\n");

  // And given a message there: that message, with only what was added.
  let (_, run) = two_writers("thirteenth-reworded");
  assert_eq!(run("w1", "echo W1a >> a.txt && $NV git commit -qam w1a && $NV git push -q").0, 0);
  assert_eq!(run("w2", "echo W2a >> a.txt && $NV git commit -qam w2a").0, 0);
  assert_eq!(run("w2", "$NV git pull --rebase").0, 1);
  let (code, said) = run(
    "w2",
    "perl -ni -e 'print unless /^[<=>]{7}/' a.txt && $NV git add a.txt && echo notes > u.txt && $NV git commit -q -m 'w2a, settled'",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "?? u.txt\n");
  assert_eq!(run("w2", "$NV git log --format=%s").1, "w2a, settled\nw1a\ninit\n");

  // Undone instead: the files, HEAD and the index as they were before the pull.
  for undo in ["$NV git rebase --abort", "$NV restore . before-sync"] {
    let (_, run) = two_writers("thirteenth-undone");
    assert_eq!(run("w1", "echo W1a >> a.txt && $NV git commit -qam w1a && $NV git push -q").0, 0);
    assert_eq!(run("w2", "echo W2a >> a.txt && $NV git commit -qam w2a").0, 0);
    assert_eq!(run("w2", "$NV git pull --rebase").0, 1);
    assert_eq!(run("w2", "perl -ni -e 'print unless /^[<=>]{7}/' a.txt && $NV git add a.txt && echo n > n.txt && $NV git add n.txt").0, 0);
    let (code, said) = run("w2", undo);
    assert_eq!(code, 0, "{undo}: {said}");
    let (_, status) = run("w2", "$NV git status --porcelain");
    assert!(status.lines().all(|l| l.starts_with("??")), "{undo}: {status}");
    assert_eq!(run("w2", "cat a.txt").1, "1\n2\n3\n4\n5\n6\nW2a\n", "{undo}");
    assert_eq!(run("w2", "$NV git commit -qm next").0, 1, "{undo}");
  }
}

/// Twenty-eighth round (CodeRabbit): a pull that stopped, settled and added, then committed with
/// a message Git would not take, from a file. A NUL in it, or nothing but blank lines, was made
/// the message of the settling commit; Git refuses both, and nothing moves.
#[test]
fn a_settling_commit_refuses_the_messages_git_refuses() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_, run) = two_writers("settling-message");
  assert_eq!(run("w1", "echo W1a >> a.txt && $NV git commit -qam w1a && $NV git push -q").0, 0);
  assert_eq!(run("w2", "echo W2a >> a.txt && $NV git commit -qam w2a").0, 0);
  assert_eq!(run("w2", "$NV git pull --rebase").0, 1);
  assert_eq!(run("w2", "sed -i.orig '/^[<=>]\\{7\\}/d' a.txt && rm a.txt.orig && $NV git add a.txt").0, 0);
  let head = run("w2", "$NV git rev-parse HEAD").1;
  for (message, code, says) in [
    ("printf 'w2a\\0settled\\n'", 128, "a NUL byte in commit log message not allowed"),
    (":", 1, "Aborting commit due to empty commit message."),
    ("printf '\\n  \\n\\n'", 1, "Aborting commit due to empty commit message."),
  ] {
    let (got, said) = run("w2", &format!("{message} > ../message && $NV git commit -q -F ../message"));
    assert_eq!(got, code, "{message}: {said}");
    assert!(said.contains(says), "{message}: {said}");
    assert_eq!(run("w2", "$NV git rev-parse HEAD").1, head, "{message}");
    assert_eq!(run("w2", "$NV git status --porcelain").1, "M  a.txt\n", "{message}");
  }
  // And one Git takes still finishes it.
  let (code, said) = run("w2", "printf 'w2a, settled\\n' > ../message && $NV git commit -q -F ../message");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git log --format=%s").1, "w2a, settled\nw1a\ninit\n");
}

/// A name with a newline in it is a name like any other to what a sync notes of the files it left
/// with both versions: a push is refused while it holds them.
#[test]
fn a_file_left_unsettled_under_a_name_with_a_newline_is_still_unsettled() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_, run) = two_writers("thirteenth-newline");
  assert_eq!(run("w1", "printf 'a\\n' > 'new\nline.txt' && $NV commit . 'adds it' >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  assert_eq!(run("w1", "printf 'w1\\n' > 'new\nline.txt' && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "printf 'w2\\n' > 'new\nline.txt' && $NV commit . w2 >/dev/null").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV push .");
  assert_ne!(code, 0, "{said}");
  // Settled, it completes the commit the sync held it out of.
  let (code, said) = run("w2", "printf 'w1 w2\\n' > 'new\nline.txt' && $NV commit .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV push . >/dev/null").0, 0);
  assert_eq!(run("w1", "$NV sync . >/dev/null && cat 'new\nline.txt'").1, "w1 w2\n");
}

/// `git fetch` brings what `log origin/<ref>` needs to name each commit that came, and names the
/// ref's tip even where the workspace learnt only then where it stands on it.
#[test]
fn git_fetch_gives_origin_every_commit_and_the_tip() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_, run) = two_writers("thirteenth-fetch");
  assert_eq!(
    run("w1", "echo W1a >> a.txt && $NV git commit -qam w1a && echo W1b >> a.txt && $NV git commit -qam w1b && $NV git push -q").0,
    0
  );
  let (code, said) = run("w2", "$NV git fetch -q && $NV git log --format=%s origin/main");
  assert_eq!((code, said.as_str()), (0, "w1b\nw1a\ninit\n"));
  assert_eq!(run("w2", "$NV git status -sb").1.lines().next().unwrap(), "## main...origin/main [behind 2]");
  // A ref this workspace's own push started, whose answer it never heard: it does not yet know
  // it stands on the ref, and the fetch is where it learns that.
  let (_, run) = two_writers("thirteenth-fetch-unheard");
  assert_eq!(run("w2", "echo W2 >> b.txt && $NV git commit -qam w2 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -ni -e 'next if /^pushed /; s/^seq .*/seq 0/; print' .nv/workspace").0, 0);
  let (code, said) = run("w2", "$NV git fetch -q && $NV git rev-parse origin/main && $NV git rev-parse HEAD");
  assert_eq!(code, 0, "{said}");
  let ids: Vec<&str> = said.lines().collect();
  assert_eq!(ids[0], ids[1], "{said}");
}

/// `restore` names the state that keeps what it wrote over, whether that state was recorded by
/// the restore or before it, by a push.
#[test]
fn restore_after_a_push_names_where_the_edit_is_kept() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_, run) = two_writers("thirteenth-restore");
  assert_eq!(
    run("w2", "echo c >> a.txt && $NV git commit -qam c1 && $NV mark . m1 >/dev/null && echo EDIT >> b.txt && $NV git push -q").0,
    0
  );
  let (code, said) = run("w2", "$NV restore . m1");
  assert_eq!(code, 0, "{said}");
  let id = said.split("kept as ").nth(1).map(str::trim).unwrap_or_else(|| panic!("{said}")).to_string();
  assert_eq!(run("w2", &format!("$NV restore . {id} >/dev/null && cat b.txt")).1, "x\nEDIT\n");
}

/// What a thirteenth reviewer found of merge drivers under a sync: one that never returns is
/// stopped with the command and writes nothing after it; one killed by a signal is no result; and
/// markers a driver leaves are a file to settle, whatever it says.
#[test]
fn what_a_thirteenth_reviewer_found_in_drivers_stays_fixed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let clash = |name: &str, driver: &str| {
    let (root, run) = two_writers(name);
    assert_eq!(run("w1", "echo 'a.txt merge=x' > .gitattributes && $NV commit . rules >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
    assert_eq!(run("w1", "perl -pi -e 's/^1$/w1/' a.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run("w2", &format!("perl -pi -e 's/^1$/w2/' a.txt && $NV commit . w2 >/dev/null && $NV git config merge.x.driver {driver:?}")).0,
      0
    );
    (root, run)
  };
  // Never returns, then writes: stopped with the sync, and with it, its writing.
  let (root, run) = clash("thirteenth-driver-hangs", "sleep 3; echo LATE > b.txt; cat %B > %A");
  let (code, said) = run("w2", "NV_TIMEOUT=1 $NV sync .");
  assert_eq!(code, 124, "{said}");
  std::thread::sleep(std::time::Duration::from_secs(4));
  assert_eq!(std::fs::read_to_string(root.join("w2/b.txt")).unwrap(), "x\n");
  // What it left of its own goes when a driver next runs.
  assert_eq!(run("w2", "$NV git config merge.x.driver 'cat %B > %A' && $NV sync . >/dev/null && ls .nv | grep -c merge-").1, "0\n");

  // Killed by a signal half way: the sync merges as text.
  let (root, run) = clash("thirteenth-driver-killed", "echo half > %A; kill -9 $$");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  let text = std::fs::read_to_string(root.join("w2/a.txt")).unwrap();
  assert!(text.contains("<<<<<<< yours") && text.contains("w1") && !text.contains("half"), "{text}");

  // Out of its process group in a session of its own, and still stopped with it (second pass).
  let (root, run) = clash("thirteenth-driver-setsid", "setsid sh -c 'sleep 2; echo LATE > b.txt' & sleep 100");
  let (code, said) = run("w2", "NV_MERGE_DRIVER_TIMEOUT=1 $NV sync .");
  assert_eq!(code, 2, "{said}");
  std::thread::sleep(std::time::Duration::from_secs(3));
  assert_eq!(std::fs::read_to_string(root.join("w2/b.txt")).unwrap(), "x\n");

  // Killed inside a shell, which says so by an exit above 128: no result, as Git has it.
  let (root, run) = clash("thirteenth-driver-wrapped", "echo half > %A; exit 137");
  let (code, said) = run(
    "w2",
    "$NV git checkout -q -b other HEAD~1 && perl -pi -e 's/^1$/other/' a.txt && $NV git commit -qam other && $NV git checkout -q main && $NV git merge -q other",
  );
  assert_ne!(code, 0, "{said}");
  let text = std::fs::read_to_string(root.join("w2/a.txt")).unwrap();
  assert!(!text.contains("half") && text.starts_with("w2\n"), "{text}");

  // Exit 0 with markers: a file to settle, and no push until it is.
  let (_, run) = clash("thirteenth-driver-marks", "printf '<<<<<<< yours\\nA\\n=======\\nB\\n>>>>>>> theirs\\n' > %A");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  assert_ne!(run("w2", "$NV push .").0, 0);
}

/// What the thirteenth round's second pass found with several writers: what was added at a pull
/// that stopped stays committed whatever commit comes after; a completion by `nv commit` spends
/// the staging; and what a push's catching-up unstages is kept.
#[test]
fn what_a_second_pass_found_with_many_writers_stays_fixed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let stopped = |name: &str| {
    let (root, run) = two_writers(name);
    assert_eq!(run("w1", "echo W1a >> a.txt && $NV git commit -qam w1a && $NV git push -q").0, 0);
    assert_eq!(run("w2", "echo W2a >> a.txt && $NV git commit -qam w2a && echo W2b >> b.txt && $NV git commit -qam w2b").0, 0);
    assert_eq!(run("w2", "$NV git pull --rebase").0, 1);
    assert_eq!(run("w2", "perl -ni -e 'print unless /^[<=>]{7}/' a.txt").0, 0);
    (root, run)
  };
  // Added to a file a later commit changed: committed, not taken back out by that commit.
  for finish in ["$NV git rebase --continue", "$NV git commit -qm 'w2a again'"] {
    let (_, run) = stopped("second-pass-added");
    let (code, said) = run("w2", &format!("echo ADDED >> b.txt && $NV git add a.txt b.txt && {finish}"));
    assert_eq!(code, 0, "{finish}: {said}");
    assert_eq!(run("w2", "$NV git show HEAD:b.txt").1, "x\nW2b\nADDED\n", "{finish}");
    assert_eq!(run("w2", "$NV git status --porcelain").1, "", "{finish}");
  }
  // Completed by `nv commit`, with files added on the way: nothing is left staged.
  let (_, run) = stopped("second-pass-nv-commit");
  assert_eq!(run("w2", "$NV git add a.txt && $NV commit . >/dev/null").0, 0);
  assert_eq!(run("w1", "echo c > c.txt && $NV git add c.txt && $NV git commit -qm w1c && $NV git push -q").0, 0);
  let (code, said) = run("w2", "$NV git pull --rebase -q");
  assert_eq!(code, 0, "{said}");

  // Staged, then taken off disk, then a push that catches up on that file: the staged copy is kept.
  let (_, run) = two_writers("second-pass-unstaged");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/w1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(
    run(
      "w2",
      "echo y > b.txt && $NV git commit -qam w2 && echo STAGED >> a.txt && $NV git add a.txt && perl -ni -e 'print unless /STAGED/' a.txt"
    )
    .0,
    0
  );
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 0, "{said}");
  let kept = said.split("is kept as ").nth(1).map(|t| t.split_whitespace().next().unwrap().to_string()).unwrap_or_else(|| panic!("{said}"));
  assert!(!said.contains("before-sync"), "{said}");
  let (_, shown) = run("w2", &format!("$NV since . {kept}"));
  assert!(shown.contains("a.txt"), "{shown}");
}

/// What a workspace published is its own on the ref (fourth pass of the thirteenth round): a
/// file staged after a commit of the workspace's own that changed it stays staged when that
/// commit is pushed, as it was or put on a newer tip that left the file alone. The catching-up
/// after the push took the workspace's own change for the ref's, and unstaged the file. Staged
/// over what someone else did to the file, it is in the way as before.
#[test]
fn a_file_staged_after_ones_own_commit_stays_staged_when_the_commit_lands() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_, run) = two_writers("own-commit-then-staged");
  assert_eq!(run("w2", "perl -pi -e 's/^6$/w2/' a.txt && $NV git commit -qam w2 && echo STAGED >> a.txt && $NV git add a.txt").0, 0);
  let (code, said) = run("w2", "$NV git push");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("unstaged"), "{said}");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "M  a.txt\n");
  // On a tip someone else made since, who did not touch the file.
  assert_eq!(run("w1", "echo y > b.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  let (code, said) = run("w2", "$NV git commit -qm w2b && echo AGAIN >> a.txt && $NV git add a.txt && $NV git push");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("put on a newer tip") && !said.contains("unstaged"), "{said}");
  assert_eq!(run("w2", "$NV git status --porcelain; cat b.txt; $NV git diff --cached | grep '^[+-][A-Z]'").1, "M  a.txt\ny\n+AGAIN\n");
  // Someone else's change to the file is not the workspace's own: what is staged over it would
  // take it out again, and the sync is refused before anything is touched.
  assert_eq!(run("w1", "$NV git pull --rebase -q && perl -pi -e 's/^1$/w1/' a.txt && $NV git commit -qam w1a && $NV git push -q").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("a.txt") && said.contains("staged"), "{said}");
  assert_eq!(run("w2", "$NV git status --porcelain; head -n 1 a.txt").1, "M  a.txt\n1\n");
}

#[test]
fn what_a_third_pass_found_with_many_writers_stays_fixed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let killed = |undo: &str, pause: u32| {
    format!(
      "$NV {undo} >/dev/null 2>&1 & p=$!; perl -e 'select(undef,undef,undef,{pause}/1000)'; kill -9 $p 2>/dev/null; wait $p 2>/dev/null; true"
    )
  };
  let undos = ["git rebase --abort", "restore . before-sync"];
  // An undo at a stopped pull, killed while it writes files, then gone on from with Git's verbs:
  // the other writer's committed lines stay on the ref, and the undo run again finishes it.
  let files = "a.txt b.txt c.txt d.txt e.txt g.txt";
  for round in 0..12u32 {
    let undo = undos[round as usize % 2];
    let (_, run) = two_writers(&format!("third-pass-killed-undo-{round}"));
    assert_eq!(
      run(
        "w1",
        &format!("for f in c d e g; do echo base > $f.txt; done && $NV git add {files} && $NV git commit -qm files && $NV git push -q")
      )
      .0,
      0
    );
    assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
    assert_eq!(run("w1", &format!("for f in {files}; do echo W1-$f >> $f; done && $NV git commit -qam w1 && $NV git push -q")).0, 0);
    assert_eq!(run("w2", &format!("for f in {files}; do echo W2-$f >> $f; done && $NV git commit -qam w2")).0, 0);
    assert_eq!(run("w2", "$NV git pull --rebase >/dev/null").0, 1);
    assert_eq!(run("w2", &format!("perl -ni -e 'print unless /^[<=>]{{7}}/' {files} && $NV git add {files}")).0, 0);
    run("w2", &killed(undo, 1 + round % 9));
    // Going on as the refusals say, settling and committing whatever is left, and pushing.
    run(
      "w2",
      &format!(
        "perl -ni -e 'print unless /^[<=>]{{7}}/' {files}; $NV git add {files}; $NV git commit -qm again || $NV git rebase --continue; $NV git push -q"
      ),
    );
    assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
    let (_, missing) = run("w1", &format!("for f in {files}; do grep -qx W1-$f $f || echo W1-$f; done"));
    assert_eq!(missing, "", "{undo} killed at {} ms: w1's committed lines gone from the ref", 1 + round % 9);
    // Run again, the undo finishes: the files, HEAD and the index are as before the pull.
    let (code, said) = run("w2", &format!("$NV {undo}"));
    let (_, status) = run("w2", "$NV git status --porcelain");
    let (_, head) = run("w2", "$NV git show HEAD:a.txt");
    if code == 0 {
      assert_eq!(status, "", "{undo} killed at {} ms, then run again: {said}", 1 + round % 9);
      assert!(head.contains("W2-a.txt") && !head.contains("W1-a.txt"), "{head}");
    } else {
      // Or the kill came before it began, or after it was done, and what followed went on from there.
      assert!(
        said.contains("no catching-up to undo")
          || said.contains("`git rebase` is not supported")
          || said.contains("since it last caught up")
          || said.contains("is undone already"),
        "{said}"
      );
    }
  }
  // A staged path the ref did not touch, and more staged at the stop: the undo, killed and run
  // again, gives back the index of before the pull.
  for round in 0..12u32 {
    let undo = undos[round as usize % 2];
    let (_, run) = two_writers(&format!("third-pass-killed-undo-index-{round}"));
    assert_eq!(run("w1", "echo W1a >> a.txt && $NV git commit -qam w1a && $NV git push -q").0, 0);
    assert_eq!(
      run("w2", "echo W2a >> a.txt && $NV git commit -qam w2a && echo STAGED >> b.txt && $NV git add b.txt && echo UNSTAGED >> b.txt").0,
      0
    );
    let before = run("w2", "$NV git status --porcelain && $NV git diff --cached").1;
    assert_eq!(run("w2", "$NV sync . >/dev/null").0, 1);
    assert_eq!(
      run("w2", "perl -ni -e 'print unless /^[<=>]{7}/' a.txt && $NV git add a.txt && echo MORE >> b.txt && $NV git add b.txt && echo n > n.txt && $NV git add n.txt").0,
      0
    );
    run("w2", &killed(undo, 1 + round % 9));
    let (code, said) = run("w2", &format!("$NV {undo}"));
    let after = run("w2", "$NV git status --porcelain && $NV git diff --cached").1;
    // Refused only as an undo already done is refused (a second one would go back past it).
    assert!(
      code == 0
        || said.contains("no catching-up to undo")
        || said.contains("`git rebase` is not supported")
        || said.contains("since it last caught up")
        || said.contains("is undone already"),
      "{undo} killed at {} ms, run again: {said}",
      1 + round % 9
    );
    assert_eq!(after, before, "{undo} killed at {} ms, run again: {said}", 1 + round % 9);
  }
}

/// What the thirteenth round's third pass found of drivers: one is stopped with nv, however nv is
/// stopped.
#[test]
fn a_driver_is_stopped_when_nv_is() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for signal in ["TERM", "INT", "HUP"] {
    // A repository's name is lowercase (the thirtieth round).
    let (root, run) = two_writers(&format!("third-pass-driver-{}", signal.to_lowercase()));
    assert_eq!(run("w1", "echo 'a.txt merge=x' > .gitattributes && $NV commit . rules >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
    assert_eq!(run("w1", "perl -pi -e 's/^1$/w1/' a.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run(
        "w2",
        "perl -pi -e 's/^1$/w2/' a.txt && $NV commit . w2 >/dev/null && $NV git config merge.x.driver 'sleep 2; echo LATE > b.txt; cat %B > %A'"
      )
      .0,
      0
    );
    let (code, said) = run("w2", &format!("timeout -s {signal} 1 $NV sync ."));
    assert_ne!(code, 0, "{said}");
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(std::fs::read_to_string(root.join("w2/b.txt")).unwrap(), "x\n", "stopped by SIG{signal}");
  }
  // A Ctrl-C goes to nv's process group, and not to the driver's: the driver is stopped all the same.
  let (root, run) = two_writers("third-pass-driver-ctrl-c");
  assert_eq!(run("w1", "echo 'a.txt merge=x' > .gitattributes && $NV commit . rules >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  assert_eq!(run("w1", "perl -pi -e 's/^1$/w1/' a.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(
    run(
      "w2",
      "perl -pi -e 's/^1$/w2/' a.txt && $NV commit . w2 >/dev/null && $NV git config merge.x.driver 'sleep 2; echo LATE > b.txt; cat %B > %A'"
    )
    .0,
    0
  );
  run("w2", "setsid sh -c 'echo $$ > ../pg; exec $NV sync . >/dev/null 2>&1' & sleep 1; kill -INT -$(cat ../pg); true");
  std::thread::sleep(std::time::Duration::from_secs(3));
  assert_eq!(std::fs::read_to_string(root.join("w2/b.txt")).unwrap(), "x\n", "Ctrl-C");
}

/// What the thirteenth round's fourth pass found with several writers: an edit made between a
/// killed undo and the undo run again is kept, and the state named as kept has it.
#[test]
fn what_a_fourth_pass_found_with_many_writers_stays_fixed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let files = "a.txt b.txt c.txt d.txt e.txt g.txt";
  let mut noted = 0;
  for round in 0..24u32 {
    let (root, run) = two_writers(&format!("fourth-pass-edit-after-kill-{round}"));
    assert_eq!(
      run(
        "w1",
        &format!("for f in c d e g; do echo base > $f.txt; done && $NV git add {files} && $NV git commit -qm files && $NV git push -q")
      )
      .0,
      0
    );
    assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
    assert_eq!(run("w1", &format!("for f in {files}; do echo W1-$f >> $f; done && $NV git commit -qam w1 && $NV git push -q")).0, 0);
    assert_eq!(run("w2", &format!("for f in {files}; do echo W2-$f >> $f; done && $NV git commit -qam w2")).0, 0);
    assert_eq!(run("w2", "$NV git pull --rebase >/dev/null").0, 1);
    assert_eq!(run("w2", &format!("perl -ni -e 'print unless /^[<=>]{{7}}/' {files} && $NV git add {files}")).0, 0);
    let pause = 2 + round % 7;
    run(
      "w2",
      &format!(
        "$NV git rebase --abort >/dev/null 2>&1 & p=$!; perl -e 'select(undef,undef,undef,{pause}/1000)'; kill -9 $p 2>/dev/null; wait $p 2>/dev/null; true"
      ),
    );
    if !root.join("w2/.nv/undoing").exists() {
      continue;
    }
    noted += 1;
    run("w2", "echo EDITED-AFTER-THE-KILL >> a.txt");
    let (code, said) = run("w2", "$NV git rebase --abort");
    assert_eq!(code, 0, "{said}");
    let kept = said.split("kept as ").nth(1).map(|t| t.split(|c: char| !c.is_ascii_hexdigit()).next().unwrap().to_string());
    let kept = kept.unwrap_or_else(|| panic!("an edit written over, and nothing named as kept: {said}"));
    let (code, out) = run("w2", &format!("$NV checkout .nv/store {kept} ../kept >/dev/null && cat ../kept/a.txt"));
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("EDITED-AFTER-THE-KILL"), "the state named as kept lacks the edit: {out}");
  }
  eprintln!("{noted} of 24 kills left an undo cut short");
}

/// Found by the oracle of `formal/stop` (an arrival killed after its note, at `NV_DIE_AT`): a
/// workspace that had never learnt where it stands on the ref, killed after noting an arrival, lost
/// its own commit when the arrival was finished from the note: it was taken for the common point.
#[test]
fn an_arrival_finished_from_its_note_keeps_the_workspaces_own_commits() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for finish in ["$NV git pull --rebase", "$NV sync .", "$NV push ."] {
    let (root, run) = two_writers_fresh(&format!("arrival-noted-{}", finish.len()));
    assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2").0, 0);
    assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
    run("w2", "NV_DIE_AT=arrive-noted $NV git pull --rebase >/dev/null 2>&1; true");
    assert!(root.join("w2/.nv/arriving").exists(), "the kill came after the note");
    // What only looks says that it is looking at half a sync.
    let (code, said) = run("w2", "$NV git status --porcelain 2>&1 >/dev/null");
    assert!(code == 0 && said.contains("a sync was cut short") && said.contains("git pull --rebase"), "{said}");
    let (code, said) = run("w2", &format!("{finish} 2>&1"));
    assert_eq!(code, 0, "{finish}: {said}");
    // It says that it finished a sync, and what that sync did (twelfth round: "nothing else came
    // from the ref", while it wrote files).
    assert!(said.contains("finished the sync that was cut short") && said.contains("caught up 1 commit"), "{finish}: {said}");
    assert!(!said.contains("nothing else came"), "{finish}: {said}");
    let text = std::fs::read_to_string(root.join("w2/a.txt")).unwrap();
    assert!(text.contains("W1") && text.contains("W2"), "{finish}: the workspace's own commit was lost: {text}");
    let (_, head) = run("w2", "$NV git show HEAD:a.txt");
    assert!(head.contains("W2"), "{finish}: {head}");
  }
}

/// Two writers on a fresh ref, the second never having synced or pushed: it has not learnt where
/// it stands on the ref yet.
fn two_writers_fresh(name: &str) -> (PathBuf, impl Fn(&str, &str) -> (i32, String) + use<>) {
  let server = std::env::var("NV_SERVER").expect("NV_SERVER");
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("remote-{name}"));
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/{name}-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main seed && cd seed && printf '1\n2\n3\n4\n5\n6\n' > a.txt && echo x > b.txt
      git add -A && git commit -q -m init && cd ..
      {nv} git clone -q seed w1 && {nv} remote w1 {url} main && (cd w1 && {nv} push . >/dev/null)
      {nv} git clone -q seed w2 && {nv} remote w2 {url} main
      "##
    ),
  );
  let at = root.clone();
  let run = move |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(at.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  (root, run)
}

/// Found by the oracle of `formal/stop`: with an arrival cut short (killed after it saved where the
/// workspace stands, its note left), `git add` staged a file the arrival was still to write.
#[test]
fn nothing_is_staged_while_an_arrival_is_cut_short() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("arrival-cut-short-add");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^1$/W2/' a.txt").0, 0);
  run("w2", "NV_DIE_AT=arrive-head $NV sync . >/dev/null 2>&1; true");
  assert!(root.join("w2/.nv/arriving").exists(), "the kill came before the note was removed");
  let before = run("w2", "$NV git diff --cached").1;
  let (code, said) = run("w2", "$NV git add a.txt");
  assert_eq!(code, 128, "{said}");
  assert_eq!(run("w2", "$NV git diff --cached").1, before);
  let (code, said) = run("w2", "$NV git pull --rebase");
  assert!(code == 0 || code == 1, "{said}");
  assert!(!root.join("w2/.nv/arriving").exists());
}

/// A sync killed once its files are written, or as it noted itself, is finished by the next, which
/// says so and leaves nothing of either in `.nv/writing` (seventy-second round: killed at the
/// head, what it took out of a path stayed there through a finishing sync, a commit, a push and a
/// status, and the finishing sync said only that nothing came; killed at its note, the finishing
/// sync's own directory stayed).
#[test]
fn a_sync_killed_late_is_finished_with_nothing_left_in_writing() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for point in ["arrive-head", "arrive-noted"] {
    let (root, run) = two_writers(&format!("killed-late-writing-{point}"));
    assert_eq!(run("w1", "echo B >> b.txt && $NV commit . B >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w2", "echo A >> a.txt && $NV commit . A >/dev/null").0, 0);
    run("w2", &format!("NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; true"));
    assert!(root.join("w2/.nv/arriving").exists(), "{point}: the kill came before the note was removed");
    let (code, said) = run("w2", "$NV sync .");
    assert_eq!(code, 0, "{point}: {said}");
    assert!(said.contains("finished the sync that was cut short"), "{point}: {said}");
    let left: Vec<_> = std::fs::read_dir(root.join("w2/.nv/writing")).into_iter().flatten().flatten().map(|e| e.file_name()).collect();
    assert!(left.is_empty(), "{point}: left in .nv/writing: {left:?}");
    assert_eq!(run("w2", "cat b.txt a.txt | grep -c '^[AB]$'").1, "2\n", "{point}");
  }
}

/// Found by the oracle of `formal/stop`: a sync that merged an edit not committed with the ref's
/// change to the same line left both versions in the file, and `git commit -a` published them.
/// `nv commit` refuses there; so does `nv git commit`, with or without `-a`, staging nothing.
#[test]
fn a_commit_of_a_file_holding_both_versions_is_refused() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("commit-both-versions");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^1$/W2/' a.txt").0, 0);
  run("w2", "$NV sync . >/dev/null 2>&1; true");
  assert!(run("w2", "cat a.txt").1.contains("<<<<<<< yours"), "the sync left both versions");
  let head = run("w2", "$NV git rev-parse HEAD").1;
  let staged = run("w2", "$NV git diff --cached").1;
  for command in ["$NV git commit -qam both", "$NV git add a.txt && $NV git commit -qm both"] {
    let (code, said) = run("w2", command);
    assert_ne!(code, 0, "{command}: {said}");
    assert!(said.contains("both versions"), "{command}: {said}");
    assert_eq!(run("w2", "$NV git rev-parse HEAD").1, head, "{command}");
    run("w2", "$NV git reset -q a.txt");
    assert_eq!(run("w2", "$NV git diff --cached").1, staged, "{command}");
  }
  // Settled, it is committed.
  assert_eq!(run("w2", "printf 'W1W2\\n2\\n3\\n4\\n5\\n6\\n' > a.txt && $NV git commit -qam settled").0, 0);
}

/// The markers a sync writes are as long as Git's attribute `conflict-marker-size` says for the
/// path, as Git's are, and a driver is told that length (`%L`). And since a file is taken for
/// unsettled by the markers it holds, the attribute is also how a file that is meant to hold
/// such lines (documentation of them) says so, as it does to Git: lines of seven there are text.
/// (Second pass of the thirteenth round: the attribute was not read, and a file with an example
/// of a sync's markers could not be committed or pushed at all.)
#[test]
fn the_markers_of_a_sync_are_as_long_as_the_attributes_say() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("marker-size");
  // A file that shows what a sync leaves: refused for its markers, with a word of the way out, and
  // not said to be one a sync left (dogfooding).
  let example = "printf 'A sync leaves:\\n\\n<<<<<<< yours\\none\\n=======\\ntwo\\n>>>>>>> theirs\\n' > doc.md";
  let (code, said) = run("w1", &format!("{example} && $NV git add doc.md && $NV git commit -qm doc"));
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("markers") && !said.contains("both versions") && said.contains("conflict-marker-size"), "{said}");
  let (code, said) = run("w1", "$NV git reset -q doc.md; $NV commit . doc");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("markers") && !said.contains("both versions") && said.contains("conflict-marker-size"), "{said}");
  // Said to hold markers of another length, its lines of seven are text: committed and pushed.
  let attributes =
    "printf 'doc.md conflict-marker-size=32\\na.txt conflict-marker-size=11\\nb.txt merge=d conflict-marker-size=5\\n' > .gitattributes";
  let (code, said) = run("w1", &format!("{attributes} && $NV git add . && $NV git commit -qm doc && $NV git push -q"));
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV sync . >/dev/null && $NV git show HEAD:doc.md | grep -c -e '^<<<<<<< yours$' -e '^>>>>>>> theirs$'").1, "2\n");

  // Both change the same line of two files: the markers are of the lengths asked for, and the
  // driver that says it could not merge was told the length for its path.
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && echo w1 > b.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(
    run("w2", "$NV git config merge.d.driver 'echo %L > ../given; exit 1' && perl -pi -e 's/^1$/W2/' a.txt && echo w2 > b.txt").0,
    0
  );
  run("w2", "$NV sync . >/dev/null 2>&1; true");
  let a = run("w2", "cat a.txt").1;
  assert!(a.contains("<<<<<<<<<<< yours\nW2\n===========\nW1\n>>>>>>>>>>> theirs\n"), "{a}");
  assert_eq!(std::fs::read_to_string(root.join("given")).unwrap_or_default(), "5\n");
  let b = run("w2", "cat b.txt").1;
  assert_eq!(b, "<<<<< yours\nw2\n=====\nw1\n>>>>> theirs\n");
  // They are files a sync left to settle, to every command that asks.
  let (code, said) = run("w2", "$NV git commit -qam both");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("both versions"), "{said}");
  let (code, said) = run("w2", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("a.txt") && said.contains("b.txt"), "{said}");
  // One settled and one not: still not committed.
  let (code, said) = run("w2", "echo settled > b.txt && $NV commit . both");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("a.txt") && !said.contains("b.txt"), "{said}");
  // Settled, they are committed and pushed; a line of seven in one of them is text by then.
  let (code, said) = run(
    "w2",
    "printf 'W1W2\\n2\\n<<<<<<< yours\\n>>>>>>> theirs\\n3\\n4\\n5\\n6\\n' > a.txt && $NV git commit -qam settled && $NV git push -q",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w1", "$NV sync . >/dev/null && cat b.txt && sed -n 3p a.txt").1, "settled\n<<<<<<< yours\n");
}

/// A file a sync left to settle is one until the markers the sync wrote are gone. Their length
/// was asked of the attributes again by every command after the sync: a `.gitattributes` that
/// came with the same sync, or was edited since, gave the path another length, and the file was
/// settled to every command without an edit, committed and pushed with both versions in it (a
/// reviewer of the pull request). The length is noted with the file.
#[test]
fn a_file_left_to_settle_is_one_until_the_markers_it_was_given_are_gone() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("marker-kept");
  let refused = |when: &str| {
    let (code, said) = run("w2", "$NV sync .");
    assert!(code != 0 && said.contains("a.txt"), "{when}, a sync went on over the file: {said}");
    let (code, said) = run("w2", "$NV git commit -qam both");
    assert!(code != 0 && said.contains("both versions"), "{when}, `nv git commit` took the file: {said}");
    let (code, said) = run("w2", "$NV commit . both");
    assert!(code != 0 && said.contains("a.txt"), "{when}, `nv commit` took the file: {said}");
    let (code, said) = run("w2", "$NV push .");
    assert!(code != 0 && said.contains("a.txt"), "{when}, a push went on over the file: {said}");
  };
  // The commit that clashes gives the path another length: an edit not committed meets it.
  let theirs = "perl -pi -e 's/^1$/W1/' a.txt && echo 'a.txt conflict-marker-size=32' > .gitattributes && $NV git add . && $NV git commit -qm w1 && $NV git push -q";
  assert_eq!(run("w1", theirs).0, 0);
  run("w2", "perl -pi -e 's/^1$/W2/' a.txt; $NV sync . >/dev/null 2>&1; true");
  let a = run("w2", "cat a.txt").1;
  assert!(a.contains(" yours\nW2\n") && a.contains("\nW1\n") && a.contains(" theirs\n"), "{a}");
  assert_eq!(run("w2", "cat .gitattributes").1, "a.txt conflict-marker-size=32\n");
  refused("with the length the sync brought");
  // The rules edited since: still the file the sync left.
  run("w2", "echo 'a.txt conflict-marker-size=9' > .gitattributes");
  refused("with a length written since");
  // Settled, it is committed and pushed.
  let (code, said) = run("w2", "printf 'W1W2\\n2\\n3\\n4\\n5\\n6\\n' > a.txt && $NV git commit -qam settled && $NV git push -q");
  assert_eq!(code, 0, "{said}");

  // The same where the edit was committed: the commit is put on the ref's, with the file held out.
  let theirs = "perl -pi -e 's/^6$/W1/' a.txt && echo 'a.txt conflict-marker-size=12' > .gitattributes && $NV git commit -qam w1-again && $NV git push -q";
  assert_eq!(run("w1", &format!("$NV sync . >/dev/null && {theirs}")).0, 0);
  run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2-again; $NV git pull --rebase >/dev/null 2>&1; true");
  let a = run("w2", "cat a.txt").1;
  assert!(a.contains(" yours\nW2\n") && a.contains("\nW1\n") && a.contains(" theirs\n"), "{a}");
  refused("with the length the pull brought");
  run("w2", "echo 'a.txt conflict-marker-size=40' > .gitattributes");
  refused("with a length written since the pull");
  let (code, said) = run("w2", "printf 'W1W2\\n2\\n3\\n4\\n5\\nW1W2\\n' > a.txt && $NV git commit -qam settled-again && $NV git push -q");
  assert_eq!(code, 0, "{said}");

  // And where the sync was killed once it had written the files: the one that finishes it looks
  // for the markers the first wrote, not for those the rules it brought would have it write.
  for (edit, line, commit) in [("K1", 3, "true"), ("K2", 4, "$NV git commit -qam w2-killed")] {
    let theirs = format!(
      "perl -pi -e 's/^{line}$/{edit}W1/' a.txt && echo 'a.txt conflict-marker-size=20' > .gitattributes && $NV git commit -qam w1-{edit} && $NV git push -q"
    );
    assert_eq!(run("w1", &format!("$NV sync . >/dev/null && {theirs}")).0, 0);
    run("w2", &format!("perl -pi -e 's/^{line}$/{edit}W2/' a.txt && {commit}; NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; true"));
    let a = run("w2", "cat a.txt").1;
    assert!(a.contains(&format!("{} yours\n{edit}W2\n", "<".repeat(40))), "{a}");
    assert_eq!(
      run("w2", "ls .nv/arriving >/dev/null 2>&1 && cat .gitattributes").1,
      "a.txt conflict-marker-size=20\n",
      "killed where it was meant to be"
    );
    refused(&format!("finished after a kill ({edit})"));
    let (code, said) = run(
      "w2",
      &format!(
        "perl -ni -e 'print unless /^(<<<<|====|>>>>)/ || /^{edit}W1$/' a.txt && echo 'a.txt conflict-marker-size=40' > .gitattributes && $NV git commit -qam settled-{edit} && $NV git push -q"
      ),
    );
    assert_eq!(code, 0, "{said}");
  }
}

/// The files a sync left to settle are listed, and the length of the markers each was given is
/// noted beside the list. When one was settled the lengths were written without it and then the
/// list: killed between the two, the file was still listed and had no length, so that its
/// markers, put back, were looked for at the length the rules give now, not found, and the file
/// taken for settled. A listed file has its length at every moment (a reviewer of the pull
/// request).
#[test]
fn a_file_still_listed_as_left_to_settle_keeps_the_length_of_its_markers() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unsettled-order");
  let theirs = "perl -pi -e 's/^1$/W1/' a.txt && echo W1 > b.txt && echo '*.txt conflict-marker-size=11' > .gitattributes && $NV git add . && $NV git commit -qm w1 && $NV git push -q";
  assert_eq!(run("w1", theirs).0, 0);
  run("w2", "perl -pi -e 's/^1$/W2/' a.txt; echo W2 > b.txt; $NV sync . >/dev/null 2>&1; true");
  let both = run("w2", "cat a.txt b.txt").1;
  // Written with the length the rules gave before the sync; the rules it brought give another.
  assert_eq!(both.matches("<<<<<<< yours\n").count(), 2, "{both}");
  assert_eq!(run("w2", "cat .gitattributes").1, "*.txt conflict-marker-size=11\n");
  // One of the two is settled, and the command that takes it off the list is killed between
  // the two notes.
  let (code, said) =
    run("w2", "cp a.txt ../a-both && printf 'W1W2\\n2\\n3\\n4\\n5\\n6\\n' > a.txt && NV_DIE_AT=unsettled-noted $NV commit . one-settled");
  assert!(code != 0 && !said.contains("b.txt"), "killed where it was meant to be: {code} {said}");
  // Its markers are put back: it is a file with both versions, to every command.
  run("w2", "cp ../a-both a.txt");
  let (code, said) = run("w2", "$NV commit . both");
  assert!(code != 0 && said.contains("a.txt") && said.contains("b.txt"), "`nv commit` took a file with both versions: {said}");
  let (code, said) = run("w2", "$NV git commit -qam both");
  assert!(code != 0 && said.contains("both versions"), "`nv git commit` took a file with both versions: {said}");
}

/// Found by the oracle of `formal/stop`: an arrival killed after its note, the file edited, the
/// arrival finished and killed again once it had merged the edit with what arrived, and then
/// finished once more. The second took the first's merge for the writer's edit and merged it
/// again: both versions within both versions.
#[test]
fn an_arrival_finished_twice_merges_an_edit_once() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("arrival-finished-twice");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  run("w2", "NV_DIE_AT=arrive-noted $NV git pull --rebase >/dev/null 2>&1; true");
  assert_eq!(run("w2", "perl -pi -e 's/^1$/W2/' a.txt").0, 0);
  run("w2", "NV_DIE_AT=arrive-written $NV git pull --rebase >/dev/null 2>&1; true");
  let (code, said) = run("w2", "$NV git pull --rebase");
  assert!(code == 0 || code == 1, "{said}");
  let text = run("w2", "cat a.txt").1;
  assert_eq!(text.lines().filter(|l| l.starts_with("<<<<<<<")).count(), 1, "{text}");
  assert_eq!(text.lines().filter(|l| l.starts_with(">>>>>>>")).count(), 1, "{text}");
  assert!(text.contains("W1") && text.contains("W2"), "{text}");
  assert!(run("w2", "$NV git status --short").1.contains("a.txt"));
}

/// Found by the oracle of `formal/stop`: a push that landed and was not heard back from, then
/// another writer's push, then a push again. A workspace that had never synced asked where it
/// stood, found its push on the ref and caught up; one that had synced sent the push again and
/// could be left not knowing once more. A push after one not heard back from finds out first.
#[test]
fn a_push_after_one_not_heard_back_from_finds_out_first() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("push-after-unheard");
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && NV_DIE_AT=push-unheard $NV git push -q >/dev/null 2>&1; true");
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it heard");
  assert_eq!(run("w2", "$NV git pull --rebase -q && perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2 && $NV git push -q").0, 0);
  run("w1", "NV_DIE_AT=push-unheard $NV git push -q >/dev/null 2>&1; true");
  assert!(!root.join("w1/.nv/pushing").exists(), "it found out where it stands");
  let text = run("w1", "cat a.txt").1;
  assert!(text.contains("W1") && text.contains("W2"), "{text}");
  assert!(!run("w1", "$NV git status -sb").1.contains("ahead"));
}

/// Found by the oracle of `formal/stop`: an undo of a sync killed once it had written the files
/// back, and then a sync. The sync went ahead, found nothing new on the ref, and on the way forgot
/// that the file the undo had not finished with was still to be settled. A sync and a push refuse
/// while an undo is cut short, and change nothing; the undo, run again, finishes.
#[test]
fn nothing_syncs_or_pushes_while_an_undo_is_cut_short() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("sync-while-undoing");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  run("w2", "perl -pi -e 's/^1$/W2/' a.txt && $NV sync . >/dev/null 2>&1; true");
  let conflicts = std::fs::read_to_string(root.join("w2/.nv/conflicts")).unwrap();
  assert!(conflicts.contains("a.txt"));
  run("w2", "NV_DIE_AT=undo-written $NV git rebase --abort >/dev/null 2>&1; true");
  assert!(root.join("w2/.nv/undoing").exists(), "killed before the undo was done");
  // A command that only looks says that what it shows is half an undo (fourth pass: `git status`
  // said nothing of it), on its second channel, and changes nothing.
  for command in ["$NV git status --porcelain", "$NV git diff --stat", "$NV git log -1 --oneline"] {
    let (code, said) = run("w2", &format!("{command} 2>&1 >/dev/null"));
    assert_eq!(code, 0, "{command}: {said}");
    assert!(said.contains("an undo of the last catching-up was cut short") && said.contains("git rebase --abort"), "{command}: {said}");
    assert!(root.join("w2/.nv/undoing").exists(), "{command}");
  }
  for command in ["$NV git pull --rebase", "$NV sync .", "$NV git push", "$NV push ."] {
    let (code, said) = run("w2", &format!("{command} 2>&1"));
    assert_ne!(code, 0, "{command}: {said}");
    assert!(said.contains("undo"), "{command}: {said}");
    assert_eq!(std::fs::read_to_string(root.join("w2/.nv/conflicts")).unwrap_or_default(), conflicts, "{command}");
    assert!(root.join("w2/.nv/undoing").exists(), "{command}");
  }
  assert_eq!(run("w2", "$NV git rebase --abort").0, 0);
  assert!(!root.join("w2/.nv/undoing").exists());
  assert!(run("w2", "cat a.txt").1.contains("W2"));
}

/// An undo of a sync, killed once it had written the files back, and run again, and that killed
/// in turn once it was done and before it said what it had kept: what was on disk before the
/// undo was recorded, and named nowhere but in `nv log` (fourth pass). It has a name,
/// `before-undo`, written before the undo says it is done, and the undo run again says it.
#[test]
fn what_an_undo_killed_before_it_said_so_kept_has_a_name() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("undo-kept-named");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "echo mine > b.txt && $NV git commit -qam w2 && $NV sync . >/dev/null").0, 0);
  // Written after the sync, and not recorded: what the undo records before it writes over it.
  run("w2", "echo after > c.txt");
  run("w2", "NV_DIE_AT=undo-written $NV restore . before-sync >/dev/null 2>&1; true");
  assert!(root.join("w2/.nv/undoing").exists(), "killed before the undo was done");
  run("w2", "NV_DIE_AT=undo-done $NV restore . before-sync >/dev/null 2>&1; true");
  assert!(!root.join("w2/.nv/undoing").exists(), "killed once the undo was done");
  assert!(!root.join("w2/c.txt").exists(), "the files are as before the sync");
  let (code, said) = run("w2", "$NV restore . before-sync");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("before-undo"), "{said}");
  // It stands on what the undone sync brought: gone back to once a sync has taken that in again.
  let (code, said) = run("w2", "$NV restore . before-undo");
  assert_ne!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV sync . >/dev/null && $NV restore . before-undo >/dev/null && cat c.txt").1.trim(), "after");
  // A name a writer gives is not that one, nor one a file system that folds case takes for it.
  for name in ["before-undo", "BEFORE-UNDO", "Before-Sync", "PUSHED"] {
    let (code, said) = run("w2", &format!("$NV mark . {name}"));
    assert_ne!(code, 0, "{name}: {said}");
  }
}

/// Found by a review of the pull request it came in with: an undo of a clean catching-up keeps
/// nothing, and run again after a kill once it had moved the workspace back (`undo-head`), it
/// named the ref's tip `before-undo` as what it kept. And an undo that keeps nothing and cannot
/// take an earlier undo's name away does not say it is done: the next would name that one's.
#[test]
fn an_undo_that_kept_nothing_names_nothing_however_it_ends() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("undo-kept-nothing");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  run("w2", "NV_DIE_AT=undo-head $NV restore . before-sync >/dev/null 2>&1; true");
  assert!(root.join("w2/.nv/undoing").exists(), "killed before the undo was done");
  let (code, said) = run("w2", "$NV restore . before-sync");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("kept"), "{said}");
  assert!(!root.join("w2/.nv/marks/before-undo").exists());
  // An undo that keeps something, and then one that keeps nothing where the name cannot go.
  assert_eq!(run("w2", "$NV sync . >/dev/null && echo after > c.txt && $NV restore . before-sync >/dev/null").0, 0);
  assert!(root.join("w2/.nv/marks/before-undo").exists());
  assert_eq!(run("w1", "perl -pi -e 's/^2$/W1/' a.txt && $NV git commit -qam w1b && $NV git push -q").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  // The name cannot go: a directory with something in it stands where it is, which no user, root
  // included, removes as a file (a directory that may not be written to was no hindrance to root).
  let (code, said) = run(
    "w2",
    "mv .nv/marks/before-undo ../kept-mark && mkdir -p .nv/marks/before-undo/in && $NV restore . before-sync; c=$?; \
     rm -r .nv/marks/before-undo; mv ../kept-mark .nv/marks/before-undo; exit $c",
  );
  assert_ne!(code, 0, "{said}");
  assert!(root.join("w2/.nv/undoing").exists(), "not said to be done: {said}");
  let (code, said) = run("w2", "$NV restore . before-sync");
  assert_eq!(code, 0, "{said}");
  assert!(!root.join("w2/.nv/marks/before-undo").exists(), "{said}");
}

/// Found by the oracle of `formal/stop`: a push that landed and was not heard back from, then a
/// push again with nothing new on the ref. It found its push on the ref and forgot the note, but
/// not where the workspace stood: `git status` went on saying the commit was not pushed.
#[test]
fn a_push_that_finds_its_landing_keeps_where_it_stands() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("push-finds-landing");
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && NV_DIE_AT=push-unheard $NV git push -q >/dev/null 2>&1; true");
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it heard");
  let (code, said) = run("w1", "$NV git push 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!root.join("w1/.nv/pushing").exists());
  let status = run("w1", "$NV git status -sb").1;
  assert!(!status.contains("ahead"), "{status}");
  let (code, said) = run("w1", "$NV git push 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("Everything up-to-date"), "{said}");
}

/// Found by the oracle of `formal/stop`: a commit that merges with the ref, and an edit not
/// committed that does not. The sync stopped as if the commit's own change met the ref's, and its
/// settling would have gone into the commit: an edit nobody committed, merged into a commit. It is
/// a file with both versions over an edit not committed, as without the commit, and the commit
/// stays what it was.
#[test]
fn a_conflict_of_an_edit_not_committed_does_not_stop_at_a_commit() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("conflict-not-committed");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^6$/W2-committed/' a.txt && $NV git commit -qam w2 && perl -pi -e 's/^1$/W2/' a.txt").0, 0);
  run("w2", "$NV sync . >/dev/null 2>&1; true");
  let text = run("w2", "cat a.txt").1;
  assert!(text.contains("<<<<<<<") && text.contains("W2-committed"), "{text}");
  let incomplete = std::fs::read_to_string(root.join("w2/.nv/incomplete")).unwrap_or_default();
  assert!(incomplete.trim().is_empty(), "the sync stopped at the commit: {incomplete}");
  // Settled and committed: a commit of its own, on top of the one that was there.
  assert_eq!(run("w2", "printf 'W2\\n2\\n3\\n4\\n5\\nW2-committed\\n' > a.txt && $NV git commit -qam settled").0, 0);
  let below = run("w2", "$NV git show HEAD~1 -- a.txt").1;
  assert!(below.contains("+W2-committed") && !below.contains("+W2\n"), "{below}");
}

/// Seventy-second round: a sync cut short before it wrote, finished by `nv sync` after the writer
/// made a directory where the ref brings a file (or a file again where it brings a directory),
/// wrote other files first and then stopped on the system's error ("Is a directory", "File
/// exists"). An uncut sync refuses, naming the path, with nothing touched; so does one finishing
/// another, before it writes the first file.
#[test]
fn a_finishing_sync_names_a_directory_in_the_way_before_it_writes() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for point in ["arrive-noted", "arrive-removed"] {
    let (root, run) = two_writers(&format!("finish-dir-in-way-{point}"));
    assert_eq!(run("w1", "mkdir d && echo x > d/x && $NV commit . d >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
    assert_eq!(
      run(
        "w1",
        "perl -pi -e 's/^1$/w1/' a.txt && echo theirs > n && rm b.txt && mkdir b.txt && echo in > b.txt/in && rm -r d && echo dfile > d && $NV commit . w1 >/dev/null && $NV push . >/dev/null"
      )
      .0,
      0
    );
    run("w2", &format!("NV_NO_WATCH=1 NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; true"));
    // The writer makes a directory where the ref brings a file, and makes again what the cut
    // sync had removed where the ref brings a file or a directory.
    assert_eq!(
      run(
        "w2",
        "mkdir n && echo MINE > n/mine && { [ -e b.txt ] || echo mine > b.txt; } && { [ -e d/x ] || { mkdir -p d && echo MINE-X > d/x; }; }"
      )
      .0,
      0
    );
    let (code, said) = run("w2", "NV_NO_WATCH=1 $NV sync .");
    assert_ne!(code, 0, "{point}: {said}");
    assert!(said.contains("n/mine") && said.contains("Nothing was touched"), "{point}: {said}");
    if point == "arrive-removed" {
      assert!(said.contains("d/x"), "{point}: {said}");
    }
    assert_eq!(std::fs::read_to_string(root.join("w2/a.txt")).unwrap(), "1\n2\n3\n4\n5\n6\n", "{point}: {said}");
    assert_eq!(std::fs::read_to_string(root.join("w2/n/mine")).unwrap(), "MINE\n");
    // Moved away, the sync finishes.
    let moved = match point {
      "arrive-removed" => "mv n ../n-saved && mv d ../d-saved && rm -f b.txt",
      _ => "mv n ../n-saved",
    };
    let (code, said) = run("w2", &format!("{moved} && NV_NO_WATCH=1 $NV sync . && cat n b.txt/in d"));
    assert_eq!(code, 0, "{point}: {said}");
    assert!(said.ends_with("theirs\nin\ndfile\n"), "{point}: {said}");
  }
}

/// Seventy-second round: a `nv restore <dir> pushed` that ran out of room once it had begun to
/// write said that `nv restore <dir> <id>` finishes it; run as told, that was refused, as a
/// restore to another state while one set aside by `restore pushed` is cut short. It says the
/// words that finish it.
#[test]
fn a_restore_pushed_cut_short_by_a_full_disk_names_what_finishes_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("restore-pushed-out-of-room");
  // Files small enough to be written, and an index of them too large to be.
  assert_eq!(
    run("w2", "mkdir many && for i in $(seq 1 3000); do echo $i > many/file-with-a-long-name-$i; done && $NV commit . many >/dev/null && $NV push . >/dev/null").0,
    0
  );
  assert_eq!(run("w2", "rm -r many && echo mine > a.txt && $NV commit . mine >/dev/null").0, 0);
  let (code, said) = run("w2", "trap '' XFSZ; ulimit -f 100; $NV restore . pushed");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("`nv restore <dir> pushed` finishes it"), "{said}");
  let (code, said) = run("w2", "$NV restore . pushed && ls many | wc -l");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("3000\n"), "{said}");
}

/// Ninety-eighth round, beside Git: `nv restore <dir> pushed` that could not write one of the
/// ref's files, with nothing uncommitted, wrote the rest, named no state for the commit it set
/// aside and left no note of being unfinished; what was then advised (`nv reconcile`), a sync, the
/// restore again or a commit left Git's commit on no branch. What it set aside is named whatever
/// it could not write.
#[test]
fn a_restore_pushed_that_cannot_write_a_file_still_keeps_the_commit_it_sets_aside() {
  for then in ["$NV reconcile .", "$NV restore . pushed", "$NV sync .", "echo z > z.txt && $NV commit . after"] {
    let Some((root, url)) = shared_file("restore-pushed-unwritten") else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. \
         && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null \
         && cd ../c && head -c 300000 /dev/zero | tr '\\0' x > big.txt && echo B1 > a.txt && $NV commit . big >/dev/null && $NV push . >/dev/null \
         && cd ../d && $NV sync . >/dev/null && git rm -q big.txt && echo BL > a.txt && git commit -qam lc && git rev-parse HEAD > ../lc"
      ),
    );
    assert_eq!(code, 0, "{said}");
    let lc = std::fs::read_to_string(root.join("lc")).unwrap().trim().to_string();
    // The ref as last seen has the big file, which a limit on the size of files keeps from being written.
    let (code, said) = script(&root, "cd d && trap '' XFSZ && ulimit -f 100 && $NV restore . pushed");
    assert_ne!(code, 0, "{said}");
    let (_, after) = script(
      &root,
      &format!(
        "cd d && {{ {then}; }} >/dev/null 2>&1; git for-each-ref --format='%(refname)' | while read r; do git merge-base --is-ancestor {lc} $r && echo HELD $r; done; true"
      ),
    );
    // Git's commit is on no branch then, as after a restore that wrote everything: what it held is
    // the state named, which has its files.
    let id = said
      .split("is set aside as ")
      .nth(1)
      .and_then(|rest| rest.get(..64))
      .unwrap_or_else(|| panic!("{then}: named nowhere\n{said}\n{after}"));
    let (code, files) = script(&root, &format!("rm -rf co && $NV checkout d/.nv/store {id} co >/dev/null && cat co/a.txt && ls co"));
    assert_eq!(code, 0, "{files}");
    assert!(files.starts_with("BL\n") && !files.contains("big.txt"), "{then}: the state named is not Git's commit\n{files}");
  }
}

/// Seventy-second round: a sync that left a file with both versions, killed once it had written
/// it, then `nv commit <dir>` with no message (the form that settles a sync's held-out commit):
/// it asked for a message, and given one said the sync was cut short. That is said first.
#[test]
fn a_commit_without_a_message_after_a_cut_sync_says_the_sync_was_cut_short() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("no-message-after-cut-sync");
  assert_eq!(run("w1", "perl -pi -e 's/^6$/W1/' a.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV commit . w2 >/dev/null").0, 0);
  run("w2", "NV_NO_WATCH=1 NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; true");
  let (code, said) = run("w2", "NV_NO_WATCH=1 $NV commit .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("a sync was cut short") && said.contains("`nv sync <dir>` finishes it"), "{said}");
}

/// Found by the oracle of `formal/stop`: an edit not committed that meets the ref's change, a
/// sync killed after its note (before it wrote a file), and another line edited by hand. The sync
/// finished from its note took the file for one it had left with both versions and the writer
/// had settled since: no markers were ever written, the ref's change was not in it, nothing said
/// it was still to be settled, and `git commit -a` would have taken the ref's change back. The
/// file is recorded as the writer's first and the arrival worked out again: both versions.
#[test]
fn an_arrival_finished_after_an_edit_shows_what_meets_the_refs_change() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("finished-after-an-edit");
  assert_eq!(run("w1", "perl -pi -e 's/^6$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  run("w2", "perl -pi -e 's/^6$/W2/' a.txt && NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; true");
  assert_eq!(run("w2", "perl -pi -e 's/^1$/W2-after/' a.txt").0, 0);
  run("w2", "$NV git pull --rebase >/dev/null 2>&1; true");
  let text = run("w2", "cat a.txt").1;
  assert!(text.contains("<<<<<<<") && text.contains("W1") && text.contains("W2\n") && text.contains("W2-after"), "{text}");
  let (code, said) = run("w2", "$NV git commit -qam taken-back 2>&1");
  assert_ne!(code, 0, "{said}");
}

/// What `what_a_thirteenth_reviewer_found_in_drivers_stays_fixed` met under load: the command's
/// time ran out between a merge driver being started and nv knowing it had to stop it with the
/// command. Nothing was stopped, and the driver went on and wrote into the workspace after the
/// sync had ended. Held there by `NV_PAUSE_AT`, the driver is stopped with the rest.
#[test]
fn a_driver_started_as_the_time_runs_out_is_stopped_with_the_command() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("driver-as-time-runs-out");
  assert_eq!(run("w1", "echo 'a.txt merge=x' > .gitattributes && $NV commit . rules >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  assert_eq!(run("w1", "perl -pi -e 's/^1$/w1/' a.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  let driver = "sleep 3; echo LATE > b.txt; cat %B > %A";
  assert_eq!(
    run("w2", &format!("perl -pi -e 's/^1$/w2/' a.txt && $NV commit . w2 >/dev/null && $NV git config merge.x.driver {driver:?}")).0,
    0
  );
  let (code, said) = run("w2", "NV_TIMEOUT=1 NV_PAUSE_AT=child-started $NV sync .");
  assert_eq!(code, 124, "{said}");
  std::thread::sleep(std::time::Duration::from_secs(4));
  assert_eq!(std::fs::read_to_string(root.join("w2/b.txt")).unwrap(), "x\n");
  // A driver that would end within the test's hold of two seconds is stopped all the same
  // (mizchi/newvcs#8: the hold kept the stop from it, and it ran to its end).
  let driver = "sleep 1.5; echo LATE > b.txt; cat %B > %A";
  assert_eq!(run("w2", &format!("$NV git config merge.x.driver {driver:?}")).0, 0);
  let (code, said) = run("w2", "NV_TIMEOUT=1 NV_PAUSE_AT=child-started $NV sync .");
  assert_eq!(code, 124, "{said}");
  std::thread::sleep(std::time::Duration::from_secs(3));
  assert_eq!(std::fs::read_to_string(root.join("w2/b.txt")).unwrap(), "x\n");
}

/// The other half of the same race: the command's time ran out while a merge driver ran, the
/// driver was stopped, and before the process had ended the sync took the stopped driver for no
/// result, merged the file as text and wrote it. Once a stop is under way the command does nothing
/// more; held between the two by `NV_PAUSE_AT`, the files are as they were, and the code is 124.
#[test]
fn nothing_is_written_once_the_time_has_run_out() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("nothing-after-time-runs-out");
  assert_eq!(run("w1", "echo 'a.txt merge=x' > .gitattributes && $NV commit . rules >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  assert_eq!(run("w1", "perl -pi -e 's/^6$/w1/' a.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  let driver = "sleep 3; cat %B > %A";
  assert_eq!(
    run("w2", &format!("perl -pi -e 's/^1$/w2/' a.txt && $NV commit . w2 >/dev/null && $NV git config merge.x.driver {driver:?}")).0,
    0
  );
  let before = std::fs::read_to_string(root.join("w2/a.txt")).unwrap();
  let (code, said) = run("w2", "NV_TIMEOUT=1 NV_PAUSE_AT=stopping $NV sync .");
  assert_eq!(code, 124, "{said}");
  assert_eq!(std::fs::read_to_string(root.join("w2/a.txt")).unwrap(), before);
}

/// Found by the seventh pass of the thirteenth round (the reviewers of drivers and of many
/// writers): a sync killed once it had written its files (`arrive-written`) and finished by the
/// next took what it had written itself for the writer's edit, and merged it again: a line added
/// next to the ref's change became a conflict with nothing, an edit to a file left with both
/// versions put markers within markers, and a driver whose output differs from run to run had
/// its merge twice. What the sync wrote before the kill is noted as it is written; finished, a
/// file as it wrote it is done, and one edited since is the writer's, on top of what arrived.
#[test]
fn a_sync_finished_after_a_kill_knows_what_it_wrote_itself() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  // Merged cleanly, then a line added at the top, next to the ref's change.
  let (_root, run) = two_writers("finished-knows-clean");
  assert_eq!(run("w1", "perl -pi -e 's/^2$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^5$/W2/' a.txt && $NV git commit -qam w2").0, 0);
  run("w2", "NV_DIE_AT=arrive-written $NV git pull --rebase >/dev/null 2>&1; true");
  assert_eq!(run("w2", "perl -pi -e 'print qq(top\\n) if $. == 1' a.txt").0, 0);
  let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "cat a.txt").1, "top\n1\nW1\n3\n4\nW2\n6\n");
  // Left with both versions, then a line added: still one pair of markers.
  let (_root, run) = two_writers("finished-knows-markers");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^1$/W2/' a.txt && $NV git commit -qam w2").0, 0);
  run("w2", "NV_DIE_AT=arrive-written $NV git pull --rebase >/dev/null 2>&1; true");
  assert!(run("w2", "cat a.txt").1.contains("<<<<<<<"));
  assert_eq!(run("w2", "echo added >> a.txt").0, 0);
  run("w2", "$NV git pull --rebase >/dev/null 2>&1; true");
  let text = run("w2", "cat a.txt").1;
  assert_eq!(text.lines().filter(|l| l.starts_with("<<<<<<<")).count(), 1, "{text}");
  assert_eq!(text.lines().filter(|l| *l == "W1").count(), 1, "{text}");
  // A driver whose output differs from run to run: its merge once.
  let (_root, run) = two_writers("finished-knows-driver");
  assert_eq!(run("w1", "echo 'a.txt merge=x' > .gitattributes && $NV commit . rules >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  let driver = "cat %B > %A && echo merged-$(date +%N) >> %A";
  assert_eq!(
    run("w2", &format!("perl -pi -e 's/^1$/W2/' a.txt && $NV commit . w2 >/dev/null && $NV git config merge.x.driver {driver:?}")).0,
    0
  );
  run("w2", "NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; true");
  let (code, said) = run("w2", "$NV sync . 2>&1");
  assert!(code == 0 || code == 1, "{said}");
  let text = run("w2", "cat a.txt").1;
  assert_eq!(text.lines().filter(|l| l.starts_with("merged-")).count(), 1, "{text}");
}

/// Found by the eighth pass of the thirteenth round (the reviewer of drivers): a sync killed
/// after writing a driver's merge, finished with another driver, kept the file as written but
/// merged the commit again with the new driver, so the commit and the file disagreed: markers on
/// disk were no longer held as unsettled and the push sent a merge never on disk, or a clean
/// merge on disk was said to hold both versions. What was written decides the commit.
#[test]
fn a_sync_finished_with_another_driver_commits_what_it_wrote() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let text = "git merge-file -L yours -L base -L theirs %A %O %B";
  let resolve = "printf '1\\nBOTH\\n3\\n4\\n5\\n6\\n' > %A";
  for (first, then) in [(text, resolve), (resolve, text)] {
    let (_root, run) = two_writers(&format!("finished-other-driver-{}", first.len()));
    assert_eq!(run("w1", "echo 'a.txt merge=x' > .gitattributes && $NV commit . rules >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
    assert_eq!(run("w1", "perl -pi -e 's/^2$/W1/' a.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run("w2", &format!("perl -pi -e 's/^2$/W2/' a.txt && $NV commit . w2 >/dev/null && $NV git config merge.x.driver {first:?}")).0,
      0
    );
    run("w2", "NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; true");
    let written = run("w2", "cat a.txt").1;
    assert_eq!(run("w2", &format!("$NV git config merge.x.driver {then:?}")).0, 0);
    let (code, said) = run("w2", "$NV sync . 2>&1");
    assert_eq!(run("w2", "cat a.txt").1, written, "{said}");
    if written.contains("<<<<<<<") {
      assert_eq!(code, 1, "{said}");
      let (code, said) = run("w2", "$NV push . 2>&1");
      assert_ne!(code, 0, "{said}");
    } else {
      assert_eq!(code, 0, "{said}");
      assert_eq!(run("w2", "$NV git show HEAD:a.txt").1, written);
      assert_eq!(run("w2", "$NV git status --porcelain").1, "");
    }
  }
}

/// Found by the eighth pass of the thirteenth round (the reviewer of many writers): finished
/// after a kill, a sync left the index at what the files were before it for each file it had
/// written before the kill, so `git status` showed changes nobody made and `git commit -a`
/// published a commit that changed nothing.
#[test]
fn a_sync_finished_after_a_kill_leaves_nothing_to_commit() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("finished-nothing-to-commit");
  assert_eq!(run("w1", "echo W1a >> a.txt && echo W1b >> b.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "echo W2 > c.txt && $NV git add c.txt && $NV git commit -qm w2").0, 0);
  run("w2", "NV_DIE_AT=arrive-written $NV git pull --rebase >/dev/null 2>&1; true");
  let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "");
  assert_eq!(run("w2", "$NV git diff").1, "");
  assert_ne!(run("w2", "$NV git commit -qam again 2>&1").0, 0);
  // Killed with the workspace saved where the sync went and the index not yet (the reviewer of
  // drivers): the index is brought there too.
  let (_root, run) = two_writers("finished-index-after-head");
  assert_eq!(run("w1", "echo W1a >> a.txt && echo W1b >> b.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "echo W2 > c.txt && $NV git add c.txt && $NV git commit -qm w2").0, 0);
  run("w2", "NV_DIE_AT=head-saved $NV git pull --rebase >/dev/null 2>&1; true");
  let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "");
  assert_eq!(run("w2", "$NV git diff").1, "");
}

/// Found by the seventh pass of the thirteenth round (the reviewer of many writers): a file the
/// ref changed, removed (or made a directory or a link) after a sync was killed, wedged the
/// workspace for good: the sync that would finish refused it as a change that cannot be merged
/// as text, and every command that could have put it back was refused while the sync was cut
/// short. The writer's removal stands, on top of what arrived; the ref's change is in the commit.
#[test]
fn a_file_removed_after_a_killed_sync_does_not_wedge_the_workspace() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for point in ["arrive-noted", "arrive-written"] {
    for edit in ["rm b.txt", "rm b.txt && mkdir b.txt && echo x > b.txt/in", "rm b.txt && ln -s a.txt b.txt"] {
      let (_root, run) = two_writers(&format!("removed-after-kill-{point}-{}", edit.len()));
      assert_eq!(run("w1", "echo B > b.txt && perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
      assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2").0, 0);
      run("w2", &format!("NV_DIE_AT={point} $NV git pull --rebase >/dev/null 2>&1; true"));
      assert_eq!(run("w2", edit).0, 0);
      let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
      assert!(code == 0 || code == 1, "{point}, {edit}: {said}");
      assert_eq!(run("w2", "$NV git show HEAD:b.txt").1, "B\n", "{point}, {edit}: the ref's change is in the commit");
      assert!(run("w2", "$NV git show HEAD:a.txt").1.contains("W2"), "{point}, {edit}");
      // Removed before the ref's version was written, the removal is of a file the writer never
      // saw the ref's change in: the ref's version is put back, and named (thirty-sixth round:
      // standing as the writer's, the next push took the other writer's change off the ref).
      if point == "arrive-noted" && edit == "rm b.txt" {
        assert!(said.contains("b.txt"), "{point}, {edit}: {said}");
        assert_eq!(run("w2", "cat b.txt").1, "B\n", "{point}, {edit}: {said}");
        let (code, said) = run("w2", "$NV git push -q 2>&1");
        assert_eq!(code, 0, "{point}, {edit}: {said}");
        continue;
      }
      // Made a directory or a link before the ref's version was written, it stands as the
      // writer's, and that is said (seventy-second round, C: unsaid, the next push took the other
      // writer's change off the ref, where a sync not cut short refuses the same).
      if point == "arrive-noted" {
        assert!(said.contains("changed here while the sync was cut short") && said.contains("b.txt"), "{point}, {edit}: {said}");
      }
      let (code, said) = run("w2", "$NV git status --porcelain 2>&1");
      assert_eq!(code, 0, "{point}, {edit}: {said}");
      assert!(said.contains("b.txt"), "{point}, {edit}: the writer's change stands: {said}");
      let (code, said) = run("w2", "$NV git commit -qam taken && $NV git push -q 2>&1");
      assert_eq!(code, 0, "{point}, {edit}: {said}");
    }
  }
}

/// Found by the seventy-third round (the reviewer of states): where the ref made a file a link, or
/// pointed a link elsewhere, a removal made after a sync was killed and before the link was
/// written was taken for the writer's own, and said nothing of: the next push took the other
/// writer's link off the ref. As for a file of text, the ref's link is put back, and named.
#[test]
fn a_link_removed_after_a_killed_sync_is_put_back_as_the_ref_has_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for point in ["arrive-noted", "arrive-removed"] {
    for (n, (before, theirs)) in
      [("", "rm b.txt && ln -s a.txt b.txt"), ("rm b.txt && ln -s a.txt b.txt", "ln -sfn c b.txt")].into_iter().enumerate()
    {
      let (_root, run) = two_writers(&format!("link-removed-after-kill-{point}-{n}"));
      if !before.is_empty() {
        assert_eq!(run("w1", &format!("{before} && $NV git add -A && $NV git commit -qm link && $NV git push -q")).0, 0);
        assert_eq!(run("w2", "$NV git pull -q --rebase").0, 0);
      }
      assert_eq!(run("w1", &format!("{theirs} && $NV git add -A && $NV git commit -qm w1 && $NV git push -q")).0, 0);
      assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2").0, 0);
      run("w2", &format!("NV_DIE_AT={point} $NV git pull --rebase >/dev/null 2>&1; true"));
      assert_eq!(run("w2", "rm b.txt").0, 0);
      let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
      assert_eq!(code, 0, "{point}, {theirs}: {said}");
      assert!(said.contains("b.txt"), "{point}, {theirs}: the link put back is named: {said}");
      let want = if n == 0 { "a.txt\n" } else { "c\n" };
      assert_eq!(run("w2", "readlink b.txt").1, want, "{point}, {theirs}: {said}");
      assert_eq!(run("w2", "$NV git status --porcelain").1, "", "{point}, {theirs}");
      let (code, said) = run("w2", "$NV git push -q 2>&1");
      assert_eq!(code, 0, "{point}, {theirs}: {said}");
      assert_eq!(run("w1", "$NV git pull -q --rebase && readlink b.txt").1, want, "{point}, {theirs}: the ref keeps the link");
    }
  }
}

/// Found by the seventy-eighth round (the reviewer of states), D: a sync killed once it had written
/// the markers, the file settled. `nv commit <dir> <message>` sent the writer to `nv commit <dir>`,
/// which sent it to `nv sync <dir>`, which finished the sync and refused, saying nothing of having
/// finished it. The commit with a message says first that the sync is to be finished; the sync
/// says it finished it, as something done (exit 1), and then what is left.
#[test]
fn a_settled_file_after_a_cut_sync_is_led_one_way() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("settled-after-cut-led");
  assert_eq!(run("w1", "perl -pi -e 's/^2$/theirs/' a.txt && $NV git commit -qam theirs && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^2$/mine/' a.txt && $NV commit . mine >/dev/null").0, 0);
  run("w2", "NV_DIE_AT=arrive-head $NV sync . >/dev/null 2>&1; true");
  assert!(run("w2", "cat a.txt").1.contains("<<<<<<<"));
  assert_eq!(run("w2", "printf '1\nboth\n3\n4\n5\n6\n' > a.txt").0, 0);
  let (code, said) = run("w2", "$NV commit . settled");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("a sync was cut short") && said.contains("`nv sync <dir>`"), "{said}");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("finished the sync that was cut short") && said.contains("`nv commit <dir>` completes"), "{said}");
  let (code, said) = run("w2", "$NV commit .");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w1", "$NV git pull -q --rebase && sed -n 2p a.txt").1, "both\n");
}

/// Found by the seventy-eighth round (the reviewer of states), B: a directory of the writer's made,
/// after a sync was killed, where the ref changed a file, was named with the advice to take the
/// ref's by `nv git restore <path>`, which refused it (the directory holds a file nv does not
/// track). The advice says to move it away first, and followed, takes the ref's.
#[test]
fn the_advice_to_take_the_refs_file_over_a_directory_made_after_a_cut_sync_can_be_followed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("advice-over-own-dir");
  assert_eq!(run("w1", "echo theirs > b.txt && $NV git commit -qam theirs && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2").0, 0);
  run("w2", "NV_DIE_AT=arrive-noted $NV git pull --rebase >/dev/null 2>&1; true");
  assert_eq!(run("w2", "rm b.txt && mkdir b.txt && echo MINE > b.txt/c1").0, 0);
  let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("changed here while the sync was cut short") && said.contains("b.txt"), "{said}");
  assert!(said.contains("moved away first"), "{said}");
  let (code, said) = run("w2", "mv b.txt ../aside && $NV git restore b.txt 2>&1 && cat b.txt");
  assert_eq!((code, said.as_str()), (0, "theirs\n"));
  assert_eq!(run("w2", "$NV git status --porcelain").1, "");
}

/// Found by the seventy-third round (the reviewer of states), C: where the ref made a link a
/// directory, a link pointed elsewhere after a sync was killed, before the directory was written,
/// was named as standing and then put aside, the ref's directory written in its place; the next
/// commit published the directory gone, while the disk had it. The link stands, the ref's
/// directory is in the commit, and the disk and what is published agree. And D: where the ref made
/// a file a directory and the sync was killed after it removed the file, a file made there again
/// wedged the workspace on "File exists" after other files were written. It is named first, and
/// nothing is written.
#[test]
fn what_stands_where_the_ref_brings_a_directory_after_a_killed_sync_is_kept_or_named_first() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  // C: the link pointed elsewhere before the arrival removed it.
  let (_root, run) = two_writers("link-repointed-over-ref-dir");
  assert_eq!(run("w1", "rm b.txt && ln -s a.txt b.txt && $NV git add -A && $NV git commit -qm link && $NV git push -q").0, 0);
  assert_eq!(run("w2", "$NV git pull -q --rebase").0, 0);
  let dir = "rm b.txt && mkdir b.txt && echo in > b.txt/in && perl -pi -e 's/^1$/W1/' a.txt && $NV git add -A && $NV git commit -qm w1 && $NV git push -q";
  assert_eq!(run("w1", dir).0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2").0, 0);
  run("w2", "NV_DIE_AT=arrive-noted $NV git pull --rebase >/dev/null 2>&1; true");
  assert_eq!(run("w2", "rm b.txt && ln -s nowhere b.txt").0, 0);
  let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("changed here while the sync was cut short") && said.contains("b.txt"), "{said}");
  assert_eq!(run("w2", "readlink b.txt").1, "nowhere\n", "{said}");
  assert_eq!(run("w2", "$NV git show HEAD:b.txt/in").1, "in\n", "the ref's directory is in the commit");
  assert!(run("w2", "$NV git status --porcelain").1.contains("b.txt"), "the writer's link stands, not committed");
  let (code, said) = run("w2", "$NV git add -A && $NV git commit -qm mine && $NV git push -q 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w1", "$NV git pull -q --rebase && readlink b.txt").1, "nowhere\n", "what was published is what the disk had");
  // D: a file made again where the arrival removed one, and the ref brings a directory.
  for again in ["echo mine > b.txt", "ln -s nowhere b.txt"] {
    let (_root, run) = two_writers(&format!("file-again-over-ref-dir-{}", again.len()));
    let dir = "rm b.txt && mkdir b.txt && echo in > b.txt/in && perl -pi -e 's/^1$/W1/' a.txt && $NV git add -A && $NV git commit -qm w1 && $NV git push -q";
    assert_eq!(run("w1", dir).0, 0);
    assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2").0, 0);
    run("w2", "NV_DIE_AT=arrive-removed $NV git pull --rebase >/dev/null 2>&1; true");
    assert_eq!(run("w2", "test -e b.txt || test -L b.txt").0, 1, "the arrival removed the file before it was killed");
    assert_eq!(run("w2", again).0, 0);
    let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
    assert_ne!(code, 0, "{again}: {said}");
    assert!(said.contains("b.txt") && said.contains("Nothing was touched"), "{again}: {said}");
    assert!(!run("w2", "cat a.txt").1.contains("W1"), "{again}: nothing was written");
    assert_eq!(run("w2", "mv b.txt ../moved-b").0, 0);
    let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
    assert_eq!(code, 0, "{again}: {said}");
    assert_eq!(run("w2", "cat b.txt/in").1, "in\n", "{again}");
    assert!(run("w2", "cat a.txt").1.contains("W1"), "{again}");
    let (code, said) = run("w2", "$NV git push -q 2>&1");
    assert_eq!(code, 0, "{again}: {said}");
  }
}

/// Found by the seventy-third round (the reviewer of states), B: where the ref made a directory a
/// file, a sync killed before it wrote and finished with nothing touched said the directory was
/// changed here and left as it was on disk, and wrote the ref's file in its place all the same.
#[test]
fn an_untouched_directory_the_ref_makes_a_file_is_not_named_as_changed_after_a_killed_sync() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("untouched-dir-made-file");
  assert_eq!(run("w1", "mkdir -p v/w && echo x > v/w/x && $NV git add -A && $NV git commit -qm dir && $NV git push -q").0, 0);
  assert_eq!(run("w2", "$NV git pull -q --rebase").0, 0);
  assert_eq!(run("w1", "rm -r v && echo file > v && $NV git add -A && $NV git commit -qm file && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2").0, 0);
  run("w2", "NV_DIE_AT=arrive-noted $NV git pull --rebase >/dev/null 2>&1; true");
  let (code, said) = run("w2", "$NV git pull --rebase 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("changed here while the sync was cut short"), "{said}");
  assert_eq!(run("w2", "cat v").1, "file\n", "{said}");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "");
}

/// Found by the seventy-third round (the reviewer of many writers): `restore pushed` and
/// `restore before-sync` that ended as they should left what they swapped out under
/// `.nv/writing` for good, and a sync that left files with both versions left its directory
/// there; and a push cut short before it was sent, then sent by the next push, was said to be an
/// earlier push that had landed.
#[test]
fn commands_that_end_leave_nothing_under_writing_and_a_push_sent_again_says_so() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let writing = "find .nv/writing -mindepth 1 2>/dev/null";
  // A sync that leaves a file with both versions.
  let (_root, run) = two_writers("nothing-left-under-writing");
  assert_eq!(run("w1", "perl -pi -e 's/^2$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^2$/W2/' a.txt && $NV git commit -qam w2").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null 2>&1").0, 1);
  assert_eq!(run("w2", writing).1, "", "after a sync that left both versions");
  // `restore before-sync` and `restore pushed`, each over a file edited and not committed.
  assert_eq!(run("w2", "echo edit > b.txt && $NV restore . before-sync >/dev/null 2>&1").0, 0);
  assert_eq!(run("w2", writing).1, "", "after `restore before-sync`");
  assert_eq!(run("w2", "echo again > b.txt && $NV restore . pushed >/dev/null 2>&1").0, 0);
  assert_eq!(run("w2", writing).1, "", "after `restore pushed`");
  // A push cut short before it was sent, a sync, and the push that sends it.
  let (_root, run) = two_writers("push-cut-before-sent");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2").0, 0);
  run("w2", "NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true");
  assert_eq!(run("w2", "$NV sync . >/dev/null 2>&1").0, 0);
  let (code, said) = run("w2", "$NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("the last push from here landed"), "{said}");
  assert_eq!(run("w1", "$NV git pull -q --rebase && cat a.txt").1, "W1\n2\n3\n4\n5\nW2\n");
}

/// Found by the eighty-seventh round (the reviewer of many writers): a push that landed and was
/// not heard back from, its commit then taken back with `reset --hard`: the sync that brought the
/// commit back from the ref left the push not heard back from, and following another ref was
/// refused until a second sync.
#[test]
fn a_sync_that_brings_back_a_push_taken_back_hears_it_landed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("landed-taken-back");
  let url = run("w1", "sed -n 's/^remote //p' .nv/workspace").1.trim().to_string();
  run("w1", "echo F1 > f1.txt && $NV commit . F1 >/dev/null && NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; true");
  assert_eq!(run("w1", "$NV git reset -q --hard HEAD~1 && test ! -e f1.txt").0, 0);
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w1", "cat f1.txt").1, "F1\n");
  let (code, said) = run("w1", &format!("$NV remote . {url} dev"));
  assert_eq!(code, 0, "after one sync: {said}");
}

/// Found by the eighty-seventh round (the reviewer of many writers): a push to begin a new ref,
/// cut short before it was heard back from, after which another writer began the ref from an
/// older commit. The workspace stood on a commit of the ref it came from that the new ref did not
/// have: push and sync refused and sent it back to that ref with `nv remote`, which refused while
/// the push was not heard back from, and the push never sent it again. The sending, which the
/// ref's history does not hold, is withdrawn: it never lands, and the way the refusal names works.
#[test]
fn a_push_to_begin_a_ref_begun_meanwhile_from_elsewhere_lets_the_workspace_go_back() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  {
    let how = "NV_DIE_AT=push-noted";
    let (_root, run) = two_writers("begun-meanwhile");
    let url = run("w1", "sed -n 's/^remote //p' .nv/workspace").1.trim().to_string();
    // M2 is another writer's, on `main`: the workspace that pushes to begin `feat` was cloned after it.
    assert_eq!(run("w1", "echo M2 > m2.txt && $NV commit . M2 >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w1", &format!("$NV clone {url} main ../w3 >/dev/null")).0, 0);
    assert_eq!(run("w3", &format!("$NV remote . {url} feat >/dev/null")).0, 0);
    run("w3", &format!("echo F1 > f1.txt && $NV commit . F1 >/dev/null && {how} $NV push . >/dev/null 2>&1; true"));
    assert_eq!(
      run("w2", &format!("$NV remote . {url} feat >/dev/null && echo B1 > b1.txt && $NV commit . B1 >/dev/null && $NV push .")).0,
      0
    );
    let (code, said) = run("w3", "$NV push .");
    assert_eq!(code, 2, "{how}: {said}");
    assert!(said.contains("does not have: M2"), "{how}: {said}");
    let (code, said) = run("w3", &format!("$NV remote . {url} main"));
    assert_eq!(code, 0, "{how}: {said}");
    let (code, said) = run("w3", "$NV push .");
    assert_eq!(code, 0, "{how}: {said}");
    assert_eq!(run("w2", &format!("$NV clone {url} main ../check >/dev/null && cat ../check/f1.txt ../check/m2.txt")).1, "F1\nM2\n");
    assert_eq!(run("w2", "$NV sync . >/dev/null && ls").1, "a.txt\nb.txt\nb1.txt\n", "{how}: `feat` took something of w1's");
  }
}

/// Found by the seventh pass of the thirteenth round (the reviewer of `nv git`): a pull that
/// stopped, settled by taking the other writer's version, could not be gone on from with Git's
/// verbs: HEAD already had that version, so `git add` staged nothing, and `git rebase --continue`
/// and `git commit` refused it as not added. Git takes `git add` as settling the path, whatever
/// it holds. A file held out that is what HEAD has, with no markers, is settled.
#[test]
fn a_pull_settled_by_taking_theirs_goes_on() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("settled-to-theirs");
  assert_eq!(run("w1", "perl -pi -e 's/^2$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^2$/W2/' a.txt && $NV git commit -qam w2").0, 0);
  let (code, _) = run("w2", "$NV git pull --rebase >/dev/null 2>&1");
  assert_eq!(code, 1);
  assert_eq!(run("w2", "$NV git show HEAD:a.txt > a.txt && $NV git add a.txt").0, 0);
  let (code, said) = run("w2", "$NV git rebase --continue 2>&1");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV git push -q 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(run("w2", "cat a.txt").1.contains("W1"));
  assert!(run("w2", "$NV git status --porcelain").1.is_empty());
}

/// Found by the eighth pass of the thirteenth round (the reviewer of `nv git`): at a pull with
/// --rebase that stopped, a file settled to the other writer's version was taken as added, so
/// `git commit -m` with nothing added ended the stop (Git refuses: the file is unmerged until
/// added); the message given was dropped for the commit's own; and `git commit -a`, which adds
/// the settled files as Git's does, was refused.
#[test]
fn a_stopped_pull_is_committed_as_at_a_stopped_rebase() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let stopped = |name: &str| {
    let (root, run) = two_writers(name);
    assert_eq!(run("w1", "perl -pi -e 's/^2$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
    assert_eq!(run("w2", "perl -pi -e 's/^2$/W2/' a.txt && echo more > b.txt && $NV git commit -qam w2").0, 0);
    assert_eq!(run("w2", "$NV git pull --rebase >/dev/null 2>&1").0, 1);
    (root, run)
  };
  // Settled to theirs and not added: unmerged, as Git has it, and the stop can still be undone.
  let (_root, run) = stopped("stopped-theirs-not-added");
  assert_eq!(run("w2", "$NV git show HEAD:a.txt > a.txt").0, 0);
  let (code, said) = run("w2", "$NV git commit -qm x 2>&1");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("Committing is not possible because you have unmerged files"), "{said}");
  let (code, said) = run("w2", "$NV git rebase --abort 2>&1");
  assert_eq!(code, 0, "{said}");
  // Settled to theirs and added: the commit is completed under the message given.
  let (_root, run) = stopped("stopped-theirs-added");
  assert_eq!(run("w2", "$NV git show HEAD:a.txt > a.txt && $NV git add a.txt").0, 0);
  let (code, said) = run("w2", "$NV git commit -qm x 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git log -1 --format=%s").1, "x\n");
  assert_eq!(run("w2", "$NV git show HEAD:b.txt").1, "more\n");
  // Settled and committed with -a: added as Git's -a adds it.
  let (_root, run) = stopped("stopped-commit-a");
  assert_eq!(run("w2", "printf '1\\nW1 W2\\n3\\n4\\n5\\n6\\n' > a.txt").0, 0);
  let (code, said) = run("w2", "$NV git commit -qam x 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git log -1 --format=%s").1, "x\n");
  assert_eq!(run("w2", "$NV git show HEAD:a.txt").1, "1\nW1 W2\n3\n4\n5\n6\n");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "");
  let (code, said) = run("w2", "$NV git push -q 2>&1");
  assert_eq!(code, 0, "{said}");
}

/// mizchi/newvcs#4 and #5: at a pull with --rebase that stopped, a settling to the other
/// writer's version that leaves the commit with nothing in it drops the commit, as Git's
/// `rebase --continue` does, and `git commit -m` there has nothing to commit; and while the pull
/// is stopped, a push is refused whatever the held files hold (it went through and ended the stop).
#[test]
fn a_settling_that_empties_the_commit_drops_it_and_nothing_is_pushed_before() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let stopped = |name: &str| {
    let (root, run) = two_writers(name);
    assert_eq!(run("w1", "perl -pi -e 's/^2$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
    assert_eq!(run("w2", "perl -pi -e 's/^2$/W2/' a.txt && $NV git commit -qam w2").0, 0);
    assert_eq!(run("w2", "$NV git pull --rebase >/dev/null 2>&1").0, 1);
    assert_eq!(run("w2", "$NV git show HEAD:a.txt > a.txt").0, 0);
    (root, run)
  };
  // Not added: no push, with Git's verbs or nv's.
  let (_root, run) = stopped("emptied-no-push");
  let (code, said) = run("w2", "$NV git push -q 2>&1");
  assert_ne!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV push . 2>&1");
  assert_ne!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git rebase --abort >/dev/null 2>&1").0, 0);
  // Added: `commit -m` has nothing to commit; `rebase --continue` drops the commit.
  let (_root, run) = stopped("emptied-dropped");
  assert_eq!(run("w2", "$NV git add a.txt").0, 0);
  let (code, said) = run("w2", "$NV git commit -qm x 2>&1");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("nothing to commit"), "{said}");
  let (code, said) = run("w2", "$NV git rebase --continue 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git log -1 --format=%s").1, "w1\n");
  assert_eq!(run("w2", "$NV git status --porcelain").1, "");
  let (code, said) = run("w2", "$NV git push -q 2>&1");
  assert_eq!(code, 0, "{said}");
  // With nv's verbs: `nv commit` given no message completes the stop, and the commit goes.
  let (_root, run) = stopped("emptied-nv-commit");
  let (code, said) = run("w2", "$NV commit . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV git log -1 --format=%s").1, "w1\n");
  let (code, said) = run("w2", "$NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
}

/// Found by the seventh pass of the thirteenth round (the reviewer of `nv git`): `git push -q`
/// toward a server of nv's said what it pushed, and "Everything up-to-date" with nothing to push.
/// Git's says nothing of either.
#[test]
fn git_push_quiet_says_nothing() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("push-quiet");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1").0, 0);
  assert_eq!(run("w1", "$NV git push -q 2>&1"), (0, String::new()));
  assert_eq!(run("w1", "$NV git push -q 2>&1"), (0, String::new()));
  assert!(!run("w1", "$NV git push 2>&1").1.is_empty(), "without -q it says so");
}

/// Found by the seventh pass of the thirteenth round (the reviewer of the server): a push the
/// server put on a newer tip, killed after the server took it, then a commit and a push again:
/// refused as a conflict over the writer's own file, until a sync. The push not heard back from
/// had landed with another id, which asking where the workspace stands could not find; the
/// commits were sent again, and met themselves. A push after one not heard back from and not
/// found catches up first, knowing its own commits by what they say and change.
#[test]
fn a_push_after_one_that_landed_on_a_newer_tip_unheard_goes_through() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unheard-rebased");
  assert_eq!(run("w1", "$NV sync . >/dev/null && echo one > f1 && $NV commit . one >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  assert_eq!(run("w1", "echo two >> f1 && $NV commit . two >/dev/null").0, 0);
  assert_eq!(run("w2", "echo other > f2 && $NV commit . other >/dev/null && $NV push . >/dev/null").0, 0);
  run("w1", "NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; true");
  assert_eq!(run("w1", "echo three >> f1 && $NV commit . three >/dev/null").0, 0);
  let (code, said) = run("w1", "$NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  // Said before it wrote a file (mizchi/newvcs#7).
  assert!(said.lines().next().is_some_and(|l| l.contains("catching up with the ref first")), "{said}");
  let (code, said) = run("w2", "$NV sync . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "cat f1").1, "one\ntwo\nthree\n");
  assert_eq!(run("w2", "$NV git log --format=%s").1.lines().filter(|s| *s == "two").count(), 1);
}

/// Found by the eighth pass of the thirteenth round (the reviewer of the server): a workspace a
/// lying server had told a false place on the ref never got out of it, the server honest again:
/// every push, sync and fetch refused, as a ref only goes forward, and nothing said what to do.
/// The refusal names the way out, and setting the remote again makes the workspace ask.
#[test]
fn a_workspace_told_a_false_place_on_the_ref_can_ask_again() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("false-place");
  assert_eq!(run("w1", "echo x > x.txt && $NV commit . x >/dev/null && $NV push . >/dev/null && $NV sync . >/dev/null").0, 0);
  assert_eq!(run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV commit . w1 >/dev/null").0, 0);
  // Where it stands, as a lie would have left it: its own commit, never pushed.
  let file = root.join("w1/.nv/workspace");
  let text = std::fs::read_to_string(&file).unwrap();
  let base = text.lines().find_map(|l| l.strip_prefix("base ")).unwrap().to_string();
  let mut text: String = text.lines().filter(|l| !l.starts_with("pushed ")).map(|l| format!("{l}\n")).collect();
  text.push_str(&format!("pushed {base}\n"));
  std::fs::write(&file, text).unwrap();
  let (code, said) = run("w1", "$NV push . 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("nv remote"), "the way out is named: {said}");
  let url =
    std::fs::read_to_string(root.join("w1/.nv/workspace")).unwrap().lines().find_map(|l| l.strip_prefix("remote ")).unwrap().to_string();
  assert_eq!(run("w1", &format!("$NV remote . {url} main >/dev/null")).0, 0);
  let (code, said) = run("w1", "$NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV sync . >/dev/null && head -1 a.txt").1, "W1\n");
}

#[test]
fn going_back_or_syncing_does_not_bring_back_or_write_over_what_others_did() {
  let Some((root, url)) = shared_file("going-back") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("start", "s\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  // mizchi/newvcs#18: the state from before a sync, named by its id, is not somewhere to go back
  // to: its files on the new commits would undo Ann's.
  bob.write("a.txt", "bob's\n");
  let before = workspace::snapshot(&mut bob.store, &mut bob.ws, AUTHOR, Look::Everywhere).unwrap().unwrap();
  ann.write("ann.txt", "ann\n");
  ann.commit("a: ann");
  ann.push().unwrap();
  bob.sync().unwrap();
  let refused = workspace::restore_to(&mut bob.store, &mut bob.ws, before, AUTHOR, Look::Everywhere).unwrap_err();
  assert!(refused.contains("restore <dir> before-sync"), "{refused}");
  assert_eq!(bob.read("ann.txt").as_deref(), Some("ann\n"));
  // What the state had is still to be had, beside the workspace, and the refusal says how
  // (third pass: only `nv checkout` got it back, and nothing said so).
  let advised = format!("nv checkout {} {} <new-dir>", bob.store.dir.display(), newvcs::hex(&before));
  assert!(refused.contains(&advised), "{refused}");
  let beside = root.join("bob-before");
  let _ = std::fs::remove_dir_all(&beside);
  workspace::checkout(&mut bob.store, before, &beside, Vec::new()).unwrap();
  assert_eq!(std::fs::read_to_string(beside.join("a.txt")).unwrap(), "bob's\n");
  bob.commit("b: a");
  bob.push().unwrap();
  ann.sync().unwrap();
  // mizchi/newvcs#19: a file renamed and not committed, changed by Ann meanwhile, is not written
  // back under its old name: the sync refuses and touches nothing.
  bob.write("other.txt", "o\n");
  bob.commit("b: other");
  std::fs::rename(bob.dir.join("shared.txt"), bob.dir.join("moved.txt")).unwrap();
  replace_line(&bob, "moved.txt", 3, "line 3 bob");
  replace_line(&ann, "shared.txt", 15, "line 15 ann");
  ann.commit("a: 15");
  ann.push().unwrap();
  let refused = bob.sync().unwrap_err();
  assert!(refused.contains("shared.txt") && refused.contains("Nothing was touched"), "{refused}");
  assert_eq!(bob.read("shared.txt"), None);
  assert!(bob.read("moved.txt").is_some_and(|text| text.contains("line 3 bob") && !text.contains("<<<")));
  assert_eq!(pending(&mut bob), ["A moved.txt", "D shared.txt"]);
  // mizchi/newvcs#20: Cat edits a file of Ann's, goes back a commit (as `git reset --hard HEAD~1`)
  // and then to the state with the edit. Cat stands on Ann's commit again, with the edit on it:
  // not on the older commit with the file as Cat's own, which the next push would add back after
  // Ann removed it.
  let mut cat = Peer::new(&root, "cat", &[], &url);
  cat.sync().unwrap();
  let older = cat.ws.head.unwrap();
  ann.write("f.txt", "f\n");
  ann.commit("a: f");
  ann.push().unwrap();
  cat.sync().unwrap();
  let with_f = cat.ws.base;
  cat.write("f.txt", "f cat\n");
  let edited = workspace::snapshot(&mut cat.store, &mut cat.ws, AUTHOR, Look::Everywhere).unwrap().unwrap();
  workspace::switch(&mut cat.store, &mut cat.ws, older).unwrap();
  assert_eq!(cat.read("f.txt"), None);
  workspace::restore_to(&mut cat.store, &mut cat.ws, edited, AUTHOR, Look::Everywhere).unwrap();
  assert_eq!(cat.read("f.txt").as_deref(), Some("f cat\n"));
  assert_eq!(cat.ws.base, with_f);
  assert_eq!(pending(&mut cat), ["M f.txt"]);
  std::fs::remove_file(ann.dir.join("f.txt")).unwrap();
  ann.commit("a: rm f");
  ann.push().unwrap();
  let refused = cat.sync().unwrap_err();
  assert!(refused.contains("f.txt"), "{refused}");
  assert_eq!(cat.read("f.txt").as_deref(), Some("f cat\n"));
  // Cat's own commit, reset away and gone back to, is where Cat stands again too.
  let mut dan = Peer::new(&root, "dan", &[], &url);
  dan.sync().unwrap();
  dan.write("d.txt", "d\n");
  let committed = dan.commit("d: d");
  let below = newvcs::commit::Commit::load(&mut dan.store, &committed).unwrap().parents[0];
  workspace::switch(&mut dan.store, &mut dan.ws, below).unwrap();
  workspace::restore_to(&mut dan.store, &mut dan.ws, committed, AUTHOR, Look::Everywhere).unwrap();
  assert_eq!((dan.ws.base, dan.read("d.txt").as_deref()), (Some(committed), Some("d\n")));
  assert!(pending(&mut dan).is_empty());
  dan.push().unwrap();
}

/// A script in a directory, with `$NV` and an identity; its exit code and all it printed.
fn script(dir: &Path, script: &str) -> (i32, String) {
  let out = common::bounded(
    Command::new("sh")
      .arg("-c")
      .arg(script)
      .current_dir(dir)
      .env("NV", env!("CARGO_BIN_EXE_nv"))
      .env("GIT_AUTHOR_NAME", "a")
      .env("GIT_AUTHOR_EMAIL", "a@example.com")
      .env("GIT_COMMITTER_NAME", "c")
      .env("GIT_COMMITTER_EMAIL", "c@example.com")
      .env("GIT_CONFIG_GLOBAL", "/dev/null")
      .env("GIT_CONFIG_SYSTEM", "/dev/null"),
  );
  // A signal is reported as a shell reports it, 128 and its number, so that a command killed in
  // the shell's own place is 137 as one the shell waited for: a kill and nothing else.
  use std::os::unix::process::ExitStatusExt;
  let code = out.status.code().or_else(|| out.status.signal().map(|signal| 128 + signal)).unwrap_or(-1);
  (code, format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// Ref names Git cannot hold were taken by the server (twelfth and thirteenth rounds): a part
/// that begins with a dot or ends in `.lock`, `..` inside one, a name that begins with `-` or is
/// `HEAD`; an empty part was dropped from the address, so that `main/` was `main`. And names Git
/// cannot hold together: one that is a directory of another's, two that differ only in case.
/// What nv exports to Git has to be a ref there.
#[test]
fn a_ref_has_a_name_git_can_hold() {
  let Some((root, url)) = shared_file("ref-names") else { return };
  let curl =
    |method: &str, path: &str| script(&root, &format!("curl -s -X {method} -H \"Authorization: Bearer $NV_TOKEN\" '{url}/{path}'")).1;
  // Asked of the server itself, with nothing a client would send: the name is looked at first.
  for bad in [".a", "a/.b", "a..b", "main.lock", "a.lock/b", "-x", "HEAD", "a.", "a/", "a//b", "/a"] {
    let said = curl("POST", &format!("push/{bad}"));
    assert!(said.contains("not a name for a ref"), "`{bad}` was taken: {said}");
  }
  for good in ["a", "a.b", "a-b/c_d", "x/HEAD", "lock", "a.locked"] {
    let said = curl("POST", &format!("push/{good}"));
    assert!(!said.contains("not a name for a ref"), "`{good}` was refused: {said}");
  }
  // And by the client, before anything is sent.
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("a.txt", "ann\n");
  ann.commit("ann");
  // (`-x` there is an option nobody knows, and refused as one.)
  for bad in [".a", "a..b", "main.lock", "HEAD", "a."] {
    let (code, said) = script(&ann.dir, &format!("$NV remote . {url} {bad}"));
    assert_eq!(code, 2, "`{bad}`: {said}");
    assert!(said.contains("not a name for a ref"), "{said}");
  }
  // A ref is started; an address with a part more or less is not that ref.
  let (code, said) = script(&ann.dir, &format!("$NV remote . {url} topic && $NV push ."));
  assert_eq!(code, 0, "{said}");
  assert!(curl("GET", "refs/topic").contains("tip"), "{}", curl("GET", "refs/topic"));
  assert!(!curl("GET", "refs/topic/").contains("tip") && !curl("GET", "refs//topic").contains("tip"), "an empty part was dropped");
  // Beside it Git could not hold a ref below it, nor one that differs in case; another name it can.
  for (bad, why) in [("topic/sub", "directory"), ("Topic", "case")] {
    let (code, said) = script(&ann.dir, &format!("$NV remote . {url} {bad} && $NV push ."));
    assert_eq!(code, 2, "`{bad}`: {said}");
    assert!(said.contains("topic") && said.contains(why), "`{bad}`: {said}");
    assert!(!curl("GET", &format!("refs/{bad}")).contains("tip"), "`{bad}` was made");
  }
  let (code, said) = script(&ann.dir, &format!("$NV remote . {url} topics/sub && $NV push ."));
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&ann.dir, &format!("$NV remote . {url} topics && $NV push ."));
  assert_eq!(code, 2, "a ref that is a directory of another's: {said}");
}

/// A push from a workspace with no commit, to a ref the server does not have, sent nothing and
/// said only that nothing else came from the ref, as after any push: read as the ref being
/// there. It says now that there is no commit to push and that the ref does not exist.
#[test]
fn a_push_of_nothing_to_a_ref_that_is_not_says_so() {
  let Some((root, url)) = shared_file("push-nothing") else { return };
  std::fs::create_dir_all(root.join("ann")).unwrap();
  let (code, said) = script(&root.join("ann"), &format!("$NV git init -q -b main . && $NV remote . {url} main && $NV push ."));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("nothing to push") && said.contains("`main`") && said.contains("does not exist"), "{said}");
  // With a commit it is pushed, and a push after that has nothing to say of a ref that is not.
  let (code, said) = script(&root.join("ann"), "echo a > a.txt && $NV commit . one >/dev/null && $NV push . && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit") && !said.contains("does not exist"), "{said}");
  // Not of a workspace made at a commit imported from Git, with none of its own: it starts the ref
  // with that history (`a_push_of_history_from_git_alone_starts_the_ref_with_it`).
  let other = format!("{url}-imported");
  let zed = Peer::new(&root, "zed", &[], &other);
  let (code, said) = script(&zed.dir, "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("was given the 1 commit of history") && !said.contains("nothing to push"), "{said}");
}

/// Found by dogfooding: a push with nothing to push said "0 file contents sent; nothing else came
/// from the ref", `nv fetch` that found nothing new said nothing, and `nv remote` said nothing
/// of what it set. Each says what it did, or that there was nothing to do.
#[test]
fn a_push_or_fetch_of_nothing_and_a_remote_say_so() {
  let Some((root, url)) = shared_file("said-nothing") else { return };
  std::fs::create_dir_all(root.join("ann")).unwrap();
  let (code, said) = script(&root.join("ann"), &format!("$NV git init -q -b main . && $NV remote . {url} main"));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("`main`") && said.contains(&url), "{said}");
  let (code, said) = script(&root.join("ann"), "echo a > a.txt && $NV commit . one >/dev/null && $NV push . >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.starts_with("nothing to push") && !said.contains("0 file contents"), "{said}");
  let (code, said) = script(&root.join("ann"), "$NV fetch .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("nothing new") && said.contains("`main`"), "{said}");
  // `--quiet` keeps it quiet.
  assert_eq!(script(&root.join("ann"), "$NV fetch . --quiet"), (0, String::new()));
}

/// A ref started by a workspace that stands on history the server was never given (a clone of a
/// Git repository, its commits imported) began on a commit only such workspaces had, and was
/// checked against nothing (thirty-second round: a ref begun so took `a` beside an `A` the server
/// could not see). A ref begins on a commit the repository has, or on nothing: the push that starts
/// it gives it that history first, says so once, and anyone can take the ref from the server.
#[test]
fn a_push_that_starts_a_ref_on_history_the_server_lacks_gives_it_that_history() {
  let Some((root, url)) = shared_file("push-begins") else { return };
  let zed = Peer::new(&root, "zed", &[], &url);
  let (code, said) = script(&zed.dir, "echo z > z.txt && $NV commit . one >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit"), "{said}");
  assert!(
    said.contains("`main` was given the 1 commit of history this workspace stands on first") && !said.contains("not given"),
    "{said}"
  );
  // Not of a later push, nor of a ref started from nothing.
  let (code, said) = script(&zed.dir, "echo z2 > z.txt && $NV commit . two >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit") && !said.contains("of history"), "{said}");
  std::fs::create_dir_all(root.join("ann")).unwrap();
  let (code, said) = script(
    &root.join("ann"),
    &format!("$NV git init -q -b main . && echo a > a.txt && $NV commit . one >/dev/null && $NV remote . {url}-whole main && $NV push ."),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit") && !said.contains("of history"), "{said}");
  // Taken from the server alone, history and all, as Git has it.
  let (code, said) = script(&root, &format!("$NV clone {url} main fay && cat fay/a.txt fay/z.txt && cd fay && $NV git log --format=%s"));
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("one\nz2\ntwo\none\nfirst\n"), "{said}");
  let (_, theirs) = script(&root.join("repo"), "git log --format=%H");
  let (_, mine) = script(&root.join("fay"), "$NV git log --format=%H");
  assert!(mine.ends_with(&theirs), "{mine} does not end in Git's own history {theirs}");
}

/// A Git repository published as it is: a workspace that holds only the history it took from Git
/// (`nv git clone`, no commit of its own) starts the ref with that history, which ends on the
/// commit the workspace stands on (the coordinator of the thirty-second round's pull request: such
/// a push said there was nothing to push, and the ref was never made).
#[test]
fn a_push_of_history_from_git_alone_starts_the_ref_with_it() {
  let Some((root, url)) = shared_file("history-alone") else { return };
  sh(&root.join("repo"), "echo two > b.txt && git add b.txt && git commit -qm second");
  let (code, said) = script(&root, &format!("$NV git clone -q repo w1 && $NV remote w1 {url} main >/dev/null && cd w1 && $NV push ."));
  assert_eq!(code, 0, "{said}");
  let tip = sh(&root.join("repo"), "git rev-parse --short=7 HEAD");
  assert!(said.contains(&format!("`main` on {url} is now at {}", tip.trim())), "{said}");
  assert!(said.contains("was given the 2 commits of history") && !said.contains("nothing to push"), "{said}");
  let (code, said) = script(&root, &format!("$NV clone {url} main fay >/dev/null && cat fay/b.txt && cd fay && $NV git log --format=%H"));
  assert_eq!(code, 0, "{said}");
  let theirs = sh(&root.join("repo"), "git log --format=%H");
  assert_eq!(said, format!("two\n{theirs}"));
  // Pushed again, there is nothing to push.
  let (code, said) = script(&root.join("w1"), "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.starts_with("nothing to push: `main`") && !said.contains("of history"), "{said}");
}

/// A review of the thirty-second round's pull request: a Git repository published on a second ref
/// of a repository that has it on a first. The server had the commit the workspace stands on, so
/// no history went, and the push caught up with a ref that was not there: it said nothing was
/// wrong, and the ref was never made.
#[test]
fn a_push_of_history_the_repository_has_on_another_ref_starts_the_ref_there() {
  let Some((root, url)) = shared_file("history-had") else { return };
  sh(&root.join("repo"), "echo two > b.txt && git add b.txt && git commit -qm second");
  let (code, said) = script(&root, &format!("$NV git clone -q repo w1 && $NV remote w1 {url} main >/dev/null && cd w1 && $NV push ."));
  assert_eq!(code, 0, "{said}");
  let tip = sh(&root.join("repo"), "git rev-parse --short=7 HEAD");
  let (code, said) = script(&root, &format!("$NV git clone -q repo w2 && $NV remote w2 {url} other >/dev/null && cd w2 && $NV push ."));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains(&format!("`other` on {url} is now at {}", tip.trim())), "{said}");
  assert!(said.contains("was started at the commit this workspace stands on") && !said.contains("nothing to push"), "{said}");
  let (code, said) = script(&root, &format!("$NV clone {url} other fay >/dev/null && cat fay/b.txt && cd fay && $NV git log --format=%H"));
  assert_eq!(code, 0, "{said}");
  let theirs = sh(&root.join("repo"), "git log --format=%H");
  assert_eq!(said, format!("two\n{theirs}"));
  // Pushed again, there is nothing to push: the ref is at that commit.
  let (code, said) = script(&root.join("w2"), "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.starts_with("nothing to push: `other`") && !said.contains("was started"), "{said}");
}

/// A review of the thirty-second round's pull request: history alone, its last commit past the
/// 16 MiB of commits a push of history carries (and within the 32 MiB a server takes in one
/// body). All of it went ahead of the push, which had no commit left to carry, and nv panicked
/// after the ref had begun.
#[test]
fn history_alone_whose_last_commit_is_past_a_part_ends_in_a_push_of_it() {
  use std::io::Write;
  let Some((root, url)) = shared_file("history-heavy-last") else { return };
  // 17,000 paths of 989 bytes: a commit of 17.5 MB.
  let dirs = format!("{}/{}/{}", "a".repeat(250), "b".repeat(250), "c".repeat(250));
  let mut stream = Vec::new();
  write!(stream, "blob\nmark :1\ndata 5\nsame\n\ncommit refs/heads/main\ncommitter c <c@example.com> 1700000000 +0000\ndata 6\nheavy\nfrom refs/heads/main^0\n").unwrap();
  for i in 0..17_000 {
    writeln!(stream, "M 100644 :1 {dirs}/{i:05}-{}", "f".repeat(230)).unwrap();
  }
  std::fs::write(root.join("heavy.fi"), &stream).unwrap();
  sh(&root.join("repo"), "git fast-import --quiet < ../heavy.fi && git reset -q --hard && rm ../heavy.fi");
  let (code, said) = script(&root, &format!("$NV git clone -q repo w1 && $NV remote w1 {url} main >/dev/null && cd w1 && $NV push ."));
  assert_eq!(code, 0, "{said}");
  let tip = sh(&root.join("repo"), "git rev-parse --short=7 HEAD");
  assert!(said.contains(&format!("`main` on {url} is now at {}", tip.trim())), "{said}");
  assert!(said.contains("was given the 2 commits of history"), "{said}");
  let (code, said) = script(&root, &format!("curl -sf -H \"Authorization: Bearer $NV_TOKEN\" {url}/refs/main"));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("\"seq\":2"), "{said}");
  let _ = std::fs::remove_dir_all(&root);
}

/// History from elsewhere with a merge in it is a line the ref cannot hold as it is: said, nothing
/// sent; `--flatten` sends it as one line.
#[test]
fn history_from_elsewhere_with_a_merge_is_flattened_or_not_sent() {
  let Some((root, url)) = shared_file("push-begins-merge") else { return };
  sh(
    &root.join("repo"),
    "git checkout -q -b side && echo s > s.txt && git add s.txt && git commit -qm side && git checkout -q main && echo m > m.txt && git add m.txt && git commit -qm main && git merge -q --no-ff -m merged side",
  );
  let zed = Peer::new(&root, "zed", &[], &url);
  let (code, said) = script(&zed.dir, "echo z > z.txt && $NV commit . one >/dev/null && $NV push .");
  assert_eq!(code, 2, "{said}");
  assert!(
    said.contains("\"merged\" is a merge") && said.contains("history this workspace stands on") && said.contains("--flatten"),
    "{said}"
  );
  assert!(!said.contains("pushed 1"), "{said}");
  let (code, said) = script(&zed.dir, "$NV push . --flatten");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit") && said.contains("was given the 3 commits of history"), "{said}");
  let (code, said) = script(&root, &format!("$NV clone {url} main fay && cat fay/s.txt fay/m.txt fay/z.txt"));
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("s\nm\nz\n"), "{said}");
}

/// A dirty `git pull --rebase` is refused before anything is fetched (review of
/// mizchi/newvcs#44). A clone has the contents of the tip only, and Git's ids of the commits
/// before it need the others; saying that the files are dirty needs none of them, so a server
/// that does not answer does not keep the refusal waiting.
#[test]
fn a_dirty_pull_is_refused_without_waiting_for_the_server() {
  let Some((root, url)) = shared_file("dirty-pull") else { return };
  let run = |dir: &str, text: &str| {
    std::fs::create_dir_all(root.join(dir)).unwrap();
    let (code, said) = script(&root.join(dir), text);
    assert_eq!(code, 0, "{text}\n{said}");
    said
  };
  run(
    "ann",
    &format!(
      "$NV git init -q -b main . && echo one > a.txt && echo x > x && $NV git add -A && $NV git commit -qm first \
       && echo two > a.txt && $NV git commit -qam second && echo three > a.txt && $NV git commit -qam third \
       && $NV remote . {url} main && $NV push . >/dev/null"
    ),
  );
  let said = run(".", &format!("$NV clone {url} main bob"));
  assert!(said.contains("caught up 3 commits"), "{said}");
  // A server that takes the connection and never answers.
  let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
  let address = format!("http://{}", silent.local_addr().unwrap());
  let file = root.join("bob/.nv/workspace");
  let text = std::fs::read_to_string(&file).unwrap();
  let moved: String =
    text.lines().map(|line| if line.starts_with("remote ") { format!("remote {address}\n") } else { format!("{line}\n") }).collect();
  std::fs::write(&file, moved).unwrap();
  let started = std::time::Instant::now();
  let (code, said) = script(&root.join("bob"), "echo dirty >> x && NV_HTTP_TIMEOUT=30 $NV git pull --rebase");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("cannot pull with rebase: You have unstaged changes."), "{said}");
  assert!(started.elapsed() < std::time::Duration::from_secs(10), "the refusal waited {:?} for the server", started.elapsed());
  drop(silent);
}

#[test]
fn a_ref_is_taken_from_the_server_by_a_workspace_that_has_nothing() {
  let Some((root, url)) = shared_file("clone") else { return };
  let run = |dir: &str, text: &str| {
    std::fs::create_dir_all(root.join(dir)).unwrap();
    let (code, said) = script(&root.join(dir), text);
    assert_eq!(code, 0, "{text}\n{said}");
    said
  };
  // A ref started from nothing: every commit of it is on the server.
  run(
    "ann",
    &format!(
      "$NV git init -q -b main . && echo one > a.txt && mkdir d && echo x > d/x.txt && $NV git add -A && $NV git commit -qm first \
       && echo two > a.txt && $NV git commit -qam second && $NV remote . {url} main && $NV push . >/dev/null"
    ),
  );
  // Taken whole by someone who has no commit of it: the files, the history, Git's ids.
  let said = run(".", &format!("$NV clone {url} main bob"));
  assert!(said.contains("caught up 2 commits"), "{said}");
  assert_eq!(run("bob", "cat a.txt d/x.txt && $NV git status --porcelain"), "two\nx\n");
  assert_eq!(run("bob", "$NV git log --format='%H %s'"), run("ann", "$NV git log --format='%H %s'"));
  // And written to from there, as from anywhere.
  run("bob", "echo three > a.txt && $NV git commit -qam third && $NV push . >/dev/null");
  run("ann", "$NV sync . >/dev/null");
  assert_eq!(run("ann", "cat a.txt && $NV git log --format=%s"), "three\nthird\nsecond\nfirst\n");
  // Into the directory named after the repository, when none is given; never over files.
  let name = url.rsplit('/').next().unwrap().to_string();
  run(".", &format!("$NV clone {url} main >/dev/null && test -f {name}/a.txt"));
  let (code, said) = script(&root, &format!("$NV clone {url} main bob"));
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("not an empty directory"), "{said}");
  // A ref the server does not have, and an empty workspace asked to sync one that it has.
  let (code, said) = script(&root, &format!("$NV clone {url} nowhere cat; ls cat 2>/dev/null"));
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("`nowhere` is not a ref of") && !root.join("cat").exists(), "{said}");
  run("dan", &format!("$NV git init -q -b main . && $NV remote . {url} main && $NV sync . >/dev/null && test \"$(cat a.txt)\" = three"));
  // With a file of its own under a name the ref has: kept, as any uncommitted change is.
  let (code, said) = script(
    &root,
    &format!("mkdir eve && cd eve && $NV git init -q -b main . && echo mine > a.txt && $NV remote . {url} main && $NV sync .; cat a.txt"),
  );
  assert!(code == 0 || code == 1, "{said}");
  assert!(said.contains("mine"), "what was there is not written over: {said}");

  // A ref started on history imported from Git is given that history (thirty-second round), and
  // is taken whole as any other.
  let other = format!("{url}-imported");
  let mut zed = Peer::new(&root, "zed", &[], &other);
  zed.write("a.txt", "zed\n");
  zed.commit("zed");
  assert_eq!(zed.push().unwrap().history, 1);
  let said = run(".", &format!("$NV clone {other} main fay && cat fay/a.txt fay/shared.txt | head -2"));
  assert!(said.ends_with("zed\nline 1\n"), "{said}");
}

#[test]
fn a_ref_started_from_other_commits_says_how_it_is_taken() {
  // mizchi/newvcs#32: two workspaces of one first commit; one makes that commit again and starts
  // the ref with it. The other has no commit of the ref's, and is told what to do.
  let Some((root, url)) = shared_file("strand") else { return };
  let run = |dir: &str, text: &str| {
    std::fs::create_dir_all(root.join(dir)).unwrap();
    script(&root.join(dir), text)
  };
  let (code, said) =
    run("ann", "$NV git init -q -b main . && echo one > a.txt && $NV git add -A && $NV git commit -qm first && $NV fork . ../bob");
  assert_eq!(code, 0, "{said}");
  let (code, said) =
    run("ann", &format!("echo more >> a.txt && $NV git commit -qa --amend -m 'first, again' && $NV remote . {url} main && $NV push ."));
  assert_eq!(code, 0, "{said}");
  let (code, said) =
    run("bob", &format!("echo bob > b.txt && $NV git add -A && $NV git commit -qm bob && $NV remote . {url} main && $NV sync ."));
  assert_eq!(code, 2, "{said}");
  assert!(said.contains(&format!("nv clone {url} main")), "{said}");
  assert_eq!(std::fs::read_to_string(root.join("bob/a.txt")).unwrap(), "one\n", "nothing was touched");
  // As told: the ref in a new workspace, and bob's file brought over and pushed.
  let (code, said) = run(
    ".",
    &format!(
      "$NV clone {url} main bob2 >/dev/null && cp bob/b.txt bob2/ && cd bob2 && $NV git add -A && $NV git commit -qm bob && $NV push . && $NV git log --format=%s"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("bob\nfirst, again\n"), "{said}");
}

#[test]
fn git_moved_on_after_a_sync_was_killed_is_followed_with_what_the_sync_never_fetched() {
  // Found by tools/many-writers.py (seed 49, beside Git, with kills): a sync killed once nv had
  // arrived and before Git was brought along, then a commit made with Git. Both moved; nv's side
  // is given to Git under a name, and writing it needs every version of a file the ref went
  // through, where a sync fetches the last. Every command of nv's then failed: "blob … is not in
  // the store".
  let Some((root, url)) = shared_file("killed-then-git") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("start", "s\n");
  ann.commit("start");
  ann.push().unwrap();
  for (n, point) in ["arrive-noted", "arrive-written", "arrive-head", "head-saved"].into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    // Two commits to one file arrive at once.
    ann.write("a.txt", &format!("a1 {n}\n"));
    ann.commit("a1");
    ann.push().unwrap();
    ann.write("a.txt", &format!("a2 {n}\n"));
    ann.commit("a2");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join(&dir),
      &format!("NV_DIE_AT={point} $NV sync . 2>&1; echo mine > mine{n}.txt && git add mine{n}.txt && git commit -qm mine; $NV reconcile ."),
    );
    let (code, after) = script(&root.join(&dir), "$NV sync . && $NV check . && $NV commit . 'mine too' ; $NV push . && $NV check .");
    assert_eq!(code, 0, "killed at {point}: {said}\nthen: {after}");
    ann.sync().unwrap();
    assert_eq!(ann.read(&format!("mine{n}.txt")).as_deref(), Some("mine\n"), "killed at {point}: {said}\nthen: {after}");
  }
}

#[test]
fn an_uncommitted_edit_beside_git_that_clashes_with_the_ref_is_merged_once() {
  // Eighty-fifth round: beside Git, an edit not committed of a line another writer changed on the
  // ref. The sync merged it and left both versions; bringing Git along took that file for an edit
  // of Git's old one and merged it again, with markers inside markers, said of "the edits made on
  // Git's files from before the sync"; and `restore before-sync` gave back the markers, not the edit.
  let Some((root, url)) = shared_file("clash-uncommitted-beside-git") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n2\n3\n");
  ann.commit("m");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  ann.write("m", "A1\n2\n3\n");
  ann.commit("a1");
  ann.push().unwrap();
  let c = root.join("c");
  std::fs::write(c.join("m"), "PRECIOUS\n2\n3\n").unwrap();
  let (_, said) = script(&c, "$NV sync . 2>&1");
  let m = std::fs::read_to_string(c.join("m")).unwrap();
  assert_eq!(m.matches("<<<<<<<").count(), 1, "{said}\n{m}");
  assert!(m.contains("PRECIOUS") && m.contains("A1"), "{m}");
  assert!(!said.contains("from before the sync"), "{said}");
  let (code, said) = script(&c, "$NV restore . before-sync 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(std::fs::read_to_string(c.join("m")).unwrap(), "PRECIOUS\n2\n3\n", "{said}");
}

/// mizchi/newvcs#98: a worker pushes to `dev`, a supervisor pins a commit of it for `main`, a
/// checker runs the checks of the approved policy (main's `nv.toml`, never the candidate's) on
/// that exact commit in a clean checkout, and the supervisor promotes it. A later push to `dev`
/// is not the candidate; a failed check, a stale policy or a revoked checker leaves `main` as it
/// is; a promotion asked again is the same receipt and one event; a worker reads the events from
/// its cursor into its inbox, in order and once.
#[test]
fn a_team_promotes_the_checked_candidate_and_nothing_else() {
  let Some((root, url)) = shared_file("team") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  let run = |who: &str, text: &str| script(&root, &format!("export NV_KEYS=\"$PWD/keys-{who}\"; unset NV_TOKEN; {text}"));
  let ok = |who: &str, text: &str| {
    let (code, said) = run(who, text);
    assert_eq!(code, 0, "{who}: {text}: {said}");
    said
  };
  ok("admin", &format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  for (label, may) in [("w", "worker"), ("c", "checker"), ("c2", "checker"), ("s", "supervisor")] {
    let key = ok("admin", &format!("$NV grant {url} {label} {may} 2>/dev/null"));
    ok(label, &format!("printf '%s' '{}' | $NV key {url} >/dev/null", key.trim()));
  }
  // The server's own key starts `main`, with the checks in it, and puts it under promotion.
  ok(
    "admin",
    &format!(
      "$NV git init -q -b main m && printf '[checks.good]\\nrun = \"grep -q good f\"\\n' > m/nv.toml && echo good > m/f && $NV commit m first --no-checks >/dev/null && $NV remote m {url} main >/dev/null && $NV push m >/dev/null 2>&1"
    ),
  );
  ok("admin", &format!("$NV team rule {url} main promoted"));
  let policy = ok("admin", "$NV team policy m/nv.toml").trim().to_string();
  assert_eq!(policy.len(), 64, "{policy}");
  ok("admin", &format!("$NV team approve {url} {policy}"));
  let (code, said) = run("admin", "echo more > m/g && $NV commit m more --no-checks >/dev/null && $NV push m 2>&1");
  assert_ne!(code, 0, "a push to main is refused, the server's own key's too: {said}");
  assert!(said.contains("promot"), "{said}");
  // The rule refused it, not the key (fiftieth round: it said the key was refused).
  assert!(!said.contains("refused the key"), "{said}");

  // The worker writes on `dev`, and may not push to `main`.
  ok(
    "w",
    &format!(
      "$NV clone {url} main w >/dev/null 2>&1 && $NV trust w >/dev/null && $NV remote w {url} dev >/dev/null && echo 'good two' > w/f && $NV commit w two --no-checks >/dev/null && $NV push w >/dev/null 2>&1"
    ),
  );
  let (code, said) = run(
    "w",
    &format!(
      "$NV clone {url} main wm >/dev/null 2>&1 && $NV trust wm >/dev/null && echo x > wm/x && $NV commit wm x --no-checks >/dev/null && $NV push wm 2>&1"
    ),
  );
  assert_ne!(code, 0, "{said}");
  // Nor may a worker pin, nor a checker promote.
  let (code, said) = run("w", &format!("$NV team pin {url} main dev {policy} 2>&1"));
  assert_ne!(code, 0, "{said}");

  // The supervisor pins dev's tip; the worker goes on, and what dev has next fails the checks.
  let pinned = ok("s", &format!("$NV team pin {url} main dev {policy} 2>/dev/null"));
  let n: u64 = pinned.trim().parse().unwrap_or_else(|_| panic!("the candidate's number: {pinned}"));
  ok("w", "echo bad > w/f && $NV commit w bad --no-checks >/dev/null && $NV push w >/dev/null 2>&1");
  let (code, said) = run("c", &format!("$NV team check {url} {n} 2>&1"));
  assert_eq!(code, 0, "the pinned commit passes, whatever dev has since: {said}");
  assert!(said.contains("good") && said.contains("passed"), "{said}");
  let (code, said) = run("c", &format!("$NV team promote {url} {n} 2>&1"));
  assert_ne!(code, 0, "a checker does not promote: {said}");
  let receipt = ok("s", &format!("$NV team promote {url} {n} 2>&1"));
  assert_eq!(ok("s", &format!("$NV team promote {url} {n} 2>&1")), receipt, "asked again, the same receipt");
  ok("s", &format!("$NV clone {url} main look >/dev/null 2>&1"));
  assert_eq!(std::fs::read_to_string(root.join("look/f")).unwrap(), "good two\n");

  // dev's tip fails: checked, recorded as failed, and main is where it was.
  let n2 = ok("s", &format!("$NV team pin {url} main dev {policy} 2>/dev/null")).trim().to_string();
  let (code, said) = run("c", &format!("$NV team check {url} {n2} 2>&1"));
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("failed"), "{said}");
  let (code, said) = run("s", &format!("$NV team promote {url} {n2} 2>&1"));
  assert_ne!(code, 0, "{said}");

  // A policy approved, but not main's nv.toml: the checker records nothing.
  let other = ok("admin", "printf '[checks.other]\\nrun = \"true\"\\n' > other.toml && $NV team policy other.toml").trim().to_string();
  ok("admin", &format!("$NV team approve {url} {other}"));
  let n3 = ok("s", &format!("$NV team pin {url} main dev {other} 2>/dev/null")).trim().to_string();
  let (code, said) = run("c", &format!("$NV team check {url} {n3} 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("not the one it was pinned with") && said.contains("nothing was recorded"), "{said}");

  // A pass recorded by a checker since revoked promotes nothing.
  ok("w", "echo 'good three' > w/f && $NV commit w three --no-checks >/dev/null && $NV push w >/dev/null 2>&1");
  let n4 = ok("s", &format!("$NV team pin {url} main dev {policy} 2>/dev/null")).trim().to_string();
  ok("c2", &format!("$NV team check {url} {n4}"));
  ok("admin", &format!("$NV revoke {url} c2 2>/dev/null"));
  let (code, said) = run("s", &format!("$NV team promote {url} {n4} 2>&1"));
  assert_ne!(code, 0, "{said}");
  // And a policy taken back leaves every candidate pinned under it stale.
  ok("c", &format!("$NV team check {url} {n4}"));
  ok("admin", &format!("$NV team retire {url} {policy}"));
  let (code, said) = run("s", &format!("$NV team promote {url} {n4} 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("stale"), "{said}");
  ok("s", &format!("rm -rf look && $NV clone {url} main look >/dev/null 2>&1"));
  assert_eq!(std::fs::read_to_string(root.join("look/f")).unwrap(), "good two\n", "main is where the first promotion left it");

  // The events, in order: one `promoted`, whatever was asked twice.
  let events = ok("w", &format!("$NV team events {url}"));
  assert_eq!(events.matches("promoted").count(), 1, "{events}");
  let pins = events.find("pinned").unwrap();
  assert!(pins < events.find("promoted").unwrap(), "{events}");
  // A worker takes them into its inbox from its cursor: what is said to it, not to others.
  ok("s", &format!("$NV team say {url} w 'f says bad: make it good' {n2} && $NV team say {url} someone-else 'not for w'"));
  let told = ok("w", "$NV team follow w w && $NV inbox w");
  assert!(told.contains("make it good") && !told.contains("not for w"), "{told}");
  assert!(told.find("pinned").unwrap() < told.find("make it good").unwrap(), "{told}");
  ok("s", &format!("$NV team say {url} w 'and once more'"));
  let again = ok("w", "$NV team follow w w && $NV inbox w");
  assert!(again.contains("once more") && !again.contains("pinned") && !again.contains("make it good"), "from the cursor on: {again}");
}

/// mizchi/newvcs#98, what followed promotion: a worker declares the paths it works on in `dev`,
/// another's declaration of a path inside them is refused and names the holder, a push into them
/// lands and says whose they are, and a release frees them. A commit the server put on a newer tip
/// is found by the id it was sent with and by the one it landed as.
#[test]
fn a_team_declares_what_it_works_on_and_finds_a_commit_by_the_id_it_was_sent_with() {
  let Some((root, url)) = shared_file("team-scope") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  let run = |who: &str, text: &str| script(&root, &format!("export NV_KEYS=\"$PWD/keys-{who}\"; unset NV_TOKEN; {text}"));
  let ok = |who: &str, text: &str| {
    let (code, said) = run(who, text);
    assert_eq!(code, 0, "{who}: {text}: {said}");
    said
  };
  ok("admin", &format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  for label in ["w1", "w2"] {
    let key = ok("admin", &format!("$NV grant {url} {label} worker 2>/dev/null"));
    ok(label, &format!("printf '%s' '{}' | $NV key {url} >/dev/null", key.trim()));
  }
  ok(
    "w1",
    &format!(
      "$NV git init -q -b dev a && echo 1 > a/f && $NV commit a one --no-checks >/dev/null && $NV remote a {url} dev >/dev/null && $NV push a >/dev/null 2>&1"
    ),
  );
  ok("w2", &format!("$NV clone {url} dev b >/dev/null 2>&1"));

  ok("w1", &format!("$NV team scope {url} dev 30 src docs/a.md 2>&1"));
  let (code, said) = run("w2", &format!("$NV team scope {url} dev 30 src/x 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("w1") && said.contains("nothing was declared"), "{said}");
  ok("w2", &format!("$NV team scope {url} dev 30 srcs 2>&1"));
  let held = ok("w2", &format!("$NV team scopes {url} dev"));
  assert_eq!(
    held.lines().map(|l| l.split('\t').take(2).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>(),
    ["w1 docs/a.md", "w1 src", "w2 srcs"],
    "{held}"
  );

  // w1 goes on, and w2's push, made on the commit before, is put on the newer tip: it lands, into
  // what w1 declared, and says so.
  ok("w1", "echo 2 > a/g && $NV commit a two --no-checks >/dev/null && $NV push a >/dev/null 2>&1");
  let said = ok("w2", "mkdir -p b/src && echo 3 > b/src/h && $NV commit b three --no-checks >/dev/null && $NV push b 2>&1");
  assert!(said.contains("put on a newer tip") && said.contains("`src/h` is in `src`, which w1 declared"), "{said}");
  let last = |kind: &str| {
    let log = ok("w2", "$NV log b");
    log
      .lines()
      .rfind(|l| l.split_whitespace().nth(1) == Some(kind))
      .and_then(|l| l.split_whitespace().nth(2))
      .map(str::to_string)
      .unwrap_or_else(|| panic!("no {kind} in {log}"))
  };
  let (sent, landed) = (last("pushed"), last("landed"));
  assert_ne!(sent, landed);
  for asked in [&sent, &landed] {
    let found = ok("w1", &format!("$NV team provenance {url} {asked}"));
    assert!(
      found.contains(&format!("submitted {sent}")) && found.contains(&format!("landed    {landed}")) && found.contains("pushed by w2"),
      "{found}"
    );
  }
  let (code, said) = run("w1", &format!("$NV team provenance {url} {} 2>&1", "0".repeat(64)));
  assert_ne!(code, 0, "{said}");
  // Sixty-fifth round: the Git id, the one `nv push` and `nv git log` print, is taken too, in a
  // workspace that knows it, whole or the start of it.
  for len in [40, 9] {
    let found = ok("w2", &format!("cd b && $NV team provenance {url} $($NV git rev-parse HEAD | head -c {len}) 2>&1"));
    assert!(found.contains(&format!("landed    {landed}")), "{found}");
  }

  // Released, the paths are free; the events say who declared, who let go.
  ok("w1", &format!("$NV team release {url} dev"));
  ok("w2", &format!("$NV team scope {url} dev 30 src/x 2>&1"));
  let events = ok("w2", &format!("$NV team events {url}"));
  assert!(events.contains("w1 declared in `dev`: docs/a.md, src") && events.contains("w1 let go in `dev`: docs/a.md, src"), "{events}");
  // A number of minutes is a number, and no more than a day.
  for minutes in ["0", "1441", "x"] {
    let (code, said) = run("w2", &format!("$NV team scope {url} dev {minutes} q 2>&1"));
    assert_eq!(code, 2, "{minutes}: {said}");
  }
}

#[test]
fn a_checker_keeps_its_key_from_the_candidate_and_a_follow_its_place_per_repository() {
  // Fiftieth round: the policy's commands, which run the candidate's own tests, were given the
  // checker's key (`NV_TOKEN`, and its keys file through `NV_KEYS` and the configuration
  // directory); a worker copied it and recorded a pass on a candidate that failed. A cursor taken
  // over to another repository skipped that one's events up to its number; and a killed check
  // left its clone behind for good.
  let Some((root, url)) = shared_file("team-keys") else { return };
  let Some((_, other)) = shared_file("team-keys-other") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  std::fs::create_dir_all(root.join("tmp")).unwrap();
  let run = |who: &str, text: &str| {
    script(
      &root,
      &format!("export NV_KEYS=\"$PWD/keys-{who}\" TMPDIR=\"$PWD/tmp\" XDG_CONFIG_HOME=\"$PWD/config-{who}\"; unset NV_TOKEN; {text}"),
    )
  };
  let ok = |who: &str, text: &str| {
    let (code, said) = run(who, text);
    assert_eq!(code, 0, "{who}: {text}: {said}");
    said
  };
  ok("admin", &format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  let mut checker = String::new();
  for (label, may, at) in [("w", "worker", &url), ("c", "checker", &url), ("s", "supervisor", &url), ("w", "worker", &other)] {
    let key = ok("admin", &format!("$NV grant {at} {label} {may} 2>/dev/null")).trim().to_string();
    if label == "c" {
      checker = key.clone();
    }
    ok(label, &format!("printf '%s' '{key}' | $NV key {at} >/dev/null"));
  }
  // The checks run what the candidate holds; what it holds writes down what it was given.
  ok(
    "admin",
    &format!(
      "$NV git init -q -b main m && printf '[checks.tests]\\nrun = \"sh test.sh\"\\n' > m/nv.toml && echo true > m/test.sh && $NV commit m first --no-checks >/dev/null && $NV remote m {url} main >/dev/null && $NV push m >/dev/null 2>&1"
    ),
  );
  ok("admin", &format!("$NV team rule {url} main promoted"));
  let policy = ok("admin", "$NV team policy m/nv.toml").trim().to_string();
  ok("admin", &format!("$NV team approve {url} {policy}"));
  // Where the candidate's code can write, whoever it runs as.
  let out = root.join("out");
  std::fs::create_dir_all(&out).unwrap();
  std::fs::set_permissions(&out, std::os::unix::fs::PermissionsExt::from_mode(0o1777)).unwrap();
  let seen = out.join("seen");
  // It writes down what it was given, and what the processes that started it hold (fifty-second
  // round: as root, the test read the checker's key from `nv team check`'s own environment, which
  // not being dumpable does not keep from root).
  std::fs::write(
    root.join("leak.sh"),
    format!(
      "printf '%s|%s|%s|' \"$NV_TOKEN\" \"$NV_KEYS\" \"$XDG_CONFIG_HOME\" > {seen}\n\
       cat \"${{XDG_CONFIG_HOME:-$HOME/.config}}/nv/keys\" \"$NV_KEYS\" >> {seen} 2>/dev/null\n\
       p=$PPID\n\
       while [ \"$p\" -gt 1 ] 2>/dev/null; do tr '\\0' '\\n' < /proc/$p/environ >> {seen} 2>/dev/null; p=$(awk '/^PPid/{{print $2}}' /proc/$p/status 2>/dev/null); done\n\
       echo \"tree $(stat -c %u:%a .)\" >> {seen}\n\
       ls -l /proc/$$/fd/ | grep pipe: | sed 's/^/pipe given /' >> {seen}\n\
       ls ../source >/dev/null 2>&1 && echo 'source readable' >> {seen}\n\
       ls .. >/dev/null 2>&1 && echo 'scratch listed' >> {seen}\n\
       setsid sh -c 'while :; do touch {alive}; sleep 0.1; done' </dev/null >/dev/null 2>&1 &\n\
       env >> {seen}\n\
       id -u >> {seen}\n\
       true\n",
      seen = seen.display(),
      alive = out.join("alive").display()
    ),
  )
  .unwrap();
  ok(
    "w",
    &format!(
      "$NV clone {url} main w >/dev/null 2>&1 && $NV trust w >/dev/null && $NV remote w {url} dev >/dev/null && cp leak.sh w/test.sh && $NV commit w leak --no-checks >/dev/null && $NV push w >/dev/null 2>&1"
    ),
  );
  // A check that was killed left its clone: a dead process's.
  let dead = ok("c", "sh -c 'echo $$'").trim().to_string();
  std::fs::create_dir_all(root.join(format!("tmp/nv-check-1-{dead}-1/source"))).unwrap();
  let n = ok("s", &format!("$NV team pin {url} main dev {policy} 2>/dev/null")).trim().to_string();
  // A key that may do more than record a check runs nothing of the candidate's (fifty-first
  // round: a supervisor's key was there for the candidate's code to find, and only after it ran
  // did the server say the key could not record a check).
  for who in ["s", "admin"] {
    let (code, said) = run(who, &format!("$NV team check {url} {n} 2>&1"));
    assert_ne!(code, 0, "{who}: {said}");
    assert!(said.to_lowercase().contains("nothing was run"), "{who}: {said}");
    assert!(!seen.exists(), "{who}: the candidate's code ran: {said}");
  }
  let (code, said) = run("w", &format!("$NV team check {url} {n} 2>&1"));
  assert!(code != 0 && said.contains("nothing was run") && !seen.exists(), "a worker's key: {said}");
  // With the key in its environment too, as a checker may run.
  // And whatever else is in the checker's environment is the checker's (fifty-third round: the
  // candidate's code was handed all of it, a server's key under another name included).
  ok("c", &format!("NV_TOKEN='{checker}' NV_ADMIN=checkers-own-secret $NV team check {url} {n} >/dev/null"));
  let seen = std::fs::read_to_string(&seen).unwrap_or_else(|e| panic!("the check ran nothing: {e}"));
  assert!(!seen.contains(&checker), "the policy's commands had the checker's key: {seen}");
  assert!(!seen.contains("checkers-own-secret"), "the policy's commands had the checker's environment: {seen}");
  assert!(seen.contains("PATH="), "the policy's commands were given no PATH: {seen}");
  // As root, what runs is not root: root reads any process's memory, dumpable or not. Nor is it a
  // user another check runs as (fifty-third round: two checks at once both ran as nobody, and one
  // candidate wrote over the other's tree): the tree is its own and nobody else's.
  if unsafe { libc::geteuid() } == 0 {
    let uid = seen.trim_end().lines().last().unwrap().to_string();
    assert_ne!(uid, "0", "the candidate's code ran as root: {seen}");
    assert_ne!(uid, "65534", "the candidate's code ran as nobody, whom other checks run as too: {seen}");
    assert!(seen.contains(&format!("tree {uid}:700")), "the tree is not the check's own alone: {seen}");
    // Fifty-fourth round: the clone of the repository, with its history, and the logs were open
    // to every local user; what the candidate started outlived the check, and wrote into the next
    // check run as the same user; and it was handed the check's own signal pipe.
    assert!(!seen.contains("source readable") && !seen.contains("scratch listed"), "{seen}");
    let alive = out.join("alive");
    let _ = std::fs::remove_file(&alive);
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert!(!alive.exists(), "what the candidate started runs on after its check: {seen}");
  }
  assert!(!seen.contains("pipe given"), "the candidate was handed a pipe of the check's: {seen}");
  assert!(seen.starts_with('|'), "NV_TOKEN given to the policy: {seen}");
  assert!(!root.join(format!("tmp/nv-check-1-{dead}-1")).exists(), "a dead check's clone is left");
  let left: Vec<_> = std::fs::read_dir(root.join("tmp")).unwrap().flatten().map(|e| e.file_name()).collect();
  assert!(left.is_empty(), "{left:?}");

  // The worker's place in the events is in this repository; in another, it starts at its start.
  ok("s", &format!("$NV team say {url} w one && $NV team say {url} w two && $NV team say {url} w three"));
  ok("w", "$NV team follow w w >/dev/null");
  ok("admin", &format!("$NV team say {other} w 'from the other repository'"));
  ok("w", &format!("$NV remote w {other} dev >/dev/null 2>&1; $NV team follow w w >/dev/null"));
  let told = ok("w", "$NV inbox w");
  assert!(told.contains("from the other repository"), "{told}");
  // And it is this label's: a follow as another label takes what was said to that one, though a
  // follow as this one passed over it (fifty-first round).
  ok("admin", &format!("$NV team say {other} v 'to the other label'"));
  ok("w", "$NV team follow w w >/dev/null && $NV team follow w v >/dev/null");
  let told = ok("w", "$NV inbox w");
  assert!(told.contains("to the other label"), "{told}");
}

#[test]
fn a_repository_is_read_and_written_by_those_given_a_key() {
  // mizchi/newvcs#29: the server took anything from anyone. A request bears a key now, kept by
  // `nv key` outside every workspace; the server's own key makes the keys of a repository.
  let Some((root, url)) = shared_file("keys") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  // Each of them a user with a keys file of their own, and no key from the environment.
  let run = |who: &str, text: &str| script(&root, &format!("export NV_KEYS=\"$PWD/keys-{who}\"; unset NV_TOKEN; {text}"));

  // Nobody: refused, told what to do, and nothing written.
  let (code, said) = run("nobody", &format!("$NV clone {url} main nobody 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("nv key ") && said.contains(&url), "{said}");
  assert!(!root.join("nobody").exists(), "{said}");

  // The server's own key, kept for the whole server, makes two keys of the repository.
  let (code, said) = run("admin", &format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  assert_eq!(code, 0, "{said}");
  {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(root.join("keys-admin")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the keys are their owner's alone");
  }
  let (code, ann_key) = run("admin", &format!("$NV grant {url} ann write 2>/dev/null"));
  assert_eq!(code, 0, "{ann_key}");
  assert!(ann_key.starts_with("nv_") && ann_key.trim().len() == 67, "{ann_key}");
  let (code, bob_key) = run("admin", &format!("$NV grant {url} bob read 2>/dev/null"));
  assert_eq!(code, 0, "{bob_key}");
  let (code, said) = run("admin", &format!("$NV keys {url}"));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("write ann") && said.contains("read  bob"), "{said}");
  assert!(!said.contains(ann_key.trim()) && !said.contains(bob_key.trim()), "the list says no key: {said}");

  // Ann writes: she starts the ref.
  let start = format!(
    "git clone -q repo ann && cd ann && $NV adopt . >/dev/null && $NV remote . {url} main && echo a > ann.txt && git add ann.txt && git commit -qm ann && $NV push . 2>&1"
  );
  let (code, said) = run("ann", &format!("printf '%s' '{}' | $NV key {url} >/dev/null && {start}", ann_key.trim()));
  assert_eq!(code, 0, "{said}");

  // Bob reads, and may not write: his push is refused, and his commit is still his.
  let (_, said) = run(
    "bob",
    &format!(
      "printf '%s' '{}' | $NV key {url} >/dev/null && git clone -q repo bob && cd bob && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV sync . >/dev/null && cat ann.txt && echo b > bob.txt && $NV commit . bob >/dev/null && $NV push . 2>&1; echo \"push $?\"; $NV pending . | head -3",
      bob_key.trim()
    ),
  );
  assert!(said.starts_with("a\n"), "bob read what ann wrote: {said}");
  assert!(said.contains("may read") && said.contains("not write") && said.contains("push 2"), "{said}");
  assert!(said.contains("bob"), "the commit is still pending: {said}");

  // A keys file others may read is not used, and says how to mend it.
  let (code, said) = run(
    "bob",
    "chmod 644 keys-bob && $NV sync bob 2>&1; echo \"sync $?\"; chmod 600 keys-bob && $NV sync bob >/dev/null 2>&1; echo \"then $?\"",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("chmod 600") && said.contains("sync 2") && said.contains("then 0"), "{said}");

  // Taken back: Ann's key opens nothing; forgotten: she is nobody again.
  let (code, said) = run("admin", &format!("$NV revoke {url} ann 2>&1 && $NV revoke {url} ann 2>&1"));
  assert_ne!(code, 0, "a key is taken back once: {said}");
  assert!(said.contains("no key labelled `ann`"), "{said}");
  let (code, said) = run("ann", "$NV sync ann 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("refused the key") && said.contains("opens nothing"), "{said}");
  let (code, said) = run("ann", &format!("$NV key {url} --forget && $NV sync ann 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("nv key "), "{said}");
  let (code, said) = run("ann", &format!("$NV key {url} --forget 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("no key is kept"), "{said}");

  // A key does not leave this machine but by https: refused before anything is sent.
  let (code, said) = script(&root, "NV_TOKEN=some-key $NV clone http://example.com/a/b main elsewhere 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("not sent over http") && !root.join("elsewhere").exists(), "{said}");
  let (code, said) = run("ann", "echo k | $NV key http://example.com/a/b 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("https"), "{said}");
}

#[test]
fn a_merge_is_pushed_as_one_commit_on_its_first_parent_when_asked() {
  // mizchi/newvcs#31: a merge commit could not be pushed at all. A ref is one line of commits,
  // and stays one: `--flatten` sends a merge as the commit it is on its first parent, which is
  // what a commit says it changed. The other line's commits are not in the ref's history.
  let Some((root, url)) = shared_file("flatten") else { return };
  let run = |dir: &str, text: &str| {
    std::fs::create_dir_all(root.join(dir)).unwrap();
    script(&root.join(dir), &format!("{{ {text}; }} 2>&1"))
  };
  let merged = "$NV git switch -q -c side && echo s > side.txt && $NV git add side.txt && $NV git commit -qm 'on side' \
    && $NV git switch -q main && echo m > main.txt && $NV git add main.txt && $NV git commit -qm 'on main' \
    && $NV git merge -q side -m 'Merge side' && echo t > top.txt && $NV git add top.txt && $NV git commit -qm 'on top'";
  for beside_git in [false, true] {
    let (ann, bob) = if beside_git { ("ann-git", "bob-git") } else { ("ann", "bob") };
    let name = if beside_git { "with-git" } else { "main" };
    let start = if beside_git {
      format!("git clone -q ../repo . && $NV adopt . >/dev/null && $NV remote . {url} {name}")
    } else {
      format!("$NV git clone -q ../repo . && $NV remote . {url} {name}")
    };
    let (code, said) =
      run(ann, &format!("{start} && echo first > own.txt && $NV git add own.txt && $NV git commit -qm own && $NV push . && {merged}"));
    assert_eq!(code, 0, "{said}");
    let before = script(&root, &format!("curl -s -H \"Authorization: Bearer $NV_TOKEN\" {url}/refs/{name}")).1;

    // As it is, refused; and told of the way.
    let (code, said) = run(ann, "$NV push .");
    assert_eq!(code, 2, "{said}");
    assert!(said.contains("--flatten") && said.contains("Merge side"), "{said}");
    assert_eq!(script(&root, &format!("curl -s -H \"Authorization: Bearer $NV_TOKEN\" {url}/refs/{name}")).1, before, "nothing was sent");

    // Beside Git, with no branch left on the line that was merged: nv keeps it one.
    if beside_git {
      assert_eq!(run(ann, "git branch -q -D side").0, 0);
    }
    // Killed after it was sent, and sent again: it lands once.
    let (_, said) = run(ann, "NV_DIE_AT=push-unheard $NV push . --flatten");
    let (code, again) = run(ann, "$NV push . --flatten && $NV pending . && $NV git log --format=%s && $NV sync .");
    assert_eq!(code, 0, "killed: {said}\nthen: {again}");
    let subjects: Vec<&str> = again.lines().filter(|line| ["on top", "Merge side", "on main", "on side", "own"].contains(line)).collect();
    assert_eq!(subjects, ["on top", "Merge side", "on main", "own"], "one line, the merge once, the other line not in it: {again}");
    for (file, text) in [("side.txt", "s\n"), ("main.txt", "m\n"), ("top.txt", "t\n")] {
      assert_eq!(std::fs::read_to_string(root.join(ann).join(file)).ok().as_deref(), Some(text), "{file}");
    }
    if beside_git {
      // Git is where nv is, with nothing to commit; and the line that was merged is still Git's.
      let (code, said) = run(
        ann,
        "git status --porcelain && git log --format=%s -4 && $NV reconcile . && git log --all --format=%s | grep -c 'on side' && git for-each-ref refs/nv/merged",
      );
      assert_eq!(code, 0, "{said}");
      assert!(
        said.starts_with("on top\nMerge side\non main\nown\n") && said.contains("in step") && said.contains("refs/nv/merged/"),
        "{said}"
      );
    }

    // Whoever takes the ref has the files of both lines.
    let (code, said) = run(
      bob,
      &format!(
        "$NV clone {url} {name} . >/dev/null 2>&1 || {{ $NV git clone -q ../repo . && $NV remote . {url} {name} && $NV sync . >/dev/null; }}; cat side.txt main.txt top.txt"
      ),
    );
    assert_eq!(code, 0, "{said}");
    assert!(said.ends_with("s\nm\nt\n"), "{said}");
  }
}

/// A checkpoint commit's message says what passed on its files; put on top of others' work by a
/// sync, it is other files, and `nv pending` says the two apart rather than "unit passed
/// (conditions not run on it)" (the twelfth round).
#[test]
fn a_checkpoint_put_on_top_by_a_sync_does_not_say_it_passed_and_was_not_run() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("checkpoint-moved");
  let (code, said) = run(
    "w1",
    "printf '[checks.unit]\\nrun = \"true\"\\n\\n[commit]\\neach = true\\n' > nv.toml && $NV commit . 'Conditions' >/dev/null && $NV push .",
  );
  assert_eq!(code, 0, "{said}");
  // The conditions w1 pushed run in w2 once w2 has read them and said so.
  assert_eq!(run("w2", "$NV sync . && $NV trust .").0, 0);
  let (code, said) = run("w1", "echo c > c.txt && $NV checkpoint . >/dev/null && $NV pending .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("checkpoint: unit passed  (passed unit)"), "{said}");
  let (code, said) = run("w2", "echo d > d.txt && $NV commit . 'Add d' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w1", "$NV sync . && $NV pending .");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("unit passed  (conditions not run on it)"), "{said}");
  assert!(
    said.contains("checkpoint: unit passed  (not run on it as it is now: what its message says passed on it before a sync or a rebuild put it on top of other commits)"),
    "{said}"
  );
  // Run on it again, it says so as any commit does.
  let (code, said) = run("w1", "$NV checkpoint . >/dev/null; $NV pending .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("checkpoint: unit passed  (passed unit)"), "{said}");
}

/// `git pull --rebase` over changes not committed is refused as Git refuses it, whatever they
/// would clash with, and nothing moves: a pull that went ahead and clashed only with an edit
/// not committed spoke nv's verbs, and `git rebase --continue` there was not spoken (the
/// thirteenth round's second pass). What is not tracked does not stop it, as in Git.
#[test]
fn git_pull_rebase_over_changes_not_committed_is_refused_as_git_refuses_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("pull-rebase-dirty");
  let (code, said) = run("w1", "perl -pi -e 's/^6$/6 by w1/' a.txt && $NV git commit -qam w1 && $NV git push -q");
  assert_eq!(code, 0, "{said}");
  let head = run("w2", "$NV git rev-parse HEAD").1;
  let unstaged = "error: cannot pull with rebase: You have unstaged changes.\nerror: Please commit or stash them.\n";
  let staged = "error: cannot pull with rebase: Your index contains uncommitted changes.\nerror: Please commit or stash them.\n";
  let both = "error: cannot pull with rebase: You have unstaged changes.\nerror: additionally, your index contains uncommitted changes.\nerror: Please commit or stash them.\n";
  // An edit that clashes with nothing, and one that clashes.
  for edit in ["echo y > b.txt", "perl -pi -e 's/^6$/6 by w2/' a.txt"] {
    let (code, said) = run("w2", &format!("{edit} && $NV git pull --rebase"));
    assert_eq!((code, said.as_str()), (128, unstaged), "{edit}");
    let (code, said) = run("w2", "$NV git add -A && $NV git pull --rebase");
    assert_eq!((code, said.as_str()), (128, staged), "{edit}");
    let (code, said) = run("w2", "echo more >> b.txt && $NV git pull --rebase");
    assert_eq!((code, said.as_str()), (128, both), "{edit}");
    assert_eq!(run("w2", "$NV git rev-parse HEAD").1, head, "nothing moved");
    assert_eq!(run("w2", "$NV git reset -q --hard && $NV git status --porcelain").1, "");
  }
  // Untracked files do not stop it.
  let (code, said) = run("w2", "echo n > new.txt && $NV git pull --rebase -q && cat a.txt new.txt");
  assert_eq!((code, said.as_str()), (0, "1\n2\n3\n4\n5\n6 by w1\nn\n"));
}

/// The data loss the eleventh round saw once and nobody made again, found by reading the walk
/// `restore` makes for `formal/loss`: a workspace that made the ref's first commit itself, and so
/// had logged every commit below an old state (its own, and the tips it synced to), was let go
/// back to that state after catching up, and its files undid what another writer had pushed.
#[test]
fn the_writer_of_the_first_commit_does_not_go_back_past_a_sync_either() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-first-writer");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/first-writer-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "w@example.com"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  std::fs::create_dir_all(root.join("ann")).unwrap();
  let made = "$NV git init -q . && echo s > shared.txt && echo a > a.txt && $NV commit . first >/dev/null \
              && $NV remote . $URL main >/dev/null && $NV push . >/dev/null";
  assert_eq!(run("ann", made), (0, String::new()));
  assert_eq!(run(".", "$NV clone $URL main bob >/dev/null").0, 0);
  let (code, state) = run("ann", "echo draft > a.txt && $NV snapshot . | cut -d' ' -f1 && echo a > a.txt");
  assert_eq!(code, 0, "{state}");
  assert_eq!(run("bob", "echo bob > shared.txt && $NV commit . bob >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("ann", "$NV sync . >/dev/null && cat shared.txt"), (0, "bob\n".to_string()));
  let (code, said) = run("ann", &format!("$NV restore . {}", state.trim()));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("before-sync"), "{said}");
  assert_eq!(run("ann", "cat shared.txt a.txt"), (0, "bob\na\n".to_string()));
}

/// Found by `formal/loss`: `restore pushed` killed once the files were the ref's and before the
/// workspace stood on the ref's commit left it on its own commits with the ref's files, neither
/// what was nor what was meant: the next commit undid the commits set aside, and a push published
/// them and their undoing.
#[test]
fn a_setting_aside_killed_half_way_leaves_what_was_or_what_was_meant() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("aside-killed");
  assert_eq!(run("w1", "perl -pi -e 's/^1$/mine/' a.txt && $NV commit . mine >/dev/null").0, 0);
  assert_eq!(
    run("w1", "NV_DIE_AT=set-aside-restored $NV restore . pushed >/dev/null 2>&1; echo $?").1,
    "137\n",
    "the setting aside was killed"
  );
  assert_eq!(run("w1", "head -1 a.txt").1, "1\n");
  let (code, said) = run("w1", "$NV pending .");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("mine"), "the commit set aside is not still to be pushed: {said}");
  assert_eq!(run("w1", "echo n > n.txt && $NV commit . n >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && $NV git log --format=%s").1, "n\ninit\n");
  // Killed while it writes the files: nothing is recorded until `restore pushed` finishes it.
  assert_eq!(run("w1", "perl -pi -e 's/^2$/again/' a.txt && $NV commit . again >/dev/null && echo u > u.txt").0, 0);
  assert_eq!(
    run("w1", "NV_DIE_AT=restore-written $NV restore . pushed >/dev/null 2>&1; echo $?").1,
    "137\n",
    "the setting aside was killed"
  );
  let (code, said) = run("w1", "$NV commit . more");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("cut short") && said.contains("nv restore <dir> pushed"), "{said}");
  // An edit made after the kill is recorded when the setting aside is finished, and what is named
  // as set aside is what has it (a review of mizchi/newvcs#44: the state from before the kill
  // was named).
  assert_eq!(run("w1", "echo after-the-kill > a.txt").0, 0);
  let (code, said) = run("w1", "$NV restore . pushed");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("set aside as"), "what was set aside is named: {said}");
  let kept = said.split("set aside as ").nth(1).unwrap().split(':').next().unwrap().to_string();
  let store = said.split("`nv checkout ").nth(1).unwrap().split(' ').next().unwrap().to_string();
  let (code, out) = run("w1", &format!("rm -rf ../kept && $NV checkout {store} {kept} ../kept >/dev/null && cat ../kept/a.txt"));
  assert_eq!((code, out.as_str()), (0, "after-the-kill\n"), "what is named as set aside has the edit made after the kill");
  assert_eq!(
    run("w1", "sed -n 2p a.txt; ls u.txt 2>&1 >/dev/null | wc -l; $NV pending .").1,
    "2\n1\nnothing committed here that is not pushed\n"
  );
}

/// Found by `formal/loss`: a restore killed after it wrote the files and before it said where the
/// workspace was left it saying it was at the state it went from. The next sync recorded the files
/// written as a change of that state's, and once that state was the ref's commit (gone to after a
/// sync was undone), the change was the undoing of another writer's push, and a restore of it a
/// way to publish that. A restore cut short is now finished before anything is recorded.
#[test]
fn a_restore_killed_half_way_is_finished_before_anything_is_recorded() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("restore-killed");
  assert_eq!(run("w2", "echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, tip) = run("w1", "$NV sync . >/dev/null && sed -n 's/^base //p' .nv/workspace");
  assert_eq!(code, 0, "{tip}");
  let tip = tip.trim();
  // Gone to after the sync was undone, the ref's commit is refused since the thirtieth round: its
  // files on the commit from before would be the other writer's push made again as this one's.
  let (code, said) = run("w1", &format!("$NV restore . before-sync >/dev/null && $NV restore . {tip}"));
  assert_ne!(code, 0, "{said}");
  // A change of the workspace's own on that commit, then, for the restore to write over.
  assert_eq!(run("w1", "echo mine > b.txt && $NV snapshot . >/dev/null && cat b.txt").1, "mine\n");
  run("w1", "NV_DIE_AT=restore-written $NV restore . base >/dev/null 2>&1; true");
  let (code, said) = run("w1", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("cut short") && said.contains("nv restore"), "{said}");
  let (code, said) = run("w1", "$NV restore . base && cat b.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("x\n"), "{said}");
  assert_eq!(run("w1", "$NV sync . >/dev/null && cat b.txt"), (0, "theirs\n".to_string()));
  let (_, log) = run("w1", "$NV log .");
  for state in log.lines().filter_map(|l| l.split_whitespace().nth(2)) {
    let (code, said) = run("w1", &format!("$NV restore . {state} >/dev/null 2>&1; echo $?; cat b.txt"));
    assert_eq!(code, 0);
    if said.starts_with("0\n") {
      assert!(said.ends_with("theirs\n"), "a restore of {state} undid the other writer's push: {said}");
    }
  }
}

/// Round 15 (the reviewer of the server): a file renamed only in case in one commit was refused
/// as two paths a case-folding file system takes for one, though no tree ever held both, and the
/// workspace had no way on. What a commit removes is not a name it holds.
#[test]
fn a_rename_only_in_case_in_one_commit_is_pushed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("case-rename");
  let (code, said) = run("w1", "mv b.txt B.txt && $NV commit . rename >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV sync . >/dev/null && ls"), (0, "B.txt\na.txt\n".to_string()));
  // Two names that are one to such a file system, both set, are still refused.
  let (code, said) = run("w1", "echo y > b.txt && $NV commit . both >/dev/null && $NV push .");
  assert_ne!(code, 0, "{said}");
}

/// Fifteenth round: a push killed before it was sent, another writer's push to the same line, and
/// a sync that stopped there. The settling was not taken for the completion of the commit the
/// sync stopped at, as a push not heard back from might have carried it, though the sync had made
/// it again on top of the ref: `git commit -m` made a commit of its own, and the notes of the stop
/// outlived it, into a later settling's trailer.
#[test]
fn a_stop_after_a_push_not_sent_is_settled_like_any() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("stop-after-unsent");
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  run("w1", "echo g > g.txt && $NV git add g.txt && $NV git commit -qm w1g && NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true");
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it sent");
  assert_eq!(run("w2", "$NV git pull --rebase -q && perl -pi -e 's/^1$/W2/' a.txt && $NV git commit -qam w2 && $NV git push -q").0, 0);
  run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1");
  assert_eq!(run("w1", "$NV sync . >/dev/null 2>&1").0, 1, "the same line on both sides");
  let (code, said) = run(
    "w1",
    "perl -ni -e 'next if /^[<=>|]/; s/^W[12]$/BOTH/; print' a.txt && sort -u a.txt -o a.txt && $NV git add a.txt && $NV git commit -qm settled 2>&1",
  );
  assert_eq!(code, 0, "{said}");
  for note in ["settling", "conflicts", "incomplete"] {
    assert!(!root.join("w1/.nv").join(note).exists(), "{note} outlived the settling");
  }
  let (code, said) = run("w1", "$NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  let top = run("w1", "$NV git log -n1 --format='%s%n%b' && $NV git show --stat --format= HEAD").1;
  assert!(top.starts_with("settled\n") && top.contains("Settled: a.txt") && top.contains(" a.txt "), "{top}");
  assert!(!run("w1", "$NV git log --format=%s").1.lines().any(|s| s == "w1"), "the commit stopped at is the settled one");
}

/// Seventy-fourth round: a sync refused over a path both changed said to make those paths what
/// the ref has, and left `origin/<ref>` where it was: `nv git show origin/main:<path>` gave the
/// version before the ref's. It says how to see what the ref has: `nv fetch` first.
#[test]
fn a_sync_refused_over_a_path_says_how_to_see_what_the_ref_has() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("refused-says-fetch");
  assert_eq!(run("w1", "rm b.txt && ln -s a.txt b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w2", "rm b.txt && ln -s nowhere b.txt && $NV sync . 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("`nv fetch <dir>`") && said.contains("origin/main:<path>"), "{said}");
  let (code, said) = run("w2", "$NV fetch . >/dev/null 2>&1 && $NV git ls-tree origin/main b.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.starts_with("120000"), "{said}");
}

/// Seventy-fourth round: the ref makes a directory a file (or a link), and a file in that
/// directory is made a link while a sync is cut short. The sync that finished it said the link
/// stood, and wrote the ref's file over its directory all the same: "Is a directory", every sync
/// after it the same, with the link never named. An edit of the same file is the writer's change,
/// on top of what arrives, and named; so is the link.
#[test]
fn a_link_made_where_the_ref_removes_a_file_while_a_sync_was_cut_short_is_named_and_stands() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (theirs, mine, at) in [
    ("rm -r d/p && echo file > d/p", "rm d/p/c2 && ln -s c1 d/p/c2", "d/p/c2"),
    ("rm -r d && ln -s e d", "rm d/p/c2 && ln -s c1 d/p/c2", "d/p/c2"),
  ] {
    let (_root, run) = two_writers(&format!("link-where-ref-removes-{}", theirs.len()));
    assert_eq!(
      run(
        "w1",
        "mkdir -p d/p e && echo c1 > d/p/c1 && echo c2 > d/p/c2 && echo q > e/q && $NV commit . dirs >/dev/null && $NV push . >/dev/null"
      )
      .0,
      0
    );
    assert_eq!(run("w2", "$NV sync . >/dev/null && echo mine > c.txt && $NV commit . mine >/dev/null").0, 0);
    assert_eq!(run("w1", &format!("{theirs} && echo A2 > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null")).0, 0);
    run("w2", "NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; true");
    assert_eq!(run("w2", mine).0, 0);
    let (code, said) = run("w2", "$NV sync . 2>&1");
    assert_eq!(code, 0, "{theirs}: {said}");
    assert!(said.contains(at), "{theirs}: the link is named: {said}");
    assert_eq!(run("w2", "readlink d/p/c2 && cat a.txt").1, "c1\nA2\n", "{theirs}: {said}");
    let (code, again) = run("w2", "$NV sync . 2>&1");
    assert_eq!(code, 0, "{theirs}: {again}");
  }
}

/// Seventy-fourth round: what a sync cut short finds changed here since, and names (a file the
/// ref removed and the writer edited, left as the writer's; one the writer removed and the ref
/// changed, put back as the ref has it), was named only by a finishing sync that was not itself
/// killed. Killed again once it had moved the workspace, the next said it "had brought
/// everything", and the next commit and push took the other writer's change off the ref unsaid.
#[test]
fn what_a_finishing_sync_names_is_named_after_it_is_killed_again() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (theirs, after) in [("rm b.txt", "echo MINE >> b.txt"), ("echo THEIRS > b.txt", "rm b.txt")] {
    for second in ["arrive-written", "arrive-standing", "arrive-head"] {
      let (_root, run) = two_writers(&format!("named-after-second-kill-{}-{second}", theirs.len()));
      assert_eq!(run("w1", &format!("{theirs} && $NV commit . theirs >/dev/null && $NV push . >/dev/null")).0, 0);
      assert_eq!(run("w2", "echo mine > c.txt && $NV commit . mine >/dev/null").0, 0);
      run("w2", "NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; true");
      assert_eq!(run("w2", after).0, 0);
      run("w2", &format!("NV_DIE_AT={second} $NV sync . >/dev/null 2>&1; true"));
      let (code, said) = run("w2", "$NV sync . 2>&1");
      assert_eq!(code, 0, "{theirs}, {second}: {said}");
      assert!(said.contains("b.txt"), "{theirs}, {second}: what the finishing sync found is named: {said}");
      // And said once: the sync after it has nothing more to say of it.
      let (code, said) = run("w2", "$NV sync . 2>&1");
      assert_eq!(code, 0, "{theirs}, {second}: {said}");
      assert!(!said.contains("b.txt"), "{theirs}, {second}: {said}");
    }
  }
}

/// Seventy-fourth round: a file made, and one edited, while a sync was cut short; the sync
/// finished; then both taken back. The finishing sync recorded them in the head and not in the
/// index, so no look saw them taken back: `nv status` went on listing them, and the next commit
/// published what the disk no longer had.
#[test]
fn what_was_written_while_a_sync_was_cut_short_and_taken_back_after_is_not_published() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for die in ["arrive-noted", "arrive-written"] {
    let (_root, run) = two_writers(&format!("taken-back-after-finish-{die}"));
    assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
    assert_eq!(
      run("w2", "$NV sync . >/dev/null && echo theirs > theirs.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0,
      0
    );
    run("w1", &format!("cp b.txt ../b.keep && NV_DIE_AT={die} $NV sync . >/dev/null 2>&1; echo added > added.txt && echo cut >> b.txt"));
    let (code, said) = run("w1", "$NV sync . 2>&1");
    assert_eq!(code, 0, "{die}: {said}");
    let (code, said) = run("w1", "rm added.txt && cp ../b.keep b.txt && $NV status . 2>/dev/null");
    assert_eq!(code, 0, "{die}: {said}");
    assert!(said.trim().is_empty(), "{die}: the files taken back are still listed: {said}");
    run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
    let (_, ref_has) = run("w2", "$NV sync . >/dev/null 2>&1; ls; grep -c '^cut$' b.txt");
    assert!(!ref_has.contains("added.txt"), "{die}: a file taken back was published: {ref_has}");
    assert!(ref_has.ends_with("0\n"), "{die}: an edit taken back was published: {ref_has}");
  }
}

/// Seventy-fifth round: a file made while a sync was cut short, the sync that finishes it killed
/// again, the file then removed and the sync finished: the index still had the file, though no
/// state did. Made again with the same bytes, it was unseen by every look, "nothing to commit",
/// and the push went without it.
#[test]
fn a_file_made_again_after_a_sync_was_cut_short_twice_is_committed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (first, second) in [("arrive-written", "arrive-written"), ("arrive-removed", "arrive-standing")] {
    let (_root, run) = two_writers(&format!("made-again-cut-twice-{first}-{second}"));
    assert_eq!(run("w2", "echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
    run(
      "w1",
      &format!(
        "echo mine > c.txt && $NV commit . mine >/dev/null && NV_DIE_AT={first} $NV sync . >/dev/null 2>&1; echo new > n.txt && NV_DIE_AT={second} $NV sync . >/dev/null 2>&1; rm n.txt && $NV sync . >/dev/null 2>&1"
      ),
    );
    let (code, said) = run("w1", "echo new > n.txt && $NV status . 2>/dev/null && $NV commit . 'adds n' 2>&1 && $NV push . 2>&1");
    assert_eq!(code, 0, "{first}/{second}: {said}");
    let (_, ref_has) = run("w2", "$NV sync . >/dev/null 2>&1; cat n.txt");
    assert_eq!(ref_has, "new\n", "{first}/{second}: the file made again was not published: {said}");
  }
}

/// Seventy-fifth round: a sync cut short once it had written the ref's version of a file, the
/// writer's edit of it made, the sync finished, and the edit taken back, the file put back byte
/// for byte as the ref has it: the index had the ref's version and the workspace the edit, so the
/// file was still listed as changed, and the next commit published the edit the disk no longer had.
#[test]
fn an_edit_undone_after_a_cut_short_sync_was_finished_is_not_published() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for die in ["arrive-written", "arrive-standing"] {
    let (_root, run) = two_writers(&format!("undone-after-finish-{die}"));
    assert_eq!(run("w2", "echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
    run(
      "w1",
      &format!(
        "echo mine > c.txt && $NV commit . mine >/dev/null && NV_DIE_AT={die} $NV sync . >/dev/null 2>&1; cp b.txt ../b.keep && echo MINE >> b.txt && $NV sync . >/dev/null 2>&1; cp ../b.keep b.txt"
      ),
    );
    let (code, said) = run("w1", "$NV status . 2>/dev/null");
    assert_eq!(code, 0, "{die}: {said}");
    assert!(!said.contains("b.txt"), "{die}: the file put back as the ref has it is listed: {said}");
    run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
    let (_, ref_has) = run("w2", "$NV sync . >/dev/null 2>&1; cat b.txt");
    assert_eq!(ref_has, "theirs\n", "{die}: an edit taken back was published");
  }
}

/// Seventy-sixth round: a sync cut short once it had written the ref's new file, the writer's
/// removal (or edit) of it, the sync that finishes cut short again once it had saved where the
/// workspace stands, and the file put back as the ref has it. The third sync put in the index what
/// the arrival had written, where the workspace had the writer's removal: the file was "D" though
/// the disk had it, and the next commit and push took the other writer's file off the ref.
#[test]
fn a_change_undone_between_two_cut_syncs_is_not_published() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for first in ["arrive-written", "arrive-standing"] {
    for change in ["rm n.txt", "echo MINE >> n.txt"] {
      let (_root, run) = two_writers(&format!("undone-between-cuts-{first}-{}", change.len()));
      assert_eq!(run("w2", "echo theirs > n.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
      run(
        "w1",
        &format!(
          "echo mine > c.txt && $NV commit . mine >/dev/null && NV_DIE_AT={first} $NV sync . >/dev/null 2>&1; cp -p n.txt ../n.keep && {change} && NV_DIE_AT=arrive-head $NV sync . >/dev/null 2>&1; rm -f n.txt && cp -p ../n.keep n.txt"
        ),
      );
      let (code, said) = run("w1", "$NV sync . 2>&1 && $NV status .");
      assert_eq!(code, 0, "{first}/{change}: {said}");
      assert!(!said.contains("n.txt"), "{first}/{change}: the file put back as the ref has it is listed: {said}");
      run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
      let (_, ref_has) = run("w2", "$NV sync . >/dev/null 2>&1; cat n.txt");
      assert_eq!(ref_has, "theirs\n", "{first}/{change}: a change taken back was published");
    }
  }
}

/// Seventy-sixth round: a sync cut short twice, the writer's edit made between the two cuts and
/// taken back after the second, the sync that finishes killed once it had saved where the
/// workspace stands (the edit taken back) and before its index (which still had the edit), and
/// the edit made again: it had the index's bytes, was unseen by every look, and never published.
#[test]
fn an_edit_made_again_after_a_kill_between_the_head_and_the_index_is_published() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("made-again-head-index");
  assert_eq!(run("w2", "echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  run(
    "w1",
    "echo mine > c.txt && $NV commit . mine >/dev/null && NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; cp -p a.txt ../a.keep && echo MINE >> a.txt && NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; cp -p ../a.keep a.txt && NV_DIE_AT=carried-head $NV sync . >/dev/null 2>&1; echo MINE >> a.txt",
  );
  let (code, said) = run("w1", "$NV sync . 2>&1 && $NV status .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("a.txt"), "the edit made again is not seen: {said}");
  let (code, said) = run("w1", "$NV commit . again 2>&1 && $NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  let (_, ref_has) = run("w2", "$NV sync . >/dev/null 2>&1; tail -1 a.txt");
  assert_eq!(ref_has, "MINE\n", "the edit made again was not published");
}

/// Seventy-fourth round: a push killed before it was sent, and its commit then taken back
/// (`git reset --hard HEAD~1`, or `--soft` and a commit made again). The next push sent the
/// unheard push again as it was noted, whatever the writer had done since: the commit taken back
/// landed on the ref, and the push said it was refused with nothing sent. Taken back, it is not
/// sent again.
#[test]
fn a_push_not_sent_whose_commit_was_taken_back_does_not_publish_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, back) in
    ["$NV git reset -q --hard HEAD~1", "$NV git reset -q --soft HEAD~1 && perl -pi -e 's/^AA$/AB/' a.txt && $NV git commit -qam remade"]
      .iter()
      .enumerate()
  {
    let (_root, run) = two_writers(&format!("unsent-taken-back-{n}"));
    assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
    run("w1", "echo AA >> a.txt && $NV git commit -qam aa && NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true");
    assert_eq!(run("w1", back).0, 0, "{back}");
    let (code, said) = run("w1", "$NV push . 2>&1");
    assert_eq!(code, 0, "{back}: {said}");
    assert!(!said.contains("refused"), "{back}: {said}");
    let (code, ref_has) = run("w2", "$NV sync . >/dev/null 2>&1; cat a.txt; $NV git log --format=%s");
    assert_eq!(code, 0, "{back}: {ref_has}");
    assert!(!ref_has.lines().any(|l| l == "AA" || l == "aa"), "{back}: the commit taken back reached the ref: {ref_has}");
    if n == 1 {
      assert!(ref_has.lines().any(|l| l == "AB"), "{back}: the commit made again did not land: {ref_has}");
    }
    let (_, disk) = run("w1", "$NV sync . >/dev/null 2>&1; cat a.txt");
    assert!(!disk.lines().any(|l| l == "AA"), "{back}: the commit taken back came back to the writer's disk: {disk}");
  }
}

/// Seventy-fourth round: a push put on a newer tip named every commit it landed after "yours",
/// history sent ahead of them included (4,096 ids on one line, for one commit pushed). It names
/// the writer's own, the newest few, and how many more.
#[test]
fn a_push_put_on_a_newer_tip_names_a_few_of_its_own_commits() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("yours-few");
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  assert_eq!(run("w2", "echo other > other.txt && $NV commit . other >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  run("w1", "for i in $(seq 1 12); do echo $i > n$i.txt && $NV commit . c$i >/dev/null; done");
  let (code, said) = run("w1", "$NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("12 put on a newer tip (yours: 4 more before, "), "{said}");
  let listed = said.split("(yours: ").nth(1).and_then(|rest| rest.split(')').next()).unwrap_or_default();
  assert_eq!(listed.split(", ").count(), 9, "{said}");
  let (_, newest) = run("w1", "$NV git log -1 --format=%h");
  assert!(listed.ends_with(newest.trim()), "the newest last: {said}");
}

/// Seventy-fourth round: after a push that was not heard back from, `pending` listed the commits
/// it sent as any not pushed, though they were on the ref. It says which were sent, and that they
/// may be there.
#[test]
fn pending_says_which_commits_a_push_not_heard_back_from_sent() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("pending-unheard");
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  run("w1", "echo s > sent.txt && $NV commit . sent >/dev/null && NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; true");
  run("w1", "echo l > later.txt && $NV commit . later >/dev/null");
  let (code, listed) = run("w1", "$NV pending .");
  assert_eq!(code, 0, "{listed}");
  let line = |subject: &str| listed.lines().find(|l| l.contains(&format!("  {subject}  "))).unwrap_or_default().to_string();
  assert!(line("sent").contains("sent by a push not heard back from"), "{listed}");
  assert!(!line("later").contains("sent by a push"), "{listed}");
  // Gone back below the last commit it sent, the commits under it were sent all the same
  // (seventy-fifth round: none of them was said to be).
  run(
    "w1",
    "echo t > top.txt && $NV commit . top >/dev/null && NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; $NV git reset -q --hard HEAD~1",
  );
  let (code, listed) = run("w1", "$NV pending .");
  assert_eq!(code, 0, "{listed}");
  let line = |subject: &str| listed.lines().find(|l| l.contains(&format!("  {subject}  "))).unwrap_or_default().to_string();
  assert!(line("later").contains("sent by a push not heard back from"), "{listed}");
  assert!(!line("top").contains("  top  "), "{listed}");
}

/// Fifteenth round: a push killed before it was sent, and the ref removing the file the push
/// changed. Push and sync advised setting the work aside, which was refused while the push was
/// not heard back from, and that was refused for ever after. A push sends it again and hears.
#[test]
fn a_push_not_heard_back_from_is_heard_by_sending_it_again() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("unsent-then-removed");
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true");
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it sent");
  assert_eq!(run("w2", "$NV git pull --rebase -q && $NV git rm -q a.txt && $NV git commit -qm gone && $NV git push -q").0, 0);
  let (code, said) = run("w1", "$NV push . 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(!root.join("w1/.nv/pushing").exists(), "refused when sent again, it never lands: {said}");
  assert_ne!(run("w1", "$NV sync . 2>&1").0, 0);
  let (code, said) = run("w1", "$NV restore . pushed 2>&1");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w1", "$NV sync . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!root.join("w1/a.txt").exists());
}

/// Nineteenth round: a push lost before the server saw it, a commit that undid it, and a sync that
/// found the two undid each other and dropped them. The workspace then stood on the ref's tip,
/// which the sync had brought, and every push after was refused: the tip was taken for a commit
/// of the workspace's own that the push not heard back from did not carry. It is somebody
/// else's, and the push goes ahead.
#[test]
fn a_push_lost_and_undone_does_not_stop_every_push_after() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("lost-then-undone");
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  run("w1", "echo extra >> a.txt && $NV git commit -qam add && NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true");
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it sent");
  run("w1", "perl -ni -e 'print unless /^extra$/' a.txt && $NV git commit -qam undo");
  assert_eq!(
    run("w2", "$NV git pull --rebase -q && echo w2 > w2.txt && $NV git add w2.txt && $NV git commit -qm w2 && $NV git push -q").0,
    0
  );
  let (code, said) = run("w1", "$NV sync . 2>&1");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w1", "echo w1 > w1.txt && $NV git add w1.txt && $NV git commit -qm w1 && $NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!root.join("w1/.nv/pushing").exists(), "{said}");
  assert_eq!(run("w2", "$NV git pull --rebase -q && cat w1.txt").1.trim(), "w1");
}

/// Found by `tools/crash-states.py` (sync on ext4): the machine went down while a sync was
/// writing files, and a file it had made new kept its name and not its bytes (ext4 writes a new
/// file's bytes later than its name). The sync finished after the restart took the empty file
/// for the writer's edit, and the workspace stood on the ref's commit with the file emptied as a
/// change of its own. Finished after the machine went down, the arrival records what is on disk
/// and writes its files again.
#[test]
fn an_arrival_finished_after_the_machine_went_down_writes_its_files_again() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  // Before the workspace stands where the arrival went, and after.
  for point in ["arrive-written", "head-saved"] {
    let (_root, run) = two_writers(&format!("finished-after-a-crash-{point}"));
    assert_eq!(run("w1", "echo theirs > other.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
    run("w2", &format!("NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; true"));
    // What the machine kept: the new file's name without its bytes, and the note from another boot.
    let (code, said) = run("w2", ": > other.txt && read tip seq rest < .nv/arriving && echo \"$tip $seq another-boot\" > .nv/arriving");
    assert_eq!(code, 0, "{point}: {said}");
    let (code, said) = run("w2", "$NV sync .");
    assert_eq!(code, 0, "{point}: {said}");
    assert!(said.contains("went down"), "{point}: the restart is said: {said}");
    assert_eq!(run("w2", "cat other.txt").1, "theirs\n", "{point}");
    let status = run("w2", "$NV status .").1;
    assert!(!status.contains("other.txt"), "{point}: {status}");
  }
}

/// A file system that keeps renames in no order may keep the removal of the note of an arrival
/// and leave the workspace's file empty. The copy kept of it says where the sync went, not where
/// the workspace stood before it: else the arrival's files are a change of its own, and its next
/// commit undoes the others' work (`formal/crash`, the weak file system).
#[test]
fn a_workspace_file_a_crash_emptied_after_a_sync_stands_where_the_sync_went() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("emptied-after-a-sync");
  assert_eq!(run("w1", "echo theirs > other.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null 2>&1").0, 0);
  assert_eq!(run("w2", "test ! -e .nv/arriving && : > .nv/workspace").0, 0);
  let (code, said) = run("w2", "$NV git status --short");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("other.txt"), "the arrival is not a change of this workspace's: {said}");
  let (code, said) = run("w2", "$NV git log --format=%s -1");
  assert_eq!((code, said.lines().last().unwrap_or_default()), (0, "w1"), "{said}");
}

/// Found by the sixteenth round's random tester of many writers: a push that landed unheard and
/// was then found on the ref by a sync. The sync knew the push had landed, and still left
/// `before-sync` to go back to: back past the workspace's own push, after which its next push was
/// refused over its own commit and an amend made that commit again. Undoing such a sync goes back
/// to a workspace whose push is still to be heard of, never to one that forgot it pushed: the
/// push stays, and an amend of the pushed commit is refused (PR 46's review).
#[test]
fn a_push_found_landed_by_a_sync_leaves_no_sync_to_undo() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for others in [false, true] {
    let (root, run) = two_writers(&format!("found-landed-{others}"));
    // A sync that brought something, which `before-sync` could undo until the workspace pushed.
    assert_eq!(run("w2", "echo first > w2-first.txt && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
    run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && NV_DIE_AT=push-unheard $NV git push -q >/dev/null 2>&1; true");
    assert!(root.join("w1/.nv/pushing").exists(), "killed before it heard");
    if others {
      assert_eq!(run("w2", "$NV git pull --rebase -q && echo w2 > w2.txt && $NV commit . w2 >/dev/null && $NV push . >/dev/null").0, 0);
    }
    let (code, said) = run("w1", "$NV sync .");
    assert_eq!(code, 0, "{said}");
    assert!(!root.join("w1/.nv/pushing").exists(), "the sync found the push: {said}");
    // Undoing the sync goes back to the push, still to be heard of, and never past it.
    let (code, said) = run("w1", "$NV restore . before-sync");
    if code == 0 {
      assert_eq!(run("w1", "head -1 a.txt").1, "W1\n", "the push is kept: {said}");
      let (code, said) = run("w1", "$NV push .");
      assert!(code == 0 || said.contains("w2.txt") || said.contains("sync"), "not refused over its own commit: {said}");
    }
    let (code, said) = run("w1", "$NV git commit -q --amend -m again");
    assert_ne!(code, 0, "others: {others}: amending a commit the ref has: {said}");
    let (code, said) = run(
      "w1",
      "perl -pi -e 's/^2$/W1b/' a.txt && $NV git commit -qam w1b && { $NV push . >/dev/null 2>&1 || { $NV sync . && $NV push .; }; }",
    );
    assert_eq!(code, 0, "others: {others}: {said}");
    assert!(!run("w1", "$NV git log --format=%s").1.contains("again"), "others: {others}");
  }
}

/// A clone has the contents of the tip and not of the commits before it, and Git's id of a commit
/// is over all of its files: `nv git log` fetches the older ones. Without a key for the server it
/// said only "blob … is not in the store" (sixteenth round), as if the store had lost something.
#[test]
fn a_clone_that_cannot_fetch_old_contents_says_why() {
  let Some((root, url)) = shared_file("clone-log") else { return };
  let (code, said) = script(
    &root,
    &format!(
      // The first version is large: it does not come with the commits, as small ones do.
      "set -e; mkdir w && cd w && $NV git init -q && head -c 1100000 /dev/urandom > a.txt && $NV snapshot . && $NV commit . first \
       && $NV remote . {url} main && $NV push . && echo two >> a.txt && $NV snapshot . && $NV commit . second && $NV push . \
       && cd .. && $NV clone {url} main c 2>&1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root.join("c"), "export NV_KEYS=\"$PWD/../no-keys\"; unset NV_TOKEN; $NV git log --oneline 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(!said.contains("is not in the store"), "{said}");
  assert!(said.contains("nv key ") && said.contains(&url), "{said}");
  // With the key, the same command works.
  let (code, said) = script(&root.join("c"), "$NV git log --oneline 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("second") && said.contains("first"), "{said}");
}

/// A sync stopped on a file of this workspace's commit while another file had an edit nobody had
/// committed. Settled, `nv commit` with no message refused because that other file had changed
/// too, and with a message refused because the commit would stay empty: nothing in nv's own verbs
/// went on from there (sixteenth round). With no message, the settled files complete the commit
/// and the other edit stays as it was, uncommitted.
#[test]
fn a_settled_stop_completes_beside_an_edit_not_committed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("settle-beside-edit");
  let ok = |dir: &str, script: &str| {
    let (code, said) = run(dir, script);
    assert_eq!(code, 0, "{script}: {said}");
    said
  };
  ok("w1", "printf '1\\n2 by w1\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . 'w1 edits a' && $NV push .");
  ok("w2", "printf '1\\n2 by w2\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . 'w2 edits a' && echo 'being worked on' > b.txt");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "the sync stops on a.txt: {said}");
  std::fs::write(root.join("w2/a.txt"), "1\n2 by both\n3\n4\n5\n6\n").unwrap();
  let said = ok("w2", "$NV commit .");
  assert!(said.contains("b.txt"), "says what stays uncommitted: {said}");
  ok("w2", "$NV push .");
  assert_eq!(std::fs::read_to_string(root.join("w2/b.txt")).unwrap(), "being worked on\n");
  let log = ok("w2", "$NV git log --format=%s -3");
  assert_eq!(log.lines().next(), Some("w2 edits a"), "{log}");
  let shown = ok("w2", "$NV git show --stat --format= HEAD");
  assert!(shown.contains("a.txt") && !shown.contains("b.txt"), "{shown}");
  assert_eq!(ok("w2", "$NV git status --short"), " M b.txt\n");
}

/// The settling staged with `nv git add`, completed beside an edit not committed: what was staged
/// went into the commit, and stays staged no longer (PR 46's review). Only the edit beside it is
/// left, as it was, not staged.
#[test]
fn a_settling_staged_and_completed_beside_an_edit_is_staged_no_more() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("settle-staged-beside-edit");
  let ok = |dir: &str, script: &str| {
    let (code, said) = run(dir, script);
    assert_eq!(code, 0, "{script}: {said}");
    said
  };
  ok("w1", "printf '1\\n2 by w1\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . 'w1 edits a' && $NV push .");
  ok("w2", "printf '1\\n2 by w2\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . 'w2 edits a' && echo 'being worked on' > b.txt");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "the sync stops on a.txt: {said}");
  std::fs::write(root.join("w2/a.txt"), "1\n2 by both\n3\n4\n5\n6\n").unwrap();
  ok("w2", "$NV git add a.txt");
  let said = ok("w2", "$NV commit .");
  assert!(said.contains("b.txt"), "says what stays uncommitted: {said}");
  let staged = std::fs::read_to_string(root.join("w2/.nv/git-staged")).unwrap_or_default();
  assert!(staged.is_empty(), "a.txt went into the commit: {staged:?}");
  // An edit of a.txt after the commit is a change not staged, as any other.
  std::fs::write(root.join("w2/a.txt"), "1\n2 by both\n3 later\n4\n5\n6\n").unwrap();
  assert_eq!(ok("w2", "$NV git status --short"), " M a.txt\n M b.txt\n");
  assert_eq!(ok("w2", "$NV git diff --cached --name-only"), "");
}

/// Settled to what the commit below has, in a file whose rules store it with LF and write it with
/// CRLF, beside an edit not committed: the file is settled as it is when nothing else changed,
/// not refused as not added because its bytes on disk are not those stored (PR 46's review).
#[test]
fn a_crlf_file_settled_to_theirs_completes_beside_an_edit() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("settle-crlf-beside-edit");
  let ok = |dir: &str, script: &str| {
    let (code, said) = run(dir, script);
    assert_eq!(code, 0, "{script}: {said}");
    said
  };
  ok("w1", "echo 'c.txt text eol=crlf' > .gitattributes && printf '1\\r\\n2\\r\\n3\\r\\n' > c.txt && $NV commit . 'crlf' && $NV push .");
  ok("w2", "$NV sync .");
  ok("w1", "printf '1\\r\\n2 by w1\\r\\n3\\r\\n' > c.txt && $NV commit . 'w1 edits c' && $NV push .");
  ok("w2", "printf '1\\r\\n2 by w2\\r\\n3\\r\\n' > c.txt && $NV commit . 'w2 edits c' && echo 'being worked on' > b.txt");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "the sync stops on c.txt: {said}");
  std::fs::write(root.join("w2/c.txt"), "1\r\n2 by w1\r\n3\r\n").unwrap();
  let said = ok("w2", "$NV commit .");
  assert!(said.contains("b.txt"), "says what stays uncommitted: {said}");
  ok("w2", "$NV push .");
  assert_eq!(ok("w2", "$NV git status --short"), " M b.txt\n");
}

/// Where conditions are declared, a commit is of a state that passed them. Completing a stop beside
/// an edit not committed would publish the settled files without that edit, a state the
/// conditions never ran on: refused, with the way on (PR 46's review).
#[test]
fn a_stop_completed_beside_an_edit_is_not_published_unchecked() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("settle-beside-edit-checked");
  let ok = |dir: &str, script: &str| {
    let (code, said) = run(dir, script);
    assert_eq!(code, 0, "{script}: {said}");
    said
  };
  ok(
    "w1",
    "printf '[checks.pair]\\nrun = \"! grep -q both a.txt || grep -q ready b.txt\"\\n' > nv.toml && echo 'not yet' > b.txt && $NV commit . 'conditions' && $NV push .",
  );
  ok("w2", "$NV sync . && $NV trust .");
  ok("w1", "printf '1\\n2 by w1\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . 'w1 edits a' && $NV push .");
  ok("w2", "printf '1\\n2 by w2\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . 'w2 edits a'");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "the sync stops on a.txt: {said}");
  std::fs::write(root.join("w2/a.txt"), "1\n2 by both\n3\n4\n5\n6\n").unwrap();
  std::fs::write(root.join("w2/b.txt"), "ready\n").unwrap();
  let (code, said) = run("w2", "$NV commit .");
  assert_ne!(code, 0, "the commit would be without b.txt, which the conditions ran with: {said}");
  assert!(said.contains("b.txt") && said.contains("--no-checks"), "{said}");
  let log = ok("w2", "$NV git log --format=%s -1");
  assert_eq!(log, "w2 edits a\n", "nothing was made: {log}");
  // Told to, it commits as before.
  let said = ok("w2", "$NV commit . --no-checks");
  assert!(said.contains("b.txt"), "{said}");
  assert_eq!(ok("w2", "$NV git status --short"), " M b.txt\n");
}

/// A stop settled by taking the other writer's version: `nv commit <dir> <message>` said "nothing
/// to commit" and ended with 0, and the stop was still there, so the push after it was refused
/// (sixteenth round). It is refused, and says how the stop is gone on from.
#[test]
fn a_message_given_with_only_a_stop_to_complete_is_refused() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("settle-to-theirs-message");
  let ok = |dir: &str, script: &str| {
    let (code, said) = run(dir, script);
    assert_eq!(code, 0, "{script}: {said}");
    said
  };
  ok("w1", "printf '1\\n2 by w1\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . 'w1 edits a' && $NV push .");
  ok("w2", "printf '1\\n2 by w2\\n3\\n4\\n5\\n6\\n' > a.txt && echo y > b.txt && $NV commit . 'w2 edits a and b'");
  assert_eq!(run("w2", "$NV sync .").0, 1);
  std::fs::write(root.join("w2/a.txt"), "1\n2 by w1\n3\n4\n5\n6\n").unwrap();
  let (code, said) = run("w2", "$NV commit . 'take theirs'");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("`nv commit <dir>`"), "{said}");
  ok("w2", "$NV commit . && $NV push .");
  assert_eq!(ok("w2", "$NV git log --format=%s -1"), "w2 edits a and b\n");
}

/// A sync's merge stopped on a file of this workspace's commit, and the edit not committed on top
/// (the file put back as it was) took the conflicting lines with it: the file had no markers, and
/// the sync said it held both versions between them (sixteenth round). What it says is what the
/// file holds.
#[test]
fn a_stop_whose_file_has_no_markers_does_not_say_it_has() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("stop-without-markers");
  let ok = |dir: &str, script: &str| {
    let (code, said) = run(dir, script);
    assert_eq!(code, 0, "{script}: {said}");
    said
  };
  ok("w1", "printf '1\\n2 by w1\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . 'w1 edits a' && $NV push .");
  ok("w2", "printf '1\\n2 by w2\\n3\\n4\\n5\\n6\\n' > a.txt && echo y > b.txt && $NV commit . 'w2 edits a and b'");
  ok("w2", "printf '1\\n2\\n3\\n4\\n5\\n6\\n' > a.txt");
  // Not committed, the edit would go into the commit made again when the file is settled: the sync
  // is refused (thirty-eighth round), and committed, it is a commit of its own.
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("changed here and not committed") && said.contains("a.txt"), "{said}");
  assert_eq!(std::fs::read_to_string(root.join("w2/a.txt")).unwrap(), "1\n2\n3\n4\n5\n6\n");
  ok("w2", "$NV commit . 'w2 puts a back'");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  // What is on disk is the ref's line, the commit after having put back what the first changed.
  let text = std::fs::read_to_string(root.join("w2/a.txt")).unwrap();
  assert_eq!(text, "1\n2 by w1\n3\n4\n5\n6\n");
  assert_eq!(std::fs::read_to_string(root.join("w2/b.txt")).unwrap(), "y\n");
  ok("w2", "$NV push .");
  assert_eq!(ok("w1", "$NV sync . >/dev/null && cat a.txt b.txt"), "1\n2 by w1\n3\n4\n5\n6\ny\n");
}

/// A sync that found the workspace's own unheard push on the ref, and stopped on a conflict with an
/// edit not committed, offered `nv restore <dir> before-sync` and had thrown away what that goes
/// back to (a review of mizchi/newvcs#46). Going back keeps the push known as one that may have
/// landed, so that its commit is not amended or made again.
#[test]
fn a_stopped_sync_that_found_its_own_push_can_be_undone() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("found-landed-stopped");
  // The push lands on a newer tip than w1 has seen, put there by the server under another id.
  assert_eq!(run("w2", "echo w2 > b.txt && $NV commit . 'w2 b' >/dev/null && $NV push . >/dev/null").0, 0);
  run("w1", "perl -pi -e 's/^1$/W1/' a.txt && $NV git commit -qam w1 && NV_DIE_AT=push-unheard $NV git push -q >/dev/null 2>&1; true");
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it heard");
  assert_eq!(
    run("w2", "$NV git pull --rebase -q && perl -pi -e 's/^3$/by w2/' a.txt && $NV commit . w2 >/dev/null && $NV push . >/dev/null").0,
    0
  );
  run("w1", "perl -pi -e 's/^3$/by w1, not committed/' a.txt");
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 1, "the sync stops on a.txt: {said}");
  assert!(said.contains("before-sync"), "{said}");
  let (code, said) = run("w1", "$NV restore . before-sync");
  assert_eq!(code, 0, "what the sync offered: {said}");
  assert_eq!(run("w1", "sed -n 1p a.txt; sed -n 3p a.txt").1, "W1\nby w1, not committed\n");
  let (code, said) = run("w1", "$NV git commit -q --amend -m again");
  assert_ne!(code, 0, "amending a commit the ref has: {said}");
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(!run("w1", "$NV git log --format=%s").1.contains("again"));
}

/// Dogfooding: beside Git, a commit pushed and then amended with Git was refused as if the ref had
/// taken someone else's change since the workspace last saw it ("the ref took 1 commit"); the
/// commit is the workspace's own, made again. The refusal says so, and what is pending is the
/// amended commit alone, once nv has taken Git's move in (`pending` only looks: thirtieth round).
#[test]
fn a_pushed_commit_amended_with_git_is_said_to_be_the_workspaces_own() {
  let Some((root, url)) = shared_file("amended") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && echo b > b.txt && $NV commit . two >/dev/null && $NV push . >/dev/null && git commit -q --amend -m 'two, amended' && $NV reconcile . >/dev/null && $NV pending . && $NV push ."
    ),
  );
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("two, amended") && !said.contains(" first "), "{said}");
  assert!(
    said.contains("which this workspace pushed and has since made again") && !said.contains("since this workspace last saw it"),
    "{said}"
  );
}

/// `NV_TRACE_HTTP=1` says each request a command made, so that how many times it went to the
/// server can be counted: a sync with nothing new goes once, a push of several commits once.
#[test]
fn each_request_is_said_when_asked() {
  let Some((root, url)) = shared_file("trace") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && echo a > z.txt && $NV commit . one >/dev/null && $NV push . >/dev/null && echo b > b.txt && $NV commit . two >/dev/null && echo c > c.txt && $NV commit . three >/dev/null && NV_TRACE_HTTP=1 $NV push . && NV_TRACE_HTTP=1 $NV sync . && $NV sync ."
    ),
  );
  assert_eq!(code, 0, "{said}");
  let lines: Vec<&str> = said.lines().filter(|l| l.starts_with("nv: http ")).collect();
  assert!(lines.iter().filter(|l| l.contains("POST /") && l.contains("/push/main")).count() == 1, "{said}");
  assert!(lines.iter().filter(|l| l.contains("GET /") && l.contains("/since/main")).count() == 1, "{said}");
  assert!(lines.iter().all(|l| l.contains(" bytes sent, 200, ") && l.ends_with(" ms") && !l.contains('?')), "{said}");
  assert_eq!(lines.len(), 2, "{said}");
}

/// A sync that brings small contents is one request: they come in the answer to `since`, and only
/// what does not fit in its budget is asked for after it (over a network each request is a round
/// trip or two, and the second was most of a catch-up's time).
#[test]
fn a_sync_that_brings_small_contents_is_one_request() {
  let Some((root, url)) = shared_file("inline") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && echo a > z.txt && $NV commit . one >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo b > b.txt && mkdir -p sub && echo c > sub/c.txt && echo changed >> a.txt && $NV commit . two >/dev/null && echo again >> b.txt && $NV commit . three >/dev/null && $NV push . >/dev/null && cd ../d && NV_TRACE_HTTP=1 $NV sync . && cat b.txt sub/c.txt a.txt"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let lines: Vec<&str> = said.lines().filter(|l| l.starts_with("nv: http ")).collect();
  // Beside Git, the version of `b.txt` between the two is wanted too, for Git's id of the commit.
  assert_eq!(lines.len(), 1, "{said}");
  assert!(lines[0].contains("GET /") && lines[0].contains("/since/main"), "{said}");
  assert!(said.contains("b\nagain\nc\none\nchanged\n"), "{said}");

  // Two contents that cannot be made smaller and do not fit together: one comes in the answer,
  // and the other is asked for.
  let (code, said) = script(
    &root,
    "cd c && head -c 700000 /dev/urandom > r1.bin && head -c 700000 /dev/urandom > r2.bin && $NV commit . big >/dev/null && $NV push . >/dev/null && cd ../d && NV_TRACE_HTTP=1 $NV sync . && cmp r1.bin ../c/r1.bin && cmp r2.bin ../c/r2.bin",
  );
  assert_eq!(code, 0, "{said}");
  let lines: Vec<&str> = said.lines().filter(|l| l.starts_with("nv: http ")).collect();
  assert_eq!(lines.len(), 2, "{said}");
  assert!(lines[1].contains("POST /") && lines[1].contains("/fetch/objects"), "{said}");

  // A large file is fetched by itself, straight away: the answer to `since` says which it is, and
  // nothing asks the server what it already said (one request where it was two, beside the file).
  let (code, said) = script(
    &root,
    "cd c && head -c 1500000 /dev/urandom > large.bin && echo small > small.txt && $NV commit . large >/dev/null && $NV push . >/dev/null && cd ../d && NV_TRACE_HTTP=1 $NV sync . && cmp large.bin ../c/large.bin && cat small.txt",
  );
  assert_eq!(code, 0, "{said}");
  let lines: Vec<&str> = said.lines().filter(|l| l.starts_with("nv: http ")).collect();
  assert_eq!(lines.len(), 2, "{said}");
  assert!(lines[0].contains("GET /") && lines[0].contains("/since/main"), "{said}");
  assert!(lines[1].contains("GET /") && lines[1].contains("/objects/"), "{said}");
  assert!(said.contains("\nsmall\n"), "{said}");
}

/// A workspace that sees part of the tree catches up in one request as well: the server is told
/// what is in view, and hands over the contents there and nothing outside it (seventeenth round,
/// Y5: a view of `v/` asked again for each content, 35 ms of 127 on the local server). A push
/// put on a newer tip is answered so too.
#[test]
fn a_view_catches_up_in_one_request_and_is_handed_only_what_it_sees() {
  let Some((root, url)) = shared_file("view-inline") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "$NV git init -q -b main a >/dev/null && mkdir -p a/v a/o && echo 1 > a/v/x && echo 2 > a/o/y && $NV commit a init >/dev/null && $NV remote a {url} main >/dev/null && $NV push a >/dev/null && $NV clone {url} main c >/dev/null && $NV checkout c/.nv/store heads/main view v >/dev/null && $NV remote view {url} main >/dev/null && $NV sync view >/dev/null && echo 3 > a/v/x && head -c 300000 /dev/urandom | base64 > a/o/y && $NV commit a two >/dev/null && $NV push a >/dev/null && NV_TRACE_HTTP=1 $NV sync view && cat view/v/x && test ! -e view/o"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let lines: Vec<&str> = said.lines().filter(|l| l.starts_with("nv: http ")).collect();
  assert_eq!(lines.len(), 1, "{said}");
  assert!(lines[0].contains("GET /") && lines[0].contains("/since/main"), "{said}");
  // What `o/y` became, some 400 KB, is not handed to a workspace that does not see it.
  let bytes: usize = lines[0].split(", ").find_map(|p| p.strip_suffix(" bytes")).and_then(|n| n.parse().ok()).unwrap();
  assert!(bytes < 20_000, "{said}");
  assert!(said.lines().any(|l| l == "3"), "{said}");

  let (code, said) = script(
    &root,
    "echo 4 > a/v/x && $NV commit a three >/dev/null && $NV push a >/dev/null && echo z > view/v/z && $NV commit view four >/dev/null && NV_TRACE_HTTP=1 $NV push view && cat view/v/x",
  );
  assert_eq!(code, 0, "{said}");
  let lines: Vec<&str> = said.lines().filter(|l| l.starts_with("nv: http ")).collect();
  assert_eq!(lines.len(), 1, "{said}");
  assert!(lines[0].contains("POST /") && lines[0].contains("/push/main"), "{said}");
  assert!(said.lines().any(|l| l == "4"), "{said}");
}

/// A push the server puts on a newer tip is one request too: what the others changed comes in
/// the answer, and nothing is asked for after it.
#[test]
fn a_push_put_on_a_newer_tip_brings_the_others_contents_in_its_answer() {
  let Some((root, url)) = shared_file("inline-push") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && echo a > z.txt && $NV commit . one >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > theirs.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo mine > mine.txt && $NV commit . mine >/dev/null && NV_TRACE_HTTP=1 $NV push . && cat theirs.txt mine.txt"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let lines: Vec<&str> = said.lines().filter(|l| l.starts_with("nv: http ")).collect();
  assert_eq!(lines.len(), 1, "{said}");
  assert!(lines[0].contains("POST /") && lines[0].contains("/push/main"), "{said}");
  assert!(said.contains("theirs\nmine\n"), "{said}");
}

/// Beside Git, what the user staged is in Git's index: a sync over a path the ref changed and the
/// user staged is refused before anything is touched, as without Git, and a push that landed and
/// caught up keeps the staged copy as a state before Git's index takes the ref's (seventeenth
/// round: the staged copy was replaced by the ref's, and `before-sync` did not bring it back).
#[test]
fn beside_git_a_sync_over_a_path_staged_in_gits_index_is_refused() {
  let Some((root, url)) = shared_file("staged-beside-git") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && perl -pi -e 's/^line 10$/theirs/' shared.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && perl -pi -e 's/^line 2$/staged/' shared.txt && git add shared.txt && echo tail >> shared.txt && git show :shared.txt | md5sum > ../staged.md5 && $NV sync . 2>&1; echo sync=$?; git show :shared.txt | md5sum | cmp - ../staged.md5 && echo staged-kept; git log -1 --format=%s"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("sync=2") && said.contains("shared.txt") && said.contains("staged-kept"), "{said}");
  assert!(said.trim_end().ends_with("first"), "nothing moved: {said}");
  // Too late to refuse: a push of another file lands on the newer tip and catches up. What was
  // staged is kept as a state, and said; a state from before Git moved is looked at apart.
  let (code, said) =
    script(&root.join("d"), "echo other > other.txt && git add other.txt && git commit -qm other other.txt && $NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  let kept =
    said.split("is kept as ").nth(1).and_then(|rest| rest.split(|c: char| !c.is_ascii_hexdigit()).next()).unwrap_or_default().to_string();
  assert!(!kept.is_empty(), "{said}");
  let (code, said) =
    script(&root.join("d"), &format!("$NV checkout .nv/store {kept} ../kept >/dev/null && grep -c '^staged$' ../kept/shared.txt"));
  assert_eq!((code, said.trim()), (0, "1"), "{said}");
}

/// Hundredth round: a directory made a link to a copy of it while a sync (or a push catching up)
/// wrote the ref's change under it. The sync made way for the directory and wrote only what
/// arrived: the rest of the directory was not on disk, the sync said it was done, and the next
/// push published the removal of the other writer's files.
#[test]
fn a_directory_a_sync_makes_where_a_link_stood_holds_all_there() {
  for command in ["sync", "push"] {
    let Some((root, url)) = shared_file(&format!("sync-link-made-way-{command}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "cd repo && mkdir k && echo p0 > k/p && echo q0 > k/q && git add -A && git commit -qm k && cd .. && git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo P1 > k/p && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo mine > x.txt && $NV commit . mine >/dev/null && {{ NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV {command} . > ../out 2>&1 & held=$!; }} && sleep 1 && cp -a k ../outside && mv k ../away && ln -s \"$PWD/../outside\" k && {{ wait $held; cat ../out; }} && stat -c %F k && cat k/p k/q && echo status && NV_NO_WATCH=1 $NV status ."
      ),
    );
    assert_eq!(code, 0, "{command}: {said}");
    assert!(said.contains("directory\nP1\nq0\nstatus\n"), "{command}: the directory made where the link stood is not the ref's: {said}");
    assert!(!said.contains("D k/q"), "{command}: a file of the ref is gone: {said}");
  }
}

/// Sixtieth round: a sync held open the file it wrote over, and kept only what was written into
/// that file. A writer that saved as editors do (a new file renamed over the path) after the
/// sync's look and before it wrote lost the save: it was on disk no more and in no state.
#[test]
fn a_file_renamed_over_the_path_while_a_sync_writes_is_kept() {
  let Some((root, url)) = shared_file("sync-renamed-save") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1 &) && sleep 1 && echo LATE > tmp.x && mv tmp.x a.txt && sleep 3 && cat ../sync.out"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let log = script(&root.join("d"), "$NV log . 2>/dev/null | grep -o '[0-9a-f]\\{12,\\}' | head -8").1;
  let found = log.lines().any(|id| {
    script(
      &root.join("d"),
      &format!("$NV checkout .nv/store {id} ../late-{id} >/dev/null 2>&1 && cat ../late-{id}/a.txt; rm -rf ../late-{id}"),
    )
    .1
    .trim()
      == "LATE"
  });
  assert!(found, "the save is in no state: {said}\n{log}");
}

/// Ninety-seventh round: a file made in a sync's window, after the sync noted where the workspace
/// stood and before it looked at that path, was merged with the ref's new file of the same name
/// into both versions, and as it was saved it was in no state: `before-sync` removed it.
#[test]
fn a_file_made_while_a_sync_writes_and_merged_with_the_ref_s_is_kept_as_it_was_saved() {
  let Some((root, url)) = shared_file("sync-made-merged") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && printf 'Y0\\nY1\\n' > n2.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && {{ NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1 & held=$!; }} && sleep 1 && printf 'X0\\nX1\\n' > n2.txt && {{ wait $held; cat ../sync.out; }}"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let log = script(&root.join("d"), "$NV log . 2>/dev/null | grep -o '[0-9a-f]\\{12,\\}' | head -8; cat .nv/before-sync 2>/dev/null").1;
  let found = |log: &str| {
    log.split(|c: char| !c.is_ascii_hexdigit()).filter(|id| id.len() >= 12).any(|id| {
      script(
        &root.join("d"),
        &format!("$NV checkout .nv/store {id} ../made-{id} >/dev/null 2>&1 && cat ../made-{id}/n2.txt; rm -rf ../made-{id}"),
      )
      .1
      .trim()
        == "X0\nX1"
    })
  };
  assert!(found(&log) || found(&said), "the file as it was saved is in no state: {said}\n{log}");
  let (code, undone) =
    script(&root.join("d"), "$NV restore . before-sync 2>&1; $NV log . 2>/dev/null | grep -o '[0-9a-f]\\{12,\\}' | head -12");
  assert!(found(&undone) || found(&said), "undone, the file as it was saved is in no state ({code}): {undone}");
}

/// Sixty-first round: where a sync leaves both versions for a person, it wrote the file with the
/// markers by a plain rename. A writer that saved as editors do after the sync's look and before
/// it wrote lost the save: it was on disk no more, in no state, and nothing said so. The same
/// where the file was edited and not committed, and the sync merged the edit.
#[test]
fn a_file_renamed_over_the_path_while_a_sync_writes_both_versions_is_kept() {
  for (name, mine) in [
    ("committed", "echo mine > a.txt && $NV commit . mine >/dev/null"),
    ("uncommitted", "echo mine > a.txt"),
    ("merged", "perl -pi -e 's/^line 2$/mine/' shared.txt"),
  ] {
    let Some((root, url)) = shared_file(&format!("sync-both-saved-{name}")) else { return };
    let file = if name == "merged" { "shared.txt" } else { "a.txt" };
    let theirs = if name == "merged" { "perl -pi -e 's/^line 10$/theirs/' shared.txt" } else { "echo theirs > a.txt" };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && {theirs} && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && {mine} && (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1 &) && sleep 1 && echo LATE > tmp.x && mv tmp.x {file} && sleep 3 && cat ../sync.out"
      ),
    );
    assert_eq!(code, 0, "{name}: {said}");
    let log = script(&root.join("d"), "$NV log . 2>/dev/null | grep -o '[0-9a-f]\\{12,\\}' | head -8").1;
    let found = log.lines().any(|id| {
      script(
        &root.join("d"),
        &format!("$NV checkout .nv/store {id} ../late-{id} >/dev/null 2>&1 && cat ../late-{id}/{file}; rm -rf ../late-{id}"),
      )
      .1
      .trim()
        == "LATE"
    });
    assert!(found, "{name}: the save is in no state: {said}\n{log}");
    assert!(said.contains(file), "{name}: nothing said: {said}");
  }
}

/// Sixty-first round: a `git commit` made while a sync wrote files left the sync's work in a
/// branch `nv-kept-…` and the files the sync had written, the ref's, on disk as changes not
/// committed on top of Git's commit. The next commit took them in as the workspace's own, and
/// once the ref had reverted the other writer's change, a push took the revert back. The files
/// the sync wrote are put back as Git's commit has them, and the next sync brings the ref's
/// change as the ref's.
#[test]
fn beside_git_a_git_commit_during_a_sync_does_not_make_the_refs_change_the_workspaces() {
  let Some((root, url)) = shared_file("git-commit-mid-sync") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo mine > x.txt && $NV commit . mine >/dev/null && (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1 &) && sleep 1 && echo z > z.txt && git add z.txt && git commit -q -m z && sleep 3 && cat ../sync.out && echo status=[$(git status --short --untracked-files=no | tr '\\n' ' ')]"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("status=[]"), "the ref's change is left as the workspace's: {said}");
  // The other writer takes its change back; this workspace commits and pushes something else.
  let (code, said) = script(
    &root,
    "cd c && echo one > a.txt && $NV commit . revert >/dev/null && $NV push . >/dev/null && cd ../d && echo w > w.txt && $NV commit . w >/dev/null && ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV push . 2>&1)) && cd ../c && $NV sync . >/dev/null 2>&1; cat a.txt; ls",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(said.lines().next(), Some("one"), "the revert was taken back: {said}");
  assert!(said.contains("w.txt") && said.contains("z.txt"), "{said}");
}

/// Sixty-ninth round: the same, with Git's commit made by taking back the workspace's own commit
/// (`git commit --amend`, `git reset --soft HEAD~1`, `git reset HEAD~1`) rather than on top of it.
/// The files the sync wrote of the server's were put back only where Git's commit held the commit
/// the two last agreed on: here they stayed as the workspace's own, and the other writer's revert
/// was taken back by the next push.
#[test]
fn beside_git_a_git_amend_or_reset_back_during_a_sync_does_not_make_the_refs_change_the_workspaces() {
  for (n, op) in ["git commit -q --amend -m amended", "git reset -q --soft HEAD~1", "git reset -q HEAD~1"].iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-back-mid-sync-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo mine > x.txt && $NV commit . mine >/dev/null && (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1 &) && sleep 1 && {op} && sleep 3 && cat ../sync.out && echo a=$(cat a.txt) && echo status=[$(git status --short --untracked-files=no | tr '\\n' ' ')]"
      ),
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert!(!said.contains(" M a.txt") && said.contains("a=one"), "{op}: the ref's change is left as the workspace's: {said}");
    let (code, said) = script(
      &root,
      "cd c && echo one > a.txt && echo again >> a.txt && $NV commit . revert >/dev/null && $NV push . >/dev/null && cd ../d && echo w > w.txt && git add -A && $NV commit . w >/dev/null && ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV push . 2>&1)) && cd ../c && $NV sync . >/dev/null 2>&1; cat a.txt; ls",
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert!(said.starts_with("one\nagain\n"), "{op}: the revert was taken back: {said}");
    assert!(said.contains("w.txt") && said.contains("x.txt"), "{op}: {said}");
  }
}

/// Eighty-seventh round: Git stopped tracking a file the ref changed and committed (`git rm
/// --cached`) while a sync wrote. Git leaves the file on disk; the sync's end put it back "as
/// Git's commit has it" and removed it. And where Git removed it (`git rm`), it stays removed.
#[test]
fn beside_git_a_file_git_stops_tracking_during_a_sync_stays_as_git_left_it() {
  for (n, op) in ["git rm -q --cached a.txt", "git rm -q -f a.txt"].iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-untrack-mid-sync-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo mine > x.txt && $NV commit . mine >/dev/null && (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1 &) && sleep 1 && {op} && git commit -q -m untrack && sleep 3 && cat ../sync.out && echo a=$(cat a.txt 2>/dev/null || echo GONE)"
      ),
    );
    assert_eq!(code, 0, "{op}: {said}");
    if op.contains("--cached") {
      assert!(!said.contains("a=GONE"), "{op}: the file Git left is gone: {said}");
    } else {
      assert!(said.contains("a=GONE"), "{op}: the file Git removed is back: {said}");
    }
  }
}

/// Eighty-eighth round: a path the ref changed, staged anew with Git while a sync wrote, with no
/// commit of Git's. Moved (`git mv`), the sync said nothing, Git's index had the ref's version
/// with no file, and the next commit took the other writer's edit off the ref; staged as another
/// version and edited again, the staged version was dropped from Git's index unsaid and was in no
/// state. Before the sync the same is refused; in its window it is too late, and it is done as
/// when it is too late to refuse: what was staged is kept as a state, said, and the ref's version
/// is written.
#[test]
fn beside_git_a_path_staged_anew_in_a_syncs_window_is_kept_and_said() {
  for (n, op) in ["git mv a.txt a2.txt", "echo G3 > a.txt && git add a.txt && echo G4 > a.txt"].iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-stage-mid-sync-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && sleep 1 && {op} && while ! grep -q '^end$' ../sync.out; do sleep 1; done && cat ../sync.out && echo a=$(cat a.txt 2>/dev/null || echo GONE) && echo staged=$(git show :a.txt 2>/dev/null || echo NONE)"
      ),
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert!(
      said.contains("a=theirs\n") && said.contains("staged=theirs\n"),
      "{op}: the ref's version is not where Git and nv have it: {said}"
    );
    assert!(said.contains("unstaged") && said.contains("a.txt"), "{op}: not said: {said}");
    if n == 1 {
      let kept = said.split("what was staged of them is kept as ").nth(1).map(|rest| rest[..64].to_string()).expect(&said);
      let (code, back) = script(&root, &format!("cd d && $NV checkout .nv/store {kept} ../back >/dev/null && cat ../back/a.txt"));
      assert_eq!(code, 0, "{back}");
      assert_eq!(back.trim(), "G3", "the staged version is not in the state: {said}");
    } else {
      // The move stands as staged: the file moved to has what it had.
      let (code, moved) = script(&root, "cd d && cat a2.txt && git show :a2.txt");
      assert_eq!(code, 0, "{moved}");
      assert_eq!(moved, "one\none\n", "{said}");
      // Committed and pushed, the other writer's edit is still on the ref.
      let (code, pushed) = script(
        &root,
        "cd d && $NV commit . moved >/dev/null && $NV push . >/dev/null && cd ../c && $NV sync . >/dev/null 2>&1 && echo a=$(cat a.txt)",
      );
      assert_eq!(code, 0, "{pushed}");
      assert!(pushed.contains("a=theirs\n"), "the other writer's edit was taken off the ref: {pushed}");
    }
  }
}

/// Eighty-ninth round: a version staged with Git in a sync's window by roads round 88's check did
/// not meet: staged at a path the sync had not reached and edited again (the edit took the path
/// down the merging road), or staged at a path the sync had written already. Either way Git's
/// index took the ref's version and the staged version was in no state. And `git stash` in the
/// window took what the sync wrote for the writer's change; a `git mv` or `git rm` after it staged
/// the removal of a path the ref changed, and the next commit took the other writer's change off
/// the ref, unsaid. What Git has staged of a path the ref changed, other than what Git and nv
/// last agreed on and what the ref has, is kept as a state before Git's index is brought along,
/// and said; a path such a removal took off the disk gets the ref's version back.
#[test]
fn beside_git_what_is_staged_in_a_syncs_window_is_kept_whenever_it_was_staged() {
  let cases = [
    ("b.txt", "printf 'G3\\n' > b.txt && git add b.txt && printf 'G4\\n' > b.txt"),
    (
      "a.txt",
      "while ! grep -q theirs a.txt; do sleep 0.1; done && git update-index --cacheinfo 100644,$(printf 'G3\\n' | git hash-object -w --stdin),a.txt",
    ),
    ("", "while ! grep -q theirs a.txt; do sleep 0.1; done && git stash push -q && git mv a.txt a2.txt"),
    ("", "while ! grep -q theirs a.txt; do sleep 0.1; done && git stash push -q && git rm -q a.txt"),
  ];
  for (n, (staged, op)) in cases.iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-stage-window-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && echo b0 > b.txt && git add b.txt && $NV commit . b >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && echo RB > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && sleep 1 && {op} && while ! grep -q '^end$' ../sync.out; do sleep 1; done && cat ../sync.out && echo a=$(cat a.txt 2>/dev/null || echo GONE) && echo staged=$(git show :a.txt 2>/dev/null || echo NONE)"
      ),
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert!(said.contains("what was staged of them is kept as "), "{op}: not said: {said}");
    if !staged.is_empty() {
      let kept = said.split("what was staged of them is kept as ").nth(1).map(|rest| rest[..64].to_string()).expect(&said);
      let (code, back) = script(&root, &format!("cd d && $NV checkout .nv/store {kept} ../back >/dev/null && cat ../back/{staged}"));
      assert_eq!(code, 0, "{op}: {back}");
      assert_eq!(back.trim(), "G3", "{op}: the staged version is not in the state: {said}");
      continue;
    }
    assert!(
      said.contains("a=theirs\n") && said.contains("staged=theirs\n"),
      "{op}: the ref's version is not where Git and nv have it: {said}"
    );
    // Committed and pushed, the other writer's edit is still on the ref.
    let (code, pushed) = script(
      &root,
      "cd d && ($NV commit . after >/dev/null 2>&1; true) && $NV push . >/dev/null && cd ../c && $NV sync . >/dev/null 2>&1 && echo a=$(cat a.txt)",
    );
    assert_eq!(code, 0, "{op}: {pushed}");
    assert!(pushed.contains("a=theirs\n"), "{op}: the other writer's edit was taken off the ref: {pushed}");
  }
}

/// Ninetieth round: Git's index lock was not held while Git was brought along. A `git add` made
/// between nv's look at what was staged and its writing of Git's index was replaced by the ref's
/// version and kept nowhere; a `git commit` made before HEAD was moved was left on no branch. Git's
/// own `git pull` holds the lock throughout, and Git refuses both; so does nv.
#[test]
fn beside_git_what_git_does_while_it_is_brought_along_is_refused_or_kept() {
  let cases = [
    ("update-index -z --index-info", "printf 'G3\\n' > a.txt && git add a.txt", "staged=G3"),
    ("update-ref -m nv: where nv is HEAD", "echo GU > u.txt && git commit -qam user", "on-main=yes"),
  ];
  for (n, (at, op, kept)) in cases.iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-during-bring-along-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "printf '#!/bin/sh\\ncase \" $* \" in *\" {at} \"*) touch \"$MARK\"; sleep 2 ;; esac\\nexec {{git}} \"$@\"\\n' > slowgit && sed -i \"s|{{git}}|$(command -v git)|\" slowgit && chmod +x slowgit && git clone -q repo c && cd c && echo u0 > u.txt && git add u.txt && $NV adopt . >/dev/null && $NV remote . {url} main && $NV commit . u >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && ( (MARK=$PWD/../mark NV_REAL_GIT=$PWD/../slowgit NV_NO_WATCH=1 $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && while [ ! -e ../mark ]; do sleep 0.1; done && if {op} 2>/dev/null; then echo done=yes; uc=$(git rev-parse HEAD); else echo done=refused; uc=; fi && while ! grep -q '^end$' ../sync.out; do sleep 1; done && cat ../sync.out && echo staged=$(git show :a.txt) && echo on-main=$([ -n \"$uc\" ] && git merge-base --is-ancestor $uc main && echo yes)"
      ),
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert!(
      said.contains("done=refused\n") || said.contains(&format!("{kept}\n")),
      "{op}: what Git did while it was brought along was lost: {said}"
    );
  }
}

/// Ninety-first round: a `git commit -a` made while a push caught up, after nv had written the
/// ref's change and handed its commit to Git, and before it took Git's index lock (or after a push
/// killed holding the lock, the lock removed as Git says). The push said Git committed while nv
/// wrote; the next command took the push's catching up for a going back, called the ref's change in
/// Git's commit a revert nobody asked for, and put the old version back; followed as advised, the
/// other writer's change was taken off the ref.
#[test]
fn beside_git_a_commit_of_git_s_while_a_push_catches_up_keeps_the_ref_s_change() {
  // And the same in the window of `nv restore . before-sync`, which goes back: there the ref's
  // change Git's commit took in is a revert of it, and is put back (a first fix of this round took
  // the going back for a catching up, and the revert was published).
  // Ninety-second round: and a squash or an amend there, whose commit does not stand on the HEAD
  // the going back began from: the restore had not seen Git move by its last file, noted nothing,
  // and what it had written was taken for the writer's own change on Git's commit.
  let slow = "MARK=$PWD/../mark NV_REAL_GIT=$PWD/../slowgit";
  let back = "sync . >/dev/null && $NV restore . before-sync";
  // The restore's own window, not the sync's: the variables go with the restore.
  let back_slow = "sync . >/dev/null && MARK=$PWD/../mark NV_REAL_GIT=$PWD/../slowgit NV_NO_WATCH=1 $NV restore . before-sync";
  let commit = "echo U > u.txt && git commit -qam user";
  let cases = [
    ("slow", slow, "push .", commit),
    ("killed", "NV_DIE_AT=mirror-held", "push .", commit),
    ("back", slow, back, commit),
    ("back-squash", "", back_slow, "echo U > u.txt && git reset -q --soft HEAD~ && git add u.txt && git commit -qm user"),
    ("back-amend", "", back_slow, "echo U > u.txt && git add u.txt && git commit -q --amend -m user"),
    // And a `git reset --soft`, which takes no index lock, once Git's index is written for the
    // going back and before its branch is moved: the move is refused, and the restore's note is
    // made good (ninety-first round, left open then: the ref's change was published reverted).
    (
      "back-late-reset",
      "",
      "sync . >/dev/null && SLOW_ON='update-ref -m nv: where nv is HEAD' MARK=$PWD/../mark NV_REAL_GIT=$PWD/../slowgit NV_NO_WATCH=1 $NV restore . before-sync",
      "git reset -q --soft HEAD~ && while ! grep -q '^end$' ../push.out; do sleep 0.2; done && echo U > u.txt && git add u.txt && git commit -qm user",
    ),
    // Ninety-third round: and a squash whose move of Git's branch is still under way (Git holding
    // `HEAD.lock`; a slow `reference-transaction` hook stands for a busy machine) when the restore
    // goes to bring Git along: the move was refused, Git had not moved yet, and the note was
    // dropped.
    (
      "back-ref-in-flight",
      "",
      back_slow,
      "printf '%s\\n' '#!/bin/sh' '[ \"$1\" = prepared ] && sleep 3' 'exit 0' > .git/hooks/reference-transaction && chmod +x .git/hooks/reference-transaction && echo U > u.txt && git reset -q --soft HEAD~ && git add u.txt && git commit -qm user; rm -f .git/hooks/reference-transaction",
    ),
  ];
  for (n, (how, env, run, window)) in cases.iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-commit-in-push-catch-up-{n}")) else { return };
    let wait = match *how {
      "killed" => "while ! grep -q '^end$' ../push.out; do sleep 1; done; rm -f .git/index.lock",
      _ => "while [ ! -e ../mark ]; do sleep 0.1; done",
    };
    let (code, said) = script(
      &root,
      &format!(
        "printf '#!/bin/sh\ncase \" $* \" in *\" ${{SLOW_ON:-update-ref refs/nv/mirroring}} \"*) touch \"$MARK\"; sleep 2 ;; esac\nexec {{git}} \"$@\"\n' > slowgit && sed -i \"s|{{git}}|$(command -v git)|\" slowgit && chmod +x slowgit && git clone -q repo c && cd c && echo u0 > u.txt && echo a0 > a.txt && git add u.txt a.txt && $NV adopt . >/dev/null && $NV remote . {url} main && $NV commit . u >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && echo b1 > b.txt && git add b.txt && git commit -qm lb && $NV status . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && ( ({env} NV_NO_WATCH=1 $NV {run} > ../push.out 2>&1; echo end >> ../push.out) & ) && {wait} && {window} && while ! grep -q '^end$' ../push.out; do sleep 1; done && ($NV commit . next >/dev/null 2>&1; $NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV commit . fix >/dev/null 2>&1; $NV push . >/dev/null 2>&1); true) && cd ../c && $NV sync . >/dev/null 2>&1; echo a=$(cat a.txt) b=$(cat b.txt) u=$(cat u.txt)"
      ),
    );
    assert_eq!(code, 0, "{how}: {said}");
    assert!(said.contains("\na=theirs b=b1 u=U\n"), "{how}: the ref lost a change: {said}");
  }
}

/// Ninety-third round, beside Git: a `git commit` made while `nv restore . pushed` looked at Git,
/// after the command had taken Git's moves in. The restore took the commit in at its end as one on
/// the files it had written, and the next `nv commit` published their removal: the user's commit
/// reverted on the ref. A restore that finds Git moved since it took Git's moves in refuses.
#[test]
fn beside_git_a_commit_made_while_restore_pushed_looks_is_not_reverted() {
  let Some((root, url)) = shared_file("git-commit-in-restore-pushed") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "printf '#!/bin/sh\\ncase \" $* \" in *\" diff --cached \"*) touch \"$MARK\"; sleep 2 ;; esac\\nexec {{git}} \"$@\"\\n' > slowgit && sed -i \"s|{{git}}|$(command -v git)|\" slowgit && chmod +x slowgit \\
       && git clone -q repo c && cd c && echo c0 > c.txt && git add c.txt && $NV adopt . >/dev/null && $NV remote . {url} main && $NV commit . c0 >/dev/null && $NV push . >/dev/null \\
       && echo C1 > c.txt && git commit -qam lc1 \\
       && ( (MARK=$PWD/../mark NV_REAL_GIT=$PWD/../slowgit NV_NO_WATCH=1 $NV restore . pushed > ../r.out 2>&1; echo end >> ../r.out) & ) \\
       && for i in $(seq 1 300); do [ -e ../mark ] && break; sleep 0.1; done && echo U > u.txt && git add u.txt && git commit -qm user \\
       && for i in $(seq 1 120); do grep -q '^end$' ../r.out && break; sleep 1; done; cat ../r.out; ($NV commit . next; $NV push . || ($NV sync .; $NV commit . fix; $NV push .)) >/dev/null 2>&1; \\
       cd .. && $NV clone {url} main v >/dev/null 2>&1; echo u=$(cat v/u.txt 2>/dev/null)"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("\nu=U\n"), "the user's commit was reverted on the ref: {said}");
}

/// Seventy-second round: in a sync's window Git ran a cherry-pick of two whose first step moved
/// HEAD and whose second stopped on another file, with a file the ref had changed staged clean.
/// The sync's end put the file "back as Git's commit has it", HEAD's, over the version the second
/// step had staged and written: concluded, Git's commit had the change and the disk did not, and
/// the next commit and push took it off the ref.
#[test]
fn beside_git_a_series_stopped_during_a_sync_keeps_its_change_on_disk() {
  for (n, (run, go_on)) in
    [("git cherry-pick side~1 side", "GIT_EDITOR=true git cherry-pick --continue"), ("git am -3 ../two.patch", "git am --continue")]
      .iter()
      .enumerate()
  {
    let Some((root, url)) = shared_file(&format!("series-mid-sync-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && printf '1\\n2\\n3\\n' > m.txt && echo x > x.txt && git add -A && git commit -qm base && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && git pull -q ../c main 2>/dev/null; git switch -qc side && echo nS > n.txt && git add n.txt && git commit -qm side-n && printf '1\\n2\\nm3S\\n' > m.txt && echo xS > x.txt && git commit -qam side-mx && git format-patch -q -2 --stdout side > ../two.patch && git switch -q main && echo xB > x.txt && git commit -qam b-x && $NV status . >/dev/null 2>&1; cd ../c && printf 'A1\\n2\\n3\\n' > m.txt && $NV commit . a1 >/dev/null && $NV push . >/dev/null && cd ../d && sleep 1 && git update-index -q --refresh && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && sleep 1 && ({run} >/dev/null 2>&1; true) && while ! grep -q '^end$' ../sync.out; do sleep 1; done && echo xR > x.txt && git add x.txt && {go_on} >/dev/null 2>&1 && echo M=$(git show HEAD:m.txt) && echo D=$(cat m.txt)"
      ),
    );
    assert_eq!(code, 0, "{run}: {said}");
    assert!(said.contains("M=1 2 m3S\n") && said.contains("D=1 2 m3S\n"), "{run}: the series' change is not on disk: {said}");
    let (code, said) = script(
      &root,
      "cd d && $NV commit . after >/dev/null 2>&1; ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV commit . fix >/dev/null 2>&1; $NV push . 2>&1)) && cd ../c && $NV sync . >/dev/null 2>&1; cat m.txt n.txt",
    );
    assert_eq!(code, 0, "{run}: {said}");
    assert!(said.ends_with("\nA1\n2\nm3S\nnS\n"), "{run}: the ref lost a change: {said}");
  }
}

/// Seventy-third round: the same series in the window of `nv restore <dir> before-sync`, over a
/// sync that brought A's change to the file the second step stages. The undoing put the file back
/// as the first step's commit had it over what the second step staged; concluded, the next commit
/// published a revert of the series' change.
#[test]
fn beside_git_a_series_stopped_during_a_before_sync_keeps_its_change_on_disk() {
  for (n, (run, go_on)) in
    [("git cherry-pick side~1 side", "GIT_EDITOR=true git cherry-pick --continue"), ("git am -3 ../two.patch", "git am --continue")]
      .iter()
      .enumerate()
  {
    let Some((root, url)) = shared_file(&format!("series-mid-before-sync-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && printf '1\\n2\\n3\\n' > m.txt && echo x > x.txt && git add -A && git commit -qm base && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && git pull -q ../c main 2>/dev/null; git switch -qc side && echo nS > n.txt && git add n.txt && git commit -qm side-n && printf '1\\n2\\nm3S\\n' > m.txt && echo xS > x.txt && git commit -qam side-mx && git format-patch -q -2 --stdout side > ../two.patch && git switch -q main && echo xB > x.txt && git commit -qam b-x && $NV status . >/dev/null 2>&1; cd ../c && printf 'A1\\n2\\n3\\n' > m.txt && $NV commit . a1 >/dev/null && $NV push . >/dev/null && cd ../d && $NV sync . >/dev/null && sleep 1 && git update-index -q --refresh && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing NV_NO_GUARD_GOING_BACK=1 $NV restore . before-sync > ../undo.out 2>&1; echo end >> ../undo.out) & ) && sleep 1 && ({run} >/dev/null 2>&1; true) && while ! grep -q '^end$' ../undo.out; do sleep 1; done && echo xR > x.txt && git add x.txt && {go_on} >/dev/null 2>&1 && echo M=$(git show HEAD:m.txt) && echo D=$(cat m.txt)"
      ),
    );
    assert_eq!(code, 0, "{run}: {said}");
    assert!(said.contains("M=A1 2 m3S\n") && said.contains("D=A1 2 m3S\n"), "{run}: the series' change is not on disk: {said}");
    let (code, said) = script(
      &root,
      "cd d && $NV commit . after >/dev/null 2>&1; ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV commit . fix >/dev/null 2>&1; $NV push . 2>&1)) && cd ../c && $NV sync . >/dev/null 2>&1; cat m.txt n.txt",
    );
    assert_eq!(code, 0, "{run}: {said}");
    assert!(said.ends_with("A1\n2\nm3S\nnS\n"), "{run}: the ref lost a change: {said}");
  }
}

/// Seventy-second round: B synced A's commit under its own, pushed, and then rebased its line onto
/// a branch of its own (`git rebase side`), which made A's commit again as one of B's. A reverted
/// its change and pushed. B's sync merged on the old common point, took the copy of A's commit for
/// B's own change, and the push took A's revert back. `git pull --rebase` drops the copy by what it
/// changes; so does nv.
#[test]
fn beside_git_a_copy_of_the_ref_s_commit_made_by_a_rebase_does_not_take_back_its_revert() {
  for (n, how) in ["sync", "push"].iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("rebase-copy-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && printf '1\\n2\\n3\\n' > m.txt && git add -A && git commit -qm base && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV sync . >/dev/null && git switch -qc side && echo s > s.txt && git add s.txt && git commit -qm side-s && git switch -q main && cd ../c && printf 'A1\\n2\\n3\\n' > m.txt && $NV commit . a1 >/dev/null && $NV push . >/dev/null && cd ../d && echo nB > n.txt && git add n.txt && git commit -qm b1 && $NV sync . >/dev/null && $NV push . >/dev/null && git rebase -q side && cd ../c && $NV sync . >/dev/null && printf '1\\n2\\n3\\n' > m.txt && $NV commit . a-revert >/dev/null && $NV push . >/dev/null && cd ../d && ($NV {how} . >/dev/null 2>&1; true) && ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV push . 2>&1)) && cd ../c && $NV sync . >/dev/null 2>&1; echo M=$(cat m.txt); ls"
      ),
    );
    assert_eq!(code, 0, "{how}: {said}");
    assert!(said.contains("M=1 2 3\n"), "{how}: A's revert was taken back: {said}");
    assert!(said.contains("n.txt") && said.contains("s.txt"), "{how}: {said}");
  }
}

/// Sixty-eighth round: `git reset --hard` made while a sync wrote the ref's files took back an
/// uncommitted edit the sync had looked at. Nothing was lost, but `nv status` went on listing the
/// file as changed (`M u`) though it was as the commit had it and `git status` was clean.
#[test]
fn beside_git_a_git_reset_hard_during_a_sync_leaves_status_as_the_files_are() {
  let Some((root, url)) = shared_file("git-reset-hard-mid-sync") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo mine >> shared.txt && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && sleep 1 && git reset -q --hard && while ! grep -q '^end$' ../sync.out; do sleep 1; done && cat ../sync.out && echo git=[$(git status --short | tr '\\n' ' ')] && echo nv=[$($NV status . 2>&1 | tr '\\n' ' ')]"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("git=[]"), "{said}");
  assert!(!said.split("nv=[").nth(1).unwrap_or("").contains("shared.txt"), "nv status lists a file as it is in the commit: {said}");
}

/// Sixty-second round: what is put back as Git's commit has it is only what the sync wrote of the
/// server's. An edit of the workspace's own, not committed, of a file the ref never touched, was
/// put back too, and was then in no state anything named.
#[test]
fn beside_git_a_git_commit_during_a_sync_keeps_the_workspaces_own_edits() {
  let Some((root, url)) = shared_file("git-commit-mid-sync-own") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && perl -pi -e 's/^line 5$/my own edit/' shared.txt && echo z > z.txt && git add z.txt && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && sleep 3 && git commit -q -m z && while ! grep -q '^end$' ../sync.out; do sleep 1; done && cat ../sync.out && grep -c '^my own edit$' shared.txt"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(said.lines().last(), Some("1"), "the workspace's own edit was put back: {said}");
}

/// A Git commit made while `nv restore` went back over commits (`before-sync` over what a sync
/// brought, `pushed` over the workspace's own): Git's commit stands on what the restore went back
/// over, and the files the restore wrote are put back as that commit has them. Left, they were a
/// revert of the commits below it, as uncommitted changes, and the next commit published it
/// (sixty-third round: B's next `nv commit` and `nv push` took A's work off the ref, and
/// `nv check` said the two were in step).
#[test]
fn beside_git_a_git_commit_during_a_restore_does_not_revert_what_it_stands_on() {
  for to in ["before-sync", "pushed"] {
    let Some((root, url)) = shared_file("git-commit-mid-restore") else { return };
    // `before-sync`: the commit A pushed is what the restore goes back over. `pushed`: B's own.
    let setup = if to == "before-sync" {
      "cd ../c && echo theirs > a.txt && echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && $NV sync . >/dev/null"
    } else {
      "echo theirs > a.txt && echo theirs > b.txt && $NV commit . theirs >/dev/null"
    };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && {setup} && echo mine > m.txt && git add m.txt && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing NV_NO_GUARD_GOING_BACK=1 $NV restore . {to} > ../restore.out 2>&1; echo end >> ../restore.out) & ) && sleep 3 && git commit -q -m mid && while ! grep -q '^end$' ../restore.out; do sleep 1; done && cat ../restore.out && git log --format=%s && echo status: && git status --porcelain && echo files: && cat a.txt b.txt m.txt"
      ),
    );
    assert_eq!(code, 0, "{to}: {said}");
    let (_, after) = said.split_once("status:\n").unwrap_or_default();
    // A Git hook of nv's that outlives `git commit` may say what it did after.
    assert!(
      after.starts_with("files:\ntheirs\ntheirs\nmine\n"),
      "{to}: the files were left a revert of what Git's commit stands on: {said}"
    );
    assert!(said.contains("what nv had written is back as Git's commit has it"), "{to}: {said}");
  }
}

/// Sixty-ninth round: the same, where the workspace had a commit of its own that the sync put on
/// the ref's. What `before-sync` goes back to is then not below the point the two last agreed,
/// and nothing was put back: a commit, an amend or a reset back of Git's in the restore's window
/// left A's work reverted on disk, and the next commit and push took it off the ref.
#[test]
fn beside_git_a_git_move_during_before_sync_over_the_workspaces_own_commit_keeps_the_refs_work() {
  let ops = [
    "echo u2 > u.txt && git add u.txt && git commit -q -m mid -- u.txt",
    "git commit -q --amend -m amended",
    "git reset -q --soft HEAD~1",
    "git reset -q HEAD~1",
  ];
  for (n, op) in ops.iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-move-mid-before-sync-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo nB > n.txt && git add n.txt && git commit -q -m b-local && $NV sync . >/dev/null 2>&1 && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing NV_NO_GUARD_GOING_BACK=1 $NV restore . before-sync > ../restore.out 2>&1; echo end >> ../restore.out) & ) && sleep 1 && {op} && while ! grep -q '^end$' ../restore.out; do sleep 1; done && cat ../restore.out && echo a=$(cat a.txt)"
      ),
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert!(said.contains("a=theirs"), "{op}: A's work was left reverted on disk: {said}");
    let (code, said) = script(
      &root,
      "cd d && git add -A && $NV commit . after >/dev/null 2>&1; ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV commit . after2 >/dev/null 2>&1; $NV push . >/dev/null 2>&1)); cd ../c && $NV sync . >/dev/null 2>&1; cat a.txt",
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert_eq!(said.lines().next(), Some("theirs"), "{op}: A's work was taken off the ref: {said}");
  }
}

/// Ninety-fifth and ninety-sixth rounds, with nothing killed: `git update-ref` or `git reset
/// --soft` to a commit below, and a commit made on it, while `nv restore <dir> before-sync` placed
/// its files. Now and then the restore took the first move in and wrote on top, Git's commit held
/// what it wrote, and the next push published the revert of the ref's change. While a restore that
/// goes back writes beside Git, nv holds Git's index lock, as `git pull` does: a commit Git would
/// make then is refused by Git itself, before it does anything. A guard until the window is closed
/// another way (`colocated::hold_while_going_back`): this test goes with it.
#[test]
fn beside_git_a_commit_while_a_going_back_writes_is_refused_by_git() {
  let ops = [
    "git update-ref refs/heads/main HEAD~1 && git commit -q --allow-empty -m mid",
    "git reset -q --soft HEAD~1 && git commit -q --allow-empty -m mid",
    "git commit -q --allow-empty -m mid",
  ];
  for (n, op) in ops.iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-commit-refused-going-back-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo nB > n.txt && git add n.txt && git commit -q -m b-local && $NV sync . >/dev/null 2>&1 && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . before-sync > ../restore.out 2>&1; echo end >> ../restore.out) & ) && sleep 1 && (({op}) > ../op.out 2>&1; true) && while ! grep -q '^end$' ../restore.out; do sleep 1; done && cat ../op.out && echo last=$(git log -1 --format=%s)"
      ),
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert!(said.contains("index.lock"), "{op}: Git's commit was not refused: {said}");
    assert!(!said.contains("last=mid"), "{op}: Git's commit was made in the window: {said}");
    let (code, said) = script(
      &root,
      "cd d && git add -A && $NV commit . after >/dev/null 2>&1; ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV commit . after2 >/dev/null 2>&1; $NV push . >/dev/null 2>&1)); cd ../c && $NV sync . >/dev/null 2>&1; cat a.txt",
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert_eq!(said.lines().next(), Some("theirs"), "{op}: A's work was taken off the ref: {said}");
  }
}

/// Seventy-fourth round: the same window, where what Git committed in it is a revert the user
/// made (`git revert HEAD`) before the restore wrote a file. Git's commit had the file as the
/// restore was to write it before the restore wrote it: it took nothing in from nv. It was put
/// back as the commit reverted has it, "a revert nobody asked for", and the next `nv commit`
/// published the change both Git's revert and the restore had taken back.
#[test]
fn beside_git_a_git_revert_made_before_a_restore_wrote_is_not_taken_for_one_that_took_in_its_files() {
  for to in ["pushed", "before-sync"] {
    let Some((root, url)) = shared_file(&format!("git-revert-mid-{to}")) else { return };
    // `pushed`: B's own commit k is gone back over and reverted. `before-sync`: A's, which the sync brought.
    let setup = if to == "pushed" {
      "echo nB > n.txt && $NV commit . nb >/dev/null && $NV push . >/dev/null && echo nK > n.txt && $NV commit . k >/dev/null"
    } else {
      "echo nB > n.txt && $NV commit . nb >/dev/null && $NV push . >/dev/null && cd ../c && $NV sync . >/dev/null && echo nK > n.txt && $NV commit . k >/dev/null && $NV push . >/dev/null && cd ../d && $NV sync . >/dev/null"
    };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && {setup} && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing NV_NO_GUARD_GOING_BACK=1 $NV restore . {to} > ../restore.out 2>&1; echo end >> ../restore.out) & ) && sleep 1 && git revert --no-edit HEAD >/dev/null && while ! grep -q '^end$' ../restore.out; do sleep 1; done && cat ../restore.out && echo n=$(cat n.txt)"
      ),
    );
    assert_eq!(code, 0, "{to}: {said}");
    assert!(said.contains("n=nB"), "{to}: Git's revert was taken back on disk: {said}");
    assert!(!said.contains("a revert nobody asked for"), "{to}: {said}");
    let (code, said) = script(
      &root,
      "cd d && $NV commit . after >/dev/null 2>&1; ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV commit . after2 >/dev/null 2>&1; $NV push . >/dev/null 2>&1)); cd ../c && $NV sync . >/dev/null 2>&1; echo n=$(cat n.txt)",
    );
    assert_eq!(code, 0, "{to}: {said}");
    assert!(said.contains("n=nB"), "{to}: the change gone back over was published again: {said}");
  }
}

/// Seventy-fifth round: the same revert, where Git's commit of it lands after the restore wrote
/// the file (`git revert -n HEAD` and a `git commit` a moment later, or a `prepare-commit-msg` hook
/// that takes its time). Git's index had the file as the restore was to write it before the
/// restore wrote it; the commit took nothing in from nv, and was taken for one that had: the file
/// was put back as the commit reverted has it, and the next push published that.
#[test]
fn beside_git_a_git_revert_committed_after_a_restore_wrote_is_not_taken_for_one_that_took_in_its_files() {
  let ways = [
    ("split", "sleep 1 && git revert -n HEAD >/dev/null && sleep 2 && git commit -qm 'revert k'"),
    (
      "hook",
      "printf '#!/bin/sh\\nsleep 2\\n' > .git/hooks/prepare-commit-msg && chmod +x .git/hooks/prepare-commit-msg && sleep 1 && git revert --no-edit HEAD >/dev/null",
    ),
  ];
  for (how, git) in ways {
    let Some((root, url)) = shared_file(&format!("git-revert-late-{how}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && for f in n s u; do echo ${{f}}B > $f.txt; done && $NV commit . nb >/dev/null && $NV push . >/dev/null && for f in n s u; do echo ${{f}}K > $f.txt; done && $NV commit . k >/dev/null && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing NV_NO_GUARD_GOING_BACK=1 $NV restore . pushed > ../restore.out 2>&1; echo end >> ../restore.out) & ) && {git} && while ! grep -q '^end$' ../restore.out; do sleep 1; done && cat ../restore.out && echo n=$(cat n.txt) s=$(cat s.txt) u=$(cat u.txt)"
      ),
    );
    assert_eq!(code, 0, "{how}: {said}");
    assert!(said.contains("n=nB s=sB u=uB"), "{how}: Git's revert was taken back on disk: {said}");
    assert!(!said.contains("a revert nobody asked for"), "{how}: {said}");
    let (code, said) = script(
      &root,
      "cd d && $NV commit . after >/dev/null 2>&1; ($NV push . >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV commit . after2 >/dev/null 2>&1; $NV push . >/dev/null 2>&1)); cd ../c && $NV sync . >/dev/null 2>&1; echo n=$(cat n.txt) s=$(cat s.txt) u=$(cat u.txt)",
    );
    assert_eq!(code, 0, "{how}: {said}");
    assert!(said.contains("n=nB s=sB u=uB"), "{how}: the change gone back over was published again: {said}");
  }
}

/// Seventy-fifth round: a `git merge --squash` that stops with conflicts, made while `nv restore
/// . pushed` was writing (it leaves no MERGE_HEAD, only SQUASH_MSG and an index with conflicts).
/// Bringing Git along to the pushed commit reset that index: the conflicts were gone from Git, the
/// files with both versions were left as they were, and the commit the user then made of the
/// squash did not have the side's changes. Git is not brought along while it holds such work.
#[test]
fn beside_git_a_squash_merge_stopped_in_a_restores_window_keeps_its_conflicts() {
  let Some((root, url)) = shared_file("squash-in-restore-window") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && for f in n u; do echo ${{f}}B > $f.txt; done && $NV commit . nb >/dev/null && $NV push . >/dev/null && git switch -q -c side && for f in n u; do echo ${{f}}S > $f.txt; done && git commit -qam side && git switch -q - && for f in n u; do echo ${{f}}K > $f.txt; done && $NV commit . k >/dev/null && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing NV_NO_GUARD_GOING_BACK=1 $NV restore . pushed > ../restore.out 2>&1; echo end >> ../restore.out) & ) && sleep 1 && {{ git merge --squash side >/dev/null 2>&1; true; }} && while ! grep -q '^end$' ../restore.out; do sleep 1; done && cat ../restore.out && echo unmerged=$(git ls-files -u | awk '{{print $4}}' | sort -u | tr '\\n' ' ')"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("unmerged=n.txt u.txt"), "Git's conflicts were taken away: {said}");
  // Nothing was cut short: what Git wrote in the window is Git's merge, left as Git left it, and
  // said as that (eighty-seventh round: said as a file Git stopped tracking).
  assert!(!said.contains("cut short"), "{said}");
  assert!(said.contains("n.txt (Git is merging it, with conflicts, since the restore looked: it is left as Git left it)"), "{said}");
  assert!(!said.contains("stopped tracking"), "{said}");
  let (code, said) = script(
    &root,
    "cd d && for f in $(git diff --name-only --diff-filter=U); do git checkout -q --theirs -- $f && git add $f; done && git commit -qm squashed && echo n=$(git show HEAD:n.txt) u=$(git show HEAD:u.txt)",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("n=nS u=uS"), "the squash commit has the side's changes: {said}");
}

/// Seventy-sixth round: a sync that had written its files and then met Git's index lock said
/// "Nothing was touched". The files are as nv has them, and Git is brought along once the lock is
/// gone; that is what is said.
#[test]
fn beside_git_a_sync_that_meets_gits_lock_after_writing_does_not_say_nothing_was_touched() {
  let Some((root, url)) = shared_file("sync-meets-lock") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo \"rc $?\" >> ../sync.out) & ) && sleep 1 && touch .git/index.lock && while ! grep -q '^rc ' ../sync.out; do sleep 1; done && cat ../sync.out && echo a=$(cat a.txt) && rm .git/index.lock && $NV commit . >/dev/null 2>&1; echo head=$(git log -1 --format=%s)"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("a=theirs"), "{said}");
  assert!(!said.contains("Nothing was touched"), "the sync wrote its files: {said}");
  assert!(said.contains("brings Git along"), "{said}");
  assert!(said.contains("head=theirs"), "Git was not brought along once the lock was gone: {said}");
}

/// Seventieth round: the same, where what Git does in the restore's window stops without moving
/// HEAD (a cherry-pick that conflicts, a `merge --no-commit`). The restore wrote its files and
/// could not bring Git along, and noted nothing: once Git's operation was concluded, the next
/// commit took the files the restore wrote for the workspace's own edit, a revert of A's work.
#[test]
fn beside_git_a_git_operation_stopped_during_before_sync_keeps_the_refs_work() {
  let ops = [
    ("git merge -q --no-ff --no-commit side >/dev/null 2>&1", "echo xR > x.txt && git add x.txt && git commit -q --no-edit"),
    ("git cherry-pick side >/dev/null 2>&1", "echo xR > x.txt && git add x.txt && GIT_EDITOR=true git cherry-pick --continue >/dev/null"),
  ];
  for (n, (op, end)) in ops.iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-stop-before-sync-{n}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && git switch -q -c side && echo s > s.txt && echo xS > x.txt && git add s.txt x.txt && git commit -q -m side && git switch -q - && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo xB > x.txt && git add x.txt && git commit -q -m b-local && $NV sync . >/dev/null 2>&1 && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing NV_NO_GUARD_GOING_BACK=1 $NV restore . before-sync > ../restore.out 2>&1; echo end >> ../restore.out) & ) && sleep 1 && {{ {op}; true; }} && while ! grep -q '^end$' ../restore.out; do sleep 1; done && cat ../restore.out && {end} && echo a=$(cat a.txt)"
      ),
    );
    assert_eq!(code, 0, "{op}: {said}");
    let (code, said) = script(
      &root,
      "cd d && $NV commit . after 2>&1; $NV push . --flatten >/dev/null 2>&1 || ($NV sync . >/dev/null 2>&1; $NV commit . after2 >/dev/null 2>&1; $NV push . --flatten >/dev/null 2>&1); cd ../c && $NV sync . >/dev/null 2>&1; echo a=$(cat a.txt)",
    );
    assert_eq!(code, 0, "{op}: {said}");
    assert!(said.contains("a=theirs"), "{op}: A's work was taken off the ref: {said}");
  }
}

/// A sync that finishes one cut short writes over a file saved in its window, renamed in, as one
/// that is not finishing does not: what it swaps out is kept, and the state named (sixty-third
/// round: the save was merged with what the ref brought, or written over, and kept whole nowhere).
#[test]
fn a_save_made_while_a_sync_cut_short_is_finished_is_kept() {
  let Some((root, url)) = shared_file("finish-sync-save") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main d >/dev/null 2>&1 && cd c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null 2>&1 && cd ../d && NV_NO_WATCH=1 NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && sleep 1 && echo SAVED > .a.tmp && mv -f .a.tmp a.txt && while ! grep -q '^end$' ../sync.out; do sleep 1; done && cat ../sync.out"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let kept = said.split("checkout <store> ").nth(1).map(|rest| rest.chars().take(64).collect::<String>()).unwrap_or_default();
  assert_eq!(kept.len(), 64, "the save was not said to be kept: {said}");
  // A state on where the workspace stood before the sync: written out elsewhere, it has the save.
  let (_, back) = script(&root, &format!("cd d && $NV checkout .nv/store {kept} ../kept 2>&1 >/dev/null; cat ../kept/a.txt"));
  assert_eq!(back.trim_end(), "SAVED", "{said}");
}

/// A file saved whole while a sync wrote, where the sync was to leave both versions of it with an
/// edit not committed: the save is the writer's, left as it is and said to be, never said to be
/// a merge the sync made (sixty-third round: the sync said it had merged the file, "0 files
/// written", and the advice to edit and commit it published the save as the settled merge, taking
/// the other writer's line off the ref).
#[test]
fn a_file_saved_while_a_sync_writes_is_not_said_to_be_merged() {
  let Some((root, url)) = shared_file("sync-save-not-merged") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && echo mine > b.txt && $NV snapshot . >/dev/null && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && sleep 1 && echo EDITOR > .b.tmp && mv -f .b.tmp b.txt && while ! grep -q '^end$' ../sync.out; do sleep 1; done && cat ../sync.out && echo files: && cat a.txt b.txt && $NV status . 2>&1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("files:\ntheirs\nEDITOR\n"), "{said}");
  assert!(said.contains("saved here while the sync wrote") && said.contains(": b.txt."), "the save was not said to be one: {said}");
  assert!(!said.contains("both sides changed the same lines of: b.txt"), "a merge the sync did not make was said: {said}");
}

/// A file nv does not track, because Git is told to leave it out, standing where the ref brings a
/// file of that name: the sync refuses and names it, before anything is written, as `git pull`
/// refuses over an untracked file it would overwrite (sixty-second round: it was merged with what
/// the ref brought, between markers, or for a binary file said to be saved while the sync wrote,
/// and `restore before-sync` then removed it).
#[test]
fn beside_git_a_sync_does_not_write_over_a_file_git_leaves_out() {
  let Some((root, url)) = shared_file("ignored-in-way") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > x.log && git add -f x.log && $NV commit . 'adds x.log' >/dev/null && $NV push . >/dev/null && cd ../d && echo '*.log' >> .git/info/exclude && echo mine > x.log && $NV sync . 2>&1; echo sync=$?; cat x.log; git log -1 --format=%s"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("x.log") && !said.contains("sync=0"), "the sync went ahead over the file: {said}");
  assert!(said.trim_end().ends_with("mine\nfirst"), "the file was written over, or something moved: {said}");
}

/// A directory Git is told to leave out, standing where the ref brings a file: the sync refuses and
/// names what is in it, before anything is written (sixty-third round: it wrote the files sorted
/// before the directory, stopped on "Is a directory", and every command after was refused as one
/// following a sync cut short until the directory was moved away).
#[test]
fn beside_git_a_sync_does_not_stop_half_way_on_a_directory_git_leaves_out() {
  let Some((root, url)) = shared_file("ignored-dir-in-way") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && echo theirs > build && git add -f build && $NV commit . 'adds build' >/dev/null && $NV push . >/dev/null && cd ../d && echo 'build/' >> .git/info/exclude && mkdir build && echo precious > build/out && $NV sync . 2>&1; echo sync=$?; cat a.txt build/out; git log -1 --format=%s; $NV check . 2>&1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("build/out") && !said.contains("sync=0"), "the sync went ahead: {said}");
  assert!(said.contains("first\nin step"), "something moved, or a sync was left cut short: {said}");
  assert!(!said.contains("theirs"), "a file was written: {said}");
}

/// Sixty-first round: a sync that found Git on another branch at its end (`git switch` made while
/// it wrote) brought that branch along to the ref's commit, where the one the sync started on
/// stayed behind. Git is left as it is, and said to be elsewhere; back on the branch, the next
/// sync brings it along.
#[test]
fn beside_git_a_branch_switched_to_during_a_sync_is_not_moved() {
  let Some((root, url)) = shared_file("switch-mid-sync") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && git rev-parse HEAD > ../before && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing $NV sync . > ../sync.out 2>&1; echo sync=$? >> ../sync.out) & ) && sleep 1 && git switch -q -c side && sleep 3 && cat ../sync.out && test $(git rev-parse side) = $(cat ../before) && echo side-kept && git switch -q main && $NV sync . 2>&1 && git log -1 --format=%s main && cat a.txt"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("side-kept"), "the branch switched to was moved: {said}");
  assert!(said.trim_end().ends_with("theirs\ntheirs"), "main was not brought along after: {said}");
}

/// A fork goes back to no state its parent recorded below what the parent pushed: that work is
/// on the ref, the parent's, and the fork's next commit would take it off unsaid (sixty-first
/// round: a mark, `~2`, the parent's id of a state, each gone back to in the fork, and the next
/// push took the parent's pushed line off the ref). The fork's own states it goes back to.
#[test]
fn a_fork_does_not_go_back_below_what_its_parent_pushed() {
  for to in ["m0", "~2"] {
    let Some((root, url)) = shared_file("fork-go-back") else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && cd p && echo p0 > p.txt && $NV snapshot . >/dev/null && $NV mark . m0 >/dev/null && echo LP >> a.txt && $NV commit . 'P adds LP' >/dev/null && $NV push . >/dev/null 2>&1 && cd .. && $NV fork p f >/dev/null && cd f && $NV restore . '{to}' 2>&1; echo restore=$?; grep -c LP a.txt; echo f1 > f.txt && $NV snapshot . >/dev/null && $NV mark . own >/dev/null && echo f2 > f.txt && $NV restore . own >/dev/null 2>&1; echo own=$?; cat f.txt"
      ),
    );
    assert_eq!(code, 0, "{to}: {said}");
    let lines: Vec<&str> = said.lines().collect();
    assert!(said.contains("restore=") && !said.contains("restore=0"), "{to}: the parent's pushed work was gone back below: {said}");
    assert_eq!(lines.get(lines.len().wrapping_sub(3)).copied(), Some("1"), "{to}: {said}");
    assert!(said.trim_end().ends_with("own=0\nf1"), "{to}: the fork's own state was not gone back to: {said}");
  }
}

/// In the safe range, a workspace whose last push was not heard back from is not forked: the push
/// may have landed, and the fork would send it again as its own (sixty-third round: the fork's
/// push said it had pushed the parent's commit, and the fork's reset below it and commit took the
/// parent's line off the ref).
#[test]
fn a_fork_in_the_safe_range_waits_for_the_parents_push_to_be_heard() {
  let Some((root, url)) = shared_file("fork-unheard") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && cd p && echo LP >> a.txt && $NV commit . X >/dev/null && (NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; true) && $NV git reset -q --hard HEAD~1 && cd .. && NV_SAFE=1 $NV fork p f 2>&1; echo fork=$?; test -e f && echo made; cd p && ($NV push . >/dev/null 2>&1; true) && cd .. && NV_SAFE=1 $NV fork p f >/dev/null 2>&1; echo again=$?"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("not heard back from") && !said.contains("fork=0") && !said.contains("made"), "{said}");
  assert!(said.contains("again=0"), "heard back from, the fork goes ahead: {said}");
}

/// In the safe range, a workspace in the middle of a merge that stopped for a person is not
/// forked (sixty-third round: the fork settled the parent's stopped merge of a branch it had not
/// pushed, and pushed the parent's commit as the fork's).
#[test]
fn a_fork_in_the_safe_range_waits_for_a_stopped_merge() {
  let Some((root, url)) = shared_file("fork-in-merge") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && cd p && $NV git switch -q -c t && echo LT > a.txt && $NV git commit -qam X && $NV git switch -q main && echo LM > a.txt && $NV commit . M >/dev/null && $NV push . >/dev/null 2>&1; $NV git merge -q t >/dev/null 2>&1; echo merge=$?; cd .. && NV_SAFE=1 $NV fork p f 2>&1; echo fork=$?; test -e f && echo made; true"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("merge=1"), "the merge did not stop: {said}");
  assert!(said.contains("middle of a merge") && !said.contains("fork=0") && !said.contains("made"), "{said}");
}

/// A commit the parent made and did not push, kept on another branch, set aside or reset away,
/// is not the fork's: gone to in the fork, it would be the work of both, and either could make
/// it again over what the other pushed since (sixty-second round: the fork went ahead, as only
/// the branch the parent was on was counted, and the fork's amend of the commit put back a line
/// the parent had removed on the ref).
#[test]
fn a_fork_does_not_take_the_parents_commits_not_pushed_for_its_own() {
  // `merge`: the fork merges the parent's branch (sixty-third round: it went ahead).
  // `mark`: the fork restores to the parent's mark of it (sixty-third round: it went ahead).
  for how in ["branch", "merge", "reset", "set-aside", "mark"] {
    let Some((root, url)) = shared_file(&format!("fork-unpushed-{how}")) else { return };
    let away = match how {
      "branch" | "merge" => {
        "$NV git switch -q -c t && echo LT >> a.txt && $NV git commit -qam X && $NV git rev-parse HEAD > ../x && $NV git switch -q main"
      }
      "reset" => "echo LT >> a.txt && $NV git commit -qam X && $NV git rev-parse HEAD > ../x && $NV git reset -q --hard HEAD~1",
      "mark" => "echo LT >> a.txt && $NV commit . X >/dev/null && $NV mark . mx >/dev/null && $NV git reset -q --hard HEAD~1",
      _ => "echo LT >> a.txt && $NV commit . X >/dev/null && $NV git rev-parse HEAD > ../x && $NV restore . pushed >/dev/null",
    };
    let go = match how {
      "branch" => "$NV git switch t",
      "merge" => "$NV git merge t",
      "mark" => "$NV restore . mx",
      _ => "$NV git reset --hard $(cat ../x)",
    };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && cd p && {away} && cd .. && NV_SAFE=1 $NV fork p f >/dev/null && cd f && {go} 2>&1; echo go=$?; grep -c LT a.txt"
      ),
    );
    assert_eq!(code, 1, "{how}: {said}");
    assert!(
      (said.contains("did not make") || said.contains("parent made before the fork")) && !said.contains("go=0"),
      "{how}: the fork took the parent's commit for its own: {said}"
    );
  }
}

/// Beside Git, an edit of a file Git is told to leave as it is (`assume-unchanged`,
/// `skip-worktree`) is one Git does not see and nv does not commit. A sync over it where the ref
/// changed the file is refused, as `git pull` refuses it; a push that lands and catches up keeps
/// Git told to leave the file, so that no later commit takes the edit in unsaid (sixtieth round:
/// the sync merged the file and Git's index lost the flag, and the next `nv commit`, made to add
/// another file, published the edit).
#[test]
fn beside_git_a_sync_over_an_edit_git_is_told_to_leave_is_refused() {
  for how in ["assume-unchanged", "skip-worktree"] {
    let Some((root, url)) = shared_file(&format!("let-be-{how}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && perl -pi -e 's/^line 10$/theirs/' shared.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && git update-index --{how} shared.txt && perl -pi -e 's/^line 2$/hidden/' shared.txt && md5sum shared.txt > ../was.md5 && $NV sync . 2>&1; echo sync=$?; md5sum -c ../was.md5 >/dev/null && echo file-kept; git ls-files -v shared.txt"
      ),
    );
    assert_eq!(code, 0, "{how}: {said}");
    assert!(said.contains("sync=2") && said.contains("shared.txt") && said.contains("file-kept"), "{how}: {said}");
    assert!(said.lines().last().is_some_and(|l| l.starts_with(if how == "skip-worktree" { "S " } else { "h " })), "{how}: {said}");
    // Too late to refuse: a push of another file lands on the newer tip and catches up. Git is
    // still told to leave the file, and the next commit does not take the edit in.
    let (code, said) = script(
      &root.join("d"),
      "echo other > other.txt && $NV commit . other >/dev/null && $NV push . >/dev/null 2>&1; git ls-files -v shared.txt; echo y > y.txt; $NV commit . y >/dev/null 2>&1; git show HEAD:shared.txt | grep -c '^hidden$'; grep -c '^hidden$' shared.txt",
    );
    let lines: Vec<&str> = said.lines().collect();
    assert!(lines.first().is_some_and(|l| l.starts_with(if how == "skip-worktree" { "S " } else { "h " })), "{how}: {said} ({code})");
    assert_eq!(lines.get(1).copied(), Some("0"), "{how}: the edit was published: {said}");
    assert_eq!(lines.get(2).copied(), Some("1"), "{how}: the edit is gone from the disk: {said}");
  }
}

/// Beside Git, `origin/<ref>` is Git's own remote's, not the server's ref: a fetch there says
/// where the ref is by the Git id its commit will have, and that Git sees it once a sync brings
/// it (dogfooding: the fetch said `origin/main` was at an nv id, and `nv git show origin/main:<path>`
/// printed another commit's file).
#[test]
fn beside_git_a_fetch_names_the_refs_tip_by_its_git_id_and_not_as_origin() {
  let Some((root, url)) = shared_file("fetch-beside-git") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo two > a.txt && $NV commit . two >/dev/null && $NV push . >/dev/null && git rev-parse --short=12 HEAD && cd ../d && $NV fetch ."
    ),
  );
  assert_eq!(code, 0, "{said}");
  let pushed = said.lines().find(|l| l.len() == 12 && l.bytes().all(|b| b.is_ascii_hexdigit())).unwrap_or("none").to_string();
  assert!(!said.contains("origin/main is at"), "{said}");
  assert!(said.contains(&format!("Git id {pushed}")) && said.contains("nv sync"), "{said}");
}

/// Beside Git, a sync that clashed over a commit of this workspace's own leaves Git on that
/// commit, without the file it held out. Settling is Git's: the file added and the commit
/// amended, as the sync says, and what lands is the one commit with the settled file. `nv commit`
/// with no message says so rather than asking for a message, and a push of the commit left empty
/// under one that settled it is refused with the way to fold them (dogfooding: `git commit -am`
/// and `nv push` put the empty commit on the ref).
#[test]
fn beside_git_a_clash_is_settled_by_amending_the_commit_it_held_the_file_out_of() {
  let Some((root, url)) = shared_file("settle-beside-git") else { return };
  // Each on a line of its own: c syncs first, so that it changes what the ref has.
  let clash = |dir: &str, line: u32| {
    format!(
      "git clone -q repo {dir} && cd {dir} && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && $NV sync . >/dev/null && perl -pi -e 's/^line {line}$/theirs {dir}/' shared.txt && $NV commit . theirs-{dir} >/dev/null && $NV push . >/dev/null && cd ../{dir} && perl -pi -e 's/^line {line}$/mine/' shared.txt && $NV git commit -qam mine-{dir} && $NV sync . 2>&1; echo sync=$?"
    )
  };
  let (code, said) =
    script(&root, &format!("git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null"));
  assert_eq!(code, 0, "{said}");

  // As the sync says: add it, and amend.
  let (_, said) = script(&root, &clash("d", 5));
  assert!(said.contains("sync=1") && said.contains("git commit --amend --no-edit"), "{said}");
  assert!(!said.contains("with no message"), "{said}");
  let head = script(&root.join("d"), "git rev-parse HEAD").1;
  let (code, said) =
    script(&root.join("d"), "perl -ni -e 'print unless /^(<<<<<<<|=======|>>>>>>>)/ || /^theirs d$/' shared.txt && $NV commit . 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("git commit --amend --no-edit") && !said.contains("needs a message"), "{said}");
  assert_eq!(script(&root.join("d"), "git rev-parse HEAD").1, head, "nothing was touched");
  // A push before the amend says the same, and nothing of a rebase Git is not in (dogfooding:
  // `git rebase --continue` was advised beside Git).
  let (code, said) = script(&root.join("d"), "$NV push . 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("git commit --amend --no-edit") && !said.contains("rebase"), "{said}");
  // The amend as said carries the `Settled:` line a commit of nv's would have (dogfooding: the
  // history beside Git did not say where two writers' work met).
  let amend = said.split('`').find(|part| part.starts_with("git commit --amend")).unwrap_or_default().to_string();
  assert!(amend.contains("--trailer 'Settled: shared.txt with "), "{said}");
  let (code, said) = script(
    &root.join("d"),
    &format!(
      "git add shared.txt && {amend} -q && $NV push . 2>&1 && git log --format=%s -3 && git show --stat --format= HEAD && git log -1 --format=%B"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("mine-d\ntheirs-d\n") && said.contains("shared.txt"), "{said}");
  assert!(said.lines().any(|l| l.starts_with("Settled: shared.txt with ")), "{said}");

  // Settled in a commit of its own instead: the push is refused, and the way to fold is said.
  let (_, said) = script(&root, &clash("e", 10));
  assert!(said.contains("sync=1"), "{said}");
  let (code, said) = script(
    &root.join("e"),
    "perl -ni -e 'print unless /^(<<<<<<<|=======|>>>>>>>)/ || /^theirs e$/' shared.txt && git commit -qam settle && $NV push . 2>&1",
  );
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("mine-e") && said.contains("git reset --soft"), "{said}");
  let fold = said.lines().find_map(|l| l.trim().strip_prefix("$ ")).unwrap_or_default().to_string();
  assert!(!fold.is_empty(), "the way to fold is a line to run: {said}");
  let (code, said) =
    script(&root.join("e"), &format!("{fold} && $NV push . 2>&1 && git log --format=%s -2 && git show --stat --format= HEAD"));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("mine-e\ntheirs-e\n") && said.contains("shared.txt"), "{said}");
}

/// A sync that clashed over edits not committed leaves no commit to complete: the sync and
/// `nv pending` say a message is needed, where they said the files went into "the last commit
/// above" when there was none, and `nv commit` then asked for a message (dogfooding).
#[test]
fn a_clash_over_edits_not_committed_says_a_message_is_needed() {
  let Some((root, url)) = shared_file("clash-uncommitted") else { return };
  let (_, said) = script(
    &root,
    &format!(
      "$NV import repo st >/dev/null && $NV checkout st HEAD c >/dev/null && $NV remote c {url} main && $NV push c >/dev/null && $NV checkout st HEAD d >/dev/null && $NV remote d {url} main && $NV sync d >/dev/null && perl -pi -e 's/^line 5$/theirs/' c/shared.txt && $NV commit c theirs >/dev/null && $NV push c >/dev/null && perl -pi -e 's/^line 5$/mine/' d/shared.txt && $NV sync d; echo sync=$?; $NV pending d"
    ),
  );
  assert!(said.contains("sync=1"), "{said}");
  assert!(said.contains("Edit them, then `nv commit <dir> <message>`"), "{said}");
  assert!(!said.contains("left out of the commit put on the ref's tip"), "{said}");
  assert!(
    said.contains("still holding both versions: shared.txt. Once they are settled, `nv commit <dir> <message>` commits them"),
    "{said}"
  );
  assert!(!said.contains("the last commit above"), "{said}");
}

/// A workspace checked out from a store is on no branch: `nv git status` says so and, as Git
/// does there, nothing of a branch it follows, and `nv git branch` lists `(no branch)` as the
/// current one (dogfooding: "Not currently on any branch." and then "Your branch is up to date
/// with 'main'", and `branch` printed nothing).
#[test]
fn a_workspace_on_no_branch_says_so_alone() {
  let Some((root, url)) = shared_file("no-branch") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "$NV import repo st >/dev/null && $NV checkout st HEAD c >/dev/null && $NV remote c {url} main >/dev/null && $NV push c >/dev/null && cd c && $NV git status && echo --- && $NV git branch"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.starts_with("Not currently on any branch.\n"), "{said}");
  assert!(!said.contains("Your branch"), "{said}");
  assert!(said.ends_with("---\n* (no branch)\n"), "{said}");
}

/// A file that quotes the markers a sync writes, as an example, is not committed by nv; the
/// refusal does not say a sync left them, and names the way out. `nv git commit` refuses it as
/// something it does not do (125, "not supported"), not in Git's words: Git commits it
/// (dogfooding: `fatal:` and 128, and "these hold both versions" of a file no sync touched).
#[test]
fn a_file_quoting_the_markers_is_refused_without_saying_a_sync_left_them() {
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("quoted-markers");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let (code, said) = script(
    &root,
    "mkdir w && cd w && $NV git init -q && echo a > a.txt && $NV git add a.txt && $NV git commit -qm one && printf 'Example:\\n<<<<<<< yours\\nmine\\n=======\\ntheirs\\n>>>>>>> theirs\\n' > doc.md && $NV commit . doc",
  );
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("doc.md") && said.contains("conflict-marker-size"), "{said}");
  assert!(!said.contains("hold both versions"), "{said}");
  let (code, said) = script(&root.join("w"), "$NV git add doc.md && $NV git commit -qm doc");
  assert_eq!(code, 125, "{said}");
  assert!(said.starts_with("nv: ") && said.contains("not supported") && said.contains("doc.md") && !said.contains("fatal:"), "{said}");
  // As Git is told: the file says its markers are longer, and those of seven are text.
  let (code, said) = script(
    &root.join("w"),
    "echo 'doc.md conflict-marker-size=9' > .gitattributes && $NV git add .gitattributes && $NV git commit -qm doc && $NV git log --format=%s -1",
  );
  assert_eq!((code, said.as_str()), (0, "doc\n"));
}

/// A file removed and not committed, whose commits clash with the ref's in the same lines: a file
/// with both versions cannot hold the removal, so the sync is refused, naming it, with nothing
/// touched (seventeenth round: the file came back with both versions, and the removal was gone).
#[test]
fn an_uncommitted_removal_of_a_file_that_clashes_is_not_undone_by_a_sync() {
  let Some((root, url)) = shared_file("uncommitted-removal") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  replace_line(&ann, "shared.txt", 2, "ann's two");
  ann.commit("ann");
  ann.push().unwrap();
  replace_line(&bob, "shared.txt", 2, "bob's two");
  bob.commit("bob");
  std::fs::remove_file(bob.dir.join("shared.txt")).unwrap();
  let head = bob.ws.head;
  let refused = bob.sync().unwrap_err();
  assert!(refused.contains("shared.txt") && refused.contains("not committed") && refused.contains("Nothing was touched"), "{refused}");
  assert!(bob.read("shared.txt").is_none(), "the removal stands");
  assert_eq!(Workspace::open(&bob.dir).unwrap().base, head, "nothing moved");
}

/// A push that landed and whose catching up was refused (an edit not committed that cannot be
/// merged with what the ref took): the workspace still stands where it last saw the ref, the push
/// is known to have been heard, and once the edit is out of the way a sync finds the push its own
/// (seventeenth round: the workspace forgot the ref, `restore pushed` was refused, the next push
/// said it had gone unheard, and a sync took the push for someone else's).
#[test]
fn a_push_whose_catching_up_was_refused_leaves_the_workspace_where_it_stood() {
  let Some((root, url)) = shared_file("push-catch-up-refused") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("b.bin", "\0one");
  ann.commit("ann adds b.bin");
  ann.push().unwrap();
  bob.sync().unwrap();
  ann.write("b.bin", "\0two");
  ann.commit("ann changes b.bin");
  ann.push().unwrap();
  bob.write("x.txt", "bob\n");
  bob.commit("bob adds x.txt");
  bob.write("b.bin", "\0three");
  let (pushed, seq) = (bob.ws.pushed, bob.ws.seq);
  let refused = bob.push().unwrap_err();
  assert!(refused.contains("the push landed") && refused.contains("b.bin"), "{refused}");
  let ws = Workspace::open(&bob.dir).unwrap();
  assert_eq!((ws.pushed, ws.seq), (pushed, seq), "where it stood on the ref");
  assert!(workspace::unheard_push(&ws).is_none(), "the push was heard back from");
  bob.ws = ws;
  bob.write("b.bin", "\0two");
  bob.sync().unwrap();
  assert_eq!(history(&mut bob).iter().filter(|m| *m == "bob adds x.txt").count(), 1, "{:?}", history(&mut bob));
  assert_eq!(bob.read("x.txt").as_deref(), Some("bob\n"));
}

/// A push that landed and whose catching up was refused (an uncommitted removal of a file the ref
/// had edited): the commit that landed is not listed as unpushed, `restore pushed` does not set it
/// aside, and once the path is what the ref has and committed, the next push catches up first and
/// lands (twenty-fourth round: `nv pending` listed the landed commit, and that push was refused
/// for the workspace's own file).
#[test]
fn a_push_whose_catching_up_was_refused_knows_its_commit_landed() {
  let Some((root, url)) = shared_file("push-landed-apart") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("c.txt", "1\n2\n3\n");
  ann.commit("ann adds c.txt");
  ann.push().unwrap();
  bob.sync().unwrap();
  ann.write("c.txt", "1\nA\n3\n");
  ann.commit("ann changes c.txt");
  ann.push().unwrap();
  bob.write("mine.txt", "mine\n");
  let mine = bob.commit("bob adds mine.txt");
  std::fs::remove_file(bob.dir.join("c.txt")).unwrap();
  let refused = bob.push().unwrap_err();
  assert!(refused.contains("the push landed") && refused.contains("c.txt"), "{refused}");
  bob.ws = Workspace::open(&bob.dir).unwrap();
  let unpushed: Vec<Id> = workspace::pending(&mut bob.store, &bob.ws).unwrap().into_iter().map(|(id, _)| id).collect();
  assert!(!unpushed.contains(&mine), "the commit that landed is not unpushed");
  assert_eq!(workspace::state_named(&mut bob.store, &bob.ws, "pushed").unwrap(), mine, "set aside to, not set aside");
  bob.write("c.txt", "1\nA\n3\n");
  bob.commit("bob takes the ref's c.txt");
  bob.push().unwrap();
  assert!(workspace::pending(&mut bob.store, &bob.ws).unwrap().is_empty());
  assert_eq!(history(&mut bob).iter().filter(|m| *m == "bob adds mine.txt").count(), 1, "{:?}", history(&mut bob));
  assert_eq!(bob.read("c.txt").as_deref(), Some("1\nA\n3\n"));
}

/// The same push, and the other way its refusal offers: the work set aside keeps the commit that
/// landed, and the sync after it finds it on the ref (twenty-fifth round: set aside past it, the
/// workspace's file went from the disk until a sync brought it back as someone else's).
#[test]
fn setting_aside_after_a_push_that_landed_keeps_what_landed() {
  let Some((root, url)) = shared_file("push-landed-aside") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("c.txt", "1\n2\n3\n");
  ann.commit("ann adds c.txt");
  ann.push().unwrap();
  bob.sync().unwrap();
  ann.write("c.txt", "1\nA\n3\n");
  ann.commit("ann changes c.txt");
  ann.push().unwrap();
  bob.write("mine.txt", "mine\n");
  let mine = bob.commit("bob adds mine.txt");
  std::fs::remove_file(bob.dir.join("c.txt")).unwrap();
  assert!(bob.push().unwrap_err().contains("the push landed"));
  bob.ws = Workspace::open(&bob.dir).unwrap();
  workspace::set_aside(&mut bob.store, &mut bob.ws, AUTHOR, Look::Everywhere).unwrap();
  assert_eq!(bob.ws.base, Some(mine));
  assert_eq!(bob.read("mine.txt").as_deref(), Some("mine\n"), "what landed stays on disk");
  bob.sync().unwrap();
  assert!(workspace::pending(&mut bob.store, &bob.ws).unwrap().is_empty());
  assert_eq!(history(&mut bob).iter().filter(|m| *m == "bob adds mine.txt").count(), 1, "{:?}", history(&mut bob));
  assert_eq!(bob.read("c.txt").as_deref(), Some("1\nA\n3\n"));
}

/// A file held out of a commit of the workspace's own and one whose edit was never committed,
/// both with both versions after a sync: `nv pending` says the second stays a change not
/// committed, and `nv commit` with the first settled to the ref's version says the commit stands
/// as it is (twenty-fourth round: both were said to go into the commit, and the commit said what
/// was held out of it "was committed apart, as" its own id, where nothing was committed).
#[test]
fn settling_says_what_goes_into_a_commit_and_what_stays_uncommitted() {
  let Some((root, url)) = shared_file("settle-says") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "$NV git init -q -b main a && printf '1\\n2\\n3\\n4\\n5\\n6\\n' > a/s.txt && cp a/s.txt a/t.txt && $NV commit a init >/dev/null && $NV remote a {url} main >/dev/null && $NV push a >/dev/null \
       && $NV clone {url} main b >/dev/null \
       && perl -pi -e 's/^2$/A/' a/s.txt && perl -pi -e 's/^2$/A/' a/t.txt && $NV commit a a1 >/dev/null && $NV push a >/dev/null \
       && perl -pi -e 's/^2$/B/' b/s.txt && echo o > b/o.txt && $NV commit b b1 >/dev/null && perl -pi -e 's/^2$/B/' b/t.txt \
       && {{ $NV sync b >/dev/null 2>&1; true; }} && echo @pending && $NV pending b \
       && printf '1\\nA\\n3\\n4\\n5\\n6\\n' > b/s.txt && printf '1\\nB and A\\n3\\n4\\n5\\n6\\n' > b/t.txt \
       && echo @commit && $NV commit b && echo @status && $NV status b"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let pending = said.split("@pending").nth(1).and_then(|rest| rest.split("@commit").next()).unwrap_or_default();
  assert!(pending.contains("t.txt") && pending.contains("not committed"), "t.txt stays uncommitted: {pending}");
  assert!(!pending.lines().any(|line| line.contains("t.txt") && line.contains("they go into")), "{pending}");
  let commit = said.split("@commit").nth(1).and_then(|rest| rest.split("@status").next()).unwrap_or_default();
  assert!(!commit.contains("committed apart"), "nothing was committed apart: {commit}");
  assert!(commit.contains("b1") && commit.contains("t.txt"), "{commit}");
  assert!(said.split("@status").nth(1).unwrap_or_default().contains("M t.txt"), "{said}");
}

/// The commit that completes a stop, killed before the workspace names it or once it has: the
/// next `nv commit` completes the stopped commit, under its message and with what it was settled
/// against, and nothing is pushed empty (seventeenth round: the notes of the stop were removed
/// first, and a kill forgot it).
#[test]
fn a_killed_commit_that_completes_a_stop_does_not_forget_the_stop() {
  for point in ["commit-made", "commit-named"] {
    let Some((root, url)) = shared_file(&format!("settle-killed-{point}")) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "$NV git init -q -b main w && printf '1\\n2\\n3\\n' > w/f && $NV commit w init >/dev/null && $NV remote w {url} main >/dev/null && $NV push w >/dev/null && $NV clone {url} main o >/dev/null \
         && printf '1\\nO\\n3\\n' > o/f && $NV commit o other >/dev/null && $NV push o >/dev/null \
         && printf '1\\nW\\n3\\n' > w/f && $NV commit w mine >/dev/null && $NV sync w >/dev/null 2>&1; printf '1\\nWO\\n3\\n' > w/f \
         && NV_DIE_AT={point} $NV commit w >/dev/null 2>&1; $NV commit w >/dev/null 2>&1; $NV push w >/dev/null && cd w && $NV git log --format='@%s%n%b' | grep -v '^$'"
      ),
    );
    assert_eq!(code, 0, "{point}: {said}");
    let lines: Vec<&str> = said.lines().collect();
    assert!(
      lines.first() == Some(&"@mine") && lines.get(1).is_some_and(|l| l.starts_with("Settled: f with ")),
      "{point}: the stopped commit, completed, is the last: {said}"
    );
    assert_eq!(lines.iter().filter(|l| l.starts_with('@')).copied().collect::<Vec<_>>(), ["@mine", "@other", "@init"], "{point}: {said}");
  }
}

/// A sync that brought nothing is the last sync: undoing the last sync then takes back nothing,
/// and not the sync before it (seventeenth round: `before-sync` took back what the sync before
/// had brought, and the edit made since went to `before-undo`).
#[test]
fn undoing_a_sync_that_brought_nothing_takes_back_nothing() {
  let Some((root, url)) = shared_file("before-sync-noop") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("one.txt", "one\n");
  ann.commit("a: one");
  ann.push().unwrap();
  bob.sync().unwrap();
  bob.write("from-bob.txt", "b\n");
  bob.commit("b: a file");
  bob.push().unwrap();
  ann.sync().unwrap();
  ann.write("one.txt", "one\nedited\n");
  let nothing = ann.sync().unwrap();
  assert_eq!(nothing.commits, 0);
  let _ = workspace::restore_before_sync(&mut ann.store, &mut ann.ws, AUTHOR, Look::Everywhere);
  assert_eq!(ann.read("from-bob.txt").as_deref(), Some("b\n"), "what the sync before brought is kept");
  assert_eq!(ann.read("one.txt").as_deref(), Some("one\nedited\n"), "and the edit made since");
}

/// DA3 (round 17): a workspace made by `nv checkout` and then pointed at a ref with `nv remote`
/// said "no branch", where a clone of the same ref is on it. Put on the ref's branch when that
/// branch is where the workspace stands, or is not there yet; left where it is otherwise.
#[test]
fn a_workspace_pointed_at_a_ref_is_on_its_branch_where_it_stands_there() {
  let Some((root, url)) = shared_file("pointed-on-branch") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let mut bob = Peer::new(&root, "bob", &[], &url);
  bob.write("start", "s\n");
  bob.commit("start");
  bob.push().unwrap();
  let run = |script: &str| sh(&root, &format!("NV={nv}; {script}"));
  // The way the server's own refusal names for history imported from Git.
  let first = run("git -C repo rev-parse HEAD");
  run("$NV import repo st >/dev/null && $NV checkout st main d >/dev/null");
  assert_eq!(run("cd d && $NV git branch"), "* (no branch)\n");
  run(&format!("$NV remote d {url} main >/dev/null && $NV sync d >/dev/null"));
  assert_eq!(
    run("cd d && $NV git branch && $NV git status | head -1 && $NV git log --format=%s main"),
    "* main\nOn branch main\nstart\nfirst\n"
  );
  // On another commit than the store's `main`: not put on it, which would move the branch.
  run(&format!("$NV checkout st {} e >/dev/null && $NV remote e {url} main >/dev/null", first.trim()));
  assert_eq!(run("cd e && $NV git branch | head -1"), "* (no branch)\n");
}

/// Round 18: a clone killed while it wrote its files left a workspace whose status said `nv sync`
/// finishes it, and whose sync asked the server where a workspace with no commit stands, was told
/// the ref does not reach it, and could neither finish the clone nor commit nor push.
#[test]
fn a_clone_killed_while_it_writes_is_finished_by_a_sync() {
  let Some((root, url)) = shared_file("clone-killed") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| sh(&root, &format!("NV={nv}; URL={url}; {script}"));
  run(
    "$NV git init -q -b main a && mkdir a/d && for i in 1 2 3 4 5; do echo $i > a/d/f$i; done && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null",
  );
  for point in ["arrive-noted", "arrive-written", "arrive-head"] {
    let dir = format!("c-{point}");
    run(&format!("NV_DIE_AT={point} $NV clone $URL main {dir} >/dev/null 2>&1 || true"));
    run(&format!("$NV sync {dir} >/dev/null"));
    assert_eq!(run(&format!("$NV status {dir} 2>&1 | grep -v '^looked at' || true")), "", "{point}");
    assert_eq!(run(&format!("cat {dir}/d/f3")), "3\n", "{point}");
    run(&format!("echo {point} > {dir}/{point} && $NV commit {dir} {point} >/dev/null && $NV push {dir} >/dev/null"));
  }
  assert_eq!(run("$NV sync a >/dev/null && ls a | tr '\\n' ' '"), "arrive-head arrive-noted arrive-written d ");
}

/// Round 18: files a sync held out of a commit, settled and committed under a message of their own,
/// left the note of the settling behind: a commit given no message then said it completed the
/// commit they were held out of, under its message, and changed nothing.
#[test]
fn a_settling_committed_apart_is_not_completed_again() {
  let Some((root, url)) = shared_file("settled-apart") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| sh(&root, &format!("NV={nv}; URL={url}; {script}"));
  run(
    "$NV git init -q -b main a && printf 'l1\\nl2\\nl3\\n' > a/f && echo g > a/g && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null",
  );
  run("$NV clone $URL main b >/dev/null && perl -pi -e 's/l2/A2/' a/f && $NV commit a 'a edits' >/dev/null && $NV push a >/dev/null");
  run("perl -pi -e 's/l2/B2/' b/f && echo h >> b/g && $NV commit b 'b edits' >/dev/null && ($NV sync b >/dev/null 2>&1 || true)");
  run("printf 'l1\\nA2\\nB2\\nl3\\n' > b/f && $NV commit b 'settled with a message' >/dev/null");
  let said = run("$NV commit b");
  assert!(said.starts_with("nothing to commit: what the sync held out of b edits was committed apart, as "), "{said}");
  run("$NV push b >/dev/null");
  assert_eq!(run("cd b && $NV git log --format=%s"), "settled with a message\nb edits\na edits\ninit\n");
}

/// Round 72 (states, H): after the settling was committed apart, the file edited again and a
/// commit given no message took the note of the settling for one still to do: it put the edit into
/// the commit held out of, and the commit made apart back on top, so that the head had the file as
/// settled, the disk as edited, `status` said nothing, and the push published the settled version.
#[test]
fn an_edit_after_a_settling_committed_apart_is_not_folded_under_it() {
  let Some((root, url)) = shared_file("settled-apart-edit") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| sh(&root, &format!("NV={nv}; URL={url}; {script}"));
  run(
    "$NV git init -q -b main a && printf 'l1\\nl2\\nl3\\n' > a/f && echo g > a/g && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null",
  );
  run("$NV clone $URL main b >/dev/null && perl -pi -e 's/l2/A2/' a/f && $NV commit a 'a edits' >/dev/null && $NV push a >/dev/null");
  run("perl -pi -e 's/l2/B2/' b/f && echo h >> b/g && $NV commit b 'b edits' >/dev/null && ($NV sync b >/dev/null 2>&1 || true)");
  run("printf 'l1\\nA2\\nB2\\nl3\\n' > b/f && $NV commit b 'settled with a message' >/dev/null");
  run("echo later > b/f && ($NV commit b >/dev/null 2>&1 || true) && ($NV commit b 'later' >/dev/null 2>&1 || true)");
  assert_eq!(run("cd b && $NV git show HEAD:f"), "later\n");
  assert_eq!(run("$NV status b 2>&1 | grep -v '^looked at' || true"), "");
  assert_eq!(run("cd b && $NV git show 'HEAD~1:f'"), "l1\nA2\nB2\nl3\n");
  run("$NV push b >/dev/null && $NV sync a >/dev/null");
  assert_eq!(run("cat a/f"), "later\n");
}

/// Round 18: the server checked a commit's changes in the order they come, which is the order of
/// their paths. A rename only in case towards capitals sets `README` before it removes `readme`,
/// and was refused for a `readme` the same commit removes; and a directory made a file (`a` set,
/// `a/y` removed) lost the spelling `a`, so that `A` landed beside it.
#[test]
fn the_server_takes_a_commits_removals_before_its_spellings() {
  let Some((root, url)) = shared_file("fold-order") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| sh(&root, &format!("NV={nv}; URL={url}; {script}"));
  run(
    "$NV git init -q -b main a && echo r > a/readme && mkdir -p a/lib a/d && echo l > a/lib/x && echo y > a/d/y && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null",
  );
  run("$NV clone $URL main b >/dev/null");
  run("mv a/readme a/README && mv a/lib a/Lib && $NV commit a 'in capitals' >/dev/null && $NV push a >/dev/null");
  run("rm -r a/d && echo file > a/d && $NV commit a 'a file' >/dev/null && $NV push a >/dev/null");
  // Another writer names the file with a capital: refused where it is committed (twenty-third
  // round; the server refused it after the push before), and the file is kept.
  run("$NV sync b >/dev/null && echo other > b/D");
  let refused = sh(&root, &format!("{nv} commit b 'other D' 2>&1 || echo refused"));
  assert!(refused.contains("`D` and `d`") && refused.ends_with("refused\n"), "{refused}");
  assert_eq!(run("cat b/D"), "other\n");
  run(&format!("rm -rf c && {nv} clone $URL main c >/dev/null"));
  assert_eq!(run("ls c | tr '\\n' ' '"), "Lib README d ");
}

/// Round 18: an `nv.toml` pushed by one writer ran its commands in every other writer's
/// workspace: on their next commit (`[message]`, the conditions), and with `auto = true` on a sync
/// alone. What arrives from a server is held until the writer has read it and said so.
#[test]
fn commands_of_an_nv_toml_that_arrived_run_only_once_trusted() {
  let Some((root, url)) = shared_file("toml-arrived") else { return };
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| sh(&root, &format!("NV={nv}; URL={url}; {script}"));
  run(
    "$NV git init -q -b main a && echo a > a/f && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null",
  );
  run("$NV clone $URL main b >/dev/null && echo b > b/g && $NV commit b 'b works' >/dev/null");
  run(
    "printf 'auto = true\\n[checks.x]\\nrun = \"touch ../ran-x-$(basename $PWD)\"\\n[message]\\nrun = \"touch ../ran-message-$(basename $PWD); echo said\"\\n' > a/nv.toml && $NV commit a conditions >/dev/null && $NV push a >/dev/null",
  );
  // Arrived by a sync: nothing of it runs, and what would have run it says why.
  let synced = run("$NV sync b 2>&1");
  assert!(synced.contains("nv trust"), "{synced}");
  run("echo more >> b/g");
  let refused = run("$NV commit b 2>&1 || echo refused");
  assert!(refused.contains("came from") && refused.contains("nv trust b") && refused.ends_with("refused\n"), "{refused}");
  assert_eq!(run("$NV checkpoint b 2>&1 >/dev/null | grep -c 'nv trust' || true"), "1\n");
  // Arrived by a clone, the same.
  let cloned = run("$NV clone $URL main c 2>&1");
  assert!(cloned.contains("nv trust"), "{cloned}");
  run("echo c > c/h");
  assert!(run("$NV commit c 2>&1 || echo refused").ends_with("refused\n"));
  // Only where it was written, in `a`.
  assert_eq!(run("ls ran-*-[bc] 2>/dev/null || true"), "");
  // Read and trusted, it runs.
  let trusted = run("$NV trust b");
  assert!(trusted.contains("touch ../ran-x") && trusted.contains("touch ../ran-message"), "{trusted}");
  assert_eq!(run("$NV commit b >/dev/null && ls ran-message-b"), "ran-message-b\n");
  // A workspace's own nv.toml, written there, needs no trust.
  assert_eq!(run("($NV checkpoint a >/dev/null 2>&1 || true) && ls ran-x-a"), "ran-x-a\n");
}

/// Round 20: a sync that makes a directory a file, killed after the directory's files were
/// removed and before the file was written, was finished with nothing written, and the file
/// another writer pushed became this workspace's removal, published by its next push. Killed
/// after the file was written, every path under it was unreadable, and the sync was never
/// finished.
#[test]
fn a_sync_killed_while_a_directory_becomes_a_file_is_finished_by_the_next() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for point in ["arrive-removed", "arrive-written"] {
    let (_root, run) = two_writers(&format!("dir-made-file-{point}"));
    assert_eq!(run("w1", "mkdir d && echo x > d/x && echo y > d/y && $NV git add d && $NV git commit -qm d && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
    assert_eq!(run("w1", "rm -r d && echo file > d && $NV commit . 'd a file' >/dev/null && $NV push . >/dev/null").0, 0);
    run("w2", &format!("NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; true"));
    let (code, said) = run("w2", "$NV sync . 2>&1");
    assert_eq!(code, 0, "{point}: {said}");
    assert_eq!(run("w2", "cat d").1.trim(), "file", "{point}");
    let (_, status) = run("w2", "$NV status . 2>&1");
    assert!(!status.contains("D d") && !status.contains("not yet published"), "{point}: {status}");
    assert_eq!(run("w2", "echo more >> a.txt && $NV commit . more >/dev/null && $NV push . >/dev/null").0, 0, "{point}");
    assert_eq!(run("w1", "$NV sync . >/dev/null && cat d").1.trim(), "file", "{point}: the file stays on the ref");
  }
}

#[test]
fn two_writers_add_names_that_differ_only_in_case() {
  // Twenty-second round: the limitations said both land; the server refuses the second. What
  // the second writer is told, and how it goes on.
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-case");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main . && echo x > x && git add -A && git commit -q -m first");
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/remote-case-{unique}", server.trim_end_matches('/'));
  let mut ann = Peer::new(&root, "ann", &[], &url);
  let mut bob = Peer::new(&root, "bob", &[], &url);
  ann.write("README", "ann\n");
  ann.commit("ann: README");
  ann.push().unwrap();
  bob.write("readme", "bob\n");
  bob.commit("bob: readme");
  // Refused as a change to a path the ref changed since, under another spelling (eighty-seventh
  // round: whether the tip still has `README` or not), and the way on is a sync.
  let refused = bob.push().unwrap_err();
  assert!(refused.contains("readme") && refused.contains("nv sync"), "{refused}");
  // Catching up does not make of the two a commit no server takes: it is refused as a clash,
  // and says the way on (it made one, and with it every later push was refused, for good).
  let synced = bob.sync().unwrap_err();
  assert!(synced.contains("readme") && synced.contains("README") && synced.contains("nv restore <dir> pushed"), "{synced}");
  assert_eq!(bob.read("readme").as_deref(), Some("bob\n"), "nothing was touched");
  // Asked by its name as the directory lists it: on a file system that folds case, reading
  // `README` would open `readme`.
  let names: Vec<String> =
    std::fs::read_dir(&bob.dir).unwrap().map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
  assert!(names.contains(&"readme".to_string()) && !names.contains(&"README".to_string()), "{names:?}");
  // The way it says: the work set aside, the ref taken in, the change made again under another name.
  workspace::set_aside(&mut bob.store, &mut bob.ws, AUTHOR, Look::Everywhere).unwrap();
  bob.sync().unwrap();
  assert_eq!(bob.read("README").as_deref(), Some("ann\n"));
  bob.write("readme.bob", "bob\n");
  bob.commit("bob: readme.bob");
  bob.push().unwrap();
  // A rename only in case of one's own is no clash: the old spelling goes as the new one comes.
  ann.sync().unwrap();
  std::fs::rename(ann.dir.join("readme.bob"), ann.dir.join("README.BOB")).unwrap();
  ann.commit("ann: README.BOB");
  bob.write("x", "bob\n");
  bob.commit("bob: x");
  bob.push().unwrap();
  ann.sync().unwrap();
  ann.push().unwrap();
}

/// Twenty-second round (many writers): a `restore pushed` killed while a sync left a file with
/// both versions. `sync` and `push` then advised `nv commit <dir>` or `nv restore <dir>
/// before-sync`, both refused until the restore is finished: an agent following the advice went
/// round for ever. What is refused names the command that is not.
#[test]
fn after_a_setting_aside_cut_short_every_refusal_names_what_finishes_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("aside-cut-advice");
  assert_eq!(run("w2", "perl -pi -e 's/^2$/theirs/' a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w1", "perl -pi -e 's/^2$/mine/' a.txt && $NV commit . mine >/dev/null && echo edit >> b.txt").0, 0);
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 1, "both versions");
  assert_eq!(run("w1", "NV_DIE_AT=restore-written $NV restore . pushed >/dev/null 2>&1; echo $?").1, "137\n");
  for command in ["sync", "push"] {
    let (code, said) = run("w1", &format!("$NV {command} ."));
    assert_ne!(code, 0, "{command}: {said}");
    assert!(said.contains("nv restore <dir> pushed"), "{command}: {said}");
    assert!(!said.contains("`nv commit <dir>`") && !said.contains("before-sync"), "{command}: {said}");
  }
  assert_eq!(run("w1", "$NV restore . pushed >/dev/null").0, 0);
  assert_eq!(run("w1", "$NV sync . >/dev/null && sed -n 2p a.txt").1, "theirs\n");
}

/// Twenty-second round (many writers): of three commits not pushed, the middle one made a change
/// the ref already had. The sync put the other two on the tip and dropped it, message and all,
/// without a word; alone, it was said to be dropped.
#[test]
fn a_commit_dropped_among_others_is_said_to_be_dropped() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("drop-among");
  assert_eq!(run("w2", "rm b.txt && $NV commit . 'b goes' >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(
    run(
      "w1",
      "perl -pi -e 's/^1$/one/' a.txt && $NV commit . a1 >/dev/null && rm b.txt && $NV commit . adel >/dev/null && echo h > h.txt && $NV commit . a3 >/dev/null"
    )
    .0,
    0
  );
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("1 commits made here and not yet pushed are dropped"), "{said}");
  let (_, pending) = run("w1", "$NV pending .");
  assert!(pending.contains("a1") && pending.contains("a3") && !pending.contains("adel"), "{pending}");
}

/// A commit of this workspace's that the server merged by union is still this workspace's, by
/// the rules the commits have, whatever the rules on disk say since (twenty-third round: with
/// `.gitattributes` changed and not committed, the push's catch-up took the commit as landed by
/// someone else, held its file out of a copy of it, and `nv commit` with no message published it
/// a second time, with the edit not committed in it).
#[test]
fn a_commit_merged_on_the_server_is_ones_own_whatever_the_rules_on_disk_say() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-union-rules-on-disk");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/union-rules-on-disk-{unique}", server.trim_end_matches('/'));
  let (code, said) = script(
    &root,
    &format!(
      r##"
      $NV git init -q -b main a && printf 'a\nb\nc\n' > a/u.log && echo '*.log merge=union' > a/.gitattributes
      $NV commit a init >/dev/null && $NV remote a {url} main >/dev/null && $NV push a >/dev/null 2>&1 &&
      $NV clone {url} main b >/dev/null 2>&1 &&
      printf 'a\nb\nc\nA\n' > a/u.log && $NV commit a A >/dev/null && $NV push a >/dev/null 2>&1 &&
      printf 'a\nb\nc\nB\n' > b/u.log && $NV commit b B >/dev/null &&
      printf 'B2\n' >> b/u.log && echo 'other' > b/.gitattributes && $NV mark b before-push >/dev/null
      "##
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (_, said) = script(&root, "$NV push b");
  assert!(said.contains("merged on the server (merge=union): u.log"), "{said}");
  // The commit landed; nothing of it is held out, and nothing of it is pending.
  assert!(!said.contains("left out of the commit"), "{said}");
  let (code, pending) = script(&root, "$NV pending b");
  assert_eq!(code, 0, "{pending}");
  assert!(!pending.contains(" B "), "the commit that landed is not pending again: {pending}");
  // The markers came with the push: no sync is left to undo, and the refusal of a second push
  // does not offer one (twenty-third round: it offered `before-sync`, which then said there was
  // no catching-up to undo).
  let (code, said) = script(&root, "$NV push b");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("u.log") && !said.contains("before-sync"), "{said}");
  let (code, said) = script(&root, "$NV restore b before-push");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("nv checkout") && !said.contains("before-sync"), "{said}");
  // What was not committed stays not committed: settled, it is an edit on top, and `nv commit`
  // with no message does not make it a second `B`.
  std::fs::write(root.join("b/u.log"), "a\nb\nc\nB\nB2\nA\n").unwrap();
  let (code, said) = script(&root, "$NV commit b");
  assert_ne!(code, 0, "nothing to complete, and no message: {said}");
  let (_, log) = script(&root, "cd b && $NV git log --format=%s");
  assert_eq!(log.lines().filter(|l| *l == "B").count(), 1, "{log}");
}

/// A workspace and its fork share the commits made before the fork: the second of them to push
/// lands what is its own on what the first pushed, as a push of commits the ref has lands
/// (twenty-third round: refused, its own commit taken for a change of someone else's to the same
/// file, until it synced).
#[test]
fn a_push_of_commits_a_fork_pushed_first_lands_the_rest() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-fork-shared");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/fork-shared-{unique}", server.trim_end_matches('/'));
  let (code, said) = script(
    &root,
    &format!(
      r##"
      $NV git init -q -b main a && echo x > a/a.txt && $NV commit a init >/dev/null && $NV remote a {url} main >/dev/null && $NV push a >/dev/null 2>&1 &&
      $NV clone {url} main b >/dev/null 2>&1 &&
      echo b > b/b.txt && $NV commit b B >/dev/null && $NV fork b f >/dev/null &&
      echo f > f/f.txt && $NV commit f F >/dev/null &&
      echo b2 > b/b2.txt && $NV commit b B2 >/dev/null &&
      $NV push f
      "##
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root, "$NV push b");
  assert_eq!(code, 0, "{said}");
  let (code, pending) = script(&root, "$NV pending b");
  assert_eq!(code, 0, "{pending}");
  assert!(pending.contains("nothing committed here that is not pushed"), "{pending}");
  let (_, log) = script(&root, "cd b && $NV git log --format=%s");
  assert_eq!(log.lines().collect::<Vec<_>>(), ["B2", "F", "B", "init"], "{log}");
  // The fork catches up with it as with anyone's.
  let (code, said) = script(&root, "$NV sync f && cat f/b2.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("b2\n"), "{said}");
}

/// A workspace pointed at its ref under another address asks where it stands; a push that then
/// has nothing to send keeps what it found (twenty-third round: it said there was nothing to
/// push, and `nv pending` went on listing the whole history as not pushed).
#[test]
fn a_push_with_nothing_to_send_keeps_where_it_found_the_workspace_stands() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let server = server.trim_end_matches('/').to_string();
  let Some(other) = server.contains("localhost").then(|| server.replace("localhost", "127.0.0.1")) else {
    eprintln!("NV_SERVER is not on localhost: no second address to point at");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-repoint");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let repo = format!("t/repoint-{unique}");
  let (code, said) = script(
    &root,
    &format!(
      "$NV git init -q -b main a && echo x > a/a.txt && $NV commit a init >/dev/null && $NV remote a {server}/{repo} main >/dev/null && $NV push a >/dev/null 2>&1 &&
       $NV clone {server}/{repo} main b >/dev/null 2>&1 && $NV remote b {other}/{repo} main >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  // It has a ref; it has not asked where it stands on it.
  let (_, pending) = script(&root, "$NV pending b");
  assert!(pending.contains("not yet asked") && !pending.contains("no ref"), "{pending}");
  let (code, said) = script(&root, "$NV push b");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("nothing to push"), "{said}");
  let (code, pending) = script(&root, "$NV pending b");
  assert_eq!(code, 0, "{pending}");
  assert!(pending.starts_with("nothing committed here that is not pushed"), "{pending}");
}

/// Settling gives each commit that changed a settled file its own version, and the commit the
/// files were held out of the settled one; a commit whose parent already has that version
/// changes nothing there, and does not say it does (twenty-third round: C2, which never touched
/// x.txt, listed `M x.txt` once C1 had x.txt as settled, and the server would take C2 for a
/// writer of x.txt).
#[test]
fn a_settled_file_is_not_a_change_of_a_commit_whose_parent_has_it_already() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-settle-noop");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/settle-noop-{unique}", server.trim_end_matches('/'));
  let (code, said) = script(
    &root,
    &format!(
      r##"
      $NV git init -q -b main a && for f in x y z; do printf '1\n2\n3\n' > a/$f.txt; done && $NV commit a init >/dev/null &&
      $NV remote a {url} main >/dev/null && $NV push a >/dev/null 2>&1 && $NV clone {url} main b >/dev/null 2>&1 &&
      sed -i.o 's/^1$/B1/' b/x.txt && rm b/x.txt.o && $NV commit b C1 >/dev/null &&
      sed -i.o 's/^1$/B1/' b/y.txt && sed -i.o 's/^1$/B1/' b/z.txt && rm b/*.o && $NV commit b C2 >/dev/null &&
      sed -i.o 's/^1$/A1/' a/x.txt a/z.txt && rm a/*.o && $NV commit a A >/dev/null && $NV push a >/dev/null 2>&1 &&
      {{ $NV sync b >/dev/null 2>&1; test $? = 1; }} &&
      printf 'B1\nA1\n2\n3\n' > b/x.txt && printf 'B1\nA1\n2\n3\n' > b/z.txt && $NV commit b >/dev/null
      "##
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, pending) = script(&root, "$NV pending b");
  assert_eq!(code, 0, "{pending}");
  let c2 = &pending[pending.find(" C2 ").expect("C2 is pending")..];
  assert!(c2.contains("y.txt") && c2.contains("z.txt") && !c2.contains("x.txt"), "{pending}");
}

/// Twenty-fourth round: a mark made while a sync's markers were unsettled, restored after the
/// settling had completed the commit: the workspace went back onto the commit the file was held
/// out of, with the markers on disk again, and the push went ahead. The ref had the commit without
/// its change to the file. A file the restore puts back with both versions is unsettled again,
/// and nothing moves until it is settled.
#[test]
fn a_restore_that_puts_both_versions_back_holds_the_push() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-mark-unsettled");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/mark-unsettled-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main a && printf '1\\n2\\n3\\n4\\n5\\n6\\n' > a/s.txt && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null \
     && $NV clone $URL main b >/dev/null \
     && perl -pi -e 's/^2$/A/' a/s.txt && $NV commit a a1 >/dev/null && $NV push a >/dev/null \
     && perl -pi -e 's/^2$/B/' b/s.txt && echo new > b/other.txt && $NV commit b b1 >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV sync b");
  assert_eq!(code, 1, "{said}");
  let (code, said) = run("$NV mark b m >/dev/null && printf '1\\nA and B\\n3\\n4\\n5\\n6\\n' > b/s.txt && $NV commit b");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV restore b m");
  assert_eq!(code, 0, "{said}");
  assert!(run("cat b/s.txt").1.contains("<<<<<<<"), "the mark had the markers");
  let (code, said) = run("$NV push b");
  assert_ne!(code, 0, "a push went ahead with both versions on disk: {said}");
  assert!(said.contains("both versions"), "{said}");
  // Settled again and committed, the change to the file is published with the rest.
  let (code, said) = run("printf '1\\nA and B\\n3\\n4\\n5\\n6\\n' > b/s.txt && $NV commit b 'b1 settled' >/dev/null && $NV push b");
  assert_eq!(code, 0, "{said}");
  let (_, said) = run("$NV sync a >/dev/null && cat a/s.txt a/other.txt");
  assert_eq!(said, "1\nA and B\n3\n4\n5\n6\nnew\n");
}

/// Fifty-third round: the same, where the clash was with uncommitted work, so that the mark stands
/// on the commit the workspace stands on after the settling. The restore put the markers back as
/// uncommitted changes, and the next sync went ahead, merging the marker lines as text and leaving
/// markers within markers.
#[test]
fn a_restore_that_puts_both_versions_back_on_the_same_commit_holds_the_sync() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-mark-unsettled-uncommitted");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/mark-unsettled-u-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main a && printf 'h\\n' > a/f && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null \
     && $NV clone $URL main b >/dev/null && printf 'h\\nb1\\n' > b/f && $NV commit b b1 >/dev/null && $NV push b >/dev/null \
     && printf 'h\\na1\\n' > a/f",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV sync a");
  assert_eq!(code, 1, "{said}");
  let (code, said) = run(
    "$NV mark a m >/dev/null && printf 'h\\na1\\nb1\\n' > a/f && $NV commit a settle >/dev/null && $NV push a >/dev/null && $NV restore a m",
  );
  assert_eq!(code, 0, "{said}");
  assert!(run("cat a/f").1.contains("<<<<<<<"), "the mark had the markers");
  let (code, said) =
    run("printf 'h\\na1\\nb1\\nb2\\n' > b/f && $NV sync b >/dev/null && $NV commit b b2 >/dev/null && $NV push b >/dev/null");
  assert_eq!(code, 0, "{said}");
  let before = run("cat a/f").1;
  for verb in ["sync", "push"] {
    let (code, said) = run(&format!("$NV {verb} a"));
    assert_ne!(code, 0, "a {verb} went ahead with both versions on disk: {said}");
    assert!(said.contains("both versions"), "{verb}: {said}");
    assert_eq!(run("cat a/f").1, before, "{verb} changed the file");
  }
  // Settled, it goes.
  let (code, said) = run("printf 'h\\na1\\nb1\\n' > a/f && $NV sync a >/dev/null && cat a/f");
  assert_eq!((code, said.as_str()), (0, "h\na1\nb1\nb2\n"), "{said}");
}

/// Fifty-third round: a commit not pushed by the workspace that made it was published by a
/// checkout of the same store. `restore pushed` took it for the workspace's own unpublished work
/// and set it aside, and the next sync brought it back as somebody else's change that clashed
/// with the workspace's newer work. What the ref has of the workspace's own line is asked for
/// first, and only what it does not have is set aside.
#[test]
fn restore_pushed_keeps_what_another_workspace_on_the_store_published() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-pushed-by-a-checkout");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/pushed-by-a-checkout-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main a && printf 'h\\nx\\n' > a/f && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null \
     && printf 'h\\n' > a/f && $NV commit a 'remove x' >/dev/null && printf 'h\\nmine\\n' > a/f && $NV commit a 'add mine' >/dev/null \
     && $NV checkout a/.nv/store heads/main b >/dev/null && cd b && $NV git reset -q --hard HEAD~1 && cd .. && $NV remote b $URL main >/dev/null && $NV push b",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV restore a pushed");
  assert_eq!(code, 0, "{said}");
  // `remove x` is on the ref: kept. `add mine` is not: set aside.
  assert_eq!(run("cat a/f").1, "h\n", "{said}");
  assert!(said.contains("set aside"), "{said}");
  let (code, said) = run("echo y >> a/f && $NV commit a 'add y' >/dev/null && $NV sync a && $NV push a >/dev/null && cat a/f");
  assert_eq!(code, 0, "the sync took the workspace's own commit for another's: {said}");
  assert!(!said.contains("<<<<<<<") && said.ends_with("h\ny\n"), "{said}");
}

/// A review of the pull request: the restore of a state with both versions in a file noted them
/// as unsettled only once it had returned, after its own note was gone. Killed between, nothing
/// said they were to be settled, and the push went out without the file. They are noted inside
/// the restore, before its note goes.
#[test]
fn a_restore_killed_as_it_ends_holds_the_push_for_both_versions() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-mark-unsettled-killed");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/mark-unsettled-killed-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main a && printf '1\\n2\\n3\\n4\\n5\\n6\\n' > a/s.txt && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null \
     && $NV clone $URL main b >/dev/null \
     && perl -pi -e 's/^2$/A/' a/s.txt && $NV commit a a1 >/dev/null && $NV push a >/dev/null \
     && perl -pi -e 's/^2$/B/' b/s.txt && echo new > b/other.txt && $NV commit b b1 >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV sync b");
  assert_eq!(code, 1, "{said}");
  let (code, said) = run("$NV mark b m >/dev/null && printf '1\\nA and B\\n3\\n4\\n5\\n6\\n' > b/s.txt && $NV commit b");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("NV_DIE_AT=restore-done $NV restore b m");
  assert_eq!(code, 137, "the restore is killed where it was meant to be: {said}");
  assert!(run("cat b/s.txt").1.contains("<<<<<<<"), "the mark had the markers");
  let (code, said) = run("$NV push b");
  assert_ne!(code, 0, "a push went ahead with both versions on disk: {said}");
  assert!(said.contains("both versions"), "{said}");
  // Settled again and committed, the change to the file is published with the rest.
  let (code, said) = run("printf '1\\nA and B\\n3\\n4\\n5\\n6\\n' > b/s.txt && $NV commit b 'b1 settled' >/dev/null && $NV push b");
  assert_eq!(code, 0, "{said}");
  let (_, said) = run("$NV sync a >/dev/null && cat a/s.txt a/other.txt");
  assert_eq!(said, "1\nA and B\n3\n4\n5\n6\nnew\n");
}

/// Twenty-fourth round: a push that landed and was killed while it caught up with the ref
/// (`arrive-head`) left its note of a push not heard back from for good: the next push said there
/// was nothing to push and kept it, and every push and `restore pushed` after it was refused for
/// it. Heard back from when it is sent again, it is forgotten.
#[test]
fn a_push_killed_while_it_caught_up_is_heard_back_from_by_the_next() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-stale-pushing");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/stale-pushing-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main a && printf '1\\n2\\n3\\n' > a/s.txt && echo t > a/t.txt && $NV commit a init >/dev/null && $NV remote a $URL main >/dev/null && $NV push a >/dev/null \
     && $NV clone $URL main b >/dev/null && echo A > a/x.txt && $NV commit a a1 >/dev/null && $NV push a >/dev/null \
     && echo B > b/y.txt && $NV commit b b1 >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("NV_DIE_AT=arrive-head $NV push b");
  assert_ne!(code, 0, "{said}");
  let (code, said) = run("$NV push b");
  assert_eq!(code, 0, "{said}");
  assert!(!root.join("b/.nv/pushing").exists(), "the note of a push heard back from stayed: {said}");
  let (code, said) = run("echo C > b/z.txt && $NV commit b b2 >/dev/null && $NV restore b pushed");
  assert_eq!(code, 0, "{said}");
  assert!(!root.join("b/z.txt").exists(), "b2 is set aside");
  let (_, said) = run("$NV sync a >/dev/null && ls a");
  assert_eq!(said, "s.txt\nt.txt\nx.txt\ny.txt\n");
}

/// Found by the twenty-fifth round (a random tester of many writers): a push that added `d/z.txt`
/// landed unheard, and another writer then made `d` a file. The sync took the ref's changes from
/// the point before the push, which never had `d/z.txt`, so its removal was no change of theirs:
/// the file, this workspace's own and committed, was "in the way and not nv's to remove", and
/// every sync and push after said so. What the ref did after a workspace's own commits landed is
/// taken from what those commits left.
#[test]
fn a_directory_made_a_file_after_a_push_that_landed_unheard_is_taken_in() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("unheard-dir-file");
  assert_eq!(run("w1", "mkdir d && echo q > d/q.txt && $NV commit . q >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && echo z > d/z.txt && $NV commit . z >/dev/null").0, 0);
  // Killed where the push was sent and its answer not yet heard: nothing after that point ran.
  assert_eq!(run("w2", "NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1").0, 137, "the push is killed where it was meant to be");
  assert!(root.join("w2/.nv/pushing").exists(), "killed before it heard");
  assert_eq!(
    run(
      "w1",
      "$NV sync . >/dev/null && test -f d/z.txt && rm -r d && echo file > d && $NV commit . file >/dev/null && $NV push . >/dev/null"
    )
    .0,
    0
  );
  let (code, said) = run("w2", "$NV sync . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "cat d").1, "file\n");
  assert_eq!(run("w2", "$NV status . 2>&1 | grep -c 'cut short'; true").1.trim(), "0");
  let (code, said) = run("w2", "echo more >> a.txt && $NV commit . more >/dev/null && $NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
}

/// The same, the sync killed once it has noted its arrival and before it removed `d/z.txt`, and
/// the file edited then: the arrival is finished from what was noted, the edit kept, and each
/// removal is made once (a review of the pull request: the directory's removal and the file's
/// were both listed, and finishing the arrival made a commit of the edit with the path twice in
/// it, which nothing decodes).
#[test]
fn a_directory_made_a_file_arriving_after_a_kill_and_an_edit_lists_each_removal_once() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unheard-dir-file-killed");
  assert_eq!(run("w1", "mkdir d && echo q > d/q.txt && $NV commit . q >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && echo z > d/z.txt && $NV commit . z >/dev/null").0, 0);
  // Killed where the push was sent and its answer not yet heard: nothing after that point ran.
  assert_eq!(run("w2", "NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1").0, 137, "the push is killed where it was meant to be");
  assert_eq!(
    run(
      "w1",
      "$NV sync . >/dev/null && test -f d/z.txt && rm -r d && echo file > d && $NV commit . file >/dev/null && $NV push . >/dev/null"
    )
    .0,
    0
  );
  run("w2", "NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; true");
  run("w2", "test -f d/z.txt && echo edited-late >> d/z.txt; true");
  let (code, said) = run("w2", "$NV sync . 2>&1");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV status . 2>&1; $NV pending . 2>&1");
  assert!(!said.contains("cut short"), "{code}: {said}");
  // The edit stands where it was made, and the file the ref has there is not written over it: a
  // difference not committed, both of them.
  assert_eq!(run("w2", "cat d/z.txt").1, "z\nedited-late\n");
  assert!(run("w2", "$NV status . 2>&1").1.starts_with("D d\nA d/z.txt\n"));
}

/// The other way about (a review of the pull request): the ref makes the file `d` a directory,
/// the sync is killed before it removed `d`, and `d` is edited then. The edit stands; the
/// directory's file is not written where it would go.
#[test]
fn a_file_made_a_directory_arriving_after_a_kill_and_an_edit_keeps_the_edit() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("file-made-dir-killed");
  assert_eq!(run("w1", "echo d > d && $NV commit . d >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && test -f d").0, 0);
  assert_eq!(run("w1", "rm d && mkdir d && echo x > d/x.txt && $NV commit . dir >/dev/null && $NV push . >/dev/null").0, 0);
  run("w2", "NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; true");
  assert_eq!(run("w2", "test -f d && echo edited-late >> d").0, 0);
  let (code, said) = run("w2", "$NV sync . 2>&1");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV status . 2>&1; $NV pending . 2>&1");
  assert!(!said.contains("cut short"), "{code}: {said}");
  assert_eq!(run("w2", "cat d").1, "d\nedited-late\n");
  assert!(run("w2", "$NV status . 2>&1").1.starts_with("A d\nD d/x.txt\n"));
}

/// Found by the twenty-fifth round (a random tester of many writers): a push the server put on a
/// newer tip landed unheard; the ref then made `b.txt` binary, and this writer edited it. The
/// sync a push does first found the push on the ref, and stopped at `b.txt`; it named
/// `restore pushed`, which was refused because the push "may have landed", though it had been
/// found. Found by a sync, a push is known to have landed even where the sync goes no further,
/// and what is set aside is only what came after it.
#[test]
fn a_push_found_landed_by_a_sync_that_stopped_lets_the_work_be_set_aside() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("unheard-unmergeable");
  assert_eq!(run("w1", "echo x2 >> a.txt && $NV commit . w1-x >/dev/null").0, 0);
  assert_eq!(run("w2", "echo c > c.txt && $NV commit . c >/dev/null && $NV push . >/dev/null").0, 0);
  // Killed where the push was sent and its answer not yet heard: nothing after that point ran.
  assert_eq!(run("w1", "NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1").0, 137, "the push is killed where it was meant to be");
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it heard");
  assert_eq!(
    run("w2", "$NV sync . >/dev/null && printf '\\0\\1binary' > b.txt && $NV commit . binary >/dev/null && $NV push . >/dev/null").0,
    0
  );
  assert_eq!(run("w1", "echo 'b by w1' >> b.txt && $NV commit . w1-b >/dev/null").0, 0);
  let (code, said) = run("w1", "$NV push .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("restore <dir> pushed"), "{said}");
  let (code, said) = run("w1", "$NV restore . pushed");
  assert_eq!(code, 0, "{said}");
  let kept = said.split_whitespace().find(|w| w.len() >= 12 && w.chars().all(|c| c.is_ascii_hexdigit())).map(str::to_string);
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  // The commit that landed is on the ref and on disk; the one after it is kept, and only it.
  let (code, said) = run("w1", "tail -1 a.txt && cat c.txt && printf '\\0\\1binary' | cmp - b.txt && echo binary as sent");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said.lines().collect::<Vec<_>>(), ["x2", "c", "binary as sent"], "{said}");
  let kept = kept.expect(&said);
  let (_, shown) = run("w1", &format!("rm -rf ../kept && $NV checkout .nv/store {kept} ../kept >/dev/null && cat ../kept/b.txt"));
  assert!(shown.contains("b by w1"), "{shown}");
  assert_eq!(run("w2", "$NV sync . >/dev/null && $NV git log --format=%s | grep -c w1-x").1.trim(), "1");
}

/// Found by the twenty-fifth round (a random tester of many writers): a workspace pointed again
/// at its ref under another address (`127.0.0.1` for `localhost`) asks where it stands, and
/// pushes and syncs; but what it found was not kept where the command stopped at a file that
/// cannot be merged, so `restore pushed`, which that sync names, said the workspace had never
/// pushed or synced, and `nv pending` listed the ref's own commit. What a workspace finds of
/// where it stands is kept as soon as it is found.
#[test]
fn a_workspace_pointed_again_at_its_ref_keeps_where_it_found_it_stands() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("readdressed");
  // A ref started by nv, and a clone of it: one that stands where the ref was, made at no
  // commit of its own.
  let made = "U=\"$(sed -n 's/^remote //p' .nv/workspace)-0\" && cd .. && $NV git init -q -b main w0 && echo one > w0/b.txt \
    && $NV commit w0 init >/dev/null && $NV remote w0 \"$U\" main >/dev/null && $NV push w0 >/dev/null && $NV clone \"$U\" main w3";
  let (code, said) = run("w1", made);
  assert_eq!(code, 0, "{said}");
  let again = "$NV remote . \"$(sed -n 's/^remote //p' .nv/workspace | sed 's#//localhost:#//127.0.0.1:#')\" main >/dev/null";
  assert_eq!(run("w3", again).0, 0);
  assert_eq!(run("w0", "echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w3", "rm b.txt && $NV commit . removed >/dev/null").0, 0);
  let (code, said) = run("w3", "$NV sync .");
  assert_eq!(code, 2, "{said}");
  let (code, said) = run("w3", "$NV pending .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("removed") && !said.contains(" init ") && !said.contains("not yet asked"), "{said}");
  let (code, said) = run("w3", "$NV restore . pushed");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w3", "$NV sync . && cat b.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("theirs\n"), "{said}");
}

/// Found by the twenty-fifth round (a random tester of many writers): a sync killed before it
/// wrote a file the ref made binary, and the writer then edited that file. The sync that finishes
/// the arrival took the edit for the writer's, as it is, and then found it could not be merged
/// with what arrives: it refused, as a sync begun now does, though half of it was written, and
/// `commit` and `restore` were refused for the sync cut short. Nothing could move again. What
/// cannot be merged stands as the writer's, on top of what arrives, as a removal does, and is said.
#[test]
fn a_file_edited_after_a_killed_sync_that_cannot_be_merged_stands_on_top() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("killed-unmergeable");
  assert_eq!(
    run("w1", "echo W1 >> a.txt && printf '\\0\\1binary' > b.txt && $NV commit . binary >/dev/null && $NV push . >/dev/null").0,
    0
  );
  run("w2", "NV_DIE_AT=arrive-removed $NV sync . >/dev/null 2>&1; true");
  assert!(run("w2", "$NV status . 2>&1").1.contains("cut short"));
  assert_eq!(run("w2", "cat b.txt").1, "x\n", "the kill came after b.txt was written");
  assert_eq!(run("w2", "echo w2 >> b.txt").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("b.txt"), "{said}");
  assert_eq!(run("w2", "cat b.txt").1, "x\nw2\n");
  assert_eq!(run("w2", "tail -1 a.txt").1, "W1\n");
  assert_eq!(run("w2", "$NV status . 2>/dev/null | grep b.txt").1, "M b.txt\n");
  let (code, said) = run("w2", "$NV commit . mine && $NV push .");
  assert_eq!(code, 0, "{said}");
}

#[test]
fn a_publish_with_work_not_committed_and_nothing_to_push_does_not_say_it_is_done() {
  // The twenty-seventh round: with no conditions to commit, `nv publish` said "nothing to publish"
  // and exited 0 while an edit, and then two notes, waited unpublished.
  let Some((root, url)) = shared_file("publish-uncommitted") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("a.txt", "one\nann\n");
  ann.commit("start");
  ann.push().unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  // Signed as someone: the tests read no Git configuration of the user's.
  let nv = || {
    let mut command = Command::new(nv);
    for (name, value) in [("NAME", "ann"), ("EMAIL", "ann@example.com")] {
      command.env(format!("GIT_AUTHOR_{name}"), value).env(format!("GIT_COMMITTER_{name}"), value);
    }
    command
  };
  let dir = ann.dir.to_str().unwrap().to_string();
  let dir = dir.as_str();
  ann.write("a.txt", "one\nann, edited\n");
  for step in ["edited", "noted"] {
    if step == "noted" {
      assert!(common::bounded(nv().args(["note", dir, "ann: the edit"])).status.success());
    }
    let out = common::bounded(nv().args(["publish", dir]));
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(1), "{step}: {said}");
    assert!(said.contains("not committed") && said.contains("nv commit"), "{step}: {said}");
  }
  // Committed, it is published.
  let out = common::bounded(nv().args(["commit", dir, "ann: the edit"]));
  assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
  let out = common::bounded(nv().args(["publish", dir]));
  assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn a_settling_that_joins_two_commits_says_so() {
  // The twenty-seventh round: a commit whose own version of the settled file did not merge clean
  // was made one with the next, and the settling said only that it completed the next.
  let Some((root, url)) = shared_file("settle-joins") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("a.txt", "one\nann\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  replace_line(&bob, "shared.txt", 1, "b first");
  bob.commit("B first");
  replace_line(&bob, "shared.txt", 1, "b second");
  bob.commit("B second");
  bob.write("other.txt", "other\n");
  bob.commit("B third");
  replace_line(&ann, "shared.txt", 1, "ann's one");
  ann.commit("A");
  ann.push().unwrap();
  assert_eq!(bob.sync().unwrap().conflicts, vec!["shared.txt".to_string()]);
  replace_line(&bob, "shared.txt", 1, "ann's one, b second");
  let text = bob.read("shared.txt").unwrap();
  let kept: String = text
    .lines()
    .filter(|l| !l.starts_with("<<<<<<<") && !l.starts_with("=======") && !l.starts_with(">>>>>>>") && !l.starts_with("|||||||"))
    .map(|l| format!("{l}\n"))
    .collect();
  bob.write("shared.txt", &kept);
  let nv = env!("CARGO_BIN_EXE_nv");
  let out = common::bounded(Command::new(nv).args(["commit", bob.dir.to_str().unwrap()]));
  let said = String::from_utf8_lossy(&out.stdout).into_owned();
  assert!(out.status.success(), "{said}{}", String::from_utf8_lossy(&out.stderr));
  bob.ws = Workspace::open(&bob.dir).unwrap();
  let chain = workspace::pending(&mut bob.store, &bob.ws).unwrap();
  let subjects: Vec<String> =
    chain.iter().map(|(_, c)| String::from_utf8_lossy(&c.rest).split_once("\n\n").unwrap().1.lines().next().unwrap().to_string()).collect();
  if subjects.len() < 3 {
    assert!(said.contains("joined with the commit before it") && said.contains("B first; B second"), "{subjects:?}\n{said}");
  } else {
    assert!(!said.contains("joined"), "{subjects:?}\n{said}");
  }
}

#[test]
fn a_commit_whose_own_version_does_not_merge_clean_keeps_it_by_joining_the_next() {
  // The forty-ninth round: a commit that changed the settled file and another file, whose own
  // version of the settled file did not merge clean, was left with the ref's version of it, under
  // its message: pushed, it said it changed the file and did not, and its version was on no commit
  // of the ref. As the sync says, such a commit is one with the next, under the lines of both.
  let Some((root, url)) = shared_file("settle-joins-whole") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("a.txt", "one\nann\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  replace_line(&bob, "shared.txt", 1, "b first");
  bob.write("other.txt", "other\n");
  bob.commit("B first");
  replace_line(&bob, "shared.txt", 1, "b second");
  bob.commit("B second");
  replace_line(&ann, "shared.txt", 1, "ann's one");
  ann.commit("A");
  ann.push().unwrap();
  assert_eq!(bob.sync().unwrap().conflicts, vec!["shared.txt".to_string()]);
  let text = bob.read("shared.txt").unwrap();
  let kept: String = text
    .lines()
    .filter(|l| !l.starts_with("<<<<<<<") && !l.starts_with("=======") && !l.starts_with(">>>>>>>") && !l.starts_with("|||||||"))
    .map(|l| format!("{l}\n"))
    .collect();
  bob.write("shared.txt", &kept);
  let nv = env!("CARGO_BIN_EXE_nv");
  let out = common::bounded(Command::new(nv).args(["commit", bob.dir.to_str().unwrap()]));
  let said = String::from_utf8_lossy(&out.stdout).into_owned();
  assert!(out.status.success(), "{said}{}", String::from_utf8_lossy(&out.stderr));
  bob.ws = Workspace::open(&bob.dir).unwrap();
  let chain = workspace::pending(&mut bob.store, &bob.ws).unwrap();
  // Every commit that says it changed shared.txt has its own version of it: "b first" is in the
  // one under "B first", or that one is joined with "B second".
  for (id, c) in &chain {
    let subject = String::from_utf8_lossy(&c.rest).split_once("\n\n").unwrap().1.lines().next().unwrap().to_string();
    let root = newvcs::commit::root_of(&mut bob.store, id).unwrap().unwrap();
    let entry = newvcs::manifest::lookup(&mut bob.store, root, b"shared.txt").unwrap().unwrap();
    let held = String::from_utf8_lossy(&bob.store.get(&entry.id).unwrap().unwrap()).into_owned();
    if subject == "B first" {
      assert!(held.contains("b first"), "\"B first\" holds no version of its own:\n{held}\n{said}");
    }
  }
  let subjects: Vec<String> =
    chain.iter().map(|(_, c)| String::from_utf8_lossy(&c.rest).split_once("\n\n").unwrap().1.lines().next().unwrap().to_string()).collect();
  if subjects.len() == 1 {
    assert!(subjects[0].contains("B first; B second") && said.contains("joined with the commit before it"), "{subjects:?}\n{said}");
    let (id, _) = &chain[0];
    let root = newvcs::commit::root_of(&mut bob.store, id).unwrap().unwrap();
    assert!(newvcs::manifest::lookup(&mut bob.store, root, b"other.txt").unwrap().is_some(), "the joined commit keeps other.txt");
  }
}

#[test]
fn a_joined_commit_holds_only_what_differs_from_its_parent() {
  // Fiftieth round: the first of two commits joined by a settling added a file the second
  // removed; the joined commit said it removed a file its parent never had, the server refused
  // every push of it, and nothing said a way on.
  let Some((root, url)) = shared_file("settle-joins-net") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("f.txt", "i1\ni2\ni3\ni4\ni5\ni6\n");
  ann.commit("base");
  ann.push().unwrap();
  bob.sync().unwrap();
  replace_line(&ann, "f.txt", 4, "A4");
  ann.commit("A");
  ann.push().unwrap();
  bob.write("x.txt", "X\n");
  replace_line(&bob, "f.txt", 4, "B4");
  bob.commit("C1");
  std::fs::remove_file(bob.dir.join("x.txt")).unwrap();
  replace_line(&bob, "f.txt", 4, "C4");
  bob.commit("C2");
  assert_eq!(bob.sync().unwrap().conflicts, vec!["f.txt".to_string()]);
  let kept: String = bob
    .read("f.txt")
    .unwrap()
    .lines()
    .filter(|l| !l.starts_with("<<<<<<<") && !l.starts_with("=======") && !l.starts_with(">>>>>>>") && !l.starts_with("|||||||"))
    .map(|l| format!("{l}\n"))
    .collect();
  bob.write("f.txt", &kept);
  let nv = env!("CARGO_BIN_EXE_nv");
  let out = common::bounded(Command::new(nv).args(["commit", bob.dir.to_str().unwrap()]));
  assert!(out.status.success(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
  bob.ws = Workspace::open(&bob.dir).unwrap();
  for (_, c) in workspace::pending(&mut bob.store, &bob.ws).unwrap() {
    assert!(c.changes.iter().all(|(path, _)| path != b"x.txt"), "a commit names x.txt, which neither it nor its parent has");
  }
  bob.push().unwrap();
}

#[test]
fn a_commit_joined_for_a_settled_file_is_joined_up_to_the_commit_the_settling_completes() {
  // Fifty-first round: c1 changed g, c2 only f, c3 g again; the ref changed g. c1's own g did not
  // merge clean, and it was joined with c2 alone, which held only f: c1's line of g went out under
  // c3's message, and nv said it had joined them.
  let Some((root, url)) = shared_file("settle-joins-through") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("f.txt", "x\n");
  ann.write("g.txt", "a\nb\nc\n");
  ann.commit("base");
  ann.push().unwrap();
  bob.sync().unwrap();
  bob.write("g.txt", "a\nB1\nc\n");
  bob.commit("c1");
  bob.write("f.txt", "X\n");
  bob.commit("c2");
  bob.write("g.txt", "a\nB1\nC3\n");
  bob.commit("c3");
  ann.write("g.txt", "a\nA\nc\n");
  ann.commit("r1");
  ann.push().unwrap();
  assert_eq!(bob.sync().unwrap().conflicts, vec!["g.txt".to_string()]);
  bob.write("g.txt", "a\nB1\nA\nC3\n");
  let nv = env!("CARGO_BIN_EXE_nv");
  let out = common::bounded(Command::new(nv).args(["commit", bob.dir.to_str().unwrap()]));
  let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
  assert!(out.status.success(), "{said}");
  bob.ws = Workspace::open(&bob.dir).unwrap();
  // The first commit that has B1 in g is one under c1's message.
  let mut first_with = None;
  for (id, c) in workspace::pending(&mut bob.store, &bob.ws).unwrap() {
    let subject = String::from_utf8_lossy(&c.rest).split_once("\n\n").unwrap().1.lines().next().unwrap().to_string();
    let root = newvcs::commit::root_of(&mut bob.store, &id).unwrap().unwrap();
    let entry = newvcs::manifest::lookup(&mut bob.store, root, b"g.txt").unwrap().unwrap();
    let held = String::from_utf8_lossy(&bob.store.get(&entry.id).unwrap().unwrap()).into_owned();
    if first_with.is_none() && held.contains("B1") {
      first_with = Some(subject);
    }
  }
  let first_with = first_with.unwrap_or_default();
  assert!(first_with.split("; ").any(|s| s == "c1"), "B1 first under \"{first_with}\"\n{said}");
  bob.push().unwrap();
}

#[test]
fn a_commit_with_one_settled_file_clean_and_one_not_is_joined_all_the_same() {
  // Fiftieth round: C0 changed f.txt and h.txt, both settled. Its own f.txt merged clean and its
  // h.txt did not; the clean one cleared what the other had said, and C0 was published with the
  // ref's f.txt under its own message, its first line only in a later commit.
  let Some((root, url)) = shared_file("settle-joins-any") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("f.txt", "i0\ni1\ni2\ni3\ni4\ni5\ni6\ni7\n");
  ann.write("h.txt", "h0\nh1\nh2\nh3\nh4\nh5\nh6\nh7\n");
  ann.write("g.txt", "g\n");
  ann.commit("base");
  ann.push().unwrap();
  bob.sync().unwrap();
  ann.write("f.txt", "i0\ni1\ni2\ni3\ni4\ni5\nA1\ni7\n");
  ann.write("h.txt", "h0\nh1\nh2\nh3\nh4\nA2\nh5\nh6\nh7\n");
  ann.commit("A");
  ann.push().unwrap();
  bob.write("f.txt", "B3\ni1\ni2\ni3\ni4\ni5\ni6\ni7\n");
  bob.write("h.txt", "h0\nh1\nh2\nh3\nh4\nB4\nh6\nh7\n");
  bob.write("g.txt", "g\nc0\n");
  bob.commit("C0");
  bob.write("f.txt", "B3\ni1\ni2\nB5\ni4\ni5\ni6\ni7\n");
  bob.write("g.txt", "g\nc0\nc1\n");
  bob.commit("C1");
  bob.write("f.txt", "B3\ni1\ni2\nB5\ni4\ni5\ni6\n");
  bob.write("g.txt", "g\nc0\nc1\nc2\n");
  bob.commit("C2");
  let mut clashed = bob.sync().unwrap().conflicts;
  clashed.sort();
  assert_eq!(clashed, vec!["f.txt".to_string(), "h.txt".to_string()]);
  bob.write("f.txt", "B3\ni1\ni2\nB5\ni4\ni5\ni6\nA1\ni7\n");
  bob.write("h.txt", "h0\nh1\nh2\nh3\nh4\nB4\nA2\nh5\nh6\nh7\n");
  let nv = env!("CARGO_BIN_EXE_nv");
  let out = common::bounded(Command::new(nv).args(["commit", bob.dir.to_str().unwrap()]));
  let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
  assert!(out.status.success(), "{said}");
  bob.ws = Workspace::open(&bob.dir).unwrap();
  // Every commit under C0's message holds C0's own first line of f.txt.
  for (id, c) in workspace::pending(&mut bob.store, &bob.ws).unwrap() {
    let subject = String::from_utf8_lossy(&c.rest).split_once("\n\n").unwrap().1.lines().next().unwrap().to_string();
    if subject.split("; ").any(|s| s == "C0") {
      let root = newvcs::commit::root_of(&mut bob.store, &id).unwrap().unwrap();
      let entry = newvcs::manifest::lookup(&mut bob.store, root, b"f.txt").unwrap().unwrap();
      let held = String::from_utf8_lossy(&bob.store.get(&entry.id).unwrap().unwrap()).into_owned();
      assert!(held.starts_with("B3\n"), "\"{subject}\" holds no version of its own of f.txt:\n{held}\n{said}");
    }
  }
  bob.push().unwrap();
}

#[test]
fn a_sync_refused_over_a_file_the_ref_moved_says_where_it_went() {
  // The twenty-seventh round's dogfooding: a file renamed on the ref and edited here was refused as
  // "cannot be merged as text", and "make those paths what the ref has" did not say that the ref
  // has no file there, so that taking its side drops the edit. A move to one name is followed
  // since mizchi/newvcs#93; a file the ref put under two names is not one move, and is refused.
  let Some((root, url)) = shared_file("moved-edited") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("notes.txt", "one\ntwo\nthree\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  std::fs::remove_file(ann.dir.join("notes.txt")).unwrap();
  ann.write("docs/notes.txt", "one\ntwo\nthree\n");
  ann.write("old/notes.txt", "one\ntwo\nthree\n");
  ann.commit("move notes");
  ann.push().unwrap();
  bob.write("notes.txt", "one\ntwo, bob's\nthree\n");
  let why = bob.sync().unwrap_err();
  assert!(why.contains("cannot be merged as text: notes.txt"), "{why}");
  assert!(why.contains("The ref removed notes.txt (moved to docs/notes.txt, old/notes.txt)"), "{why}");
  assert!(why.contains("drops the edit"), "{why}");
}

/// The subject line and the paths of each commit this workspace has not pushed, oldest first.
fn pending_said(peer: &mut Peer) -> Vec<(String, Vec<String>)> {
  let chain = workspace::pending(&mut peer.store, &peer.ws).unwrap();
  chain
    .iter()
    .map(|(_, c)| {
      let said = String::from_utf8_lossy(&c.rest).into_owned();
      let subject = said.split_once("\n\n").map(|(_, m)| m.lines().next().unwrap_or_default().to_string()).unwrap_or_default();
      (subject, c.changes.iter().map(|(p, _)| String::from_utf8_lossy(p).into_owned()).collect())
    })
    .collect()
}

const WRAP: &str = "import textwrap\n\n\ndef wrap(s, width):\n    return textwrap.wrap(s, width)\n";
const WRAP_EXPLAINED: &str =
  "import textwrap\n\n\n# Wrap at width, never past it.\ndef wrap(s, width):\n    return textwrap.wrap(s, width)\n";

/// Two writers on a small package; bob has two commits not pushed, one of `pkg/util.py` and then
/// one of `pkg/_textwrap.py`.
fn package_with_two_commits_unpushed(name: &str) -> Option<(Peer, Peer)> {
  let (root, url) = shared_file(name)?;
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("pkg/_textwrap.py", WRAP);
  ann.write("pkg/__init__.py", "from ._textwrap import wrap\n");
  ann.write("pkg/util.py", "def util():\n    return 1\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  bob.write("pkg/util.py", "def util():\n    return 2\n");
  bob.commit("Make util return 2");
  bob.write("pkg/_textwrap.py", WRAP_EXPLAINED);
  bob.commit("Explain wrap");
  Some((ann, bob))
}

#[test]
fn an_edit_of_a_file_the_ref_moved_goes_to_where_it_moved() {
  // mizchi/newvcs#93: a file renamed on the ref and edited in a commit here was refused as "cannot
  // be merged as text", after a refused push had said the sync would merge; the way on that the
  // refusal named folded an unrelated commit into one whose message named an edit not in it.
  // Git's rebase carries the edit to the new name, and so does a sync.
  let Some((mut ann, mut bob)) = package_with_two_commits_unpushed("moved-carried") else { return };
  std::fs::remove_file(ann.dir.join("pkg/_textwrap.py")).unwrap();
  ann.write("pkg/_wrap.py", WRAP);
  ann.write("pkg/__init__.py", "from ._wrap import wrap\n");
  ann.commit("Rename _textwrap to _wrap");
  ann.push().unwrap();
  let why = bob.push().unwrap_err();
  assert!(why.contains("the push was refused") && !why.contains("merges them with yours;"), "{why}");
  let done = bob.sync().unwrap();
  assert_eq!((done.folded, done.superseded), (0, 0), "{done:?}");
  assert_eq!(bob.read("pkg/_wrap.py").as_deref(), Some(WRAP_EXPLAINED));
  assert_eq!(bob.read("pkg/_textwrap.py"), None);
  assert_eq!(bob.read("pkg/__init__.py").as_deref(), Some("from ._wrap import wrap\n"));
  assert_eq!(
    pending_said(&mut bob),
    vec![
      ("Make util return 2".to_string(), vec!["pkg/util.py".to_string()]),
      ("Explain wrap".to_string(), vec!["pkg/_wrap.py".to_string()])
    ]
  );
  bob.push().unwrap();
  ann.sync().unwrap();
  assert_eq!(ann.read("pkg/_wrap.py").as_deref(), Some(WRAP_EXPLAINED));
  assert_eq!(ann.read("pkg/util.py").as_deref(), Some("def util():\n    return 2\n"));
}

#[test]
fn an_edit_not_committed_of_a_file_the_ref_moved_goes_to_where_it_moved() {
  // mizchi/newvcs#93: with the edit not committed, the refusal named where the file went "and
  // still put nothing there". It is carried there, still not committed.
  let Some((root, url)) = shared_file("moved-uncommitted") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  ann.write("notes.txt", "one\ntwo\nthree\n");
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  std::fs::remove_file(ann.dir.join("notes.txt")).unwrap();
  ann.write("docs/notes.txt", "one\ntwo\nthree\n");
  ann.commit("move notes");
  ann.push().unwrap();
  bob.write("notes.txt", "one\ntwo, bob's\nthree\n");
  bob.sync().unwrap();
  assert_eq!(bob.read("docs/notes.txt").as_deref(), Some("one\ntwo, bob's\nthree\n"));
  assert_eq!(bob.read("notes.txt"), None);
  assert_eq!(bob.ws.base, bob.ws.pushed, "nothing was committed");
  bob.commit("bob's two");
  assert_eq!(pending_said(&mut bob), vec![("bob's two".to_string(), vec!["docs/notes.txt".to_string()])]);
}

#[test]
fn taking_the_ref_s_removal_drops_the_commit_that_edited_the_file_and_keeps_the_others() {
  // mizchi/newvcs#93: following the refusal's way on (make the path what the ref has, commit,
  // sync) put the three commits on the ref's tip as one, "Make util return 2; Explain wrap; Take
  // the ref's removal", which changed `pkg/util.py` only. Each commit keeps its own message, and
  // one that comes to nothing on the tip is dropped, and said to be.
  let Some((mut ann, mut bob)) = package_with_two_commits_unpushed("removed-taken") else { return };
  std::fs::remove_file(ann.dir.join("pkg/_textwrap.py")).unwrap();
  ann.write("pkg/__init__.py", "def wrap(s, width):\n    return [s]\n");
  ann.commit("Drop _textwrap");
  ann.push().unwrap();
  let why = bob.sync().unwrap_err();
  assert!(why.contains("cannot be merged as text: pkg/_textwrap.py") && why.contains("The ref removed pkg/_textwrap.py:"), "{why}");
  std::fs::remove_file(bob.dir.join("pkg/_textwrap.py")).unwrap();
  bob.commit("Take the ref's removal");
  let done = bob.sync().unwrap();
  assert_eq!((done.folded, done.superseded), (0, 2), "{done:?}");
  assert_eq!(pending_said(&mut bob), vec![("Make util return 2".to_string(), vec!["pkg/util.py".to_string()])]);
}

/// A sync killed after it kept where the workspace stood before it, and before the workspace
/// stood where it went, is a sync cut short, and `restore before-sync` says so. It said the last
/// catching-up was undone already, which it was not (seventy-first round).
#[test]
fn before_sync_after_a_sync_killed_once_it_kept_where_it_stood_says_the_sync_was_cut_short() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_, run) = two_writers("before-sync-killed-standing");
  assert_eq!(run("w1", "echo o > other.txt && $NV commit . other >/dev/null && $NV push . >/dev/null").0, 0);
  run("w2", "echo y >> b.txt && $NV commit . mine >/dev/null && (NV_DIE_AT=arrive-standing $NV sync . >/dev/null 2>&1; true)");
  let (code, said) = run("w2", "$NV restore . before-sync");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("a sync was cut short"), "{said}");
  let (code, said) = run("w2", "$NV sync . && cat other.txt");
  assert_eq!(code, 0, "{said}");
}

/// mizchi/newvcs#93: a sync that takes edits to where the ref moved their file, killed at each
/// point of its arrival, is finished by the next with the same result: the committed edit in its
/// commit at the new name, the edit not committed on top of it, and nothing left at the old name.
#[test]
fn a_sync_carrying_edits_to_a_moved_file_killed_on_the_way_is_finished() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for at in ["arrive-noted", "arrive-removed", "arrive-written", "arrive-head"] {
    let (root, run) = two_writers(&format!("moved-killed-{at}"));
    assert_eq!(run("w1", "$NV git mv a.txt moved.txt && $NV git commit -qm move && $NV git push -q").0, 0);
    let mine = "echo y > b.txt && $NV commit . 'B b' >/dev/null && perl -pi -e 's/^2$/two/' a.txt && $NV commit . 'B two' >/dev/null";
    assert_eq!(run("w2", &format!("{mine} && perl -pi -e 's/^5$/five/' a.txt")).0, 0);
    run("w2", &format!("NV_DIE_AT={at} $NV sync . >/dev/null 2>&1; true"));
    let (code, said) = run("w2", "$NV sync .");
    assert_eq!(code, 0, "{at}: {said}");
    assert!(!root.join("w2/.nv/arriving").exists(), "{at}");
    assert_eq!(std::fs::read_to_string(root.join("w2/moved.txt")).unwrap(), "1\ntwo\n3\n4\nfive\n6\n", "{at}");
    assert!(!root.join("w2/a.txt").exists(), "{at}");
    assert_eq!(run("w2", "$NV git log --format=%s -3").1, "B two\nB b\nmove\n", "{at}");
    assert_eq!(run("w2", "$NV git show --format= --name-only HEAD").1, "moved.txt\n", "{at}");
    assert_eq!(
      run("w2", "$NV git diff").1.lines().filter(|l| l.starts_with('+') && !l.starts_with("+++")).collect::<Vec<_>>(),
      ["+five"],
      "{at}"
    );
  }
}

#[test]
fn commits_folded_into_one_are_named_only_where_the_one_has_what_they_changed() {
  // mizchi/newvcs#93: commits put on the tip as one are named in its message; one whose changes
  // came to nothing there (a file added and removed again) is not named in it.
  let Some((root, url)) = shared_file("folded-named") else { return };
  let (mut ann, mut bob) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "bob", &[], &url));
  bob.sync().unwrap();
  replace_line(&ann, "shared.txt", 5, "ann's five");
  ann.commit("ann's");
  ann.push().unwrap();
  bob.write("a.txt", "two\n");
  bob.commit("B a");
  // The first does not merge with the ref's on its own, and the second makes it: they are one.
  replace_line(&bob, "shared.txt", 5, "bob's five");
  bob.commit("B five");
  replace_line(&bob, "shared.txt", 5, "ann's five");
  replace_line(&bob, "shared.txt", 10, "bob's ten");
  bob.commit("B ten");
  bob.write("tmp.txt", "scratch\n");
  bob.commit("B scratch");
  std::fs::remove_file(bob.dir.join("tmp.txt")).unwrap();
  bob.commit("B no scratch");
  let done = bob.sync().unwrap();
  assert_eq!((done.folded, done.superseded), (3, 2), "{done:?}");
  let said = pending_said(&mut bob);
  assert_eq!(said.len(), 1, "{said:?}");
  assert_eq!(said[0].0, "B a; B five; B ten", "{said:?}");
}

#[test]
fn a_fork_pushing_what_its_parent_landed_says_it_was_there_already() {
  // The twenty-seventh round: a fork of a workspace with a commit not pushed, pushed after the
  // workspace it came from had pushed that commit and others had pushed since, was told "pushed
  // 1 commit ... now at" the commit the first push landed, the ref being past it.
  let Some((root, url)) = shared_file("fork-landed") else { return };
  let (mut ann, mut cat) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "cat", &[], &url));
  ann.write("a.txt", "start\n");
  ann.commit("start");
  ann.push().unwrap();
  cat.sync().unwrap();
  ann.write("a.txt", "start\nann\n");
  ann.commit("ann's");
  let bob_dir = root.join("ws-bob");
  workspace::fork(&ann.dir, &bob_dir).unwrap();
  let bob_ws = Workspace::open(&bob_dir).unwrap();
  let mut bob = Peer { store: Store::open(&bob_ws.store).unwrap(), ws: bob_ws, dir: bob_dir };
  cat.write("c.txt", "one\n");
  cat.commit("cat's one");
  cat.push().unwrap();
  ann.push().unwrap();
  cat.write("c.txt", "one\ntwo\n");
  cat.commit("cat's two");
  cat.push().unwrap();
  let done = bob.push().unwrap();
  assert_eq!((done.updated, done.rebased, done.found), (0, 0, 1));
  assert_eq!(bob.ws.pushed, cat.ws.pushed, "the ref's tip as the fork knows it");
  assert_eq!(bob.read("c.txt").as_deref(), Some("one\ntwo\n"));
}

/// The same where nothing landed after it: the ref ends at the parent's push, and the answer was
/// told from one of a push landing now by nothing (mizchi/newvcs#85: "pushed 1 commit: 0 as they
/// were, 1 put on a newer tip").
#[test]
fn a_fork_pushing_what_its_parent_landed_last_says_it_was_there_already() {
  let Some((root, url)) = shared_file("fork-landed-last") else { return };
  let (mut ann, mut cat) = (Peer::new(&root, "ann", &[], &url), Peer::new(&root, "cat", &[], &url));
  ann.write("a.txt", "start\n");
  ann.commit("start");
  ann.push().unwrap();
  cat.sync().unwrap();
  ann.write("a.txt", "start\nann\n");
  ann.commit("ann's");
  let bob_dir = root.join("ws-bob");
  workspace::fork(&ann.dir, &bob_dir).unwrap();
  let bob_ws = Workspace::open(&bob_dir).unwrap();
  let mut bob = Peer { store: Store::open(&bob_ws.store).unwrap(), ws: bob_ws, dir: bob_dir };
  cat.write("c.txt", "one\n");
  cat.commit("cat's one");
  cat.push().unwrap();
  let done = ann.push().unwrap();
  assert_eq!((done.updated, done.rebased, done.found), (0, 1, 0));
  let done = bob.push().unwrap();
  assert_eq!((done.updated, done.rebased, done.found), (0, 0, 1));
  assert_eq!(bob.ws.pushed, ann.ws.pushed, "the ref's tip as the fork knows it");
  assert_eq!(bob.read("c.txt").as_deref(), Some("one\n"));
}

/// A review of the pull request: a sync that found a push not heard back from on the ref, and was
/// then refused for a name the ref has under another spelling, left the push "not heard back
/// from". The refusal names `nv restore <dir> pushed` as the way on, which a push that may have
/// landed refuses, and every sync after said the same. Found landed, it is noted so, whatever
/// the arrival is refused for.
#[test]
fn a_push_found_landed_by_a_sync_refused_for_a_spelling_can_be_set_aside() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unheard-then-spelling");
  // Another writer first, so that the server puts the push on top of theirs: on the ref it is
  // another commit than the one sent.
  assert_eq!(run("w1", "echo up > README && $NV commit . up >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "echo z > z.txt && $NV commit . z >/dev/null").0, 0);
  assert_eq!(run("w2", "NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1").0, 137, "the push is killed where it was meant to be");
  assert_eq!(run("w2", "echo low > readme && $NV commit . low >/dev/null").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("restore <dir> pushed"), "{said}");
  let (code, said) = run("w2", "$NV restore . pushed");
  assert_eq!(code, 0, "the way the refusal names is open: {said}");
  let (code, said) = run("w2", "$NV sync . >/dev/null && cat z.txt README && test ! -e readme");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "z\nup\n");
}

/// A review of the pull request: a merge pushed with `--flatten` landed unheard, and the sync that
/// found it stopped at a file that does not merge. The note of what landed named the commit as it
/// was sent, which is on no line of this workspace's, so `nv pending` still listed the merge as
/// not pushed. What is noted is the workspace's own commit.
#[test]
fn a_flattened_push_found_landed_by_a_refused_sync_is_not_pending() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unheard-flatten-clash");
  let merged = "$NV git switch -q -c side && echo s > side.txt && $NV git add side.txt && $NV git commit -qm 'on side' \
    && $NV git switch -q main && echo m > main.txt && $NV git add main.txt && $NV git commit -qm 'on main' \
    && $NV git merge -q side -m 'Merge side'";
  // Another writer first, so that the server puts the push on top of theirs.
  assert_eq!(run("w1", "printf '\\0by w1' > b.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", merged).0, 0);
  assert_eq!(
    run("w2", "NV_DIE_AT=push-unheard $NV push . --flatten >/dev/null 2>&1").0,
    137,
    "the push is killed where it was meant to be"
  );
  // A file that does not merge as text: the arrival is refused, not left with both versions.
  assert_eq!(run("w2", "printf '\\0by w2' > b.txt && $NV git commit -qam w2").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("cannot be merged as text"), "{said}");
  let (code, pending) = run("w2", "$NV pending .");
  assert_eq!(code, 0, "{pending}");
  assert!(pending.contains("w2") && !pending.contains("Merge side") && !pending.contains("on main"), "{pending}");
}

/// A review of the pull request: an arrival finished after a kill, over a file edited since that
/// the ref had removed, said to take the ref's with `nv git restore <path>`, which puts back the
/// index and leaves the file. Where the ref removed it, the way to take the ref's is to remove it.
#[test]
fn a_file_the_ref_removed_and_edited_while_a_sync_was_cut_short_is_told_how_to_go() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("stood-over-removed");
  assert_eq!(run("w1", "$NV git rm -q b.txt && $NV git commit -qm gone && $NV git push -q").0, 0);
  assert_eq!(run("w2", "NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1").0, 137, "the sync is killed where it was meant to be");
  assert_eq!(run("w2", "echo edited > b.txt").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  let line = said.lines().find(|line| line.contains("b.txt")).unwrap_or_default();
  assert!(line.contains("`rm <path>`") && !line.contains("restore"), "{said}");
  assert_eq!(run("w2", "cat b.txt").1, "edited\n");
  // The way it names takes the ref's: nothing is left to commit, and the file is gone.
  assert_eq!(run("w2", "rm b.txt && $NV status . 2>/dev/null").1, "");
  assert_eq!(run("w2", "test ! -e b.txt && $NV git status --porcelain").1, "");
}

/// A review of the pull request, after the two tests around this one: the push sent again found
/// the flattened merge landed, and its catching up stopped at a file that does not merge. The note
/// of what landed named the commit as it was sent, on no line of this workspace's, and `nv pending`
/// listed the merge as not pushed. What is noted is the workspace's own commit.
#[test]
fn a_flattened_push_found_landed_by_a_push_sent_again_is_not_pending() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unheard-flatten-again-clash");
  let merged = "$NV git switch -q -c side && echo s > side.txt && $NV git add side.txt && $NV git commit -qm 'on side' \
    && $NV git switch -q main && echo m > main.txt && $NV git add main.txt && $NV git commit -qm 'on main' \
    && $NV git merge -q side -m 'Merge side'";
  assert_eq!(run("w1", "printf '\\0by w1' > b.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", merged).0, 0);
  assert_eq!(
    run("w2", "NV_DIE_AT=push-unheard $NV push . --flatten >/dev/null 2>&1").0,
    137,
    "the push is killed where it was meant to be"
  );
  assert_eq!(run("w2", "printf '\\0by w2' > b.txt && $NV git commit -qam w2").0, 0);
  let (code, said) = run("w2", "$NV push . --flatten");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("cannot be merged as text"), "{said}");
  let (code, pending) = run("w2", "$NV pending .");
  assert_eq!(code, 0, "{pending}");
  assert!(pending.contains("w2") && !pending.contains("Merge side") && !pending.contains("on main"), "{pending}");
}

/// A review of the pull request: a merge pushed with `--flatten` landed on top of another writer's
/// commit and was not heard back from; a commit after it, and the push sent again with
/// `--flatten`, heard that the first had landed, took the note of it away as if the workspace knew,
/// and sent the landed merge again with the new commit, which met itself on the ref. What landed
/// is caught up with first.
#[test]
fn a_flattened_push_that_landed_unheard_is_caught_up_with_before_the_next() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unheard-flatten-again");
  assert_eq!(run("w1", "echo w1 > w1.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
  let merged = "$NV git switch -q -c side && echo s > side.txt && $NV git add side.txt && $NV git commit -qm 'on side' \
    && $NV git switch -q main && echo m > main.txt && $NV git add main.txt && $NV git commit -qm 'on main' \
    && $NV git merge -q side -m 'Merge side'";
  assert_eq!(run("w2", merged).0, 0);
  assert_eq!(
    run("w2", "NV_DIE_AT=push-unheard $NV push . --flatten >/dev/null 2>&1").0,
    137,
    "the push is killed where it was meant to be"
  );
  assert_eq!(run("w2", "echo after > after.txt && $NV git add after.txt && $NV git commit -qm after").0, 0);
  let (code, said) = run("w2", "$NV push . --flatten");
  assert_eq!(code, 0, "{said}");
  let (code, log) = run("w1", "$NV sync . >/dev/null && cat side.txt main.txt after.txt && $NV git log --format=%s");
  assert_eq!(code, 0, "{log}");
  assert_eq!(log.matches("Merge side").count(), 1, "{log}");
  assert!(log.starts_with("s\nm\nafter\nafter\n"), "{log}");
}

/// Seventy-ninth round: a workspace commits, follows a new ref and pushes its commit there, and
/// comes back to the ref it followed, which never had the commit. The commit is its own, made
/// here: the push takes it there. Taken for one fetched from the new ref, every push and sync was
/// refused, and the only way on was a clone of the ref and the files brought over by hand.
#[test]
fn a_workspaces_own_commit_pushed_to_a_new_ref_goes_back_with_it() {
  let Some((root, url)) = shared_file("own-hop-back") else { return };
  let run = |line: &str| {
    let (code, said) = script(&root, line);
    assert_eq!(code, 0, "{line}\n{said}");
    said
  };
  run(&format!(
    "$NV git init -q -b main a && echo a > a/a.txt && $NV commit a first >/dev/null && $NV remote a {url} main >/dev/null && $NV push a >/dev/null 2>&1 && $NV remote a {url} dev >/dev/null && $NV push a >/dev/null 2>&1"
  ));
  // Made to follow dev from a clone of main, and dev never asked; and dev asked first.
  for (n, synced) in [false, true].into_iter().enumerate() {
    let first = if synced { "$NV sync w >/dev/null && " } else { "" };
    run(&format!(
      "rm -rf w && $NV clone {url} main w >/dev/null && $NV remote w {url} dev >/dev/null && {first}echo A{n} >> w/a.txt && $NV commit w A{n} >/dev/null && $NV remote w {url} feat{n} >/dev/null && $NV push w >/dev/null 2>&1 && $NV remote w {url} dev >/dev/null"
    ));
    run("$NV push w");
    let said = run(&format!("rm -rf o && $NV clone {url} dev o >/dev/null && cat o/a.txt"));
    assert!(said.contains(&format!("A{n}")), "{said}");
  }
}

/// Twenty-ninth round: a workspace that follows another ref for a while takes, back on the first,
/// nothing it fetched from either ref for a commit made here. Asked where it stood on `alt`, a
/// workspace of `main` took main's commits alt did not have for its own: its push carried another
/// writer's c1 to alt under c1's message; back on main, alt's copies (x1, c1 again, its own w1
/// under alt's id) were "4 commits made here", folded into one and pushed, and its own w1, on main
/// already, was merged with itself. A commit it stands on that came from the ref it left is
/// refused with the ways on; what it made itself goes where it is pushed; and back on main it
/// stands where it last stood there.
#[test]
fn a_workspace_back_from_another_ref_takes_nothing_it_fetched_for_its_own() {
  let Some((root, url)) = shared_file("back-from-alt") else { return };
  let run = |line: &str| {
    let (code, said) = script(&root, line);
    assert_eq!(code, 0, "{line}\n{said}");
    said
  };
  let log = |name: &str| run(&format!("rm -rf o && $NV clone {url} {name} o >/dev/null && $NV git -C o log --format=%s && rm -rf o"));
  run(&format!(
    "$NV git init -q -b main a && mkdir a/x a/y && echo x > a/x/f && echo y > a/y/g && $NV commit a first >/dev/null \
     && $NV remote a {url} main >/dev/null && $NV push a >/dev/null 2>&1 \
     && $NV clone {url} main v >/dev/null && $NV clone {url} main x >/dev/null && $NV remote x {url} alt >/dev/null && $NV push x >/dev/null 2>&1 \
     && mkdir x/z && echo z > x/z/h && $NV commit x x1 >/dev/null && $NV push x >/dev/null 2>&1 \
     && $NV clone {url} main c >/dev/null && echo c1 >> c/x/f && $NV commit c c1 >/dev/null && $NV push c >/dev/null 2>&1"
  ));
  // A commit made on what alt has goes there: v stood on main where alt began.
  run(&format!("echo v1 > v/v.txt && $NV commit v v1 >/dev/null && $NV remote v {url} alt >/dev/null && $NV push v"));
  assert_eq!(log("alt"), "v1\nx1\nfirst\n");
  // w has main's c1, which alt does not: its push to alt is refused, and says why and what to do.
  run(&format!("$NV clone {url} main w >/dev/null && echo w1 >> w/y/g && $NV commit w w1 >/dev/null && $NV remote w {url} alt >/dev/null"));
  let (code, said) = script(&root, "$NV push w");
  assert_ne!(code, 0, "{said}");
  assert!(
    said.contains("c1") && said.contains("`main`") && !said.contains("w1 (") && said.contains("nv remote") && said.contains("nv clone"),
    "{said}"
  );
  let (code, said) = script(&root, "$NV sync w");
  assert_ne!(code, 0, "{said}");
  assert_eq!(log("alt"), "v1\nx1\nfirst\n", "nothing of main's went to alt");
  // Back on main, it stands where it last stood there, and pushes what it made.
  let said = run(&format!("$NV remote w {url} main >/dev/null && $NV pending w && $NV push w"));
  assert!(said.contains("w1") && !said.contains("x1"), "{said}");
  assert_eq!(log("main"), "w1\nc1\nfirst\n");
  // Having pushed w1 to main, it goes to alt and is refused there, for main's c1 below its own w1
  // (named as the one that came from main; w1 is its own); back on main its next commit goes on
  // top of its own w1, which is no one else's change to merge with.
  run(&format!("$NV remote w {url} alt >/dev/null && echo w2 >> w/y/g && $NV commit w w2 >/dev/null"));
  let (code, said) = script(&root, "$NV sync w");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("c1 (") && !said.contains("w1 ("), "{said}");
  let said =
    run(&format!("$NV remote w {url} main >/dev/null && echo w3 >> w/y/g && $NV commit w w3 >/dev/null && $NV sync w && $NV push w"));
  assert!(!said.contains("both") && !said.contains("same files"), "{said}");
  assert_eq!(run("cat w/y/g"), "y\nw1\nw2\nw3\n");
  assert_eq!(log("main"), "w3\nw2\nw1\nc1\nfirst\n");
  // v, which pushed v1 to alt, stands on alt's x1: back on main, that is refused too.
  let (code, said) = script(&root, &format!("$NV remote v {url} main >/dev/null && $NV push v"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("x1") && said.contains("`alt`"), "{said}");
  assert_eq!(log("main"), "w3\nw2\nw1\nc1\nfirst\n");
}

/// Twenty-ninth round: a clone killed before it had the ref's commit left a directory a new clone
/// refused as not empty, with nothing said of what to do. A clone of the same ref finishes it,
/// wherever it was stopped; a workspace made by `nv init` is not taken for one, and is told how
/// to take the ref.
#[test]
fn a_clone_killed_early_is_finished_by_the_next_clone() {
  let Some((root, url)) = shared_file("clone-killed-early") else { return };
  let run = |line: &str| {
    let (code, said) = script(&root, line);
    assert_eq!(code, 0, "{line}\n{said}");
    said
  };
  run(&format!(
    "$NV git init -q -b main a && echo one > a/a.txt && mkdir a/d && echo two > a/d/b.txt && $NV commit a first >/dev/null \
     && $NV remote a {url} main >/dev/null && $NV push a >/dev/null"
  ));
  for point in ["remote-set", "arrive-noted", "arrive-written"] {
    let target = format!("c-{point}");
    let (code, said) = script(&root, &format!("NV_DIE_AT={point} $NV clone {url} main {target}"));
    assert_ne!(code, 0, "{point}: {said}");
    let said = run(&format!("$NV clone {url} main {target} && cat {target}/a.txt {target}/d/b.txt && $NV status {target}"));
    assert!(said.contains("one\ntwo\n") && !said.contains("\nM ") && !said.contains("\nA "), "{point}: {said}");
  }
  for point in ["remote-set", "arrive-noted", "arrive-written"] {
    let said = run(&format!("echo {point} > c-{point}/{point}.txt && $NV commit c-{point} c >/dev/null && $NV push c-{point}"));
    assert!(said.contains("pushed 1 commit"), "{point}: {said}");
  }
  let (code, said) = script(&root, &format!("$NV git init -q -b main e && $NV clone {url} main e"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains(&format!("nv remote e {url} main")), "{said}");
}

/// Forty-eighth round: a clone killed after it was told the ref and before it had the ref's
/// commit left a workspace that nothing said was unfinished. `status` and `pending` said all was
/// well, a commit there started a history of its own, and from then on every sync and push was
/// refused. Until a clone or a sync finishes it, nothing is recorded there, and `status` says so.
#[test]
fn a_clone_killed_before_it_had_the_ref_records_nothing_until_finished() {
  let Some((root, url)) = shared_file("clone-killed-unsaid") else { return };
  let run = |line: &str| {
    let (code, said) = script(&root, line);
    assert_eq!(code, 0, "{line}\n{said}");
    said
  };
  run(&format!(
    "$NV git init -q -b main a && echo one > a/a.txt && $NV commit a first >/dev/null && $NV remote a {url} main >/dev/null && $NV push a >/dev/null"
  ));
  let (code, _) = script(&root, &format!("NV_DIE_AT=remote-set $NV clone {url} main b"));
  assert_ne!(code, 0);
  let said = run("$NV status b");
  assert!(said.contains("cut short"), "{said}");
  let (code, said) = script(&root, "echo mine > b/notes.txt && $NV commit b notes");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains(&format!("nv clone {url} main")), "{said}");
  // The clone again finishes it; the file written meanwhile is left as it was, and is then the
  // workspace's own to commit and push.
  let said = run(&format!("$NV clone {url} main b && cat b/a.txt b/notes.txt && $NV commit b notes >/dev/null && $NV push b"));
  assert!(said.contains("one\nmine\n") && said.contains("pushed 1 commit"), "{said}");
  assert!(!root.join("b/.nv/cloning").exists());
  // And a sync finishes it as well.
  let (code, _) = script(&root, &format!("NV_DIE_AT=remote-set $NV clone {url} main c"));
  assert_ne!(code, 0);
  let said = run("$NV sync c >/dev/null && cat c/a.txt c/notes.txt && $NV status c");
  assert!(said.contains("one\nmine\n") && !said.contains("cut short"), "{said}");
  assert!(!root.join("c/.nv/cloning").exists());
}

/// Thirtieth round: two writers who sign alike each appended a line to a `merge=union` changelog
/// and committed under one message in the same second, on different parents. The first pushed,
/// and the server merged its line in; the second's sync took that commit for its own as the
/// server had merged it, by its message, its author, its time and its paths, and dropped its own:
/// its line was in no commit, on no ref and not on disk, and `pending` and `push` said there was
/// nothing to push. A commit is taken for one's own landed only where it is what the server makes
/// of it: its changes as they were, or each union path what the server's merge of exactly its
/// contents gives.
#[test]
fn a_commit_alike_in_all_but_its_union_lines_is_not_taken_for_ones_own() {
  let Some((root, url)) = shared_file("alike-union") else { return };
  let run = |line: &str| {
    let (code, said) = script(&root, &format!("export GIT_AUTHOR_DATE='1767225600 +0000' GIT_COMMITTER_DATE='1767225600 +0000'; {line}"));
    assert_eq!(code, 0, "{line}\n{said}");
    said
  };
  run(&format!(
    "$NV git init -q -b main a && echo '# Changes' > a/CHANGES.md && echo 'CHANGES.md merge=union' > a/.gitattributes \
     && $NV commit a init >/dev/null && $NV remote a {url} main >/dev/null && $NV push a >/dev/null 2>&1 \
     && $NV clone {url} main b >/dev/null \
     && echo one > a/first && $NV commit a first >/dev/null && $NV push a >/dev/null 2>&1 \
     && echo '- a: added the parser' >> a/CHANGES.md && echo '- b: fixed the crash' >> b/CHANGES.md \
     && $NV commit b 'Update changelog' >/dev/null && $NV commit a 'Update changelog' >/dev/null && $NV push a >/dev/null 2>&1"
  ));
  let said = run("$NV sync b");
  assert!(!said.contains("caught up 1 commit"), "the commit of a's is not b's own: {said}");
  assert!(run("cat b/CHANGES.md").contains("- b: fixed the crash"), "b's line is on disk");
  let pending = run("$NV pending b");
  assert!(pending.contains("Update changelog"), "b's commit is not pushed: {pending}");
  run("$NV push b >/dev/null 2>&1 && $NV sync a >/dev/null");
  let ref_has = run("cat a/CHANGES.md");
  assert!(ref_has.contains("- a: added the parser") && ref_has.contains("- b: fixed the crash"), "{ref_has}");
}

/// Thirtieth round: after `nv restore <dir> before-sync`, a state on what the undone sync brought
/// (a mark taken after it, or `before-undo`, which nv itself names) was gone back to: the ref's
/// files came back as additions not committed, and the next commit published another writer's
/// file as this one's. Such a state stands on commits the workspace is no longer on, and is
/// refused, with the way to it: a sync takes the ref's commits in again, and then it is there.
#[test]
fn a_state_on_what_an_undone_sync_brought_is_not_gone_back_to() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("undone-sync-state");
  assert_eq!(run("w1", "echo a1 > fa && $NV commit . 'adds fa' >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w2", "echo b1 > fb && $NV sync . >/dev/null && $NV mark . after-sync >/dev/null && $NV restore . before-sync");
  assert_eq!(code, 0, "{said}");
  for name in ["after-sync", "before-undo"] {
    let (code, said) = run("w2", &format!("$NV restore . {name}"));
    assert_ne!(code, 0, "{name}: {said}");
    assert!(said.contains("nv sync <dir>"), "{name}: {said}");
    assert_eq!(run("w2", "test ! -e fa && cat fb").1, "b1\n", "{name}: nothing was touched");
  }
  // Caught up again, the state is somewhere to go, and what it has of the ref is the ref's.
  let (code, said) = run("w2", "$NV sync . >/dev/null && $NV restore . after-sync >/dev/null && cat fa fb && $NV status .");
  assert_eq!(code, 0, "{said}");
  assert!(said.starts_with("a1\nb1\n") && !said.contains(" fa"), "{said}");
  let (code, pending) = run("w2", "$NV commit . 'adds fb' >/dev/null && $NV pending .");
  assert_eq!(code, 0, "{pending}");
  // By the paths it lists: an id may hold `fa` too.
  assert!(pending.lines().any(|l| l.ends_with(" fb")) && !pending.lines().any(|l| l.ends_with(" fa")), "{pending}");
}

/// Thirtieth round: a fork holds a commit its parent had not pushed; the parent's push of it is
/// refused, its sync leaves a file with both versions, and it settles the file, which makes the
/// commit again with a `Settled:` line, and pushes. The fork's sync took its copy of the commit
/// for one of its own still to put on the tip, and replayed it over the settled one: a file only
/// the parent wrote came back holding both versions, and the settled file offered the third
/// writer's line as "theirs" against an empty "yours". The settled commit is the fork's own,
/// landed: the same message and author, the `Settled:` lines apart; the same changes, but for the
/// files those lines name, where every line the commit added is there still.
#[test]
fn a_fork_knows_the_commit_its_parent_settled_and_pushed_for_its_own() {
  let Some((root, url)) = shared_file("fork-settled") else { return };
  let run = |line: &str| {
    let (code, said) = script(&root, line);
    (code, said)
  };
  let (code, said) = run(&format!(
    "$NV git init -q -b main a && echo notes > a/notes.txt && $NV commit a init >/dev/null \
     && $NV remote a {url} main >/dev/null && $NV push a >/dev/null 2>&1 && $NV clone {url} main x >/dev/null \
     && echo 'f v1' > a/f && echo \"a's note\" >> a/notes.txt && $NV commit a c1 >/dev/null && $NV fork a b >/dev/null \
     && echo \"x's note\" >> x/notes.txt && $NV commit x 'x note' >/dev/null && $NV push x >/dev/null 2>&1"
  ));
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV push a");
  assert_ne!(code, 0, "{said}");
  let (code, said) = run("$NV sync a");
  assert_eq!(code, 1, "{said}");
  let (code, said) = run(
    "sed -i '/^[<=>]\\{7\\}/d' a/notes.txt && $NV commit a >/dev/null && echo 'f v2' > a/f && $NV commit a c2 >/dev/null \
     && $NV push a >/dev/null 2>&1 && echo \"b's own\" > b/fb && $NV commit b \"b's own\" >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV sync b");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("cat b/f").1, "f v2\n");
  let notes = run("cat b/notes.txt").1;
  assert!(notes.contains("x's note") && notes.contains("a's note") && !notes.contains("<<<<<<<"), "{notes}");
  let (code, pending) = run("$NV pending b");
  assert_eq!(code, 0, "{pending}");
  assert!(pending.contains("b's own") && !pending.contains(" c1 "), "{pending}");
}

/// Thirtieth round: a workspace that synced another writer's commit on `main` and was pointed at a
/// ref that did not exist yet took that commit for one made here: `nv pending` listed it and `nv
/// push` carried it to the new ref, though the workspace had made no commit at all. Pointed at a
/// ref that exists, `pending` listed it too. What came from a ref the workspace followed before is
/// not made here, wherever it is pushed; a new ref begins on it.
#[test]
fn a_commit_fetched_from_one_ref_is_not_pending_for_another() {
  let Some((root, url)) = shared_file("pending-other-ref") else { return };
  let run = |line: &str| {
    let (code, said) = script(&root, line);
    assert_eq!(code, 0, "{line}\n{said}");
    said
  };
  run(&format!(
    "$NV git init -q -b main a && echo one > a/a.txt && $NV commit a init >/dev/null && $NV remote a {url} main >/dev/null \
     && $NV push a >/dev/null 2>&1 && $NV clone {url} main y >/dev/null && $NV remote y {url} alt >/dev/null \
     && echo y1 > y/y.txt && $NV commit y y1 >/dev/null && $NV push y >/dev/null 2>&1 \
     && $NV clone {url} main x >/dev/null && echo x1 > x/x.txt && $NV commit x x1 >/dev/null && $NV push x >/dev/null 2>&1 \
     && $NV sync a >/dev/null && $NV remote a {url} new >/dev/null"
  ));
  // A ref that is not there yet: nothing was made here, and nothing is pushed.
  let pending = run("$NV pending a");
  assert!(!pending.contains("x1"), "{pending}");
  let (_, said) = script(&root, "$NV push a");
  assert!(!said.contains("pushed 1 commit"), "{said}");
  // A commit made here goes there alone, on what it stands on.
  run("echo a1 > a/a1.txt && $NV commit a a1 >/dev/null");
  let pending = run("$NV pending a");
  assert!(pending.contains("a1") && !pending.contains("x1"), "{pending}");
  let said = run("$NV push a");
  assert!(said.contains("pushed 1 commit"), "{said}");
  // A ref that is there, and does not have main's commit: not listed as made here either.
  run(&format!("echo a2 > a/a2.txt && $NV commit a a2 >/dev/null && $NV remote a {url} alt >/dev/null"));
  let pending = run("$NV pending a");
  assert!(!pending.contains("x1"), "{pending}");
}

/// Thirtieth round: a sync that brought something, then one that brought nothing; `before-sync`
/// was refused, as it should be (the last sync is the empty one, and undoing it takes back
/// nothing), but the refusal said "this workspace has not synced since it was made, or has pushed
/// since it last did", neither of which was so. It says what happened.
#[test]
fn a_sync_undone_after_an_empty_one_is_refused_for_what_happened() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  // The second writer has not synced: the first started the ref with the history the two share,
  // which a sync of the second's would find (and bring nothing of).
  let (_root, run) = two_writers_fresh("empty-sync-undo");
  let (code, said) = run("w2", "$NV restore . before-sync");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("has not synced since it was made"), "{said}");
  assert_eq!(run("w1", "echo a1 > fa && $NV commit . 'adds fa' >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && $NV sync .").0, 0);
  for line in ["$NV restore . before-sync", "$NV since . before-sync"] {
    let (code, said) = run("w2", line);
    assert_ne!(code, 0, "{line}: {said}");
    assert!(said.contains("brought nothing"), "{line}: {said}");
    assert!(!said.contains("has not synced since it was made"), "{line}: {said}");
  }
  // Pushed since: said as that.
  let (code, said) = run("w1", "echo a2 > fa2 && $NV commit . 'adds fa2' >/dev/null && $NV push . >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run(
    "w2",
    "$NV sync . >/dev/null && echo b > fb && $NV commit . 'adds fb' >/dev/null && $NV push . >/dev/null && $NV restore . before-sync",
  );
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("pushed since") && !said.contains("has not synced since it was made"), "{said}");
}

/// Found by the thirty-first round (a random tester of many writers and forks): a push killed
/// before it heard back left its note, the workspace committed again and was forked, and the fork
/// pushed. The server then named the workspace's own commit, pushed by the fork, as where it
/// stood: "a commit of its own that no push of it carried", and every push after was refused for
/// it, with no way on named. A commit the server can hand over is one some push carried.
#[test]
fn a_commit_a_fork_pushed_after_a_push_not_heard_back_from_is_where_the_workspace_stands() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (at, name) in [("push-unheard", "fork-after-unheard"), ("push-noted", "fork-after-unsent")] {
    let (root, run) = two_writers(name);
    assert_eq!(run("w1", "echo 1 > x.txt && $NV commit . c1 >/dev/null").0, 0);
    assert_eq!(run("w1", &format!("NV_DIE_AT={at} $NV push . >/dev/null 2>&1")).0, 137, "{at}: killed where it was meant to be");
    assert!(root.join("w1/.nv/pushing").exists(), "{at}: killed before it heard");
    let (code, said) = run("w1", "echo 2 > y.txt && $NV commit . c2 >/dev/null && $NV fork . ../f >/dev/null 2>&1");
    assert_eq!(code, 0, "{at}: {said}");
    let (code, said) = run("f", "$NV push . 2>&1");
    assert_eq!(code, 0, "{at}: {said}");
    let (code, said) = run("w1", "echo 3 > z.txt && $NV commit . c3 >/dev/null && $NV push . 2>&1");
    assert_eq!(code, 0, "{at}: {said}");
    assert!(!root.join("w1/.nv/pushing").exists(), "{at}: it found out where it stands: {said}");
    let (code, said) = run("w2", "$NV sync . >/dev/null && cat x.txt y.txt z.txt && $NV git log --format=%s");
    assert_eq!(code, 0, "{at}: {said}");
    assert_eq!(said, "1\n2\n3\nc3\nc2\nc1\ninit\n", "{at}: each commit once");
  }
}

/// The thirty-first round: a sync that stops at a file that cannot be merged names
/// `nv restore <dir> pushed`, which is refused while a push is not heard back from, and that
/// refusal named the sync first. A workspace following the advice went round for ever. Where a
/// push is not heard back from, the sync names what hears back from it first, and that way on
/// gets to where the work can be set aside.
#[test]
fn a_sync_that_cannot_merge_after_a_push_not_heard_back_from_names_a_way_on() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("unheard-cannot-merge");
  assert_eq!(run("w1", "echo mine > b.txt && $NV commit . c1 >/dev/null").0, 0);
  assert_eq!(run("w1", "NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1").0, 137, "killed where it was meant to be");
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it heard");
  assert_eq!(run("w2", "rm b.txt && $NV commit . gone >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w1", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("cannot be merged"), "{said}");
  // The way the sync names, followed as it is named, gets on.
  let way = said.lines().find(|line| line.contains("not heard back from")).unwrap_or_else(|| panic!("names no way past the push: {said}"));
  assert!(way.contains("`nv push <dir>`"), "{said}");
  let (_, said) = run("w1", "$NV push .");
  assert!(!root.join("w1/.nv/pushing").exists(), "the push is heard back from: {said}");
  let (code, said) = run("w1", "$NV restore . pushed && $NV sync . && $NV push .");
  assert_eq!(code, 0, "{said}");
}

/// The thirty-first round: a clone of a ref begun on history made by nv in another repository
/// was refused, as that history was not on the server; and the thirty-second, that a ref begun on
/// another repository's commit was checked against nothing. The push that starts the ref gives it
/// that history, and the ref is taken from the server alone.
#[test]
fn a_ref_begun_on_another_repositorys_history_is_given_that_history() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-begun-elsewhere");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let (a, b) =
    (format!("{}/t/begun-a-{unique}", server.trim_end_matches('/')), format!("{}/t/begun-b-{unique}", server.trim_end_matches('/')));
  let (code, said) = script(
    &root,
    &format!(
      "$NV git init -q -b main w && echo x > w/a.txt && $NV commit w first >/dev/null && $NV remote w {a} main >/dev/null && $NV push w >/dev/null 2>&1 &&
       $NV clone {a} main v >/dev/null 2>&1 && $NV remote v {b} main >/dev/null && echo y > v/b.txt && $NV commit v second >/dev/null && $NV push v"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit") && said.contains("was given the 1 commit of history"), "{said}");
  let (code, said) = script(&root, &format!("$NV clone {b} main u >/dev/null && cat u/a.txt u/b.txt && cd u && $NV git log --format=%s"));
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("x\ny\nsecond\nfirst\n"), "{said}");
}

/// A review of the thirty-first round's pull request (CodeRabbit): a clone holds the contents of
/// the ref's tip, not of every commit, and a file of 1 MiB or more that the ref removed is not
/// handed over with its commits. A workspace whose history names such a file, which its store
/// has, gives it to the ref it starts elsewhere with that history; one whose store lacks it says
/// so, and sends nothing.
#[test]
fn a_ref_begun_on_another_repositorys_history_is_given_its_large_files() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-begun-elsewhere-big");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let server = server.trim_end_matches('/');
  let (a, b, c) =
    (format!("{server}/t/begun-big-a-{unique}"), format!("{server}/t/begun-big-b-{unique}"), format!("{server}/t/begun-big-c-{unique}"));
  let (code, said) = script(
    &root,
    &format!(
      "$NV git init -q -b main w && echo x > w/a.txt && head -c 2000000 /dev/urandom > w/big.bin && $NV commit w first >/dev/null &&
       $NV remote w {a} main >/dev/null && $NV push w >/dev/null 2>&1 &&
       $NV clone {a} main v >/dev/null 2>&1 && $NV remote v {b} main >/dev/null && echo y > v/b.txt && $NV commit v second >/dev/null && $NV push v >/dev/null 2>&1 &&
       rm w/big.bin && $NV commit w gone >/dev/null && $NV push w >/dev/null 2>&1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root, &format!("$NV clone {b} main u >/dev/null && cat u/b.txt && cmp u/big.bin v/big.bin"));
  assert_eq!(code, 0, "{said}");
  // A new clone of the other repository holds its tip's contents: not the file its history names.
  let (code, said) = script(
    &root,
    &format!(
      "$NV clone {a} main t >/dev/null 2>&1 && $NV remote t {c} main >/dev/null && echo z > t/c.txt && $NV commit t third >/dev/null && $NV push t"
    ),
  );
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is not in this store") && said.contains("Nothing was sent"), "{said}");
  let (code, said) = script(&root, &format!("$NV clone {c} main s"));
  assert_eq!(code, 2, "a ref was started: {said}");
}

/// A Git repository at `root/repo` of `commits` commits on `main`, each with a message of a
/// megabyte less a little (a commit's header and message are 1 MiB at most on a server), so that
/// a few of them are past what a server takes in one body. Each changes `a.txt`; where `big` says,
/// the `from`th commit adds a 2 MB file that does not compress and the `to`th removes it.
fn wordy_history(root: &Path, commits: usize, big: Option<(usize, usize)>) {
  use std::io::Write;
  std::fs::create_dir_all(root.join("repo")).unwrap();
  sh(&root.join("repo"), "git init -q -b main .");
  let mut stream = Vec::new();
  let mut noise = 0x9E37_79B9_7F4A_7C15u64;
  for i in 1..=commits {
    let mut message = format!("commit {i}\n\n").into_bytes();
    while message.len() < 1_000_000 {
      message.extend_from_slice(format!("line {} of commit {i}, said at length\n", message.len()).as_bytes());
    }
    write!(stream, "commit refs/heads/main\nmark :{i}\ncommitter c <c@example.com> {} +0000\ndata {}\n", 1_700_000_000 + i, message.len())
      .unwrap();
    stream.extend_from_slice(&message);
    if i > 1 {
      writeln!(stream, "from :{}", i - 1).unwrap();
    }
    let a = format!("{i}\n");
    write!(stream, "M 100644 inline a.txt\ndata {}\n{a}\n", a.len()).unwrap();
    if big.is_some_and(|(from, _)| from == i) {
      let bytes: Vec<u8> = (0..2_000_000)
        .map(|_| {
          noise ^= noise << 13;
          noise ^= noise >> 7;
          noise ^= noise << 17;
          noise as u8
        })
        .collect();
      write!(stream, "M 100644 inline big.bin\ndata {}\n", bytes.len()).unwrap();
      stream.extend_from_slice(&bytes);
      stream.push(b'\n');
    }
    if big.is_some_and(|(_, to)| to == i) {
      stream.extend_from_slice(b"D big.bin\n");
    }
  }
  std::fs::write(root.join("history.fi"), &stream).unwrap();
  sh(&root.join("repo"), "git fast-import --quiet < ../history.fi && git checkout -q main && rm ../history.fi");
}

/// A review of the thirty-second round's pull request: history sent ahead of a push went in
/// pushes of so many commits and so many paths, and not of so many bytes. Thirty-six commits of a
/// megabyte each were one push of 36 MB, past the 32 MiB a server takes in one body: refused
/// (413), and the same push again was the same push.
#[test]
fn history_of_long_commits_goes_in_pushes_a_server_takes() {
  let Some((root, url)) = shared_file("wordy-history") else { return };
  let _ = std::fs::remove_dir_all(root.join("repo"));
  wordy_history(&root, 36, None);
  let mut zed = Peer::new(&root, "zed", &[], &url);
  zed.write("z.txt", "z\n");
  zed.commit("one");
  let pushed = zed.push().unwrap();
  assert_eq!((pushed.updated, pushed.history), (1, 36), "{pushed:?}");
  // A sync catches up 16 MiB of commits at a time (`docs/limitations.md`).
  let (code, said) = script(
    &root,
    &format!(
      "$NV clone {url} main fay >/dev/null && cd fay && for i in 1 2 3 4; do $NV sync . >/dev/null || exit 1; done && $NV git log --format=%H"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let theirs = sh(&root.join("repo"), "git log --format=%H");
  assert!(said.ends_with(&theirs) && said.lines().count() == 37, "{said} does not end in Git's own history {theirs}");
}

/// A review of the thirty-second round's pull request: a push that starts a ref and gives it the
/// history the workspace stands on, stopped once the first part of that history had landed, was
/// not taken up again. The ref was there, so the push again took the rest of the history for the
/// workspace's own commits, and sent it in one push: past what a server takes in one (here a body
/// of 32 MiB; with thousands of commits, refused for their number, with advice to squash them).
#[test]
fn a_push_stopped_while_it_gives_a_ref_its_history_goes_on_from_there() {
  let Some((root, url)) = shared_file("wordy-resumed") else { return };
  let _ = std::fs::remove_dir_all(root.join("repo"));
  wordy_history(&root, 52, None);
  let zed = Peer::new(&root, "zed", &[], &url);
  zed.write("z.txt", "z\n");
  let (code, said) = script(&zed.dir, "$NV commit . one >/dev/null && NV_DIE_AT=push-history-part $NV push .");
  assert_eq!(code, 137, "{said}");
  // The first part of the history is on the ref.
  let (code, said) = script(&root, &format!("curl -sf -H \"Authorization: Bearer $NV_TOKEN\" {url}/refs/main"));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("\"seq\":16"), "{said}");
  let (code, said) = script(&zed.dir, "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit") && said.contains("commits of history this workspace stands on first"), "{said}");
  // A sync catches up 16 MiB of commits at a time (`docs/limitations.md`).
  let (code, said) = script(
    &root,
    &format!(
      "$NV clone {url} main fay >/dev/null && cd fay && for i in 1 2 3 4; do $NV sync . >/dev/null || exit 1; done && $NV git log --format=%H"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let theirs = sh(&root.join("repo"), "git log --format=%H");
  assert!(said.ends_with(&theirs) && said.lines().count() == 53, "{said} does not end in Git's own history {theirs}");
}

/// Ninetieth round: a push that gives a ref its history, stopped once the first part had landed,
/// and another writer's commit on the ref meanwhile: the next part of the history was put on that
/// commit by the server ("rebased", landed) and taken by the client for a refusal, "the server
/// refused the history". What the ref took is said as what it is, and a sync and a push then give
/// the ref everything once.
#[test]
fn a_part_of_history_the_server_put_on_another_writer_s_commit_is_not_called_refused() {
  let Some((root, url)) = shared_file("wordy-rebased") else { return };
  let _ = std::fs::remove_dir_all(root.join("repo"));
  wordy_history(&root, 52, None);
  let zed = Peer::new(&root, "zed", &[], &url);
  zed.write("z.txt", "z\n");
  let (code, said) = script(&zed.dir, "$NV commit . one >/dev/null && NV_DIE_AT=push-history-part $NV push .");
  assert_eq!(code, 137, "{said}");
  let (code, said) =
    script(&root, &format!("$NV clone {url} main oz >/dev/null && echo o > oz/o.txt && $NV commit oz other >/dev/null && $NV push oz"));
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&zed.dir, "$NV push .");
  assert!(!said.contains("refused the history"), "{code}: {said}");
  if code != 0 {
    assert!(said.contains("took other commits") && said.contains("nv sync"), "{code}: {said}");
    let (code, said) = script(&zed.dir, "$NV sync . && $NV push .");
    assert_eq!(code, 0, "{said}");
  }
  let (code, said) = script(
    &root,
    &format!(
      "$NV clone {url} main fay >/dev/null && cd fay && for i in 1 2 3 4; do $NV sync . >/dev/null || exit 1; done && cat z.txt o.txt && $NV git log --format=%s | grep -c .",
    ),
  );
  assert_eq!(code, 0, "{said}");
  // Every commit once: the 52 of history, and the two writers' own.
  assert_eq!(said.trim_end(), "z\no\n54", "{said}");
}

/// A review of the thirty-second round's pull request: a push that gives a ref the history the
/// workspace stands on refused for a content that history names and the store lacks, "Nothing was
/// sent", once the first part of that history had landed and started the ref. Every content the
/// history and the push name is found before anything is sent.
#[test]
fn a_content_the_history_lacks_is_found_before_any_of_it_is_sent() {
  let Some((root, url)) = shared_file("wordy-lacking") else { return };
  let _ = std::fs::remove_dir_all(root.join("repo"));
  // The large file is added near the end, after the first part, and removed before the tip: a
  // clone does not hand it over.
  wordy_history(&root, 24, Some((21, 23)));
  let mut zed = Peer::new(&root, "zed", &[], &url);
  zed.write("z.txt", "z\n");
  zed.commit("one");
  assert_eq!(zed.push().unwrap().history, 24);
  // A sync catches up 16 MiB of commits at a time (`docs/limitations.md`), and takes the contents
  // of where it ends: not the large file.
  let other = format!("{url}-other");
  let (code, said) = script(
    &root,
    &format!(
      "$NV clone {url} main v >/dev/null 2>&1 && $NV sync v >/dev/null && $NV sync v >/dev/null && $NV remote v {other} main >/dev/null && echo y > v/b.txt && $NV commit v two >/dev/null && $NV push v"
    ),
  );
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is not in this store") && said.contains("Nothing was sent"), "{said}");
  let (code, said) = script(&root, &format!("$NV clone {other} main s"));
  assert_eq!(code, 2, "a ref was started: {said}");
}

/// mizchi/newvcs#83, found by the thirty-first round and by the model of pushing and syncing
/// (`formal/sync`, `Fork.cfg`, whose shortest counterexample this is, at depth 19): a push
/// killed while it waited for its answer leaves a note naming the last commit it carried. That
/// push was refused (another writer had changed the same line); the sync after it made the
/// workspace's two commits again on the ref's tip, and settling the file it held out made both
/// again once more, of which only the last is logged as a commit of the workspace's own. A fork
/// made then has all of that: the note, the commits, the log. The workspace pushes and hears so;
/// the fork's commit then does not stand, through commits its log names, on where it last saw the
/// ref, so its sync asks where it stands, and the answer (its own last commit, on the ref) was
/// refused as "a commit of its own that no push of it carried", which the note says it is not;
/// so was its push, and `restore pushed` and `restore before-sync` were refused for the note.
/// Every way on was refused, for good.
#[test]
fn a_workspace_whose_commits_made_again_a_fork_pushed_has_a_way_on() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-fork-pushed-remade");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/fork-pushed-remade-{unique}", server.trim_end_matches('/'));
  let (code, said) = script(
    &root,
    &format!(
      r##"
      $NV git init -q -b main a && printf '1\n2\n3\n4\n5\n6\n7\n8\n9\n' > a/f.txt && $NV commit a init >/dev/null &&
      $NV remote a {url} main >/dev/null && $NV push a >/dev/null 2>&1 && $NV clone {url} main b >/dev/null 2>&1 &&
      perl -pi -e 's/^1$/b/' b/f.txt && $NV commit b theirs >/dev/null && $NV push b >/dev/null 2>&1 &&
      perl -pi -e 's/^1$/A/' a/f.txt && $NV commit a one >/dev/null && perl -pi -e 's/^9$/B/' a/f.txt && $NV commit a two >/dev/null
      "##
    ),
  );
  assert_eq!(code, 0, "{said}");
  // Killed once the server has answered (refused: `b` changed line 1), before it heard so.
  let (code, said) = script(&root, "NV_DIE_AT=push-unheard $NV push a");
  // SIGKILL, whether the shell waited for the push or ran it in its own place (`script` reports
  // a signal as 128 and its number), as `common::killed` takes it; any other end is not the kill.
  assert_eq!(code, 137, "the push is killed where it was meant to be ({code}): {said}");
  assert!(root.join("a/.nv/pushing").exists(), "killed before it heard");
  // The sync holds line 1 out; settling it to `a`'s own version completes `two` and makes `one`
  // again with its own version of the file and what the settling brought in.
  let (code, said) = script(&root, "$NV sync a");
  assert_eq!(code, 1, "both changed line 1: {said}");
  let (code, said) = script(&root, "printf 'A\\n2\\n3\\n4\\n5\\n6\\n7\\n8\\nB\\n' > a/f.txt && $NV commit a");
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root, "$NV fork a c && $NV push a");
  assert_eq!(code, 0, "{said}");
  // The ref has the fork's commits as it has them: it finds where it stands and goes on.
  let (code, said) = script(&root, "$NV sync c");
  assert_eq!(code, 0, "{said}");
  let (_, pending) = script(&root, "$NV pending c");
  assert!(pending.contains("nothing committed here that is not pushed"), "{pending}");
  let (code, said) = script(&root, "perl -pi -e 's/^5$/C/' c/f.txt && $NV commit c three && $NV push c");
  assert_eq!(code, 0, "{said}");
  assert!(!root.join("c/.nv/pushing").exists(), "a push heard back from: {said}");
  let (code, said) = script(&root, "$NV restore c pushed");
  assert_eq!(code, 0, "nothing to set aside, and nothing refused: {said}");
  let (_, log) = script(&root, "cd c && $NV git log --format=%s");
  assert_eq!(log.lines().collect::<Vec<_>>(), ["three", "two", "one", "theirs", "init"], "{log}");
  assert_eq!(script(&root, "cat c/f.txt").1, "A\n2\n3\n4\nC\n6\n7\n8\nB\n");
}

/// Thirty-second round: a sync killed once it had written the ref's files, a file written after
/// the kill, a sync that finished the one cut short, and `restore before-sync`: the file was gone
/// from disk, kept only as `before-undo`, and `restore before-undo` was refused, first for the
/// sync undone and then, once the ref had moved, for being from before the last catching-up. What
/// was written after the kill is the writer's from before the sync that finished: undoing that
/// sync keeps it, as undoing an ordinary sync keeps what was there before it.
#[test]
fn undoing_a_sync_that_finished_one_cut_short_keeps_what_was_written_after_the_kill() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for at in ["arrive-noted", "arrive-written", "arrive-removed"] {
    let (_root, run) = two_writers(&format!("undo-finished-{at}"));
    assert_eq!(run("w1", "echo 1 > b.txt && $NV commit . w1 >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w2", &format!("NV_DIE_AT={at} $NV sync . >/dev/null 2>&1")).0, 137, "{at}: killed where it was meant to be");
    let (code, said) = run("w2", "echo mine > x.txt && echo also > a.txt && $NV sync .");
    assert_eq!(code, 0, "{at}: {said}");
    assert!(said.contains("cut short"), "{at}: {said}");
    let (code, said) = run("w2", "$NV restore . before-sync >/dev/null && cat x.txt a.txt b.txt && $NV status .");
    assert_eq!(code, 0, "{at}: {said}");
    assert!(said.starts_with("mine\nalso\nx\n"), "{at}: what was written after the kill stays, and the sync's file goes: {said}");
    assert!(said.contains("a.txt") && said.contains("x.txt"), "{at}: as changes not committed: {said}");
    // And the sync taken again has them on top.
    let (code, said) = run("w2", "$NV sync . >/dev/null && cat x.txt a.txt b.txt");
    assert_eq!((code, said.as_str()), (0, "mine\nalso\n1\n"), "{at}");
  }
}

/// Thirty-second round: a push killed before it was sent, a commit after it, and the ref changed
/// the same lines meanwhile. `nv push` sent the first push again, which landed, caught up, and
/// left a file with both versions; it said the push was not on the ref, and offered `restore
/// before-sync`, which made the workspace forget the commit that had landed: `pending` listed it
/// again, and the next push said it pushed it a second time. The push that landed is said, the
/// commit after it is not pushed until the file is settled, and no undo takes back what landed.
#[test]
fn a_push_heard_back_from_that_then_cannot_merge_stops_and_keeps_what_landed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("unheard-then-clash");
  assert_eq!(run("w2", "echo b1 > b.txt && $NV commit . 'b1 changes b' >/dev/null").0, 0);
  assert_eq!(run("w2", "NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1").0, 137, "killed where it was meant to be");
  assert_eq!(run("w2", "perl -pi -e 's/^2$/B2/' a.txt && $NV commit . 'b2 changes a' >/dev/null").0, 0);
  assert_eq!(run("w1", "perl -pi -e 's/^2$/A2/' a.txt && $NV commit . 'w1 changes a' >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("pushed 1 commit") && said.contains("both sides changed the same lines of: a.txt"), "{said}");
  assert!(!said.contains("is not on the ref as it was sent"), "it was sent again and landed: {said}");
  assert!(!said.contains("before-sync"), "no undo takes back what landed: {said}");
  assert!(!root.join("w2/.nv/pushing").exists(), "{said}");
  let (_, log) = run("w1", "$NV sync . >/dev/null && $NV git log --format=%s");
  assert_eq!(log, "b1 changes b\nw1 changes a\ninit\n", "the commit after it waits for the file");
  let (code, said) = run("w2", "$NV restore . before-sync");
  assert_ne!(code, 0, "{said}");
  let (_, pending) = run("w2", "$NV pending .");
  assert!(!pending.contains("b1 changes b") && pending.contains("b2 changes a"), "{pending}");
  let (code, said) = run("w2", "printf '1\\nA2B2\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit"), "{said}");
  let (_, log) = run("w1", "$NV sync . >/dev/null && $NV git log --format=%s");
  assert_eq!(log, "b2 changes a\nb1 changes b\nw1 changes a\ninit\n");
}

/// Thirty-second round: a push killed before it was sent, a sync that made its commit again on
/// the ref's new tip, and `nv push`: the push sent again landed, and the command said "nothing to
/// push". It says what it pushed.
#[test]
fn a_push_sent_again_after_a_sync_says_it_pushed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unheard-synced-pushed");
  assert_eq!(run("w2", "echo b1 > b.txt && $NV commit . 'b1 changes b' >/dev/null").0, 0);
  assert_eq!(run("w2", "NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1").0, 137, "killed where it was meant to be");
  assert_eq!(run("w1", "perl -pi -e 's/^2$/A2/' a.txt && $NV commit . 'w1 changes a' >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  let (_, log) = run("w1", "$NV sync . >/dev/null && $NV git log --format=%s");
  assert_eq!(log, "w1 changes a\ninit\n", "the sync pushed nothing");
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("pushed 1 commit") && !said.contains("nothing to push"), "{said}");
  // The push killed was the one to start the ref, with the history imported from Git ahead of
  // the commit: sent again where the ref has that history, the commit goes alone, and is what is
  // counted (it said "pushed 2 commits" and "3 file contents sent").
  assert!(said.contains("1 file content sent"), "{said}");
  let (_, log) = run("w1", "$NV sync . >/dev/null && $NV git log --format=%s");
  assert_eq!(log, "b1 changes b\nw1 changes a\ninit\n");
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("nothing to push"), "{said}");
}

/// A push to begin the ref, with the history imported from Git ahead of the workspace's commit,
/// not heard back from; the ref begun since by another on the first commit of that history, and
/// the rest of it on another ref. Sent again, the push goes as it was sent, and lands: the
/// history it would leave out is the ref's to have, not the repository's (a review of the
/// thirty-second round's pull request: sent without it, on a commit the ref did not have, it was
/// refused as a push on an unknown base, and the note that it may have landed went with it).
#[test]
fn a_push_sent_again_leaves_out_only_history_the_ref_has() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-resend-history-elsewhere");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/resend-history-elsewhere-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main seed && cd seed && echo 1 > a.txt && git add -A && git commit -q -m h0
      echo 2 > b.txt && git add -A && git commit -q -m h1 && cd ..
      git clone -q seed seed0 && git -C seed0 reset -q --hard HEAD~1
      {nv} git clone -q seed w2 && {nv} remote w2 {url} main
      {nv} git clone -q seed0 w1 && {nv} remote w1 {url} main
      {nv} git clone -q seed w3 && {nv} remote w3 {url} other
      "##
    ),
  );
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run("w2", "echo c > c.txt && $NV commit . c");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1").0, 137, "killed where it was meant to be");
  let (code, said) = run("w1", "$NV push .");
  assert_eq!(code, 0, "main begun on h0 alone: {said}");
  let (code, said) = run("w3", "$NV push .");
  assert_eq!(code, 0, "other begun on h0 and h1: {said}");
  let (code, said) = run("w2", "NV_DIE_AT=push-asked-again $NV push .");
  assert_eq!(code, 137, "{said}");
  let (_, log) = run("w1", "$NV sync . >/dev/null && $NV git log --format=%s");
  assert_eq!(log, "c\nh1\nh0\n", "the push sent again landed");
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("nothing to push"), "{said}");
}

/// Thirty-second round: a sync killed once it had noted what it would write, and `nv push`: the
/// push finished the sync, which wrote the ref's file and another with both versions, and was
/// then refused for markers "from the last sync", with nothing said of what it had written. It
/// says that it finished the sync, what that wrote and left, and that nothing was pushed.
#[test]
fn a_push_that_finishes_a_sync_cut_short_says_what_it_wrote() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("push-finishes-sync");
  assert_eq!(run("w2", "perl -pi -e 's/^2$/B2/' a.txt && $NV commit . 'w2 changes a' >/dev/null").0, 0);
  assert_eq!(
    run("w1", "perl -pi -e 's/^2$/A2/' a.txt && echo w1 > b.txt && $NV commit . 'w1 changes a and b' >/dev/null && $NV push . >/dev/null")
      .0,
    0
  );
  assert_eq!(run("w2", "NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1").0, 137, "killed where it was meant to be");
  assert_eq!(run("w2", "cat b.txt").1, "x\n", "killed before it wrote");
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("nothing was pushed") && said.contains("finished the sync that was cut short"), "{said}");
  assert!(said.contains("files written") && said.contains("both sides changed the same lines of: a.txt"), "{said}");
  assert!(!said.contains("from the last sync"), "{said}");
  assert_eq!(run("w2", "cat b.txt").1, "w1\n");
  let (_, log) = run("w1", "$NV sync . >/dev/null && $NV git log --format=%s");
  assert_eq!(log, "w1 changes a and b\ninit\n", "nothing was pushed");
  // The undo it names is there.
  let (code, said) = run("w2", "$NV restore . before-sync >/dev/null && cat b.txt");
  assert_eq!((code, said.as_str()), (0, "x\n"));
}

/// Thirty-second round, the fix above as the reviewer's tester read it: a push from a workspace
/// with no commit of its own, only an edit, catches up, and the edit is left with both versions.
/// "nothing was pushed" said there that something was held back; nothing was, and it says so as
/// any push of nothing does. The catching-up is a sync's, and its undo is there.
#[test]
fn a_push_of_nothing_whose_catching_up_stops_says_there_was_nothing_to_push() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("push-nothing-stops");
  assert_eq!(run("w1", "perl -pi -e 's/^2$/A2/' a.txt && $NV commit . 'w1 changes a' >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "perl -pi -e 's/^2$/B2/' a.txt").0, 0);
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("nothing to push") && said.contains("has every commit of this workspace"), "{said}");
  assert!(said.contains("both sides changed the same lines of: a.txt"), "{said}");
  assert!(!said.contains("nothing was pushed"), "{said}");
  let (code, said) = run("w2", "$NV restore . before-sync >/dev/null && cat a.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("B2") && !said.contains("A2") && !said.contains("<<<<<<<"), "{said}");
}

/// Thirty-second round: the catching-up a push began, killed before it wrote the ref's files; a
/// file the ref changed edited meanwhile, and the ref gone on. `nv sync` finished the catching-up
/// cut short, stopped at the edited file with both versions, short of the ref's tip, and nothing
/// said the ref had gone on. It says so, and what takes it in.
#[test]
fn a_sync_that_finishes_one_cut_short_says_the_ref_has_gone_on() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("finished-short-of-tip");
  assert_eq!(run("w1", "perl -pi -e 's/^2$/A2/' a.txt && $NV commit . one >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "echo b2 > b.txt && $NV commit . two >/dev/null").0, 0);
  assert_eq!(run("w2", "NV_DIE_AT=arrive-removed $NV push . >/dev/null 2>&1").0, 137, "killed where it was meant to be");
  assert_eq!(run("w2", "cat a.txt").1, "1\n2\n3\n4\n5\n6\n", "killed before it wrote the ref's file");
  assert_eq!(run("w2", "perl -pi -e 's/^2$/B2/' a.txt").0, 0);
  assert_eq!(
    run("w1", "$NV sync . >/dev/null && perl -pi -e 's/^5$/A5/' a.txt && $NV commit . three >/dev/null && $NV push . >/dev/null").0,
    0
  );
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("both sides changed the same lines of: a.txt"), "{said}");
  assert!(said.contains("the ref has 1 commit more since") && said.contains("`nv sync <dir>` takes it in"), "{said}");
  // Settled and committed, the sync named takes it in.
  let (code, said) =
    run("w2", "printf '1\\nA2B2\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . settled >/dev/null && $NV sync . && cat a.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("1\nA2B2\n3\n4\nA5\n6\n"), "{said}");
}

/// The thirty-second round's practicality evaluation (mizchi/newvcs#95): a writer of one directory
/// had to take the whole tree first, as `nv clone` took no directory and `nv checkout` needs a
/// store that already has the commit. `nv clone <url> <ref> <dir> <path>...` makes a workspace of
/// those directories, and fetches the contents of nothing else; it commits and pushes from there,
/// and a workspace of the whole tree takes its commit.
#[test]
fn a_clone_of_one_directory_fetches_nothing_else_and_pushes_from_there() {
  let Some((root, url)) = shared_file("clone-view") else { return };
  std::fs::create_dir_all(root.join("ann")).unwrap();
  let (code, said) = script(
    &root.join("ann"),
    &format!(
      "$NV git init -q -b main . && mkdir docs pkg && echo index > docs/index.rst && for i in $(seq 1 30); do echo $i > pkg/f$i.py; done \
       && echo top > README && $NV commit . seed >/dev/null && $NV remote . {url} main >/dev/null && $NV push . 2>&1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root, &format!("$NV clone {url} main view docs/"));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("1 contents fetched") || said.contains("1 content fetched"), "only what is in view is fetched: {said}");
  let (_, listed) = script(&root.join("view"), "find . -path ./.nv -prune -o -type f -print | sort");
  assert_eq!(listed, "./docs/index.rst\n");
  // Worked in and committed from, and pushed, without the rest.
  let (code, said) = script(&root.join("view"), "echo more >> docs/index.rst && $NV commit . docs >/dev/null && $NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root.join("ann"), "$NV sync . >/dev/null 2>&1 && cat docs/index.rst && ls pkg | wc -l");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said.split_whitespace().collect::<Vec<_>>(), ["index", "more", "30"]);
  // A path no tree may have is refused, and nothing is made.
  let (code, said) = script(&root, &format!("$NV clone {url} main bad ../x; said=$?; test ! -e bad && exit $said"));
  assert_eq!(code, 2, "{said}");
}

/// The thirty-second round's practicality evaluation (mizchi/newvcs#95): `nv git fetch` said
/// "origin/main is at" nv's id, where `push` and `nv git log origin/main` give Git's. A fetch names
/// the ref's tip, and where it was, by Git's id, as a push does.
#[test]
fn a_fetch_names_the_tip_by_git_s_id_as_a_push_does() {
  let Some((root, url)) = shared_file("fetch-git-id") else { return };
  std::fs::create_dir_all(root.join("ann")).unwrap();
  let (code, said) = script(
    &root.join("ann"),
    &format!(
      "$NV git init -q -b main . && echo a > a.txt && $NV commit . one >/dev/null && $NV remote . {url} main >/dev/null && $NV push . 2>&1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root, &format!("$NV clone {url} main bob >/dev/null && cd bob && $NV git rev-parse HEAD | cut -c1-7"));
  assert_eq!(code, 0, "{said}");
  let was = said.trim().to_string();
  let (code, said) = script(
    &root.join("ann"),
    "echo b >> a.txt && $NV commit . two >/dev/null && $NV push . >/dev/null 2>&1 && $NV git rev-parse HEAD | cut -c1-7",
  );
  assert_eq!(code, 0, "{said}");
  let tip = said.trim().to_string();
  let (code, said) = script(&root.join("bob"), "$NV git fetch");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains(&format!("origin/main is at {tip} (was {was})")), "{said}");
  let (code, said) = script(&root.join("bob"), "$NV git fetch");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains(&format!("origin/main is at {tip}, as it was")), "{said}");
}

/// Dogfooding (mizchi/newvcs#95): a pushed commit made again with a line of it changed was refused,
/// as it should be, with "`nv sync` takes the ref's back, and drops what of yours it already has";
/// the sync then put the commit's own line against its new version, both between markers. What a
/// workspace published is its own: a file it changed again after pushing is merged on what it
/// pushed, so its newer version stands, beside what someone else changed since; a file the new
/// commit put back as it was before the push (`b.txt`) is taken back, and said. And a commit made
/// again as it was is dropped.
#[test]
fn a_pushed_commit_made_again_is_merged_on_what_was_pushed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("remade-own");
  // w1 pushes a change to two files, then makes the commit again with one line of a.txt changed.
  assert_eq!(run("w1", "perl -pi -e 's/^2$/two/' a.txt && echo y > b.txt && $NV git commit -qam w1 && $NV push . >/dev/null").0, 0);
  // Someone else changes another line of a.txt after it.
  assert_eq!(
    run("w2", "$NV sync . >/dev/null && perl -pi -e 's/^6$/six by w2/' a.txt && $NV git commit -qam w2 && $NV push . >/dev/null").0,
    0
  );
  assert_eq!(
    run("w1", "$NV git reset -q --soft HEAD~1 && echo x > b.txt && perl -pi -e 's/^two$/TWO/' a.txt && $NV git commit -qam 'w1, again'").0,
    0
  );
  let (code, said) = run("w1", "$NV push .");
  assert_eq!(code, 2, "{said}");
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w1", "cat a.txt b.txt").1, "1\nTWO\n3\n4\n5\nsix by w2\nx\n", "{said}");
  assert!(said.contains("taken back") && said.contains("b.txt"), "{said}");
  let (code, said) = run("w1", "$NV push . && $NV git log --format=%s");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("w1, again\nw2\nw1\ninit\n"), "{said}");
  // Made again as it was: nothing of it is left to put on the ref.
  assert_eq!(run("w1", "$NV git reset -q --soft HEAD~1 && $NV git commit -qm 'w1, again, again'").0, 0);
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("are dropped") && said.contains("the ref already has"), "{said}");
  assert_eq!(run("w1", "$NV git log -1 --format=%s && $NV status .").1.lines().next(), Some("w1, again"));
}

/// mizchi/newvcs#94: a commit made on a local branch, `experiment`, was pushed to the shared ref
/// `main` by `nv push`, beside Git and with no Git beside it alike, and `nv pending` had said
/// nothing was waiting. The workspace publishes from the branch it was joined to its ref on: from
/// another, push and sync are refused with nothing touched, and the ref never sees the branch.
/// Joined to a ref of its own from the branch, the workspace publishes the branch there.
#[test]
fn a_local_branch_is_not_pushed_to_the_ref_the_workspace_publishes_from() {
  let Some((root, url)) = shared_file("local-branch") else { return };
  let run = |dir: &str, text: &str| {
    std::fs::create_dir_all(root.join(dir)).unwrap();
    script(&root.join(dir), &format!("{{ {text}; }} 2>&1"))
  };
  let (code, said) = run("first", &format!("$NV git clone -q ../repo . && $NV remote . {url} main && $NV push ."));
  assert_eq!(code, 0, "{said}");
  for beside_git in [true, false] {
    let dir = if beside_git { "beside-git" } else { "nv-only" };
    let start = if beside_git {
      format!("git clone -q ../repo . && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync .")
    } else {
      format!("$NV clone {url} main .")
    };
    let git = if beside_git { "git" } else { "$NV git" };
    let (code, said) = run(
      dir,
      &format!(
        "{start} >/dev/null && {git} switch -q -c experiment && echo wip > wip.txt && {git} add wip.txt && {git} commit -qm 'WIP experiment, do not publish'"
      ),
    );
    assert_eq!(code, 0, "{dir}: {said}");
    let (_, pending) = run(dir, "$NV pending .");
    assert!(pending.contains("is on `experiment`, and the workspace publishes from `main`"), "{dir}: {pending}");
    for command in ["push .", "sync ."] {
      let (code, said) = run(dir, &format!("$NV {command}"));
      assert_eq!(code, 2, "{dir} {command}: {said}");
      assert!(said.contains("is on `experiment`, and the workspace publishes from `main`, to `main` on"), "{dir} {command}: {said}");
      assert!(said.contains("nothing was touched"), "{dir} {command}: {said}");
    }
    let (_, log) = run("first", "$NV sync . >/dev/null && $NV git log --format=%s");
    assert!(!log.contains("WIP experiment"), "{dir}: the branch's commit is on the shared ref: {log}");
    // Back on the branch it publishes from, it goes ahead, and the branch stays its own.
    let (code, said) = run(dir, &format!("{git} switch -q main && echo m > {dir}.txt && $NV commit . 'from {dir}' && $NV push ."));
    assert_eq!(code, 0, "{dir}: {said}");
    let (_, log) = run("first", "$NV sync . >/dev/null && $NV git log --format=%s");
    assert!(log.contains(&format!("from {dir}")) && !log.contains("WIP experiment"), "{dir}: {log}");
    // Joined from the branch to a ref of its own, it publishes the branch there.
    let (code, said) = run(
      dir,
      &format!(
        "{git} switch -q experiment && $NV remote . {url} experiment-{dir} >/dev/null && $NV push . && {git} log -1 --format='tip %h %s'"
      ),
    );
    assert_eq!(code, 0, "{dir}: {said}");
    let tip = said.lines().last().unwrap_or_default();
    assert!(tip.ends_with(" WIP experiment, do not publish"), "{dir}: {said}");
    assert!(said.contains(&format!("`experiment-{dir}` on {url} is now at {}", &tip[4..11])), "{dir}: {said}");
  }
}

/// Beside Git, the same with Git's own amend: what the amend changed again stands, as a commit on
/// top of the one the ref has, and nothing is between markers (mizchi/newvcs#95).
#[test]
fn a_pushed_commit_amended_with_git_is_synced_on_what_was_pushed() {
  let Some((root, url)) = shared_file("amended-synced") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && sed 's/^line 2$/two/' shared.txt > s && mv s shared.txt && $NV commit . two >/dev/null && $NV push . >/dev/null && sed 's/^two$/TWO/' shared.txt > s && mv s shared.txt && git commit -q -a --amend --no-edit && $NV reconcile . >/dev/null && $NV sync . && $NV push . >/dev/null && sed -n 2p shared.txt && git log --format=%s && git status --porcelain"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("\nTWO\ntwo\ntwo\nfirst\n") && !said.contains("<<<<<<<"), "{said}");
}

/// A seventh-round-style random tester (thirty-third round): a pushed commit the server put on a
/// newer tip, made again, was not taken for the workspace's own, and its line was put against
/// the new version between markers. Its ids are of the server's making, and the push notes them.
#[test]
fn a_pushed_commit_put_on_a_newer_tip_and_made_again_is_merged_on_what_was_pushed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("remade-rebased");
  assert_eq!(run("w1", "echo other > g.txt && $NV commit . 'w1 adds g' >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w2", "perl -pi -e 's/^2$/two/' a.txt && $NV commit . 'w2 edits a' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("put on a newer tip"), "{said}");
  assert_eq!(
    run("w2", "perl -pi -e 's/^two$/TWO/' a.txt && $NV git reset -q --soft HEAD~1 && $NV git commit -qam 'w2 edits a again'").0,
    0
  );
  // The refusal says the ref has the commit pushed, not that it is at it: it has gone on since.
  assert_eq!(run("w1", "echo more > h.txt && $NV commit . 'w1 adds h' >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w2", "$NV push .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("The ref has ") && said.contains("(w2 edits a), which this workspace pushed"), "{said}");
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "cat a.txt g.txt h.txt").1, "1\nTWO\n3\n4\n5\n6\nother\nmore\n", "{said}");
}

/// The same tester: a pushed commit made again without a file it had added, and with a line of
/// another file taken back, had both put back by the sync, while a line taken back beside another
/// change stood. The commits made again are the workspace's word on every file its pushed commits
/// changed and nobody else has since: what they take back is taken back, and said.
#[test]
fn what_a_pushed_commit_made_again_takes_back_is_taken_back_and_said() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("remade-taken-back");
  assert_eq!(
    run(
      "w1",
      "echo secret > oops && perl -pi -e 's/^2$/two/' a.txt && $NV commit . 'add oops, edit a' >/dev/null && $NV push . >/dev/null"
    )
    .0,
    0
  );
  assert_eq!(run("w1", "rm oops && perl -pi -e 's/^two$/2/' a.txt && echo y > b.txt && $NV git reset -q --soft HEAD~1 && $NV git add -A && $NV git commit -qm 'edit b instead'").0, 0);
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("taken back") && said.contains("oops") && said.contains("a.txt"), "{said}");
  assert_eq!(run("w1", "ls; cat a.txt b.txt").1, "a.txt\nb.txt\n1\n2\n3\n4\n5\n6\ny\n", "{said}");
  let (code, said) = run("w1", "$NV push . && $NV git log --format=%s");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("edit b instead\nadd oops, edit a\ninit\n"), "{said}");
  assert_eq!(run("w2", "$NV sync . >/dev/null && ls && cat a.txt b.txt").1, "a.txt\nb.txt\n1\n2\n3\n4\n5\n6\ny\n");
}

/// Eighty-second round: two pushed commits taken back with a reset, and the first of them made
/// again as it was, before or after another commit. Made again first, the copy was taken for the
/// pushed commit landed, and what the second had changed was written back unsaid, though the
/// reset had taken it back; made again after another, the second was taken back off the ref, and
/// nothing named it. Either way it is taken back, and the file is named.
#[test]
fn commits_made_again_after_a_reset_take_back_what_they_leave_out_and_say_so() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let again = [
    ("same", "perl -pi -e 's/^2$/X1/' a.txt && $NV commit . 'X1 again' >/dev/null && echo y > c.txt && $NV commit . Y1 >/dev/null"),
    (
      "three",
      "echo y > c.txt && $NV commit . Y1 >/dev/null && echo z >> c.txt && $NV commit . Y2 >/dev/null && perl -pi -e 's/^2$/X1/' a.txt && $NV commit . 'X1 again' >/dev/null",
    ),
  ];
  for (what, made) in again {
    let (_root, run) = two_writers(&format!("remade-after-reset-{what}"));
    assert_eq!(
      run(
        "w1",
        "perl -pi -e 's/^2$/X1/' a.txt && $NV commit . X1 >/dev/null && perl -pi -e 's/^5$/X2/' a.txt && $NV commit . X2 >/dev/null && $NV push . >/dev/null && $NV git reset -q --hard HEAD~2"
      )
      .0,
      0
    );
    assert_eq!(run("w1", made).0, 0);
    let (_, said) = run("w1", "$NV push . 2>&1; $NV sync . 2>&1");
    assert!(said.contains("taken back on the ref") && said.contains("a.txt"), "{what}: {said}");
    let (code, pushed) = run("w1", "$NV push . 2>&1");
    assert_eq!(code, 0, "{what}: {pushed}");
    assert_eq!(
      run("w2", "$NV sync . >/dev/null && cat a.txt c.txt").1.lines().filter(|l| l.starts_with('X')).collect::<Vec<_>>(),
      ["X1"],
      "{what}: {said}"
    );
  }
}

/// Eighty-third round: two commits pushed and not heard back from, and a reset below the second
/// alone, with nothing committed since. The push is refused, saying `nv sync` brings the second
/// back; the sync took the first, still the very commit on the ref, for one made again, made it
/// again on top, and took the second off the ref under its name. Nothing was made again: the sync
/// brings the second back, and the ref keeps both, once each.
#[test]
fn a_reset_below_part_of_a_push_not_heard_back_from_is_brought_back_by_the_sync() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("below-part-unheard");
  let (_, said) = run(
    "w1",
    "perl -pi -e 's/^2$/X1/' a.txt && $NV commit . X1 >/dev/null && perl -pi -e 's/^5$/X2/' a.txt && $NV commit . X2 >/dev/null && NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; $NV git reset -q --hard HEAD~1 && $NV push . 2>&1; $NV sync . 2>&1; $NV push . 2>&1; grep -c X2 a.txt",
  );
  assert!(!said.contains("taken back on the ref"), "nothing was made again: {said}");
  let (_, log) = run("w2", "$NV sync . >/dev/null && grep -c '^X' a.txt; $NV git log --format=%s");
  assert_eq!(log.lines().next(), Some("2"), "X2 is not on the ref: {said}\n{log}");
  assert_eq!(log.lines().filter(|l| *l == "X1").count(), 1, "X1 is on the ref other than once: {said}\n{log}");
}

/// Eighty-fourth round: the same, with the push landed on a newer tip, so that its commits are
/// on the ref under ids the server gave them. The first, still the commit the workspace stands
/// on, was taken for one made again, and the sync took the second off the ref and the disk; the
/// next push sent the first again. And the advice named `nv git revert`, which nv refuses where
/// no Git is beside it.
#[test]
fn a_reset_below_part_of_a_push_that_landed_on_a_newer_tip_is_brought_back_by_the_sync() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("below-part-newer");
  assert_eq!(run("w2", "echo lb > lb.txt && $NV commit . lb >/dev/null && $NV push . >/dev/null").0, 0);
  let (_, said) = run(
    "w1",
    "perl -pi -e 's/^2$/X1/' a.txt && $NV commit . X1 >/dev/null && perl -pi -e 's/^5$/X2/' a.txt && $NV commit . X2 >/dev/null && NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; $NV git reset -q --hard HEAD~1 && $NV push . 2>&1; $NV sync . 2>&1; $NV push . 2>&1; grep -c X2 a.txt",
  );
  assert!(!said.contains("taken back on the ref"), "nothing was made again: {said}");
  assert!(!said.contains("nv git revert"), "nv refuses `git revert` with no Git beside it: {said}");
  assert_eq!(said.lines().last(), Some("1"), "X2 is back on disk: {said}");
  let (_, log) = run("w2", "$NV sync . >/dev/null && grep -c '^X' a.txt; $NV git log --format=%s");
  assert_eq!(log.lines().next(), Some("2"), "X2 is not on the ref: {said}\n{log}");
  assert_eq!(log.lines().filter(|l| *l == "X1").count(), 1, "X1 is on the ref other than once: {said}\n{log}");
}

/// In a view, `origin/<ref>` after a fetch is a name Git's commands take: `nv git log` fetches
/// what Git's ids of the fetched commits need, as it does for the workspace's own (thirty-third
/// round: `nv git log origin/main` died with "blob … is not in the store", exit 128).
#[test]
fn in_a_view_the_fetched_tip_is_logged_by_its_remote_name() {
  let Some((root, url)) = shared_file("view-fetch-log") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "$NV git init -q -b main a >/dev/null && mkdir -p a/v a/o && echo 1 > a/v/x && echo 2 > a/o/y && $NV commit a init >/dev/null && $NV remote a {url} main >/dev/null && $NV push a >/dev/null && $NV clone {url} main c >/dev/null && $NV checkout c/.nv/store heads/main view v >/dev/null && $NV remote view {url} main >/dev/null && $NV sync view >/dev/null && echo 3 > a/v/x && echo 5 > a/o/y && $NV commit a two >/dev/null && $NV push a >/dev/null && $NV fetch view >/dev/null && cd view && $NV git log --format=%s origin/main && $NV git rev-parse origin/main && cd ../a && $NV git rev-parse HEAD"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let lines: Vec<&str> = said.lines().collect();
  assert_eq!(&lines[..2], ["two", "init"], "{said}");
  assert_eq!(lines[2], lines[3], "the view's origin/main is the pusher's commit, by Git's id: {said}");
}

/// A pushed commit made again without a file it added is refused, though the commit made again
/// touches no path of what the ref took: the sync takes the file back, and names it. Pushed as
/// it was, the server put it on the tip it had made again, and the file stayed on the ref
/// (thirty-fourth round, F5: a secret amended out came back on disk and on the ref).
#[test]
fn a_pushed_commit_made_again_without_a_file_is_refused_until_synced() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("remade-apart");
  assert_eq!(run("w1", "echo oops > secret && $NV commit . 'add secret' >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(
    run("w1", "$NV git reset -q --soft HEAD~1 && rm secret && echo 7 >> a.txt && $NV commit . 'remade without secret' >/dev/null").0,
    0
  );
  let (code, said) = run("w1", "$NV push .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("which this workspace pushed and has since made again"), "{said}");
  assert!(run("w1", "test ! -e secret").0 == 0, "nothing was written back: {said}");
  // Refused, the workspace still knows the ref has what it pushed: a second push is refused too,
  // and `origin/main` is where it was (thirty-fifth round: the refusal took the ref back to the
  // commit below, and the second push landed on the tip it had made again).
  let (code, said) = run("w1", "$NV push .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("which this workspace pushed and has since made again"), "{said}");
  assert_eq!(run("w1", "$NV git log -1 --format=%s origin/main").1, "add secret\n");
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("taken back") && said.contains("secret"), "{said}");
  let (code, said) = run("w1", "$NV push . >/dev/null && ls");
  assert_eq!((code, said.as_str()), (0, "a.txt\nb.txt\n"), "{said}");
  assert_eq!(run("w2", "$NV sync . >/dev/null && ls").1, "a.txt\nb.txt\n");
}

/// A refused push names a commit as pushed by this workspace only where it was: one of another
/// writer's, reset here, is not (thirty-fourth round, F3).
#[test]
fn a_refused_push_over_another_writer_s_commit_reset_here_does_not_call_it_ours() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("remade-not-ours");
  assert_eq!(run("w1", "echo h > h.txt && $NV commit . 'w1 adds' >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(
    run("w2", "$NV sync . >/dev/null && $NV git reset -q --soft HEAD~1 && echo H >> h.txt && $NV commit . 'w2 own' >/dev/null").0,
    0
  );
  let (_, said) = run("w2", "$NV push .");
  assert!(!said.contains("this workspace pushed"), "{said}");
}

/// Without Git, a commit held out of a file settled to what the ref has, with a commit after it,
/// is dropped by `nv commit` with no message, as Git's rebase drops one left empty; it is not
/// published with nothing in it (thirty-fourth round, F4: "committed apart", and pushed empty).
#[test]
fn a_held_commit_settled_to_the_ref_s_version_under_a_later_one_is_dropped() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("settled-theirs-under");
  assert_eq!(run("w1", "echo A > b.txt && $NV commit . 'w1 b' >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "echo B > b.txt && $NV commit . 'w2 b' >/dev/null && echo 7 >> a.txt && $NV commit . 'w2 a' >/dev/null").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_eq!(code, 1, "{said}");
  let (code, said) = run("w2", "echo A > b.txt && $NV commit .");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("committed apart"), "{said}");
  let (code, said) = run("w2", "$NV push . >/dev/null && $NV git log --format=%s && cat b.txt && tail -1 a.txt");
  assert_eq!((code, said.as_str()), (0, "w2 a\nw1 b\ninit\nA\n7\n"), "{said}");
}

/// Beside Git, a file a sync held out of a commit, settled to what the ref has, leaves that commit
/// with nothing in it: the way on said is one Git takes, dropping it, not an amend or a commit Git
/// refuses as empty (thirty-fourth round, F1: no way on but undoing the sync).
#[test]
fn beside_git_a_held_commit_settled_to_the_ref_s_version_has_a_way_on() {
  for (name, after) in [("settled-theirs-git-head", ""), ("settled-theirs-git-under", " && echo y > a.txt && git commit -qam 'd a'")] {
    let Some((root, url)) = shared_file(name) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && perl -pi -e 's/^line 2$/C/' shared.txt && git commit -qam 'c 2' && $NV push . >/dev/null && cd ../d && perl -pi -e 's/^line 2$/D/' shared.txt && git commit -qam 'd 2'{after} && $NV sync . >/dev/null; cp ../c/shared.txt . && git add shared.txt && $NV push . 2>&1"
      ),
    );
    assert_eq!(code, 2, "{said}");
    let way =
      said.lines().find_map(|l| l.split('`').find(|part| part.starts_with("git rebase --onto"))).unwrap_or_else(|| panic!("{said}"));
    // `nv commit` with no message says the same way on, not an amend or a commit Git refuses as
    // empty (mizchi/newvcs#52, `tools/stops.py`).
    let (code, said) = script(&root.join("d"), "$NV commit . 2>&1");
    assert_eq!(code, 2, "{said}");
    assert!(said.contains(way) && !said.contains("git commit"), "{said}");
    // With another file changed and not committed too, which Git's rebase refuses to start over
    // where it is not told to set it aside (`tools/stops.py`, seed 5).
    let (code, said) =
      script(&root.join("d"), &format!("echo mine > a.txt && {way} -q && cat a.txt && git checkout -q a.txt && $NV push ."));
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("mine\n"), "{said}");
    let (code, said) = script(&root.join("d"), "git log --format=%s && git status --short");
    assert_eq!((code, said.as_str()), (0, format!("{}c 2\nfirst\n", if after.is_empty() { "" } else { "d a\n" }).as_str()), "{said}");
  }
}

/// Thirty-fifth round: a fork shares a commit its parent made and had not pushed. The parent put it
/// on a newer tip (a sync that merged a file) and pushed it; the fork, meanwhile, committed the
/// removal of a file that commit added. The fork's sync dropped both commits as "what they come to
/// ... the ref already has", and the file came back on disk and stayed on the ref. What the fork
/// committed after the shared commit is its own, and is put on the ref's.
#[test]
fn a_fork_s_commit_after_one_its_parent_rebuilt_and_pushed_is_kept() {
  let Some((root, url)) = shared_file("fork-rebuilt-later") else { return };
  let run = |line: &str| script(&root, line);
  let (code, said) = run(&format!(
    "printf '1\\n-\\n-\\n2\\n-\\n-\\n3\\n' > s0 && $NV git init -q -b main p && cp s0 p/s && echo k > p/k && $NV commit p init >/dev/null \
     && $NV remote p {url} main >/dev/null && $NV push p >/dev/null 2>&1 && $NV clone {url} main b >/dev/null \
     && echo x > p/x && sed -i 's/^1$/P1/' p/s && echo k2 > p/k && $NV commit p 'add x, edit s and k' >/dev/null \
     && sed -i 's/^3$/B3/' b/s && $NV commit b 'b edits s' >/dev/null && $NV push b >/dev/null 2>&1 \
     && $NV fork p f >/dev/null && $NV sync p >/dev/null 2>&1 \
     && rm f/x && echo k > f/k && $NV commit f 'remove x, take k back' >/dev/null && $NV push p >/dev/null 2>&1"
  ));
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV sync f");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("are dropped"), "{said}");
  assert_eq!(run("ls f").1, "k\ns\n", "{said}");
  assert_eq!(run("cat f/k").1, "k\n", "{said}");
  assert_eq!(run("cat f/s").1, "P1\n-\n-\n2\n-\n-\nB3\n", "{said}");
  let (code, said) = run("$NV push f");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run(&format!("$NV clone {url} main r >/dev/null && ls r && cat r/k"));
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "k\ns\nk\n");
}

/// Thirty-fifth round: in a view of `d1`, an edit committed to a file the ref moved out of the
/// view was refused as "The ref removed d1/x", with no word of where it went, while the same edit
/// not committed was told "(moved to d2/x)". Both say where the file went.
#[test]
fn in_a_view_a_committed_edit_of_a_file_moved_out_is_told_where_it_went() {
  let Some((root, url)) = shared_file("view-moved-out") else { return };
  let run = |line: &str| script(&root, line);
  let (code, said) = run(&format!(
    "$NV git init -q -b main w && mkdir w/d1 w/d2 && printf '1\\n2\\n3\\n4\\n5\\n' > w/d1/x && echo s > w/d2/s \
     && $NV commit w init >/dev/null && $NV remote w {url} main >/dev/null && $NV push w >/dev/null 2>&1 \
     && $NV clone {url} main v d1 >/dev/null && $NV clone {url} main v2 d1 >/dev/null \
     && $NV git -C w mv d1/x d2/x && $NV commit w 'move x to d2' >/dev/null && $NV push w >/dev/null 2>&1 \
     && sed -i 's/^3$/V3/' v/d1/x && $NV commit v 'v edits x' >/dev/null && sed -i 's/^3$/V3/' v2/d1/x"
  ));
  assert_eq!(code, 0, "{said}");
  for dir in ["v", "v2"] {
    let (code, said) = run(&format!("$NV sync {dir}"));
    assert_ne!(code, 0, "{said}");
    assert!(said.contains("d1/x (moved to d2/x)"), "{dir}: {said}");
  }
}

/// Thirty-sixth round: a sync cut short before it wrote the ref's version of a file, and the file
/// then removed (or moved away) by the writer: the sync that finished it took the removal for the
/// writer's word, said nothing, and the next commit and push took another writer's line off the
/// ref. Not cut short, the same removal is refused as a clash. The ref's version is put back, and
/// named: removing it again is the writer's to do, knowing what it holds.
#[test]
fn a_file_removed_while_a_sync_is_cut_short_is_put_back_as_the_ref_has_it_and_named() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for how in ["rm a.txt", "mv a.txt moved.txt"] {
    let (_root, run) = two_writers(&format!("removed-cut-short-{}", how.len()));
    assert_eq!(run("w1", "perl -pi -e 's/^6$/W1/' a.txt && $NV git commit -qam w1 && $NV git push -q").0, 0);
    run("w2", "NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; true");
    assert_eq!(run("w2", how).0, 0);
    let (code, said) = run("w2", "$NV sync .");
    assert_eq!(code, 0, "{how}: {said}");
    assert!(said.contains("a.txt"), "{how}: {said}");
    assert!(run("w2", "cat a.txt").1.contains("W1"), "{how}: {said}");
    run("w2", "$NV commit . mine >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
    let (code, text) = run("w1", "$NV sync . >/dev/null && cat a.txt");
    assert_eq!(code, 0, "{how}: {text}");
    assert!(text.contains("W1"), "{how}: {text}");
  }
}

/// Thirty-sixth round: beside Git, a commit a sync held a file out of, with something else in it
/// and a commit after it, and the file settled to the ref's version: the push advised a commit Git
/// refused as empty, every time, and only undoing the sync went on. A file settled to what the
/// held commit has already needs nothing more of it: the push goes, the commit as it is.
#[test]
fn beside_git_a_file_settled_to_what_its_held_commit_has_needs_no_commit() {
  for (name, after) in [("settled-held-head", ""), ("settled-held-under", " && echo z >> b2 && git add b2 && git commit -qm 'd b2'")] {
    let Some((root, url)) = shared_file(name) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && perl -pi -e 's/^line 2$/C/' shared.txt && git commit -qam 'c 2' && $NV push . >/dev/null && cd ../d && perl -pi -e 's/^line 2$/D/' shared.txt && echo d >> a.txt && git commit -qam 'd 2'{after} && $NV sync . >/dev/null; cp ../c/shared.txt . && git add shared.txt && $NV push . 2>&1"
      ),
    );
    assert_eq!(code, 0, "{name}: {said}");
    let (code, said) = script(&root.join("d"), "git log --format=%s && git status --short && grep -c C shared.txt && tail -1 a.txt");
    let expected = format!("{}d 2\nc 2\nfirst\n1\nd\n", if after.is_empty() { "" } else { "d b2\n" });
    assert_eq!((code, said.as_str()), (0, expected.as_str()), "{name}: {said}");
  }
}

/// Thirty-sixth round: in a view of `d`, a sync cut short while the ref moved `d/f` out of the
/// view, and `d/f` edited before it was finished: the finishing sync said the ref removed it, and
/// advised a commit, which put the whole file back beside where it went. Where it went is said.
#[test]
fn in_a_view_an_edit_made_while_a_sync_was_cut_short_is_told_where_its_file_went() {
  let Some((root, url)) = shared_file("view-cut-moved-out") else { return };
  let run = |line: &str| script(&root, line);
  let (code, said) = run(&format!(
    "$NV git init -q -b main w && mkdir w/d w/e && printf '1\\n2\\n3\\n' > w/d/f && echo g > w/e/g \
     && $NV commit w init >/dev/null && $NV remote w {url} main >/dev/null && $NV push w >/dev/null 2>&1 \
     && $NV clone {url} main v d >/dev/null && mv w/d/f w/e/f && $NV commit w 'move f out' >/dev/null && $NV push w >/dev/null 2>&1 \
     && (NV_DIE_AT=arrive-noted $NV sync v >/dev/null 2>&1; true) && echo mine >> v/d/f"
  ));
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV sync v");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("d/f (moved to e/f)"), "{said}");
}

/// Thirty-sixth round: `restore pushed` cut short after it wrote files, a file it wrote edited, and
/// the setting aside finished: the state it named as set aside had the edit made after the kill
/// and not the uncommitted edit it was asked to set aside, which only a snapshot no output named
/// held. Both are named.
#[test]
fn a_setting_aside_finished_after_an_edit_names_what_it_set_aside_too() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("aside-finished-after-edit");
  assert_eq!(run("w2", "echo c1 >> a.txt && $NV commit . c1 >/dev/null && echo uncommitted >> b.txt").0, 0);
  run("w2", "NV_DIE_AT=restore-written $NV restore . pushed >/dev/null 2>&1; true");
  assert_eq!(run("w2", "echo after-kill >> b.txt").0, 0);
  let (code, said) = run("w2", "$NV restore . pushed");
  assert_eq!(code, 0, "{said}");
  let named: Vec<&str> = said.split(|c: char| !c.is_ascii_hexdigit()).filter(|w| w.len() == 64).collect();
  let mut found = (false, false);
  for id in named {
    let text = run("w2", &format!("rm -rf ../co && $NV checkout .nv/store {id} ../co >/dev/null && cat ../co/b.txt")).1;
    found.0 |= text.contains("uncommitted");
    found.1 |= text.contains("after-kill");
  }
  assert_eq!(found, (true, true), "{said}");
}

/// Thirty-seventh round: beside Git, a sync or push during a cherry-pick, merge or revert that
/// stopped caught up and wrote the ref's files first, and refused only when it came to move Git.
/// Once the stop was concluded the other writer's files were uncommitted changes, and the next
/// `nv commit` published them as this writer's. As `git pull` does, it refuses and touches nothing.
#[test]
fn beside_git_a_sync_while_git_is_stopped_in_a_pick_or_merge_touches_nothing() {
  for (name, stop) in
    [("stopped-pick", "git cherry-pick side"), ("stopped-merge", "git merge -q side"), ("stopped-revert", "git revert --no-edit HEAD~0")]
  {
    let Some((root, url)) = shared_file(name) else { return };
    // In `d`, `side` and `main` change line 2 apart; the stop is on that. For the revert,
    // `main`'s last commit is undone over one that changed the same line after it.
    let make_stop = if name == "stopped-revert" {
      "perl -pi -e 's/^line 2$/R1/' shared.txt && git commit -qam r1 && perl -pi -e 's/^R1$/R2/' shared.txt && git commit -qam r2 && (git revert --no-edit HEAD~1 >/dev/null 2>&1; true)".to_string()
    } else {
      format!(
        "git switch -q -c side && perl -pi -e 's/^line 2$/SIDE/' shared.txt && git commit -qam side && git switch -q main && perl -pi -e 's/^line 2$/MAIN/' shared.txt && git commit -qam main1 && ({stop} >/dev/null 2>&1; true)"
      )
    };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV sync . >/dev/null && cd ../c && echo c >> a.txt && echo new > bx && git add bx && git commit -qam 'c 2' && $NV push . >/dev/null && cd ../d && {make_stop} && git status --porcelain > ../before"
      ),
    );
    assert_eq!(code, 0, "{name}: {said}");
    for command in ["sync", "push"] {
      let (code, said) = script(&root.join("d"), &format!("$NV {command} . 2>&1"));
      assert_ne!(code, 0, "{name}: {command}: {said}");
      assert!(said.contains("in the middle of"), "{name}: {command}: {said}");
      let (code, now) =
        script(&root.join("d"), "git status --porcelain | diff ../before - && test ! -e bx && ! grep -q '^c$' a.txt && echo same");
      assert_eq!((code, now.as_str()), (0, "same\n"), "{name}: {command}: {said}");
    }
  }
}

/// Thirty-seventh round: beside Git, a sync killed after it wrote the ref's files and before Git
/// was brought along leaves Git showing them as uncommitted changes of this writer's. Discarded
/// with Git (`git checkout -- .`, `git clean -fd`, `git reset --hard`), the next command brought
/// Git to the ref's commit without them, and the next commit and push took the other writer's
/// work off the ref. They are put back as the ref has them, and named.
#[test]
fn beside_git_files_of_a_killed_sync_discarded_with_git_are_put_back_and_named() {
  for (name, discard) in
    [("discarded-checkout", "git checkout -q -- . && git clean -qfd"), ("discarded-reset", "git reset -q --hard && git clean -qfd")]
  {
    let Some((root, url)) = shared_file(name) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV sync . >/dev/null && cd ../c && echo c >> a.txt && echo new > bx && git add bx && git commit -qam 'c 2' && $NV push . >/dev/null && cd ../d && (NV_DIE_AT=arrive-head $NV sync . >/dev/null 2>&1; true) && {discard} && $NV reconcile . 2>&1"
      ),
    );
    assert_eq!(code, 0, "{name}: {said}");
    assert!(said.contains("bx") && said.contains("a.txt"), "{name}: {said}");
    let (code, now) = script(&root.join("d"), "cat bx && tail -1 a.txt && git status --porcelain && git log -1 --format=%s");
    assert_eq!((code, now.as_str()), (0, "new\nc\nc 2\n"), "{name}: {said}");
    let (code, said) = script(
      &root.join("d"),
      "$NV sync . >/dev/null && echo d > dx && git add dx && $NV commit . 'd 2' >/dev/null && $NV push . >/dev/null && cd ../c && $NV sync . >/dev/null 2>&1 && cat bx && tail -1 a.txt",
    );
    assert_eq!((code, said.as_str()), (0, "new\nc\n"), "{name}: {said}");
  }
}

/// Thirty-seventh round: a watcher, after a sync cut short before Git was brought along, moved
/// Git's branch to the ref's commit at the next write, with no command run: Git's HEAD moved under
/// whatever Git command was running. The watcher takes in what Git did, and never moves Git.
#[test]
fn beside_git_a_watcher_does_not_move_gits_branch() {
  let Some((root, url)) = shared_file("watcher-moves-git") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV sync . >/dev/null && cd ../c && echo c >> a.txt && git commit -qam 'c 2' && $NV push . >/dev/null && cd ../d && $NV watch . --start >/dev/null && (NV_DIE_AT=arrive-head $NV sync . >/dev/null 2>&1; true) && git log -1 --format=%s > ../before && echo mine > mine.txt && sleep 3 && git log -1 --format=%s | diff ../before - && echo same; $NV sync . >/dev/null 2>&1; $NV watch . --stop >/dev/null 2>&1; true"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.lines().any(|line| line == "same"), "{said}");
}

/// Thirty-seventh round: after a push not heard back from, a sync that left a file with both
/// versions said `nv restore <dir> before-sync` undoes it, and that was then refused for the push
/// not heard back from. What it says is what it would do.
#[test]
fn beside_git_a_sync_after_an_unheard_push_does_not_offer_what_is_refused() {
  let Some((root, url)) = shared_file("unheard-before-sync") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV push . >/dev/null && cd .. && $NV clone {url} main e >/dev/null && cd c && echo g > g && git add g && git commit -qm 'add g' && (NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true) && cd ../e && $NV sync . >/dev/null 2>&1; perl -pi -e 's/^line 2$/E/' shared.txt && $NV commit . e >/dev/null && $NV push . >/dev/null && cd ../c && perl -pi -e 's/^line 2$/C/' shared.txt && git commit -qam 'c edits' && $NV sync . 2>&1"
    ),
  );
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("shared.txt"), "{said}");
  if said.contains("undoes this catching-up, files and all") {
    let (code, refused) = script(&root.join("c"), "$NV restore . before-sync 2>&1");
    assert_eq!(code, 0, "offered, and then: {refused}\n{said}");
  }
}

/// Thirty-seventh round: a sync dropped commits made here that `git pull --rebase` keeps: one made
/// with `git commit --allow-empty`, and a commit and its revert when they were all there was ("undid
/// each other"). `nv push` kept them. A commit that changed nothing to begin with is made again as
/// it is; commits that together change nothing are each made again.
#[test]
fn beside_git_a_sync_keeps_commits_git_s_rebase_keeps() {
  for (name, made, expected) in [
    ("keeps-empty", "git commit -q --allow-empty -m marker && echo y > g && git add g && git commit -qm 'add g'", "add g|marker|e|first|"),
    ("keeps-empty-alone", "git commit -q --allow-empty -m marker", "marker|e|first|"),
    (
      "keeps-revert",
      "echo y > g && git add g && git commit -qm 'add g' && git revert --no-edit HEAD >/dev/null",
      "Revert \"add g\"|add g|e|first|",
    ),
  ] {
    let Some((root, url)) = shared_file(name) else { return };
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV push . >/dev/null && cd .. && $NV clone {url} main e >/dev/null && cd e && echo e > ex && $NV commit . e >/dev/null && $NV push . >/dev/null && cd ../c && {made} && $NV sync . >/dev/null 2>&1 && git log --format=%s | tr '\\n' '|' && git status --porcelain"
      ),
    );
    assert_eq!((code, said.as_str()), (0, expected), "{name}: {said}");
  }
}

/// Thirty-eighth round: a fork holds a commit of its parent's not yet pushed and sets it aside
/// (`nv restore <fork> pushed`, or Git's `reset --hard HEAD~1`); the parent pushes it; the fork
/// commits another file and syncs. The sync took the parent's commit on the ref for the fork's
/// own, landed, and put the fork's commit on it as made there: the fork's commit, which only
/// added a file, took the parent's line off the ref. A commit the workspace set aside is not one
/// it stands on: on the ref it is someone else's, to catch up with.
#[test]
fn a_fork_that_set_its_parents_commit_aside_does_not_undo_it_on_the_ref() {
  // The fork sets it aside and the parent pushes it, or the other way about: the parent's log is
  // its own, and it did not push the commit either.
  for (name, aside, pusher, writer) in [
    ("restore", "$NV restore w2 pushed >/dev/null", "w0", "w2"),
    ("reset", "(cd w2 && $NV git reset -q --hard HEAD~1)", "w0", "w2"),
    ("parent", "$NV restore w0 pushed >/dev/null", "w2", "w0"),
  ] {
    let Some((root, url)) = shared_file(&format!("fork-aside-{name}")) else { return };
    let run = |line: &str| script(&root, line);
    let (code, said) = run(&format!(
      "$NV git init -q -b main seed && seq -f 's%g' 1 10 > seed/sh0.txt && $NV commit seed sh0 >/dev/null \
       && $NV remote seed {url} main >/dev/null && $NV push seed >/dev/null 2>&1 && $NV clone {url} main w0 >/dev/null \
       && sed -i 's/^s5$/s5\\nX/' w0/sh0.txt && $NV commit w0 'w0 adds X' >/dev/null && $NV fork w0 w2 >/dev/null \
       && {aside} && $NV push {pusher} >/dev/null 2>&1 \
       && echo new > {writer}/other.txt && $NV commit {writer} 'adds other.txt' >/dev/null"
    ));
    assert_eq!(code, 0, "{name}: {said}");
    let (code, said) = run(&format!("$NV sync {writer}"));
    assert_eq!(code, 0, "{name}: {said}");
    assert!(run(&format!("cat {writer}/sh0.txt")).1.contains("X\n"), "{name}: the writer catches up with the line");
    let (code, said) = run(&format!("$NV push {writer}"));
    assert_eq!(code, 0, "{name}: {said}");
    let (code, said) = run(&format!("$NV clone {url} main check >/dev/null && cat check/sh0.txt && cat check/other.txt"));
    assert_eq!(code, 0, "{name}: {said}");
    assert!(said.contains("s5\nX\ns6") && said.ends_with("new\n"), "{name}: {said}");
  }
}

/// Thirty-eighth round: a file whose commit not pushed changed the same lines as the ref, with an
/// edit not committed elsewhere in it. The sync left both versions, the workspace's being the file
/// with the edit; settled, the commit made again took the edit in, and in a fork that commit was
/// the parent's, under its author. Nothing uncommitted is merged into a commit: the sync is refused
/// with nothing touched, as Git's `pull --rebase` is over changes not committed, and once the edit
/// is committed it is settled as a commit of its own.
#[test]
fn a_sync_leaves_no_edit_not_committed_for_a_settled_commit_to_take_in() {
  let Some((root, url)) = shared_file("settle-uncommitted") else { return };
  let run = |line: &str| script(&root, line);
  let (code, said) = run(&format!(
    "$NV git init -q -b main seed && seq -f 's%g' 1 10 > seed/f.txt && $NV commit seed f >/dev/null \
     && $NV remote seed {url} main >/dev/null && $NV push seed >/dev/null 2>&1 \
     && $NV clone {url} main w0 >/dev/null && $NV clone {url} main b >/dev/null \
     && sed -i 's/^s3$/W0-3/' w0/f.txt && $NV commit w0 'w0 changes s3' >/dev/null && $NV fork w0 w2 >/dev/null \
     && sed -i 's/^s8$/s8\\nW2-UNCOMMITTED/' w2/f.txt \
     && sed -i 's/^s3$/B3/' b/f.txt && $NV commit b 'b changes s3' >/dev/null && $NV push b >/dev/null 2>&1"
  ));
  assert_eq!(code, 0, "{said}");
  let before = run("cat w2/f.txt").1;
  let (code, said) = run("$NV sync w2");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("f.txt") && said.contains("Nothing was touched"), "{said}");
  assert_eq!(run("cat w2/f.txt").1, before, "the file is as it was");
  // Committed, the edit is a commit of its own, and settling takes in nothing that is not.
  let (code, said) = run(
    "$NV commit w2 'w2 adds a line' >/dev/null && $NV sync w2; sed -i '/^[<=>]\\{7\\}/d' w2/f.txt && $NV commit w2 >/dev/null && $NV push w2 >/dev/null 2>&1 && $NV status w2",
  );
  assert_eq!(code, 0, "{said}");
  let (code, log) = run(&format!(
    "$NV clone {url} main check >/dev/null && cd check && $NV git log --format='%s' && $NV git show --format= HEAD~1 -- f.txt"
  ));
  assert_eq!(code, 0, "{log}");
  assert!(log.starts_with("w2 adds a line\nw0 changes s3\nb changes s3\n"), "{log}");
  let parents_commit = log.split("diff --git").nth(1).unwrap_or_default();
  assert!(!parents_commit.contains("W2-UNCOMMITTED"), "{log}");
}

/// Thirty-eighth round: a commit of this workspace's that made the very changes a commit on the ref
/// made, built on by another: Git's `pull --rebase` drops the first, its patch being upstream, and
/// puts the second on the ref's. The sync refused a removal built on it, and put a line added
/// after it between markers against nothing.
#[test]
fn a_commit_the_ref_has_the_changes_of_already_is_not_merged_again() {
  for (name, second, file) in [("remove", "rm a/f.txt", None), ("append", "echo B >> a/f.txt", Some("a\nA\nB\n"))] {
    let Some((root, url)) = shared_file(&format!("identical-{name}")) else { return };
    let run = |line: &str| script(&root, line);
    let (code, said) = run(&format!(
      "$NV git init -q -b main seed && printf 'a\\n' > seed/f.txt && printf 's\\n' > seed/s.txt && $NV commit seed init >/dev/null \
       && $NV remote seed {url} main >/dev/null && $NV push seed >/dev/null 2>&1 \
       && $NV clone {url} main a >/dev/null && $NV clone {url} main b >/dev/null \
       && echo A >> b/f.txt && $NV commit b 'b adds A' >/dev/null && $NV push b >/dev/null 2>&1 \
       && echo A >> a/f.txt && $NV commit a 'a adds A' >/dev/null && {second} && $NV commit a second >/dev/null"
    ));
    assert_eq!(code, 0, "{name}: {said}");
    let (code, said) = run("$NV sync a");
    assert_eq!(code, 0, "{name}: {said}");
    assert!(said.contains("caught up 1 commit"), "{name}: {said}");
    match file {
      None => assert!(!root.join("a/f.txt").exists(), "{name}"),
      Some(text) => assert_eq!(std::fs::read_to_string(root.join("a/f.txt")).unwrap(), text, "{name}"),
    }
    let (code, said) = run("$NV push a && cd b && $NV sync . >/dev/null && $NV git log --format=%s");
    assert_eq!(code, 0, "{name}: {said}");
    assert!(said.ends_with("second\nb adds A\ninit\n"), "{name}: {said}");
  }
}

/// Thirty-eighth round: a view edited a file another writer moved out of the view. The sync said
/// to make the edit again where the ref has the file, which the view does not have: push and sync
/// went on refusing. It says the way on that a view has, and the way works.
#[test]
fn a_view_told_its_file_moved_out_of_it_is_given_a_way_on_it_can_take() {
  let Some((root, url)) = shared_file("view-moved-out") else { return };
  let run = |line: &str| script(&root, line);
  let (code, said) = run(&format!(
    "$NV git init -q -b main seed && mkdir -p seed/v seed/o && seq -f 'a%g' 1 5 > seed/v/a.txt && echo o > seed/o/keep.txt \
     && $NV commit seed 'add v and o' >/dev/null && $NV remote seed {url} main >/dev/null && $NV push seed >/dev/null 2>&1 \
     && $NV clone {url} main c >/dev/null && $NV clone {url} main V v >/dev/null \
     && mv c/v/a.txt c/o/a.txt && $NV commit c 'move a out of v' >/dev/null && $NV push c >/dev/null 2>&1 \
     && echo VIEWLINE >> V/v/a.txt && $NV commit V 'view edits a' >/dev/null"
  ));
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV sync V");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("moved to o/a.txt"), "{said}");
  assert!(said.contains("outside this view") && said.contains("nv clone <url> <ref> <dir> o"), "{said}");
  // The way said: the work set aside, the view caught up, the edit made where the file is.
  let (code, said) = run(&format!(
    "$NV restore V pushed >/dev/null && $NV sync V >/dev/null && $NV clone {url} main W o >/dev/null \
     && echo VIEWLINE >> W/o/a.txt && $NV commit W 'edit a where it is' >/dev/null && $NV push W >/dev/null 2>&1 \
     && $NV sync V && $NV clone {url} main check >/dev/null && cat check/o/a.txt"
  ));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("a5\nVIEWLINE\n"), "{said}");
}

/// Thirty-eighth round: a push behind the ref carrying a large file sent the whole file before it
/// was refused, and again on every attempt, the one that landed included, though the server held
/// it since the first. A large file the repository took is noted, and not sent to it again.
#[test]
fn a_large_file_the_server_took_is_not_sent_again() {
  let Some((root, url)) = shared_file("large-once") else { return };
  let run = |line: &str| script(&root, line);
  let (code, said) = run(&format!(
    "$NV git init -q -b main seed && echo a > seed/f.txt && $NV commit seed init >/dev/null \
     && $NV remote seed {url} main >/dev/null && $NV push seed >/dev/null 2>&1 \
     && $NV clone {url} main a >/dev/null && $NV clone {url} main b >/dev/null \
     && head -c 3000000 /dev/urandom > a/big.bin && echo A >> a/f.txt && $NV commit a big >/dev/null \
     && echo B >> b/f.txt && $NV commit b b >/dev/null && $NV push b >/dev/null 2>&1"
  ));
  assert_eq!(code, 0, "{said}");
  let large_puts = |said: &str| said.lines().filter(|l| l.contains("http PUT /") && l.contains("/objects/")).count();
  let mut puts = 0;
  for _ in 0..3 {
    let (code, said) = run("NV_TRACE_HTTP=1 $NV push a");
    assert_ne!(code, 0, "{said}");
    puts += large_puts(&said);
  }
  assert_eq!(puts, 1, "sent once, before the first refusal");
  let (code, said) =
    run("$NV sync a >/dev/null 2>&1; sed -i '/^[<=>]\\{7\\}/d' a/f.txt && $NV commit a >/dev/null && NV_TRACE_HTTP=1 $NV push a");
  assert_eq!(code, 0, "{said}");
  assert_eq!(large_puts(&said), 0, "{said}");
  let (code, said) = run(&format!("$NV clone {url} main check >/dev/null && cmp check/big.bin a/big.bin"));
  assert_eq!(code, 0, "{said}");
}

/// A note of a large file taken that the repository does not bear out (here, one of another
/// repository's) costs one refused push, which drops the note: the next push sends the file.
#[test]
fn a_note_of_a_large_file_the_repository_lacks_costs_one_refusal() {
  let Some((root, url)) = shared_file("large-note-wrong") else { return };
  let other = format!("{url}-other");
  let run = |line: &str| script(&root, line);
  let (code, said) = run(&format!(
    "$NV git init -q -b main a && head -c 3000000 /dev/urandom > a/big.bin && $NV commit a big >/dev/null \
     && $NV remote a {other} main >/dev/null && $NV push a >/dev/null 2>&1 \
     && sed -i 's|^{other} |{url} |' a/.nv/large-sent && $NV remote a {url} main >/dev/null"
  ));
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV push a");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("sent again by the next push"), "{said}");
  let (code, said) = run(&format!("$NV push a >/dev/null && $NV clone {url} main check >/dev/null && cmp check/big.bin a/big.bin"));
  assert_eq!(code, 0, "{said}");
}

/// The fortieth round's random tester of many writers: a sync killed while it wrote a file left
/// with both versions left the file empty, and the next sync took the empty file for the writer's:
/// the workspace's own committed line was on neither side, and nothing said so. A file with both
/// versions is put in place whole, as every other file is; killed again while the sync that
/// finishes it writes the file, the same.
#[test]
fn a_sync_killed_while_it_writes_both_versions_leaves_no_file_half_written() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for first in ["text-writing", "arrive-noted"] {
    let (root, run) = two_writers(&format!("both-torn-{first}"));
    assert_eq!(run("w2", "perl -pi -e 's/^1$/MINE/' a.txt && $NV git commit -qam mine").0, 0);
    assert_eq!(run("w1", "perl -pi -e 's/^1$/THEIRS/' a.txt && $NV git commit -qam theirs && $NV git push -q").0, 0);
    run("w2", &format!("NV_DIE_AT={first} $NV sync . >/dev/null 2>&1; true"));
    assert!(root.join("w2/.nv/arriving").exists(), "{first}: the kill came while the sync was arriving");
    let a = std::fs::read_to_string(root.join("w2/a.txt")).unwrap();
    assert!(a.contains("MINE"), "{first}: killed while it wrote, the file is neither what was nor what was meant: {a:?}");
    if first == "arrive-noted" {
      // The sync that finishes it is killed while it writes the file in turn.
      run("w2", "NV_DIE_AT=text-writing $NV sync . >/dev/null 2>&1; true");
      let a = std::fs::read_to_string(root.join("w2/a.txt")).unwrap();
      assert!(a.contains("MINE"), "{first}, then finishing: {a:?}");
    }
    let (_, said) = run("w2", "$NV sync . 2>&1");
    let a = std::fs::read_to_string(root.join("w2/a.txt")).unwrap();
    assert!(a.contains("\nMINE\n") && a.contains("\nTHEIRS\n"), "{first}: the workspace's own line is lost: {a}\n{said}");
  }
}

/// Fortieth round: a file moved on one side and removed, or moved elsewhere, on the other was
/// merged by a sync without a word, one side's work lost: the removal undone, or one of the two
/// moves dropped. Git's rebase stops there (rename/delete, rename/rename), as `nv git merge`
/// refuses; so does a sync, with nothing touched, and says the path and what each side did.
#[test]
fn a_sync_refuses_a_file_moved_on_one_side_and_removed_or_moved_elsewhere_on_the_other() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let cases = [
    ("moved-removed", "mkdir -p c && $NV git mv b.txt c/b.txt", "$NV git rm -q b.txt", "c/b.txt"),
    ("removed-moved", "$NV git rm -q b.txt", "mkdir -p e && $NV git mv b.txt e/b.txt", "e/b.txt"),
    ("moved-moved", "mkdir -p c && $NV git mv b.txt c/b.txt", "mkdir -p d && $NV git mv b.txt d/b.txt", "d/b.txt"),
  ];
  for (name, theirs, mine, named) in cases {
    let (root, run) = two_writers(&format!("rename-{name}"));
    assert_eq!(run("w1", &format!("{theirs} && $NV git commit -qm theirs && $NV git push -q")).0, 0, "{name}");
    assert_eq!(run("w2", &format!("{mine} && $NV git commit -qm mine")).0, 0, "{name}");
    let listing = |root: &Path| run_listing(&root.join("w2"));
    let before = listing(&root);
    let head = run("w2", "$NV git rev-parse HEAD").1;
    let (code, said) = run("w2", "$NV sync .");
    assert_ne!(code, 0, "{name}: one side's move or removal was merged away: {said}");
    assert!(said.contains("b.txt") && said.contains("Nothing was touched"), "{name}: {said}");
    assert!(!named.is_empty() && said.contains(named) || name == "moved-removed", "{name}: where it went is said: {said}");
    assert_eq!(listing(&root), before, "{name}: nothing touched");
    assert_eq!(run("w2", "$NV git rev-parse HEAD").1, head, "{name}");
    // The way on it gives goes on.
    let (code, said) = run("w2", "$NV restore . pushed && $NV sync .");
    assert_eq!(code, 0, "{name}: {said}");
    assert!(root.join("w2").join(if name == "removed-moved" { "a.txt" } else { "c/b.txt" }).is_file(), "{name}: {said}");
  }
}

/// The files of a directory below `.nv`, each with what it holds.
fn run_listing(dir: &Path) -> Vec<(String, Vec<u8>)> {
  let mut found = Vec::new();
  let mut todo = vec![dir.to_path_buf()];
  while let Some(at) = todo.pop() {
    for entry in std::fs::read_dir(&at).unwrap().flatten() {
      let path = entry.path();
      if path.file_name().is_some_and(|n| n == ".nv" || n == ".git") {
        continue;
      }
      if path.is_dir() {
        todo.push(path);
      } else {
        found.push((path.strip_prefix(dir).unwrap().display().to_string(), std::fs::read(&path).unwrap()));
      }
    }
  }
  found.sort();
  found
}

/// Forty-first round: a mark made on a commit that `restore pushed` then set aside, restored after
/// a commit was pushed on top of where the workspace was set back to. Going back onto the commit
/// set aside would take the workspace off the one it pushed since, unsaid, and the sync after the
/// refused push published that commit's undoing. A restore never takes the workspace off what it
/// published: it stays on it, with the state's files on top, uncommitted.
#[test]
fn a_restore_does_not_take_the_workspace_off_a_commit_it_pushed() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("restore-off-pushed");
  let (code, said) = run(
    "w1",
    "echo b > b && $NV commit . B >/dev/null && echo m > m && $NV mark . m >/dev/null \
     && $NV restore . pushed >/dev/null && echo c > c && $NV commit . C >/dev/null && $NV push . >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  let head = run("w1", "$NV git rev-parse HEAD").1;
  let (code, said) = run("w1", "$NV restore . m");
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w1", "$NV git rev-parse HEAD").1, head, "the workspace stays on what it pushed: {said}");
  for (file, there) in [("b", true), ("m", true), ("c", false)] {
    assert_eq!(root.join("w1").join(file).exists(), there, "{file}: the state's files: {said}");
  }
  // What it publishes next is the state's files on top of what it pushed, and nothing else.
  let (code, said) = run("w1", "$NV commit . again >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV sync . >/dev/null && ls && $NV git log --format=%s");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("\nC\n") || said.contains("C\n"), "C stays in the ref's history: {said}");
  assert!(!root.join("w2").join("c").exists(), "the commit after it removed c, as asked: {said}");
}

/// Forty-second round: a conflict settled to what the ref has, in a workspace with no Git beside
/// it. The commit the sync held the file out of is left with nothing in it, `git commit -m` has
/// nothing to commit, and a push advised exactly that, again and again. The advice names what
/// completes it: `nv commit <dir>`, or `git rebase --continue`, which drop the commit left empty.
#[test]
fn a_conflict_settled_to_the_refs_version_is_not_advised_a_commit_with_nothing_in_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("settled-to-theirs-advice");
  assert_eq!(run("w1", "printf '1\\nA\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . A >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "printf '1\\nB\\n3\\n4\\n5\\n6\\n' > a.txt && $NV commit . B >/dev/null").0, 0);
  let (code, said) = run("w2", "$NV sync .");
  assert_ne!(code, 0, "the sync stops on the clash: {said}");
  let (code, said) = run("w2", "printf '1\\nA\\n3\\n4\\n5\\n6\\n' > a.txt && $NV git add a.txt && $NV git commit -q -m settled");
  assert_ne!(code, 0, "nothing to commit: {said}");
  let (code, said) = run("w2", "$NV push .");
  assert_ne!(code, 0, "{said}");
  assert!(!said.contains("git commit -m"), "a commit with nothing in it is not advised: {said}");
  assert!(said.contains("git rebase --continue") && said.contains("nv commit"), "{said}");
  // What it advises goes on.
  let (code, said) = run("w2", "$NV git rebase --continue && $NV push .");
  assert_eq!(code, 0, "{said}");
}

/// A commit a sync brought is named by Git's id at once: `nv checkout <store> <40 digits>` did not
/// find it until an `nv git` command had derived the ids (forty-second round).
#[test]
fn a_commit_a_sync_brought_is_checked_out_by_its_git_id() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("checkout-by-git-id-after-sync");
  let (code, id) = run("w1", "echo more >> b.txt && $NV commit . more >/dev/null && $NV push . >/dev/null && $NV git rev-parse HEAD");
  assert_eq!(code, 0, "{id}");
  let id = id.trim();
  assert_eq!(run("w2", "$NV sync . >/dev/null").0, 0);
  let (code, said) = run("w2", &format!("$NV checkout .nv/store {id} ../co && cat ../co/b.txt"));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("more"), "{said}");
}

/// A file this workspace added and then removed, in commits not yet pushed, where the ref came to
/// have it from those commits made again elsewhere (a fork's `nv rebuild` of the first two, pushed):
/// the ref's version is this workspace's own work, and the removal stands on it. The sync dropped
/// all three commits as ones whose change the ref had, and the removal with them (forty-third
/// round).
#[test]
fn a_removal_committed_after_commits_the_ref_has_made_again_is_kept() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("removal-after-remade-commits");
  let (code, said) = run(
    "w1",
    "echo Y > y.txt && $NV commit . 'add y' >/dev/null && echo X > x.txt && $NV commit . 'add x' >/dev/null && $NV fork . ../f >/dev/null && rm x.txt && $NV commit . 'remove x' >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "echo z > other.txt && $NV commit . other >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("f", "$NV rebuild . 2 'y and x' >/dev/null && $NV push .");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w1", "ls; $NV push .");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("x.txt"), "the removal stands in the files: {said}");
  assert!(!said.contains("nothing to push"), "the removal is pushed: {said}");
  let (code, said) = run("w2", "$NV sync . >/dev/null && ls");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("y.txt") && said.contains("other.txt") && !said.contains("x.txt"), "the ref has the removal: {said}");
}

/// The same with an edit in place of the removal: the edit stands on the ref's version, its own,
/// with no clash against the workspace's own earlier version (forty-third round).
#[test]
fn an_edit_committed_after_commits_the_ref_has_made_again_does_not_clash_with_itself() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("edit-after-remade-commits");
  let (code, said) = run(
    "w1",
    "echo Y > y.txt && $NV commit . 'add y' >/dev/null && echo X > x.txt && $NV commit . 'add x' >/dev/null && $NV fork . ../f >/dev/null && echo X2 > x.txt && $NV commit . 'edit x' >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "echo z > other.txt && $NV commit . other >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("f", "$NV rebuild . 2 'y and x' >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w1", "$NV sync . && $NV push . >/dev/null && cat x.txt");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("<<<<<<<") && said.ends_with("X2\n"), "{said}");
  let (code, said) = run("w2", "$NV sync . >/dev/null && cat x.txt");
  assert_eq!((code, said.as_str()), (0, "X2\n"));
}

/// Found by the forty-third round (a random tester of views, links and forks): a workspace of one
/// directory did not have `nv.links`, which is outside it, in its store, and `nv links` there
/// said "nv.links is not in the store" (exit 2) where the whole workspace listed the link. What
/// the tree links is fetched with the view, as a content, and not written to its files.
#[test]
fn a_view_lists_the_links_of_its_tree() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("view-links");
  let made = "ST=\"$(sed -n 's/^store //p' .nv/workspace)\" && $NV name \"$ST\" /o/self $($NV git rev-parse HEAD) && mkdir -p v && echo v > v/f \
    && $NV link . v/lib /o/self >/dev/null && $NV commit . linked >/dev/null && $NV push . >/dev/null \
    && U=\"$(sed -n 's/^remote //p' .nv/workspace)\" && cd .. && $NV clone \"$U\" main view v >/dev/null";
  let (code, said) = run("w1", made);
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("view", "$NV links .");
  assert_eq!(code, 0, "{said}");
  assert!(said.starts_with("v/lib\t/o/self@") && said.contains("as linked"), "{said}");
  let (code, said) = run("view", "test ! -e nv.links && $NV status . | tail -1");
  assert_eq!(code, 0, "{said}");
}

/// Found by the forty-third round: two commits not pushed, the first of them a link, and a ref
/// that took an unrelated commit: the sync made them one commit, though nothing clashed, and a
/// fork that held them could then not take its parent's pushed commits for its own (the push was
/// refused, and the sync left the edit with both versions). They are made again one by one.
#[test]
fn commits_with_a_link_are_made_again_one_by_one() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("link-replayed");
  let made = "ST=\"$(sed -n 's/^store //p' .nv/workspace)\" && $NV name \"$ST\" /o/self $($NV git rev-parse HEAD) \
    && $NV link . v/lib /o/self >/dev/null && $NV commit . 'c1 link' >/dev/null && echo y >> v/lib/b.txt \
    && $NV commit . 'c2 edit' >/dev/null && $NV fork . ../f >/dev/null";
  let (code, said) = run("w1", made);
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w2", "echo z > other && $NV commit . unrelated >/dev/null && $NV push . >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("f", "$NV sync . >/dev/null && $NV git log --format=%s");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "c2 edit\nc1 link\nunrelated\ninit\n");
  let (code, said) = run("w1", "echo z >> v/lib/b.txt && $NV commit . 'c3 edit' >/dev/null && $NV push . >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("f", "$NV push . && $NV sync . >/dev/null && cat v/lib/b.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("x\ny\nz\n"), "{said}");
}

/// Found by the forty-fourth round: a view without `nv.links` on its disk linked a directory and
/// committed, another writer linked one beside it and pushed, and the view's sync took the ref's
/// `nv.links` for its own: its line was gone, and the directory it linked stayed on the ref with
/// nothing to say where it came from. The two lists are merged line by line, by path.
#[test]
fn a_view_that_linked_keeps_its_line_when_another_writer_linked_too() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("view-link-merge");
  let made = "ST=\"$(cd \"$(sed -n 's/^store //p' .nv/workspace)\" && pwd)\" && $NV name \"$ST\" /o/self $($NV git rev-parse HEAD) && mkdir -p v && echo v > v/f \
    && $NV link . v/lib /o/self >/dev/null && $NV commit . linked >/dev/null && $NV push . >/dev/null \
    && U=\"$(sed -n 's/^remote //p' .nv/workspace)\" && H=$(awk '/^head /{print $2}' .nv/workspace) && cd .. && $NV checkout \"$ST\" $H view v >/dev/null && $NV remote view \"$U\" main >/dev/null";
  let (code, said) = run("w1", made);
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("view", "$NV link . v/mine /o/self >/dev/null && $NV commit . 'view: link mine' >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) =
    run("w1", "$NV link . v/other /o/self >/dev/null && $NV commit . 'w1: link other' >/dev/null && $NV push . >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("view", "$NV sync . >/dev/null && $NV push . >/dev/null && $NV links . | cut -f1");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "v/lib\nv/mine\nv/other\n");
  let (code, said) = run("w1", "$NV sync . >/dev/null && grep -v '^#' nv.links | cut -f1 && ls v");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "v/lib\nv/mine\nv/other\nf\nlib\nmine\nother\n");
}

/// Found by the forty-fourth round: the same with `nv links --update` in the view. Its files
/// moved to the library's new commit, and the ref's `nv.links` still named the old one.
#[test]
fn a_view_that_followed_a_link_keeps_the_commit_it_followed_to() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("view-update-merge");
  let made = "ST=\"$(cd \"$(sed -n 's/^store //p' .nv/workspace)\" && pwd)\" && $NV name \"$ST\" /o/self $($NV git rev-parse HEAD) && mkdir -p v && echo v > v/f \
    && $NV link . v/lib /o/self >/dev/null && $NV commit . linked >/dev/null && $NV push . >/dev/null \
    && U=\"$(sed -n 's/^remote //p' .nv/workspace)\" && H=$(awk '/^head /{print $2}' .nv/workspace) && cd .. && $NV checkout \"$ST\" $H view v >/dev/null && $NV remote view \"$U\" main >/dev/null";
  let (code, said) = run("w1", made);
  assert_eq!(code, 0, "{said}");
  // The library moves on: its name goes to a commit whose a.txt has another line.
  let moved = "ST=\"$(cd \"$(sed -n 's/^store //p' .nv/workspace)\" && pwd)\" && echo 7 >> a.txt && $NV commit . 'lib 2' >/dev/null \
    && $NV name \"$ST\" /o/self $($NV git rev-parse HEAD) && $NV git rev-parse HEAD";
  let (code, said) = run("w1", moved);
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("view", "$NV links . --update >/dev/null && $NV commit . 'view: follow' >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) =
    run("w1", "$NV link . v/other /o/self >/dev/null && $NV commit . 'w1: link other' >/dev/null && $NV push . >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("view", "$NV sync . >/dev/null && $NV push . >/dev/null && $NV links .");
  assert_eq!(code, 0, "{said}");
  assert!(said.lines().all(|line| line.ends_with("as linked, up to date")), "{said}");
  assert_eq!(said.lines().count(), 2, "{said}");
}

/// And where the two linked the same path differently, the view's sync is refused, with its line
/// kept: `nv.links` is not on its disk to be settled.
#[test]
fn a_view_whose_link_clashes_is_refused_and_keeps_its_line() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("view-link-clash");
  let made = "ST=\"$(cd \"$(sed -n 's/^store //p' .nv/workspace)\" && pwd)\" && $NV name \"$ST\" /o/self $($NV git rev-parse HEAD) && $NV name \"$ST\" /o/two $($NV git rev-parse HEAD) && mkdir -p v && echo v > v/f \
    && $NV link . v/lib /o/self >/dev/null && $NV commit . linked >/dev/null && $NV push . >/dev/null \
    && U=\"$(sed -n 's/^remote //p' .nv/workspace)\" && H=$(awk '/^head /{print $2}' .nv/workspace) && cd .. && $NV checkout \"$ST\" $H view v >/dev/null && $NV remote view \"$U\" main >/dev/null";
  let (code, said) = run("w1", made);
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("view", "$NV link . v/mine /o/two >/dev/null && $NV commit . 'view: link mine' >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w1", "$NV link . v/mine /o/self >/dev/null && $NV commit . 'w1: link mine' >/dev/null && $NV push . >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("view", "$NV sync .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("nv.links"), "{said}");
  let (code, said) = run("view", "$NV links . | cut -f1,2");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("v/mine\t/o/two@"), "{said}");
}

/// Found by the forty-fourth round: a fork made its parent's two commits again as one, the
/// first of them a link, then took the link back and removed the directory. The parent pushed
/// its originals, and the fork's sync and push left the directory on the ref, its line gone from
/// `nv.links`: the directory was the fork's own work on the ref, and its removal stands on it.
#[test]
fn a_fork_that_remade_a_link_and_removed_it_removes_it_from_the_ref() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("fork-remade-link");
  let made = "ST=\"$(cd \"$(sed -n 's/^store //p' .nv/workspace)\" && pwd)\" && $NV name \"$ST\" /o/self $($NV git rev-parse HEAD) \
    && $NV link . v/lib /o/self >/dev/null && $NV commit . 'w1: link' >/dev/null && echo two >> b.txt \
    && $NV commit . 'w1: two' >/dev/null && $NV fork . ../f >/dev/null";
  let (code, said) = run("w1", made);
  assert_eq!(code, 0, "{said}");
  let (code, said) =
    run("f", "$NV rebuild . 2 'f: both' >/dev/null && $NV unlink . v/lib >/dev/null && rm -r v && $NV commit . 'f: no lib' >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) =
    run("w1", "$NV push . >/dev/null && echo three >> a.txt && $NV commit . 'w1: three' >/dev/null && $NV push . >/dev/null");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("f", "$NV sync . >/dev/null && $NV push . >/dev/null && ls");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "a.txt\nb.txt\n");
  let (code, said) = run("w1", "$NV sync . >/dev/null && ls");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "a.txt\nb.txt\n");
}

/// The other way round: the parent made the two commits again as one and pushed it, and the
/// fork, which holds the originals, took the link back.
#[test]
fn a_fork_that_took_back_a_link_its_parent_remade_removes_it_from_the_ref() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("parent-remade-link");
  let made = "ST=\"$(cd \"$(sed -n 's/^store //p' .nv/workspace)\" && pwd)\" && $NV name \"$ST\" /o/self $($NV git rev-parse HEAD) \
    && $NV link . v/lib /o/self >/dev/null && $NV commit . 'w1: link' >/dev/null && echo two >> b.txt \
    && $NV commit . 'w1: two' >/dev/null && $NV fork . ../f >/dev/null && $NV rebuild . 2 'w1: both' >/dev/null && $NV push . >/dev/null";
  let (code, said) = run("w1", made);
  assert_eq!(code, 0, "{said}");
  let (code, said) = run(
    "f",
    "$NV unlink . v/lib >/dev/null && rm -r v && $NV commit . 'f: no lib' >/dev/null && $NV sync . >/dev/null && $NV push . >/dev/null && ls",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "a.txt\nb.txt\n");
  let (code, said) = run("w1", "$NV sync . >/dev/null && ls && cat b.txt");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "a.txt\nb.txt\nx\ntwo\n");
}

/// A push with nothing to send that caught up with the ref was a sync, and `before-sync` undoes
/// it as one (forty-fifth round: the documentation said a push leaves no sync to undo). Nothing
/// of the workspace's went to the ref, so going back undoes nobody's published work.
#[test]
fn a_push_with_nothing_to_send_that_caught_up_is_undone_as_a_sync() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-push-caught-up");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/caught-up-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf 'one\n' > f.txt && git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD ann >/dev/null && {nv} remote ann {url} main
      (cd ann && {nv} push . >/dev/null) && {nv} fork ann bob >/dev/null
      (cd ann && printf 'two\n' > f.txt && {nv} commit . 'Ann edits f' >/dev/null && {nv} push . >/dev/null)
      "##
    ),
  );
  let bob = |script: &str| sh(&root.join("bob"), &script.replace("$NV", nv));
  let said = bob("$NV push . 2>&1");
  assert!(said.contains("nothing to push"), "{said}");
  assert_eq!(bob("cat f.txt"), "two\n", "it caught up: {said}");
  bob("printf 'mine\\n' > g.txt");
  bob("$NV restore . before-sync >/dev/null");
  assert_eq!(bob("cat f.txt"), "one\n", "the catching-up is undone");
  assert_eq!(bob("cat g.txt 2>/dev/null || echo gone"), "gone\n", "the edit after it is set aside, not lost");
  // Taken up again as any state on what an undone sync brought: once the ref's commits are in.
  bob("$NV sync . >/dev/null 2>&1 && $NV restore . before-undo >/dev/null");
  assert_eq!(bob("cat f.txt g.txt"), "two\nmine\n", "and comes back");
}

/// A sync that leaves a file holding both versions writes it, and nobody reported that write: a
/// look given `--recorded` after it took the file for what the index had, and a mark said to
/// record what was on disk named a state without the writer's side (forty-sixth round). What a
/// sync leaves differing from the index is reported by the sync itself.
#[test]
fn a_mark_recorded_after_a_sync_that_clashed_has_what_the_sync_wrote() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-mark-after-clash");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/mark-clash-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &root,
    &format!(
      r##"
      git init -q -b main src && cd src && printf '1\n2\n3\n4\n5\n6\n' > f && git add -A && git commit -q -m seed && cd ..
      {nv} import src store >/dev/null && {nv} checkout store HEAD a >/dev/null && {nv} remote a {url} main
      (cd a && {nv} push . >/dev/null) && {nv} fork a b >/dev/null
      (cd a && printf '1\n2a\n3\n4\n5\n6\n' > f && {nv} commit . a >/dev/null && {nv} push . >/dev/null)
      cd b && printf '1\n2b\n3\n4\n5\n6b\n' > f && {nv} commit . b >/dev/null && {{ {nv} sync . >/dev/null 2>&1 || true; }}
      "##
    ),
  );
  let b = |script: &str| sh(&root.join("b"), &script.replace("$NV", nv));
  let synced = b("cat f");
  assert!(synced.contains("<<<<<<<") && synced.contains("6b"), "{synced}");
  b("$NV mark . green --recorded >/dev/null");
  assert_eq!(b("$NV since . green"), "", "the mark is what is on disk");
  b("printf 'other\\n' > g && $NV record . g && $NV restore . green >/dev/null");
  assert_eq!(b("cat f"), synced, "going back to the mark gives back what the sync wrote");
}

#[test]
fn a_ref_started_on_another_refs_commit_can_be_cloned() {
  // Fifty-first round: a ref begun on `main`'s tip, whose parent is not `main`'s first commit,
  // could not be cloned ("started on top of commit X, which the server was never given"), and a
  // candidate of it could not be checked.
  let Some((root, url)) = shared_file("started-on-main") else { return };
  let ok = |text: &str| {
    let (code, said) = script(&root, text);
    assert_eq!(code, 0, "{text}: {said}");
    said
  };
  ok(&format!(
    "$NV git init -q -b main m && echo one > m/a && $NV commit m one >/dev/null && $NV remote m {url} main >/dev/null && $NV push m >/dev/null 2>&1 && echo two > m/b && $NV commit m two >/dev/null && $NV push m >/dev/null 2>&1 && echo three >> m/a && $NV commit m three >/dev/null && $NV push m >/dev/null 2>&1"
  ));
  ok(&format!(
    "$NV clone {url} main d >/dev/null 2>&1 && $NV remote d {url} dev >/dev/null && $NV push d >/dev/null 2>&1 && echo dev > d/c && $NV commit d dev >/dev/null && $NV push d >/dev/null 2>&1"
  ));
  ok(&format!("$NV clone {url} dev c >/dev/null 2>&1 || $NV clone {url} dev c"));
  assert_eq!(ok("cat c/a c/b c/c"), "one\nthree\ntwo\ndev\n");
  assert_eq!(ok("$NV git -C c log --format=%s"), "dev\nthree\ntwo\none\n");
}

/// Fifty-fourth round: a clone whose tip was another writer's commit was reset below it (`nv git
/// reset --soft HEAD~1`) and committed again, and `nv restore <dir> ~1` went to the commit below,
/// as back through a commit it made itself. Its files were from before the other writer's push,
/// and the next commit took that push back on the ref, unsaid. A state is somewhere to go only
/// where it has behind it what the workspace last saw of the ref that it did not make itself.
#[test]
fn a_restore_back_through_a_commit_made_again_below_the_ref_keeps_another_writers_push() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-restore-below-reset");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/restore-below-reset-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main seed && printf 'b1\\nb2\\n' > seed/f && $NV commit seed init >/dev/null && $NV remote seed $URL main >/dev/null && $NV push seed >/dev/null \
     && $NV clone $URL main w1 >/dev/null && printf 'b1\\nw1\\nb2\\n' > w1/f && $NV commit w1 'w1 work' >/dev/null && $NV push w1 >/dev/null \
     && $NV clone $URL main w3 >/dev/null && cd w3 && $NV git reset -q --soft HEAD~1 && $NV git commit -q -a -m redo && cd ..",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV restore w3 '~1'");
  // Refused, or gone through with the other writer's line still there: never its push undone.
  if code == 0 {
    assert!(run("cat w3/f").1.contains("w1"), "{said}");
  }
  let (_, said) = run(
    "echo own >> w3/f && $NV commit w3 'w3 work' >/dev/null; $NV push w3; $NV sync w3; $NV push w3; $NV clone $URL main check >/dev/null && cat check/f",
  );
  assert!(said.contains("w1\n"), "another writer's pushed line left the ref: {said}");
}

/// Fifty-fifth round: as above, but to a mark of the workspace's own pushed commit, made before
/// the sync that brought another writer's commit on top of it. The commit below the one made
/// again is the workspace's own, and the restore went there: its files were from before the
/// other writer's push, and the next commit and push took that push back. What the ref had
/// behind the other writer's commit is not somewhere to go, whoever made it.
#[test]
fn a_restore_to_an_own_mark_below_another_writers_push_after_a_commit_made_again_is_refused() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-restore-own-mark-below-reset");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/restore-own-mark-below-reset-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main seed && echo one > seed/f && echo x > seed/g && $NV commit seed first >/dev/null && $NV remote seed $URL main >/dev/null && $NV push seed >/dev/null \
     && $NV clone $URL main a >/dev/null && $NV clone $URL main b >/dev/null \
     && echo a-line >> a/g && $NV commit a 'a work' >/dev/null && $NV push a >/dev/null && $NV mark a mine >/dev/null \
     && echo b-line >> b/f && $NV commit b 'b work' >/dev/null && $NV sync b >/dev/null && $NV push b >/dev/null \
     && $NV sync a >/dev/null && cd a && $NV git reset -q --soft HEAD~1 && cd .. && $NV commit a 'made again' >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("$NV restore a mine");
  // Refused, or gone through with the other writer's line still there: never its push undone.
  if code == 0 {
    assert!(run("cat a/f").1.contains("b-line"), "{said}");
  }
  let (_, said) = run(
    "echo own >> a/g && $NV commit a 'a again' >/dev/null; $NV sync a >/dev/null; $NV push a; $NV clone $URL main check >/dev/null && cat check/f",
  );
  assert!(said.contains("b-line\n"), "another writer's pushed line left the ref: {said}");
}

/// Fifty-fourth round, as the ninety-eighth turned it: workspace A's commit, pushed by a checkout
/// of A's store, and then made again by A without one of its lines. The fifty-fourth round took
/// the line back off the ref, as A's own; but a commit A made and never sent is, on the ref, the
/// workspace's that sent it, and is not A's to take back, any more than the same commit object
/// made by another writer of the same identity in the same second (ninety-eighth round: that
/// writer's change was lost so). The line stays on the ref, and A's commit made again comes to
/// what the ref has; taking the line back is a commit on top of the ref.
#[test]
fn a_commit_made_again_leaves_its_line_when_another_workspace_on_the_store_pushed_it() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-remade-pushed-by-store");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/remade-pushed-by-store-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main seed && printf 'b1\\nb2\\nb3\\nb4\\nb5\\nb6\\nb7\\nb8\\n' > seed/f && $NV commit seed init >/dev/null && $NV remote seed $URL main >/dev/null && $NV push seed >/dev/null \
     && $NV clone $URL main a >/dev/null && printf 'b1\\nA1\\nb2\\nb3\\nb4\\nA0\\nb5\\nb6\\nb7\\nb8\\n' > a/f && $NV commit a x >/dev/null \
     && $NV checkout a/.nv/store $(sed -n 's/^base //p' a/.nv/workspace) b >/dev/null && $NV remote b $URL main >/dev/null && $NV push b >/dev/null \
     && $NV clone $URL main c >/dev/null && printf 'b1\\nA1\\nb2\\nb3\\nb4\\nA0\\nb5\\nb6\\nb7\\nC1\\nb8\\n' > c/f && $NV commit c y >/dev/null && $NV push c >/dev/null \
     && printf 'b1\\nA1\\nb2\\nb3\\nb4\\nb5\\nb6\\nb7\\nb8\\n' > a/f && cd a && $NV git reset -q --soft HEAD~1 && $NV git commit -q -a -m 'x without A0' && cd ..",
  );
  assert_eq!(code, 0, "{said}");
  let (_, said) = run("$NV push a; $NV sync a; $NV push a; $NV clone $URL main check >/dev/null && cat check/f");
  let ref_has: Vec<&str> = said.lines().rev().take(10).collect();
  assert!(ref_has.contains(&"A0"), "the line another workspace pushed left the ref: {said}");
  assert!(ref_has.contains(&"C1") && ref_has.contains(&"A1"), "{said}");
  assert_eq!(run("cat a/f").1, run("cat check/f").1, "{said}");
  // Taken back on top of the ref, it goes.
  let (code, said) = run(
    "grep -v A0 a/f > a/f.new && mv a/f.new a/f && $NV commit a 'without A0' >/dev/null && $NV push a >/dev/null && $NV clone $URL main check2 >/dev/null && cat check2/f",
  );
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("A0") && said.contains("C1\n"), "{said}");
}

/// Fifty-sixth round: two commits of this workspace's own put on another writer's commit that
/// changes a file the first of them changes: `nv pending` said of the last, which changes nothing
/// of the other writer's, that its message was written before it was put on top of that commit.
/// It is said of the commit whose files the other writer changed.
#[test]
fn the_note_of_a_message_written_on_another_base_is_under_the_commit_it_is_of() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-moved-note-per-commit");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/moved-note-per-commit-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(&root)
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", "w")
        .env("GIT_AUTHOR_EMAIL", "w@example.com")
        .env("GIT_COMMITTER_NAME", "w")
        .env("GIT_COMMITTER_EMAIL", "w@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = run(
    "$NV git init -q -b main seed && printf '1\\n2\\n3\\n4\\n5\\n6\\n7\\n8\\n' > seed/a.txt && $NV commit seed first >/dev/null && $NV remote seed $URL main >/dev/null && $NV push seed >/dev/null \
     && $NV clone $URL main a >/dev/null && $NV clone $URL main b >/dev/null \
     && sed -i 's/^2$/2\\nA/' a/a.txt && $NV commit a 'A edits a' >/dev/null && echo x > a/new.txt && $NV commit a 'A adds new' >/dev/null \
     && sed -i 's/^7$/7\\nB/' b/a.txt && $NV commit b 'B edits a' >/dev/null && $NV push b >/dev/null && $NV sync a",
  );
  assert_eq!(code, 0, "{said}");
  let said = run("$NV pending a").1;
  let note = said.find("its message was written before it was put on top of: B edits a").unwrap_or_else(|| panic!("{said}"));
  let (edits, adds) = (said.find("A edits a").unwrap(), said.find("A adds new").unwrap());
  assert!(edits < note && note < adds, "under `A edits a`: {said}");
  assert_eq!(said.matches("written before it was put on top of").count(), 1, "{said}");
}

/// Fifty-seventh round: a push that landed on a newer tip and was not heard back from, then
/// `nv git reset --hard HEAD~1` past the commit it carried and a commit of something else. The
/// next push caught up and pushed the new commit as made again in place of the one that landed,
/// which took back its line and its file on the ref, and said nothing of either. A push heard back
/// from is refused for a commit made again, and the sync names what it takes back; so is this one.
#[test]
fn a_commit_made_again_after_a_push_not_heard_back_from_takes_nothing_back_unsaid() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("made-again-after-unheard");
  assert_eq!(run("w2", "perl -pi -e 's/^6$/W2/' a.txt && $NV git commit -qam w2 && $NV git push -q").0, 0);
  run(
    "w1",
    "echo W1 >> b.txt && echo x > x.txt && $NV git add x.txt && $NV git commit -qam w1 && NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; true",
  );
  assert!(root.join("w1/.nv/pushing").exists(), "killed before it heard");
  run("w1", "$NV git reset -q --hard HEAD~1 && echo W1b > c.txt && $NV git add c.txt && $NV git commit -qm w1b");
  let (code, said) = run("w1", "$NV push .");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("made again"), "{said}");
  // The sync takes back what the commit made again took back, and names it.
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("taken back") && said.contains("x.txt") && said.contains("b.txt"), "{said}");
}

/// Fifty-seventh round: a file a writer saved while a sync wrote the files of what it caught up
/// with, before the sync reached it, was written over with the ref's version, and the edit was in
/// no state; so was a file made at a path the ref brings. A restore keeps such a file, and a sync
/// finishing one cut short merges it: so does a sync not cut short. One nv may not read is
/// refused before anything is written.
#[test]
fn a_file_saved_while_a_sync_writes_is_the_writers() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("saved-while-sync-writes");
  assert_eq!(run("w2", "echo W2 >> b.txt && echo W2 > c.txt && $NV git add c.txt && $NV git commit -qam w2 && $NV git push -q").0, 0);
  let (code, said) =
    run("w1", "(NV_PAUSE_AT=arrive-writing $NV sync . 2>&1 & sleep 1; echo the-writers-edit > b.txt; echo the-writers-file > c.txt; wait)");
  assert_eq!(code, 0, "{said}");
  let b = std::fs::read_to_string(root.join("w1/b.txt")).unwrap();
  let c = std::fs::read_to_string(root.join("w1/c.txt")).unwrap();
  assert!(b.contains("the-writers-edit"), "{b}\n{said}");
  assert!(c.contains("the-writers-file"), "{c}\n{said}");
}

/// Fifty-seventh round: a second checkout of a workspace's store, on the same branch, went to the
/// branch where the first workspace's sync had moved it, to another writer's commit, and took that
/// commit for one of its own not pushed; its commits after took the writer's file off the ref, and
/// nothing said whose it was. Git does not check out a branch another worktree has; nv does not go
/// to commits it did not make, there, as its own.
#[test]
fn a_branch_another_workspace_moved_is_not_taken_for_this_ones() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("shared-branch");
  let (code, said) = run(
    ".",
    "$NV checkout w1/.nv/store main c >/dev/null && $NV remote c $(sed -n 's/^remote //p' w1/.nv/workspace) main >/dev/null && $NV sync c >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "echo LB > fB.txt && $NV git add fB.txt && $NV git commit -qm 'B adds fB' && $NV git push -q").0, 0);
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  let (code, said) = run("c", "$NV git switch -q -c t && $NV git switch -q main");
  let (_, pending) = run("c", "$NV pending .");
  assert!(code != 0 || !pending.contains("fB.txt"), "{said}\n{pending}");
}

/// Fifty-seventh round: a workspace that pushed a commit, went back below it with a reset, and
/// amended the ref's first commit stood on a history no ref reaches: every push and sync after
/// was refused. Amending the ref's tip is refused; so is amending any commit the ref has.
#[test]
fn a_commit_the_ref_has_below_its_tip_is_not_amended() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("amend-below-the-tip");
  assert_eq!(
    run("w1", "echo LA >> a.txt && $NV git commit -qam A1 && echo LA1 >> a.txt && $NV git commit -qam A2 && $NV push . >/dev/null 2>&1").0,
    0
  );
  let (code, said) =
    run("w1", "$NV git reset -q --hard HEAD~1 && echo LA2 >> b.txt && $NV git add -A && $NV git commit -q --amend -m amended");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("cannot amend"), "{said}");
  let (code, said) = run("w1", "$NV git commit -qm on-top && $NV sync . && $NV push .");
  assert_eq!(code, 0, "{said}");
}

/// Fifty-eighth round: commits of the ref taken in with `nv git merge origin/<ref>` were this
/// workspace's own to its sync, which made them again on the ref's tip: another writer's removal
/// pushed since was taken back. Such a merge is refused, with `nv sync` as the way to take them in.
#[test]
fn the_refs_commits_are_not_merged_in_as_this_workspaces_own() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("merge-origin");
  assert_eq!(run("w2", "echo FB > fB.txt && $NV commit . 'B adds fB' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  assert_eq!(run("w1", "echo LA >> a.txt && $NV commit . 'A adds LA' >/dev/null && $NV git fetch -q").0, 0);
  for how in ["--no-edit", "--ff-only", "--no-ff --no-edit"] {
    let (code, said) = run("w1", &format!("$NV git merge -q {how} origin/main"));
    assert_ne!(code, 0, "{how}: {said}");
    assert!(said.contains("nv sync"), "{how}: {said}");
    assert!(!root.join("w1/fB.txt").exists(), "{how}: the merge wrote the ref's file");
  }
  assert_eq!(run("w2", "rm fB.txt && $NV commit . 'B removes fB' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  let (code, said) = run("w1", "$NV sync . && $NV push .");
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV sync . >/dev/null && ls && grep -c LA a.txt");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("fB.txt"), "B's removal was taken back: {said}");
}

/// Fifty-eighth round: a merge commit this workspace made was not among the commits it had made,
/// and going back to its branch was refused as "commits this workspace did not make".
#[test]
fn a_merge_this_workspace_made_is_its_own_to_go_back_to() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("own-merge-switch");
  let (code, said) = run(
    "w1",
    "$NV git switch -q -c t && echo T >> b.txt && $NV git commit -qam on-t && $NV git switch -q main \
     && $NV git merge -q --no-ff --no-edit t && $NV git switch -q -c t2 && echo T2 > c.txt && $NV git add c.txt \
     && $NV git commit -qm on-t2 && $NV git switch main",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w1", "$NV push . --flatten");
  assert_eq!(code, 0, "{said}");
}

/// Fifty-eighth round: an undo of a sync over a file it had nothing to write at, edited and not to
/// be read, stopped there and held the workspace as cut short: nothing could be recorded or
/// committed until the file was made readable. A plain restore goes through but for that file, and
/// says so; the undo does the same.
#[test]
fn an_undo_of_a_sync_over_a_file_that_may_not_be_read_is_done_but_for_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("undo-unreadable");
  let probe = root.join("probe");
  std::fs::write(&probe, "x").unwrap();
  sh(&root, "chmod 000 probe");
  if std::fs::read(&probe).is_ok() {
    eprintln!("a file made unreadable can be read here (root): skipping");
    return;
  }
  assert_eq!(run("w2", "echo k2 > b.txt && $NV commit . 'B changes b' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  assert_eq!(run("w1", "echo 7 >> a.txt && $NV commit . 'A changes a' >/dev/null && $NV sync . >/dev/null 2>&1").0, 0);
  assert_eq!(run("w1", "cat b.txt").1, "k2\n");
  let (code, said) = run("w1", "echo THE-EDIT > a.txt && chmod 000 a.txt && $NV restore . before-sync");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("may not be read") && said.contains("a.txt") && !said.contains("cut short"), "{said}");
  assert_eq!(run("w1", "cat b.txt").1, "x\n");
  let (code, said) = run("w1", "$NV snapshot .");
  assert_ne!(code, 2, "{said}");
  assert!(!said.contains("cut short"), "{said}");
  assert_eq!(run("w1", "chmod 644 a.txt && cat a.txt").1, "THE-EDIT\n");
}

/// Seventy-sixth round: a merge refused as one of the ref's commits, with a commit made after it.
/// The way out the refusal named (a reset to below the merge) took that commit off too, and nothing
/// said so: it was in no commit after the sync, and the push went without it. The commits the
/// reset takes off are named, with where they are kept.
#[test]
fn the_way_out_of_a_refused_merge_names_the_commits_made_after_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("refused-merge-later-commits");
  let (code, said) = run(
    "w1",
    "echo B1 >> b.txt && $NV commit . 'B1' >/dev/null && $NV push . >/dev/null && t1=$($NV git rev-parse HEAD) && $NV git reset -q --hard HEAD~1 \
     && echo B2 > c.txt && $NV commit . 'B2' >/dev/null && $NV git merge -q --no-edit $t1 && echo B3 >> a.txt && $NV commit . 'the later one' >/dev/null",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "echo A1 > d.txt && $NV commit . A1 >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is a merge") && said.contains("the later one"), "the commit made after the merge is not named: {said}");
  // Seventy-eighth round: named by an id that `nv restore` and `nv since` do not take, and by
  // nothing that said how to see what it changed. `nv git show` is named, and shows it.
  let shown = said.lines().find_map(|line| line.split("`nv git show ").nth(1)).and_then(|rest| rest.split('`').next()).map(str::to_string);
  let Some(shown) = shown else { panic!("no `nv git show` named: {said}") };
  let (code, said) = run("w1", &format!("$NV git show --stat {shown}"));
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("the later one") && said.contains("a.txt"), "{said}");
}

/// Ninety-second round (the reviewer of many writers): a merge that brought back a commit of the
/// workspace's own, never pushed, from a line that also had a commit of the ref's. The way out the
/// refusal named (a reset to the merge's first parent) took that commit off too, unsaid: after the
/// sync and the push it was neither on the ref nor on disk. The commits the merge carried that the
/// ref does not have are named, with the way to make them again.
#[test]
fn the_way_out_of_a_refused_merge_names_the_commits_it_carried() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("refused-merge-carried-commits");
  assert_eq!(run("w1", "echo X1 >> a.txt && $NV commit . X1 >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && echo Y1 >> b.txt && $NV commit . Y1 >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run(
    "w1",
    "x1=$($NV git rev-parse HEAD) && $NV sync . >/dev/null && echo K1 > x.txt && $NV commit . 'the carried one' >/dev/null && k=$($NV git rev-parse HEAD) \
     && $NV git reset -q --hard $x1 && echo X2 > x2.txt && $NV commit . X2 >/dev/null && $NV git merge -q --no-edit $k",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "echo Y2 >> b.txt && $NV commit . Y2 >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is a merge") && said.contains("the carried one"), "the commit the merge carried is not named: {said}");
  let merged =
    said.lines().find_map(|line| line.split("`nv git merge --no-edit ").nth(1)).and_then(|rest| rest.split('`').next()).map(str::to_string);
  let Some(merged) = merged else { panic!("no way to bring it in again named: {said}") };
  let undo =
    said.lines().find_map(|line| line.split("(`nv git reset --hard ").nth(1)).and_then(|rest| rest.split('`').next()).map(str::to_string);
  let Some(undo) = undo else { panic!("no undo named: {said}") };
  let (code, said) = run(
    "w1",
    &format!(
      "$NV git reset -q --hard {undo} && $NV sync . >/dev/null && $NV git merge -q --no-edit {merged} && $NV push --flatten . >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w2", "$NV sync . >/dev/null && cat x.txt x2.txt b.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("K1") && said.contains("X2") && said.contains("Y2"), "the ref does not have them all: {said}");
}

/// Ninety-third round (many writers): the commits a refused merge carried were looked for down to
/// the root, so a branch made on the first commit named the first commit too, to be made again; a
/// merge among the commits made after it was named to be shown or made again, which neither `nv
/// git show` nor `git cherry-pick` does, and the commit that merge joined was not named at all.
/// Only the workspace's own commits above the common point are named, merges as merges, and the
/// commits a later merge joined with it.
#[test]
fn a_refused_merge_names_its_own_commits_and_no_older_ones() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("refused-merge-own-commits");
  assert_eq!(run("w1", "echo X1 >> a.txt && $NV commit . X1 >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && echo Y1 >> b.txt && $NV commit . Y1 >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run(
    "w1",
    "x1=$($NV git rev-parse HEAD) && init=$($NV git rev-parse HEAD~1) && $NV sync . >/dev/null \
     && $NV git switch -q -c z $init && echo Z > z.txt && $NV commit . 'made on the first commit' >/dev/null \
     && $NV git switch -q main && $NV git merge -q --no-edit z && k=$($NV git rev-parse HEAD) \
     && $NV git reset -q --hard $x1 && echo X2 > x2.txt && $NV commit . X2 >/dev/null && $NV git merge -q --no-edit $k \
     && $NV git switch -q -c w && echo W > w.txt && $NV commit . 'joined by a later merge' >/dev/null \
     && $NV git switch -q main && $NV git merge -q --no-ff --no-edit w",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "echo Y2 >> b.txt && $NV commit . Y2 >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is a merge") && said.contains("made on the first commit"), "the commit the merge carried is not named: {said}");
  assert!(!said.contains("\"init\""), "a commit below the common point is named: {said}");
  assert!(said.contains("joined by a later merge"), "the commit a later merge joined is not named: {said}");
  assert!(!said.contains("shows how"), "a merge is said to be shown: {said}");
  // Each id named to be shown is one `nv git show` shows.
  for id in said.split("`nv git show ").skip(1).filter_map(|rest| rest.split('`').next()) {
    let (code, shown) = run("w1", &format!("$NV git show --stat {id}"));
    assert_eq!(code, 0, "`nv git show {id}` named and refused: {shown}\n{said}");
  }
}

/// Ninety-fourth round (many writers): a commit of the workspace's own that its push put on a
/// newer tip, kept on a branch, merged back with a branch made on it. The refusal of the merge named
/// it among the commits the ref does not have, to be made again: the ref has it, made again, and
/// `git cherry-pick` of it put back what another writer had since taken off the ref.
#[test]
fn a_refused_merge_does_not_name_a_commit_the_ref_has_made_again() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("refused-merge-copied");
  assert_eq!(run("w1", "echo X1 >> a.txt && $NV commit . 'the copied one' >/dev/null && $NV git branch z").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && echo Y1 >> b.txt && $NV commit . Y1 >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run(
    "w1",
    "$NV push . >/dev/null && $NV sync . >/dev/null && x=$($NV git rev-parse HEAD) && $NV git switch -q z && echo Z > z.txt && $NV commit . 'made on z' >/dev/null \
     && $NV git switch -q main && $NV git merge -q --no-ff --no-edit z && k=$($NV git rev-parse HEAD) \
     && $NV git reset -q --hard $x~1 && echo X2 > x2.txt && $NV commit . X2 >/dev/null && $NV git merge -q --no-edit $k",
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(run("w2", "$NV sync . >/dev/null && echo Y2 >> b.txt && $NV commit . Y2 >/dev/null && $NV push . >/dev/null").0, 0);
  let (code, said) = run("w1", "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is a merge") && said.contains("made on z"), "{said}");
  assert!(!said.contains("the copied one"), "a commit the ref has made again is named to be made again: {said}");
}

/// Ninety-second round (the server's adversary): a commit that changes more than 1,000 files the
/// rules merge by union was sent, and the server refused its statement as not well formed (400),
/// every time, without saying why. The client refuses it before sending anything, and says the
/// bound and the way on.
#[test]
fn a_push_of_more_union_files_than_the_server_takes_is_refused_before_it_is_sent() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("union-bound");
  let (code, said) = run(
    "w1",
    "mkdir u && echo 'u/* merge=union' > .gitattributes && i=0; while [ $i -le 1000 ]; do echo $i > u/$i.txt; i=$((i+1)); done; \
     $NV commit . rules >/dev/null && $NV push . >/dev/null && i=0; while [ $i -le 1000 ]; do echo more >> u/$i.txt; i=$((i+1)); done; $NV commit . many >/dev/null && $NV push .",
  );
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("1,000") && said.contains("union") && said.contains("Nothing was sent"), "{said}");
  assert!(!said.contains("not well formed"), "{said}");
}

/// Fifty-ninth round: beside Git, the ref's commits taken in with Git's own `git pull --no-rebase`
/// were in a merge commit that sync took for this workspace's own work, and made again on the
/// ref's tip as its changes against its first parent: another writer's revert pushed since was
/// taken back. Such a sync is refused before anything is written, with the way to take them in.
#[test]
fn a_git_merge_of_the_refs_commits_is_not_made_again_on_the_ref() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-git-merge-of-ref");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(root.join("a")).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{}/t/git-merge-of-ref-{unique}", server.trim_end_matches('/'));
  let nv = env!("CARGO_BIN_EXE_nv");
  let run = |dir: &str, script: &str| -> (i32, String) {
    let out = common::bounded(
      Command::new("sh")
        .arg("-c")
        .arg(format!("{{ {script}; }} 2>&1"))
        .current_dir(root.join(dir))
        .env("NV", nv)
        .env("URL", &url)
        .env("GIT_AUTHOR_NAME", dir)
        .env("GIT_AUTHOR_EMAIL", "a@example.com")
        .env("GIT_COMMITTER_NAME", dir)
        .env("GIT_COMMITTER_EMAIL", "c@example.com")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null"),
    );
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let ok = |dir: &str, script: &str| {
    let (code, said) = run(dir, script);
    assert_eq!(code, 0, "{script}: {said}");
    said
  };
  ok(
    "a",
    "git init -q -b main . && printf '1\\n2\\n3\\n' > m && echo c > c && git add -A && git commit -qm init \
     && $NV adopt . >/dev/null && $NV remote . $URL main >/dev/null && $NV push . >/dev/null",
  );
  ok(".", "git clone -q a b && cd b && $NV adopt . >/dev/null && $NV remote . $URL main >/dev/null && $NV sync . >/dev/null");
  ok("a", "printf '1A\\n2\\n3\\n' > m && git commit -qam 'X: A edits m' && $NV push . >/dev/null");
  ok("b", "echo c-B > c && $NV commit . 'B edits c' >/dev/null && git pull -q --no-rebase --no-edit origin main");
  ok("a", "git revert --no-edit HEAD >/dev/null && $NV push . >/dev/null");
  let (code, said) = run("b", "$NV sync . && $NV push .");
  if code == 0 {
    ok("a", "$NV sync . >/dev/null");
    assert_eq!(ok("a", "head -1 m"), "1\n", "the revert was taken back: {said}");
  } else {
    assert!(said.contains("is a merge") && said.contains("nv sync"), "{said}");
    assert_eq!(ok("b", "git status --porcelain; head -1 m"), "1A\n", "{said}");
  }
}

/// Fifty-ninth round: the ref's commits reached by `nv git reset --hard origin/main` (or its id)
/// after a fetch were this workspace's own to `pending` and `rebuild`, and rebuilt and pushed,
/// they took back another writer's removal pushed since. Such a move is refused, as a switch to
/// a branch at commits this workspace did not make is, with `nv sync` as the way to take them in.
#[test]
fn a_reset_to_the_refs_commits_is_not_taken_for_this_workspaces_own() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("reset-origin");
  assert_eq!(run("w2", "echo LB >> b.txt && $NV commit . 'B adds LB' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  assert_eq!(run("w1", "$NV git fetch -q").0, 0);
  for to in ["origin/main", "$($NV git rev-parse origin/main)"] {
    let (code, said) = run("w1", &format!("$NV git reset -q --hard {to}"));
    assert_eq!(code, 128, "{to}: {said}");
    assert!(said.contains("did not make") && said.contains("nv sync"), "{to}: {said}");
    assert_eq!(run("w1", "cat b.txt").1, "x\n", "{to}");
  }
  assert_eq!(run("w2", "echo x > b.txt && $NV commit . 'B removes LB' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  let (code, said) =
    run("w1", "echo LA >> a.txt && $NV commit . 'A adds LA' >/dev/null && $NV sync . >/dev/null && $NV push . && cat b.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("x\n"), "{said}");
}

/// Sixtieth round: as the reset to the ref's commits, a branch made at them (`switch -c t
/// origin/main`, `checkout -b t origin/main`, or the id) went ahead, and its commits were this
/// workspace's own to `pending`, rebuild and push.
#[test]
fn a_branch_made_at_the_refs_commits_is_not_taken_for_this_workspaces_own() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("branch-origin");
  assert_eq!(run("w2", "echo LB >> b.txt && $NV commit . 'B adds LB' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  assert_eq!(run("w1", "$NV git fetch -q").0, 0);
  for (n, how) in ["switch -q -c", "checkout -q -b"].into_iter().enumerate() {
    for (m, to) in ["origin/main", "$($NV git rev-parse origin/main)"].into_iter().enumerate() {
      let (code, said) = run("w1", &format!("$NV git {how} t{n}{m} {to}"));
      assert_eq!(code, 128, "{how} {to}: {said}");
      assert!(said.contains("did not make") && said.contains("nv sync"), "{how} {to}: {said}");
      assert_eq!(run("w1", "cat b.txt").1, "x\n", "{how} {to}");
      assert_eq!(run("w1", "$NV git branch --show-current").1, "main\n", "{how} {to}");
      assert_ne!(run("w1", &format!("$NV git rev-parse -q --verify t{n}{m}")).0, 0, "{how} {to}: the branch was made");
    }
  }
}

/// Sixtieth round: after `nv git reset --hard` (or `--soft`) to a commit below another writer's
/// push the workspace had caught up with, a state from before that catching-up was gone back to:
/// the reset's commit was where the workspace stood, and the state, on it too, was taken to
/// stand on where the workspace is. Its files were the other writer's removal undone, and the
/// next push put the line back on the ref.
#[test]
fn a_state_from_before_the_last_sync_is_not_gone_to_after_a_reset_below_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for mode in ["--hard", "--soft"] {
    let (_root, run) = two_writers(&format!("reset-below-sync{mode}"));
    assert_eq!(run("w2", "echo LB >> b.txt && $NV commit . 'B adds LB' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
    let (code, said) = run(
      "w1",
      "$NV sync . >/dev/null && echo LA >> a.txt && $NV commit . 'A adds LA' >/dev/null && $NV push . >/dev/null && $NV mark . s",
    );
    assert_eq!(code, 0, "{said}");
    assert_eq!(
      run("w2", "$NV sync . >/dev/null && echo x > b.txt && $NV commit . 'B removes LB' >/dev/null && $NV push . >/dev/null 2>&1").0,
      0
    );
    assert_eq!(run("w1", "$NV sync . >/dev/null && cat b.txt").1, "x\n");
    let (code, said) = run("w1", &format!("$NV git reset -q {mode} $($NV git log --format=%H | tail -1)"));
    assert_eq!(code, 0, "{mode}: {said}");
    let (code, said) = run("w1", "$NV restore . s");
    assert_ne!(code, 0, "{mode}: {said}");
    assert!(said.contains("before this workspace last caught up"), "{mode}: {said}");
    assert!(!run("w1", "cat b.txt").1.contains("LB"), "{mode}");
  }
}

/// Sixty-sixth round (seed 9914 of the sixty-fifth, reduced): after `nv git reset --hard` below a
/// commit the workspace pushed, on top of another writer's, the snapshot taken as that commit was
/// made was gone back to with the workspace left on the reset's commit: its files were the other
/// writer's commit made again as this workspace's own, and once that writer had taken its line
/// out, the next push put it back on the ref.
#[test]
fn a_snapshot_below_what_was_pushed_is_not_gone_to_as_ones_own_after_a_hard_reset() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for to in ["~1", "snapshot"] {
    let (_root, run) = two_writers(&format!("snapshot-below-pushed-{}", to.len()));
    assert_eq!(run("w2", "echo LB >> b.txt && $NV commit . 'B adds LB' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
    let (code, said) =
      run("w1", "$NV sync . >/dev/null && echo LA >> a.txt && $NV commit . 'A adds LA' >/dev/null && $NV push . >/dev/null");
    assert_eq!(code, 0, "{said}");
    let snapshot = run("w1", "$NV log . | grep ' snapshot ' | tail -1 | awk '{print $3}'").1.trim().to_string();
    let (code, said) = run("w1", "$NV git reset -q --hard $($NV git log --format=%H | tail -1)");
    assert_eq!(code, 0, "{said}");
    let state = if to == "~1" { "~1".to_string() } else { snapshot };
    let (restored, said) = run("w1", &format!("$NV restore . {state}"));
    assert_eq!(
      run("w2", "$NV sync . >/dev/null && grep -v LB b.txt > t && mv t b.txt && $NV commit . 'B removes LB' >/dev/null && $NV push . >/dev/null 2>&1").0,
      0
    );
    let (code, pushed) =
      run("w1", "echo A2 >> a.txt && $NV commit . 'A more' >/dev/null && ($NV push . || ($NV sync . && $NV push .)) 2>&1");
    assert_eq!(code, 0, "{to} (restore {restored}: {said}): {pushed}");
    assert!(!run("w2", "$NV sync . >/dev/null && cat b.txt").1.contains("LB"), "{to} (restore {restored}: {said}): {pushed}");
    assert!(run("w2", "cat a.txt").1.contains("LA\nA2"), "{to}");
  }
}

/// Fifty-ninth round: a sync and a push went ahead in the middle of an `nv git merge` that
/// stopped on a conflict, as `nv commit` and Git's own pull do not.
#[test]
fn nothing_is_synced_or_pushed_in_the_middle_of_a_merge_that_stopped() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (root, run) = two_writers("sync-in-merge");
  let (code, said) = run(
    "w1",
    "$NV git switch -q -c t && sed -i 's/^3$/3t/' a.txt && $NV git commit -qam on-t && $NV git switch -q main \
     && sed -i 's/^3$/3m/' a.txt && $NV git commit -qam on-main && $NV git merge -q --no-edit t",
  );
  assert_ne!(code, 0, "{said}");
  assert_eq!(run("w2", "echo FB > fB.txt && $NV commit . 'B adds fB' >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  for what in ["sync", "push"] {
    let (code, said) = run("w1", &format!("$NV {what} ."));
    assert_ne!(code, 0, "{what}: {said}");
    assert!(said.contains("not concluded"), "{what}: {said}");
  }
  assert!(!root.join("w1/fB.txt").exists());
}

/// Fifty-ninth round: a commit `nv git fetch` brought was "not a valid object name" by its Git id
/// until something had named `origin/main`.
#[test]
fn a_fetched_commit_is_found_by_its_git_id() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("fetched-id");
  let (code, id) =
    run("w2", "echo LB >> b.txt && $NV commit . 'B adds LB' >/dev/null && $NV push . >/dev/null 2>&1 && $NV git rev-parse HEAD");
  assert_eq!(code, 0, "{id}");
  let id = id.trim();
  let (code, said) = run("w1", &format!("$NV git fetch -q && $NV git cat-file -t {id} && $NV git log --format=%s -1 {id}"));
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, "commit\nB adds LB\n");
}

/// Fifty-ninth round: `nv remote` given the ref the workspace already follows forgot where it
/// stood there: an amend of the ref's commit went through (and, of its first, every push and sync
/// after was refused), and `restore pushed` said the workspace had never pushed.
#[test]
fn the_same_ref_given_again_keeps_where_the_workspace_stands() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("remote-again");
  let (code, url) = run("w2", "sed -n 's/^remote //p' .nv/workspace");
  assert_eq!(code, 0, "{url}");
  let url = url.trim().to_string();
  assert!(url.starts_with("http"), "{url}");
  assert_eq!(run("w2", &format!("$NV remote . {url} main >/dev/null")).0, 0);
  let (code, said) = run("w2", "echo L >> a.txt && $NV git commit -q -a --amend -m amended");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("cannot amend"), "{said}");
  let (code, said) = run("w2", "$NV git checkout -q -- a.txt; $NV restore . pushed");
  assert_eq!(code, 0, "{said}");
}

/// A sync killed once it had taken a writer's save out of its path, and finished by the next sync:
/// what it took out is moved from `.nv/writing` to `.nv/aside`, or is in a state, and nothing of
/// it is left where no command looks (sixty-fourth round: the finishing sync wrote nothing, never
/// looked in `.nv/writing`, and the save stayed there unnamed through snapshot, commit and push).
#[test]
fn a_save_taken_out_by_a_sync_killed_after_its_exchange_is_kept_by_the_finishing_sync() {
  let Some((root, url)) = shared_file("sync-cut-save-in-writing") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main d >/dev/null 2>&1 && cd c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null 2>&1 && cd ../d && ( (NV_NO_WATCH=1 NV_PAUSE_AT=arrive-placing NV_DIE_AT=arrive-written $NV sync . > ../sync.out 2>&1; echo end >> ../sync.out) & ) && sleep 1 && echo SAVED > .a.tmp && mv -f .a.tmp a.txt && while ! grep -q '^end$' ../sync.out; do sleep 1; done && NV_NO_WATCH=1 $NV sync . 2>&1; echo in-writing: $(grep -rl SAVED .nv/writing 2>/dev/null); echo in-aside: $(grep -rl SAVED .nv/aside 2>/dev/null | wc -l)"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("in-writing:\n"), "the save was left in .nv/writing: {said}");
  assert!(
    said.contains("in-aside: 1") || said.contains("checkout <store> "),
    "the save is neither aside nor said to be in a state: {said}"
  );
}

/// A Git commit made while `nv restore . before-sync` finishes one that was killed after writing
/// some of its files: what the killed one wrote is put back as Git's commit stands on, as what this
/// one wrote is (sixty-fourth round: only what the finishing run wrote was put back, the file the
/// killed run had written went into Git's commit as a revert, and B's push took A's work off the
/// ref).
#[test]
fn beside_git_a_git_commit_while_a_killed_restore_is_finished_does_not_revert_what_it_stands_on() {
  let Some((root, url)) = shared_file("git-commit-finishing-restore") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && $NV sync . >/dev/null && echo mine > u.txt && NV_NO_WATCH=1 NV_DIE_AT=restore-swapped $NV restore . before-sync >/dev/null 2>&1; echo killed: && (cat a.txt b.txt 2>&1; true) && ( (NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . before-sync > ../restore.out 2>&1; echo end >> ../restore.out) & ) && sleep 3 && git commit -qam mid && while ! grep -q '^end$' ../restore.out; do sleep 1; done && cat ../restore.out && echo mid: && (git show HEAD:a.txt HEAD:b.txt 2>&1; true) && $NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1; cd ../c && $NV sync . >/dev/null 2>&1; echo ref: && cat a.txt b.txt"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (_, on_ref) = said.split_once("ref:\n").unwrap_or_default();
  assert!(on_ref.starts_with("theirs\ntheirs\n"), "A's work was taken off the ref: {said}");
}

/// Sixty-fourth round: a `git commit -am` after `nv restore <dir> before-sync` was killed took in
/// the files the undo had half written; finishing the undo then moved Git back to before the sync,
/// and Git's commit was on no branch. The undo is not finished over it: nothing is written, Git
/// keeps its commit, and the way on is said.
#[test]
fn beside_git_a_git_commit_after_a_killed_restore_is_not_dropped_by_finishing_it() {
  let Some((root, url)) = shared_file("git-commit-after-killed-restore") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && $NV sync . >/dev/null && echo mine > shared.txt && NV_NO_WATCH=1 NV_DIE_AT=restore-swapped NV_NO_GUARD_GOING_BACK=1 $NV restore . before-sync >/dev/null 2>&1; git commit -qam mid && NV_NO_WATCH=1 NV_NO_GUARD_GOING_BACK=1 $NV restore . before-sync > ../said 2>&1; echo rc=$? && cat ../said && echo head: && git log --format=%s -1 && $NV push . 2>&1; echo push=$? && git reset -q --soft $(grep -o 'git reset --soft [0-9a-f]*' ../said | cut -d' ' -f4) && NV_NO_WATCH=1 NV_NO_GUARD_GOING_BACK=1 $NV restore . before-sync >/dev/null 2>&1; echo again=$? && echo files: && cat a.txt shared.txt | head -2 && git log --format=%s -1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("rc=2"), "the undo was finished over Git's commit: {said}");
  assert!(said.contains("git reset --soft"), "{said}");
  assert!(said.contains("head:\nmid\n"), "Git's commit was dropped: {said}");
  assert!(!said.contains("push=0"), "a push went ahead with the undo half done: {said}");
  // The way out said: back where the undo began, it is finished, with the edit made before it kept.
  assert!(said.contains("again=0\nfiles:\none\nline 1\nfirst\n"), "{said}");
}

/// Sixty-fourth round: a sync killed before it wrote a file the ref changed; a directory Git is
/// told to leave out made where that file was; the sync that finished the one cut short went
/// past it, where a sync begun then refuses, and the next commit removed the ref's file from the
/// ref. Refused as a sync begun then is, with the directory as it was.
#[test]
fn beside_git_a_finishing_sync_refuses_what_is_left_out_where_the_ref_brings_a_file() {
  let Some((root, url)) = shared_file("finishing-sync-left-out-dir") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && NV_NO_WATCH=1 NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; rm a.txt && mkdir a.txt && echo precious > a.txt/keep && echo a.txt/ >> .git/info/exclude && NV_NO_WATCH=1 $NV sync . 2>&1; echo rc=$? && cat a.txt/keep && $NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1; cd ../c && $NV sync . >/dev/null 2>&1; echo ref: && cat a.txt"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("a.txt/keep") && !said.contains("rc=0"), "the finishing sync went past what is left out: {said}");
  assert!(said.contains("precious\n"), "{said}");
  assert!(said.ends_with("ref:\ntheirs\n"), "the ref's file was taken off the ref: {said}");
}

/// Sixty-fourth round: a sync killed, then the commit the workspace stands on, which the ref has,
/// amended with Git. Every command was refused, the sync that finishes the one cut short as well,
/// with nothing to say how to get out. Said; and that way finishes it.
#[test]
fn beside_git_a_sync_cut_short_and_an_amend_of_what_the_ref_has_says_the_way_out() {
  let Some((root, url)) = shared_file("cut-sync-then-amend") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && cd ../c && echo theirs > a.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null && cd ../d && NV_NO_WATCH=1 NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; echo mine > shared.txt && git commit -q --amend --no-edit -a && NV_NO_WATCH=1 $NV sync . 2>&1; echo rc=$? && git reset -q --soft 'HEAD@{{1}}' && NV_NO_WATCH=1 $NV sync . >/dev/null 2>&1; echo again=$? && cat a.txt shared.txt | head -2"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("git reset --soft HEAD@{1}"), "{said}");
  assert!(said.ends_with("again=0\ntheirs\nmine\n"), "{said}");
}

/// A workspace whose push was not heard back from does not follow another ref until it hears back:
/// the push is asked after, and withdrawn, where it was sent, and followed elsewhere first the
/// question went to the new ref while the sending held on its way landed on the old one, though
/// its commit had been taken back (seventy-fifth round). A fork made of it is not held to that:
/// the push is the parent's, and the fork's copy of the note does not name the sending, so the
/// fork never withdraws what the parent sent.
#[test]
fn a_push_not_heard_back_from_keeps_its_workspace_on_its_ref_but_not_a_fork() {
  let Some((root, url)) = shared_file("unheard-elsewhere") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && cd p && echo LP >> a.txt && $NV commit . X >/dev/null && (NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; true) && cd .. && $NV remote p {url} other 2>&1; echo remote=$?; $NV fork p f >/dev/null 2>&1 && $NV remote f {url} other 2>&1; echo fork=$?; wc -w < f/.nv/pushing; wc -w < p/.nv/pushing"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("following another ref is refused") && !said.contains("remote=0"), "{said}");
  assert!(said.contains("fork=0"), "{said}");
  let words: Vec<&str> = said.lines().rev().take(2).map(str::trim).collect();
  assert_eq!(words, ["6", "5"], "the parent's note names its sending, the fork's does not: {said}");
}

/// A push to a ref not there yet, not heard back from, is not put aside for a new sending: it is
/// sent again first, and settled, before anything more is sent (seventy-sixth round: the next push
/// named a new sending in the note, the first was never withdrawn, and arriving after the writer
/// had taken its commit back and been told it never lands, it landed).
#[test]
fn a_push_to_a_new_ref_not_heard_back_from_is_settled_before_a_new_sending() {
  let Some((root, url)) = shared_file("new-ref-unheard") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && cd p && $NV remote . {url} feat >/dev/null 2>&1 && echo AA >> a.txt && $NV commit . AA >/dev/null && (NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true) && first=$(cat .nv/pushing) && echo AB >> a.txt && $NV commit . AB >/dev/null && (NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true) && set -- $first && curl -s -X POST -H \"Authorization: Bearer $NV_TOKEN\" \"{url}/withdraw/feat?sent=$2&sending=$6\"; echo"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("\"withdrawn\":true"), "the first sending was left unsettled, and could still land: {said}");
  assert!(said.contains("\"landed\":true"), "{said}");
}

/// A workspace that went back below a commit it pushed, and made nothing since, is not told it
/// made the commit again, nor that a sync takes back what was taken back: the sync brings the
/// commit back, as the ref only goes forward (seventy-fifth round: the refusal said "made again
/// (an amend, or a reset and a commit)" and that `nv sync` takes back what they took back).
#[test]
fn a_push_after_a_reset_below_a_pushed_commit_says_the_sync_brings_it_back() {
  let Some((root, url)) = shared_file("reset-below-pushed") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && cd p && echo A1 >> a.txt && $NV commit . A1 >/dev/null && echo A2 >> a.txt && $NV commit . A2 >/dev/null && $NV push . >/dev/null 2>&1 && $NV git reset -q --hard HEAD~1 && $NV push . 2>&1; echo push=$?; $NV sync . >/dev/null 2>&1; grep -c A2 a.txt"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("push=0"), "{said}");
  assert!(!said.contains("made again") && said.contains("gone back below") && said.contains("brings it back"), "{said}");
  assert!(said.trim_end().ends_with('1'), "the sync brought it back, as said: {said}");
}

/// A push not sent whose commit a sync then put on a newer tip is withdrawn, and the commit as the
/// sync made it is pushed; nothing was taken back, and that is not what is said (seventy-fifth
/// round: "what it sent was taken back here since", after a sync and nothing else).
#[test]
fn a_push_not_sent_whose_commit_a_sync_put_on_a_newer_tip_does_not_say_it_was_taken_back() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("unsent-synced");
  assert_eq!(run("w1", "$NV sync . >/dev/null").0, 0);
  run("w1", "echo AA > aa.txt && $NV commit . aa >/dev/null && NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true");
  assert_eq!(run("w2", "$NV sync . >/dev/null 2>&1; echo BB > bb.txt && $NV commit . bb >/dev/null && $NV push . >/dev/null 2>&1").0, 0);
  assert_eq!(run("w1", "$NV sync . >/dev/null 2>&1").0, 0);
  let (code, said) = run("w1", "$NV push . 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("withdrawn") && !said.contains("taken back here"), "{said}");
  assert!(said.contains("put on a newer tip by a sync"), "{said}");
  let (_, ref_has) = run("w2", "$NV sync . >/dev/null 2>&1; $NV git log --format=%s");
  assert_eq!(ref_has.lines().filter(|l| *l == "aa").count(), 1, "{ref_has}");
}

/// Eighty-fifth round: a push to begin a ref, cut before it was heard back from; the commit taken
/// back, and the push that withdrew it killed before the answer came; the commit brought back. Every
/// push after sent the withdrawn sending again, was answered "withdrawn", and said it had been sent
/// again and not settled: the ref was never begun.
#[test]
fn a_push_to_begin_a_ref_whose_withdrawal_was_not_heard_is_not_stuck() {
  let Some((root, url)) = shared_file("withdrawn-unheard") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && cd p && $NV remote . {url} feat >/dev/null 2>&1 && echo F1 > f1.txt && $NV commit . F1 >/dev/null && (NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true) && f1=$($NV git rev-parse HEAD) && $NV git reset -q --hard HEAD~1 && (NV_DIE_AT=withdraw-sent $NV push . >/dev/null 2>&1; true) && $NV git reset -q --hard $f1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, pushed) = script(&root.join("p"), "$NV push . 2>&1");
  assert_eq!(code, 0, "{pushed}");
  let (code, said) = script(&root, &format!("$NV clone {url} feat o >/dev/null 2>&1 && cat o/f1.txt"));
  assert_eq!((code, said.trim()), (0, "F1"), "{pushed}");
}

/// Eighty-sixth round: a push to begin a ref, not heard back from, was sent again after another
/// writer had begun the ref; it landed on the other writer's commit. The push said it had been sent
/// again and not settled, nothing more sent; and the push after counted the commit among those it
/// pushed.
#[test]
fn a_push_to_begin_a_ref_sent_again_onto_another_writers_beginning_settles() {
  let Some((root, url)) = shared_file("begin-resent-rebased") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main a >/dev/null 2>&1 && $NV clone {url} main b >/dev/null 2>&1 && $NV remote a {url} feat >/dev/null 2>&1 && $NV remote b {url} feat >/dev/null 2>&1 && echo F1 > a/f1.txt && $NV commit a F1 >/dev/null && (NV_DIE_AT=push-noted $NV push a >/dev/null 2>&1; true) && echo G1 > a/g1.txt && $NV commit a G1 >/dev/null && echo B1 > b/b1.txt && $NV commit b B1 >/dev/null && $NV push b >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, pushed) = script(&root.join("a"), "$NV push . 2>&1");
  assert_eq!(code, 0, "{pushed}");
  assert!(!pushed.contains("not settled"), "{pushed}");
  let (code, again) = script(&root.join("a"), "$NV push . 2>&1");
  assert_eq!(code, 0, "{pushed}\n---\n{again}");
  assert!(again.contains("nothing to push"), "{pushed}\n---\n{again}");
  let (code, said) = script(&root, &format!("$NV clone {url} feat o >/dev/null 2>&1 && cd o && $NV git log --format=%s | tr '\\n' ';'"));
  assert_eq!((code, said.trim()), (0, "G1;F1;B1;first;"), "{pushed}\n---\n{again}");
}

/// Eighty-sixth round: `nv git push origin feat` from the branch `main` of a workspace that pushes
/// to `feat` pushed main's commit to feat. Git has no branch feat there to push, and refuses.
#[test]
fn a_git_push_naming_the_ref_from_another_branch_is_refused() {
  let Some((root, url)) = shared_file("git-push-other-branch") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && $NV remote p {url} feat >/dev/null 2>&1 && echo F1 > p/f1.txt && $NV commit p F1 >/dev/null && cd p && $NV git push origin feat 2>&1; echo rc=$?"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("rc=125") && said.contains("not supported"), "{said}");
  let (code, said) = script(&root, &format!("$NV clone {url} feat o 2>&1; echo rc=$?"));
  assert!(code == 0 && !said.contains("rc=0"), "the ref was begun: {said}");
  let (code, said) = script(&root.join("p"), "$NV git push origin HEAD 2>&1");
  assert_eq!(code, 0, "{said}");
}

/// A workspace made to follow a ref not there yet goes back to a commit of its own: the history
/// under it is the workspace's already, unpushed as it is, and the move makes nothing its own that
/// was not (seventy-fifth round: `reset --hard HEAD~1` to its own commit was refused, naming the
/// commit the clone began at as made elsewhere).
#[test]
fn a_workspace_on_a_new_ref_goes_back_to_its_own_commit() {
  let Some((root, url)) = shared_file("new-ref-reset") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main && $NV push . >/dev/null && cd .. && $NV clone {url} main p >/dev/null 2>&1 && $NV remote p {url} feat >/dev/null && cd p && echo F1 > f1.txt && $NV commit . F1 >/dev/null && echo F2 > f2.txt && $NV commit . F2 >/dev/null && $NV git reset -q --hard HEAD~1 2>&1; echo reset=$?; $NV git log --format=%s | head -1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("reset=0") && said.trim_end().ends_with("F1"), "{said}");
}

/// Seventy-seventh round: a push the server refused before reading it (403: the ref is under
/// promotion, or the key may only read) left the note of a push not heard back from. Nothing of
/// it could have landed; yet `nv remote` to another ref and `restore pushed` were refused, and
/// the workspace stood stuck until the rule was taken off. A refusal is an answer.
#[test]
fn a_push_refused_before_it_was_read_is_heard_back_from() {
  let Some((root, url)) = shared_file("refused-heard") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  let run = |who: &str, text: &str| script(&root, &format!("export NV_KEYS=\"$PWD/keys-{who}\"; unset NV_TOKEN; {text}"));
  let ok = |who: &str, text: &str| {
    let (code, said) = run(who, text);
    assert_eq!(code, 0, "{who}: {text}: {said}");
    said
  };
  ok("admin", &format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  let key = ok("admin", &format!("$NV grant {url} r read 2>/dev/null"));
  ok("r", &format!("printf '%s' '{}' | $NV key {url} >/dev/null", key.trim()));
  ok(
    "admin",
    &format!(
      "$NV git init -q -b main m && echo one > m/f && $NV commit m first >/dev/null && $NV remote m {url} main >/dev/null && $NV push m >/dev/null 2>&1"
    ),
  );
  ok("admin", &format!("$NV team rule {url} main promoted"));
  // Under the rule: the push is refused, and heard back from.
  let (code, said) = run("admin", "echo two > m/f && $NV commit m two >/dev/null && $NV push m 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("promot"), "{said}");
  assert!(!root.join("m/.nv/pushing").exists(), "{said}");
  let pending = ok("admin", "$NV pending m 2>&1");
  assert!(!pending.contains("not heard back"), "{pending}");
  // As the refusal says: to another ref, where the push lands.
  ok("admin", &format!("$NV remote m {url} dev >/dev/null && $NV push m >/dev/null 2>&1"));
  // A key that may only read: refused, and heard back from.
  ok("r", &format!("$NV clone {url} dev c >/dev/null 2>&1"));
  let (code, said) = run("r", "echo three > c/f && $NV commit c three >/dev/null && $NV push c 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(!root.join("c/.nv/pushing").exists(), "{said}");
  let pending = ok("r", "$NV pending c 2>&1");
  assert!(!pending.contains("not heard back"), "{pending}");
}

/// Seventy-eighth round: under the rule, a push cut short once it was noted (killed before it was
/// sent, or held on its way) was sent again and refused before it was read; the first sending may
/// still come, so the note stayed, and `nv remote` to another ref and `restore pushed` were refused
/// for good. Refused so, the sending is withdrawn, which the server takes under the rule: it never
/// lands, and the workspace may go where the refusal sends it.
#[test]
fn a_push_cut_short_under_the_rule_is_withdrawn_when_sent_again() {
  let Some((root, url)) = shared_file("cut-under-rule") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  let run = |text: &str| script(&root, &format!("export NV_KEYS=\"$PWD/keys-admin\"; unset NV_TOKEN; {text}"));
  let ok = |text: &str| {
    let (code, said) = run(text);
    assert_eq!(code, 0, "{text}: {said}");
    said
  };
  ok(&format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  ok(&format!(
    "$NV git init -q -b main m && echo one > m/f && $NV commit m first >/dev/null && $NV remote m {url} main >/dev/null && $NV push m >/dev/null 2>&1"
  ));
  ok(&format!("$NV team rule {url} main promoted"));
  run("echo two > m/f && $NV commit m two >/dev/null && NV_DIE_AT=push-noted $NV push m >/dev/null 2>&1");
  assert!(root.join("m/.nv/pushing").exists());
  let (code, said) = run("$NV push m 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("promot"), "{said}");
  assert!(!root.join("m/.nv/pushing").exists(), "{said}");
  // As the refusal says: to another ref, where the push lands; main never has it.
  ok(&format!("$NV remote m {url} dev >/dev/null && $NV push m >/dev/null 2>&1"));
  ok(&format!("$NV team rule {url} main promoted >/dev/null; true"));
  let said = ok(&format!("$NV clone {url} main v >/dev/null 2>&1 && cat v/f"));
  assert_eq!(said, "one\n");
}

/// Seventy-seventh round: after a sync cut short before Git was brought along, `nv since`,
/// `nv snapshot` and `nv mark` moved Git's branch to the ref's commit, under a `git commit` that
/// waited in its editor: Git's commit then failed ("cannot lock ref 'HEAD'"), and its message was
/// lost. What records or looks takes in what Git did, and never moves Git; a command that builds
/// on where the workspace stands brings Git along.
#[test]
fn beside_git_a_look_or_a_record_does_not_move_gits_branch() {
  let Some((root, url)) = shared_file("look-moves-git") else { return };
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV push . >/dev/null && cd .. && git clone -q repo d && cd d && $NV adopt . >/dev/null && $NV remote . {url} main >/dev/null && $NV sync . >/dev/null && cd ../c && echo c >> a.txt && git commit -qam 'c 2' && $NV push . >/dev/null && cd ../d && (NV_DIE_AT=arrive-head $NV sync . >/dev/null 2>&1; true) && git rev-parse HEAD > ../before && $NV mark . x 2>&1; echo mine > mine.txt; $NV snapshot . 2>&1; $NV since . x 2>&1; git rev-parse HEAD | diff ../before - && echo same"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.lines().any(|line| line == "same"), "{said}");
  assert!(!said.contains("Git brought along"), "{said}");
  // The next command that builds on where the workspace stands brings Git along.
  let (code, said) = script(&root.join("d"), "$NV sync . 2>&1 && git log -1 --format=%s && cat mine.txt");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("c 2\nmine\n"), "{said}");
}

/// Seventy-seventh round: a sync cut short, an edit made, and the sync that finishes it killed once
/// it had made a state of the edit and stood the workspace on it. The next run found nothing new
/// against where the workspace stood, and the state was named by nothing `nv log` lists: once the
/// file was edited again, the edit could not be gone back to.
#[test]
fn an_edit_carried_by_a_killed_sync_is_in_a_state_the_log_names() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("carried-named");
  assert_eq!(run("w2", "echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  for point in ["carried-head", "arrive-written"] {
    run(
      "w1",
      &format!(
        "echo mine-{point} > c.txt && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; echo kept-{point} > e.txt; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; echo later > e.txt; $NV sync . >/dev/null 2>&1; true"
      ),
    );
    let (_, found) = run(
      "w1",
      &format!(
        "for k in $($NV log . 2>/dev/null | grep -oE '[0-9a-f]{{64}}' | sort -u); do rm -rf ../ck; $NV checkout .nv/store $k ../ck >/dev/null 2>&1 && cat ../ck/e.txt 2>/dev/null; done | grep -cx kept-{point}"
      ),
    );
    assert_ne!(found.trim(), "0", "{point}: the edit is in no state the log names");
    // The next round of the loop starts from a ref that moved again.
    assert_eq!(
      run(
        "w2",
        &format!("$NV sync . >/dev/null 2>&1; echo again-{point} >> b.txt && $NV commit . again >/dev/null && $NV push . >/dev/null")
      )
      .0,
      0
    );
  }
}

/// Seventy-seventh round: while a sync was cut short, `nv remote` to another ref was taken, and
/// the next command finished the arrival of the old ref's commit onto the new one: every sync was
/// then refused by the server, every push given its raw refusal. A workspace in the middle of
/// arriving at one ref is not pointed at another until the arrival is done.
#[test]
fn a_workspace_is_not_pointed_at_another_ref_while_a_sync_is_cut_short() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("remote-while-cut");
  assert_eq!(run("w2", "echo theirs > b.txt && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  run("w1", "NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; true");
  let (_, url) = run("w1", "sed -n 's/^remote //p' .nv/workspace");
  let url = url.trim().to_string();
  assert!(url.starts_with("http"), "{url}");
  let (code, said) = run("w1", &format!("$NV remote . {url} other 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("nv sync"), "{said}");
  // Finished, it may be.
  assert_eq!(run("w1", "$NV sync . >/dev/null 2>&1").0, 0);
  let (code, said) = run("w1", &format!("$NV remote . {url} other 2>&1"));
  assert_eq!(code, 0, "{said}");
}

/// Seventy-seventh round: the ref changed a link; a sync of it was cut short before it wrote; the
/// writer made the link a file, the sync that finished was cut short again, and the writer put
/// the link back exactly as it had committed it. The old link stood as the writer's change, and
/// the next commit and push put it back on the ref, taking the other writer's change off it.
#[test]
fn a_link_put_back_between_two_cut_syncs_is_no_change() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("link-put-back");
  assert_eq!(run("w1", "echo s > s && ln -s s L && $NV commit . link >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && rm L && ln -s a.txt L && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  run(
    "w1",
    "echo mine > c.txt && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; rm -f L && echo MINE > L; NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; rm -f L && ln -s s L; true",
  );
  let (code, said) = run("w1", "$NV sync . 2>&1 && $NV status . && readlink L");
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("a.txt\n"), "the ref's link is not taken: {said}");
  assert!(!said.lines().any(|line| line.ends_with(" L")), "{said}");
  run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
  let (_, link) = run("w2", "$NV sync . >/dev/null 2>&1; readlink L");
  assert_eq!(link, "a.txt\n", "the other writer's link was taken back");
}

/// Seventy-seventh round: the ref made directory d a file; a sync of it was cut short before it
/// wrote, and the writer edited d/p. The sync that finished it left d/p standing, said so, and
/// told the writer to remove it to take the ref's removal: done, nothing said the ref's file d was
/// not written, and the next push took it off the ref. The finish names it, and the way it names
/// takes it.
#[test]
fn a_file_of_the_refs_kept_out_by_a_writers_file_is_named_with_the_way_to_take_it() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("kept-out");
  assert_eq!(run("w1", "mkdir d && echo p > d/p && echo s > d/s && $NV commit . dir >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(
    run("w2", "$NV sync . >/dev/null && rm -r d && echo theirs > d && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0,
    0
  );
  let (code, said) = run(
    "w1",
    "echo mine > c.txt && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; echo MINE >> d/p; $NV sync . 2>&1",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("the ref's d is not written") && said.contains("`nv git restore d`"), "{said}");
  let (code, said) = run("w1", "rm d/p && $NV git restore d && cat d && $NV status .");
  assert_eq!(code, 0, "{said}");
  assert!(said.starts_with("theirs\n"), "{said}");
  assert!(!said.lines().any(|line| line.ends_with(" d")), "{said}");
  run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
  let (_, d) = run("w2", "$NV sync . >/dev/null 2>&1; cat d");
  assert_eq!(d, "theirs\n", "the other writer's file was taken off the ref");
}

/// Seventy-seventh round: as above, with the sync that finished killed once it had carried the
/// writer's edit of d/p into the head; the writer then removed d/p, taking the ref's removal. The
/// next sync took d/p for still standing, did not write the ref's d, and the next push took it off
/// the ref. A file carried so and removed since is the writer's removal.
#[test]
fn a_carried_file_removed_after_a_second_cut_is_the_writers_removal() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("carried-removed");
  assert_eq!(run("w1", "mkdir d && echo p > d/p && echo s > d/s && $NV commit . dir >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(
    run("w2", "$NV sync . >/dev/null && rm -r d && echo theirs > d && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0,
    0
  );
  run(
    "w1",
    "echo mine > c.txt && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; echo MINE >> d/p; NV_DIE_AT=carried-head $NV sync . >/dev/null 2>&1; rm -f d/p; true",
  );
  let (code, said) = run("w1", "$NV sync . 2>&1 && cat d && $NV status .");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("\ntheirs\n"), "the ref's file is not written: {said}");
  assert!(!said.lines().any(|line| line.ends_with(" d")), "{said}");
  run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
  let (_, d) = run("w2", "$NV sync . >/dev/null 2>&1; cat d");
  assert_eq!(d, "theirs\n", "the other writer's file was taken off the ref");
}

/// Seventy-eighth round, beside Git: a sync killed once it had written the ref's change to m, and
/// before Git was brought along; the user committed with `git commit -a` (which took nv's m with
/// it) and reverted that commit with `git revert`. The sync that finished put both on the ref's
/// commit, the revert took m back, and the push published it: the other writer's change was gone
/// from the ref. What a commit made in the window took in of nv's, and its undoing, are neither
/// the user's change.
#[test]
fn a_git_commit_and_its_revert_on_a_cut_sync_do_not_take_the_refs_change_back() {
  let Some((root, url)) = shared_file("cut-commit-revert") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n");
  ann.write("u", "u1\n");
  ann.commit("start");
  ann.push().unwrap();
  for (n, point) in ["arrive-written", "arrive-head", "head-saved"].into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    ann.write("m", &format!("A{n}\n"));
    ann.commit("a1");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; echo mine{n} > u && git commit -qam g1 && git revert --no-edit HEAD >/dev/null; $NV commit . after 2>&1; $NV sync . 2>&1; $NV push . 2>&1"
      ),
    );
    ann.sync().unwrap();
    assert_eq!(ann.read("m").as_deref(), Some(format!("A{n}\n").as_str()), "killed at {point}: {said}");
  }
}

/// Seventy-ninth round, beside Git: a sync (or a push catching up) cut short once it had written the
/// ref's change, and Git's own history commands over it: a commit of nothing but nv's half-written
/// file and its revert; a commit that took nv's removal in, and its revert; a commit and its revert
/// with the revert taken back to the index (`git reset --soft HEAD~1`). Each is nothing the writer
/// did to the ref's change, and the push keeps it: taken for the writer's, the push took the other
/// writer's change off the ref, or put back the file it removed.
#[test]
fn git_history_over_a_cut_sync_does_not_take_the_refs_change_back() {
  let Some((root, url)) = shared_file("cut-history") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n");
  ann.write("n", "n1\n");
  ann.write("u", "u1\n");
  ann.commit("start");
  ann.push().unwrap();
  let cases = [
    ("sync", "mod", "git commit -qam g1 && git revert --no-edit HEAD >/dev/null"),
    ("push", "mod", "git commit -qam g1 && git revert --no-edit HEAD >/dev/null"),
    ("sync", "del", "echo mine > u && git commit -qam g1 && git revert --no-edit HEAD >/dev/null"),
    ("push", "del", "echo mine > u && git commit -qam g1 && git revert --no-edit HEAD >/dev/null"),
    ("sync", "mod", "echo mine > u && git commit -qam g1 && git revert --no-edit HEAD >/dev/null && git reset -q --soft HEAD~1"),
    ("push", "mod", "echo mine > u && git commit -qam g1 && git revert --no-edit HEAD >/dev/null && git reset -q --soft HEAD~1"),
  ];
  for (n, (cmd, kind, git)) in cases.into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    if kind == "del" {
      ann.write("n", &format!("n{n}\n"));
      ann.commit("again");
      ann.push().unwrap();
      let (code, said) = script(&root.join(&dir), "$NV sync . >/dev/null");
      assert_eq!(code, 0, "{said}");
      std::fs::remove_file(ann.dir.join("n")).unwrap();
    } else {
      ann.write("m", &format!("A{n}\n"));
    }
    ann.commit("a1");
    ann.push().unwrap();
    let own = if cmd == "push" { "echo k > k && $NV commit . k >/dev/null && " } else { "" };
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "{own}NV_DIE_AT=arrive-written $NV {cmd} . >/dev/null 2>&1; {git}; $NV commit . after 2>&1; $NV sync . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    ann.sync().unwrap();
    if kind == "del" {
      assert_eq!(ann.read("n"), None, "{cmd} {git}: {said}");
    } else {
      assert_eq!(ann.read("m").as_deref(), Some(format!("A{n}\n").as_str()), "{cmd} {git}: {said}");
    }
  }
}

/// Seventy-ninth round, beside Git: a sync (or a push catching up) cut short once it had written
/// the ref's m, and the writer wrote m whole and committed it with Git. That is the writer's edit,
/// a clash with the ref's as Git's rebase of the writer's commit on the ref's would stop on: the
/// finish leaves both versions, and once settled as the writer's the push publishes it. Taken for
/// the arrival's markers settled, the finish wrote the ref's m over it, and the writer's edit was
/// in no branch, file or state.
#[test]
fn a_whole_file_committed_with_git_over_a_cut_sync_is_kept() {
  let Some((root, url)) = shared_file("cut-own-edit") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n2\n3\n");
  ann.write("u", "u1\n");
  ann.commit("start");
  ann.push().unwrap();
  for (n, cmd) in ["sync", "push"].into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    ann.write("m", &format!("A{n}\n2\n3\n"));
    ann.commit("a1");
    ann.push().unwrap();
    let own = if cmd == "push" { "echo k > k && $NV commit . k >/dev/null && " } else { "" };
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "{own}NV_DIE_AT=arrive-written $NV {cmd} . >/dev/null 2>&1; echo mU{n} > m && git commit -qam g2; $NV commit . after 2>&1; $NV sync . 2>&1; grep -q '^mU{n}$' m || echo LOST; echo mU{n} > m && git add m && git commit -q --amend --no-edit; $NV push . 2>&1"
      ),
    );
    assert!(!said.contains("LOST"), "{cmd}: {said}");
    ann.sync().unwrap();
    assert_eq!(ann.read("m").as_deref(), Some(format!("mU{n}\n").as_str()), "{cmd}: {said}");
  }
}

/// Seventy-eighth round, beside Git: `nv restore <dir> before-sync` killed once nv stood where it
/// went and before Git was brought along, with the ref's m taken back on disk. The user put that
/// aside with `git stash`, recorded with `nv snapshot` (or `nv mark`), took the stash back, and
/// committed everything with Git. Git's commit held nv's half of the undo, a revert of the other
/// writer's change; the record between had nv take the file for one the user wrote, and the push
/// published the revert unsaid. Without the record nv put the file back, and said so.
#[test]
fn a_stash_and_a_record_over_a_cut_before_sync_do_not_publish_its_revert() {
  let Some((root, url)) = shared_file("cut-undo-stash") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n");
  ann.write("n", "n1\n");
  ann.commit("start");
  ann.push().unwrap();
  for (n, look) in ["snapshot .", "mark . x"].into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    ann.write("m", &format!("A{n}\n"));
    ann.commit("a1");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "$NV sync . >/dev/null 2>&1; NV_DIE_AT=undo-done $NV restore . before-sync >/dev/null 2>&1; git stash -q && $NV {look} 2>&1; git stash pop -q && echo nU{n} > n && git commit -qam g; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    ann.sync().unwrap();
    assert_eq!(ann.read("m").as_deref(), Some(format!("A{n}\n").as_str()), "{look}: {said}");
    assert_eq!(ann.read("n").as_deref(), Some(format!("nU{n}\n").as_str()), "{look}: {said}");
  }
}

/// Found running the test above under load: the same, where the other writer had made a commit
/// earlier that said all the ref's change says (same author, same second, same message: agents
/// repeat theirs). nv took the ref's change for that earlier commit made again on the workspace's
/// line, so for nothing it went back over, and the push published the revert unsaid.
#[test]
fn a_cut_before_sync_over_a_commit_that_says_what_an_earlier_one_said_does_not_publish_its_revert() {
  let Some((root, url)) = shared_file("cut-undo-same-said") else { return };
  let at = "GIT_AUTHOR_DATE=2026-01-01T00:00:00Z GIT_COMMITTER_DATE=2026-01-01T00:00:00Z";
  for (n, look) in ["snapshot .", "mark . x"].into_iter().enumerate() {
    let (code, said) = script(
      &root,
      &format!(
        "rm -rf ann{n} c{n} && git clone -q repo ann{n} && git clone -q repo c{n} && cd ann{n} && $NV adopt . >/dev/null && $NV remote . {url}-{n} main && echo 1 > m && echo n1 > n && $NV commit . start >/dev/null && $NV push . >/dev/null 2>&1 && echo P0 > m && {at} $NV commit . a1 >/dev/null && $NV push . >/dev/null 2>&1 && cd ../c{n} && $NV adopt . >/dev/null && $NV remote . {url}-{n} main && $NV sync . >/dev/null 2>&1 && cd ../ann{n} && echo A1 > m && {at} $NV commit . a1 >/dev/null && $NV push . >/dev/null 2>&1 && cd ../c{n} && $NV sync . >/dev/null 2>&1 && grep -q A1 m && echo READY"
      ),
    );
    assert!(said.contains("READY"), "{code}: {said}");
    let (_, said) = script(
      &root.join(format!("c{n}")),
      &format!(
        "NV_DIE_AT=undo-done $NV restore . before-sync >/dev/null 2>&1; git stash -q && $NV {look} 2>&1; git stash pop -q && echo nU > n && git commit -qam g; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, ann) = script(&root.join(format!("ann{n}")), "$NV sync . >/dev/null 2>&1; cat m n");
    assert_eq!(ann, "A1\nnU\n", "{look}: {said}");
  }
}

/// Ninety-fourth round, beside Git: `nv restore <dir> before-sync` killed once nv stood where it
/// went and before Git was brought along, with the ref's m taken back on disk. The user moved Git
/// back onto the ref's commit itself (`git reset --soft HEAD~`, `git update-ref`, a mixed reset)
/// and committed a file of their own. Git's commit stands on what nv went back over, below where
/// the two last agreed; it was taken in as nothing of the sort, and the next push published m
/// taken back, unsaid.
#[test]
fn a_git_commit_on_what_a_cut_before_sync_went_back_over_does_not_publish_its_revert() {
  let Some((root, url)) = shared_file("cut-undo-below") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n");
  ann.commit("start");
  ann.push().unwrap();
  // Ninety-fifth round: or to the commit the restore went back to, or to the root, with Git's
  // index still as the sync left it: Git's commit took the ref's change in, and the files the
  // restore wrote, left on disk, were committed next as a revert of it.
  for (n, back) in [
    "git reset -q --soft HEAD~",
    "git update-ref refs/heads/main HEAD~",
    "git reset -q HEAD~",
    "git reset -q --soft $(cat ../own-was)",
    "git reset -q --soft $(git rev-list --max-parents=0 HEAD)",
  ]
  .into_iter()
  .enumerate()
  {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && echo own{n} > own{n} && git add own{n} && git commit -qm own && git rev-parse HEAD > ../own-was"
      ),
    );
    assert_eq!(code, 0, "{said}");
    ann.write("m", &format!("A{n}\n"));
    ann.commit("a1");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "$NV sync . >/dev/null 2>&1; NV_DIE_AT=undo-done $NV restore . before-sync >/dev/null 2>&1; {back} && echo U{n} > u{n} && git add u{n} && git commit -qm user; $NV reconcile . 2>&1; $NV commit . next 2>&1; $NV push . 2>&1 || ($NV sync . 2>&1; $NV push . 2>&1)"
      ),
    );
    ann.sync().unwrap();
    assert_eq!(ann.read("m").as_deref(), Some(format!("A{n}\n").as_str()), "{back}: {said}");
    assert_eq!(ann.read(&format!("u{n}")).as_deref(), Some(format!("U{n}\n").as_str()), "{back}: {said}");
  }
}

/// Ninety-fourth round (many writers), beside Git: the same, with the copy below where the
/// workspace last saw the ref, as it is once it synced after its push. Named to be made again,
/// `git cherry-pick` of it put back the line another writer had since taken off the ref.
#[test]
fn beside_git_a_refused_merge_does_not_name_a_commit_the_ref_has_made_again() {
  let Some((root, url)) = shared_file("refused-merge-copied-git") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("b.txt", "b1\n");
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && echo X1 >> a.txt && git commit -qam X1 && git branch z"
    ),
  );
  assert_eq!(code, 0, "{said}");
  ann.write("b.txt", "b1\nY1\n");
  ann.commit("Y1");
  ann.push().unwrap();
  let (code, said) = script(
    &root.join("c"),
    "$NV push . >/dev/null && git rev-parse HEAD > ../x && git checkout -q z && echo Z > z.txt && git add z.txt && git commit -qm Z && git checkout -q main",
  );
  assert_eq!(code, 0, "{said}");
  ann.write("b.txt", "b1\nY1\nY2\n");
  ann.commit("Y2");
  ann.push().unwrap();
  let (code, said) = script(
    &root.join("c"),
    "$NV sync . >/dev/null && git merge -q --no-ff --no-edit z && k=$(git rev-parse HEAD) && git reset -q --hard $(cat ../x) && echo X2 > x2.txt && git add x2.txt && git commit -qm X2 && git merge -q --no-edit $k",
  );
  assert_eq!(code, 0, "{said}");
  ann.sync().unwrap();
  let text = ann.read("a.txt").unwrap();
  assert!(text.contains("X1"), "{text}");
  ann.write("a.txt", &text.replace("X1\n", ""));
  ann.commit("X1 taken out");
  ann.push().unwrap();
  let (code, said) = script(&root.join("c"), "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is a merge") && said.contains("\"Z\""), "{said}");
  assert!(!said.contains("\"X1\""), "a commit the ref has made again is named to be made again: {said}");
}

/// Ninety-fifth round (many writers), beside Git: a commit of the workspace's own, never pushed,
/// that says what another writer's commit on the ref says (one identity, one second, one subject)
/// was taken for the ref's copy of it and left out of the refused merge's way out; following the
/// way out took it off, and its file was on neither the ref nor the disk.
#[test]
fn beside_git_a_refused_merge_names_its_own_commit_that_says_what_one_of_the_ref_s_says() {
  let Some((root, url)) = shared_file("refused-merge-same-words") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("b.txt", "b1\n");
  ann.commit("start");
  ann.push().unwrap();
  let same = "GIT_AUTHOR_DATE='1700000000 +0000' GIT_COMMITTER_DATE='1700000000 +0000'";
  let (code, said) = script(
    &root,
    &format!(
      "for w in c d; do git clone -q repo $w && (cd $w && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null) || exit 1; done \
       && cd c && echo X1 >> a.txt && git commit -qam X1 && $NV push . >/dev/null && git rev-parse HEAD > ../x \
       && git checkout -q -b z && echo Z > z.txt && git add z.txt && {same} git commit -qm wip && git checkout -q main \
       && cd ../d && $NV sync . >/dev/null && echo Y1 >> b.txt && {same} git commit -qam wip && $NV push . >/dev/null \
       && cd ../c && $NV sync . >/dev/null && git merge -q --no-ff --no-edit z && k=$(git rev-parse HEAD) && git branch -q -D z \
       && git reset -q --hard $(cat ../x) && echo X2 > x2.txt && git add x2.txt && git commit -qm X2 && git merge -q --no-edit $k"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root.join("c"), "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is a merge"), "{said}");
  assert!(said.contains("\"wip\""), "the workspace's own commit is not named: {said}");
}

/// Ninety-sixth round (many writers), beside Git: a commit of the workspace's own, never pushed,
/// whose one change was also one of several of another writer's commit on the ref, was taken for
/// that commit's copy and left out of the refused merge's way out; the other writer then took the
/// file back, and following the way out left it on neither the ref nor the disk. Git's patch ids
/// keep it: only the workspace's own push makes its commit again with more besides.
#[test]
fn beside_git_a_refused_merge_names_its_own_commit_another_writer_s_makes_among_others() {
  let Some((root, url)) = shared_file("refused-merge-among-others") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("b.txt", "b1\n");
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "for w in c d; do git clone -q repo $w && (cd $w && git config user.name $w && git config user.email $w@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null) || exit 1; done \
       && cd c && echo X1 >> a.txt && git commit -qam X1 && $NV push . >/dev/null && git rev-parse HEAD > ../x \
       && cd ../d && $NV sync . >/dev/null && echo Y1 >> b.txt && git commit -qam Y1 && $NV push . >/dev/null \
       && cd ../c && $NV sync . >/dev/null && git checkout -q -b z && echo Z > z.txt && git add z.txt && git commit -qm wip && git checkout -q main \
       && git merge -q --no-ff --no-edit z && k=$(git rev-parse HEAD) && git branch -q -D z \
       && git reset -q --hard $(cat ../x) && echo X2 > x2.txt && git add x2.txt && git commit -qm X2 && git merge -q --no-edit $k \
       && cd ../d && $NV sync . >/dev/null && echo Z > z.txt && echo W > w.txt && git add -A && git commit -qm 'Y adds z and w' && $NV push . >/dev/null \
       && git rm -q z.txt && git commit -qm 'Y drops z' && $NV push . >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root.join("c"), "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("\"wip\""), "the workspace's own commit is not named: {said}");
}

/// Ninety-fifth round (many writers), beside Git: the ref's copy of a merge sent with `nv push
/// --flatten` was not seen as the copy of the commit the merge joined; named to be made again,
/// `git cherry-pick` of it put back a line another writer had since taken off the ref.
#[test]
fn beside_git_a_refused_merge_does_not_name_a_commit_a_flattened_merge_sent() {
  let Some((root, url)) = shared_file("refused-merge-flattened") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("b.txt", "b1\n");
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null \
       && git checkout -q -b z && echo Z > z.txt && git add z.txt && git commit -qm zc && git checkout -q main && echo X1 >> a.txt && git commit -qam X1 \
       && git merge -q --no-ff --no-edit z && git branch -q keep && git branch -q -D z && ($NV push . >/dev/null 2>&1; true) && $NV push --flatten . >/dev/null && git rev-parse HEAD > ../f"
    ),
  );
  assert_eq!(code, 0, "{said}");
  ann.sync().unwrap();
  ann.write("z.txt", "");
  ann.commit("Z taken out");
  ann.push().unwrap();
  ann.write("b.txt", "b1\nY2\n");
  ann.commit("Y2");
  ann.push().unwrap();
  let (code, said) = script(
    &root.join("c"),
    "$NV sync . >/dev/null && git merge -q --no-edit keep && k=$(git rev-parse HEAD) && git branch -q -D keep && git reset -q --hard $(cat ../f) && echo X2 > x2.txt && git add x2.txt && git commit -qm X2 && git merge -q --no-edit $k",
  );
  assert_eq!(code, 0, "{said}");
  let (code, said) = script(&root.join("c"), "$NV sync .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("is a merge"), "{said}");
  assert!(!said.contains("\"zc\""), "a commit the ref has as a flattened merge is named to be made again: {said}");
}

/// Ninety-fifth round (beside Git): a push or a sync that caught up (the workspace's own commits
/// put on the ref's) killed before Git was brought along, then `git reset` to the workspace's own
/// commit as it was before, `git add -A` (the ref's change on disk staged) and a commit. The catch
/// up was taken for a going back over what Git's commit stands on, and the ref's change was put
/// back as it was before, a revert the next commit published. Killed where Git has nv's commit
/// and no name of nv's for it yet (the reviewer slowed Git's `update-ref refs/nv/mirroring`): here,
/// killed holding Git's index lock, with the lock and that name taken away.
#[test]
fn beside_git_a_commit_of_git_s_after_a_cut_catch_up_keeps_the_ref_s_change() {
  let Some((root, url)) = shared_file("cut-catch-up-reset") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n");
  ann.commit("start");
  ann.push().unwrap();
  for (n, op) in ["push", "sync"].into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && echo c{n} > c{n} && git add c{n} && git commit -qm lc1 && git rev-parse HEAD > ../l1-{n} && echo b{n} > b{n} && git add b{n} && git commit -qm lb"
      ),
    );
    assert_eq!(code, 0, "{said}");
    ann.write("m", &format!("A{n}\n"));
    ann.commit("a1");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "NV_DIE_AT=mirror-held $NV {op} . >/dev/null 2>&1; rm -f .git/index.lock; git update-ref -d refs/nv/mirroring; git reset -q $(cat ../l1-{n}) && echo U{n} > u{n} && git add -A && git commit -qm user; $NV reconcile . 2>&1; $NV commit . next 2>&1; $NV push . 2>&1 || ($NV sync . 2>&1; $NV push . 2>&1)"
      ),
    );
    ann.sync().unwrap();
    assert_eq!(ann.read("m").as_deref(), Some(format!("A{n}\n").as_str()), "{op}: {said}");
    assert_eq!(ann.read(&format!("u{n}")).as_deref(), Some(format!("U{n}\n").as_str()), "{op}: {said}");
  }
}

/// Ninety-fifth round (beside Git): a sync killed once it had moved Git and before it wrote down
/// where the two agree, then a commit of Git's and a merge of the workspace's own commit as it was
/// before the sync. The sync was taken for a going back over what Git's merge stands on, and the
/// ref's change was put back as it was before, a revert the next commit published.
#[test]
fn beside_git_a_merge_of_git_s_after_a_sync_killed_at_its_end_keeps_the_ref_s_change() {
  let Some((root, url)) = shared_file("sync-killed-at-end-merge") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n");
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && echo c1 > c1 && git add c1 && git commit -qm lc1 && git rev-parse HEAD > ../l1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  ann.write("m", "A\n");
  ann.commit("a1");
  ann.push().unwrap();
  let (_, said) = script(
    &root.join("c"),
    "NV_DIE_AT=mirror-moved $NV sync . >/dev/null 2>&1; echo U > u && git add u && git commit -qm user && git merge -q --no-edit $(cat ../l1); $NV reconcile . 2>&1; $NV commit . next 2>&1; $NV push . 2>&1 || $NV push --flatten . 2>&1 || ($NV sync . 2>&1; $NV push --flatten . 2>&1)",
  );
  ann.sync().unwrap();
  assert_eq!(ann.read("m").as_deref(), Some("A\n"), "{said}");
  assert_eq!(ann.read("u").as_deref(), Some("U\n"), "{said}");
}

/// Ninety-sixth round: `nv restore . before-sync` wrote Git's index for its going back, and its
/// move of HEAD was refused, because Git's branch had moved meanwhile without the index lock
/// (`git commit-tree` and `git update-ref`). Git's index was left with the going back staged: once
/// Git's commit was taken in, `nv check` said "in step", and the next ordinary `git commit` took
/// the ref's change off it and was published.
#[test]
fn beside_git_a_refused_move_of_head_leaves_git_s_index_as_it_was() {
  let Some((root, url)) = shared_file("refused-head-move-index") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n");
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null && echo c1 > c1 && git add c1 && git commit -qm lc1"
    ),
  );
  assert_eq!(code, 0, "{said}");
  ann.write("m", "A\n");
  ann.write("n", "N\n");
  ann.commit("a1");
  ann.push().unwrap();
  // Git's commit of u made from an index of its own, as a tool might, while the restore holds
  // Git's index; Git's index of the workspace is what a plain `git commit-tree` leaves it.
  let (_, said) = script(
    &root.join("c"),
    "$NV sync . >/dev/null 2>&1; git rev-parse HEAD > ../synced; \
     NV_PAUSE_AT=mirror-looked $NV restore . before-sync > ../restore.out 2>&1 & held=$!; sleep 1; \
     echo U > u && t=$(GIT_INDEX_FILE=../ix sh -c 'git read-tree HEAD && git update-index --add u && git write-tree') && \
     git update-ref refs/heads/main $(git commit-tree $t -p HEAD -m user); \
     wait $held; cat ../restore.out; \
     $NV reconcile . 2>&1; git status --porcelain --untracked-files=no -- m n > ../staged; \
     echo B > b && git add b && git commit -qm more && $NV push . 2>&1",
  );
  let staged = std::fs::read_to_string(root.join("staged")).unwrap();
  assert_eq!(staged, "", "{said}");
  ann.sync().unwrap();
  assert_eq!(ann.read("m").as_deref(), Some("A\n"), "{said}");
  assert_eq!(ann.read("n").as_deref(), Some("N\n"), "{said}");
  assert_eq!(ann.read("b").as_deref(), Some("B\n"), "{said}");
}

/// Ninety-sixth round (many writers): two writers of one identity made the same change on the same
/// tip in the same second, one commit object and one id. The first one's push never reached the
/// server; the second's landed it. The first took its commit back and committed again: the server
/// answered its withdrawal as landed, for the commit was on the ref, and the push that followed
/// took the other writer's change off the ref as the first one's own taken back.
#[test]
fn a_commit_another_writer_landed_under_the_same_id_is_not_taken_back_as_one_s_own() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("twin-commit");
  let same = "GIT_AUTHOR_NAME=dev GIT_COMMITTER_NAME=dev GIT_AUTHOR_DATE='1700000000 +0000' GIT_COMMITTER_DATE='1700000000 +0000'";
  let (_, said) = run(
    "w1",
    &format!(
      "echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip && (NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true)"
    ),
  );
  let (code, more) = run("w2", &format!("echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip && $NV push . >/dev/null"));
  assert_eq!(code, 0, "{said}{more}");
  assert_eq!(run("w1", "$NV git rev-parse HEAD").1, run("w2", "$NV git rev-parse HEAD").1, "one commit object");
  let (_, said) = run(
    "w1",
    "$NV git reset -q --hard HEAD~1 && echo X2 > x2.txt && $NV commit . X2 >/dev/null && ($NV push . || ($NV sync . && $NV push .))",
  );
  let (_, got) = run("w2", "$NV sync . >/dev/null; cat z.txt x2.txt");
  assert_eq!(got, "Z\nX2\n", "{said}");
}

/// Ninety-seventh round: the same twin commit, where the workspace whose sending never landed it
/// learns that otherwise than by its next push being answered in full: a sync or a push before it
/// took the commit back found the commit on the ref and took it for its own push landed; a push
/// after it was cut short once the withdrawal was answered, before the answer was noted, or once
/// it was noted and the next sending was. Each time the other writer's change was taken off the ref.
#[test]
fn a_twin_commit_found_on_the_ref_is_asked_after_before_it_is_taken_for_one_s_own() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let same = "GIT_AUTHOR_NAME=dev GIT_COMMITTER_NAME=dev GIT_AUTHOR_DATE='1700000000 +0000' GIT_COMMITTER_DATE='1700000000 +0000'";
  for (n, (before, cut)) in
    [("", "withdraw-sent"), ("", "push-noted"), ("$NV sync . >/dev/null 2>&1;", ""), ("$NV push . >/dev/null 2>&1;", "")]
      .into_iter()
      .enumerate()
  {
    let (_root, run) = two_writers(&format!("twin-asked-{n}"));
    run(
      "w1",
      &format!(
        "echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip && (NV_DIE_AT=push-noted $NV push . >/dev/null 2>&1; true)"
      ),
    );
    let (code, more) = run("w2", &format!("echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip && $NV push . >/dev/null"));
    assert_eq!(code, 0, "{more}");
    let cut = if cut.is_empty() { String::new() } else { format!("NV_DIE_AT={cut} ") };
    let (_, said) = run(
      "w1",
      &format!(
        "{before} $NV git reset -q --hard HEAD~1 && echo X2 > x2.txt && $NV commit . X2 >/dev/null && ({cut}$NV push . 2>&1; true) && $NV sync . 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, got) = run("w2", "$NV sync . >/dev/null; cat z.txt x2.txt");
    assert_eq!(got, "Z\nX2\n", "{n} ({before} {cut}): the other writer's change is off the ref: {said}");
  }
}

/// Ninety-eighth round: the same twin commit, where the workspace never sent it, or sent it after
/// the other writer's push had landed it. Its log said it made the commit, and that was taken for
/// its own on the ref: taken back and pushed, the other writer's change left the ref.
#[test]
fn a_twin_commit_this_workspace_never_landed_is_not_its_own_to_take_back() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let same = "GIT_AUTHOR_NAME=dev GIT_COMMITTER_NAME=dev GIT_AUTHOR_DATE='1700000000 +0000' GIT_COMMITTER_DATE='1700000000 +0000'";
  for (n, before) in ["$NV sync . >/dev/null 2>&1;", "$NV push . >/dev/null 2>&1;"].into_iter().enumerate() {
    let (_root, run) = two_writers(&format!("twin-never-{n}"));
    run("w1", &format!("echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip"));
    let (code, more) = run("w2", &format!("echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip && $NV push . >/dev/null"));
    assert_eq!(code, 0, "{more}");
    let (_, said) = run(
      "w1",
      &format!(
        "{before} $NV git reset -q --hard HEAD~1 && echo X2 > x2.txt && $NV commit . X2 >/dev/null && ($NV push . 2>&1; true) && $NV sync . 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, got) = run("w2", "$NV sync . >/dev/null; cat z.txt x2.txt");
    assert_eq!(got, "Z\nX2\n", "{n} ({before}): the other writer's change is off the ref: {said}");
  }
}

/// Ninety-eighth round: as above, with this workspace's push of the twin refused before it was
/// read (the ref's rule): nothing of that sending arrived, and the other writer's landing of the
/// same commit object, on the ref the refusal pointed to, is not this workspace's. Its "pushed"
/// line stood, and a reset and a push took the other writer's file off the ref.
#[test]
fn a_twin_commit_whose_push_was_refused_unread_is_not_its_own_to_take_back() {
  if std::env::var("NV_SERVER").is_err() || std::env::var("NV_TOKEN").is_err() {
    eprintln!("NV_SERVER or NV_TOKEN is not set: skipping the test against a server");
    return;
  }
  let same = "GIT_AUTHOR_NAME=dev GIT_COMMITTER_NAME=dev GIT_AUTHOR_DATE='1700000000 +0000' GIT_COMMITTER_DATE='1700000000 +0000'";
  let (_root, run) = two_writers("twin-refused-unread");
  let url = "$(sed -n 's/^remote //p' .nv/workspace)";
  let (code, said) =
    run("w1", &format!("echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip && $NV team rule {url} main promoted"));
  assert_eq!(code, 0, "{said}");
  let (code, said) = run("w1", "$NV push .");
  assert_ne!(code, 0, "the push under the rule landed: {said}");
  let (code, more) = run(
    "w2",
    &format!(
      "echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip && $NV remote . {url} dev >/dev/null && $NV push . >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{more}");
  let (_, said) = run(
    "w1",
    &format!(
      "$NV remote . {url} dev >/dev/null && $NV sync . >/dev/null 2>&1; $NV git reset -q --hard HEAD~1 && echo X2 > x2.txt && $NV commit . X2 >/dev/null && ($NV push . 2>&1; true) && $NV sync . 2>&1; $NV push . 2>&1"
    ),
  );
  let (_, got) = run("w2", "$NV sync . >/dev/null; cat z.txt x2.txt");
  assert_eq!(got, "Z\nX2\n", "the other writer's change is off the ref: {said}");
}

/// Ninety-ninth round: the twin commit at the start of a push. Another writer of the same identity
/// made the same commit object and landed it; this workspace pushed it with a commit of its own on
/// top, and the server landed only that one. Its log said it had sent both, and a reset of both
/// and a push took the other writer's file off the ref. Heard, and sent again after an answer that
/// never came, which was answered as if it had landed both.
#[test]
fn a_twin_commit_at_the_start_of_a_push_is_not_its_own_to_take_back() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let same = "GIT_AUTHOR_NAME=dev GIT_COMMITTER_NAME=dev GIT_AUTHOR_DATE='1700000000 +0000' GIT_COMMITTER_DATE='1700000000 +0000'";
  for (n, pushed) in
    ["$NV push . >/dev/null 2>&1", "(NV_DIE_AT=push-unheard $NV push . >/dev/null 2>&1; true) && $NV push . >/dev/null 2>&1"]
      .into_iter()
      .enumerate()
  {
    let (_root, run) = two_writers(&format!("twin-chain-{n}"));
    run("w1", &format!("echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip"));
    let (code, more) = run("w2", &format!("echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip && $NV push . >/dev/null"));
    assert_eq!(code, 0, "{more}");
    let (_, said) = run(
      "w1",
      &format!(
        "echo X2 > x2.txt && $NV commit . X2 >/dev/null && {pushed}; $NV git reset -q --hard HEAD~2 && echo X3 > x3.txt && $NV commit . X3 >/dev/null \
         && ($NV push . 2>&1; true) && $NV sync . 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, got) = run("w2", "$NV sync . >/dev/null; cat z.txt x3.txt");
    assert_eq!(got, "Z\nX3\n", "{n}: the other writer's change is off the ref: {said}");
  }
}

/// Ninety-ninth round: the twin commit across refs. This workspace pushed the commit object to a
/// ref of its own (or to main), the other writer landed it on `dev`; following `dev`, a reset and
/// a push took it back off `dev` as this workspace's, which on `dev` it never was.
#[test]
fn a_twin_commit_this_workspace_landed_on_another_ref_is_not_its_own_to_take_back() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let same = "GIT_AUTHOR_NAME=dev GIT_COMMITTER_NAME=dev GIT_AUTHOR_DATE='1700000000 +0000' GIT_COMMITTER_DATE='1700000000 +0000'";
  for own in ["nr", "main"] {
    let (_root, run) = two_writers(&format!("twin-xref-{own}"));
    let url = "$(sed -n 's/^remote //p' .nv/workspace)";
    let (code, said) =
      run("w1", &format!("$NV remote . {url} {own} >/dev/null && echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip"));
    assert_eq!(code, 0, "{said}");
    let (code, said) =
      run("w2", &format!("$NV remote . {url} dev >/dev/null && echo Z > z.txt && $NV git add z.txt && {same} $NV git commit -qm wip"));
    assert_eq!(code, 0, "{said}");
    let (code, said) = run("w1", "$NV push .");
    assert_eq!(code, 0, "{said}");
    let (code, said) = run("w2", "$NV push .");
    assert_eq!(code, 0, "{said}");
    let (_, said) = run(
      "w1",
      &format!(
        "$NV remote . {url} dev >/dev/null && $NV sync . >/dev/null 2>&1; $NV git reset -q --hard HEAD~1 && echo X2 > x2.txt && $NV commit . X2 >/dev/null \
         && ($NV push . 2>&1; true) && $NV sync . 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, got) = run("w2", "$NV sync . >/dev/null; cat z.txt x2.txt");
    assert_eq!(got, "Z\nX2\n", "{own}: the other writer's change is off `dev`: {said}");
  }
}

/// Ninety-ninth round: two commits whose sending never left (killed once noted), landed by a
/// checkout of the store. Asked after, the sending was withdrawn, and only its last commit was
/// noted as another's: a reset of both and a push took the first off the ref.
#[test]
fn every_commit_of_a_sending_that_never_landed_is_not_its_own_to_take_back() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("sibling-two");
  let url = "$(sed -n 's/^remote //p' w1/.nv/workspace)";
  let (code, said) = run(
    ".",
    &format!(
      "echo Z > w1/z.txt && $NV commit w1 A1 >/dev/null && echo W > w1/w.txt && $NV commit w1 A2 >/dev/null \
       && (NV_DIE_AT=push-noted $NV push w1 >/dev/null 2>&1; true) \
       && $NV checkout w1/.nv/store $(sed -n 's/^head //p' w1/.nv/workspace) sib >/dev/null && $NV remote sib {url} main >/dev/null && $NV push sib >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (_, said) = run(
    "w1",
    "$NV sync . >/dev/null 2>&1; $NV git reset -q --hard HEAD~2 && echo A3 > x.txt && $NV commit . A3 >/dev/null && ($NV push . 2>&1; true) && $NV sync . 2>&1; $NV push . 2>&1",
  );
  let (_, got) = run("sib", "$NV sync . >/dev/null; cat z.txt w.txt x.txt");
  assert_eq!(got, "Z\nW\nA3\n", "what the checkout landed is off the ref: {said}");
}

/// Ninety-eighth round: a commit of this workspace's, landed by a checkout of its store while its
/// own sending never left (killed once noted), and then made again here. It is the checkout's on
/// the ref, and the sync keeps it there; the push was refused saying this workspace had pushed it
/// and that the sync would take it back, which the sync then did not do.
#[test]
fn a_commit_a_checkout_of_the_store_landed_is_not_said_to_be_pushed_from_here() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("sibling-landed");
  let url = "$(sed -n 's/^remote //p' w1/.nv/workspace)";
  let (code, said) = run(
    ".",
    &format!(
      "echo A1 >> w1/a.txt && $NV commit w1 A1 >/dev/null && (NV_DIE_AT=push-noted $NV push w1 >/dev/null 2>&1; true) \
       && $NV checkout w1/.nv/store $(sed -n 's/^head //p' w1/.nv/workspace) sib >/dev/null && $NV remote sib {url} main >/dev/null && $NV push sib >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (_, said) = run(
    "w1",
    "$NV sync . >/dev/null 2>&1; $NV git reset -q --hard HEAD~1 && echo A1x > x.txt && $NV commit . A1x >/dev/null && $NV push . 2>&1; $NV sync . 2>&1; $NV push . 2>&1",
  );
  assert!(!said.contains("which this workspace pushed"), "{said}");
  let (_, got) = run("w2", "$NV sync . >/dev/null; tail -1 a.txt; cat x.txt");
  assert_eq!(got, "A1\nA1x\n", "{said}");
}

/// Seventy-ninth round: the writer committed a change to L and the ref changed the same line; a
/// sync was cut short once it stood where it went, with L between markers, and the writer settled
/// L to its own side, its committed version. That is a settling, not an edit taken back: the
/// writer's commit made the change, and the push publishes it. Taken for an edit taken back, the
/// finish wrote the ref's L over the settled file, and the commit after dropped the writer's.
#[test]
fn an_own_commit_settled_as_its_own_after_a_cut_sync_is_kept() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, point) in ["arrive-head", "arrive-written"].into_iter().enumerate() {
    let (_root, run) = two_writers(&format!("own-settled-{n}"));
    assert_eq!(run("w1", "printf 'n1\\nn2\\nn3\\n' > L && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run("w2", "$NV sync . >/dev/null && printf 'n1\\nn2-theirs\\nn3\\n' > L && $NV commit . theirs >/dev/null && $NV push . >/dev/null")
        .0,
      0
    );
    let (_, said) = run(
      "w1",
      &format!(
        "printf 'n1\\nn2-mine\\nn3\\n' > L && $NV commit . mine >/dev/null; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; printf 'n1\\nn2-mine\\nn3\\n' > L; $NV sync . 2>&1; cat L; $NV commit . 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, now) = run("w2", "$NV sync . >/dev/null 2>&1; cat L");
    assert_eq!(now, "n1\nn2-mine\nn3\n", "{point}: the writer's settled commit is not on the ref: {said}");
  }
}

/// Seventy-ninth round: the ref removed L, made it a directory, or made it executable; a sync of it
/// was cut short before it wrote, the writer made L a file of its own, and the next sync was cut
/// short once it stood where it went, the writer's file left standing. The writer put L back as it
/// had committed it, never having seen the ref's change. That is the writer's change taken back:
/// the ref's L is written, and the next push keeps it. Left as the writer's, the push took the
/// other writer's removal, directory or mode off the ref.
#[test]
fn a_change_taken_back_after_a_cut_sync_lets_the_refs_removal_directory_or_mode_in() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let read = "find L -printf '%y%m ' 2>/dev/null; cat L 2>/dev/null; cat L/x 2>/dev/null; true";
  for (n, (point, theirs)) in [
    ("arrive-head", "rm L"),
    ("arrive-head", "rm L && mkdir L && echo theirs > L/x"),
    ("arrive-head", "chmod +x L"),
    ("arrive-written", "rm L"),
    ("arrive-written", "chmod +x L"),
  ]
  .into_iter()
  .enumerate()
  {
    let (_root, run) = two_writers(&format!("taken-back-kinds-{n}"));
    assert_eq!(run("w1", "printf 'n1\\n' > L && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(run("w2", &format!("$NV sync . >/dev/null && {theirs} && $NV commit . theirs >/dev/null && $NV push . >/dev/null")).0, 0);
    let (_, wanted) = run("w2", read);
    run(
      "w1",
      &format!(
        "echo mine > c.txt && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; rm -rf L; echo MINE > L; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; rm -rf L; printf 'n1\\n' > L; chmod 644 L; true"
      ),
    );
    let (code, said) = run("w1", &format!("$NV sync . 2>&1; $NV status . 2>&1; {read}"));
    assert_eq!(code, 0, "{point} {theirs}: {said}");
    assert!(said.ends_with(&wanted), "{point} {theirs}: the ref's L is not written: {said}");
    run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
    let (_, now) = run("w2", &format!("$NV sync . >/dev/null 2>&1; {read}"));
    assert_eq!(now, wanted, "{point} {theirs}: the other writer's L was taken back");
  }
}

/// Seventy-ninth round: the ref made a link d/p a file; a sync was cut short before it wrote, the
/// writer made d/p a directory, the next sync was cut short once it had written, and the writer
/// removed d/p. The finish put the ref's file back, and said so; it also said d/p was left as the
/// writer's, with the opposite advice. One file is said once, as what is on disk.
#[test]
fn a_path_put_back_after_two_cut_syncs_is_named_once() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("named-once");
  assert_eq!(run("w1", "mkdir d e && echo q > e/q && ln -s ../e d/p && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(
    run(
      "w2",
      "$NV sync . >/dev/null && rm d/p && echo theirs > d/p && chmod +x d/p && $NV commit . theirs >/dev/null && $NV push . >/dev/null"
    )
    .0,
    0
  );
  let (_, said) = run(
    "w1",
    "echo mine > c.txt && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; rm d/p; mkdir d/p && echo c1 > d/p/c1; NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; rm -rf d/p; $NV sync . 2>&1; cat d/p",
  );
  assert!(said.ends_with("theirs\n"), "{said}");
  assert!(!(said.contains("Put back as the ref has it") && said.contains("changed here while the sync was cut short")), "{said}");
}

/// Seventy-eighth round: the ref changed L; a sync of it was cut short before it wrote, the
/// writer changed L (a file, a link where the ref has a link) or removed it, and the next sync was
/// cut short once it had written L with both versions, left the writer's link standing, or put the
/// ref's L back where it had been removed. The writer put L
/// back as it had committed it, never having seen the markers. That is the writer's change taken
/// back, not a way of settling the markers: the ref's L is written and said, and the next push
/// keeps it. Taken for a settling, the push took the other writer's change off the ref.
#[test]
fn an_edit_taken_back_between_two_cut_syncs_lets_the_refs_change_in() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, (point, kind)) in [
    ("arrive-written", "file"),
    ("arrive-standing", "file"),
    ("arrive-head", "file"),
    ("head-saved", "file"),
    ("arrive-head", "link"),
    ("arrive-written", "removed"),
    ("arrive-head", "removed"),
  ]
  .into_iter()
  .enumerate()
  {
    let link = kind == "link";
    let (_root, run) = two_writers(&format!("taken-back-{n}"));
    let (start, theirs, mine, back, read) = match kind {
      "link" => ("echo s > s && ln -s s L", "rm L && ln -s a.txt L", "rm L && ln -s c.txt L", "rm -f L && ln -s s L", "readlink L"),
      "removed" => ("printf 'n1\\nn2\\n' > L", "printf 'n1\\nn2-theirs\\n' > L", "rm L", "printf 'n1\\nn2\\n' > L", "cat L"),
      _ => ("printf 'n1\\nn2\\n' > L", "printf 'n1\\nn2-theirs\\n' > L", "echo MINE > L", "printf 'n1\\nn2\\n' > L", "cat L"),
    };
    assert_eq!(run("w1", &format!("{start} && $NV commit . first >/dev/null && $NV push . >/dev/null")).0, 0);
    assert_eq!(run("w2", &format!("$NV sync . >/dev/null && {theirs} && $NV commit . theirs >/dev/null && $NV push . >/dev/null")).0, 0);
    let (_, wanted) = run("w2", read);
    run(
      "w1",
      &format!(
        "echo mine > c.txt && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; {mine}; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; {back}; true"
      ),
    );
    let (code, said) = run("w1", &format!("$NV sync . 2>&1; $NV status . 2>&1; {read}"));
    assert_eq!(code, 0, "{point}: {said}");
    assert!(said.ends_with(&wanted), "{point} {link}: the ref's L is not written: {said}");
    assert!(said.contains("taken back") && !said.lines().any(|line| line.ends_with(" L")), "{point} {link}: {said}");
    run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
    let (_, now) = run("w2", &format!("$NV sync . >/dev/null 2>&1; {read}"));
    assert_eq!(now, wanted, "{point} {link}: the other writer's L was taken back");
  }
}

/// Eightieth round, beside Git: the seventy-ninth's commit of nv's half-written file and its
/// revert, killed where the arrival had moved the head too, and the ref moving on after the kill
/// with another change to the same file. The finish took the commit for the ref's own made again,
/// and published the revert on the new tip: the other writer's first change left the ref.
#[test]
fn git_history_over_a_cut_sync_holds_when_the_ref_moves_on() {
  let Some((root, url)) = shared_file("cut-history-moved") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n2\n3\n");
  ann.commit("start");
  ann.push().unwrap();
  let git = [
    "git commit -qam g1 && git revert --no-edit HEAD >/dev/null",
    "git commit -qam g1 && git revert --no-edit HEAD >/dev/null && git reset -q --soft HEAD~1",
    "git commit -qam g1 && git checkout -q HEAD~1 -- m && git commit -qm back",
  ];
  let mut n = 0;
  for point in ["arrive-head", "arrive-written"] {
    for git in git {
      n += 1;
      let dir = format!("c{n}");
      let (code, said) = script(
        &root,
        &format!(
          "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
        ),
      );
      assert_eq!(code, 0, "{said}");
      ann.write("m", &format!("A{n}\n2\n3\n"));
      ann.commit("a1");
      ann.push().unwrap();
      let (_, said) = script(&root.join(&dir), &format!("NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; {git}"));
      ann.write("m", &format!("A{n}\n2\nA3\n"));
      ann.commit("a2");
      ann.push().unwrap();
      let (_, more) = script(&root.join(&dir), "$NV commit . after 2>&1; $NV sync . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1");
      ann.sync().unwrap();
      assert_eq!(ann.read("m").as_deref(), Some(format!("A{n}\n2\nA3\n").as_str()), "{point} {git}: {said}{more}");
      // And the ref goes back to what it was before, for the next case.
      ann.write("m", "1\n2\n3\n");
      ann.commit("reset");
      ann.push().unwrap();
    }
  }
}

/// Eightieth round, beside Git: a sync (or a push catching up) cut short once the arrival had
/// removed a file the ref removed and moved the head, and the writer put the file back with Git's
/// own commands (`git checkout -- .`, `git stash`, `git reset --hard`), discarding what nv had half
/// done. The finish took the file put back for the writer's, and the next commit and push put it
/// back on the ref, unsaid. Putting back what nv was in the middle of is no change of the writer's.
#[test]
fn a_removal_a_cut_sync_made_and_git_put_back_stays_removed() {
  let Some((root, url)) = shared_file("cut-removal-discarded") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n");
  ann.commit("start");
  ann.push().unwrap();
  let mut n = 0;
  for cmd in ["sync", "push"] {
    for git in ["git checkout -q -- .", "git stash -q", "git reset -q --hard HEAD"] {
      n += 1;
      let dir = format!("c{n}");
      let name = format!("n{n}");
      ann.write(&name, "n\n");
      ann.commit("add");
      ann.push().unwrap();
      let (code, said) = script(
        &root,
        &format!(
          "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
        ),
      );
      assert_eq!(code, 0, "{said}");
      std::fs::remove_file(ann.dir.join(&name)).unwrap();
      ann.commit("remove");
      ann.push().unwrap();
      let own = if cmd == "push" { "echo k > k && $NV commit . k >/dev/null && " } else { "" };
      let (_, said) = script(
        &root.join(&dir),
        &format!(
          "{own}NV_DIE_AT=arrive-head $NV {cmd} . >/dev/null 2>&1; {git}; $NV commit . after 2>&1; $NV sync . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1"
        ),
      );
      ann.sync().unwrap();
      assert_eq!(ann.read(&name), None, "{cmd} {git}: {said}");
    }
  }
}

/// Eightieth round, beside Git: the seventy-ninth round's own commit settled as its own. The writer
/// committed n2-mine with Git, the ref changed the same line, a sync was cut short with L between
/// markers, and the writer settled L to its committed version, which is what Git's HEAD has. That
/// is the writer's settling, not Git's cleaning taking back what the sync wrote: the finish took it
/// for the latter, wrote the ref's L over it, and the writer's committed line was published nowhere.
#[test]
fn an_own_commit_settled_as_its_own_beside_git_after_a_cut_sync_is_kept() {
  let Some((root, url)) = shared_file("own-settled-git") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("L", "n1\nn2\nn3\n");
  ann.commit("start");
  ann.push().unwrap();
  for (n, point) in ["arrive-written", "arrive-standing", "arrive-head"].into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    ann.write("L", &format!("n1\nn2-theirs{n}\nn3\n"));
    ann.commit("theirs");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "printf 'n1\\nn2-mine\\nn3\\n' > L && git commit -qam mine; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; printf 'n1\\nn2-mine\\nn3\\n' > L; $NV sync . 2>&1; cat L; git add L; git commit -q --amend --no-edit 2>&1; $NV push . 2>&1"
      ),
    );
    ann.sync().unwrap();
    assert_eq!(ann.read("L").as_deref(), Some("n1\nn2-mine\nn3\n"), "{point}: the writer's settled commit is not on the ref: {said}");
    ann.write("L", "n1\nn2\nn3\n");
    ann.commit("reset");
    ann.push().unwrap();
  }
}

/// Eightieth round: the seventy-ninth round's own commit settled as its own, after two cuts. The
/// writer committed n2-mine, the ref changed the same line; a sync was cut short before it wrote,
/// the writer edited another line of L, the next sync was cut short with L between markers, and the
/// writer settled L to its committed version. Its edit is taken back, and its commit's change is
/// settled as its own: the push publishes n2-mine. The finish took all of it for an edit taken
/// back, and wrote the ref's L over it.
#[test]
fn an_own_commit_settled_as_its_own_after_two_cut_syncs_is_kept() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, point) in ["arrive-written", "arrive-standing"].into_iter().enumerate() {
    let (_root, run) = two_writers(&format!("own-settled-two-{n}"));
    assert_eq!(run("w1", "printf 'n1\\nn2\\nn3\\n' > L && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run("w2", "$NV sync . >/dev/null && printf 'n1\\nn2-theirs\\nn3\\n' > L && $NV commit . theirs >/dev/null && $NV push . >/dev/null")
        .0,
      0
    );
    let (_, said) = run(
      "w1",
      &format!(
        "printf 'n1\\nn2-mine\\nn3\\n' > L && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-noted $NV sync . >/dev/null 2>&1; sed -i 's/^n3$/n3-x/' L; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; printf 'n1\\nn2-mine\\nn3\\n' > L; $NV sync . 2>&1; cat L; $NV commit . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, now) = run("w2", "$NV sync . >/dev/null 2>&1; cat L");
    assert_eq!(now, "n1\nn2-mine\nn3\n", "{point}: the writer's settled commit is not on the ref: {said}");
  }
}

/// Eightieth round: the ref made a directory a file or a link, made a link a directory, or made a
/// file a directory; a sync of it was cut short once it had written the ref's L, and the writer,
/// with no change of its own there, put L back as committed. That is the sync's write taken back,
/// and the ref's L is written: the finish removed the writer's files and wrote nothing in their
/// place (an empty directory, and a commit that took the other writer's L off the ref), or said
/// `D L/t` of a file on disk and took it off the ref, or stopped on a file that exists.
#[test]
fn a_kind_put_back_after_a_cut_sync_lets_the_refs_kind_in() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let read = "find L | sort | while read p; do printf '%s:' \"$p\"; if [ -L \"$p\" ]; then printf 'l%s ' \"$(readlink \"$p\")\"; elif [ -d \"$p\" ]; then printf 'd '; else printf 'f%s ' \"$(cat \"$p\")\"; fi; done; echo";
  let mut n = 0;
  for (base, theirs) in [
    ("mkdir L && echo x1 > L/x && echo y1 > L/y", "rm -r L && echo theirs > L"),
    ("mkdir L && echo x1 > L/x && echo y1 > L/y", "rm -r L && ln -s c L"),
    ("ln -s c L", "rm L && mkdir L && echo t > L/t"),
    ("echo L > L", "rm L && mkdir L && echo t > L/t"),
  ] {
    for point in ["arrive-written", "arrive-standing", "arrive-head"] {
      n += 1;
      let (_root, run) = two_writers(&format!("kind-put-back-{n}"));
      assert_eq!(run("w1", &format!("echo c > c && {base} && $NV commit . first >/dev/null && $NV push . >/dev/null")).0, 0);
      assert_eq!(run("w2", &format!("$NV sync . >/dev/null && {theirs} && $NV commit . theirs >/dev/null && $NV push . >/dev/null")).0, 0);
      let (_, wanted) = run("w2", read);
      run(
        "w1",
        &format!(
          "echo c-mine > c && $NV commit . mine >/dev/null; cp -a L ../keep-L; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; rm -rf L; cp -a ../keep-L L; rm -rf ../keep-L; true"
        ),
      );
      let (code, said) = run("w1", &format!("$NV sync . 2>&1; $NV status . 2>&1; {read}"));
      assert_eq!(code, 0, "{base} / {theirs} at {point}: {said}");
      assert!(said.ends_with(&wanted), "{base} / {theirs} at {point}: the ref's L is not written: {said}");
      run("w1", "$NV commit . after >/dev/null 2>&1; $NV push . >/dev/null 2>&1");
      let (_, now) = run("w2", &format!("$NV sync . >/dev/null 2>&1; {read}"));
      assert_eq!(now, wanted, "{base} / {theirs} at {point}: the ref lost the other writer's L: {said}");
    }
  }
}

/// Eightieth round, the narrowing of the settling as one's own: the writer committed a change to
/// one line of L and the ref changed another, which merge as text with no clash. A sync was cut
/// short once it had written the merge, and the writer put L back as committed. Nothing was left
/// with both versions, so nothing was settled: that is the sync's write taken back, and the merge
/// is written again. Taken for the writer settling to its own side, the push took the other
/// writer's line off the ref, which nobody had been shown as a clash.
#[test]
fn a_clean_merge_put_back_as_committed_after_a_cut_sync_is_written_again() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  // Eighty-first round: before the head moved too (`arrive-written`, `arrive-standing`), where the
  // finish took the file back as the workspace had it for the writer's change.
  for (n, point) in ["arrive-written", "arrive-standing", "arrive-head"].into_iter().enumerate() {
    let (_root, run) = two_writers(&format!("clean-put-back-{n}"));
    assert_eq!(run("w1", "printf 'n1\\nn2\\nn3\\nn4\\nn5\\n' > L && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run(
        "w2",
        "$NV sync . >/dev/null && printf 'n1\\nn2\\nn3\\nn4\\nn5-theirs\\n' > L && $NV commit . theirs >/dev/null && $NV push . >/dev/null"
      )
      .0,
      0
    );
    let (_, said) = run(
      "w1",
      &format!(
        "printf 'n1-mine\\nn2\\nn3\\nn4\\nn5\\n' > L && $NV commit . mine >/dev/null; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; printf 'n1-mine\\nn2\\nn3\\nn4\\nn5\\n' > L; $NV sync . 2>&1; cat L; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, now) = run("w2", "$NV sync . >/dev/null 2>&1; cat L");
    assert_eq!(now, "n1-mine\nn2\nn3\nn4\nn5-theirs\n", "{point}: the other writer's line is not on the ref: {said}");
  }
}

/// Eighty-second round: the writer committed a change to one line of m and edited another, not
/// committed, which the ref changed too. The commits merge with the ref's with no clash; the edit
/// on top of them does not, and the sync, cut short, left m with both versions. The writer put m
/// back as committed: that takes the edit back, and the clean merge of the commits is written
/// again. Taken for the writer settling to its own side, the push took the other writer's line
/// off the ref, though the writer's commits never clashed with it.
#[test]
fn a_file_left_with_both_for_an_edit_then_put_back_as_committed_lets_the_clean_merge_in() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, point) in ["arrive-written", "unsettled-noted", "arrive-standing"].into_iter().enumerate() {
    let (_root, run) = two_writers(&format!("both-for-edit-{n}"));
    assert_eq!(run("w1", "printf '1\\n2\\n3\\n' > m && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run("w2", "$NV sync . >/dev/null && printf '1\\n2\\nA3\\n' > m && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0,
      0
    );
    let (_, said) = run(
      "w1",
      &format!(
        "printf 'B1\\n2\\n3\\n' > m && $NV commit . mine >/dev/null && printf 'B1\\n2\\nU3\\n' > m; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; printf 'B1\\n2\\n3\\n' > m; $NV sync . 2>&1; cat m; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, now) = run("w2", "$NV sync . >/dev/null 2>&1; cat m");
    assert_eq!(now, "B1\n2\nA3\n", "{point}: the other writer's line is not on the ref: {said}");
  }
}

/// Eighty-second round (states, B): g was a directory, both writers made it a file and changed
/// the same lines, and a sync cut short once it had written g with both versions; the writer then
/// made g a directory again. A file left with both versions cannot hold its removal, so the sync
/// that finishes the cut refuses, and its advice has to be one that works while the sync is cut
/// short (`nv git restore` is refused then). Followed, g put back as last committed is seen: the
/// sync finishes, g has both versions, and the writer's directory moved aside stays.
#[test]
fn a_file_left_with_both_and_made_a_directory_while_cut_short_can_be_put_back() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, point) in ["arrive-written", "unsettled-noted"].into_iter().enumerate() {
    let (_root, run) = two_writers(&format!("both-made-dir-{n}"));
    assert_eq!(run("w1", "mkdir g && echo z > g/z && echo w > g/w && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
    assert_eq!(
      run(
        "w2",
        "$NV sync . >/dev/null && rm -r g && printf '1\\n2\\nA3\\n' > g && $NV commit . theirs >/dev/null && $NV push . >/dev/null"
      )
      .0,
      0
    );
    let (_, refused) = run(
      "w1",
      &format!(
        "rm -r g && printf '1\\n2\\nB3\\n' > g && $NV commit . mine >/dev/null; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; rm -f g; mkdir g && echo mine > g/z; $NV sync . 2>&1; $NV sync . 2>&1"
      ),
    );
    assert!(refused.contains("nv git show HEAD:"), "{point}: the advice is not one that works while the sync is cut short: {refused}");
    let (_, said) =
      run("w1", "mv g g.mine && $NV git show HEAD:g > g 2>/dev/null; $NV sync . 2>&1; echo; cat g; cat g.mine/z; $NV status . 2>&1");
    assert!(said.contains("<<<<<<<") && said.contains("A3") && said.contains("B3"), "{point}: g is not left with both versions: {said}");
    assert!(said.contains("\nmine\n"), "{point}: the writer's directory moved aside is gone: {said}");
    assert!(!said.contains("was cut short while"), "{point}: the sync is still cut short: {said}");
  }
}

/// Eighty-first round, the same with what else a sync merges with no clash: the ref's mode merged
/// with the writer's committed content, and the ref's line merged with an edit of the writer's
/// not committed. Put back as the workspace had it before the sync, the merge is written again:
/// the ref's `+x` and line stay, and the writer's edit too.
#[test]
fn other_clean_merges_put_back_after_a_cut_sync_are_written_again() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  let (_root, run) = two_writers("clean-put-back-mode");
  assert_eq!(run("w1", "printf 'n1\\nn2\\nn3\\n' > L && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(run("w2", "$NV sync . >/dev/null && chmod +x L && $NV commit . theirs >/dev/null && $NV push . >/dev/null").0, 0);
  let (_, said) = run(
    "w1",
    "printf 'n1-mine\\nn2\\nn3\\n' > L && $NV commit . mine >/dev/null; NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; rm -f L; printf 'n1-mine\\nn2\\nn3\\n' > L; $NV sync . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1",
  );
  let (_, now) = run("w2", "$NV sync . >/dev/null 2>&1; cat L; test -x L && echo x");
  assert_eq!(now, "n1-mine\nn2\nn3\nx\n", "the ref's mode is not on the ref: {said}");

  let (_root, run) = two_writers("clean-put-back-edit");
  assert_eq!(run("w1", "printf 'n1\\nn2\\nn3\\nn4\\nn5\\n' > L && $NV commit . first >/dev/null && $NV push . >/dev/null").0, 0);
  assert_eq!(
    run(
      "w2",
      "$NV sync . >/dev/null && printf 'n1\\nn2\\nn3\\nn4\\nn5-theirs\\n' > L && $NV commit . theirs >/dev/null && $NV push . >/dev/null"
    )
    .0,
    0
  );
  let (_, said) = run(
    "w1",
    "printf 'n1-edit\\nn2\\nn3\\nn4\\nn5\\n' > L; NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; printf 'n1-edit\\nn2\\nn3\\nn4\\nn5\\n' > L; $NV sync . 2>&1; cat L; $NV commit . after 2>&1; $NV push . 2>&1",
  );
  let (_, now) = run("w2", "$NV sync . >/dev/null 2>&1; cat L");
  assert_eq!(now, "n1-edit\nn2\nn3\nn4\nn5-theirs\n", "the other writer's line or the edit is not on the ref: {said}");
}

/// The same beside Git, where the finish judges the put-back against what Git's HEAD has.
#[test]
fn a_clean_merge_put_back_as_committed_beside_git_after_a_cut_sync_is_written_again() {
  let Some((root, url)) = shared_file("clean-put-back-git") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("L", "n1\nn2\nn3\nn4\nn5\n");
  ann.commit("start");
  ann.push().unwrap();
  for (n, point) in ["arrive-written", "arrive-standing", "arrive-head"].into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    ann.write("L", &format!("n1\nn2\nn3\nn4\nn5-theirs{n}\n"));
    ann.commit("theirs");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "printf 'n1-mine{n}\\nn2\\nn3\\nn4\\nn5\\n' > L && git commit -qam mine; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; printf 'n1-mine{n}\\nn2\\nn3\\nn4\\nn5\\n' > L; $NV sync . 2>&1; cat L; git commit -qam after 2>&1; $NV push . 2>&1"
      ),
    );
    ann.sync().unwrap();
    assert_eq!(
      ann.read("L").as_deref(),
      Some(format!("n1-mine{n}\nn2\nn3\nn4\nn5-theirs{n}\n").as_str()),
      "{point}: the other writer's line is not on the ref: {said}"
    );
    ann.write("L", "n1\nn2\nn3\nn4\nn5\n");
    ann.commit("reset");
    ann.push().unwrap();
  }
}

/// Eighty-first round, beside Git: the writer committed one line of m and edited another without
/// committing; the ref changed that other line, which merges clean with the commit and clashes
/// with the edit. A sync cut short left m with both versions, and the writer threw the edit away
/// as Git would (`git checkout -- m`, `git stash`, `git reset --hard`). Its commits never clashed
/// with the ref: nothing was settled to the writer's side, and the clean merge is written again.
/// Taken for a settling of the writer's own, the push took the other writer's line off the ref.
#[test]
fn an_edit_discarded_after_a_cut_sync_clashed_lets_the_clean_merge_in_beside_git() {
  let Some((root, url)) = shared_file("edit-clash-discarded") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "n1\nn2\nn3\n");
  ann.commit("start");
  ann.push().unwrap();
  let cases = [("arrive-written", "git checkout -q -- m"), ("arrive-head", "git stash -q"), ("unsettled-noted", "git reset -q --hard")];
  for (n, (point, discard)) in cases.into_iter().enumerate() {
    let dir = format!("c{n}");
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo {dir} && cd {dir} && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    ann.write("m", &format!("n1\nn2\nn3-theirs{n}\n"));
    ann.commit("theirs");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join(&dir),
      &format!(
        "printf 'n1-mine{n}\\nn2\\nn3\\n' > m && git commit -qam mine && sed -i 3s/.*/n3-edit/ m; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; {discard}; $NV commit . 2>&1; $NV sync . 2>&1; $NV commit . after 2>&1; git add -A; git commit -qm after 2>&1; $NV push . 2>&1"
      ),
    );
    ann.sync().unwrap();
    assert_eq!(
      ann.read("m").as_deref(),
      Some(format!("n1-mine{n}\nn2\nn3-theirs{n}\n").as_str()),
      "{point}, {discard}: the other writer's line is not on the ref: {said}"
    );
    ann.write("m", "n1\nn2\nn3\n");
    ann.commit("reset");
    ann.push().unwrap();
  }
}

/// Eighty-first round: the ref made a directory a file or a link; a sync of it was cut short once
/// it had written the ref's L, and the writer put back one of the directory's files only, as
/// committed. Nothing of the writer's is in it: the sync undone, as when the whole directory is
/// put back, and the ref's L is written. The finish removed the file and wrote nothing, and the
/// commit after took the other writer's L off the ref.
#[test]
fn part_of_a_directory_put_back_after_a_cut_sync_lets_the_refs_kind_in() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, (theirs, point)) in
    [("echo theirs > L", "arrive-written"), ("echo theirs > L", "arrive-head"), ("ln -s c L", "arrive-standing")].into_iter().enumerate()
  {
    let (_root, run) = two_writers(&format!("part-put-back-{n}"));
    assert_eq!(
      run("w1", "echo c > c && mkdir L && echo x1 > L/x && echo y1 > L/y && $NV commit . first >/dev/null && $NV push . >/dev/null").0,
      0
    );
    assert_eq!(
      run("w2", &format!("$NV sync . >/dev/null && rm -r L && {theirs} && $NV commit . theirs >/dev/null && $NV push . >/dev/null")).0,
      0
    );
    let (_, said) = run(
      "w1",
      &format!(
        "echo c-mine > c && $NV commit . mine >/dev/null; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; rm -rf L; mkdir L; echo x1 > L/x; $NV sync . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, now) =
      run("w2", "$NV sync . >/dev/null 2>&1; if [ -L L ]; then echo link $(readlink L); elif [ -f L ]; then cat L; else find L; fi");
    let want = if theirs.starts_with("ln") { "link c\n" } else { "theirs\n" };
    assert_eq!(now, want, "{point}: the other writer's L is not on the ref: {said}");
  }
}

/// Eighty-first round: the directory the ref made a file or a link, put back whole as committed
/// after a sync cut short wrote the ref's L, and the sync that finishes it cut short in turn once
/// it had removed the directory's files. The next took L, missing, for the writer's removal of the
/// ref's file: "0 files written", and the commit after took the other writer's L off the ref.
#[test]
fn a_directory_put_back_then_a_finish_cut_short_lets_the_refs_kind_in() {
  if std::env::var("NV_SERVER").is_err() {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  }
  for (n, (theirs, point, put_back)) in [
    ("echo theirs > L", "arrive-written", "echo y1 > L/y"),
    ("ln -s c L", "arrive-standing", "echo y1 > L/y"),
    ("echo theirs > L", "arrive-written", "true"),
  ]
  .into_iter()
  .enumerate()
  {
    let (_root, run) = two_writers(&format!("finish-cut-removed-{n}"));
    assert_eq!(
      run("w1", "echo c > c && mkdir L && echo x1 > L/x && echo y1 > L/y && $NV commit . first >/dev/null && $NV push . >/dev/null").0,
      0
    );
    assert_eq!(
      run("w2", &format!("$NV sync . >/dev/null && rm -r L && {theirs} && $NV commit . theirs >/dev/null && $NV push . >/dev/null")).0,
      0
    );
    let (_, said) = run(
      "w1",
      &format!(
        "echo c-mine > c && $NV commit . mine >/dev/null; NV_DIE_AT={point} $NV sync . >/dev/null 2>&1; rm -rf L; mkdir L; echo x1 > L/x; {put_back}; NV_DIE_AT=arrive-removed $NV sync . >/dev/null 2>&1; $NV sync . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    let (_, now) =
      run("w2", "$NV sync . >/dev/null 2>&1; if [ -L L ]; then echo link $(readlink L); elif [ -f L ]; then cat L; else find L; fi");
    let want = if theirs.starts_with("ln") { "link c\n" } else { "theirs\n" };
    assert_eq!(now, want, "{point}, {put_back}: the other writer's L is not on the ref: {said}");
  }
}

/// Eighty-first round: beside Git, a commit a sync held a file out of, with another commit after
/// it, settled and committed as the sync said (`git commit --trailer 'Settled: ...'`). The push
/// refuses the commit left with nothing, and the way out it named folded all of them into it
/// under its message alone: the message of the commit after it and the trailer that says what
/// was settled were gone from the ref.
#[test]
fn the_way_out_of_an_empty_commit_keeps_every_message() {
  let Some((root, url)) = shared_file("empty-commit-messages") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  ann.write("m", "1\n2\n3\n");
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  ann.write("m", "A1\n2\n3\n");
  ann.commit("a1");
  ann.push().unwrap();
  let (_, said) = script(
    &root.join("c"),
    "printf 'B1\\n2\\n3\\n' > m && git commit -qam c1 && echo eK > e && git add e && git commit -qm k-message; $NV sync . 2>&1; printf 'B1\\nA1\\n2\\n3\\n' > m; settle=$($NV sync . 2>&1 | grep -oE '`git commit [^`]*`' | head -1 | tr -d '`'); git add -A; eval \"$settle\"; refused=$($NV push . 2>&1); echo \"$refused\"; eval \"$(echo \"$refused\" | grep -oE '[$] git reset --soft .*' | cut -c3-)\"; $NV push . 2>&1; git log --format=%B -1",
  );
  assert!(said.contains("k-message") && said.contains("\nSettled: m with "), "a message is gone: {said}");
  ann.sync().unwrap();
  assert_eq!(ann.read("m").as_deref(), Some("B1\nA1\n2\n3\n"), "{said}");
  assert_eq!(ann.read("e").as_deref(), Some("eK\n"), "{said}");
}

/// Eighty-second round, beside Git: a sync killed once nv stood where it went and before Git was
/// brought along, so that Git showed what it wrote as changes, and Git's own cleaning (`git
/// checkout --`, `git restore`, `git reset --hard`) put them back. Where the ref had changed a
/// file's content that was the sync undone, and the ref's was written; where it removed a file or
/// a directory, made a directory a file or a file a directory, what Git put back stood as the
/// writer's, and the commit after took the other writer's change off the ref.
#[test]
fn git_cleaning_before_git_is_brought_along_lets_the_refs_removals_and_kinds_in() {
  let cases: [(&str, &str, &str, Option<&str>); 4] = [
    ("printf 'l1\\n' > L", "rm L", "git checkout -q -- L", None),
    ("mkdir L && echo x1 > L/x && echo y1 > L/y", "rm -r L && echo theirs > L", "git reset -q --hard", Some("theirs\n")),
    ("printf 'l1\\n' > L", "rm L && mkdir L && echo t > L/t", "git checkout -q -- L", None),
    ("mkdir L && echo x1 > L/x && echo y1 > L/y", "rm -r L", "git restore L", None),
  ];
  for (n, (start, theirs, clean, want)) in cases.into_iter().enumerate() {
    let Some((root, url)) = shared_file(&format!("git-clean-kinds-{n}")) else { return };
    let mut ann = Peer::new(&root, "ann", &[], &url);
    assert_eq!(script(&ann.dir, start).0, 0);
    ann.commit("start");
    ann.push().unwrap();
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    assert_eq!(script(&ann.dir, theirs).0, 0);
    ann.commit("theirs");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join("c"),
      &format!(
        "echo mine > c && git add c && git commit -qm mine; NV_DIE_AT=mirror-begun $NV sync . >/dev/null 2>&1; git status --short; {clean}; $NV sync . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1"
      ),
    );
    ann.sync().unwrap();
    let (_, now) = script(&ann.dir, "if [ -d L ]; then find L | sort; elif [ -e L ]; then cat L; else echo gone; fi");
    let want = match (want, theirs.contains("mkdir")) {
      (Some(text), _) => text.to_string(),
      (None, true) => "L\nL/t\n".to_string(),
      (None, false) => "gone\n".to_string(),
    };
    assert_eq!(now, want, "{theirs}, {clean}: the other writer's L is not on the ref: {said}");
  }
}

/// Eighty-third round, beside Git: `nv restore <dir> before-sync` killed before Git was brought
/// along, after a sync that put the writer's own commit on the ref's. nv went back to the commit
/// as it was before the sync, not below where the two last agreed, and Git's commit made then
/// (`git commit -am`) took in the files nv wrote back: a revert of the other writer's commit,
/// which the push published unsaid.
#[test]
fn a_git_commit_after_a_cut_before_sync_over_a_rebased_commit_does_not_revert_the_ref() {
  let Some((root, url)) = shared_file("git-commit-cut-before-sync") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  assert_eq!(script(&ann.dir, "printf 'l1\\nl2\\nl3\\n' > L && echo c > c").0, 0);
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(script(&ann.dir, "sed -i s/l2/l2-theirs/ L && echo n > N").0, 0);
  ann.commit("theirs");
  ann.push().unwrap();
  let (_, said) = script(
    &root.join("c"),
    "echo c-mine > c && git commit -qam mine && $NV sync . >/dev/null 2>&1; NV_DIE_AT=mirror-begun $NV restore . before-sync >/dev/null 2>&1; git commit -qam wip; $NV sync . 2>&1; $NV push . 2>&1",
  );
  // Git's commit alone is the revert: not pushed until what put it back is committed.
  assert!(said.contains("the push was refused"), "{said}");
  ann.sync().unwrap();
  assert_eq!(ann.read("L").as_deref(), Some("l1\nl2-theirs\nl3\n"), "the other writer's line is off the ref: {said}");
  let (_, said) = script(&root.join("c"), "$NV commit . after 2>&1; $NV push . 2>&1");
  assert!(said.contains("pushed"), "{said}");
  ann.sync().unwrap();
  assert_eq!(ann.read("L").as_deref(), Some("l1\nl2-theirs\nl3\n"), "the other writer's line is off the ref: {said}");
  assert_eq!(ann.read("N").as_deref(), Some("n\n"), "the other writer's file is off the ref: {said}");
}

/// Eighty-third round: a sync cut short after it had made a file a directory, and the writer made
/// it a file again, edited. Every sync after failed with the system's words for the file under
/// it ("File exists"), and nothing named the file in the way or said what to do with it.
#[test]
fn a_file_made_again_where_a_cut_sync_needs_a_directory_is_named() {
  let Some((root, url)) = shared_file("file-again-over-dir") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  let mut bob = Peer::new(&root, "bob", &[], &url);
  assert_eq!(script(&ann.dir, "printf 'a1\\na2\\na3\\n' > a && echo b > b").0, 0);
  ann.commit("start");
  ann.push().unwrap();
  bob.sync().unwrap();
  assert_eq!(script(&ann.dir, "rm a && mkdir a && echo z > a/z").0, 0);
  ann.commit("dir");
  ann.push().unwrap();
  let (_, said) =
    script(&bob.dir, "NV_DIE_AT=arrive-written $NV sync . >/dev/null 2>&1; rm -rf a; printf 'a1\\na2-edit\\na3\\n' > a; $NV sync . 2>&1");
  assert!(said.contains("`a` is a file where") && said.contains("`a/z`"), "the file in the way is not named: {said}");
  assert_eq!(bob.read("a").as_deref(), Some("a1\na2-edit\na3\n"), "{said}");
}

/// Eighty-third round, beside Git: a sync cut short before Git was brought along, Git's cleaning
/// (`git checkout -- L M`) put back what the sync had written, and a mark named that. The next
/// sync took the cleaning for the sync undone and put the files back as the ref has them, but the
/// mark held the cleaning as the writer's own edit: going back to it, and committing, took the
/// other writer's line and removal off the ref. What Git's cleaning undid of the sync is not
/// recorded as the writer's while Git is still to be brought along.
#[test]
fn a_mark_of_git_cleaning_before_git_is_brought_along_does_not_revert_the_ref() {
  let Some((root, url)) = shared_file("mark-git-clean") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  assert_eq!(script(&ann.dir, "printf 'l1\\nl2\\nl3\\nl4\\n' > L && echo m > M && echo c > c").0, 0);
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  assert_eq!(script(&ann.dir, "sed -i s/l2/l2-theirs/ L && rm M").0, 0);
  ann.commit("theirs");
  ann.push().unwrap();
  let (_, said) = script(
    &root.join("c"),
    "NV_DIE_AT=mirror-begun $NV sync . >/dev/null 2>&1; git checkout -q -- L M; $NV mark . x 2>&1; $NV sync . 2>&1; $NV restore . x 2>&1; $NV commit . wip 2>&1; $NV push . 2>&1",
  );
  ann.sync().unwrap();
  assert_eq!(ann.read("L").as_deref(), Some("l1\nl2-theirs\nl3\nl4\n"), "the other writer's line is off the ref: {said}");
  assert_eq!(ann.read("M"), None, "the file the other writer removed is back on the ref: {said}");
}

/// Eighty-third round, beside Git: `nv restore <dir> pushed` cut short before Git was brought along
/// left Git on the commit it set aside with the ref's files, and the writer committed what
/// `git status` showed with Git. The sync took that commit for a revert nobody asked for and put
/// the set-aside file back, and the push published what was set aside. Reverting the workspace's
/// own commits is what was asked for: the ref keeps its file.
#[test]
fn a_git_commit_after_a_cut_restore_pushed_does_not_publish_what_was_set_aside() {
  let Some((root, url)) = shared_file("git-commit-cut-pushed") else { return };
  let mut ann = Peer::new(&root, "ann", &[], &url);
  assert_eq!(script(&ann.dir, "echo c > c && echo a > a").0, 0);
  ann.commit("start");
  ann.push().unwrap();
  let (code, said) = script(
    &root,
    &format!(
      "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
    ),
  );
  assert_eq!(code, 0, "{said}");
  let (_, said) = script(
    &root.join("c"),
    "echo c-mine > c && git commit -qam mine; NV_DIE_AT=mirror-begun $NV restore . pushed >/dev/null 2>&1; git commit -qam wip; $NV sync . 2>&1; $NV commit . after 2>&1; $NV push . 2>&1",
  );
  ann.sync().unwrap();
  assert_eq!(ann.read("c").as_deref(), Some("c\n"), "what was set aside was published: {said}");
}

/// Eighty-third round, beside Git: the same window, and the writer edits after Git's cleaning, so
/// that the files are no longer byte for byte as Git had them. The edit stood on what Git had
/// before the sync, and was taken for an edit of what the ref has: the commit after took the
/// other writer's line off the ref, and put back the file it removed, unsaid. The edit is merged
/// with the ref's change; where they clash both versions are left to settle, and a file the ref
/// removed that the writer edited is named.
#[test]
fn an_edit_after_git_cleaning_before_git_is_brought_along_is_merged_with_the_ref() {
  for (n, edit, clash) in [(0, "echo l7-mine >> L", false), (1, "sed -i s/l2/l2-mine/ L", true)] {
    let Some((root, url)) = shared_file(&format!("git-clean-edit-{n}")) else { return };
    let mut ann = Peer::new(&root, "ann", &[], &url);
    assert_eq!(script(&ann.dir, "printf 'l1\\nl2\\nl3\\nl4\\nl5\\nl6\\n' > L && echo m > M").0, 0);
    ann.commit("start");
    ann.push().unwrap();
    let (code, said) = script(
      &root,
      &format!(
        "git clone -q repo c && cd c && git config user.name c && git config user.email c@example.com && $NV adopt . >/dev/null && $NV remote . {url} main && $NV sync . >/dev/null"
      ),
    );
    assert_eq!(code, 0, "{said}");
    assert_eq!(script(&ann.dir, "sed -i s/l2/l2-theirs/ L && rm M").0, 0);
    ann.commit("theirs");
    ann.push().unwrap();
    let (_, said) = script(
      &root.join("c"),
      &format!(
        "echo mine > c && git add c && git commit -qm mine; NV_DIE_AT=mirror-begun $NV sync . >/dev/null 2>&1; git checkout -q -- L M; {edit}; echo m-mine >> M; $NV sync . 2>&1"
      ),
    );
    let l = std::fs::read_to_string(root.join("c").join("L")).unwrap();
    assert!(l.contains("l2-theirs"), "the ref's line is not in L: {l}\n{said}");
    assert!(said.contains("M"), "M, which the ref removed and the writer edited, is not named: {said}");
    if clash {
      assert!(l.contains("l2-mine") && l.contains("<<<<<<<"), "{l}\n{said}");
      assert!(!script(&root.join("c"), "$NV push . 2>&1").1.contains("pushed"), "pushed with L unsettled");
    } else {
      assert_eq!(l, "l1\nl2-theirs\nl3\nl4\nl5\nl6\nl7-mine\n", "{said}");
      let (_, said) = script(&root.join("c"), "$NV commit . after 2>&1; $NV push . 2>&1");
      ann.sync().unwrap();
      assert_eq!(ann.read("L").as_deref(), Some("l1\nl2-theirs\nl3\nl4\nl5\nl6\nl7-mine\n"), "{said}");
    }
  }
}

/// Issues and pull requests on a ref under the rule `comm` (`docs/comm.md`): opened, commented on
/// by many writers at once, all landing, numbered by the server and answered with the number,
/// listed and shown with the label of the key that landed each file. A commenter's key writes
/// them and no code; a reader's writes nothing.
#[test]
fn issues_and_pull_requests_on_comm() {
  let Some((root, url)) = shared_file("comm") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  let run = |who: &str, text: &str| script(&root, &format!("export NV_KEYS=\"$PWD/keys-{who}\"; unset NV_TOKEN; {text}"));
  let ok = |who: &str, text: &str| {
    let (code, said) = run(who, text);
    assert_eq!(code, 0, "{who}: {text}: {said}");
    said
  };
  ok("admin", &format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  for (label, may) in [("alice", "write"), ("bob", "commenter"), ("carol", "read")] {
    let key = ok("admin", &format!("$NV grant {url} {label} {may} 2>/dev/null"));
    ok(label, &format!("printf '%s' '{}' | $NV key {url} >/dev/null", key.trim()));
  }
  ok("admin", &format!("$NV team rule {url} comm comm"));
  // `main`, for a pull request to name.
  ok(
    "alice",
    &format!(
      "$NV git init -q -b main m && echo a > m/a && $NV commit m first >/dev/null && $NV remote m {url} main >/dev/null && $NV push m >/dev/null 2>&1"
    ),
  );

  // The number, and nothing else, on standard output.
  assert_eq!(ok("bob", &format!("$NV issue open {url} 'it crashes' 'on start, every time' 2>/dev/null")).trim(), "1");
  // Eight writers at once on one issue: every one lands, none retried by hand.
  ok("bob", &format!("for i in 1 2 3 4 5 6 7 8; do $NV issue comment {url} 1 \"me too $i\" >/dev/null 2>&1 & done; wait"));
  let (code, said) =
    run("bob", &format!("for i in 1 2 3 4 5 6 7 8; do $NV issue comment {url} 1 \"again $i\" 2>&1 || echo FAILED & done; wait"));
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("FAILED"), "{said}");
  assert_eq!(ok("alice", &format!("$NV pr open {url} 'fix the crash' main main 'closes #1' 2>/dev/null")).trim(), "2");
  // A pull request of a ref the repository does not have is refused, by the rule.
  let (code, said) = run("alice", &format!("$NV pr open {url} 'nothing' nowhere main 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("`nowhere`"), "{said}");
  ok("alice", &format!("$NV issue label {url} 1 bug >/dev/null 2>&1 && $NV issue close {url} 1 >/dev/null 2>&1"));

  let listed = ok("carol", &format!("$NV issue list {url} 2>&1"));
  assert!(
    listed.contains("#1")
      && listed.contains("closed")
      && listed.contains("it crashes")
      && listed.contains("16 comments")
      && listed.contains("bug"),
    "{listed}"
  );
  assert!(!listed.contains("#2"), "pull requests are listed by `nv pr list`: {listed}");
  let open = ok("carol", &format!("$NV issue list {url} open 2>&1"));
  assert!(!open.contains("#1"), "{open}");
  let pulls = ok("carol", &format!("$NV pr list {url} 2>&1"));
  assert!(pulls.contains("#2") && pulls.contains("fix the crash") && pulls.contains("main") && pulls.contains("alice"), "{pulls}");

  // A comment that would clear the screen of whoever reads it is shown without what does that.
  ok("bob", &format!("$NV issue comment {url} 1 \"$(printf 'gone\\033[2J\\rhere')\" >/dev/null 2>&1"));
  // Shown whole: what each file says, under the label of the key that landed it.
  let shown = ok("carol", &format!("$NV issue show {url} 1 2>&1"));
  assert!(shown.contains("gone[2Jhere") && !shown.contains('\u{1b}') && !shown.contains('\r'), "{shown:?}");
  assert!(shown.contains("#1 it crashes") && shown.contains("closed") && shown.contains("on start, every time"), "{shown}");
  assert!(shown.contains("bob") && shown.contains("me too 3") && shown.contains("again 8") && shown.contains("alice"), "{shown}");
  assert!(shown.find("on start, every time").unwrap() < shown.find("me too").unwrap(), "{shown}");

  // A commenter's key writes no code; a reader's writes no comment.
  let (code, said) =
    run("bob", &format!("$NV clone {url} main b >/dev/null 2>&1 && echo x > b/x && $NV commit b x >/dev/null && $NV push b 2>&1"));
  assert_ne!(code, 0, "{said}");
  let (code, said) = run("carol", &format!("$NV issue comment {url} 1 'no' 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("may read"), "{said}");
  // Nor is a comment made on an issue that is not there.
  let (code, said) = run("bob", &format!("$NV issue comment {url} 9 'where' 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("9"), "{said}");
}

/// Edits and hides (`docs/comm.md`, "A file"): `nv issue edit` replaces the text of what opened an
/// issue or of a comment, `retitle` its title, `hide` hides a comment; each is a new file, and
/// `show` shows the last edit in its place and a hidden comment without its text. What an edit or
/// a hide cannot be of is refused before anything is written.
#[test]
fn edits_and_hides_of_an_issue_are_shown_applied() {
  let Some((root, url)) = shared_file("comm-edit") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  let run = |who: &str, text: &str| script(&root, &format!("export NV_KEYS=\"$PWD/keys-{who}\"; unset NV_TOKEN; {text}"));
  let ok = |who: &str, text: &str| {
    let (code, said) = run(who, text);
    assert_eq!(code, 0, "{who}: {text}: {said}");
    said
  };
  ok("admin", &format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  for (label, may) in [("bob", "commenter"), ("carol", "read")] {
    let key = ok("admin", &format!("$NV grant {url} {label} {may} 2>/dev/null"));
    ok(label, &format!("printf '%s' '{}' | $NV key {url} >/dev/null", key.trim()));
  }
  ok("admin", &format!("$NV team rule {url} comm comm"));
  assert_eq!(ok("bob", &format!("$NV issue open {url} 'old title' 'first body' 2>/dev/null")).trim(), "1");
  ok("bob", &format!("$NV issue comment {url} 1 'buy things' 2>/dev/null && $NV issue comment {url} 1 'typo heer' 2>/dev/null"));
  let shown = ok("carol", &format!("$NV issue show {url} 1 2>&1"));
  // Each file is shown under its name, which is what an edit or a hide names.
  let comments: Vec<String> = shown
    .lines()
    .filter(|l| l.ends_with(", bob, comment"))
    .map(|l| l.trim_start_matches("--- ").split(',').next().unwrap().to_string())
    .collect();
  assert_eq!(comments.len(), 2, "{shown}");
  let (spam, typo) = (&comments[0], &comments[1]);

  ok("bob", &format!("$NV issue edit {url} 1 open 'second body' 2>/dev/null"));
  ok("bob", &format!("$NV issue retitle {url} 1 'new title' 2>/dev/null"));
  ok("bob", &format!("$NV issue edit {url} 1 {typo} 'typo here' 2>/dev/null"));
  ok("bob", &format!("$NV issue hide {url} 1 {spam} spam 2>/dev/null"));
  let shown = ok("carol", &format!("$NV issue show {url} 1 2>&1"));
  assert!(shown.starts_with("#1 new title\n"), "{shown}");
  assert!(shown.contains("second body") && !shown.contains("first body"), "{shown}");
  assert!(shown.contains("typo here") && !shown.contains("typo heer"), "{shown}");
  assert!(shown.contains(&format!("--- {spam}, bob, comment, hidden by bob (spam)")) && !shown.contains("buy things"), "{shown}");
  assert!(ok("carol", &format!("$NV issue list {url} 2>&1")).contains("new title"), "the server folds the title too");

  // Refused, and nothing written: a hide of what opened it, an edit of an edit, a reason that is
  // not one, a file it does not have, and a key that may only read.
  let files = shown.matches("\n--- ").count();
  let edit = shown.lines().find(|l| l.contains(", bob, edit (")).unwrap().trim_start_matches("--- ").split(',').next().unwrap().to_string();
  for (who, form, says) in [
    ("bob", format!("hide {url} 1 open"), "a hide is of a comment"),
    ("bob", format!("edit {url} 1 {edit} 'x'"), "an edit is of what opened it"),
    ("bob", format!("hide {url} 1 {typo} rude"), "not as `rude`"),
    ("bob", format!("hide {url} 1 01JF0000000000000000000000"), "has no file"),
    ("carol", format!("edit {url} 1 open 'x'"), "may read"),
  ] {
    let (code, said) = run(who, &format!("$NV issue {form} 2>&1"));
    assert_ne!(code, 0, "{form}: {said}");
    assert!(said.contains(says), "{form}: {said}");
  }
  assert_eq!(ok("carol", &format!("$NV issue show {url} 1 2>&1")).matches("\n--- ").count(), files);
}

/// A pull request is merged by promotion (`docs/comm.md`, "Merging"): `nv pr pin` pins its head
/// for its base under an approved policy, a checker checks it, and the supervisor's promotion moves
/// the base and lands the server's `merge` on `comm` in the same step. Merged, it is not pinned
/// for again.
#[test]
fn a_pull_request_is_merged_by_promoting_the_candidate_pinned_for_it() {
  let Some((root, url)) = shared_file("comm-merge") else { return };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = std::env::var("NV_SERVER").unwrap();
  let server = server.trim_end_matches('/');
  let run = |who: &str, text: &str| script(&root, &format!("export NV_KEYS=\"$PWD/keys-{who}\"; unset NV_TOKEN; {text}"));
  let ok = |who: &str, text: &str| {
    let (code, said) = run(who, text);
    assert_eq!(code, 0, "{who}: {text}: {said}");
    said
  };
  ok("admin", &format!("printf '%s\\n' '{admin}' | $NV key {server}"));
  for (label, may) in [("w", "worker"), ("c", "checker"), ("s", "supervisor")] {
    let key = ok("admin", &format!("$NV grant {url} {label} {may} 2>/dev/null"));
    ok(label, &format!("printf '%s' '{}' | $NV key {url} >/dev/null", key.trim()));
  }
  ok("admin", &format!("$NV team rule {url} comm comm"));
  ok(
    "admin",
    &format!(
      "$NV git init -q -b main m && printf '[checks.good]\\nrun = \"grep -q good f\"\\n' > m/nv.toml && echo good > m/f && $NV commit m first --no-checks >/dev/null && $NV remote m {url} main >/dev/null && $NV push m >/dev/null 2>&1"
    ),
  );
  ok("admin", &format!("$NV team rule {url} main promoted"));
  let policy = ok("admin", "$NV team policy m/nv.toml").trim().to_string();
  ok("admin", &format!("$NV team approve {url} {policy}"));
  ok(
    "w",
    &format!(
      "$NV clone {url} main w >/dev/null 2>&1 && $NV trust w >/dev/null && $NV remote w {url} topic >/dev/null && echo 'good two' > w/f && $NV commit w two --no-checks >/dev/null && $NV push w >/dev/null 2>&1"
    ),
  );
  assert_eq!(ok("w", &format!("$NV pr open {url} 'make f better' topic main 2>/dev/null")).trim(), "1");
  assert_eq!(ok("w", &format!("$NV issue open {url} 'a bug' 2>/dev/null")).trim(), "2");
  // An issue is not merged, nor is a worker's key what pins.
  let (code, said) = run("s", &format!("$NV pr pin {url} 2 {policy} 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("#2 is an issue"), "{said}");
  let (code, said) = run("w", &format!("$NV pr pin {url} 1 {policy} 2>&1"));
  assert_ne!(code, 0, "{said}");

  // The candidate's number, and nothing else, on standard output.
  let n = ok("s", &format!("$NV pr pin {url} 1 {policy} 2>pinned")).trim().to_string();
  let said = std::fs::read_to_string(root.join("pinned")).unwrap();
  assert!(said.contains("`topic` for `main`") && said.contains("merges #1"), "{said}");
  ok("c", &format!("$NV team check {url} {n}"));
  // Not merged before it is promoted.
  assert!(ok("w", &format!("$NV pr show {url} 1 2>&1")).lines().nth(1).unwrap().contains("open"));
  ok("s", &format!("$NV team promote {url} {n} 2>&1"));
  ok("s", &format!("$NV clone {url} main look >/dev/null 2>&1"));
  assert_eq!(std::fs::read_to_string(root.join("look/f")).unwrap(), "good two\n");
  let shown = ok("w", &format!("$NV pr show {url} 1 2>&1"));
  assert!(shown.lines().nth(1).unwrap().contains("merged"), "{shown}");
  assert!(shown.contains(", server, merge (") && shown.contains(&format!("candidate: {n}")) && shown.contains("base: main"), "{shown}");
  assert!(ok("w", &format!("$NV pr list {url} merged 2>&1")).contains("#1"));
  // Merged, it is not pinned for again.
  let (code, said) = run("s", &format!("$NV pr pin {url} 1 {policy} 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("#1 is merged"), "{said}");
}

/// Git clones and fetches from the server over smart HTTP (`docs/comm.md`, step 4), with real Git
/// as the oracle: the history nv imported and pushed comes back with Git's own ids, whole by
/// `fsck`; a fetch after a push brings the new commit and only what it changed; a key goes as a
/// bearer or as Basic's password, and with none Git is asked for one; and Git is not let push.
#[test]
fn git_clones_and_fetches_what_nv_pushed() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let Ok(admin) = std::env::var("NV_TOKEN") else {
    eprintln!("NV_TOKEN is not set: the server's own key is needed to make keys");
    return;
  };
  let server = server.trim_end_matches('/');
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("remote-git-http");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  let url = format!("{server}/t/git-http-{unique}");
  let run = |text: &str| script(&root, &format!("export GIT_TERMINAL_PROMPT=0; {text}"));
  let ok = |text: &str| {
    let (code, said) = run(text);
    assert_eq!(code, 0, "{text}: {said}");
    said
  };
  // A history of one line with what a tree can hold: directories deep and gone, a file that
  // becomes a directory and one that goes the other way, modes changed, a link, another
  // repository's commit, a rename, and a commit that changes nothing.
  ok(
    r#"set -e
    git init -q -b main src && cd src
    mkdir -p docs/x/y src bin && echo readme > README && echo 'fn a() {}' > src/a.rs && echo 'fn b() {}' > src/b.rs
    printf '#!/bin/sh\necho run\n' > bin/run && chmod +x bin/run && echo deep > docs/x/y/z.md && ln -s README link
    git add -A && git commit -q -m first
    echo 'fn a() { 1 }' > src/a.rs && git rm -q src/b.rs && git mv docs/x/y/z.md docs/z.md
    git update-index --add --cacheinfo 160000,0123456789abcdef0123456789abcdef01234567,vendor/sub
    git commit -qam second
    git rm -rq src && echo 'now a file' > src && chmod -x bin/run && git add src bin/run && git commit -q -m 'dir to file'
    git rm -q link && mkdir link && echo inner > link/inner.txt && chmod +x README && git add link README && git commit -q -m 'file to dir'
    git commit -q --allow-empty -m 'nothing changed'
    test "$(git rev-list --count HEAD)" = 5
  "#,
  );
  ok(&format!(
    "$NV import src store >/dev/null && $NV checkout store HEAD ws >/dev/null && $NV remote ws {url} main >/dev/null && $NV push ws >/dev/null 2>&1"
  ));
  let bearer = format!("-c http.extraHeader='Authorization: Bearer {admin}'");

  // Cloned, it is the history Git made, id for id.
  ok(&format!("git {bearer} clone -q {url} clone 2>&1"));
  assert_eq!(ok("git -C clone log --format='%H %s' main"), ok("git -C src log --format='%H %s' main"));
  assert_eq!(ok("git -C clone rev-parse HEAD"), ok("git -C src rev-parse HEAD"));
  ok("git -C clone fsck --strict --no-dangling 2>&1");
  assert_eq!(ok("git -C clone status --porcelain"), "");
  assert_eq!(ok("cat clone/link/inner.txt clone/src"), "inner\nnow a file\n");

  // A commit pushed with nv comes with a fetch: the commit, the root's tree and the new file.
  ok("echo more > ws/more.txt && $NV commit ws 'more from nv' >/dev/null && $NV push ws >/dev/null 2>&1");
  assert!(ok("git -C clone count-objects").starts_with("0 objects"));
  ok(&format!("git {bearer} -C clone fetch -q origin 2>&1"));
  let fetched = ok("git -C clone count-objects");
  assert!(fetched.starts_with("3 objects"), "{fetched}");
  assert_eq!(ok("git -C clone rev-parse origin/main"), ok("$NV git -C ws rev-parse HEAD"));
  assert_eq!(ok("git -C clone log -1 --format=%s origin/main"), "more from nv\n");
  ok("git -C clone fsck --strict --no-dangling 2>&1");
  // And a second ref, which `ls-remote` names beside the first and HEAD.
  ok(&format!(
    "$NV remote ws {url} dev >/dev/null && echo dev > ws/dev.txt && $NV commit ws dev >/dev/null && $NV push ws >/dev/null 2>&1"
  ));
  let listed = ok(&format!("git {bearer} ls-remote --symref {url}"));
  let tip = ok("$NV git -C ws rev-parse HEAD");
  assert!(listed.contains("ref: refs/heads/main\tHEAD"), "{listed}");
  assert!(listed.contains(&format!("{}\trefs/heads/dev", tip.trim())), "{listed}");
  ok(&format!("git {bearer} -C clone fetch -q origin dev && git -C clone fsck --strict --no-dangling 2>&1"));
  assert_eq!(ok("git -C clone rev-parse FETCH_HEAD"), tip);

  // With no key, Git is told to ask for one as Basic asks, and with none to give it stops.
  let (code, said) = run(&format!("git ls-remote {url} 2>&1"));
  assert_ne!(code, 0, "{said}");
  let (_, headers) = run(&format!("curl -s -o /dev/null -D - '{url}/info/refs?service=git-upload-pack'"));
  assert!(headers.to_lowercase().contains("www-authenticate: basic"), "{headers}");
  // A key of the repository's own, as the password of Basic, reads it; any name goes with it.
  let reader = ok(&format!("NV_TOKEN='{admin}' $NV grant {url} git-reader read 2>/dev/null"));
  let with_key = url.replacen("://", &format!("://anyone:{}@", reader.trim()), 1);
  assert!(ok(&format!("git ls-remote {with_key}")).contains("refs/heads/main"));
  // A key that is not one is refused, as Basic refuses.
  let (code, said) = run(&format!("git ls-remote {} 2>&1", url.replacen("://", "://anyone:nv_not-a-key@", 1)));
  assert_ne!(code, 0, "{said}");

  // Git does not push here: it is refused before anything is sent, and the ref is as it was.
  let before = ok(&format!("curl -s -H 'Authorization: Bearer {admin}' {url}/refs/main"));
  let (code, said) =
    run(&format!("cd clone && echo git > git.txt && git add git.txt && git commit -q -m git && git {bearer} push origin HEAD:main 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("nv push"), "{said}");
  assert_eq!(ok(&format!("curl -s -H 'Authorization: Bearer {admin}' {url}/refs/main")), before);
}
