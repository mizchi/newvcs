//! One namespace of repositories in one store, and a directory of one
//! repository standing in another by its id.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const NV: &str = env!("CARGO_BIN_EXE_nv");

fn sh(dir: &Path, script: &str) -> Output {
  let mut c = Command::new("sh");
  c.arg("-c").arg(script).current_dir(dir).env("NV", NV).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null");
  for (key, value) in
    [("AUTHOR_NAME", "A"), ("AUTHOR_EMAIL", "a@example.com"), ("COMMITTER_NAME", "C"), ("COMMITTER_EMAIL", "c@example.com")]
  {
    c.env(format!("GIT_{key}"), value);
  }
  common::bounded(&mut c)
}

fn ok(dir: &Path, script: &str) -> String {
  let out = sh(dir, script);
  assert!(
    out.status.success(),
    "`{script}` failed ({}):\n{}{}",
    out.status,
    String::from_utf8_lossy(&out.stdout),
    String::from_utf8_lossy(&out.stderr)
  );
  String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Two Git repositories, a library and an application, imported into one store.
fn two_repositories(name: &str) -> PathBuf {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("links-{name}"));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(
    &dir,
    "git init -q -b main lib && cd lib && mkdir -p src/deep docs && echo 'pub fn a() {}' > src/a.rs && echo 'pub fn b() {}' > src/deep/b.rs && printf '#!/bin/sh\\n' > src/gen.sh && chmod +x src/gen.sh && echo guide > docs/guide.md && git add -A && git commit -q -m 'lib: first'",
  );
  ok(
    &dir,
    "git init -q -b main app && cd app && mkdir -p src && echo 'fn main() {}' > src/main.rs && echo readme > README.md && git add -A && git commit -q -m 'app: first'",
  );
  ok(&dir, "$NV import lib store >/dev/null && $NV import app store >/dev/null");
  ok(&dir, "$NV name store /mizchi/lib $(git -C lib rev-parse HEAD) && $NV name store /mizchi/app $(git -C app rev-parse HEAD)");
  ok(&dir, "$NV checkout store $(git -C app rev-parse HEAD) work >/dev/null");
  dir
}

#[test]
fn repositories_have_names_and_all_of_them_one_hash() {
  let dir = two_repositories("names");
  let names = ok(&dir, "$NV names store");
  let lines: Vec<&str> = names.lines().collect();
  assert!(lines[0].starts_with("/mizchi/app ") && lines[1].starts_with("/mizchi/lib "), "{names}");
  let all = lines.last().unwrap().to_string();
  assert!(all.starts_with("everything "), "{names}");
  // The hash of everything is worked out from the names, and moves when one of them does.
  assert_eq!(ok(&dir, "$NV names store | tail -1"), all);
  ok(
    &dir,
    "cd lib && echo more >> docs/guide.md && git commit -q -am 'lib: second' && cd .. && $NV import lib store >/dev/null && $NV name store /mizchi/lib $(git -C lib rev-parse HEAD)",
  );
  assert_ne!(ok(&dir, "$NV names store | tail -1"), all);
  for bad in ["mizchi/lib", "/mizchi", "/mizchi/lib/more", "/mi zchi/lib", "/../lib"] {
    assert!(!sh(&dir, &format!("$NV name store '{bad}' $(git -C lib rev-parse HEAD)")).status.success(), "{bad} was taken as a name");
  }
}

#[test]
fn a_directory_of_one_repository_stands_in_another_by_its_id() {
  let dir = two_repositories("link");
  let before = ok(&dir, "wc -c < store/objects.seg").trim().parse::<u64>().unwrap();
  ok(&dir, "$NV link work vendor/lib /mizchi/lib src");
  // The files are there, modes and all, and the link is written down in a file that is tracked.
  assert_eq!(
    ok(&dir, "cd work && cat vendor/lib/a.rs vendor/lib/deep/b.rs && test -x vendor/lib/gen.sh && echo exec"),
    "pub fn a() {}\npub fn b() {}\nexec"
  );
  assert!(!dir.join("work/vendor/lib/docs").exists(), "only the directory asked for");
  let manifest = ok(&dir, "cat work/nv.links");
  assert!(manifest.contains("vendor/lib") && manifest.contains("/mizchi/lib") && manifest.contains("src"), "{manifest}");
  // Nothing of the library was stored a second time: a commit, the file that lists links, and the directories on the way.
  let grew = ok(&dir, "wc -c < store/objects.seg").trim().parse::<u64>().unwrap() - before;
  assert!(grew < 1024, "linking stored {grew} bytes");
  assert!(ok(&dir, "$NV links work").contains("as linked, up to date"), "{}", ok(&dir, "$NV links work"));
  // To Git it is an ordinary directory, and the very tree the library has.
  ok(&dir, "$NV commit work 'link the library' >/dev/null && $NV export work app refs/heads/main >/dev/null");
  ok(&dir, "git -C app fsck --strict");
  assert_eq!(ok(&dir, "git -C app rev-parse main:vendor/lib"), ok(&dir, "git -C lib rev-parse main:src"));
  assert_eq!(
    ok(&dir, "git -C app ls-tree -r --name-only main"),
    "README.md\nnv.links\nsrc/main.rs\nvendor/lib/a.rs\nvendor/lib/deep/b.rs\nvendor/lib/gen.sh"
  );
}

#[test]
fn a_link_follows_its_repository_when_asked_and_only_touches_what_changed() {
  let dir = two_repositories("update");
  ok(&dir, "$NV link work vendor/lib /mizchi/lib src && $NV commit work 'link' >/dev/null");
  // The library moves on: one file changed, one added, one removed.
  ok(
    &dir,
    "cd lib && echo 'pub fn a2() {}' >> src/a.rs && echo new > src/new.rs && git rm -q src/gen.sh && git add -A && git commit -q -m 'lib: second'",
  );
  ok(&dir, "$NV import lib store >/dev/null && $NV name store /mizchi/lib $(git -C lib rev-parse HEAD)");
  assert!(ok(&dir, "$NV links work").contains("behind"), "{}", ok(&dir, "$NV links work"));
  let untouched = ok(&dir, "perl -e 'print((stat shift)[9])' work/vendor/lib/deep/b.rs");
  let updated = ok(&dir, "$NV links work --update");
  assert!(updated.contains("3 paths"), "{updated}");
  assert_eq!(
    ok(&dir, "cd work && tail -1 vendor/lib/a.rs && cat vendor/lib/new.rs && ls vendor/lib | tr '\\n' ' '"),
    "pub fn a2() {}\nnew\na.rs deep new.rs"
  );
  assert_eq!(
    ok(&dir, "perl -e 'print((stat shift)[9])' work/vendor/lib/deep/b.rs"),
    untouched,
    "a file the update did not change was not written"
  );
  assert!(ok(&dir, "$NV links work").contains("as linked, up to date"));
  // Changed here, a link says so, and updating will not write over it.
  ok(&dir, "$NV commit work 'follow' >/dev/null && echo local >> work/vendor/lib/a.rs");
  assert!(ok(&dir, "$NV links work").contains("changed here"), "{}", ok(&dir, "$NV links work"));
  ok(
    &dir,
    "cd lib && echo 'pub fn a3() {}' >> src/a.rs && git commit -q -am 'lib: third' && cd .. && $NV import lib store >/dev/null && $NV name store /mizchi/lib $(git -C lib rev-parse HEAD)",
  );
  let refused = sh(&dir, "$NV links work --update");
  let said = String::from_utf8_lossy(&refused.stderr).into_owned();
  assert!(
    !refused.status.success() && said.contains("nv link <dir> vendor/lib /mizchi/lib src") && said.contains("nv unlink <dir> vendor/lib"),
    "{said}"
  );
  assert_eq!(ok(&dir, "tail -1 work/vendor/lib/a.rs"), "local");
  // Both ways out work: the directory kept and no longer followed, or the repository's taken in its place.
  ok(
    &dir,
    "$NV commit work 'my change' >/dev/null && $NV link work vendor/again /mizchi/lib src >/dev/null && $NV unlink work vendor/again",
  );
  assert_eq!(
    ok(&dir, "cat work/nv.links | grep -c again; ls work/vendor/again | head -1; $NV links work | grep -c again || true"),
    "0\na.rs\n0"
  );
  ok(&dir, "$NV link work vendor/lib /mizchi/lib src >/dev/null");
  assert_eq!(ok(&dir, "tail -1 work/vendor/lib/a.rs; $NV links work | grep vendor/lib | cut -f3"), "pub fn a3() {}\nas linked, up to date");
  assert!(!sh(&dir, "$NV unlink work no/such").status.success());
  // The links file names Git's id of the commit too, for whoever has only Git.
  assert!(ok(&dir, "cut -f5 work/nv.links | tail -1").len() == 40);
  // A whole repository can be linked, and a name that is not there cannot.
  ok(&dir, "$NV link work third-party/lib-all /mizchi/lib");
  assert_eq!(ok(&dir, "cat work/third-party/lib-all/docs/guide.md"), "guide");
  assert!(!sh(&dir, "$NV link work x /mizchi/nothing").status.success());
  for bad in ["/tmp/abs", ".nv/x", "../escape", ".", "a/../../b"] {
    assert!(!sh(&dir, &format!("$NV link work '{bad}' /mizchi/lib")).status.success(), "`{bad}` was taken as a place for a link");
  }
  assert!(!dir.join("work/tmp").exists() && !dir.join("work/.nv/x").exists());
  assert!(!sh(&dir, "$NV link work y /mizchi/lib no/such/dir").status.success());
}

#[test]
fn a_link_is_one_change_however_many_files_the_directory_has() {
  let dir = two_repositories("one-change");
  ok(
    &dir,
    "cd lib && mkdir -p src/many && for i in $(seq 1 1500); do echo \"pub fn f$i() {}\" > src/many/file_number_$i.rs; done && git add -A && git commit -q -m 'lib: many' && cd .. && $NV import lib store >/dev/null && $NV name store /mizchi/lib $(git -C lib rev-parse HEAD)",
  );
  let size = |dir: &Path| ok(dir, "wc -c < store/objects.seg").trim().parse::<u64>().unwrap();
  let before = size(&dir);
  ok(&dir, "$NV link work vendor/lib /mizchi/lib src");
  // The files it wrote are known to be what it wrote, though none of them had been written
  // out of this store before: the next look does not read them all again. Those written in the
  // last 20 ms of the link (`RACY_NANOS`) may be read, and no others: how many those are depends
  // on how fast the machine writes, so they are counted from the files' own times (a fixed share
  // of the 1,500 failed where they were written faster).
  let mtime = |path: &Path| std::fs::metadata(path).unwrap().modified().unwrap();
  let times: Vec<_> = std::fs::read_dir(dir.join("work/vendor/lib/many")).unwrap().map(|e| mtime(&e.unwrap().path())).collect();
  let last = *times.iter().max().unwrap();
  let late = times.iter().filter(|t| last.duration_since(**t).unwrap_or_default() < std::time::Duration::from_millis(20)).count();
  let reads = |looked: &str| -> usize {
    looked.split("read ").nth(1).and_then(|rest| rest.split(',').next()).and_then(|n| n.parse().ok()).expect(looked)
  };
  // The look begins once those are older than 20 ms, so that it can believe what it reads.
  std::thread::sleep(std::time::Duration::from_millis(40));
  let looked = ok(&dir, "$NV status work 2>&1 | grep '^looked at'");
  assert!(
    reads(&looked) <= late + 8,
    "after writing 1500 files, {late} of them in the last 20 ms, a look read {}: {looked}",
    reads(&looked)
  );
  // And what it read is believed from then on.
  let again = ok(&dir, "$NV status work 2>&1 | grep '^looked at'");
  assert_eq!(reads(&again), 0, "a second look read again: {again}");
  ok(&dir, "$NV commit work 'link the library' >/dev/null");
  // Recorded and then published: neither commit lists the fifteen hundred files.
  let grew = size(&dir) - before;
  assert!(grew < 2048, "linking and publishing stored {grew} bytes");
  assert_eq!(ok(&dir, "ls work/vendor/lib/many | wc -l").trim(), "1500");
  assert!(ok(&dir, "$NV links work").contains("as linked, up to date"));
  // Work on top of the link is recorded as changes to it, and published without undoing it.
  ok(&dir, "echo mine >> work/vendor/lib/a.rs && echo more >> work/README.md && $NV commit work 'change both' >/dev/null");
  assert!(ok(&dir, "$NV links work").contains("changed here"));
  ok(&dir, "$NV export work app refs/heads/main >/dev/null && git -C app fsck --strict");
  assert_eq!(ok(&dir, "git -C app ls-tree -r --name-only main | wc -l").trim(), "1506");
  assert_eq!(ok(&dir, "git -C app show main:vendor/lib/a.rs | tail -1"), "mine");
  assert_eq!(ok(&dir, "git -C app rev-parse main~1:vendor/lib"), ok(&dir, "git -C lib rev-parse main:src"));
}

/// Changes in another order are another nv id for the same Git commit, so nv makes every commit in
/// one order, that of a walk of the trees: a link's had `vendor/lib` before `nv.links`
/// (mizchi/newvcs#67).
#[test]
fn a_link_s_commit_has_its_changes_in_every_commit_s_order() {
  let dir = two_repositories("in-order");
  ok(
    &dir,
    "$NV link work vendor/lib /mizchi/lib src && $NV commit work 'link the library' && mkdir -p work/a && echo x > work/a/x && echo y > work/a.txt && echo z > work/Z && $NV record work a/x a.txt Z && $NV commit work 'three files'",
  );
  let mut store = newvcs::store::Store::open(&dir.join("store")).unwrap();
  let mut at = newvcs::workspace::Workspace::open(&dir.join("work")).unwrap().base;
  let mut seen = 0;
  while let Some(id) = at {
    let commit = newvcs::commit::Commit::load(&mut store, &id).unwrap();
    let paths: Vec<_> = commit.changes.iter().map(|(path, _)| String::from_utf8_lossy(path).into_owned()).collect();
    assert!(paths.windows(2).all(|two| two[0].split('/').lt(two[1].split('/'))), "{paths:?}");
    seen += usize::from(paths.iter().any(|path| path == "vendor/lib"));
    at = commit.parents.first().copied();
  }
  assert_eq!(seen, 1, "the link's commit was looked at");
}

#[test]
fn a_link_killed_while_it_writes_is_not_committed_half_written() {
  // The twenty-seventh round: `nv link` killed while it wrote the directory's files left part of
  // them with nothing noted, and the next commit published that part as ordinary files, with no
  // link written down.
  let dir = two_repositories("killed");
  let _ = sh(&dir, "NV_DIE_AT=take-file $NV link work vendor/lib /mizchi/lib src");
  assert!(dir.join("work/vendor/lib").exists() && !dir.join("work/nv.links").exists(), "not cut short where it was meant to be");
  // Nothing records the half-written files, and status says why.
  let commit = sh(&dir, "$NV commit work 'after the killed link'");
  assert!(!commit.status.success(), "{}", String::from_utf8_lossy(&commit.stdout));
  let said = String::from_utf8_lossy(&commit.stderr).into_owned();
  assert!(said.contains("cut short") && said.contains("nv link"), "{said}");
  assert!(String::from_utf8_lossy(&sh(&dir, "$NV status work").stderr).contains("cut short"));
  // The next link finishes it, says so, and what is committed is the link (forty-third round: it
  // said "0 paths", as if it had done nothing).
  let said = ok(&dir, "$NV link work vendor/lib /mizchi/lib src");
  assert!(said.contains("cut short") && !said.contains(" 0 paths"), "{said}");
  assert!(ok(&dir, "$NV links work").contains("as linked, up to date"), "{}", ok(&dir, "$NV links work"));
  ok(&dir, "$NV commit work 'link the library' >/dev/null && $NV export work app refs/heads/main >/dev/null");
  assert_eq!(ok(&dir, "git -C app rev-parse main:vendor/lib"), ok(&dir, "git -C lib rev-parse main:src"));
  assert!(ok(&dir, "git -C app show main:nv.links").contains("vendor/lib"));
}

/// Thirtieth round: `nv link` killed once it had said where the workspace is and before its index
/// was written left a note that said `nv link ...` again finishes it. Run again, it was refused:
/// the link's own files, which the index did not know, were "changes made here that linking would
/// write over", and the note was gone. The way the note names finishes it, and so do the others.
#[test]
fn a_link_killed_before_its_index_is_written_is_finished_as_the_note_says() {
  for again in ["$NV link work vendor/lib /mizchi/lib src", "$NV links work --update", "$NV unlink work vendor/lib"] {
    let dir = two_repositories("killed-index");
    let _ = sh(&dir, "NV_DIE_AT=take-head $NV link work vendor/lib /mizchi/lib src");
    let said = String::from_utf8_lossy(&sh(&dir, "$NV status work").stderr).into_owned();
    assert!(said.contains("cut short") && said.contains("nv link"), "{said}");
    assert!(!said.contains("links <dir> update"), "the flag is `--update`: {said}");
    let done = sh(&dir, again);
    assert!(done.status.success(), "{again}: {}{}", String::from_utf8_lossy(&done.stdout), String::from_utf8_lossy(&done.stderr));
    let status = sh(&dir, "$NV status work");
    let said = format!("{}{}", String::from_utf8_lossy(&status.stdout), String::from_utf8_lossy(&status.stderr));
    assert!(!said.contains("cut short"), "{again}: {said}");
    if !again.contains("unlink") {
      assert!(ok(&dir, "$NV links work").contains("as linked, up to date"), "{again}: {}", ok(&dir, "$NV links work"));
    }
    ok(&dir, "$NV commit work 'link the library' >/dev/null");
  }
}

/// Thirtieth round: `nv unlink` was refused in Git's words ("Your local changes to the following
/// files would be overwritten"). nv's own commands speak in nv's, and still touch nothing.
#[test]
fn link_and_unlink_refuse_in_nvs_words() {
  let dir = two_repositories("refuse-words");
  ok(&dir, "$NV link work vendor/lib /mizchi/lib src && $NV commit work 'link' >/dev/null && echo '# mine' >> work/nv.links");
  let out = sh(&dir, "$NV unlink work vendor/lib");
  let said = String::from_utf8_lossy(&out.stderr).into_owned();
  assert!(!out.status.success(), "{said}");
  assert!(said.contains("nv unlink") && said.contains("nv.links") && said.contains("Nothing was touched"), "{said}");
  assert!(!said.contains("Your local changes") && !said.contains("would be overwritten"), "{said}");
  assert_eq!(ok(&dir, "tail -1 work/nv.links"), "# mine");
  ok(
    &dir,
    "sed '$d' work/nv.links > work/nv.links.new && mv work/nv.links.new work/nv.links && mkdir -p work/vendor/other && echo stray > work/vendor/other/a.rs",
  );
  let out = sh(&dir, "$NV link work vendor/other /mizchi/lib src");
  let said = String::from_utf8_lossy(&out.stderr).into_owned();
  assert!(!out.status.success(), "{said}");
  assert!(said.contains("vendor/other"), "{said}");
  assert!(!said.contains("untracked working tree") && !said.contains("would be overwritten"), "{said}");
  assert_eq!(ok(&dir, "cat work/vendor/other/a.rs"), "stray");
}

#[test]
fn a_link_made_in_a_view_keeps_the_links_it_cannot_see() {
  // The twenty-seventh round: a workspace of one directory linked into it, and wrote the list of
  // links, outside its view, from the copy on its disk: the links of the rest of the tree were
  // dropped from the ref, their directories left standing.
  let dir = two_repositories("view");
  ok(&dir, "mkdir -p work/d work/e && echo d > work/d/f && $NV link work e/v /mizchi/lib src && $NV commit work 'link e/v' >/dev/null");
  ok(&dir, "$NV checkout store $(sed -n 's/^head *//p' work/.nv/workspace) part d >/dev/null");
  ok(&dir, "$NV link part d/v /mizchi/lib src");
  assert!(!dir.join("part/nv.links").exists(), "written outside the view");
  ok(&dir, "$NV commit part 'link d/v' >/dev/null && $NV export part app refs/heads/part >/dev/null");
  let listed = ok(&dir, "git -C app show part:nv.links");
  assert!(listed.contains("e/v\t") && listed.contains("d/v\t"), "{listed}");
  assert_eq!(ok(&dir, "git -C app rev-parse part:d/v"), ok(&dir, "git -C lib rev-parse main:src"));
}

/// A look in Git's terms between a link made in a view and its commit: the snapshot's change of
/// `nv.links`, outside the view, was handed back as a write to look at, and the look found no
/// file there: the commit removed the list of every link (forty-third round).
#[test]
fn a_look_in_gits_terms_in_a_view_does_not_make_the_commit_remove_the_links() {
  let dir = two_repositories("view-look");
  ok(&dir, "mkdir -p work/d work/e && echo d > work/d/f && $NV link work e/v /mizchi/lib src && $NV commit work 'link e/v' >/dev/null");
  ok(&dir, "$NV checkout store $(sed -n 's/^head *//p' work/.nv/workspace) part d >/dev/null");
  ok(&dir, "$NV link part d/v /mizchi/lib src");
  ok(&dir, "cd part && $NV git log -1 --oneline >/dev/null && $NV git status >/dev/null");
  let status = ok(&dir, "$NV status part 2>/dev/null");
  assert!(status.contains("M nv.links") && !status.contains("D nv.links"), "{status}");
  ok(&dir, "$NV commit part 'link d/v' >/dev/null && $NV export part app refs/heads/part >/dev/null");
  let listed = ok(&dir, "git -C app show part:nv.links");
  assert!(listed.contains("e/v\t") && listed.contains("d/v\t"), "{listed}");
}

/// A review of the pull request: a directory set whole by a link was looked in only where it
/// stands, not inside. A library whose directory has both `Case` and `case` (Git on Linux takes
/// both) was linked and committed, and every push of it was refused by the server's decoder.
/// What a link sets is held to what any commit's names are, once per directory set.
#[test]
fn a_link_to_a_directory_with_names_that_fold_together_is_refused() {
  let dir = two_repositories("folded-twins");
  // Made in Git's index, not on disk: a file system that folds case (macOS) keeps one of the two.
  ok(
    &dir,
    "cd lib && a=$(echo a | git hash-object -w --stdin) && b=$(echo b | git hash-object -w --stdin) \
     && git update-index --add --cacheinfo 100644,$a,src/deep/x/Case --cacheinfo 100644,$b,src/deep/x/case \
     && git commit -q -m twins && git ls-tree -r --name-only HEAD | grep -c 'src/deep/x/' | grep -qx 2",
  );
  ok(&dir, "$NV import lib store >/dev/null && $NV name store /mizchi/lib $(git -C lib rev-parse HEAD)");
  let before = ok(&dir, "cd work && $NV git rev-parse HEAD");
  let out = sh(&dir, "cd work && $NV link . vendor/lib /mizchi/lib src");
  let said = String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout);
  assert!(!out.status.success(), "{said}");
  assert!(said.contains("Case") && said.contains("case"), "{said}");
  assert_eq!(ok(&dir, "cd work && $NV git rev-parse HEAD"), before, "nothing was committed");
}

/// Found by the forty-third round: a linked directory made a file and committed, and `nv links`
/// (a look) failed with "`x/one` is a file here", saying nothing of the other links; `--update`
/// likewise. The link is one that was changed here, as a directory edited is.
#[test]
fn a_link_that_became_a_file_is_listed_as_changed_here() {
  let dir = two_repositories("became-file");
  ok(
    &dir,
    "$NV link work x/one /mizchi/lib src >/dev/null && $NV link work x/two /mizchi/lib docs >/dev/null && $NV commit work two >/dev/null",
  );
  ok(&dir, "rm -r work/x/one && echo now a file > work/x/one && $NV commit work file >/dev/null");
  let listed = ok(&dir, "$NV links work");
  assert!(listed.contains("x/one\t") && listed.contains("changed here"), "{listed}");
  assert!(listed.contains("x/two\t") && listed.contains("as linked, up to date"), "{listed}");
  // Its repository moves on: following it would write over the file, and that is said.
  ok(
    &dir,
    "cd lib && echo more >> src/a.rs && git commit -q -am more && cd .. && $NV import lib store >/dev/null && $NV name store /mizchi/lib $(git -C lib rev-parse HEAD)",
  );
  let out = sh(&dir, "$NV links work --update");
  let said = String::from_utf8_lossy(&out.stderr).into_owned();
  assert!(!out.status.success() && said.contains("`x/one` was changed here"), "{said}");
  assert_eq!(ok(&dir, "cat work/x/one"), "now a file");
}

/// Found by the forty-third round: `nv links`, which says how each link stands, wrote the trees
/// of the workspace's latest state into the store. Looking leaves the store as it was.
#[test]
fn listing_the_links_writes_nothing_to_the_store() {
  let dir = two_repositories("links-look");
  ok(&dir, "$NV link work x/lib /mizchi/lib src >/dev/null");
  let sizes = "for f in store/*; do test -f \"$f\" && wc -c < \"$f\"; done | tr '\\n' ' '";
  let before = ok(&dir, sizes);
  assert!(ok(&dir, "$NV links work").starts_with("x/lib\t"));
  assert_eq!(ok(&dir, sizes), before);
}

/// Found by the forty-third round: `nv checkout` took any directory for a view (`./a`, `a//s`,
/// `../x`, `.nv`), and made an empty workspace of it, exit 0, where `nv clone` refused them. A
/// view's directories are paths a tree may have, and a command given wrongly makes nothing.
#[test]
fn a_view_of_a_path_no_tree_may_have_is_refused() {
  let dir = two_repositories("view-paths");
  for wrong in ["./src", "src//x", "../x", ".nv", ".git/x"] {
    let out = sh(&dir, &format!("$NV checkout store $(git -C app rev-parse HEAD) part '{wrong}'"));
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(2), "{wrong}: {said}");
    assert!(said.contains("not a path a tree may have"), "{wrong}: {said}");
    assert!(!dir.join("part").exists(), "{wrong}: a workspace was made");
  }
  ok(&dir, "$NV checkout store $(git -C app rev-parse HEAD) part /src/ >/dev/null && test -f part/src/main.rs");
}
