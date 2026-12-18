//! A directory that is both a Git repository and an nv workspace. There Git
//! is Git: its commands, its index, its configuration and its hooks are its
//! own, nothing of nv's stands in its way, and nv follows wherever it goes.
//! What nv adds is the record of work between commits.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const NV: &str = env!("CARGO_BIN_EXE_nv");

fn clean(c: &mut Command) -> &mut Command {
  c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").env_remove("NV_GIT");
  for (key, value) in
    [("AUTHOR_NAME", "A"), ("AUTHOR_EMAIL", "a@example.com"), ("COMMITTER_NAME", "C"), ("COMMITTER_EMAIL", "c@example.com")]
  {
    c.env(format!("GIT_{key}"), value);
  }
  c.env("GIT_AUTHOR_DATE", "1700000000 +0000").env("GIT_COMMITTER_DATE", "1700000000 +0000")
}

fn sh(dir: &Path, script: &str) -> Output {
  common::bounded(clean(Command::new("sh").arg("-c").arg(script).current_dir(dir).env("NV", NV)))
}

fn text(out: &Output) -> String {
  format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn ok(dir: &Path, script: &str) -> String {
  let out = sh(dir, script);
  assert!(out.status.success(), "`{script}` failed ({}):\n{}", out.status, text(&out));
  String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A Git repository with one commit, adopted by nv.
fn adopted(name: &str) -> PathBuf {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("colocated-{name}"));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(
    &dir,
    "git init -q -b main . && printf 'one\\ntwo\\nthree\\n' > a.txt && mkdir d && echo x > d/x.txt && git add -A && git commit -q -m base",
  );
  ok(&dir, "$NV adopt .");
  dir
}

fn heads(dir: &Path) -> (String, String) {
  (ok(dir, "git rev-parse HEAD"), ok(dir, "$NV git rev-parse HEAD"))
}

/// mizchi/newvcs#33: a commit's id says everything behind it, so a clone that holds only the
/// last commits cannot be given the ids the whole history gives. It is refused before anything
/// is written, and says what makes it whole.
#[test]
fn a_shallow_clone_is_refused_whole_and_adopted_once_it_is_deepened() {
  let base = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-shallow");
  let _ = std::fs::remove_dir_all(&base);
  std::fs::create_dir_all(base.join("full")).unwrap();
  ok(&base.join("full"), "git init -q -b main . && for n in 1 2 3; do echo $n > a.txt && git add -A && git commit -q -m $n; done");
  ok(&base, "git clone -q --depth 1 file://$PWD/full shallow");
  let dir = base.join("shallow");
  let before = ok(&dir, "find . -path ./.git/objects -prune -o -type f -print | sort | xargs cksum");
  let refused = sh(&dir, "$NV adopt .");
  assert_eq!(refused.status.code(), Some(2), "{}", text(&refused));
  let said = text(&refused);
  assert!(said.contains("shallow") && said.contains("git fetch --unshallow"), "{said}");
  assert!(!dir.join(".nv").exists(), "nothing of nv's is left in a directory it did not adopt");
  assert_eq!(ok(&dir, "find . -path ./.git/objects -prune -o -type f -print | sort | xargs cksum"), before);
  // Made whole, it is adopted as any other.
  ok(&dir, "git fetch -q --unshallow && $NV adopt .");
  assert_eq!(ok(&dir, "$NV check ."), "in step");
  assert_eq!(heads(&dir).0, heads(&dir).1);
}

#[test]
fn adopting_leaves_git_as_it_was_and_can_be_undone() {
  let dir = adopted("adopt");
  assert_eq!(ok(&dir, "$NV check ."), "in step");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "Git must not see .nv as an untracked directory");
  // Nothing was put in Git's way: no hook is installed.
  assert_eq!(ok(&dir, "ls .git/hooks | grep -v '\\.sample$' | wc -l").trim(), "0");
  // Adopting twice, or adopting what is not a Git repository, is refused.
  assert!(!sh(&dir, "$NV adopt .").status.success());
  assert!(!sh(&dir, "mkdir plain && $NV adopt plain").status.success());
  // Undone, it is the repository it was.
  ok(&dir, "echo more >> a.txt && $NV snapshot . >/dev/null && $NV adopt . --undo");
  assert!(!dir.join(".nv").exists());
  assert_eq!(ok(&dir, "cat .git/info/exclude | grep -c '^.nv/$'; git status --porcelain; git fsck --strict 2>&1"), "0\n M a.txt");
}

/// Eighty-third round: an edit recorded and then written over by Git, which nobody but nv has.
/// Taking nv out drops what it recorded: that is refused while the last state nv recorded has a
/// file neither the disk nor Git has, naming it, until the writer says to drop it.
#[test]
fn taking_nv_out_does_not_drop_unsaid_what_only_nv_holds() {
  let dir = adopted("undo-only-nv");
  ok(&dir, "echo precious >> a.txt && $NV snapshot . >/dev/null && git checkout -q -- a.txt");
  let refused = sh(&dir, "$NV adopt . --undo");
  assert!(!refused.status.success(), "{}", text(&refused));
  let said = text(&refused);
  assert!(said.contains("a.txt") && said.contains("--drop"), "{said}");
  assert!(dir.join(".nv").exists(), "refused, nv is still there: {said}");
  // What Git has, or the disk, is not only nv's: a commit of the edit lets nv go.
  let other = adopted("undo-git-has");
  ok(&other, "echo kept >> a.txt && $NV snapshot . >/dev/null && git commit -qam kept && echo later >> a.txt && $NV adopt . --undo");
  assert!(!other.join(".nv").exists());
  // Nor what an earlier state recorded and the head no longer has: an edit written over by Git
  // before Git's next commit, and a file Git let go of and nv kept aside, written over by Git.
  let kept = adopted("undo-kept");
  ok(&kept, "echo edit >> a.txt && $NV snapshot . >/dev/null && git checkout -q -- a.txt");
  ok(
    &kept,
    "git rm -q d/x.txt && git commit -qm rm && $NV status . >/dev/null 2>&1; mkdir -p d && echo mine > d/x.txt && $NV snapshot . >/dev/null 2>&1",
  );
  ok(&kept, "git checkout -q HEAD~1 -- d/x.txt");
  let refused = sh(&kept, "$NV adopt . --undo");
  let said = text(&refused);
  assert!(!refused.status.success() && said.contains("a.txt") && said.contains("d/x.txt"), "{said}");
  // An edit recorded and then edited again and committed by Git: what was recorded on the way is
  // nowhere but in nv (eighty-fourth round: nothing tells that apart from an edit Git wrote over
  // and a later one the writer made), so it is named too, and `--drop` lets it go.
  let later = adopted("undo-later");
  ok(&later, "echo one >> a.txt && $NV snapshot . >/dev/null && echo two >> a.txt && git commit -qam two");
  let refused = sh(&later, "$NV adopt . --undo");
  assert!(!refused.status.success() && text(&refused).contains("a.txt"), "{}", text(&refused));
  // What every state recorded is on disk or in a commit Git has: nv goes.
  let committed = adopted("undo-committed");
  ok(
    &committed,
    "echo one >> a.txt && $NV snapshot . >/dev/null && git commit -qam one && echo two >> a.txt && $NV snapshot . >/dev/null && $NV adopt . --undo",
  );
  assert!(!committed.join(".nv").exists());
  // Asked to drop it, nv goes.
  ok(&dir, "$NV adopt . --undo --drop");
  assert!(!dir.join(".nv").exists());
  // `--drop` is said of an undo only.
  assert!(!sh(&other, "$NV adopt . --drop").status.success());
}

/// Eighty-fourth round: the undo asked only about the last state of each path, and only where Git
/// had not committed the path since. An edit recorded by a mark, by a watcher before Git wrote over
/// it, before Git moved back over a commit of the file, kept aside for a file Git let go of and
/// then cleaned away, or kept by nv's own restore, went with `.nv`, unsaid; so did one Git held
/// only as an object nothing names.
#[test]
fn taking_nv_out_names_every_recorded_state_that_only_nv_holds() {
  let cases = [
    ("mark", "echo PRECIOUS > a.txt && $NV mark . keep >/dev/null && git checkout -q -- a.txt"),
    (
      "recorded-after",
      "echo PRECIOUS > a.txt && $NV snapshot . >/dev/null && git checkout -q -- a.txt && $NV snapshot . >/dev/null 2>&1; $NV mark . m >/dev/null",
    ),
    (
      "moved-back",
      "echo two > a.txt && git commit -qam two && echo PRECIOUS > a.txt && $NV snapshot . >/dev/null && git reset -q --hard HEAD~1",
    ),
    (
      "kept-cleaned",
      "git rm -q --cached a.txt && git commit -qm rm && $NV status . >/dev/null 2>&1; echo PRECIOUS > a.txt && $NV snapshot . >/dev/null 2>&1; git clean -qfd",
    ),
    ("restored-over", "echo two > a.txt && $NV snapshot . >/dev/null && echo PRECIOUS > a.txt && $NV restore . '~1' >/dev/null"),
    ("unreachable", "echo PRECIOUS > a.txt && $NV snapshot . >/dev/null && git stash -q && git stash drop -q"),
  ];
  for (name, script) in cases {
    let dir = adopted(&format!("undo-every-{name}"));
    ok(&dir, script);
    assert!(!ok(&dir, "cat a.txt 2>/dev/null || true").contains("PRECIOUS"), "{name}: the test writes it over");
    let refused = sh(&dir, "$NV adopt . --undo");
    let said = text(&refused);
    assert!(!refused.status.success() && said.contains("a.txt"), "{name}: {said}");
    assert!(dir.join(".nv").is_dir(), "{name}: refused, nv is still there: {said}");
    // The way back it names brings the bytes back, beside the files.
    let state = said.split_whitespace().find_map(|w| {
      let w = w.trim_matches(|c: char| !c.is_ascii_hexdigit());
      (w.len() == 64).then(|| w.to_string())
    });
    let state = state.unwrap_or_else(|| panic!("{name}: no state named: {said}"));
    ok(&dir, &format!("$NV checkout .nv/store {state} ../undo-every-{name}-back >/dev/null"));
    let back = dir.parent().unwrap().join(format!("undo-every-{name}-back"));
    assert_eq!(std::fs::read_to_string(back.join("a.txt")).unwrap_or_default(), "PRECIOUS\n", "{name}: {said}");
    let _ = std::fs::remove_dir_all(&back);
  }
}

/// Eighty-fifth round: the refusal named one state for each path, the newest; an earlier version
/// Git also wrote over was in an older state only, and following the advice left it nowhere.
#[test]
fn taking_nv_out_names_each_state_that_holds_a_version_only_nv_has() {
  let dir = adopted("undo-each-version");
  ok(&dir, "echo FIRST > a.txt && $NV snapshot . >/dev/null && git checkout -q -- a.txt");
  ok(&dir, "echo SECOND > a.txt && $NV snapshot . >/dev/null && git checkout -q -- a.txt");
  let said = text(&sh(&dir, "$NV adopt . --undo"));
  let states: Vec<String> =
    said.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_ascii_hexdigit()).to_string()).filter(|w| w.len() == 64).collect();
  let mut found = Vec::new();
  for (n, state) in states.iter().enumerate() {
    let back = dir.with_file_name(format!("colocated-undo-each-version-{n}"));
    let _ = std::fs::remove_dir_all(&back);
    ok(&dir, &format!("$NV checkout .nv/store {state} {} >/dev/null", back.display()));
    found.push(std::fs::read_to_string(back.join("a.txt")).unwrap_or_default());
    let _ = std::fs::remove_dir_all(&back);
  }
  assert!(found.contains(&"FIRST\n".to_string()) && found.contains(&"SECOND\n".to_string()), "{found:?}: {said}");
}

/// Ninety-seventh round: an adoption killed once it had saved nv's index, with files removed,
/// edited and added and not committed, said nothing of it, and the next `nv commit` left the
/// removals out. Nothing is recorded until `nv adopt` again finishes it, and then one commit holds
/// all four, as unkilled.
#[test]
fn an_adoption_cut_short_is_finished_before_anything_is_committed() {
  for point in ["move-head-index-saved", "none"] {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("colocated-adopt-cut-{point}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ok(
      &dir,
      "git init -q -b main . && for p in a b e; do echo $p > $p; done && mkdir d && echo x > d/x && echo y > d/y && git add -A && git commit -q -m c1 && rm d/y e && echo a3 > a && echo new > n",
    );
    let _ = sh(&dir, &format!("NV_DIE_AT={point} $NV adopt ."));
    let said = sh(&dir, "$NV commit . z");
    if point != "none" {
      assert!(!said.status.success(), "{}", text(&said));
      assert!(text(&said).contains("`nv adopt` was cut short"), "{}", text(&said));
      assert!(text(&sh(&dir, "$NV status .")).contains("`nv adopt` was cut short"));
      ok(&dir, "$NV adopt . >/dev/null && $NV commit . z >/dev/null");
    }
    assert_eq!(ok(&dir, "git show --name-status --format= HEAD | sort | tr '\\t\\n' '  '").trim(), "A n D d/y D e M a", "{point}");
    assert_eq!(ok(&dir, "git status --porcelain"), "");
    assert!(!dir.join(".git").join("nv-adopting").exists());
  }
}

/// Eighty-fourth round: an undo killed after it had begun to remove `.nv` left a `.nv` no command
/// could use, or one Git no longer left out. `.nv` goes into Git's directory first, whole, and
/// what is left there is finished by the next undo or adopt.
#[test]
fn an_undo_killed_part_way_is_finished_by_the_next() {
  let dir = adopted("undo-killed");
  ok(&dir, "echo two >> a.txt && $NV snapshot . >/dev/null");
  let _ = sh(&dir, "NV_DIE_AT=undo-moved $NV adopt . --undo");
  assert!(!dir.join(".nv").exists(), "the move into Git's directory is the first change");
  assert_eq!(ok(&dir, "git status --porcelain --untracked-files=all"), "M a.txt");
  ok(&dir, "$NV adopt . --undo");
  assert!(!dir.join(".git").join("nv-undoing").exists());
  assert!(!ok(&dir, "cat .git/info/exclude").lines().any(|l| l.trim() == ".nv/"));
  // Killed again, an adopt finishes the undo first and starts afresh.
  ok(&dir, "$NV adopt . >/dev/null");
  let _ = sh(&dir, "NV_DIE_AT=undo-moved $NV adopt . --undo");
  ok(&dir, "$NV adopt . >/dev/null && $NV status . >/dev/null");
  assert!(!dir.join(".git").join("nv-undoing").exists());
  assert_eq!(ok(&dir, "git status --porcelain --untracked-files=all"), "M a.txt");
}

/// Eighty-fourth round: the commit where Git and nv last agreed, taken back by Git and pruned, with
/// a commit of Git's made on top before nv looked: every command of nv's failed on "bad object".
#[test]
fn a_pruned_agreed_commit_does_not_stop_nv() {
  let dir = adopted("pruned-agreed");
  ok(&dir, "echo two >> a.txt && $NV commit . two >/dev/null");
  ok(&dir, "git reset -q --hard HEAD~1 && git reflog expire --expire-unreachable=now --all && git gc -q --prune=now");
  ok(&dir, "echo three >> d/x.txt && git commit -qam three && echo four >> d/x.txt");
  ok(&dir, "$NV snapshot . >/dev/null && $NV mark . m >/dev/null && $NV check . >/dev/null");
  ok(&dir, "$NV commit . four >/dev/null");
  assert_eq!(ok(&dir, "git log --format=%s"), "four\nthree\nbase");
}

/// Eighty-fifth round: a workspace made on the adopted directory's store (`nv checkout .nv/store
/// <state> <dir>`, as the undo's own refusal advises) stood on a store the undo took away, with
/// what it had recorded and committed. The undo names it and is refused, `--drop` or not; once
/// that workspace is gone, nv goes.
#[test]
fn taking_nv_out_keeps_a_store_another_workspace_stands_on() {
  let dir = adopted("undo-shared-store");
  let two = dir.with_file_name("colocated-undo-shared-store-two");
  let _ = std::fs::remove_dir_all(&two);
  let head = ok(&dir, "awk '/^head/{print $2}' .nv/workspace");
  ok(&dir, &format!("$NV checkout .nv/store {head} {} >/dev/null", two.display()));
  ok(&two, "echo two >> a.txt && $NV commit . two >/dev/null && echo three >> a.txt && $NV snapshot . >/dev/null");
  let named = two.canonicalize().unwrap().display().to_string();
  for undo in ["--undo", "--undo --drop"] {
    let out = sh(&dir, &format!("$NV adopt . {undo}"));
    assert!(!out.status.success() && text(&out).contains(&named), "{undo}: {}", text(&out));
    assert!(dir.join(".nv").join("store").is_dir(), "{undo}");
  }
  ok(&two, "$NV log . >/dev/null && $NV status . >/dev/null && $NV commit . three >/dev/null");
  // One inside the tree stands on it too.
  let st = ok(&dir, "awk '/^head/{print $2}' .nv/workspace");
  ok(&dir, &format!("$NV checkout .nv/store {st} rescued >/dev/null"));
  let out = sh(&dir, "$NV adopt . --undo");
  assert!(!out.status.success() && text(&out).contains("rescued"), "{}", text(&out));
  std::fs::remove_dir_all(&two).unwrap();
  std::fs::remove_dir_all(dir.join("rescued")).unwrap();
  // What two committed is still only in the store: nv cannot tell a workspace removed from one
  // moved, and says so; `--drop` is the writer's word that it was removed.
  let out = sh(&dir, "$NV adopt . --undo");
  assert!(!out.status.success() && text(&out).contains("a.txt"), "{}", text(&out));
  ok(&dir, "$NV adopt . --undo --drop");
  assert!(!dir.join(".nv").exists());
  // An option said twice is a command given wrongly.
  let again = adopted("undo-twice");
  assert!(!sh(&again, "$NV adopt . --undo --drop --drop").status.success());
  assert!(again.join(".nv").exists());
}

/// Eighty-sixth round: the store's list has the workspaces `nv checkout` made on it, at the paths
/// they were made at. A fork of one, one moved or one copied stood on the store all the same, and
/// the undo took what it had committed with the store. A fork is on the list now; and what any
/// state in the store holds that Git does not is asked about, whoever made it.
#[test]
fn taking_nv_out_finds_what_a_forked_moved_or_copied_workspace_made() {
  for how in ["fork", "moved", "copy"] {
    let dir = adopted(&format!("undo-standing-{how}"));
    let two = dir.with_file_name(format!("colocated-undo-standing-{how}-two"));
    let three = dir.with_file_name(format!("colocated-undo-standing-{how}-three"));
    let _ = std::fs::remove_dir_all(&two);
    let _ = std::fs::remove_dir_all(&three);
    let head = ok(&dir, "awk '/^head/{print $2}' .nv/workspace");
    ok(&dir, &format!("$NV checkout .nv/store {head} {} >/dev/null", two.display()));
    match how {
      "fork" => {
        ok(&dir, &format!("$NV fork {} {} >/dev/null", two.display(), three.display()));
        // The fork is on the list: named, `--drop` or not.
        ok(&three, "echo MADE >> a.txt && $NV commit . made >/dev/null");
        let named = three.canonicalize().unwrap().display().to_string();
        let out = sh(&dir, "$NV adopt . --undo --drop");
        assert!(!out.status.success() && text(&out).contains(&named), "{how}: {}", text(&out));
        std::fs::remove_dir_all(two.join(".nv")).unwrap();
        // Moved where the list cannot follow it.
        std::fs::rename(&three, two.with_extension("moved")).unwrap();
      }
      "moved" => {
        ok(&two, "echo MADE >> a.txt && $NV commit . made >/dev/null");
        std::fs::rename(&two, &three).unwrap();
      }
      _ => {
        ok(&dir, &format!("cp -a {} {}", two.display(), three.display()));
        std::fs::remove_dir_all(two.join(".nv")).unwrap();
        ok(&three, "echo MADE >> a.txt && $NV commit . made >/dev/null");
      }
    }
    let out = sh(&dir, "$NV adopt . --undo");
    assert!(!out.status.success() && text(&out).contains("a.txt"), "{how}: {}", text(&out));
    assert!(dir.join(".nv").join("store").is_dir(), "{how}");
    let _ = std::fs::remove_dir_all(&two);
    let _ = std::fs::remove_dir_all(&three);
    let _ = std::fs::remove_dir_all(two.with_extension("moved"));
  }
}

/// Eighty-seventh round: a workspace on the store that committed with `nv git commit` gave its
/// commit a Git id in the store's map, though no Git repository has it; moved or copied, the undo
/// took that commit with the store. A mapped commit Git does not have is asked about too.
#[test]
fn taking_nv_out_finds_what_a_moved_workspace_committed_through_nv_git() {
  for how in ["moved", "copy"] {
    let dir = adopted(&format!("undo-nvgit-{how}"));
    let two = dir.with_file_name(format!("colocated-undo-nvgit-{how}-two"));
    let three = dir.with_file_name(format!("colocated-undo-nvgit-{how}-three"));
    let _ = std::fs::remove_dir_all(&two);
    let _ = std::fs::remove_dir_all(&three);
    let head = ok(&dir, "awk '/^head/{print $2}' .nv/workspace");
    ok(&dir, &format!("$NV checkout .nv/store {head} {} >/dev/null", two.display()));
    ok(&two, "echo MADE >> a.txt && $NV git add a.txt && $NV git commit -q -m made && echo LATER >> a.txt");
    match how {
      "moved" => std::fs::rename(&two, &three).unwrap(),
      _ => {
        ok(&dir, &format!("cp -a {} {}", two.display(), three.display()));
        std::fs::remove_dir_all(two.join(".nv")).unwrap();
      }
    }
    let out = sh(&dir, "$NV adopt . --undo");
    assert!(!out.status.success() && text(&out).contains("a.txt"), "{how}: {}", text(&out));
    assert!(dir.join(".nv").join("store").is_dir(), "{how}");
    let _ = std::fs::remove_dir_all(&two);
    let _ = std::fs::remove_dir_all(&three);
  }
}

/// Eighty-seventh round: an adoption cut short, then the watcher run on it: what the watcher keeps
/// in `.nv` (`watch.lock`, `watch.root`, `watch.log`) was taken for files of the writer's own, and
/// the adoption could not be finished. And a refused adoption of a `.nv` of the writer's own with a
/// file `workspace` in it wrote `.nv/lock` there.
#[test]
fn an_adoption_cut_short_is_finished_after_the_watcher_ran() {
  let dir = adopted("adopt-cut-watcher");
  ok(&dir, "$NV watch . --start >/dev/null 2>&1; echo E1 >> a.txt; sleep 1; $NV watch . --stop >/dev/null 2>&1; rm .nv/git-synced");
  let out = sh(&dir, "$NV adopt .");
  assert!(out.status.success(), "{}", text(&out));
  let mine = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-dotnv-workspace-file");
  let _ = std::fs::remove_dir_all(&mine);
  std::fs::create_dir_all(&mine).unwrap();
  ok(&mine, "git init -q -b main . && echo n > n && git add n && git commit -qm init");
  ok(&mine, "mkdir .nv && echo notes > .nv/workspace && echo MINE > .nv/notes.txt && echo .nv/ >> .git/info/exclude");
  for run in ["$NV adopt .", "$NV adopt . --undo", "$NV status ."] {
    assert!(!sh(&mine, run).status.success(), "{run}");
    assert_eq!(ok(&mine, "ls -A .nv | tr '\\n' ' '"), "notes.txt workspace", "{run}");
  }
}

/// Eighty-seventh round: the undo refused over versions Git has: a file with a clean filter (as
/// git-lfs has one), whose recorded bytes Git keeps as the filter makes them, and an empty file.
#[test]
fn taking_nv_out_asks_git_as_git_keeps_files() {
  let dir = adopted("undo-filtered");
  ok(
    &dir,
    "printf '*.up filter=up\\n' > .gitattributes && git config filter.up.clean 'tr a-z A-Z' && git config filter.up.smudge 'tr A-Z a-z' && printf 'abc\\n' > t.up && git add -A && git commit -qm up",
  );
  ok(&dir, "printf 'abd\\n' > t.up && $NV snapshot . >/dev/null && git commit -qam e2 && printf 'abe\\n' > t.up");
  ok(&dir, ": > e && $NV snapshot . >/dev/null && rm e");
  let out = sh(&dir, "$NV adopt . --undo");
  assert!(out.status.success(), "{}", text(&out));
}

/// Eighty-eighth round: the undo took a version for one Git has where Git has what a clean filter
/// made of it, and the filter does not keep the bytes (a filter that scrubs a word, as is done to
/// keep secrets out of commits): no checkout gives it back, and the undo took the only copy. Git
/// has a version only where what Git gives back is its bytes. (Line endings Git converts are
/// recorded by nv as Git keeps them: nothing of nv's goes there.)
#[test]
fn taking_nv_out_refuses_where_git_has_only_what_a_filter_made_of_a_version() {
  for (n, (setup, v1, v2, v3)) in [(
    "git config filter.scrub.clean 'sed s/SECRET/xxxxxx/' && git config filter.scrub.smudge cat && echo 'f filter=scrub' > .gitattributes",
    "k=SECRET1\\n",
    "k=SECRET2\\n",
    "k=SECRET3\\n",
  )]
  .iter()
  .enumerate()
  {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("colocated-undo-lossy-{n}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ok(
      &dir,
      &format!("git init -q -b main . && {setup} && printf '{v1}' > f && git add -A && git commit -qm init && $NV adopt . >/dev/null"),
    );
    ok(&dir, &format!("printf '{v2}' > f && $NV snapshot . >/dev/null && git commit -qam v2 && printf '{v3}' > f"));
    let out = sh(&dir, "$NV adopt . --undo");
    assert!(!out.status.success(), "{setup}: the undo took the only copy of v2: {}", text(&out));
    assert!(text(&out).contains("Nothing was touched") || text(&out).contains("f"), "{setup}: {}", text(&out));
    assert!(dir.join(".nv").exists(), "{setup}");
  }
}

/// Eighty-sixth round: adopt took a `.nv` of the writer's own that had a directory `store` in
/// it, and a directory that was an nv workspace of its own (an `nv clone` with Git put beside it)
/// for an adoption cut short; and an undo refused for what only nv holds wrote to the store it
/// said it had not touched.
#[test]
fn adopt_takes_only_what_an_adoption_of_its_own_left() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-dotnv-store");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(&dir, "git init -q -b main . && echo n > n && git add n && git commit -qm init");
  ok(&dir, "mkdir -p .nv/store && echo MINE > .nv/notes.txt && echo db > .nv/store/mine.db");
  let out = sh(&dir, "$NV adopt .");
  assert!(!out.status.success() && text(&out).contains("Nothing was touched"), "{}", text(&out));
  assert_eq!(ok(&dir, "cat .nv/notes.txt"), "MINE");
  // A workspace of nv's own, never adopted, with Git put beside it.
  let ws = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-own-ws");
  let _ = std::fs::remove_dir_all(&ws);
  std::fs::create_dir_all(&ws).unwrap();
  ok(&ws, "$NV git init -q -b main . && echo a > a && $NV git add -A && $NV git commit -q -m NVONLY");
  ok(&ws, "echo .nv/ > .gitignore && git init -q -b main . && git add -A && git commit -qm g");
  let out = sh(&ws, "$NV adopt .");
  assert!(!out.status.success() && text(&out).contains("Nothing was touched"), "{}", text(&out));
  assert!(!ok(&ws, "cat .git/info/exclude 2>/dev/null || true").lines().any(|l| l.trim() == ".nv/"));
  // A refused undo leaves the store byte for byte.
  let held = adopted("undo-refused-looks");
  ok(&held, "echo ONLY >> a.txt && $NV snapshot . >/dev/null && git checkout -q -- a.txt");
  let before = ok(&held, "cat .nv/store/* | cksum");
  assert!(!sh(&held, "$NV adopt . --undo").status.success());
  assert_eq!(ok(&held, "cat .nv/store/* | cksum"), before);
}

/// Eighty-fifth round: a directory `.nv` of the writer's own, tracked by Git or not, was taken for
/// nv's: nv wrote its store beside the writer's files, and the undo took the directory away whole.
/// It is refused, before anything is written.
#[test]
fn a_directory_named_nv_that_was_there_first_is_not_taken_for_nvs() {
  for how in ["tracked", "untracked", "staged"] {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("colocated-dotnv-{how}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ok(&dir, "git init -q -b main . && echo n > n && mkdir .nv && echo FIRST > .nv/notes.txt");
    match how {
      "tracked" => ok(&dir, "git add -A && git commit -qm init && echo MINE > .nv/notes.txt"),
      "untracked" => ok(&dir, "git add n && git commit -qm init && echo MINE > .nv/notes.txt"),
      _ => ok(&dir, "git add n && git commit -qm init && git add -f .nv && rm -r .nv"),
    };
    let out = sh(&dir, "$NV adopt .");
    assert!(!out.status.success() && text(&out).contains(".nv"), "{how}: {}", text(&out));
    assert!(text(&out).contains("Nothing was touched"), "{how}: {}", text(&out));
    if how != "staged" {
      assert_eq!(ok(&dir, "ls -A .nv"), "notes.txt", "{how}");
      assert_eq!(ok(&dir, "cat .nv/notes.txt"), "MINE", "{how}");
    } else {
      assert!(!dir.join(".nv").exists(), "{how}");
    }
    assert!(!ok(&dir, "cat .git/info/exclude 2>/dev/null || true").lines().any(|l| l.trim() == ".nv/"), "{how}");
  }
}

/// Eighty-fifth round: nv taken out after a command of its own was cut short. A commit killed while
/// it prepared left Git's index locked, which the next command of nv's takes away: the undo went
/// ahead and left it, with nothing of nv's left to. A restore or a sync cut short while it wrote
/// files left them half one state and half another, which the next command of nv's finishes or
/// gives up: the undo went ahead and left them as Git's uncommitted edits. Git's lock is taken
/// away first; a cut write is refused, `--drop` or not.
#[test]
fn taking_nv_out_after_a_command_was_cut_short_leaves_git_as_it_should_be() {
  let dir = adopted("undo-after-cut-commit");
  let _ = sh(&dir, "echo two >> a.txt && NV_DIE_AT=publishing-copied $NV commit . two");
  assert!(dir.join(".git").join("index.lock").exists(), "the commit was cut with Git's index held");
  ok(&dir, "$NV adopt . --undo");
  assert!(!dir.join(".git").join("index.lock").exists());
  ok(&dir, "git add a.txt");
  let cut = adopted("undo-after-cut-restore");
  ok(&cut, "echo two >> a.txt && $NV snapshot . >/dev/null && echo three >> a.txt && $NV snapshot . >/dev/null");
  let _ = sh(&cut, "NV_DIE_AT=restore-written $NV restore . '~1'");
  for undo in ["--undo", "--undo --drop"] {
    let out = sh(&cut, &format!("$NV adopt . {undo}"));
    assert!(!out.status.success() && text(&out).contains("cut short"), "{undo}: {}", text(&out));
    assert!(cut.join(".nv").join("store").is_dir(), "{undo}");
  }
}

#[test]
fn git_there_is_git_itself() {
  let dir = adopted("git-itself");
  ok(&dir, "git branch side && git tag v1 && echo two >> d/x.txt");
  // Whatever Git speaks, said through nv, is Git's answer: nothing is refused or approximated.
  for command in [
    "status",
    "status -sb",
    "branch -v",
    "tag -l",
    "log --graph --oneline --all",
    "diff HEAD --stat",
    "-c core.quotepath=false status --porcelain=v2",
    "--version",
    "ls-files -s",
    "rev-parse --verify HEAD^{tree}",
    "show HEAD:a.txt",
    "stash list",
  ] {
    let (git, nv) = (sh(&dir, &format!("git {command}")), sh(&dir, &format!("$NV git {command}")));
    assert_eq!((text(&nv), nv.status.code()), (text(&git), git.status.code()), "git {command}");
  }
  // From a subdirectory, and writing: one index, Git's.
  ok(&dir, "cd d && $NV git add x.txt && $NV git commit -q -m 'through nv' && $NV git stash list");
  assert_eq!(ok(&dir, "git log --format=%s -1; git status --porcelain"), "through nv");
  assert_eq!(ok(&dir, "git log -1 --format='%an <%ae>'"), "A <a@example.com>");
}

#[test]
fn raw_git_goes_where_it_likes_and_nv_follows() {
  let dir = adopted("follows");
  ok(&dir, "echo four >> a.txt && $NV mark . before >/dev/null");
  // A commit, a branch, a reset, a rebase: each just works, the way it does without nv.
  ok(&dir, "git commit -q -am 'by git' && git checkout -q -b side && echo s > s.txt && git add s.txt && git commit -q -m side");
  ok(&dir, "git checkout -q main && echo m > m.txt && git add m.txt && git commit -q -m main2 && git rebase -q main side");
  assert_eq!(ok(&dir, "git log --format=%s"), "side\nmain2\nby git\nbase");
  // Nothing nv believed is in the way, and it says where Git is without being asked to catch up.
  assert_eq!(ok(&dir, "$NV since . before"), "A m.txt\nA s.txt");
  assert_eq!(ok(&dir, "$NV check ."), "in step");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "");
  // A reset that throws work away is Git's to do; what nv recorded before it is still there to go back to.
  ok(&dir, "echo precious >> a.txt && $NV snapshot . >/dev/null && git reset -q --hard HEAD~2");
  assert_eq!(ok(&dir, "cat a.txt | tail -1; ls"), "four\na.txt\nd");
  ok(&dir, "$NV restore . '~0' >/dev/null");
  assert_eq!(ok(&dir, "tail -1 a.txt; ls"), "precious\na.txt\nd\nm.txt\ns.txt");
  // No branch at all is somewhere Git can be, too.
  ok(&dir, "git stash -q -u && git checkout -q --detach && echo detached > det.txt && $NV commit . 'on no branch' >/dev/null");
  assert_eq!(
    ok(&dir, "git log -1 --format=%s; git status --porcelain; git symbolic-ref -q HEAD || echo detached"),
    "on no branch\ndetached"
  );
  ok(&dir, "git fsck --strict");
}

#[test]
fn work_recorded_between_commits_is_published_as_one_commit_by_git() {
  let dir = adopted("publish");
  ok(&dir, "git config user.name Real && git config user.email real@example.com");
  let before = ok(&dir, "git rev-parse HEAD");
  // An attempt, a good state, a bad attempt undone, more work: five recorded states, none of them Git's business.
  ok(&dir, "echo one >> a.txt && $NV snapshot . >/dev/null && echo new > new.txt && $NV mark . green >/dev/null");
  ok(&dir, "echo broken > a.txt && rm d/x.txt && $NV snapshot . >/dev/null && $NV restore . green >/dev/null && echo done >> new.txt");
  assert_eq!(ok(&dir, "git rev-parse HEAD"), before);
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _"), "_M_a.txt\n??_new.txt");
  let said = ok(&dir, "$NV commit . 'the work'");
  // One commit, made by Git with Git's identity, holding exactly the difference.
  assert_eq!(ok(&dir, "git rev-list --count HEAD; git log -1 --format='%s|%an <%ae>|%cn'"), "2\nthe work|A <a@example.com>|C");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD"), "M\ta.txt\nA\tnew.txt");
  assert_eq!(ok(&dir, "git status --porcelain; $NV status . 2>/dev/null"), "");
  assert!(said.contains(&ok(&dir, "git rev-parse HEAD")), "{said}");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv);
  assert_eq!(ok(&dir, "$NV commit . 'nothing more'"), "nothing to commit");
  ok(&dir, "git fsck --strict");
  // Reported writes are published without a walk, and only they.
  ok(&dir, "echo r >> a.txt && echo unreported > stray.txt && $NV record . a.txt && $NV commit . 'reported' --recorded >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD; git status --porcelain"), "M\ta.txt\n?? stray.txt");
  // Without the identity from the environment, Git's configured one.
  ok(
    &dir,
    "echo c >> a.txt && env -u GIT_AUTHOR_NAME -u GIT_AUTHOR_EMAIL -u GIT_COMMITTER_NAME -u GIT_COMMITTER_EMAIL $NV commit . 'configured' >/dev/null",
  );
  assert_eq!(ok(&dir, "git log -1 --format='%an <%ae>'"), "Real <real@example.com>");
}

/// Where nothing of the user's is staged, the paths Git knows are staged by the commit itself
/// (`commit --include`) and only new files by `git add` first: an edit, a removal, a new file and
/// what a hook stages all land in the one commit, and Git's index is left as that commit.
#[test]
fn a_commit_of_edits_removals_new_files_and_a_hooks_additions_is_whole() {
  let dir = adopted("include");
  ok(
    &dir,
    "printf '#!/bin/sh\\necho hooked > hooked.txt && echo by-hook >> a.txt && git add hooked.txt a.txt\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  ok(&dir, "echo four >> a.txt && rm d/x.txt && echo new > new.txt && $NV record . a.txt d/x.txt new.txt");
  ok(&dir, "$NV commit . 'all of it' --recorded >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD"), "M\ta.txt\nD\td/x.txt\nA\thooked.txt\nA\tnew.txt");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "one\ntwo\nthree\nfour\nby-hook");
  assert_eq!(ok(&dir, "git status --porcelain; git diff --cached --name-only"), "");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv);
  // Edits of files Git knows, and nothing new: no `git add` at all.
  ok(&dir, "rm .git/hooks/pre-commit && echo five >> a.txt && echo again >> new.txt && $NV record . a.txt new.txt");
  ok(&dir, "$NV commit . 'edits' --recorded >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD; git status --porcelain"), "M\ta.txt\nM\tnew.txt");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "");
  ok(&dir, "git fsck --strict");
}

/// mizchi/newvcs#56: with nothing of the user's staged, a commit beside Git asks Git to make it
/// and to say what it made, and nothing more. What Git's index has, and whether anything in it
/// is staged, is read from the index as Git reads it; the commit and its files are read from
/// where Git wrote them. Where the user has staged something, or set a file aside, it is seen.
#[test]
fn a_commit_with_nothing_staged_asks_git_only_to_make_it() {
  let dir = adopted("few-gits");
  let gits =
    |dir: &Path| ok(dir, "grep -o 'built-in: git [a-z-]*' ../colocated-few-gits.trace | sed 's/built-in: git //' | sort -u | tr '\\n' ' '");
  ok(&dir, "echo four >> a.txt && echo y >> d/x.txt && $NV record . a.txt d/x.txt");
  ok(&dir, "rm -f ../colocated-few-gits.trace; GIT_TRACE=$PWD/../colocated-few-gits.trace $NV commit . edits --recorded >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD; git status --porcelain"), "M\ta.txt\nM\td/x.txt");
  let ran = gits(&dir);
  assert!(!ran.contains("diff ") && !ran.contains("ls-files") && !ran.contains("cat-file"), "{ran}");
  assert_eq!(heads(&dir).0, heads(&dir).1);
  // A file Git was told of without its content (`add -N`) is in the index and is not staged.
  ok(&dir, "echo later > later.txt && git add -N later.txt && echo five >> a.txt && $NV record . a.txt");
  ok(&dir, "$NV commit . 'beside an intent' --recorded >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD; git status --porcelain"), "M\ta.txt\n A later.txt");
  ok(&dir, "git rm -q --cached later.txt && rm later.txt");
  // Staged, though the index's record of its trees is whole (`reset --soft`): seen as staged,
  // and the commit names its paths (nv takes in what the reset left as its own).
  ok(&dir, "git reset -q --soft HEAD~1 && echo six >> d/x.txt && $NV record . d/x.txt");
  ok(&dir, "$NV commit . 'beside what is staged' --recorded >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD; git status --porcelain"), "M\ta.txt\nM\td/x.txt");
  // Set aside by the user: refused, as before.
  ok(&dir, "git update-index --skip-worktree d/x.txt && echo seven >> d/x.txt && $NV record . d/x.txt");
  let out = sh(&dir, "$NV commit . 'with a skipped file' --recorded");
  assert!(!out.status.success() && text(&out).contains("skip-worktree"), "{}", text(&out));
  ok(&dir, "git fsck --strict");
}

/// Git stopped after its branch moved and before it wrote the index the commit was made from (a
/// hook past the time limit): Git's index is brought up to the commit, so that the user's next
/// `git commit` does not take it back (seventeenth round: since the paths went in by `commit
/// --include`, the index was put back as it was before them, and `git status` showed the commit
/// reverted).
#[test]
fn a_commit_git_was_stopped_in_after_its_branch_moved_leaves_the_index_at_the_commit() {
  let dir = adopted("stopped-after-ref");
  ok(
    &dir,
    "printf '#!/bin/sh\\n[ \"$1\" = committed ] && [ -e ../stopped-after-ref-slow ] && sleep 5\\nexit 0\\n' > .git/hooks/reference-transaction && chmod +x .git/hooks/reference-transaction",
  );
  ok(&dir, "echo four >> a.txt && rm d/x.txt && touch ../stopped-after-ref-slow");
  let out = sh(&dir, "NV_GIT_TIMEOUT=2 $NV commit . 'stopped' 2>&1; rm ../stopped-after-ref-slow");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "stopped", "{}", text(&out));
  assert_eq!(ok(&dir, "git status --porcelain; git diff --cached --name-only"), "", "{}", text(&out));
  assert_eq!(ok(&dir, "ls .git | grep 'index.*lock'; ls .nv | grep git-index-publishing; true"), "");
}

#[test]
fn what_git_would_not_commit_nv_does_not_either() {
  let dir = adopted("rules");
  // Excluded by a file only this clone has, and by one the user has for every repository.
  ok(
    &dir,
    "echo '*.secret' >> .git/info/exclude && echo '*.bak' > ../colocated-rules-global-ignore && git config core.excludesFile \"$PWD/../colocated-rules-global-ignore\"",
  );
  ok(&dir, "echo s > x.secret && echo b > x.bak && echo fine > fine.txt");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "A fine.txt");
  // Stored by Git through a filter, and with its line endings made Git's.
  ok(&dir, "git config filter.up.clean 'tr a-z A-Z' && git config filter.up.smudge cat && git config core.autocrlf true");
  ok(&dir, "echo '*.up filter=up' > .gitattributes && echo hello > f.up && printf 'a\\r\\nb\\r\\n' > crlf.txt");
  ok(&dir, "$NV commit . 'by the rules' >/dev/null");
  assert_eq!(ok(&dir, "git ls-tree --name-only HEAD"), ".gitattributes\na.txt\ncrlf.txt\nd\nf.up\nfine.txt");
  assert_eq!(ok(&dir, "git cat-file -p HEAD:f.up; git cat-file -p HEAD:crlf.txt | od -An -c | head -1 | tr -s ' '"), "HELLO\n a \\n b \\n");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
  // A hook of the user's own runs, and its no is a no: nothing is committed and nothing recorded is lost.
  ok(
    &dir,
    "printf '#!/bin/sh\\necho not today >&2\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && echo again >> fine.txt",
  );
  let refused = sh(&dir, "$NV commit . 'refused'");
  assert!(!refused.status.success() && text(&refused).contains("not today"), "{}", text(&refused));
  assert_eq!(ok(&dir, "git log -1 --format=%s; git status --porcelain; $NV since . base"), "by the rules\n M fine.txt\nM fine.txt");
  let _ = std::fs::remove_file(dir.join("../colocated-rules-global-ignore"));
}

/// A restore gives back the line endings the file had when the state was recorded, not those of
/// another moment: a file once recorded with CRLF under `autocrlf=input`, which Git then wrote
/// again with LF, comes back with LF (seventeenth round, A7: the note of the CRLF bytes, made for
/// the same stored content, outlived the file it was made of, and the restore wrote CRLF).
#[test]
fn a_restore_gives_back_the_line_endings_of_the_state_not_of_another_moment() {
  let dir = adopted("eol-moment");
  let bytes = |file: &str| String::from_utf8_lossy(&std::fs::read(dir.join(file)).unwrap()).into_owned();
  ok(&dir, "git config core.autocrlf input && printf 'x\\r\\ny\\r\\n' > w.txt && $NV commit . crlf >/dev/null");
  assert_eq!(bytes("w.txt"), "x\r\ny\r\n");
  // Git writes it again, as it stores it: LF.
  ok(&dir, "rm w.txt && git checkout -- w.txt");
  assert_eq!(bytes("w.txt"), "x\ny\n");
  ok(&dir, "$NV mark . lf >/dev/null && echo edit > w.txt");
  ok(&dir, "$NV restore . lf >/dev/null");
  assert_eq!(bytes("w.txt"), "x\ny\n", "the bytes of the state marked");
  // And a state a restore kept, of other lines with CRLF, is given back as it was too, both ways.
  ok(&dir, "printf 'q\\r\\n' > w.txt && $NV restore . lf >/dev/null");
  assert_eq!(bytes("w.txt"), "x\ny\n");
  let kept = ok(&dir, "$NV log . | grep snapshot | tail -1 | cut -d' ' -f3");
  ok(&dir, &format!("$NV restore . {kept} >/dev/null"));
  assert_eq!(bytes("w.txt"), "q\r\n", "what was on disk before the restore");
  ok(&dir, "$NV restore . lf >/dev/null");
  assert_eq!(bytes("w.txt"), "x\ny\n");
}

/// Found by the forty-fourth round: a file whose line endings alone changed since it was
/// recorded is the same content to Git and to nv, and a restore that wrote over it said it kept
/// what was on disk; given back, that state had the line endings of the recording before, and
/// the CRLF the writer made were gone. The bytes are noted before the file is written over.
#[test]
fn a_restore_keeps_line_endings_it_writes_over() {
  let dir = adopted("eol-kept");
  let bytes = |file: &str| String::from_utf8_lossy(&std::fs::read(dir.join(file)).unwrap()).into_owned();
  ok(
    &dir,
    "git config core.autocrlf input && printf 'a\\nb\\n' > f.txt && git add f.txt && git commit -qm f && $NV reconcile . >/dev/null",
  );
  ok(&dir, "printf 'a\\nb\\nc\\n' > f.txt && $NV snapshot . >/dev/null && printf 'a\\r\\nb\\r\\nc\\r\\n' > f.txt");
  let said = ok(&dir, "$NV restore . base");
  assert_eq!(bytes("f.txt"), "a\nb\n");
  let kept = said.rsplit(' ').next().unwrap().to_string();
  ok(&dir, &format!("$NV restore . {kept} >/dev/null"));
  assert_eq!(bytes("f.txt"), "a\r\nb\r\nc\r\n", "what was on disk before the restore");
}

/// Found by the forty-fifth round: `nv commit` read a file with LF under `autocrlf=true`, and
/// noted those bytes; Git's `reset --hard` then wrote it again with CRLF, the same content. A
/// restore that wrote over it kept the state, and the state given back had the LF of the note, not
/// the CRLF on disk. A note the file on disk has outlived is taken back before the file is written
/// over. (Reduced by the reviewer from a random tester's seed.)
#[test]
fn a_restore_does_not_keep_line_endings_the_file_no_longer_has() {
  let dir = adopted("eol-outlived");
  let bytes = |file: &str| String::from_utf8_lossy(&std::fs::read(dir.join(file)).unwrap()).into_owned();
  ok(
    &dir,
    "git config core.autocrlf true && printf '* text=auto\\n' > .gitattributes && printf 'a\\n' > f.txt && git add -A && git commit -qm f && $NV reconcile . >/dev/null",
  );
  ok(&dir, "$NV mark . m1 >/dev/null");
  // nv reads f.txt as LF and publishes it; then it differs from the commit, and is recorded.
  ok(&dir, "printf 'b\\n' > f.txt && $NV commit . two >/dev/null && printf 'c\\n' > f.txt && $NV snapshot . >/dev/null");
  // Git writes the commit's f.txt as it writes it: CRLF.
  ok(&dir, "git reset -q --hard");
  assert_eq!(bytes("f.txt"), "b\r\n");
  let said = ok(&dir, "$NV restore . m1");
  assert_eq!(bytes("f.txt"), "a\r\n");
  // What was on disk is kept, named after "kept as"; the restore goes on to say where it stands.
  let kept = said.split("kept as ").nth(1).and_then(|rest| rest.split([';', ' ', '\n']).next()).unwrap().to_string();
  ok(&dir, &format!("$NV restore . {kept} >/dev/null"));
  assert_eq!(bytes("f.txt"), "b\r\n", "what was on disk before the restore");
}

/// A file whose stored content has CRLF, under `core.autocrlf`: Git leaves CRLF in it as it is,
/// since what it has of the file has CRLF already, and so does nv (seventeenth round, A8: nv took
/// the CRLF out of what it recorded, and called the file changed once Git had put it back).
/// Compared with Git itself, on the same files.
#[test]
fn a_file_stored_with_crlf_is_as_git_says_under_autocrlf() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-crlf-blob");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(
    &dir,
    "git init -q -b main . && printf 'a\\r\\nb\\r\\n' > w.txt && printf 'lf\\n' > l.txt && git add -A && git commit -q -m crlf-blob \
      && git config core.autocrlf true && $NV adopt . >/dev/null",
  );
  let both = |dir: &Path| (ok(dir, "git status --porcelain"), ok(dir, "$NV status . 2>/dev/null"));
  assert_eq!(both(&dir), (String::new(), String::new()));
  // Edited and recorded: what nv recorded is what Git would store, CRLF and all.
  ok(&dir, "printf 'edit\\r\\n' >> w.txt && $NV snapshot . >/dev/null");
  assert_eq!(ok(&dir, "git add -n w.txt >/dev/null; git hash-object w.txt"), ok(&dir, "$NV git hash-object w.txt"));
  assert_eq!(ok(&dir, "$NV git diff | grep -c '^+' || true"), "2", "one line added, none changed: {}", ok(&dir, "$NV git diff"));
  // Put back by Git: unchanged, to both.
  ok(&dir, "git reset -q --hard");
  assert_eq!(both(&dir), (String::new(), String::new()));
  // Published, the CRLF is in Git's commit as Git would have made it.
  ok(&dir, "printf 'more\\r\\n' >> w.txt && $NV commit . more >/dev/null");
  assert_eq!(ok(&dir, "git cat-file -p HEAD:w.txt | cmp - w.txt && echo same"), "same", "the CRLF kept");
  assert_eq!(both(&dir), (String::new(), String::new()));
}

/// Line endings Git is asked for outside the tree: by its own attributes file beside the
/// repository, which is read before the tree's, and by the user's, read after. Git wrote the
/// files by those rules and stores them by those rules; nv read the tree's files only, and
/// called every such file changed for as long as it stayed.
#[test]
fn line_endings_asked_for_outside_the_tree_are_read_as_git_reads_them() {
  let dir = adopted("eol-beyond");
  let crlf = |file: &str| std::fs::read(dir.join(file)).unwrap().windows(2).filter(|w| w == b"\r\n").count();
  // Git's own file: the files are written with CRLF by Git, and are not changed.
  ok(&dir, "printf '*.txt text eol=crlf\n' > .git/info/attributes && rm a.txt d/x.txt && git checkout -- . && git status --porcelain");
  assert_eq!((crlf("a.txt"), crlf("d/x.txt")), (3, 1));
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null; $NV since . base"), "");
  // An edit is stored as Git stores it, and nv's record of it is the commit's.
  ok(&dir, "printf 'one\r\ntwo\r\nthree\r\nfour\r\n' > a.txt && $NV commit . 'four' >/dev/null");
  assert_eq!(ok(&dir, "git cat-file -p HEAD:a.txt | od -An -c | tr -s ' \n' ' '"), "o n e \\n t w o \\n t h r e e \\n f o u r \\n");
  assert_eq!(ok(&dir, "git status --porcelain; $NV status . 2>/dev/null; $NV check ."), "in step");
  // It is above the tree's files: what they say of the same path does not count.
  ok(&dir, "printf '*.txt -text\n' > .gitattributes && $NV commit . 'the tree says otherwise' >/dev/null");
  assert_eq!(ok(&dir, "git status --porcelain; $NV status . 2>/dev/null; $NV check ."), "in step");
  // The user's file is below them, and a macro defined beside the repository is known in the tree.
  ok(
    &dir,
    "printf '*.md text eol=crlf\n*.txt text eol=lf\n' > ../colocated-eol-beyond-attributes && git config core.attributesFile \"$PWD/../colocated-eol-beyond-attributes\"",
  );
  // And one the tree's top file defines is known beside the repository.
  ok(
    &dir,
    "printf '[attr]win text eol=crlf\n*.txt text eol=crlf\n*.ini dos\n' > .git/info/attributes && printf '[attr]dos text eol=crlf\n*.txt -text\n*.cfg win\nplain.md -text\n' > .gitattributes",
  );
  ok(
    &dir,
    "printf 'a\r\nb\r\n' > n.md && printf 'a\r\nb\r\n' > plain.md && printf 'k\r\n' > k.cfg && printf 's\r\n' > s.ini && $NV commit . 'four kinds' >/dev/null",
  );
  assert_eq!(
    ok(&dir, "for f in n.md plain.md k.cfg s.ini; do git cat-file -p HEAD:$f | od -An -c | tr -s ' \n' ' '; echo; done"),
    "a \\n b \\n \n a \\r \\n b \\r \\n \n k \\n \n s \\n"
  );
  assert_eq!(ok(&dir, "git status --porcelain; $NV status . 2>/dev/null; $NV check ."), "in step");
  // What nv writes there, it writes by the same rules: a file brought back has Git's bytes.
  ok(&dir, "$NV mark . kept >/dev/null && printf 'changed\r\n' > n.md && $NV restore . kept >/dev/null");
  assert_eq!(crlf("n.md"), 2);
  assert_eq!(ok(&dir, "git status --porcelain; $NV status . 2>/dev/null"), "");
  let _ = std::fs::remove_file(dir.join("../colocated-eol-beyond-attributes"));
  // A file named from the top of the working tree (with the rules the files here were written
  // by, and one more), as Git reads the name, wherever the command
  // was started (a reviewer of the pull request: read from where the command stood, it was not
  // found from anywhere else, and a file Git stores with LF was one nv took for changed).
  ok(
    &dir,
    "printf '*.md text eol=crlf\n*.txt text eol=lf\n*.rel text eol=crlf\n' > .git/attributes-of-mine && git config core.attributesFile .git/attributes-of-mine",
  );
  ok(&dir, "printf 'r\r\ns\r\n' > r.rel && here=$PWD && cd .. && $NV commit \"$here\" 'a relative name' >/dev/null");
  assert_eq!(ok(&dir, "git cat-file -p HEAD:r.rel | od -An -c | tr -s ' \n' ' '"), "r \\n s \\n");
  assert_eq!(ok(&dir, "git status --porcelain; here=$PWD && cd .. && $NV status \"$here\" 2>/dev/null; $NV check \"$here\""), "in step");
}

#[test]
fn a_shared_directory_can_be_moved_and_killed_commands_leave_git_whole() {
  let dir = adopted("moved-from");
  let to = dir.with_file_name("colocated-moved-to");
  let _ = std::fs::remove_dir_all(&to);
  std::fs::rename(&dir, &to).unwrap();
  ok(&to, "echo m >> a.txt && $NV commit . 'after the move' >/dev/null && $NV check .");
  assert!(!dir.exists());
  // Killed a hundred times in the middle of publishing: Git's history and index are always Git's own, and whole.
  ok(
    &to,
    "i=0; while [ $i -lt 100 ]; do i=$((i+1)); echo \"edit $i\" >> a.txt; echo $i > k$i.txt; $NV commit . \"c $i\" >/dev/null 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,rand(0.03))'; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null; rm -f .git/index.lock; done; true",
  );
  // The last kill leaves the step of Git's it started committing, as a step outlives the command
  // that started it: nv's commit waits for it, and only then is Git looked at. (`git fsck` first,
  // on macOS in CI, read the reflog of the commit the step was making before it found the
  // object, said "invalid reflog entry" and exit 2, and the commit of the rest was never made.)
  let rest = sh(&to, "$NV commit . 'the rest' >/dev/null; code=$?; git fsck --strict || code=$?; git status --porcelain; exit $code");
  assert!(rest.status.success(), "the commit of the rest, or Git's look at itself after it: {}", text(&rest));
  let stands = sh(&to, "git status --porcelain; $NV status . 2>/dev/null; $NV check .");
  assert!(
    stands.status.success() && String::from_utf8_lossy(&stands.stdout).trim() == "in step",
    "{}\nafter the commit of the rest ended with {}:\n{}\n{}",
    text(&stands),
    rest.status,
    text(&rest),
    text(&sh(&to, "git log --format='%h %s' -5; ls .git | grep -e lock -e next-index; ls -a .nv | grep -e publishing -e tmp; true"))
  );
  assert_eq!(ok(&to, "git show HEAD:a.txt | tail -1; git ls-files | grep -c '^k'"), "edit 100\n100");
}

#[test]
fn a_shell_function_sends_git_to_nv_inside_a_workspace_only() {
  let dir = adopted("shell");
  let run = |script: &str| ok(&dir, &format!("export PATH=\"$(dirname $NV):$PATH\"; eval \"$($NV shell-init)\"; {script}"));
  // In a directory shared with Git it reaches Git; in a workspace with no Git, nv's own Git commands.
  assert_eq!(run("echo z >> a.txt && git commit -q -am typed && git log -1 --format=%s && git stash list"), "typed");
  ok(&dir, "mkdir pure && cd pure && $NV git init -q -b main . && echo p > p.txt && $NV git add p.txt && $NV git commit -q -m pure");
  assert_eq!(run("cd pure && git log --format=%s && git rev-parse --abbrev-ref HEAD"), "pure\nmain");
  let refused = sh(&dir, "export PATH=\"$(dirname $NV):$PATH\"; eval \"$($NV shell-init)\"; cd pure && git stash");
  assert_eq!(refused.status.code(), Some(125), "{}", text(&refused));
  assert!(text(&refused).contains("NV_GIT=raw"));
}

#[test]
fn publishing_keeps_out_of_what_git_is_in_the_middle_of() {
  let dir = adopted("mid-merge");
  // Two sides change the same line, and one adds files: the merge stops for a person.
  ok(
    &dir,
    "git checkout -q -b side && printf 'one\\nSIDE\\nthree\\n' > a.txt && echo s > s.txt && echo s2 > s2.txt && git add -A && git commit -q -m side",
  );
  ok(&dir, "git checkout -q main && printf 'one\\nMAIN\\nthree\\n' > a.txt && git commit -q -am main");
  assert!(!sh(&dir, "git merge side").status.success());
  let before = ok(&dir, "git status --porcelain | tr ' ' _");
  assert_eq!(before, "UU_a.txt\nA__s.txt\nA__s2.txt");
  // nv says whose turn it is and touches nothing of Git's: the merge is as it was, and concludes whole.
  let refused = sh(&dir, "$NV commit . oops");
  assert!(!refused.status.success() && text(&refused).contains("in the middle of a merge"), "{}", text(&refused));
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _"), before);
  ok(&dir, "$NV mark . mid >/dev/null && $NV since . base >/dev/null");
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _"), before);
  ok(&dir, "printf 'one\\nBOTH\\nthree\\n' > a.txt && git add a.txt && git commit -q -m merged");
  assert_eq!(
    ok(&dir, "git ls-tree --name-only HEAD | tr '\\n' ' '; git rev-list --parents -1 HEAD | wc -w | tr -d ' '"),
    "a.txt d s.txt s2.txt 3"
  );
  // The same during a rebase that stopped: no commit with both versions in a file.
  ok(&dir, "git checkout -q -b r1 HEAD~1 && printf 'one\\nR1\\nthree\\n' > a.txt && git commit -q -am r1");
  assert!(!sh(&dir, "git rebase main").status.success());
  let refused = sh(&dir, "$NV commit . oops");
  assert!(!refused.status.success() && text(&refused).contains("in the middle of a rebase"), "{}", text(&refused));
  ok(&dir, "git rebase --abort && $NV commit . 'nothing to say' && git fsck --strict");
  // And during a `git am` that stopped, said as what it is (twenty-eighth round: "a rebase").
  ok(
    &dir,
    "git checkout -q -b am1 main && printf 'one\\nAM1\\nthree\\n' > a.txt && git commit -q -am am1 \
     && git format-patch -q -1 -o ../am-patches && git checkout -q -b am2 main && printf 'one\\nAM2\\nthree\\n' > a.txt && git commit -q -am am2",
  );
  assert!(!sh(&dir, "git am -q ../am-patches/*.patch").status.success());
  let refused = sh(&dir, "$NV commit . oops");
  assert!(!refused.status.success() && text(&refused).contains("in the middle of an am session"), "{}", text(&refused));
  ok(&dir, "git am --abort && rm -r ../am-patches && $NV commit . 'nothing to say'");
}

#[test]
fn publishing_leaves_what_the_user_staged_as_the_user_staged_it() {
  let dir = adopted("staging");
  ok(&dir, "echo b > b.txt && echo c > c.txt && git add -A && git commit -q -m more");
  // A removal and a rename the user made with Git are published like any other change.
  ok(&dir, "git rm -q b.txt && git mv c.txt c2.txt && echo more >> a.txt && $NV commit . 'removed and renamed' >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status -M HEAD; git status --porcelain"), "M\ta.txt\nD\tb.txt\nR100\tc.txt\tc2.txt");
  // A hook of the user's that says no: what the user had staged, and only half staged, is as it was.
  ok(&dir, "printf '#!/bin/sh\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(&dir, "echo us > us.txt && git add us.txt && echo half >> a.txt && git add a.txt && echo other-half >> a.txt && echo x >> d/x.txt");
  let staged = ok(&dir, "git status --porcelain | tr ' ' _");
  assert_eq!(staged, "MM_a.txt\n_M_d/x.txt\nA__us.txt");
  assert!(!sh(&dir, "$NV commit . refused").status.success());
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _"), staged);
  assert_eq!(ok(&dir, "git diff --cached a.txt | grep -c '^+half'"), "1");
  // A hook that changes what is committed and adds it again: the index ends up as the commit, as after `git commit -a`.
  ok(
    &dir,
    "printf '#!/bin/sh\\nfor f in $(git diff --cached --name-only); do echo formatted >> \"$f\"; git add \"$f\"; done\\n' > .git/hooks/pre-commit",
  );
  ok(&dir, "git reset -q && $NV commit . 'through a formatter' >/dev/null");
  assert_eq!(ok(&dir, "git status --porcelain; git show HEAD:us.txt | tail -1"), "formatted");
  // A file Git is told to leave out of the tree stops the commit, with the index as it was.
  ok(&dir, "rm .git/hooks/pre-commit && git update-index --skip-worktree d/x.txt && echo skipped >> d/x.txt && echo plain >> a.txt");
  let before = ok(&dir, "git rev-parse HEAD");
  let out = sh(&dir, "$NV commit . 'with a skipped file'");
  assert!(!out.status.success() && text(&out).contains("d/x.txt") && text(&out).contains("skip-worktree"), "{}", text(&out));
  assert_eq!(ok(&dir, "git rev-parse HEAD"), before, "nothing committed without it unsaid (seventeenth round)");
  assert_eq!(ok(&dir, "git diff --cached --name-only | wc -l").trim(), "0", "{}", text(&out));
  // Nor one Git is told to take for unchanged.
  ok(&dir, "git update-index --no-skip-worktree d/x.txt && git update-index --assume-unchanged d/x.txt");
  let out = sh(&dir, "$NV commit . 'with a file taken for unchanged'");
  assert!(!out.status.success() && text(&out).contains("d/x.txt") && text(&out).contains("assume-unchanged"), "{}", text(&out));
  assert_eq!(ok(&dir, "git rev-parse HEAD"), before);
  // Told to look again, Git commits it.
  ok(&dir, "git update-index --no-assume-unchanged d/x.txt && $NV commit . 'with it' >/dev/null");
  assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "a.txt\nd/x.txt");
  // Nor its removal (fifty-seventh round: the rest was committed, and the removal left out unsaid),
  // whichever way the commit looks.
  for look in ["", "--tracked", "--recorded"] {
    ok(&dir, "git update-index --assume-unchanged d/x.txt && rm d/x.txt && echo more >> a.txt && $NV record . -- d/x.txt a.txt");
    let before = ok(&dir, "git rev-parse HEAD");
    let out = sh(&dir, &format!("$NV commit . 'without a file taken for unchanged' {look}"));
    assert!(!out.status.success() && text(&out).contains("d/x.txt") && text(&out).contains("assume-unchanged"), "{look}: {}", text(&out));
    assert_eq!(ok(&dir, "git rev-parse HEAD"), before, "{look}");
    ok(&dir, "git update-index --no-assume-unchanged d/x.txt && git checkout -q -- d/x.txt");
  }
}

#[test]
fn an_adoption_cut_short_is_finished_by_adopting_again() {
  let dir = adopted("cut-short");
  // As a kill during the import leaves it: a workspace that was never joined to Git.
  ok(&dir, "rm .nv/git-synced");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "Git never saw nv's directory, even then");
  assert!(ok(&dir, "$NV adopt .").starts_with("adopted"));
  assert_eq!(ok(&dir, "$NV check ."), "in step");
  assert!(!sh(&dir, "$NV adopt .").status.success(), "and once it is done, it is done");
}

#[test]
fn what_git_keeps_out_of_the_tree_on_purpose_is_not_a_file_removed() {
  let dir = adopted("sparse");
  ok(&dir, "mkdir big && echo b > big/b.txt && git add -A && git commit -q -m big && $NV since . base");
  ok(&dir, "git sparse-checkout set --no-cone '/*' '!/big/' && test ! -e big/b.txt");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null; $NV snapshot . >/dev/null; $NV since . base"), "");
  ok(&dir, "echo more >> a.txt && $NV commit . 'beside what is kept out' >/dev/null");
  assert_eq!(ok(&dir, "git ls-tree -r --name-only HEAD | tr '\\n' ' '; $NV since . base; $NV check ."), "a.txt big/b.txt d/x.txt in step");
  // Seen from a directory below the top, the two are as much in step.
  assert_eq!(ok(&dir, "cd d && $NV check ."), "in step");
}

#[test]
fn a_file_staged_in_part_and_a_bisect_are_the_users_to_finish() {
  let dir = adopted("in-part");
  // Half of a file's edits staged, half not: neither half is nv's to decide about.
  ok(&dir, "printf 'ONE\\ntwo\\nthree\\n' > a.txt && git add a.txt && printf 'ONE\\ntwo\\nTHREE\\n' > a.txt");
  let staged = ok(&dir, "git status --porcelain | tr ' ' _; git diff --cached | grep -c '^+ONE'; git diff | grep -c '^+THREE'");
  let refused = sh(&dir, "$NV commit . half");
  assert!(!refused.status.success() && text(&refused).contains("staged in part"), "{}", text(&refused));
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _; git diff --cached | grep -c '^+ONE'; git diff | grep -c '^+THREE'"), staged);
  assert_eq!(ok(&dir, "git log --format=%s"), "base");
  // Staged whole, it is published.
  ok(&dir, "git add a.txt && $NV commit . whole >/dev/null && git status --porcelain");
  // In the middle of a bisect a commit would be on no branch.
  ok(&dir, "echo n >> a.txt && git commit -q -am next && git bisect start -q HEAD HEAD~2 >/dev/null 2>&1; echo edit >> d/x.txt");
  let refused = sh(&dir, "$NV commit . oops");
  assert!(!refused.status.success() && text(&refused).contains("in the middle of a bisect"), "{}", text(&refused));
  ok(&dir, "git checkout -q d/x.txt; git bisect reset -q >/dev/null 2>&1; git fsck --strict");
}

#[test]
fn a_conflict_a_stash_left_is_called_a_conflict() {
  let dir = adopted("stash-conflict");
  // A stash popped over a commit that changed the same lines: the file holds both versions, and
  // Git's index has it unmerged, not staged in part (seventeenth round).
  ok(
    &dir,
    "echo stashed >> a.txt && git stash -q && echo committed >> a.txt && git commit -q -am committed && git stash pop -q >/dev/null 2>&1; true",
  );
  assert_eq!(ok(&dir, "git status --porcelain"), "UU a.txt");
  let refused = sh(&dir, "$NV commit . settled");
  let said = text(&refused);
  assert!(!refused.status.success() && said.contains("not settled") && !said.contains("staged in part"), "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; git log --format=%s -1"), "UU a.txt\ncommitted");
  // Settled and marked so, it is published.
  ok(&dir, "printf 'a\\nstashed\\n' > a.txt && git add a.txt && $NV commit . settled >/dev/null");
  assert_eq!(ok(&dir, "git log --format=%s -1; git status --porcelain"), "settled");
}

#[test]
fn what_a_fifth_reviewer_found_beside_git_stays_fixed() {
  let dir = adopted("fifth");
  ok(&dir, "echo k > keep.txt && echo k2 > keep2.txt && git add -A && git commit -q -m more");
  // A file removed, and nothing else: published as a removal. A file moved: both halves of the move.
  // (Named from the directory above, as a tool that does not change directory names it.)
  ok(&dir, "rm keep.txt && cd .. && $NV commit colocated-fifth removed >/dev/null");
  assert_eq!(ok(&dir, "git show --format=%s --name-status HEAD; git status --porcelain"), "removed\n\nD\tkeep.txt");
  ok(&dir, "mv keep2.txt kept.txt && $NV commit . moved >/dev/null");
  assert_eq!(ok(&dir, "git show --format=%s --name-status -M HEAD; git status --porcelain"), "moved\n\nR100\tkeep2.txt\tkept.txt");
  // Back to a mark over a commit of one's own, and that published: the file the bad commit added goes.
  ok(
    &dir,
    "$NV mark . green >/dev/null && echo bad > bad.txt && $NV commit . 'bad attempt' >/dev/null && $NV restore . green >/dev/null && $NV commit . 'back to green' >/dev/null",
  );
  assert_eq!(ok(&dir, "git status --porcelain; git show --format=%s --name-status HEAD"), "back to green\n\nD\tbad.txt");
  // The repository is the one in the directory, whatever the environment says of another.
  ok(&dir, "git init -q -b main ../colocated-fifth-other && git -C ../colocated-fifth-other commit -q --allow-empty -m z");
  ok(
    &dir,
    "echo e2 >> a.txt && GIT_DIR=$PWD/../colocated-fifth-other/.git GIT_INDEX_FILE=$PWD/../colocated-fifth-other/.git/elsewhere $NV commit . 'with a foreign GIT_DIR' >/dev/null",
  );
  assert_eq!(
    ok(&dir, "git log -1 --format=%s; git status --porcelain; git -C ../colocated-fifth-other log --format=%s"),
    "with a foreign GIT_DIR\nz"
  );
  let _ = std::fs::remove_dir_all(dir.join("../colocated-fifth-other"));
  // A mark from before Git brought commits in: going back to it would undo them, and is refused.
  ok(
    &dir,
    "$NV mark . before-pull >/dev/null && git checkout -q -b theirs && echo t > theirs.txt && echo more >> a.txt && git add -A && git commit -q -m theirs && git checkout -q main && git merge -q --ff-only theirs",
  );
  let refused = sh(&dir, "$NV restore . before-pull");
  assert!(!refused.status.success() && text(&refused).contains("Git moved"), "{}", text(&refused));
  assert_eq!(ok(&dir, "git status --porcelain; cat theirs.txt"), "t");
}

#[test]
fn taking_nv_out_leaves_the_exclude_file_as_it_was_found() {
  for (name, before) in [("no-newline", Some("foo")), ("absent", None), ("had-line", Some("x\n.nv/\ny\n")), ("plain", Some("# c\nfoo\n"))] {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("colocated-exclude-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ok(&dir, "git init -q -b main . && echo a > a.txt && git add -A && git commit -q -m base");
    let exclude = dir.join(".git/info/exclude");
    match before {
      Some(text) => std::fs::write(&exclude, text).unwrap(),
      None => std::fs::remove_dir_all(dir.join(".git/info")).unwrap(),
    }
    ok(&dir, "$NV adopt . >/dev/null && git status --porcelain && $NV adopt . --undo >/dev/null");
    assert_eq!(std::fs::read_to_string(&exclude).ok().as_deref(), before, "{name}");
    assert_eq!(dir.join(".git/info").exists(), before.is_some(), "{name}");
  }
}

#[test]
fn a_reported_write_is_published_however_often_publishing_is_killed() {
  let dir = adopted("reported-kills");
  // Each write is reported, then the publishing of it killed: Git's own commit may finish behind nv's back.
  ok(
    &dir,
    "mkdir -p ../reported-kills-said && rm -f ../reported-kills-said/* && i=0; while [ $i -lt 150 ]; do i=$((i+1)); echo \"e$i\" >> a.txt; echo $i > new-$i.txt; $NV record . a.txt new-$i.txt; NV_TRACE_STEP=../reported-kills-said/trace $NV commit . \"c$i\" --recorded >../reported-kills-said/$i 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,rand(0.07))'; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null; echo \"== c$i\" >> ../reported-kills-said/trace; done; sleep 1",
  );
  // Without looking at any file nobody reported, the next publishing has all of them. (What it
  // said is kept for the assertion: once, on Linux under load, the count was not right after it,
  // and nothing said how it had ended.)
  let rest = sh(&dir, "$NV commit . rest --recorded; code=$?; git fsck --strict >/dev/null; exit $code");
  let found = ok(&dir, "git status --porcelain; git ls-files | grep -c '^new-'");
  assert_eq!(
    found,
    "150",
    "after the commit of the rest ended with {}:\n{}\n{}",
    rest.status,
    text(&rest),
    text(&sh(
      &dir,
      "git log --format='%h %s' -3; $NV status . 2>&1; $NV check . 2>&1; ls .git | grep -e lock -e next-index; ls -a .nv | grep -e publishing -e tmp -e reported; \
       git reflog -6 --format='%h %gs'; cat .nv/git-publishing .nv/git-published 2>/dev/null; \
       last=$(git log --format=%s | grep -m1 '^c' | tr -d c); echo \"== what each publishing from c$last on said, and the trace\"; \
       for i in $(seq $last $((last + 3))); do echo \"-- c$i: $(cat ../reported-kills-said/$i 2>/dev/null)\"; done; \
       sed -n \"/^== c$((last - 1))\\$/,/^== c$((last + 3))\\$/p\" ../reported-kills-said/trace; true"
    ))
  );
}

/// Seen twice on macOS in CI, in the test above: Git's index left at an older commit's, once a
/// file short, once 33 files and a line short. The step was started and had not yet taken the
/// lock the next publishing waits on when the command was killed: the next command took no step
/// to be alive, removed the index the step was to commit, let go of Git's index lock, and went
/// on, with the step coming after it. The lock is the command's before the step starts, and the
/// step's from the moment it does.
#[test]
fn a_step_started_and_not_yet_running_is_waited_for() {
  let dir = adopted("step-not-yet-running");
  ok(
    &dir,
    "echo first >> a.txt; NV_PAUSE_AT=publish-step-begun $NV commit . first >/dev/null 2>&1 & pid=$!; sleep 0.5; kill -9 $pid; wait $pid 2>/dev/null; true",
  );
  let said = ok(&dir, "echo second > new.txt && $NV commit . second 2>&1");
  assert_eq!(ok(&dir, "git log --format=%s -2"), "second\nfirst", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "in step", "{said}");
  assert_eq!(ok(&dir, "git show --format= --name-only HEAD; git show --format= --name-only HEAD~1"), "new.txt\na.txt", "{said}");
}

/// Sixty-sixth round: with the command killed and its step still making the commit, `nv check`
/// said the commit was killed while it prepared and no commit was made; the step then made it.
#[test]
fn a_look_while_a_killed_commits_step_still_runs_says_so() {
  let dir = adopted("step-still-running");
  let said = ok(
    &dir,
    "echo first >> a.txt; NV_PAUSE_AT=publish-step-begun $NV commit . first >/dev/null 2>&1 & pid=$!; sleep 0.5; kill -9 $pid; wait $pid 2>/dev/null; $NV check . 2>&1; true",
  );
  assert!(!said.contains("no commit was made"), "{said}");
  assert!(said.contains("still making"), "{said}");
  ok(&dir, "$NV reconcile . >/dev/null");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "first");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "in step");
}

/// Found by the test above on macOS in CI, with what each publishing said kept: Git 2.56 expires
/// reflog entries in the background after a commit, and this file's dates are of 2023. HEAD's log
/// was emptied between the step's look at its length and Git's commit, the commit made was found
/// nowhere after that length, and taken for none: Git's index was never brought up to it, and
/// every publishing after it refused it as staged in part (a `git commit` would have undone it).
/// A `git gc --auto` does the same in any repository whose log has old entries.
#[test]
fn a_commit_is_found_when_heads_log_is_rewritten_under_it() {
  let dir = adopted("log-rewritten");
  ok(&dir, "for i in 1 2 3; do echo $i >> a.txt && git commit -qam pad$i; done");
  ok(&dir, "printf '#!/bin/sh\\ngit reflog expire --expire=all --all\\n' > .git/hooks/post-commit && chmod +x .git/hooks/post-commit");
  let said = ok(&dir, "echo first >> a.txt && echo new > new.txt && $NV commit . first 2>&1");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "first", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "in step", "{said}");
  let said = ok(&dir, "echo second >> a.txt && $NV commit . second 2>&1");
  assert_eq!(ok(&dir, "git log --format=%s -2"), "second\nfirst", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "in step", "{said}");
}

/// A step that ended has said whether it made a commit: what HEAD's log says after it let go of
/// Git's index lock is somebody else's to write (found by the model, `log-held`). A hook refused
/// nv's commit and left a process that commits as the developer once the lock goes, and holds
/// the step's output open meanwhile: nv took that commit for its own, and said it published it.
#[test]
fn a_commit_the_developer_made_after_the_step_is_not_taken_for_nvs() {
  let dir = adopted("log-held");
  ok(
    &dir,
    "cat > .git/hooks/pre-commit <<'HOOK'
#!/bin/sh
[ -n \"$NV_PUBLISHING\" ] || exit 0
( unset GIT_INDEX_FILE NV_PUBLISHING
  while [ -e .git/index.lock ]; do sleep 0.02; done
  git commit -q --no-verify --allow-empty -m developer; sleep 1 ) &
echo 'refused by the hook' >&2; exit 1
HOOK
chmod +x .git/hooks/pre-commit",
  );
  let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent");
  // The hook's job no longer holds `nv commit` up (thirtieth round): its commit may come after.
  let developer = ok(
    &dir,
    "i=0; until git log -1 --format=%s | grep -qx developer || [ $i -ge 500 ]; do i=$((i+1)); sleep 0.02; done; git log -1 --format=%s%n%H",
  );
  assert!(developer.starts_with("developer\n"), "{developer}");
  let id = developer.lines().nth(1).unwrap();
  assert!(!out.status.success() && !text(&out).contains(id), "{}", text(&out));
  assert!(text(&out).contains("refused by the hook"), "{}", text(&out));
  // The edit is still nv's to publish, on the developer's commit.
  let said = ok(&dir, "rm .git/hooks/pre-commit && $NV commit . agent 2>&1");
  assert_eq!(ok(&dir, "git log --format=%s -2"), "agent\ndeveloper", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "in step", "{said}");
}

/// Once HEAD's log has been written anew, a commit is found by nv's message, whether or not the
/// Git that made it lived to say so (found by the model, `anew-message`): a Git killed after it
/// moved the branch was taken for no commit, and Git's index was left before it.
#[test]
fn a_commit_is_found_when_its_git_was_killed_after_the_log_was_written_anew() {
  let dir = adopted("anew-message");
  ok(
    &dir,
    "printf '#!/bin/sh\\n[ -n \"$NV_PUBLISHING\" ] || exit 0\\ngit reflog expire --expire=all --all\\nkill -9 $PPID\\n' > .git/hooks/post-commit && chmod +x .git/hooks/post-commit",
  );
  let said = ok(&dir, "echo agent >> a.txt && echo new > new.txt && $NV commit . agent 2>&1");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "agent", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "in step", "{said}");
}

/// The step that makes Git's commit outlives the command that started it, by design: killed, the
/// command leaves the step committing. The next command waits for that step before it asks
/// whether a Git is running: a lock of Git's that is there while the step lives is the step's
/// Git, not somebody else's. (Seen once on macOS in CI as Git a commit ahead of nv, after a
/// hundred killed commits and one that was refused over the ref's lock and said so to nobody.)
#[test]
fn a_commit_waits_for_the_step_a_killed_commit_left_committing() {
  let dir = adopted("waits-for-the-step");
  // A hook that holds Git's commit for a while, a lock of Git's there meanwhile, as one is while
  // Git writes a ref.
  ok(
    &dir,
    "printf '#!/bin/sh\\n: > .git/hook-started\\n: > .git/HEAD.lock\\nsleep 2\\nrm -f .git/HEAD.lock\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  ok(
    &dir,
    "echo first >> a.txt; $NV commit . first >/dev/null 2>&1 & pid=$!; i=0; while [ ! -e .git/hook-started ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done; test -e .git/hook-started && kill -9 $pid; wait $pid 2>/dev/null; test -e .git/HEAD.lock",
  );
  // The command is gone and its step is in the hook still. The next commit is made once the
  // step's is, and on it.
  let said = ok(&dir, "rm .git/hooks/pre-commit && echo second > new.txt && $NV commit . second 2>&1");
  assert_eq!(ok(&dir, "git log --format=%s -2"), "second\nfirst", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "in step", "{said}");
  assert_eq!(ok(&dir, "git show --format= --name-only HEAD; git show --format= --name-only HEAD~1"), "new.txt\na.txt", "{said}");
  // A lock of Git's with no step of nv's alive is somebody else's Git, or one that was stopped:
  // refused at once, as before, with nothing touched.
  let out = sh(&dir, ": > .git/HEAD.lock && echo third >> a.txt && $NV commit . third");
  assert!(!out.status.success() && text(&out).contains("Git's lock `.git/HEAD.lock` is there"), "{}", text(&out));
  assert_eq!(ok(&dir, "rm .git/HEAD.lock && git log --format=%s -1"), "second");
}

#[test]
fn a_publishing_that_is_killed_leaves_gits_index_with_gits_commit() {
  let dir = adopted("killed-late");
  // A slow hook: the command is killed while Git's commit is under way, as a tool's time limit would.
  ok(
    &dir,
    "printf '#!/bin/sh\\n: > .git/hook-started\\nsleep 0.4\\necho hooked >> hooked.txt; git add hooked.txt\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  // Killed once the hook has started, however long the machine took to get there (a fixed 0.2 s
  // came before Git's commit had begun, once, with every test running at the same time).
  ok(
    &dir,
    "echo x >> a.txt; echo n > n.txt; $NV commit . m >/dev/null 2>&1 & pid=$!; i=0; while [ ! -e .git/hook-started ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done; test -e .git/hook-started && sleep 0.1; kill -9 $pid; wait $pid 2>/dev/null; sleep 1.5; true",
  );
  // The commit was made all the same, and Git's index knows of it: nothing is staged that would undo it.
  assert_eq!(ok(&dir, "git log -1 --format=%s; git status --porcelain"), "m");
  // And nothing is taken for staged in part afterwards.
  ok(
    &dir,
    "rm .git/hooks/pre-commit && echo edit >> hooked.txt && echo y >> a.txt && $NV commit . two >/dev/null && git status --porcelain",
  );
  // A hook that runs nv on the workspace being published is told so; nothing waits for ever.
  ok(&dir, "printf '#!/bin/sh\\n\"$NV\" snapshot . >/dev/null 2>&1\\nexit 0\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  assert_eq!(ok(&dir, "echo z >> a.txt && $NV commit . three >/dev/null && git log -1 --format=%s && git status --porcelain"), "three");
  // A file the user took out of Git and wrote a rule for is not put back in by nv.
  ok(&dir, "rm .git/hooks/pre-commit && echo KEY=1 > .env && git add .env && git commit -q -m oops && $NV status . >/dev/null 2>&1");
  ok(&dir, "git rm -q --cached .env && echo .env >> .gitignore && echo KEY=secret2 >> .env && $NV commit . m4 >/dev/null");
  // Its removal from Git is published with the rule, as `git commit` would publish it, and nothing
  // is left staged (mizchi/newvcs#10: it stayed staged, and the file stayed in the commit).
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD; git status --porcelain | tr ' ' _"), "D\t.env\nA\t.gitignore");
  assert_eq!(ok(&dir, "cat .env"), "KEY=1\nKEY=secret2", "the file stays on disk");
  // A removal like it with nothing else to publish is published on its own, and nv does not take
  // the file back in later: its rule leaves it out.
  ok(&dir, "echo l > x.log && git add -f x.log && git commit -q -m log && echo '*.log' >> .gitignore && git commit -qam rule");
  ok(&dir, "git rm -q --cached x.log && $NV commit . 'untrack the log' >/dev/null");
  assert_eq!(ok(&dir, "git log -1 --format=%s --name-status; git status --porcelain"), "untrack the log\n\nD\tx.log");
  assert_eq!(
    ok(&dir, "echo more >> x.log && echo y >> a.txt && $NV commit . five >/dev/null && git show --format= --name-status HEAD"),
    "M\ta.txt"
  );
  // With a change of nv's beside it, both are published in one commit.
  ok(&dir, "echo l > y.log && git add -f y.log && git commit -q -m log2 && git rm -q --cached y.log");
  ok(&dir, "echo z >> a.txt && $NV commit . six >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD"), "M\ta.txt\nD\ty.log");
}

#[test]
fn what_a_seventh_reviewer_found_beside_git_stays_fixed() {
  let dir = adopted("seventh");
  // A publishing that came to nothing, then the user moving Git themselves: their staging is theirs.
  ok(
    &dir,
    "echo new > g.txt && $NV commit . 'nv publishes g.txt' >/dev/null && echo a2 >> a.txt && $NV snapshot . >/dev/null && git reset -q --hard",
  );
  ok(&dir, "$NV commit . x --recorded >/dev/null 2>&1; git reset -q --soft HEAD~1 && git status --porcelain > ../seventh-staged");
  assert_eq!(std::fs::read_to_string(dir.parent().unwrap().join("seventh-staged")).unwrap(), "A  g.txt\n");
  // What the soft reset left different from Git's commit is published as a walk would publish
  // it, and nothing staged is lost on the way (seventeenth round: trusting reported writes, it
  // was said to be nothing to commit).
  ok(&dir, "$NV commit . y --recorded >/dev/null 2>&1; true");
  assert_eq!(ok(&dir, "git status --porcelain; git show --name-only --format= HEAD"), "g.txt");
  ok(&dir, "git commit -q --allow-empty -m 'the user commits it'");
  // A new file nv recorded is still published after a commit Git made on its own.
  ok(&dir, "echo new > n1.txt && echo a3 >> a.txt && $NV mark . m1 >/dev/null && echo x2 >> d/x.txt && git commit -q -am 'by git'");
  ok(&dir, "echo a4 >> a.txt && $NV commit . pub --tracked >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD | sort; git status --porcelain"), "A\tn1.txt\nM\ta.txt");
}

#[test]
fn what_an_eighth_reviewer_found_beside_git_stays_fixed() {
  let dir = adopted("eighth");
  // A publishing a hook refused, then a commit of the user's own, then staging of theirs: recording leaves it alone.
  ok(&dir, "printf '#!/bin/sh\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && echo a2 >> a.txt");
  assert!(!sh(&dir, "$NV commit . 'nv tries'").status.success());
  ok(&dir, "rm .git/hooks/pre-commit && git commit -q -am 'by hand' && echo x2 >> d/x.txt && echo c > c.txt && git add d/x.txt c.txt");
  let staged = ok(&dir, "git status --porcelain | tr ' ' _; git reflog | wc -l");
  ok(&dir, "$NV snapshot . >/dev/null && $NV mark . m >/dev/null && $NV since . m >/dev/null && $NV snapshot . --tracked >/dev/null; true");
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _; git reflog | wc -l"), staged);
  ok(&dir, "git commit -q -m 'the user commits'");
  // A file recorded and then removed without a word: publishing by report does not stop at it.
  ok(
    &dir,
    "echo n > new.txt && $NV snapshot . >/dev/null && rm new.txt && echo more >> a.txt && $NV record . a.txt && $NV commit . m --recorded >/dev/null",
  );
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD; git status --porcelain"), "M\ta.txt");
}

#[test]
fn a_hook_that_adds_to_the_message_does_not_leave_gits_index_behind() {
  let dir = adopted("trailer");
  ok(&dir, "echo b > b.txt && echo c > c.txt && git add -A && git commit -q -m more");
  // A commit-msg hook that signs off, and something the user has staged of their own.
  ok(
    &dir,
    "printf '#!/bin/sh\\nprintf \"\\\\nSigned-off-by: t\\\\n\" >> \"$1\"\\n' > .git/hooks/commit-msg && chmod +x .git/hooks/commit-msg",
  );
  ok(&dir, "echo a2 >> a.txt && git add a.txt && echo b2 >> b.txt && echo c2 >> c.txt && $NV commit . publish >/dev/null");
  // nv's commit has all three, with the hook's line in its message; Git's index knows it.
  assert_eq!(
    ok(&dir, "git log -1 --format=%B | head -1; git show --format= --name-only HEAD | sort; git status --porcelain"),
    "publish\na.txt\nb.txt\nc.txt"
  );
  // So the user's next commit does not take b and c back.
  ok(&dir, "echo x2 >> d/x.txt && git commit -q -am \"the user's own\"");
  assert_eq!(ok(&dir, "git show --format= --name-only HEAD; git show HEAD:b.txt | tail -1"), "d/x.txt\nb2");
  assert_eq!(ok(&dir, "ls .nv | grep -c git-index-publishing || true"), "0");
}

#[test]
fn a_hook_that_never_returns_is_stopped_and_gits_index_is_as_it_was() {
  let dir = adopted("hook-hangs");
  ok(
    &dir,
    "printf '#!/bin/sh\\necho $$ > .git/hook.pid\\nexec sleep 60\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && echo a2 >> a.txt",
  );
  let before = ok(&dir, "git status --porcelain; git rev-parse HEAD; shasum .git/index");
  let started = std::time::Instant::now();
  let out = sh(&dir, "NV_GIT_TIMEOUT=2 $NV commit . 'waits on a hook'");
  std::thread::sleep(std::time::Duration::from_millis(300));
  assert!(started.elapsed().as_secs() < 20, "it ran for {:?}", started.elapsed());
  assert!(!out.status.success() && text(&out).contains("did not finish"), "{}", text(&out));
  assert_eq!(ok(&dir, "git status --porcelain; git rev-parse HEAD; shasum .git/index"), before);
  // And the hook's sleep is gone with it.
  assert_eq!(ok(&dir, "kill -0 $(cat .git/hook.pid) 2>/dev/null && echo alive || echo gone"), "gone");
  // Without the hook, the work is published as ever.
  ok(&dir, "rm .git/hooks/pre-commit && $NV commit . 'no hook' >/dev/null && git status --porcelain");
}

#[test]
fn what_a_tenth_reviewer_found_beside_git_stays_fixed() {
  let dir = adopted("tenth");
  // The user's own removal from Git, of a file nv saw go and come back, is the user's still.
  ok(
    &dir,
    "echo x > b.txt && git add b.txt && git commit -qm b && rm a.txt && $NV snapshot . >/dev/null && printf 'one\\ntwo\\nthree\\n' > a.txt",
  );
  ok(&dir, "git rm -q --cached a.txt && echo 2 > b.txt && $NV record . b.txt && $NV commit . m --recorded >/dev/null; sleep 1.2");
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _"), "D__a.txt\n??_a.txt");
  ok(&dir, "git add a.txt && git status --porcelain");
  // A hook that stages a file of its own, while the user has something staged: Git's index knows of it after.
  ok(&dir, "printf '#!/bin/sh\\necho hooked >> hookfile\\ngit add hookfile\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(&dir, "echo u > u.txt && git add u.txt && echo 3 > b.txt && $NV record . b.txt && $NV commit . m2 --recorded >/dev/null; sleep 1.2");
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _"), "A__u.txt");
  ok(&dir, "rm .git/hooks/pre-commit && git commit -qm user");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD"), "A\tu.txt");
  assert_eq!(ok(&dir, "git ls-files hookfile"), "hookfile");
}

#[test]
fn what_an_eleventh_reviewer_found_beside_git_stays_fixed() {
  // A rename Git was told of, published with a look at what is tracked: the whole rename, as
  // `git commit -a` makes it, and nothing of it left staged.
  let dir = adopted("eleventh");
  for at in ["d", "."] {
    ok(&dir, "git mv d/x.txt d/y.txt");
    ok(&dir, &format!("$NV commit {at} 'mv' --tracked >/dev/null"));
    assert_eq!(ok(&dir, "git status --porcelain"), "", "{at}");
    assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "R100\td/x.txt\td/y.txt", "{at}");
    ok(&dir, "git mv d/y.txt d/x.txt && git commit -qm back && $NV commit . >/dev/null 2>&1; true");
  }
  // A lock of Git's left behind: Git would refuse to commit, and so does nv, before writing anything.
  for lock in [".git/index.lock", ".git/HEAD.lock", ".git/refs/heads/main.lock"] {
    let before = ok(&dir, "echo more >> a.txt && git status --porcelain; git rev-parse HEAD; cat .git/index | cksum");
    let out = sh(&dir, &format!("touch {lock} && $NV commit . 'with {lock}' 2>&1"));
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains(lock), "{said}");
    assert_eq!(ok(&dir, &format!("git status --porcelain; git rev-parse HEAD; cat .git/index | cksum; rm {lock}")), before, "{lock}");
    ok(&dir, "$NV commit . 'without the lock' >/dev/null && git status --porcelain");
  }
  // A commit stopped for taking too long leaves no lock of the Git it stopped, however often,
  // with the user's own staging beside it too.
  ok(&dir, "printf '#!/bin/sh\\nexec sleep 60\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(&dir, "echo u > u.txt && git add u.txt");
  for round in 0..2 {
    let out = sh(&dir, &format!("echo {round} >> a.txt && NV_GIT_TIMEOUT=1 $NV commit . 'stopped {round}' 2>&1"));
    assert!(!out.status.success() && text(&out).contains("did not finish"), "{}", text(&out));
  }
  std::thread::sleep(std::time::Duration::from_millis(300));
  assert_eq!(ok(&dir, "ls -a .git .nv | grep -v -x -e lock -e publishing.lock | grep -e 'lock$' -e 'tmp' || true"), "");
  assert_eq!(
    ok(
      &dir,
      "rm .git/hooks/pre-commit && $NV commit . 'no hook' >/dev/null && git status --porcelain; git show --format= --name-only HEAD"
    ),
    "a.txt\nu.txt"
  );
}

/// A file Git was told of with `git add` is tracked to a look at the tracked files, as it is to
/// `git commit -a`: the state such a look records has it, and going back to that state, or to one
/// named with such a look, writes nothing and removes nothing (fifteenth round: the state had no
/// such file, and going back to it removed the file from the disk).
#[test]
fn what_a_fifteenth_reviewer_found_beside_git_stays_fixed() {
  let dir = adopted("fifteenth");
  // Git is not asked again while its index and HEAD are as they were when nothing was staged;
  // a `git add` changes the index, and a soft reset HEAD alone, and each is asked about.
  ok(&dir, "echo f > f.txt && git add f.txt && git commit -qm f && sleep 0.1 && $NV snapshot . --tracked");
  ok(&dir, "git reset -q --soft HEAD~1");
  let said = ok(&dir, "$NV snapshot . --tracked && $NV restore . '~0'");
  assert!(said.contains("0 files written, 0 removed"), "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; cat f.txt"), "A  f.txt\nf");
  ok(&dir, "git commit -qm f && sleep 0.1 && $NV snapshot . --tracked");
  ok(&dir, "echo new > new.txt && git add new.txt");
  let said = ok(&dir, "$NV snapshot . --tracked && $NV restore . '~0'");
  assert!(said.contains("0 files written, 0 removed"), "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; cat new.txt"), "A  new.txt\nnew");
  ok(&dir, "echo other > other.txt && git add other.txt");
  let said = ok(&dir, "$NV mark . m --tracked && $NV restore . m --tracked");
  assert!(said.contains("0 files written, 0 removed"), "{said}");
  assert_eq!(ok(&dir, "git status --porcelain; cat other.txt"), "A  new.txt\nA  other.txt\nother");
}

/// Found running the agent test's publishing many times at once: a file written again in the
/// second Git's index last recorded it in, with the same size, was left out of nv's commit. Git
/// compares times to the second, and takes such a file for unchanged unless its record is as new
/// as the index file itself, when it reads the file. nv commits from a copy of Git's index, and a
/// copy made in a later second lost that: Git read nothing, added nothing, and committed nothing.
/// The times are set here as they fell (`core.trustctime` off, as ctime cannot be set).
#[test]
fn a_file_rewritten_in_the_second_gits_index_recorded_it_is_committed() {
  let dir = adopted("racily-clean");
  ok(&dir, "git config core.trustctime false && echo a2 > a.txt && touch -d '2026-01-01 00:00:00.300' a.txt && git commit -q -am two");
  // Git's index, as written in the second it recorded the file in: the file is racily clean to it.
  ok(&dir, "touch -d '2026-01-01 00:00:00.900' .git/index");
  // Nothing of Git's runs between the write and the commit: `git status` would mark the entry so
  // that it is read (Git smudges a racily clean entry when it writes its index).
  ok(&dir, "echo a9 > a.txt && touch -d '2026-01-01 00:00:00.600' a.txt");
  let said = ok(&dir, "$NV commit . nine 2>&1");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "nine", "{said}");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "a9");
}

/// A file the user took out of Git with `git rm --cached`, edited too: the removal is the user's,
/// staged by them, and `nv commit` neither publishes the edit nor puts the file back in Git's
/// index (fifteenth round: it committed the edit, and the file was tracked again).
#[test]
fn a_removal_the_user_staged_of_an_edited_file_is_theirs() {
  let dir = adopted("rm-cached-edited");
  ok(&dir, "echo e > e.txt && git add e.txt && git commit -qm e");
  ok(&dir, "echo edited >> e.txt && git rm -q --cached e.txt && echo b > b.txt && $NV commit . nv >/dev/null; sleep 1.2");
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _"), "D__e.txt\n??_e.txt");
  assert_eq!(ok(&dir, "git show --format= --name-status HEAD"), "A\tb.txt");
  assert_eq!(ok(&dir, "cat e.txt"), "e\nedited");
}

/// What `nv status` lists, without the line that says how long the look took.
const LISTED: &str = "{ $NV status . 2>&1 | grep -v '^looked at' || true; }";

/// A file Git stores through a clean filter is recorded as it is on disk, not as the commit has
/// it: going back to a state recorded after a commit, Git's or nv's, writes the bytes that were
/// on disk (sixteenth round: the state held the filter's output, and going back to it wrote
/// `token=XXXXXXXX` over the token). Git takes the file for the commit's, and so does what nv
/// says of what is published: neither `nv status` nor `nv commit` calls it a change.
#[test]
fn a_file_under_a_clean_filter_is_recorded_as_it_is_on_disk() {
  let dir = adopted("filter-recorded");
  ok(&dir, "git config filter.strip.clean \"sed 's/^token=.*/token=XXXXXXXX/'\" && git config filter.strip.smudge cat");
  ok(
    &dir,
    "echo '*.env filter=strip' > .gitattributes && printf 'token=XXXXXXXX\\nhost=a\\n' > app.env && git add -A && git commit -qm env",
  );
  // Committed by Git.
  ok(&dir, "printf 'token=s3cr3tAB\\nhost=b\\n' > app.env && git commit -qam 'host b' && $NV mark . good >/dev/null");
  ok(&dir, "rm app.env && $NV restore . good >/dev/null");
  assert_eq!(ok(&dir, "cat app.env"), "token=s3cr3tAB\nhost=b");
  assert_eq!(ok(&dir, &format!("git status --porcelain; {LISTED}; $NV since . base")), "");
  assert_eq!(ok(&dir, "$NV commit . nothing"), "nothing to commit");
  // Committed by nv.
  ok(&dir, "printf 'token=0th3rCD\\nhost=c\\n' > app.env && $NV commit . 'host c' >/dev/null && $NV mark . better >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:app.env"), "token=XXXXXXXX\nhost=c");
  ok(&dir, "echo gone > app.env && $NV restore . better >/dev/null");
  assert_eq!(ok(&dir, "cat app.env"), "token=0th3rCD\nhost=c");
  assert_eq!(ok(&dir, &format!("git status --porcelain; {LISTED}; $NV since . base")), "");
  assert_eq!(ok(&dir, "$NV commit . nothing"), "nothing to commit");
  // Recorded from reported writes alone, after Git's commit.
  ok(&dir, "printf 'token=th1rdEF\\nhost=d\\n' > app.env && git commit -qam 'host d' && $NV mark . third --recorded >/dev/null");
  ok(&dir, "echo gone > app.env && $NV restore . third >/dev/null");
  assert_eq!(ok(&dir, "cat app.env"), "token=th1rdEF\nhost=d");
}

/// Git takes a file for its commit's only under its rules as they are: with the clean filter
/// changed to keep the bytes, the file is a change again to Git, and to nv (PR 46's review: the
/// note of what Git had taken for the commit's still hid it, and `nv commit` had nothing to do).
#[test]
fn a_file_git_took_for_the_commits_is_a_change_once_its_filter_changes() {
  let dir = adopted("filter-changed");
  ok(&dir, "git config filter.strip.clean \"sed 's/^token=.*/token=XXXXXXXX/'\" && git config filter.strip.smudge cat");
  ok(
    &dir,
    "echo '*.env filter=strip' > .gitattributes && printf 'token=XXXXXXXX\\nhost=a\\n' > app.env && git add -A && git commit -qm env",
  );
  ok(&dir, "printf 'token=s3cr3tAB\\nhost=b\\n' > app.env && git commit -qam 'host b' && $NV snapshot . >/dev/null");
  assert_eq!(ok(&dir, &format!("git status --porcelain; {LISTED}")), "");
  ok(&dir, "git config filter.strip.clean cat && touch app.env");
  assert_eq!(ok(&dir, "git status --porcelain"), "M app.env");
  let listed = ok(&dir, LISTED);
  assert!(listed.contains("app.env") || listed.contains("1 paths are recorded and not yet published"), "nv says it changed too: {listed}");
  ok(&dir, "$NV commit . 'keep the token' >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:app.env"), "token=s3cr3tAB\nhost=b");
}

/// A filter's own inputs are Git's rules too: with the script it runs changed and nothing in the
/// configuration or the attributes, Git takes the touched file for a change, and so does nv (PR
/// 46's review: the note was believed while the configuration and the attributes were as they
/// had been).
#[test]
fn a_file_git_took_for_the_commits_is_a_change_once_its_filter_script_changes() {
  let dir = adopted("filter-script-changed");
  ok(&dir, "git config filter.strip.clean 'sed -f .git/clean.sed' && git config filter.strip.smudge cat");
  ok(&dir, "echo 's/^token=.*/token=XXXXXXXX/' > .git/clean.sed");
  ok(
    &dir,
    "echo '*.env filter=strip' > .gitattributes && printf 'token=XXXXXXXX\\nhost=a\\n' > app.env && git add -A && git commit -qm env",
  );
  ok(&dir, "printf 'token=s3cr3tAB\\nhost=b\\n' > app.env && git commit -qam 'host b' && $NV snapshot . >/dev/null");
  assert_eq!(ok(&dir, &format!("git status --porcelain; {LISTED}")), "");
  ok(&dir, "echo 's/^host=.*/host=b/' > .git/clean.sed && touch app.env");
  assert_eq!(ok(&dir, "git status --porcelain"), "M app.env");
  let listed = ok(&dir, LISTED);
  assert!(listed.contains("app.env") || listed.contains("1 paths are recorded and not yet published"), "nv says it changed too: {listed}");
  ok(&dir, "$NV commit . 'keep the token' >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:app.env"), "token=s3cr3tAB\nhost=b");
}

/// A filter set in the user's configuration, not the repository's, is Git's all the same: the
/// file Git takes for its commit's is not a change nv has to publish (PR 46's review: only a
/// filter in `.git/config` made nv ask Git, as a global Git LFS has none there).
#[test]
fn a_filter_set_in_the_users_configuration_is_followed_too() {
  let dir = adopted("filter-global");
  let global = dir.with_file_name("colocated-filter-global.gitconfig");
  std::fs::write(&global, "[filter \"strip\"]\n\tclean = sed 's/^token=.*/token=XXXXXXXX/'\n\tsmudge = cat\n").unwrap();
  let with = format!("export GIT_CONFIG_GLOBAL={}", global.display());
  ok(
    &dir,
    &format!(
      "{with} && echo '*.env filter=strip' > .gitattributes && printf 'token=XXXXXXXX\\nhost=a\\n' > app.env && git add -A && git commit -qm env"
    ),
  );
  ok(&dir, &format!("{with} && printf 'token=s3cr3tAB\\nhost=b\\n' > app.env && git commit -qam 'host b' && $NV snapshot . >/dev/null"));
  assert_eq!(ok(&dir, &format!("{with} && git status --porcelain; {LISTED}")), "");
  assert_eq!(ok(&dir, &format!("{with} && $NV commit . nothing")), "nothing to commit");
}

/// A hook that says no is a no, whatever it prints: one that prints "nothing to commit" did not
/// make the files Git's commit's (PR 46's review: they were noted as the commit's, and once the
/// hook was gone `nv commit` still had nothing to commit).
#[test]
fn a_hook_that_says_nothing_to_commit_and_fails_is_a_refusal() {
  let dir = adopted("hook-says-nothing");
  ok(&dir, "printf '#!/bin/sh\\necho nothing to commit\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(&dir, "echo edited > a.txt");
  let held = sh(&dir, "$NV commit . 'edit a'");
  assert!(!held.status.success(), "Git did not commit: {}", text(&held));
  ok(&dir, "rm .git/hooks/pre-commit");
  ok(&dir, "$NV commit . 'edit a' >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "edited");
}

/// A file new to Git is not its commit's, whatever `git diff HEAD` leaves out: a hook that says
/// "nothing to commit" and fails over one is a refusal too (PR 46's review: only files Git
/// tracks were asked about, and the new file's commit was taken for one with nothing in it).
#[test]
fn a_hook_that_says_nothing_to_commit_over_a_new_file_is_a_refusal() {
  let dir = adopted("hook-says-nothing-new");
  ok(&dir, "printf '#!/bin/sh\\necho nothing to commit\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(&dir, "echo new > b.txt");
  let held = sh(&dir, "$NV commit . 'add b'");
  assert!(!held.status.success(), "Git did not commit: {}", text(&held));
  ok(&dir, "rm .git/hooks/pre-commit");
  ok(&dir, "$NV commit . 'add b' >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:b.txt"), "new");
}

/// A hook that puts a file back as committed, says "nothing to commit" and fails has Git take
/// the file on disk for its commit's, not the bytes nv was publishing: once those bytes are
/// back, they are a change to publish (PR 46's review: they were noted as the commit's).
#[test]
fn a_hook_that_puts_a_file_back_does_not_make_its_edit_the_commits() {
  let dir = adopted("hook-puts-back");
  ok(
    &dir,
    "printf '#!/bin/sh\\ngit show HEAD:a.txt > a.txt\\necho nothing to commit\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  ok(&dir, "echo edited > a.txt");
  let _ = sh(&dir, "$NV commit . 'edit a'");
  ok(&dir, "rm .git/hooks/pre-commit && echo edited > a.txt");
  ok(&dir, "$NV commit . 'edit a' >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "edited");
}

/// What nv runs Git with is not handed on to the user's hooks: a pre-commit hook that picks
/// files by a pattern (`git diff --cached -- '*.py'`) sees them, and its no is a no, also where
/// the user has staged something of their own and only nv's paths are committed (sixteenth
/// round: `GIT_LITERAL_PATHSPECS=1` reached the hook, its pattern matched nothing, and what it
/// would have refused was published).
#[test]
fn a_hook_sees_the_environment_git_would_give_it() {
  let dir = adopted("hook-env");
  std::fs::write(
    dir.join(".git/hooks/pre-commit"),
    "#!/bin/sh\nenv | grep -E '^(GIT_[A-Z]*_PATHSPECS|GIT_OPTIONAL_LOCKS|GIT_NO_LAZY_FETCH|NV_[A-Z]*)=' | sed 's/^/env: /' >&2\n\
     for f in $(git diff --cached --name-only --diff-filter=AM -- '*.py'); do\n\
     git show \":$f\" | grep -q 'breakpoint()' && { echo \"hook: breakpoint() in $f\" >&2; exit 1; }\ndone\nexit 0\n",
  )
  .unwrap();
  ok(&dir, "chmod +x .git/hooks/pre-commit && echo 'print(1)' > app.py && git add app.py && git commit -qm py");
  for staged in [false, true] {
    ok(&dir, "echo 'breakpoint()' >> app.py");
    if staged {
      ok(&dir, "echo notes >> README && git add README");
    }
    let refused = sh(&dir, "$NV commit . 'with nv'");
    let said = text(&refused);
    assert!(!refused.status.success() && said.contains("hook: breakpoint() in app.py"), "staged: {staged}\n{said}");
    // Of nv's, the hook is told only which workspace is being published, so that it does not wait on it.
    // What the caller's own environment has (`NV_SERVER`, say) is the user's, not nv's.
    let callers = |line: &str| {
      line.strip_prefix("env: ").and_then(|v| v.split_once('=')).is_some_and(|(k, v)| std::env::var(k).ok().as_deref() == Some(v))
    };
    assert!(
      said.lines().filter(|line| line.starts_with("env: ") && !callers(line)).all(|line| line.starts_with("env: NV_PUBLISHING=")),
      "{said}"
    );
    assert_eq!(ok(&dir, "git log -1 --format=%s"), "py");
    ok(&dir, "git checkout -q -- app.py");
  }
}

/// After `git reset --soft` to a commit with a file Git's index lacks, the index says the file is
/// to go, and the file is not tracked: whether it is is the user's to say. `nv commit` does not
/// publish the agent's edit of it over that, and does not say there is nothing to commit while
/// `nv status` says it is recorded and not published: it says why, and fails (sixteenth round:
/// "nothing to commit", exit 0, every time).
#[test]
fn an_edit_held_back_by_the_users_staging_is_said_not_silently_kept() {
  let dir = adopted("soft-reset");
  ok(&dir, "git checkout -q -b side && echo side > m.txt && git add m.txt && git commit -qm side && git checkout -q main");
  ok(&dir, "git reset -q --soft side && echo 'agent work' > m.txt && $NV record . m.txt");
  let held = sh(&dir, "$NV commit . 'agent work'");
  let said = text(&held);
  assert!(!held.status.success() && said.contains("m.txt") && !said.contains("nothing to commit"), "{said}");
  assert_eq!(ok(&dir, "git log -1 --format=%s; git status --porcelain | tr ' ' _"), "side\nD__m.txt\n??_m.txt");
  // With another change beside it, the other is published, and the one held back is named.
  ok(&dir, "echo more >> a.txt");
  let beside = sh(&dir, "$NV commit . 'beside it'");
  assert!(beside.status.success() && text(&beside).contains("m.txt"), "{}", text(&beside));
  assert_eq!(ok(&dir, "git log -1 --format=%s; git show --format= --name-only HEAD"), "beside it\na.txt");
  // Once the user tracks it again, it is published.
  ok(&dir, "git add m.txt && $NV commit . 'now' >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:m.txt; git status --porcelain"), "agent work");
  assert_eq!(ok(&dir, LISTED), "");
}

/// `core.fileMode=false` is read: a file whose executable bit alone changed is not a change, to
/// `nv status` as to `git status`, and nothing is recorded that `nv commit` cannot publish
/// (sixteenth round: status listed it, and said it was recorded, for ever).
#[test]
fn a_mode_git_is_told_not_to_trust_is_not_a_change() {
  let dir = adopted("filemode");
  ok(&dir, "git config core.fileMode false && chmod +x a.txt");
  assert_eq!(ok(&dir, &format!("git status --porcelain; {LISTED}")), "");
  assert_eq!(ok(&dir, "$NV commit . m"), "nothing to commit");
  assert_eq!(ok(&dir, LISTED), "");
  // An edit of such a file keeps the mode the commit has, as Git keeps it.
  ok(&dir, "echo four >> a.txt && $NV commit . edit >/dev/null");
  assert_eq!(ok(&dir, "git ls-tree HEAD a.txt | cut -c1-6; git status --porcelain"), "100644");
  // A new file that is executable is committed as Git commits it under the setting: not executable.
  ok(&dir, "echo '#!/bin/sh' > run.sh && chmod +x run.sh && $NV commit . run >/dev/null");
  assert_eq!(ok(&dir, &format!("git ls-tree HEAD run.sh | cut -c1-6; git status --porcelain; {LISTED}")), "100644");
}

/// A commit that is refused leaves Git's index file as it was, byte for byte: the Git commands
/// nv runs only to look take no optional lock, and do not write the index to note the times of
/// files they found unchanged (sixteenth round: a refused commit rewrote it with the same
/// entries). Refused by a hook, and for a file staged in part, with the user's staging beside.
#[test]
fn a_refused_commit_leaves_gits_index_file_as_it_was() {
  let dir = adopted("refused-index");
  ok(&dir, "echo n > notes.txt && git add notes.txt && echo b > b.txt && git add b.txt && git commit -qm two");
  let index = || ok(&dir, "cksum < .git/index");
  // The hook says no.
  ok(&dir, "printf '#!/bin/sh\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(&dir, "echo staged >> notes.txt && git add notes.txt && echo more >> a.txt && sleep 1.1 && touch b.txt d/x.txt");
  let before = index();
  assert!(!sh(&dir, "$NV commit . refused").status.success());
  assert_eq!(index(), before);
  // A file staged in part.
  ok(&dir, "rm .git/hooks/pre-commit && echo once >> a.txt && git add a.txt && echo twice >> a.txt && sleep 1.1 && touch b.txt");
  let before = index();
  let refused = sh(&dir, "$NV commit . refused");
  assert!(!refused.status.success() && text(&refused).contains("staged in part"), "{}", text(&refused));
  assert_eq!(index(), before);
}

/// `git clean -fdx`, an everyday way to drop build output, and `git stash --all` leave nv's
/// directory where it is: to Git it is a repository of its own, which `clean` removes only when
/// told twice (`-ff`) and `stash` does not take (sixteenth round: both took `.nv/` away, and
/// every snapshot and mark with it). A workspace adopted before this is given the same on the
/// next command that follows Git.
#[test]
fn cleaning_and_stashing_everything_with_git_leave_nv_where_it_is() {
  let dir = adopted("clean-x");
  ok(&dir, "echo 'target/' > .gitignore && git add .gitignore && git commit -qm ignore");
  ok(&dir, "echo 'hour 1' > a.txt && $NV mark . hour1 >/dev/null && mkdir target && echo obj > target/x.o && echo u > u.txt");
  ok(&dir, "git clean -fdxq && git checkout -q -- a.txt");
  assert_eq!(ok(&dir, "ls -A"), ".git\n.gitignore\n.nv\na.txt\nd");
  ok(&dir, "$NV restore . hour1 >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt"), "hour 1");
  ok(&dir, "mkdir target && echo obj > target/x.o && git stash push -q --all");
  assert_eq!(ok(&dir, "ls -A; git status --porcelain"), ".git\n.gitignore\n.nv\na.txt\nd");
  ok(&dir, "git stash pop -q && $NV restore . hour1 >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt; cat target/x.o"), "hour 1\nobj");
  // Adopted before nv did this: the next command that follows Git does it.
  ok(&dir, "rm -r .nv/.git && $NV mark . again >/dev/null && git clean -fdxq");
  assert_eq!(ok(&dir, "ls -A"), ".git\n.gitignore\n.nv\na.txt\nd");
  // Nothing of it is Git's business otherwise.
  assert_eq!(ok(&dir, "git status --porcelain | tr ' ' _"), "_M_a.txt");
}

/// The commit a killed `nv commit` leaves Git with, made by the step that outlives the command,
/// is nv's own: the next command records it as a commit of the workspace, not as a move Git
/// made, and the states recorded before it are still somewhere to go back to (sixteenth round:
/// "took in Git's commits", and every earlier mark was refused by `nv restore`). Killed while
/// the step is in Git's hook, and killed after the step brought Git's index up, both.
#[test]
fn the_commit_a_killed_publishing_leaves_is_nvs_own() {
  let dir = adopted("killed-own");
  ok(&dir, "echo x >> a.txt && $NV commit . first >/dev/null && echo b > b.txt && $NV mark . m1 >/dev/null");
  ok(&dir, "printf '#!/bin/sh\\n: > .git/hook-started\\nsleep 0.5\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  for (round, wait) in [(1, "sleep 2"), (2, "sleep 0.1")] {
    ok(
      &dir,
      &format!(
        "rm -f .git/hook-started; echo c{round} > c{round}.txt; $NV commit . second{round} >/dev/null 2>&1 & pid=$!; i=0; while [ ! -e .git/hook-started ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done; kill -9 $pid; wait $pid 2>/dev/null; {wait}; true"
      ),
    );
    // Whether the step is still in the hook or done, the next command finds the commit nv's.
    let said = ok(&dir, "$NV restore . m1 2>&1");
    assert!(said.contains("restored") && !said.contains("took in Git's commits"), "round {round}: {said}");
    assert_eq!(
      ok(&dir, "git log -1 --format=%s; cat b.txt; git status --porcelain | tr ' ' _ | tr '\\n' ' '"),
      format!("second{round}\nb\n{}", ["_D_c1.txt", "_D_c1.txt _D_c2.txt"][round - 1])
    );
    ok(&dir, "git checkout -q -- .");
  }
}

/// Dogfooding: a commit the ref already had, amended with Git, made `nv pending` list the whole
/// history as made here, back to the first commit, and a push tell of the workspace's own commit
/// as someone else's. What is not pushed ends where the history the ref had is met again.
#[test]
fn an_amended_commit_the_ref_had_leaves_the_history_before_it_pushed() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-amend-start");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(
    &dir,
    "git init -q -b main . && echo a > a.txt && git add -A && git commit -q -m one && echo b > b.txt && git add -A && git commit -q -m two",
  );
  ok(&dir, "$NV adopt .");
  assert_eq!(ok(&dir, "$NV pending . 2>/dev/null"), "nothing committed here that is not pushed");
  ok(&dir, "git commit -q --amend -m 'two, amended'");
  // `pending` only looks, and takes no move of Git's in (thirtieth round): a command that does, first.
  let pending = ok(&dir, "$NV reconcile . >/dev/null && $NV pending . 2>/dev/null");
  assert!(pending.contains("two, amended"), "{pending}");
  assert!(!pending.contains(" one "), "the commit both stand on is no commit made here: {pending}");
}

/// `[commit] each` beside Git: a state every condition passed on, and that is still what the
/// files are, is committed by Git (seventeenth round: it was never committed there, and
/// `nv checkpoint` said the files had moved on though nothing had changed).
#[test]
fn a_state_that_passed_is_committed_by_git_where_the_runner_commits_each() {
  let dir = adopted("each");
  ok(
    &dir,
    "printf '[checks.unit]\\nrun = \"true\"\\n\\n[commit]\\neach = true\\n' > nv.toml && git add nv.toml && git commit -qm conditions",
  );
  let said = ok(&dir, "echo four >> a.txt && $NV checkpoint .");
  assert!(said.contains("committed as"), "{said}");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "checkpoint: unit passed");
  assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "a.txt");
  assert_eq!(ok(&dir, "git status --short"), "", "Git's index is the commit");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv);
  // Nothing more to commit: said so, and nothing made.
  let again = ok(&dir, "$NV checkpoint .");
  assert!(again.contains("committed already"), "{again}");
  assert_eq!(ok(&dir, "git rev-parse HEAD"), git);
}

/// While nv's commit beside Git runs, Git's index is locked as it is during `git commit`: a
/// `git add` from elsewhere is refused there, as Git refuses it, and not taken and then lost
/// when the commit brings the index up to itself (seventeenth round: the staging was lost
/// without a word).
#[test]
fn git_s_index_is_locked_while_nv_commits_beside_it() {
  let dir = adopted("index-locked");
  ok(&dir, "echo b > b.txt && git add b.txt && git commit -qm b");
  ok(
    &dir,
    "printf '#!/bin/sh\\n( unset GIT_INDEX_FILE; git add b.txt ) 2> ../index-locked-err\\nexit 0\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  ok(&dir, "echo more >> a.txt && echo b2 >> b.txt && $NV record . a.txt && $NV commit . c1 --recorded >/dev/null");
  let err = std::fs::read_to_string(dir.parent().unwrap().join("index-locked-err")).unwrap_or_default();
  assert!(err.contains("index.lock"), "the add was refused as during `git commit`: {err}");
  assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "a.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "M b.txt", "nothing the user staged was taken and lost");
  assert!(!dir.join(".git/index.lock").exists());
}

/// A commit killed while it holds Git's index lock leaves it behind; the next nv command that
/// needs Git's index knows the lock for its own and takes it away, and one that is not nv's is
/// left alone and named.
#[test]
fn a_lock_on_git_s_index_left_by_a_killed_commit_is_taken_away_by_the_next() {
  let dir = adopted("index-lock-left");
  // The step killed: the commit that started it lets go of the lock once the step has ended
  // (round 18). Killed with it, the next command does.
  let _ = sh(&dir, "echo more >> a.txt && NV_DIE_AT=publish-step-index-written $NV commit . c1");
  assert!(!dir.join(".git/index.lock").exists(), "the commit let go of the lock its step left");
  ok(&dir, "printf 'held by nv while it publishes; no Git is writing this\\n' > .git/index.lock");
  ok(&dir, "echo again >> a.txt && $NV commit . c2 >/dev/null");
  assert!(!dir.join(".git/index.lock").exists());
  assert_eq!(ok(&dir, "git log --format=%s | head -2"), "c2\nc1");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
  // Git's own lock is Git's.
  ok(&dir, "touch .git/index.lock && echo third >> a.txt");
  let out = sh(&dir, "$NV commit . c3");
  assert!(!out.status.success() && text(&out).contains("index.lock"), "{}", text(&out));
  assert!(dir.join(".git/index.lock").exists());
}

/// What a commit killed after it copied Git's index leaves (the copy, and the lock on Git's index
/// it took) is gone after the next nv command that builds on where the workspace stands, not kept
/// until the next commit (seventeenth round, C6: `git add` was refused meanwhile, and the copy
/// stayed in `.nv`).
#[test]
fn what_a_killed_commit_left_goes_with_the_next_command() {
  let dir = adopted("copy-left");
  let out = sh(&dir, "echo more >> a.txt && NV_DIE_AT=publishing-copied $NV commit . c1");
  assert!(!out.status.success(), "{}", text(&out));
  assert_eq!(ok(&dir, "ls .nv | grep -c git-index-publishing || true"), "1", "the kill left the copy");
  assert!(dir.join(".git/index.lock").exists(), "the kill left the lock");
  ok(&dir, "$NV snapshot . >/dev/null");
  assert_eq!(ok(&dir, "ls .nv | grep -c git-index- || true"), "0");
  assert!(!dir.join(".git/index.lock").exists());
  ok(&dir, "git add a.txt && git commit -q -m by-git");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Thirty-second round: after `nv commit` was killed while it prepared, holding Git's index lock,
/// `nv check` said `nv reconcile` brings Git's index up to nv's commit, where no commit was made;
/// `nv status` said nothing of the lock, though Git refused every write until reconcile; and `nv
/// reconcile` took it away and said only "in step". Each says what is so, and what to run.
#[test]
fn what_a_killed_commit_left_is_said_as_it_is() {
  let dir = adopted("killed-commit-said");
  let out = sh(&dir, "echo more >> a.txt && NV_DIE_AT=publishing-copied $NV commit . c1");
  assert!(common::killed(&out), "{:?} {}", out.status, text(&out));
  assert!(dir.join(".git/index.lock").exists(), "the kill left the lock");
  let checked = text(&sh(&dir, "$NV check ."));
  assert!(checked.contains("index.lock") && checked.contains("nv reconcile"), "{checked}");
  assert!(checked.contains("no commit") && !checked.contains("up to nv's commit"), "{checked}");
  let looked = text(&sh(&dir, "$NV status ."));
  assert!(looked.contains("index.lock") && looked.contains("nv reconcile") && looked.contains("no commit"), "{looked}");
  assert!(dir.join(".git/index.lock").exists(), "a look takes nothing away");
  let reconciled = sh(&dir, "$NV reconcile .");
  assert!(reconciled.status.success(), "{}", text(&reconciled));
  assert!(text(&reconciled).contains("index.lock") && text(&reconciled).contains("removed"), "{}", text(&reconciled));
  assert!(!dir.join(".git/index.lock").exists());
  assert_eq!(ok(&dir, "$NV reconcile ."), "in step");
  assert_eq!(ok(&dir, "git log --format=%s; git status --porcelain"), "base\n M a.txt");
  // Killed after Git made its commit, and before the lock was let go of: that is said instead.
  ok(&dir, "git add a.txt && git commit -q -m made && printf 'held by nv while it publishes; no Git is writing this\\n' > .git/index.lock");
  ok(&dir, "echo \"$(git rev-parse HEAD~1) $(git rev-parse HEAD)\" > .nv/git-published");
  let checked = text(&sh(&dir, "$NV check ."));
  assert!(checked.contains("after Git made its commit") && !checked.contains("no commit"), "{checked}");
}

/// Thirty-second round, the random tester run on the fixes: a restore cut short (a SIGTERM),
/// then every snapshot, mark, commit and other restore refused until it was finished, while
/// `nv check` said only "in step". It says what is cut short, and what finishes it; and not
/// "in step" first, with exit 0, while nothing can be recorded (fifty-fifth round: read by its
/// first line, or its exit code, it said all was well).
#[test]
fn check_says_what_was_cut_short() {
  let dir = adopted("check-cut-short");
  let state = ok(&dir, "echo a2 > a.txt && $NV snapshot . | cut -d' ' -f1");
  ok(&dir, "echo a3 > a.txt");
  let out = sh(&dir, &format!("NV_DIE_AT=restore-noted $NV restore . {state}"));
  assert!(common::killed(&out), "{:?} {}", out.status, text(&out));
  let checked = sh(&dir, "$NV check .");
  assert_eq!(checked.status.code(), Some(1), "{}", text(&checked));
  let said = text(&checked);
  assert!(!said.contains("in step"), "{said}");
  assert!(said.starts_with("Git and nv are at the same commit, but a command was cut short here:\n"), "{said}");
  assert!(said.contains("cut short") && said.contains("finishes it"), "{said}");
  ok(&dir, &format!("$NV restore . {state} >/dev/null"));
  assert_eq!(ok(&dir, "$NV check ."), "in step");
}

/// A path a commit held back (its removal staged by the user with `git rm --cached`, its file
/// edited) stays reported: the next `--recorded` commit names it again, and once the user adds it
/// back, publishes it (seventeenth round: it said there was nothing to commit, and the way on it
/// had given published nothing).
#[test]
fn a_path_a_commit_held_back_is_still_reported_after_it() {
  let dir = adopted("held-back");
  ok(&dir, "echo b > b.txt && git add b.txt && git commit -qm b");
  ok(&dir, "git rm -q --cached a.txt && echo a2 >> a.txt && echo b2 >> b.txt && $NV record . a.txt b.txt");
  let first = sh(&dir, "$NV commit . c1 --recorded");
  assert!(first.status.success() && text(&first).contains("a.txt"), "{}", text(&first));
  let again = sh(&dir, "$NV commit . c2 --recorded");
  assert!(!again.status.success() && text(&again).contains("a.txt"), "{}", text(&again));
  ok(&dir, "git add a.txt && $NV commit . c3 --recorded >/dev/null");
  assert_eq!(ok(&dir, "git log -1 --format=%s; git show --name-only --format= HEAD"), "c3\na.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Git taking back a commit nv published (`git reset --soft HEAD~1`) leaves files that differ from
/// where Git now is: following that move hands their paths to the reported writes, and a commit
/// that trusts them publishes them (seventeenth round: it said there was nothing to commit).
#[test]
fn files_a_reset_of_git_s_left_different_are_reported_to_a_recorded_commit() {
  let dir = adopted("reset-soft");
  ok(&dir, "echo n > n.txt && echo more >> a.txt && $NV record . n.txt a.txt && $NV commit . c1 --recorded >/dev/null");
  ok(&dir, "git reset -q --soft HEAD~1");
  let out = ok(&dir, "$NV commit . c2 --recorded");
  assert!(!out.contains("nothing to commit"), "{out}");
  assert_eq!(ok(&dir, "git log --format=%s | head -1; git show --name-only --format= HEAD"), "c2\na.txt\nn.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Asking Git whether a filtered file is its commit's does not write Git's index: not from a look,
/// and not from a commit a hook refused (seventeenth round: `git diff HEAD` refreshed the index
/// and wrote it, though no lock was to be taken).
#[test]
fn asking_git_about_a_filtered_file_leaves_its_index_as_it_was() {
  let dir = adopted("filtered-look");
  ok(
    &dir,
    "git config filter.up.clean 'tr a-z A-Z' && git config filter.up.smudge cat && echo '*.f filter=up' > .gitattributes && echo E > e.f && git add -A && git commit -qm filtered",
  );
  ok(&dir, "echo lower > e.f && $NV commit . c1 >/dev/null && git status -s >/dev/null && sleep 1.1");
  ok(&dir, "cp e.f e.tmp && mv e.tmp e.f && cp .git/index ../filtered-i0 && $NV status . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "cmp .git/index ../filtered-i0 && echo same"), "same", "a look wrote Git's index");
  ok(&dir, "cp e.f e.tmp && mv e.tmp e.f && cp .git/index ../filtered-i1");
  ok(&dir, "printf '#!/bin/sh\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit && echo a2 >> a.txt");
  assert!(!sh(&dir, "$NV commit . c2").status.success());
  assert_eq!(ok(&dir, "cmp .git/index ../filtered-i1 && echo same"), "same", "a refused commit wrote Git's index");
}

/// Round 18: the step that makes nv's commit beside Git killed while Git ran a hook. Git went on
/// and made the commit; the command that started the step said it was made, and left Git's index
/// as it was before it, under Git's index lock, so that the user's next commit took nv's back.
/// Stopped by a signal Git heeds as well, it said Git did not make the commit, and gave no reason.
#[test]
#[cfg(target_os = "linux")]
fn a_commit_whose_step_was_killed_leaves_git_s_index_at_the_commit_and_unlocked() {
  for signal in ["KILL", "TERM"] {
    let dir = adopted(&format!("step-killed-{signal}"));
    // The hook stops the step (its parent's parent), then lets Git make the commit.
    ok(
      &dir,
      &format!(
        "printf '#!/bin/sh\\nkill -{signal} $(cut -d\" \" -f4 /proc/$PPID/stat)\\nsleep 0.3\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit"
      ),
    );
    let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent");
    assert!(!dir.join(".git/index.lock").exists(), "{signal}: the lock is let go of: {}", text(&out));
    match ok(&dir, "git log -1 --format=%s").as_str() {
      "agent" => {
        assert!(out.status.success(), "{signal}: {}", text(&out));
        assert_eq!(ok(&dir, "git status --porcelain"), "", "{signal}: Git's index is at the commit");
      }
      _ => {
        assert!(!out.status.success());
        assert!(text(&out).contains("stopped"), "{signal}: the reason is said: {}", text(&out));
        assert_eq!(ok(&dir, "git status --porcelain"), "M a.txt", "{signal}");
      }
    }
    ok(&dir, "rm .git/hooks/pre-commit && echo other > o && git add o && git commit -qm developer");
    assert!(ok(&dir, "git show HEAD:a.txt").contains("agent") || !ok(&dir, "git log --format=%s").contains("agent"));
  }
}

/// Round 18: a tracked file that became a directory, with something of the user's staged: nv
/// named the file to `git commit --only`, and Git, finding a directory there, refused it as a
/// repository with no commit. Git itself publishes it from the files under it.
#[test]
fn a_file_made_a_directory_is_published_beside_the_user_s_staging() {
  let dir = adopted("file-to-dir-staged");
  ok(&dir, "echo p > p && echo b > b && git add p b && git commit -qm files && echo more >> b && git add b");
  ok(&dir, "rm p && mkdir p && echo q > p/q && $NV commit . agent >/dev/null");
  // `b`, staged whole and as it is on disk, goes with the rest, as before.
  assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "M\tb\nD\tp\nA\tp/q");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Round 18: a file the user staged under a directory that is a file now, its only copy in Git's
/// index: committing the file would take it out of the index, as `git add` would. nv refuses and
/// names it, and so for a conflict Git has not settled there.
#[test]
fn a_file_staged_under_a_directory_made_a_file_is_not_dropped() {
  let dir = adopted("dir-to-file-staged");
  ok(&dir, "mkdir p && echo only > p/q && git add p/q && rm -r p && echo agent > p");
  let out = sh(&dir, "$NV commit . agent");
  assert!(!out.status.success() && text(&out).contains("p/q"), "{}", text(&out));
  assert_eq!(ok(&dir, "git ls-files -s p/q | cut -c1-6"), "100644");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "base");
}

/// Round 18: a cherry-pick of several commits that stopped, settled and committed by the user,
/// is still under way in Git (`.git/sequencer`) with no `CHERRY_PICK_HEAD`: nv published there,
/// and its commit landed inside the user's series.
#[test]
fn a_cherry_pick_of_several_still_under_way_is_left_to_git() {
  let dir = adopted("sequencer");
  ok(&dir, "git switch -q -c side && echo s1 > a.txt && git commit -qam s1 && echo s2 > d/x.txt && git commit -qam s2");
  ok(&dir, "git switch -q main && echo m1 > a.txt && git commit -qam m1 && $NV status . >/dev/null");
  let _ = sh(&dir, "git cherry-pick side~1 side");
  ok(&dir, "echo settled > a.txt && git add a.txt && GIT_EDITOR=true git commit -q");
  assert!(dir.join(".git/sequencer").exists());
  let out = sh(&dir, "echo agent > n && $NV commit . agent");
  assert!(!out.status.success() && text(&out).contains("cherry-pick"), "{}", text(&out));
  ok(&dir, "GIT_EDITOR=true git cherry-pick --continue");
  assert_eq!(ok(&dir, "git log --format=%s -3"), "s2\ns1\nm1");
}

/// Round 18: a commit beside Git killed with its step while Git ran a hook. Git went on and made
/// the commit after the next nv command had looked: that command took the step's end for the end
/// of the publishing, and the commit was taken in later as one Git made on its own, with Git's
/// index left before it. The Git a step started is waited for while it lives.
#[test]
#[cfg(target_os = "linux")]
fn the_git_a_killed_step_started_is_waited_for() {
  let dir = adopted("step-git-orphaned");
  // Once: the hook kills the step and the command that started it, and Git goes on.
  ok(
    &dir,
    "printf '#!/bin/sh\\nrm -f \"$0\"\\nstep=$(cut -d\" \" -f4 /proc/$PPID/stat)\\ncommand=$(cut -d\" \" -f4 /proc/$step/stat)\\nkill -KILL $command $step\\nsleep 0.5\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  let out = sh(&dir, "echo agent >> a.txt && echo new > n && $NV commit . agent");
  assert!(!out.status.success(), "{}", text(&out));
  ok(&dir, "$NV since . base >/dev/null || true");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "agent", "the commit came, and was waited for");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "Git's index is at the commit");
  assert!(!dir.join(".git/index.lock").exists());
  assert_eq!(ok(&dir, "$NV commit . more 2>&1 || true"), ok(&dir, "echo nothing to commit"));
}

/// Round 19: with something of the user's staged, the step let go of Git's index lock once Git had
/// moved the branch, and only then took it again to bring the index up to the commit. A
/// `git commit` in between committed the index from before nv's commit, undoing it. The lock is
/// held until the index is the commit's.
#[test]
fn git_s_index_stays_locked_until_it_is_brought_up_to_nv_s_commit() {
  let dir = adopted("index-up-locked");
  ok(&dir, "echo s > s && git add s && echo agent >> a.txt && echo n > n");
  let out = ok(
    &dir,
    "h0=$(git rev-parse HEAD)
     NV_PAUSE_AT=publish-step-index-up $NV commit . agent >/dev/null 2>&1 & nv=$!
     i=0; while [ \"$(git rev-parse HEAD)\" = \"$h0\" ] && [ $i -lt 1000 ]; do i=$((i+1)); sleep 0.01; done
     git commit -q --allow-empty -m developer 2>/dev/null; echo \"developer $?\"
     wait $nv; echo \"nv $?\"",
  );
  assert_eq!(out, "developer 128\nnv 0", "Git's commit was refused while the index was not yet the commit's");
  assert_eq!(ok(&dir, "git log --format=%s -2"), "agent\nbase");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
  assert!(!dir.join(".git/index.lock").exists());
  ok(&dir, "git commit -q --allow-empty -m developer");
  assert!(ok(&dir, "git show HEAD:a.txt").contains("agent"), "the developer's commit stands on nv's");
  assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "");
}

/// Round 19: a directory the user removed with Git and made a file, staged whole: nothing staged
/// is under the file, and the commit is made, as `git commit` makes it.
#[test]
fn a_directory_made_a_file_and_staged_whole_is_published() {
  let dir = adopted("dir-made-file-staged");
  ok(&dir, "git rm -q -r d && echo file > d && git add d && echo more >> a.txt && $NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "M\ta.txt\nA\td\nD\td/x.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Round 19: a file made a directory, and a file under it the user marked with `git add -N`: it
/// is not staged in part, and the commit is made.
#[test]
fn a_file_marked_to_be_added_under_a_file_made_a_directory_is_published() {
  let dir = adopted("ita-under-file-made-dir");
  ok(&dir, "echo p > p && git add p && git commit -qm p && rm p && mkdir p && echo z > p/z && git add -N p/z");
  ok(&dir, "$NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "D\tp\nA\tp/z");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Round 19: a file, a directory and a link swapped for one another, with something of the user's
/// staged: each was an error from Git, and nothing was published.
#[test]
fn files_directories_and_links_swapped_are_published_beside_the_user_s_staging() {
  for (name, swap, published) in [
    ("nested", "rm p && mkdir -p p/e && echo z > p/e/z", "M\ta.txt\nM\tb\nD\tp\nA\tp/e/z"),
    ("empty", "rm p && mkdir -p p/e", "M\ta.txt\nM\tb\nD\tp"),
    ("link", "mv d dd && ln -s dd d", "M\ta.txt\nM\tb\nA\td\nD\td/x.txt\nA\tdd/x.txt"),
  ] {
    let dir = adopted(&format!("swap-{name}"));
    ok(&dir, "echo p > p && echo b > b && git add p b && git commit -qm files && echo more >> b && git add b");
    ok(&dir, &format!("{swap} && echo agent >> a.txt && $NV commit . agent >/dev/null"));
    // `b`, staged whole and as it is on disk, goes with the rest (round 18).
    assert_eq!(ok(&dir, "git show --name-status --no-renames --format= HEAD"), published, "{name}");
    assert_eq!(ok(&dir, "git status --porcelain --untracked-files=no"), "", "{name}");
  }
  // The link swap staged by the user as well.
  let dir = adopted("swap-link-staged");
  ok(&dir, "mv d dd && ln -s dd d && git add -A && echo agent >> a.txt && $NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show --name-status --no-renames --format= HEAD"), "M\ta.txt\nA\td\nD\td/x.txt\nA\tdd/x.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Round 19: a file the user removed with Git, an empty directory in its place: its removal was
/// never published, and `nv status` named it while `nv commit` found nothing to commit.
#[test]
fn the_removal_of_a_file_made_an_empty_directory_is_published() {
  let dir = adopted("file-made-empty-dir");
  ok(&dir, "echo e > e && git add e && git commit -qm e && rm e && mkdir e && git add -A && echo agent >> a.txt");
  ok(&dir, "$NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "M\ta.txt\nD\te");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
  assert_eq!(ok(&dir, "$NV commit . again 2>&1"), "nothing to commit");
}

/// Round 19: a rename the user made with `git mv` to a name Git's rules leave out was published
/// as the removal of the old name alone, the content left staged under the new one.
#[test]
fn a_rename_to_a_name_the_rules_leave_out_is_published_whole() {
  let dir = adopted("mv-to-ignored");
  ok(&dir, "echo '*.log' > .gitignore && echo content > x && git add .gitignore x && git commit -qm x");
  ok(&dir, "git mv x x.log && echo agent >> a.txt && $NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show --name-status --no-renames --format= HEAD"), "M\ta.txt\nD\tx\nA\tx.log");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Round 20: a file the user marked with `git add -N` is tracked to `git commit -a`, which commits
/// it; `nv commit --tracked` left it out, and `snapshot --tracked` did not record it.
#[test]
fn a_file_marked_with_add_n_is_tracked_to_a_look_at_the_tracked_files() {
  let dir = adopted("tracked-ita");
  ok(&dir, "echo n1 > n1 && git add -N n1 && echo x >> a.txt && $NV commit . agent --tracked >/dev/null");
  assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "M\ta.txt\nA\tn1");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
  // Asked again with nothing staged since: the mark is in the index all the same.
  ok(&dir, "echo n2 > n2 && git add -N n2 && $NV snapshot . --tracked >/dev/null && echo n3 > n3 && git add -N n3");
  ok(&dir, "$NV commit . more --tracked >/dev/null");
  assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "A\tn2\nA\tn3");
}

/// Round 20: a `git stash pop` that left a file unmerged, with no merge or rebase stopped: Git
/// refuses to commit until it is settled, and so does nv, where it published the agent's other
/// change beside it.
#[test]
fn nothing_is_published_while_git_has_a_file_unmerged() {
  let dir = adopted("unmerged-by-stash");
  ok(&dir, "git rm -q d/x.txt && git stash -q && echo m >> d/x.txt && git commit -qam mod && (git stash pop >/dev/null 2>&1; true)");
  ok(&dir, "echo agent >> a.txt");
  let head = ok(&dir, "git rev-parse HEAD");
  let said = ok(&dir, "$NV commit . agent 2>&1; echo rc=$?");
  assert!(said.contains("not settled: d/x.txt") && said.contains("rc=2"), "{said}");
  assert_eq!(ok(&dir, "git rev-parse HEAD"), head);
  assert_eq!(ok(&dir, "git status --porcelain"), "M a.txt\nUD d/x.txt");
}

/// Round 20: HEAD moved while Git made nv's commit. A hook that moves HEAD before the commit
/// lands makes Git refuse it, and nv said it had made one, naming the commit HEAD was moved to;
/// one that moves HEAD after it lands left nv naming the other commit as its own.
#[test]
fn a_head_moved_while_git_commits_is_not_taken_for_nvs_commit() {
  let dir = adopted("head-moved-in-commit");
  ok(&dir, "echo m > m && git add m && git commit -qm m1");
  ok(
    &dir,
    "printf '#!/bin/sh\\n[ -f .git/do-reset ] && rm .git/do-reset && git reset -q --soft HEAD~1\\nexit 0\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  let base = ok(&dir, "git rev-parse HEAD~1");
  let said = ok(&dir, "echo agent >> a.txt && touch .git/do-reset && $NV commit . agent 2>&1; echo rc=$?");
  assert!(said.contains("cannot lock ref") && said.ends_with("rc=2"), "{said}");
  assert_eq!(ok(&dir, "git rev-parse HEAD"), base);
  assert_eq!(ok(&dir, "git status --porcelain"), "M a.txt\nA  m");
  // What nv recorded is published by the next commit, on where Git is now.
  ok(&dir, "$NV commit . again >/dev/null");
  assert_eq!(ok(&dir, "git rev-parse HEAD~1"), base);
  assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "M\ta.txt\nA\tm");
  assert_eq!(ok(&dir, "git status --porcelain"), "");

  // HEAD reset under the commit while nv prepares it, something of the user's staged (a hook of
  // nv's own `git add` stands in for a command in another terminal): Git commits on where HEAD is
  // then, and the commit is nv's all the same, with Git's index brought up to it (the user's next
  // `git commit` took the agent's change back).
  let dir = adopted("head-reset-under-commit");
  ok(&dir, "echo m > m && git add m && git commit -qm m1");
  ok(
    &dir,
    "printf '#!/bin/sh\\n[ -f .git/do-reset ] && rm .git/do-reset && git reset -q --soft HEAD~1\\nexit 0\\n' > .git/hooks/post-index-change && chmod +x .git/hooks/post-index-change",
  );
  ok(&dir, "echo st >> d/x.txt && git add d/x.txt && git show HEAD:d/x.txt > d/x.txt && echo agent >> a.txt && touch .git/do-reset");
  let said = ok(&dir, "$NV commit . agent");
  assert!(said.starts_with(&ok(&dir, "git rev-parse HEAD")), "{said}");
  assert_eq!(ok(&dir, "git show --name-status --format=%s HEAD"), "agent\n\nM\ta.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "MM d/x.txt\nA  m");
  ok(&dir, "git commit -qm 'staged by the user'");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "one\ntwo\nthree\nagent");

  let dir = adopted("head-moved-after-commit");
  ok(&dir, "git checkout -qb other && echo o > o && git add o && git commit -qm o1 && git checkout -q main");
  ok(
    &dir,
    "printf '#!/bin/sh\\n[ -f .git/do-reset ] && rm .git/do-reset && git reset -q --soft other\\nexit 0\\n' > .git/hooks/post-commit && chmod +x .git/hooks/post-commit",
  );
  let said = ok(&dir, "echo agent >> a.txt && touch .git/do-reset && $NV commit . agent");
  let made = ok(&dir, "git rev-parse 'HEAD@{1}'");
  assert_eq!(ok(&dir, "git log -1 --format=%s 'HEAD@{1}'"), "agent");
  assert!(said.starts_with(&made), "{said} is not {made}");
  // nv's commit is nv's, and the hook's move one of Git's to follow.
  let checked = sh(&dir, "$NV check .");
  assert!(text(&checked).contains("Git moved") || checked.status.success(), "{}", text(&checked));
  ok(&dir, "$NV reconcile . >/dev/null && $NV check .");
  // Where Git is now is followed, as any move of Git's own: against it, the files are what `git
  // commit -a` would commit.
  ok(&dir, "$NV commit . more >/dev/null");
  assert_eq!(ok(&dir, "git show --name-status --format= HEAD"), "M\ta.txt\nD\to");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Model of the commit beside Git (`formal/colocated`, `staged-locked`): what the user stages
/// after nv read what is staged and before it took Git's lock is the user's, not nv's to commit.
#[test]
fn what_is_staged_while_nv_prepares_is_left_to_the_user() {
  let dir = adopted("staged-while-preparing");
  ok(
    &dir,
    "echo agent >> a.txt && (NV_PAUSE_AT=snapshot-looked $NV commit . agent >/dev/null 2>&1 & sleep 1; echo y > d/x.txt; git add d/x.txt; echo x > d/x.txt; wait)",
  );
  assert_eq!(ok(&dir, "git show --name-only --format=%s HEAD"), "agent\n\na.txt");
  assert_eq!(ok(&dir, "git diff --cached --name-only"), "d/x.txt");
}

/// Model of the commit beside Git (`formal/colocated`, `follow-line`): a commit of the user's made
/// while nv prepared, and `nv commit` killed while its step made nv's commit on it. The next
/// command takes nv's commit in as the workspace's own, not as one Git made on its own.
#[test]
#[cfg(target_os = "linux")]
fn nvs_commit_made_on_the_users_is_taken_in_as_its_own_after_a_kill() {
  let dir = adopted("follow-line");
  ok(&dir, "printf '#!/bin/sh\\ntouch .git/hook-entered\\nsleep 2\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(
    &dir,
    "echo agent >> a.txt && here=$(pwd -P) && (NV_PAUSE_AT=snapshot-looked $NV commit . agent >/dev/null 2>&1 & nv=$!; sleep 1; \
     echo y > d/x.txt; git add d/x.txt; git commit -q --no-verify -m developer; \
     i=0; while [ ! -e .git/hook-entered ] && [ $i -lt 500 ]; do i=$((i+1)); sleep 0.01; done; kill -9 $nv; \
     while pgrep -f \"publish-step $here\" >/dev/null; do sleep 0.1; done)",
  );
  let said = ok(&dir, "$NV reconcile .");
  assert!(said.contains("an earlier `nv commit` made"), "{said}");
  assert_eq!(ok(&dir, "git log --format=%s -2"), "agent\ndeveloper");
}

/// `nv commit` killed while its step was in Git's pre-commit hook, and `nv reconcile` run at once:
/// it waits for the step, and says what came of it once it has, not what it was when it began (a
/// review of the thirty-second round's pull request: the lock was found held before the wait, and
/// reconcile said "no commit was made" of the commit the step went on to make).
#[test]
#[cfg(target_os = "linux")]
fn reconcile_says_what_a_step_it_waited_for_made() {
  let dir = adopted("reconcile-waits-then-says");
  ok(&dir, "printf '#!/bin/sh\\ntouch .git/hook-entered\\nsleep 2\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(
    &dir,
    "echo agent >> a.txt && here=$(pwd -P) && ($NV commit . agent >/dev/null 2>&1 & nv=$!; \
     i=0; while [ ! -e .git/hook-entered ] && [ $i -lt 500 ]; do i=$((i+1)); sleep 0.01; done; kill -9 $nv; true)",
  );
  assert!(dir.join(".git/index.lock").exists(), "the step holds Git's index while it commits");
  let said = ok(&dir, "$NV reconcile .");
  assert!(!said.contains("no commit was made"), "{said}");
  assert!(said.contains("an earlier `nv commit` made"), "{said}");
  assert_eq!(ok(&dir, "git log --format=%s -1; git status --porcelain"), "agent");
  // Not killed: reconcile waits for the workspace as every other command does, and finds the two
  // in step, rather than take in a commit the living `nv commit` is about to take in itself.
  ok(
    &dir,
    "echo more >> a.txt && here=$(pwd -P) && ($NV commit . more > ../reconcile-waits-committed 2>&1 & \
     i=0; while ! pgrep -f \"publish-step $here\" >/dev/null && [ $i -lt 500 ]; do i=$((i+1)); sleep 0.01; done; \
     $NV reconcile . > ../reconcile-waits-said 2>&1; wait)",
  );
  assert_eq!(ok(&dir, "cat ../reconcile-waits-said"), "in step");
  assert_eq!(ok(&dir, "git log --format=%s -2; git status --porcelain"), "more\nagent");
}

/// Model of the commit beside Git (`formal/colocated`, `wait-git-alive`): `nv commit` and its step
/// killed after the step started its Git and before that Git took the index nv built for it. The
/// next command waits for that Git, and does not remove the index from under it: it committed an
/// empty index, which removed every file.
#[test]
#[cfg(target_os = "linux")]
fn the_git_a_killed_step_started_is_waited_for_before_it_reads_its_index() {
  let dir = adopted("wait-git-alive");
  let slow = dir.parent().unwrap().join("slowgit-wait-git-alive.sh");
  // Another user's run may have left it.
  let _ = std::fs::remove_file(&slow);
  std::fs::write(&slow, "#!/bin/sh\ncase \"$*\" in *\" commit \"*) [ -n \"${GIT_INDEX_FILE:-}\" ] && sleep 3 ;; esac\nexec git \"$@\"\n")
    .unwrap();
  std::fs::set_permissions(&slow, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
  ok(
    &dir,
    &format!(
      "echo agent >> a.txt && here=$(pwd -P) && (NV_REAL_GIT={slow} $NV commit . agent >/dev/null 2>&1 & nv=$!; \
       i=0; while ! pgrep -f \"slowgit-wait-git-alive.sh -C .* commit\" >/dev/null && [ $i -lt 500 ]; do i=$((i+1)); sleep 0.01; done; \
       kill -9 $nv; pkill -9 -f \"publish-step $here\"; true)",
      slow = slow.display()
    ),
  );
  ok(&dir, "$NV reconcile . >/dev/null 2>&1; while pgrep -f \"slowgit-wait-git-alive.sh -C $(pwd -P)\" >/dev/null; do sleep 0.1; done");
  assert_eq!(ok(&dir, "git ls-tree --name-only HEAD"), "a.txt\nd");
}

/// The same, with the step killed after its Git started and before the step had noted it: the
/// next command did not know of that Git, removed the index from under it, and the Git committed
/// the empty index, which removed every file (a test of this file failed so, once in sixteen runs
/// under load, between Git's start and the note). The Git notes itself before it begins.
#[test]
#[cfg(target_os = "linux")]
fn the_git_a_step_killed_before_it_noted_it_is_waited_for() {
  let dir = adopted("wait-git-unnoted");
  let slow = dir.parent().unwrap().join("slowgit-wait-git-unnoted.sh");
  let _ = std::fs::remove_file(&slow);
  std::fs::write(&slow, "#!/bin/sh\ncase \"$*\" in *\" commit \"*) [ -n \"${GIT_INDEX_FILE:-}\" ] && sleep 3 ;; esac\nexec git \"$@\"\n")
    .unwrap();
  std::fs::set_permissions(&slow, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
  ok(
    &dir,
    &format!(
      "echo agent >> a.txt && NV_DIE_AT=step-git-unnoted NV_REAL_GIT={slow} $NV commit . agent >/dev/null 2>&1; true",
      slow = slow.display()
    ),
  );
  ok(&dir, "$NV reconcile . >/dev/null 2>&1; while pgrep -f \"slowgit-wait-git-unnoted.sh -C $(pwd -P)\" >/dev/null; do sleep 0.1; done");
  assert_eq!(ok(&dir, "git ls-tree --name-only HEAD"), "a.txt\nd");
}

/// Ninety-fourth round: the Git `nv commit` runs killed after it wrote HEAD's log and before it
/// moved the branch (Git writes the log first): the log names a commit no ref does. It was taken
/// for made, and Git's index brought up to it with HEAD where it was, so that the user's next
/// `git commit` took in what nv had recorded and nobody had staged. Git killed there by itself
/// leaves the index as the user had it.
#[test]
#[cfg(target_os = "linux")]
fn a_git_commit_killed_before_its_branch_moved_is_not_taken_for_made() {
  let dir = adopted("killed-before-ref");
  let wrap = dir.parent().unwrap().join("killgit-before-ref.sh");
  let _ = std::fs::remove_file(&wrap);
  // The commit is made, its branch put back where it was with Git's lock on it, as a Git killed
  // between its log and its branch leaves them, and the Git killed.
  std::fs::write(
    &wrap,
    "#!/bin/sh\ncase \"$*\" in *\" commit \"*) if [ -n \"${GIT_INDEX_FILE:-}\" ]; then \
     [ \"$1\" = -C ] && cd \"$2\"; was=$(git rev-parse HEAD); git \"$@\" >/dev/null 2>&1; \
     printf '%s\\n' \"$was\" > .git/refs/heads/main; : > .git/refs/heads/main.lock; kill -9 $$; fi ;; esac\nexec git \"$@\"\n",
  )
  .unwrap();
  std::fs::set_permissions(&wrap, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
  ok(&dir, "echo a2 >> a.txt && git add a.txt && echo b > b.txt && $NV snapshot . >/dev/null");
  let out = sh(&dir, &format!("NV_REAL_GIT={} $NV commit . nc", wrap.display()));
  assert!(!out.status.success(), "the commit was not made, and was said to be: {}", text(&out));
  ok(&dir, "rm -f .git/refs/heads/main.lock .git/HEAD.lock && ($NV status . >/dev/null 2>&1; $NV reconcile . >/dev/null 2>&1; true)");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "base");
  assert_eq!(ok(&dir, "git diff --cached --name-only"), "a.txt", "what nv recorded is staged in Git's index");
}

/// A restore cut short, and Git moved before it was finished: finishing it would put the state's
/// files over what Git committed meanwhile, and the next `nv commit` would publish the undoing of
/// it (twenty-second round). It is given up, as a fresh restore to that state is refused, and the
/// workspace goes on from where Git is.
#[test]
fn a_restore_cut_short_is_given_up_when_git_moved_before_it_was_finished() {
  // The developer commits the file the restore would write.
  let dir = adopted("restore-cut-git-moved");
  ok(&dir, "echo b1 > b.txt && git add b.txt && git commit -q -m b");
  let state = ok(&dir, "echo a2 > a.txt && $NV snapshot . | cut -d' ' -f1");
  ok(&dir, "echo a3 > a.txt");
  let out = sh(&dir, &format!("NV_DIE_AT=restore-noted $NV restore . {state}"));
  assert!(common::killed(&out), "{:?} {}", out.status, text(&out));
  ok(&dir, "echo \"developer's a\" > a.txt && git commit -q -am 'dev changes a'");
  let finished = sh(&dir, &format!("$NV restore . {state}"));
  assert_ne!(finished.status.code(), Some(0), "{}", text(&finished));
  assert!(text(&finished).contains("Git has moved"), "{}", text(&finished));
  assert_eq!(ok(&dir, "cat a.txt"), "developer's a", "nothing was written over Git's commit");
  // Nothing is left half done: the next commit is the agent's own, and undoes nothing.
  ok(&dir, "echo agent > c.txt");
  ok(&dir, "$NV commit . agent");
  assert_eq!(ok(&dir, "git show HEAD --format= --name-only"), "c.txt");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "developer's a");

  // The developer removes a file the restore had not got to: no file is left that Git and nv
  // disagree about, and `nv commit` is not stuck on it.
  let dir = adopted("restore-cut-git-rm");
  ok(&dir, "echo b1 > b.txt && git add b.txt && git commit -q -m b");
  let state = ok(&dir, "echo a2 > a.txt && $NV snapshot . | cut -d' ' -f1");
  ok(&dir, "echo a3 > a.txt");
  let out = sh(&dir, &format!("NV_DIE_AT=restore-noted $NV restore . {state}"));
  assert!(common::killed(&out), "{:?} {}", out.status, text(&out));
  ok(&dir, "git rm -q b.txt && git commit -q -m 'rm b'");
  let finished = sh(&dir, &format!("$NV restore . {state}"));
  assert_ne!(finished.status.code(), Some(0), "{}", text(&finished));
  assert!(!dir.join("b.txt").exists());
  ok(&dir, "echo agent > c.txt");
  ok(&dir, "$NV commit . agent");
  assert_eq!(ok(&dir, "git show HEAD --format= --name-only"), "a.txt\nc.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "");

  // The developer resets away the commit that added a file the state has: finished from the files
  // as they were when it began, the restore wrote nothing for it, and nv believed in a file Git had
  // removed; every `nv commit` then failed on it (twenty-sixth round).
  for point in ["restore-noted", "restore-written"] {
    let dir = adopted(&format!("restore-cut-git-reset-{point}"));
    ok(&dir, "echo x > x.txt && git add x.txt && git commit -q -m x");
    let state = ok(&dir, "echo a1 > a.txt && $NV snapshot . | cut -d' ' -f1");
    ok(&dir, "echo a2 > a.txt && echo c2 > c.txt && $NV snapshot . >/dev/null");
    let out = sh(&dir, &format!("NV_DIE_AT={point} $NV restore . {state}"));
    assert!(common::killed(&out), "{:?} {}", out.status, text(&out));
    ok(&dir, "git reset -q --hard HEAD~1");
    let finished = sh(&dir, &format!("$NV restore . {state}"));
    let said = text(&finished);
    if finished.status.code() == Some(0) {
      assert!(dir.join("x.txt").exists(), "{point}: restored, and the state's x.txt is not on disk: {said}");
    } else {
      assert!(said.contains("Git has moved"), "{point}: {said}");
    }
    ok(&dir, "echo agent > d.txt");
    let committed = sh(&dir, "$NV commit . agent");
    assert_eq!(committed.status.code(), Some(0), "{point}: {}", text(&committed));
    assert!(ok(&dir, "git show HEAD --format= --name-only").contains("d.txt"));
    assert_eq!(ok(&dir, "git status --porcelain"), "", "{point}");
  }
}

/// What the developer staged is not taken out of Git's index by `nv commit`, whichever way a path
/// went between file and directory (twenty-second round: a staged file where the agent made a
/// directory, and a staged file under a directory the agent removed, were both dropped, rc 0).
#[test]
fn a_commit_leaves_what_is_staged_where_a_path_went_between_file_and_directory() {
  for flag in ["", "--recorded", "--tracked"] {
    // Staged `d`, a file; the agent makes `d` a directory and publishes `d/e`.
    let dir = adopted(&format!("staged-file-made-dir{flag}"));
    ok(&dir, "echo \"developer's only copy\" > f && git add f && rm f && mkdir f && echo agent > f/e && $NV record . f/e f");
    let out = sh(&dir, &format!("$NV commit . agent {flag}"));
    assert_ne!(out.status.code(), Some(0), "{flag}: {}", text(&out));
    assert!(text(&out).contains('f'), "{}", text(&out));
    assert!(ok(&dir, "git ls-files -s f").ends_with("\tf"), "{flag}: the staged f is still staged");

    // A directory of the developer's, `a/k` staged in it, gone from disk; the agent's own change elsewhere.
    let dir = adopted(&format!("staged-under-removed{flag}"));
    ok(
      &dir,
      "rm a.txt && mkdir a.txt && echo 'staged, only copy' > a.txt/k && git add a.txt/k && rm -r a.txt && $NV record . a.txt a.txt/k",
    );
    ok(&dir, "echo x2 > d/x.txt && $NV record . d/x.txt");
    let out = sh(&dir, &format!("$NV commit . agent {flag}"));
    if out.status.code() == Some(0) {
      assert!(
        ok(&dir, "git ls-files -s a.txt/k").contains("a.txt/k"),
        "{flag}: committed, and the staged a.txt/k was dropped: {}",
        text(&out)
      );
    } else {
      assert!(text(&out).contains("a.txt/k"), "{flag}: {}", text(&out));
      assert!(ok(&dir, "git ls-files -s a.txt/k").contains("a.txt/k"), "{flag}");
    }
  }
}

/// A commit of the developer's that lands while `nv commit` waits on its hook is not taken for the
/// one `nv commit` made (twenty-second round: Git lets go of the index before its hook runs, the
/// developer's commit moved HEAD first, nv's Git failed to lock HEAD, and nv printed the
/// developer's commit as its own, exit 0, its change never committed).
#[test]
fn a_commit_of_someone_else_is_not_taken_for_the_one_nv_made() {
  let dir = adopted("not-my-commit");
  ok(&dir, "printf '#!/bin/sh\\nsleep ${HOOK_SLEEP:-0}\\nexit 0\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  let out = sh(
    &dir,
    "echo \"developer's change\" > a.txt && git add a.txt && (HOOK_SLEEP=2 git commit -q -m \"developer's commit\" &) ; sleep 0.5; \
     echo \"agent's change\" > d/x.txt && $NV record . d/x.txt && HOOK_SLEEP=3 $NV commit . \"agent's commit\" --recorded; echo rc=$?; sleep 3",
  );
  let said = text(&out);
  // An id nv names as its own, not one Git names in saying why it failed.
  let printed = said
    .lines()
    .filter(|line| !line.starts_with("fatal:"))
    .flat_map(str::split_whitespace)
    .find(|w| w.len() == 40 && w.bytes().all(|b| b.is_ascii_hexdigit()));
  if said.contains("rc=0") {
    let id = printed.unwrap_or_else(|| panic!("{said}"));
    assert_eq!(ok(&dir, &format!("git log -1 --format=%s {id}")), "agent's commit", "{said}");
    assert_eq!(ok(&dir, &format!("git show {id}:d/x.txt")), "agent's change");
  } else if let Some(id) = printed {
    assert_ne!(ok(&dir, &format!("git log -1 --format=%s {id}")), "developer's commit", "{said}");
  }
  // Whatever came of it, what nv says next stands on Git's commits, and the agent's change is
  // either committed or still to commit, never taken for committed.
  let status = ok(&dir, "git status --porcelain");
  let committed = ok(&dir, "git log --format=%s");
  assert!(committed.contains("agent's commit") || status.contains("d/x.txt"), "{committed}\n{status}\n{said}");
  ok(&dir, "$NV commit . 'agent again' >/dev/null 2>&1 || true");
  assert_eq!(ok(&dir, "git show HEAD:d/x.txt"), "agent's change");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "developer's change");
}

/// A `nv commit` killed while its hook ran, its commit finished by the step and then reset away
/// with `git reset --soft`: the next `nv commit`, refused by its hook, says so, and does not name
/// the earlier commit as the one it made (twenty-second round: it printed it, exit 0).
#[test]
fn a_refused_commit_does_not_name_an_earlier_one_reset_away() {
  let dir = adopted("refused-names-earlier");
  ok(&dir, "printf '#!/bin/sh\\ntouch .git/hook-began\\nsleep 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(&dir, "echo a2 > a.txt && $NV record . a.txt");
  // Killed while its hook runs (macOS has no `timeout`).
  let _ = sh(
    &dir,
    "$NV commit . first --recorded & pid=$!; n=0; until [ -e .git/hook-began ] || [ $n -gt 3000 ]; do n=$((n+1)); sleep 0.01; done; kill -9 $pid; sleep 2; rm -f .git/hook-began",
  );
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "first", "the step finished the commit");
  ok(&dir, "git reset -q --soft HEAD~1");
  ok(&dir, "printf '#!/bin/sh\\necho hook-refuses >&2; exit 1\\n' > .git/hooks/pre-commit");
  ok(&dir, "echo x2 > d/x.txt && $NV record . d/x.txt");
  let out = sh(&dir, "$NV commit . second --recorded");
  assert_ne!(out.status.code(), Some(0), "{}", text(&out));
  assert!(text(&out).contains("hook-refuses"), "{}", text(&out));
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "base");
}

/// Twenty-second round (beside Git): `.git/info/exclude` a link to a file of patterns several
/// repositories share. `nv adopt` replaced the link with a copy, and `--undo` left the copy:
/// the repository no longer followed the shared file. A link there is not written through nor
/// replaced: adopt says what to add where, and goes on once the file has it; undo leaves it.
#[test]
fn a_linked_exclude_file_is_never_replaced_or_written_through() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-linked-exclude");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(dir.join("repo")).unwrap();
  ok(&dir, "printf 'secret.env\\n' > shared-exclude");
  let repo = dir.join("repo");
  ok(
    &repo,
    "git init -q -b main . && echo a > a && git add a && git commit -q -m init && ln -sf ../../../shared-exclude .git/info/exclude",
  );
  let out = sh(&repo, "$NV adopt .");
  assert_ne!(out.status.code(), Some(0), "{}", text(&out));
  assert!(text(&out).contains("shared-exclude") && text(&out).contains(".nv/"), "{}", text(&out));
  assert!(!repo.join(".nv").exists(), "nothing written: {}", text(&out));
  assert!(std::fs::symlink_metadata(repo.join(".git/info/exclude")).unwrap().file_type().is_symlink());
  assert_eq!(std::fs::read_to_string(dir.join("shared-exclude")).unwrap(), "secret.env\n");
  // Once the shared file has the line, adopted, and taken out again, the link stays a link.
  ok(&dir, "echo .nv/ >> shared-exclude");
  ok(&repo, "$NV adopt . && echo TOKEN=x > secret.env && git add -A");
  assert_eq!(ok(&repo, "git diff --cached --name-only"), "");
  ok(&repo, "$NV adopt . --undo");
  assert!(std::fs::symlink_metadata(repo.join(".git/info/exclude")).unwrap().file_type().is_symlink());
  assert_eq!(std::fs::read_to_string(dir.join("shared-exclude")).unwrap(), "secret.env\n.nv/\n");
}

/// Twenty-third round: a file saved while `nv restore` runs (after it looked at the files, before
/// it wrote them) was written over and kept nowhere. What is there when the restore comes to write
/// over it is recorded first, as a state of its own.
#[test]
fn a_file_saved_while_a_restore_writes_is_kept_before_it_is_written_over() {
  let dir = adopted("restore-saved-meanwhile");
  ok(&dir, "$NV mark . m >/dev/null && echo agent > a.txt");
  ok(&dir, "(NV_PAUSE_AT=snapshot-looked $NV restore . m >/dev/null 2>&1 & sleep 1; echo DEVELOPER-EDIT > a.txt; wait)");
  assert_eq!(ok(&dir, "cat a.txt"), "one\ntwo\nthree");
  let ids = ok(&dir, "$NV log . | grep -oE '[0-9a-f]{64}' | sort -u");
  let kept = ids.lines().any(|id| {
    let co = dir.join(format!("../restore-saved-co-{}", &id[..8]));
    let _ = std::fs::remove_dir_all(&co);
    let found = sh(&dir, &format!("$NV checkout .nv/store {id} {} >/dev/null 2>&1", co.display())).status.success()
      && std::fs::read_to_string(co.join("a.txt")).is_ok_and(|text| text.contains("DEVELOPER-EDIT"));
    let _ = std::fs::remove_dir_all(&co);
    found
  });
  assert!(kept, "the edit made during the restore is in no state:\n{}", ok(&dir, "$NV log ."));
}

/// Twenty-third round: Git switched branch while `nv restore` looked at the files; the restore
/// then wrote the state's files over the other branch's checkout. It refuses, having written
/// nothing.
#[test]
fn a_restore_refuses_once_git_moved_while_it_looked() {
  let dir = adopted("restore-git-moved");
  ok(
    &dir,
    "git checkout -q -b feature && echo feature > a.txt && git commit -qam feature && git checkout -q main && $NV reconcile . >/dev/null",
  );
  ok(&dir, "$NV mark . m >/dev/null && echo agent > d/x.txt");
  let out =
    sh(&dir, "NV_PAUSE_AT=snapshot-looked $NV restore . m 2>&1 & nv=$!; sleep 1; git stash -q && git checkout -q feature; wait $nv");
  assert!(!out.status.success(), "{}", text(&out));
  assert!(text(&out).contains("Git moved"), "{}", text(&out));
  assert_eq!(ok(&dir, "git branch --show-current"), "feature");
  assert_eq!(ok(&dir, "cat a.txt"), "feature");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Sixty-eighth round: the user committed a file with Git while `nv restore` wrote the files
/// (after its last look at Git, before it put the state's files in place). The restore took Git's
/// commit in and left its own file over it, and the next `nv commit` published a revert of the
/// user's commit that nobody asked for. A file the restore wrote and Git's commit changed is put
/// back as Git's commit has it, and that is said.
#[test]
fn a_git_commit_made_while_a_restore_writes_is_not_reverted() {
  let dir = adopted("restore-window-git-commit");
  ok(&dir, "$NV mark . k0 >/dev/null && echo agent > a.txt && echo mine > d/x.txt");
  let out = sh(&dir, "NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; git commit -qm user -- d/x.txt; wait $nv");
  assert!(out.status.success(), "{}", text(&out));
  assert!(text(&out).contains("d/x.txt"), "the restore does not say what it put back:\n{}", text(&out));
  assert_eq!(ok(&dir, "git show HEAD:d/x.txt"), "mine");
  assert_eq!(ok(&dir, "cat d/x.txt"), "mine", "the user's commit is undone on disk:\n{}", text(&out));
  assert_eq!(ok(&dir, "cat a.txt"), "one\ntwo\nthree");
  ok(&dir, "$NV commit . after >/dev/null 2>&1; true");
  assert_eq!(ok(&dir, "git show HEAD:d/x.txt"), "mine", "the next commit reverted the user's:\n{}", ok(&dir, "git log --stat"));
}

/// Eighty-seventh round: Git stopped tracking a file and committed (`git rm --cached`) while
/// `nv restore` wrote. Git leaves the file on disk; nv put it back "as Git's commit has it" and
/// removed it. A file Git's commit and Git's index no longer have, which the two had where they
/// last agreed, is Git's to have removed: nv leaves what is on disk. Where Git removed it before
/// the restore wrote it (`git rm`), the restore does not write it back.
#[test]
fn a_file_git_stops_tracking_while_a_restore_writes_stays_on_disk() {
  for (n, op) in ["git rm -q --cached a.txt", "git rm -q -r --cached .", "git rm -q -f a.txt"].iter().enumerate() {
    let dir = adopted(&format!("restore-window-untrack-{n}"));
    ok(&dir, "$NV mark . k0 >/dev/null && echo agent > a.txt && $NV snapshot . >/dev/null");
    let out =
      sh(&dir, &format!("NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; {op} && git commit -qm untrack; wait $nv"));
    if op.contains("--cached") {
      assert!(dir.join("a.txt").exists(), "{op}: the file Git left is gone:\n{}", text(&out));
    } else {
      assert!(!dir.join("a.txt").exists(), "{op}: the file Git removed is back:\n{}", text(&out));
      ok(&dir, "$NV commit . after >/dev/null 2>&1; true");
      assert!(!sh(&dir, "git cat-file -e HEAD:a.txt").status.success(), "{op}: the next commit took Git's removal back");
    }
  }
}

/// Eighty-eighth round: a file Git never tracked, recorded by nv, was left unwritten by a restore
/// in whose window Git's index changed for something else (`git add` of another file, or only
/// `git status` refreshing it), and the restore said Git had stopped tracking it. A file Git did
/// not have when the restore began is no file Git stopped tracking.
#[test]
fn a_restore_writes_a_file_git_never_tracked_while_gits_index_changes() {
  for (n, op) in ["git add other", "git status --short >/dev/null"].iter().enumerate() {
    let dir = adopted(&format!("restore-window-never-tracked-{n}"));
    ok(&dir, "echo o > other && echo u1 > u && $NV mark . k0 >/dev/null && echo u2 > u && echo a2 > a.txt && $NV snapshot . >/dev/null");
    let out = sh(&dir, &format!("NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; {op}; wait $nv"));
    assert!(out.status.success(), "{op}: {}", text(&out));
    assert_eq!(ok(&dir, "cat u"), "u1", "{op}: {}", text(&out));
    assert!(!text(&out).contains("stopped tracking"), "{op}: {}", text(&out));
  }
}

/// Seventy-first round: the same, where what Git started in the restore's window brings a change
/// in and stops without moving HEAD (`merge --no-commit`, `merge --squash`). The restore noted what
/// it wrote, and the look that found Git and nv in step took the note away: once the user concluded
/// Git's merge, the next `nv commit` published the restore's file over it, a revert of the branch's
/// change. The note stays while Git is in the middle of something.
#[test]
fn a_git_merge_stopped_while_a_restore_writes_is_not_reverted() {
  for (n, op) in ["git merge -q --no-ff --no-commit side", "git merge -q --squash side"].iter().enumerate() {
    let dir = adopted(&format!("restore-window-git-merge-{n}"));
    ok(
      &dir,
      "git switch -qc side && echo side > d/x.txt && git commit -qam side && git switch -q main && echo m > m.txt && git add m.txt && git commit -qm main-m",
    );
    ok(
      &dir,
      "$NV status . >/dev/null 2>&1; $NV commit . >/dev/null 2>&1; echo kept > d/x.txt && $NV mark . k0 >/dev/null && git checkout -q -- d/x.txt",
    );
    let out = sh(&dir, &format!("NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; {op} >/dev/null 2>&1; wait $nv"));
    ok(&dir, "$NV status . >/dev/null 2>&1; git commit -q --no-edit -m merged");
    assert_eq!(ok(&dir, "git show HEAD:d/x.txt"), "side", "{op}: {}", text(&out));
    ok(&dir, "$NV commit . after >/dev/null 2>&1; true");
    assert_eq!(
      ok(&dir, "git show HEAD:d/x.txt"),
      "side",
      "{op}: the next commit reverted the branch's change:\n{}\n{}",
      text(&out),
      ok(&dir, "git log --stat -3")
    );
  }
}

/// Seventy-sixth round: what a writer saved over a file in the moment nv put it back as Git's
/// commit has it was kept as a state, and the state was named nowhere: the save was off the disk,
/// out of the commit, and nothing said where it was.
#[test]
fn a_save_made_as_a_file_is_put_back_as_gits_commit_has_it_is_kept_and_named() {
  let dir = adopted("restore-window-put-back-save");
  ok(
    &dir,
    "git switch -qc side && echo side > d/x.txt && git commit -qam side && git switch -q main && echo m > m.txt && git add m.txt && git commit -qm main-m",
  );
  ok(
    &dir,
    "$NV status . >/dev/null 2>&1; $NV commit . >/dev/null 2>&1; echo kept > d/x.txt && $NV mark . k0 >/dev/null && git checkout -q -- d/x.txt",
  );
  sh(
    &dir,
    "NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; git merge -q --no-ff --no-commit side >/dev/null 2>&1; wait $nv",
  );
  ok(&dir, "$NV status . >/dev/null 2>&1; git commit -q --no-edit -m merged");
  let out =
    sh(&dir, "NV_PAUSE_AT=place-put $NV commit . after 2>&1 & nv=$!; sleep 1; echo SAVED > d/.x.tmp && mv -f d/.x.tmp d/x.txt; wait $nv");
  let said = text(&out);
  if ok(&dir, "cat d/x.txt") == "SAVED" {
    return;
  }
  let state = said
    .split(|c: char| !c.is_ascii_hexdigit())
    .find(|word| word.len() == 64)
    .unwrap_or_else(|| panic!("the save is off the disk and no state is named:\n{said}"));
  assert_eq!(
    ok(
      &dir,
      &format!("rm -rf ../put-back-save && $NV checkout .nv/store {state} ../put-back-save >/dev/null && cat ../put-back-save/d/x.txt")
    ),
    "SAVED",
    "{said}"
  );
}

/// Seventy-second round: kept while Git's merge stays stopped, the note named the files the
/// restore wrote, and what a writer wrote over one of them since was put back as Git's commit has
/// it once the merge was concluded: the writer's edit, recorded or not, was off the disk and not
/// published. Only a file still as the restore wrote it is put back.
#[test]
fn a_later_edit_of_a_file_a_restore_wrote_in_a_merge_window_stays() {
  for (n, how) in ["$NV snapshot . >/dev/null", "true"].iter().enumerate() {
    let dir = adopted(&format!("restore-window-merge-later-{n}"));
    ok(
      &dir,
      "git switch -qc side && echo side > d/x.txt && git commit -qam side && git switch -q main && echo m > m.txt && git add m.txt && git commit -qm main-m",
    );
    ok(
      &dir,
      "$NV status . >/dev/null 2>&1; $NV commit . >/dev/null 2>&1; echo kept > d/x.txt && $NV mark . k0 >/dev/null && git checkout -q -- d/x.txt",
    );
    let out = sh(
      &dir,
      "NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; git merge -q --no-ff --no-commit side >/dev/null 2>&1; wait $nv",
    );
    ok(&dir, &format!("sleep 1; echo later > d/x.txt && {how} && git commit -q --no-edit -m merged"));
    let said = ok(&dir, "$NV commit . after 2>&1; true");
    assert_eq!(ok(&dir, "cat d/x.txt"), "later", "{how}: the writer's edit is gone from the disk:\n{}\n{said}", text(&out));
    assert_eq!(ok(&dir, "git show HEAD:d/x.txt"), "later", "{how}: {said}");
  }
}

/// Seventy-second round: in a restore's window Git ran a series of two (`git cherry-pick A B`,
/// `git am -3` of two patches) whose first step moved HEAD and whose second stopped on another
/// file, with the restore's file staged clean. The restore's end took the first step in and let
/// the note of what it wrote go: concluded, Git's commit had the series' version and the disk the
/// restore's, and the next `nv commit` published the restore's over it.
#[test]
fn a_series_of_git_s_stopped_in_a_restore_s_window_keeps_its_change_once_concluded() {
  for (n, (run, go_on)) in
    [("git cherry-pick side~1 side", "GIT_EDITOR=true git cherry-pick --continue"), ("git am -3 ../two-$N.patch", "git am --continue")]
      .iter()
      .enumerate()
  {
    let dir = adopted(&format!("restore-window-series-{n}"));
    let (run, go_on) = (run.replace("$N", &n.to_string()), go_on.to_string());
    ok(
      &dir,
      &format!(
        "git switch -qc side && echo nS > n.txt && git add n.txt && git commit -qm side-n && echo side > a.txt && echo xS > d/x.txt && git commit -qam side-ax && git format-patch -q -2 --stdout side > ../two-{n}.patch && git switch -q main && echo xM > d/x.txt && git commit -qam main-x"
      ),
    );
    ok(
      &dir,
      "$NV status . >/dev/null 2>&1; $NV commit . >/dev/null 2>&1; echo kept > a.txt && $NV mark . k0 >/dev/null && git checkout -q -- a.txt",
    );
    let out = sh(
      &dir,
      &format!(
        "sleep 1; git update-index -q --refresh; NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; {run} >/dev/null 2>&1; wait $nv"
      ),
    );
    ok(&dir, &format!("echo xR > d/x.txt && git add d/x.txt && {go_on} >/dev/null 2>&1"));
    assert_eq!(ok(&dir, "git show HEAD:a.txt"), "side", "{run}: Git's series did not conclude:\n{}", text(&out));
    let said = ok(&dir, "$NV commit . after 2>&1; true");
    assert_eq!(
      ok(&dir, "git show HEAD:a.txt"),
      "side",
      "{run}: the restore's file was published over the series' change:\n{}\n{said}",
      text(&out)
    );
    assert_eq!(ok(&dir, "git show HEAD:n.txt"), "nS", "{run}");
  }
}

/// Seventy-second round: a restore killed in the window of a cherry-pick or a merge of Git's, after
/// it wrote a file over the one Git's move had written and before it noted what it wrote. Given
/// up once Git had moved, its file stayed over Git's, and the next `nv commit` published a revert
/// of the change Git brought in, which neither order of the two gives.
#[test]
fn a_restore_killed_in_a_window_of_git_s_does_not_revert_what_git_brought_in() {
  for (n, (run, conclude)) in
    [("git cherry-pick side", "true"), ("git merge -q --no-ff --no-commit side", "git commit -q --no-edit")].iter().enumerate()
  {
    let dir = adopted(&format!("restore-killed-window-{n}"));
    ok(
      &dir,
      "git switch -qc side && echo side > a.txt && echo side > d/x.txt && git commit -qam side && git switch -q main && echo m > m.txt && git add m.txt && git commit -qm main-m",
    );
    ok(
      &dir,
      "$NV status . >/dev/null 2>&1; $NV commit . >/dev/null 2>&1; echo kept > a.txt && echo kept > d/x.txt && $NV mark . k0 >/dev/null && git checkout -q -- a.txt d/x.txt",
    );
    let out = sh(
      &dir,
      &format!(
        "sleep 1; git update-index -q --refresh; NV_PAUSE_AT=restore-placing NV_DIE_AT=restore-swapped $NV restore . k0 2>&1 & nv=$!; sleep 1; {run} >/dev/null 2>&1; wait $nv; true"
      ),
    );
    ok(&dir, conclude);
    let said = ok(&dir, "$NV commit . after 2>&1; true");
    assert_eq!(
      ok(&dir, "git show HEAD:a.txt; git show HEAD:d/x.txt"),
      "side\nside",
      "{run}: what Git brought in was reverted:\n{}\n{said}\n{}",
      text(&out),
      ok(&dir, "git log --stat -3")
    );
    assert_eq!(ok(&dir, "cat a.txt d/x.txt"), "side\nside", "{run}: {said}");
  }
}

/// Sixty-ninth round: the user uncommitted Git's last commit (`git reset [--soft] HEAD~1`, which
/// leaves the files alone) while `nv restore` wrote a state of that commit. The restore put its file
/// back "as Git's commit has it", which was the commit reset to: neither the restore nor the user had
/// written it, and the change the user meant to keep was gone from the files. A move back takes
/// nothing to put back.
#[test]
fn a_git_reset_back_made_while_a_restore_writes_keeps_what_the_restore_wrote() {
  for mode in ["--mixed", "--soft"] {
    let dir = adopted(&format!("restore-window-reset-back{mode}"));
    ok(&dir, "echo n2 > a.txt && $NV commit . c2 >/dev/null 2>&1 && git show HEAD:a.txt");
    ok(&dir, "$NV mark . k0 >/dev/null && echo edited > a.txt && sleep 1 && git update-index -q --refresh; true");
    let out =
      sh(&dir, &format!("NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; git reset -q {mode} HEAD~1; wait $nv"));
    assert!(out.status.success(), "{mode}: {}", text(&out));
    assert_eq!(ok(&dir, "cat a.txt"), "n2", "{mode}: the change kept by the reset is gone from the files:\n{}", text(&out));
    ok(&dir, "git add -A && git commit -qm redo");
    assert_eq!(ok(&dir, "git show HEAD:a.txt"), "n2", "{mode}");
  }
}

/// Sixty-eighth round, the same with `git commit -a` on a file system that keeps whole seconds:
/// a file the restore wrote in the tick its index was saved in had times in doubt, was taken for
/// one changed since, and was left as the restore wrote it over Git's commit. Its times changed
/// and its bytes not (here a `touch`), it is still what the restore wrote, and is put back.
#[test]
fn a_git_commit_of_every_file_made_while_a_restore_writes_is_not_reverted() {
  let dir = adopted("restore-window-git-commit-all");
  ok(&dir, "$NV mark . k0 >/dev/null && echo agent > a.txt && echo mine > d/x.txt");
  let out = sh(
    &dir,
    "NV_PAUSE_AT=restore-placing $NV restore . k0 2>&1 & nv=$!; sleep 1; git commit -qam user-all; sleep 2; touch -m -d @1700000000 a.txt; wait $nv",
  );
  assert!(out.status.success(), "{}", text(&out));
  assert_eq!(ok(&dir, "git show HEAD:a.txt; git show HEAD:d/x.txt"), "agent\nmine");
  assert_eq!(ok(&dir, "cat a.txt d/x.txt"), "agent\nmine", "the user's commit is undone on disk:\n{}", text(&out));
  ok(&dir, "$NV commit . after >/dev/null 2>&1; true");
  assert_eq!(ok(&dir, "git show HEAD:a.txt; git show HEAD:d/x.txt"), "agent\nmine", "{}", ok(&dir, "git log --stat"));
}

/// Twenty-third round: a file whose name reads as pathspec magic (`:!notes`) stopped every
/// `nv commit`, and one Git's rules read as magic (`:(top)secret` for `secret`) was left out
/// silently. Each is the file of that name, as `git add -A` takes it.
#[test]
fn a_file_named_like_pathspec_magic_is_a_file() {
  let dir = adopted("magic-names");
  ok(&dir, "printf 'secret\\n' > .gitignore && git add .gitignore && git commit -qm ignore && $NV reconcile . >/dev/null");
  ok(&dir, "echo agent >> a.txt && echo x > ':!notes' && echo data > ':(top)secret' && echo s > secret");
  ok(&dir, "$NV commit . 'agent work' >/dev/null");
  assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), ":!notes\n:(top)secret\na.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Twenty-third round: `nv commit . update` killed, with its step, while Git's pre-commit hook
/// ran; the developer then committed a file of their own under the same subject. nv took that
/// commit for its own, and a restore to a state from before it removed the developer's file. A
/// commit that changed none of the paths nv was committing is not nv's.
#[test]
#[cfg(target_os = "linux")]
fn a_users_commit_under_nvs_subject_is_not_taken_for_nvs() {
  let dir = adopted("same-subject");
  ok(&dir, "printf '#!/bin/sh\\nsleep 1.0731\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(&dir, "echo agent >> a.txt && $NV mark . before >/dev/null");
  ok(
    &dir,
    "setsid $NV commit . update >/dev/null 2>&1 & pid=$!; sleep 0.5; kill -9 -$pid; wait $pid 2>/dev/null; \
     pkill -9 -x -f 'sleep 1.0731'; while pgrep -f \"publish-step $(pwd -P)\" >/dev/null; do sleep 0.1; done; rm -f .git/hooks/pre-commit",
  );
  // The hook killed, Git made no commit: the developer's is the next.
  assert_eq!(ok(&dir, "git log --format=%s -1"), "base");
  ok(&dir, "echo dev > devfile && git add devfile && git commit -qm update");
  let _ = sh(&dir, "$NV restore . before");
  assert_eq!(ok(&dir, "cat devfile"), "dev", "the developer's committed file was removed");
  assert_eq!(ok(&dir, "git status --porcelain -- devfile"), "");
}

/// Twenty-fourth round: `nv commit` killed after it had moved to the commit Git made and before it
/// wrote down that the two agreed there; the developer then took the commit back with
/// `git reset --hard HEAD~1`. The next command took nv's head for a move from a server and moved
/// Git's branch forward again, over the reset, with the files as the reset left them. Git moved
/// last, and nv follows.
#[test]
fn a_commit_taken_back_with_git_after_a_killed_commit_stays_taken_back() {
  let dir = adopted("killed-commit-reset");
  let out = sh(&dir, "echo agent >> a.txt && NV_DIE_AT=publish-moved $NV commit . agent");
  assert!(!out.status.success(), "{}", text(&out));
  assert_eq!(ok(&dir, "git log --format=%s -1"), "agent");
  ok(&dir, "git reset -q --hard HEAD~1");
  ok(&dir, "$NV snapshot . >/dev/null");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "base", "nv moved Git over the developer's reset");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
  assert_eq!(ok(&dir, "git for-each-ref --format='%(refname)' refs/heads"), "refs/heads/main");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv);
}

/// A reviewer of the pull request: the follow after such a reset removed the note of what the
/// killed commit published before it wrote down what it was taking in. Killed between the two,
/// the next command took nv's head for nv's own move and brought Git forward over the reset.
#[test]
fn a_follow_killed_after_a_killed_commit_still_leaves_the_reset_standing() {
  let dir = adopted("killed-commit-reset-follow");
  let out = sh(&dir, "echo agent >> a.txt && NV_DIE_AT=publish-moved $NV commit . agent");
  assert!(!out.status.success(), "{}", text(&out));
  ok(&dir, "git reset -q --hard HEAD~1");
  let out = sh(&dir, "NV_DIE_AT=write-whole $NV reconcile .");
  assert!(!out.status.success(), "{}", text(&out));
  ok(&dir, "$NV snapshot . >/dev/null");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "base", "nv moved Git over the developer's reset");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv);
}

/// Twenty-fourth round: a command killed while it took in a `git reset --hard HEAD~1`, then a
/// `git checkout --detach HEAD~1`: the next command made a branch `nv-kept-<id>` in Git's
/// repository and spoke of a server, where there was none. What nv had came from Git, and Git
/// still has it.
#[test]
fn a_killed_follow_of_git_makes_no_branch_of_git_s() {
  let dir = adopted("killed-follow");
  ok(&dir, "echo a1 >> a.txt && git commit -qam c1 && echo a2 >> a.txt && git commit -qam c2 && $NV reconcile . >/dev/null");
  ok(&dir, "echo a3 >> a.txt && $NV commit . agent >/dev/null");
  ok(&dir, "git reset -q --hard HEAD~1");
  let out = sh(&dir, "NV_DIE_AT=follow-moved $NV snapshot .");
  assert!(!out.status.success(), "{}", text(&out));
  ok(&dir, "git checkout -q --detach HEAD~1");
  let said = ok(&dir, "$NV snapshot . 2>&1");
  assert!(!said.contains("server"), "{said}");
  assert_eq!(ok(&dir, "git for-each-ref --format='%(refname)' refs/heads"), "refs/heads/main");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "c1");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv);
}

/// Twenty-sixth round: a command killed while it took in a commit Git made, then the commit taken
/// back (`git reset HEAD~1`): the next command took nv's move for a server's and brought Git
/// forward again, over the reset, to the commit taken back. With `--hard` the files stayed as the
/// reset left them, and the next `nv commit` published a revert of the developer's commit.
#[test]
fn a_killed_follow_of_a_git_commit_does_not_undo_a_reset_after_it() {
  // With `--mixed` the developer's edit is still in the file, a change like any other.
  for (reset, committed) in [("--mixed", "a.txt\nb.txt"), ("--hard", "b.txt")] {
    let dir = adopted(&format!("killed-follow-reset{reset}"));
    ok(&dir, "echo a1 >> a.txt && git commit -qam c1");
    let out = sh(&dir, "echo b > b.txt && NV_DIE_AT=follow-moved $NV snapshot .");
    assert!(!out.status.success(), "{}", text(&out));
    ok(&dir, &format!("git reset -q {reset} HEAD~1"));
    let before = ok(&dir, "git rev-parse HEAD");
    let said = ok(&dir, "$NV mark . green 2>&1");
    assert!(!said.contains("brought along"), "{reset}: {said}");
    assert_eq!(ok(&dir, "git rev-parse HEAD"), before, "{reset}: {said}");
    let (git, nv) = heads(&dir);
    assert_eq!(git, nv, "{reset}");
    ok(&dir, "$NV commit . agent >/dev/null");
    assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), committed, "{reset}");
  }
}

/// Twenty-fourth round: `nv commit` interrupted (a Ctrl-C, `timeout -s INT`) while Git's
/// pre-commit hook ran went on and committed, or ended and left the commit to be made after it;
/// an interrupted `git commit` makes none. The signal is handed to Git through the step, and the
/// command ends by it.
#[test]
#[cfg(target_os = "linux")]
fn an_interrupted_commit_makes_no_commit() {
  let dir = adopted("interrupted-commit");
  // The signal comes once the hook is running (a reviewer of the pull request: after a fixed wait,
  // it could come before publishing began, and the test passed without testing anything).
  // And the hook does not end before the signal does it: it waits, bounded, and refuses the
  // commit if the signal never came (a reviewer: a hook that ended after a fixed wait let Git
  // commit when the signalling shell was slow, and the test failed for nothing).
  ok(
    &dir,
    "printf '#!/bin/sh\\necho $$ > .git/hook-running\\ni=0; while [ $i -lt 600 ]; do sleep 0.1; i=$((i+1)); done\\n: > .git/hook-not-stopped\\nexit 1\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  let out = sh(
    &dir,
    "echo agent >> a.txt; $NV commit . agent & pid=$!; for i in $(seq 1 100); do [ -e .git/hook-running ] && break; sleep 0.05; done; \
     [ -e .git/hook-running ] || echo 'the hook never ran'; kill -INT $pid; wait $pid; echo \"exit $?\"",
  );
  assert!(!text(&out).contains("the hook never ran"), "{}", text(&out));
  assert!(text(&out).contains("exit 130"), "{}", text(&out));
  // Whatever of it outlives the command has ended well before the hook would have: a step still
  // there is a failure, not a wait that ran out (a build of the twenty-fourth round left one
  // asleep for hours, waiting to be stopped by a signal it had handed to Git, and this passed).
  ok(
    &dir,
    "for i in $(seq 1 50); do pgrep -f \"publish-step $(pwd -P) \" >/dev/null || exit 0; sleep 0.1; done; echo 'the step outlived the command' >&2; exit 1",
  );
  ok(
    &dir,
    "for i in $(seq 1 50); do kill -0 $(cat .git/hook-running) 2>/dev/null || exit 0; sleep 0.1; done; echo 'the hook outlived the command' >&2; exit 1",
  );
  assert!(!dir.join(".git/hook-not-stopped").exists(), "the hook was not stopped with the command");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "base", "the interrupted commit was made");
  assert!(!dir.join(".git/index.lock").exists());
  assert_eq!(ok(&dir, "git status --porcelain"), "M a.txt");
  ok(&dir, "rm .git/hooks/pre-commit && $NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git log --format=%s -1"), "agent");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Twenty-fourth round: what Git's hooks print (a pre-commit hook's warning, a post-commit
/// hook's message) was shown only when the commit was refused. It is shown as `git commit`
/// shows it.
#[test]
fn what_git_s_hooks_say_is_shown() {
  let dir = adopted("hooks-said");
  ok(
    &dir,
    "printf '#!/bin/sh\\necho lint: one warning >&2\\n' > .git/hooks/pre-commit && printf '#!/bin/sh\\necho posted\\n' > .git/hooks/post-commit && chmod +x .git/hooks/*-commit",
  );
  let said = ok(&dir, "echo agent >> a.txt && $NV commit . agent 2>&1");
  assert!(said.contains("lint: one warning") && said.contains("posted"), "{said}");
}

/// Found by the twenty-fifth round (a random tester beside Git): a `git merge` begun while
/// `nv commit` published failed on the index nv held ("Unable to write index"), and left
/// `MERGE_HEAD` all the same. Git's commit, started by nv after it, read it, and made nv's commit a
/// merge of the other branch with none of that branch's changes: `git merge` said "Already up to
/// date" after, and nv said Git had made no commit. Git's own commit takes the index after it looks
/// for a merge, so a merge that fails on it is never one the commit concludes. nv looks again
/// under its locks, the moment before Git starts.
#[test]
fn a_merge_begun_while_nv_publishes_is_not_concluded_by_its_commit() {
  let dir = adopted("merge-begun");
  ok(
    &dir,
    "git switch -q -c side && echo s > s.txt && git add s.txt && git commit -qm side && git switch -q main && echo y > d/x.txt && git commit -qam two",
  );
  // What the merge leaves when it fails on the index nv holds, written while the step is about to
  // start (the race itself, a merge begun just before nv takes the index, is the reviewer's
  // `merge-swallowed.sh`: 9 runs in 10).
  let said = sh(
    &dir,
    "echo agent >> a.txt; NV_PAUSE_AT=publish-step-begun $NV commit . 'agent work' > ../merge-begun-nv 2>&1 & pid=$!; \
     for i in $(seq 1 100); do pgrep -f \"publish-step $(pwd -P) \" >/dev/null && break; sleep 0.05; done; \
     git rev-parse side > .git/MERGE_HEAD && echo \"Merge branch 'side'\" > .git/MERGE_MSG && : > .git/MERGE_MODE; \
     ls .git/MERGE_HEAD; wait $pid; echo \"nv exit $?\"; cat ../merge-begun-nv",
  );
  let said = String::from_utf8_lossy(&said.stdout).into_owned() + &String::from_utf8_lossy(&said.stderr);
  assert!(said.contains(".git/MERGE_HEAD"), "the merge left its state: {said}");
  // Refused by the step's own look, under its locks, not by the command's first (a reviewer of the
  // pull request: begun before that one, the merge tested nothing new).
  assert!(said.contains("nv exit 2") && said.contains("while nv was publishing"), "{said}");
  // No commit of nv's came of it, merge or not; the merge is Git's to conclude or abort.
  assert_eq!(ok(&dir, "git log --format=%s -1; git log -1 --format=%P | wc -w | tr -d ' '"), "two\n1", "{said}");
  assert_eq!(ok(&dir, "git log --all --format=%s | grep -c 'agent work'; true"), "0", "{said}");
  assert!(dir.join(".git/MERGE_HEAD").exists(), "the merge is left to Git: {said}");
}

/// Found by the twenty-fifth round (a random tester beside Git): `nv commit` stopped by SIGTERM a
/// few milliseconds in, after it had taken Git's index lock and before it had started anything,
/// ended as the signal ends a process that does not handle it, and left the lock: every Git
/// command that writes the index failed after it, as if another Git were running. Interrupted, it
/// lets go of what it took, as an interrupted `git commit` does.
#[test]
fn a_commit_stopped_while_it_holds_gits_index_lets_go_of_it() {
  for signal in ["TERM", "INT"] {
    let dir = adopted(&format!("lock-stopped-{signal}"));
    let said = text(&sh(
      &dir,
      &format!(
        "echo agent >> a.txt; NV_PAUSE_AT=index-held $NV commit . agent & pid=$!; \
         for i in $(seq 1 100); do [ -e .git/index.lock ] && break; sleep 0.02; done; [ -e .git/index.lock ] || echo 'never held'; \
         kill -{signal} $pid; wait $pid; echo \"exit $?\""
      ),
    ));
    // The lock was there to let go of before the signal came (a reviewer of the pull request).
    assert!(!said.contains("exit 0") && !said.contains("never held"), "{said}");
    assert!(!dir.join(".git/index.lock").exists(), "{signal}: {said}");
    assert_eq!(ok(&dir, "git add a.txt && git status --porcelain"), "M  a.txt", "{signal}: {said}");
  }
}

/// What a hook prints is shown as it prints it, as `git commit` shows it, not held back until Git
/// is done (twenty-fifth round: a hook that ran the tests showed nothing while they ran, and
/// nothing at all when the commit was interrupted).
#[test]
fn a_hook_is_heard_while_it_runs() {
  let dir = adopted("hook-heard");
  std::fs::write(
    dir.join(".git/hooks/pre-commit"),
    "#!/bin/sh\necho 'hook: running the tests'\ni=0; while [ ! -e go ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done\necho 'hook: done'\n",
  )
  .unwrap();
  ok(&dir, "chmod +x .git/hooks/pre-commit");
  let said = text(&sh(
    &dir,
    "echo agent >> a.txt; $NV commit . agent 2> said & pid=$!; i=0; until grep -q 'running the tests' said || [ $i -ge 200 ]; do sleep 0.05; i=$((i+1)); done; grep -q 'running the tests' said && echo heard || echo unheard; touch go; wait $pid; echo \"exit $?\"; cat said",
  ));
  assert!(said.starts_with("heard"), "{said}");
  assert!(said.contains("exit 0") && said.contains("hook: done"), "{said}");
  assert_eq!(said.matches("hook: running the tests").count(), 1, "said once: {said}");
}

/// A `GIT_REFLOG_ACTION` nv was started with (a `git pull` that runs it, a user's shell) is not
/// handed to the Git that makes nv's commit: Git wrote `<action>: <message>` in HEAD's log, nv did
/// not know the commit for its own, said none was made, and left the index staging the commit's
/// reversal (a reviewer of the pull request).
#[test]
fn a_reflog_action_nv_inherits_does_not_hide_its_commit() {
  for staged in [false, true] {
    let dir = adopted(&format!("reflog-action-{staged}"));
    if staged {
      ok(&dir, "echo user > u.txt && git add u.txt");
    }
    let said = ok(&dir, "echo agent >> a.txt && GIT_REFLOG_ACTION=pull $NV commit . agent");
    assert_eq!(ok(&dir, "git log -1 --format=%s"), "agent", "{staged}: {said}");
    assert_eq!(said.split_whitespace().next(), Some(ok(&dir, "git rev-parse HEAD").as_str()), "{staged}: {said}");
    // What the user staged goes into the commit with nv's, as with `git commit`; nothing is left
    // staged as the commit's reversal.
    assert_eq!(ok(&dir, "git status --porcelain"), "", "{staged}: {said}");
    assert!(!ok(&dir, "$NV status . 2>&1").contains("took in Git's commits"), "{staged}");
  }
}

/// A reviewer of the pull request: Git moved HEAD to nv's commit and then failed to write the index
/// (exit 128, "unable to write new index file"). The commit was made, and nv said none was and
/// left Git's index as it was before it, which the next `git commit` would take for a revert.
#[test]
fn a_commit_git_made_before_it_failed_is_nv_s() {
  let dir = adopted("commit-then-128");
  ok(
    &dir,
    r#"cat > .git/hooks/commit-msg <<'H'
#!/bin/sh
for f in "$(git rev-parse --show-toplevel)"/.nv/git-index-publishing.*; do
  case "$f" in *.lock) ;; *) rm -f "$f"; mkdir "$f";; esac
done
H
chmod +x .git/hooks/commit-msg"#,
  );
  let out = sh(&dir, "echo user > u.txt && git add u.txt && echo agent >> a.txt && $NV commit . agent");
  let said = text(&out);
  ok(&dir, "rm .git/hooks/commit-msg");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "agent", "{said}");
  assert!(!said.contains("no commit") && !said.contains("none was"), "{said}");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "{said}");
  ok(&dir, "$NV reconcile . >/dev/null");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "{said}");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv, "{said}");
}

/// A reviewer of the pull request, after the test above: a hook made a commit of its own on a
/// second index, under the subject nv gave, and then refused Git's. That commit is the one entry
/// in HEAD's log since, from where nv stood to HEAD, under nv's subject, as one Git made and then
/// failed after would be; it changed none of nv's paths, and is not taken for nv's.
#[test]
fn a_hook_s_own_commit_under_nv_s_subject_is_not_nv_s() {
  let dir = adopted("hook-same-subject");
  ok(
    &dir,
    r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
idx="$(git rev-parse --git-dir)/hook-index"
GIT_INDEX_FILE="$idx" git read-tree HEAD
GIT_INDEX_FILE="$idx" git -c core.hooksPath=/dev/null commit -q --allow-empty -m agent
rm -f "$idx"
exit 1
H
chmod +x .git/hooks/pre-commit"#,
  );
  let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent; echo \"exit $?\"");
  let said = text(&out);
  ok(&dir, "rm .git/hooks/pre-commit");
  assert!(!said.contains("exit 0"), "{said}");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "agent", "{said}");
  assert_eq!(ok(&dir, "git show --format= --name-only HEAD"), "", "the hook's commit is empty");
  // Git's index was not made nv's: nothing of a.txt is staged against the hook's commit.
  assert_eq!(ok(&dir, "git status --porcelain"), "M a.txt", "{said}");
  // And nv's change is still to be published: the next commit makes it.
  ok(&dir, "$NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show --format= --name-only HEAD"), "a.txt");
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// A reviewer of the pull request, after the test above: the hook's own commit changed one of nv's
/// paths, to bytes of its own, and then refused Git's. Git refused (exit 1, as a hook's refusal
/// always is); a commit Git made and then failed after is one it died after (exit 128).
#[test]
fn a_hook_s_own_commit_of_nv_s_path_under_nv_s_subject_is_not_nv_s() {
  let dir = adopted("hook-same-subject-path");
  ok(
    &dir,
    r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
idx="$(git rev-parse --git-dir)/hook-index"
GIT_INDEX_FILE="$idx" git read-tree HEAD
oid=$(echo 'hook change' | git hash-object -w --stdin)
GIT_INDEX_FILE="$idx" git update-index --cacheinfo "100644,$oid,a.txt"
GIT_INDEX_FILE="$idx" git -c core.hooksPath=/dev/null commit -q -m agent
rm -f "$idx"
exit 1
H
chmod +x .git/hooks/pre-commit"#,
  );
  let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent; echo \"exit $?\"");
  let said = text(&out);
  ok(&dir, "rm .git/hooks/pre-commit");
  assert!(!said.contains("exit 0"), "{said}");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "hook change", "{said}");
  // Git's index was not made nv's: it still has a.txt as it was before the hook's commit.
  assert_eq!(ok(&dir, "git status --porcelain"), "MM a.txt", "{said}");
  // As Git leaves it: the hook's commit stands, and the index has what was there before it.
  ok(&dir, "git reset -q -- a.txt && $NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), ok(&dir, "cat a.txt"));
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// A reviewer of the pull request, after the test above: the hook's own commit of nv's path, under
/// nv's subject, and then the hook let Git go on. Git found HEAD moved under it and failed (exit
/// 128, as it does when it cannot write the index after its commit). The one commit since is the
/// hook's, with bytes nv never gave Git: it is not nv's.
#[test]
fn a_hook_s_own_commit_that_made_git_fail_is_not_nv_s() {
  let dir = adopted("hook-same-subject-128");
  ok(
    &dir,
    r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
idx="$(git rev-parse --git-dir)/hook-index"
GIT_INDEX_FILE="$idx" git read-tree HEAD
oid=$(echo 'hook change' | git hash-object -w --stdin)
GIT_INDEX_FILE="$idx" git update-index --cacheinfo "100644,$oid,a.txt"
GIT_INDEX_FILE="$idx" git -c core.hooksPath=/dev/null commit -q -m agent
rm -f "$idx"
exit 0
H
chmod +x .git/hooks/pre-commit"#,
  );
  let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent; echo \"exit $?\"");
  let said = text(&out);
  ok(&dir, "rm .git/hooks/pre-commit");
  assert!(!said.contains("exit 0"), "{said}");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), "hook change", "{said}");
  // Git's index was not made nv's: it still has a.txt as it was before the hook's commit.
  assert_eq!(ok(&dir, "git status --porcelain"), "MM a.txt", "{said}");
  ok(&dir, "git reset -q -- a.txt && $NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:a.txt"), ok(&dir, "cat a.txt"));
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// A reviewer of the pull request, after the test above: the hook's own commit had nv's path as the
/// file is now, and a path of its own besides. A commit Git made and then failed after changed
/// nothing nv did not give it.
#[test]
fn a_hook_s_own_commit_of_nv_s_bytes_and_more_that_made_git_fail_is_not_nv_s() {
  let dir = adopted("hook-same-bytes-128");
  ok(
    &dir,
    r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
idx="$(git rev-parse --git-dir)/hook-index"
GIT_INDEX_FILE="$idx" git read-tree HEAD
GIT_INDEX_FILE="$idx" git add a.txt
oid=$(echo 'hook change' | git hash-object -w --stdin)
GIT_INDEX_FILE="$idx" git update-index --cacheinfo "100644,$oid,d/x.txt"
GIT_INDEX_FILE="$idx" git -c core.hooksPath=/dev/null commit -q -m agent
rm -f "$idx"
exit 0
H
chmod +x .git/hooks/pre-commit"#,
  );
  let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent; echo \"exit $?\"");
  let said = text(&out);
  ok(&dir, "rm .git/hooks/pre-commit");
  assert!(!said.contains("exit 0"), "{said}");
  assert_eq!(ok(&dir, "git show HEAD:d/x.txt"), "hook change", "{said}");
  // Git's index was not brought up to the hook's commit: it has d/x.txt as it was before it.
  assert_eq!(ok(&dir, "git show :d/x.txt"), "x", "{said}");
}

/// A reviewer of the pull request: a hook took nv's path out of the commit and staged its own, and
/// the publishing was killed once Git had moved HEAD. The next command told the commit from a
/// user's by the paths nv gave it, found none of them in it, and left Git's index from before the
/// commit: the user's next `git commit` would have taken the hook's change back.
#[test]
fn a_killed_commit_whose_hook_replaced_every_path_is_still_taken_in() {
  let dir = adopted("hook-replaces-killed");
  ok(
    &dir,
    r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
git reset -q HEAD -- a.txt
echo hook >> d/x.txt && git add d/x.txt
H
cat > .git/hooks/post-commit <<'H'
#!/bin/sh
step=$(ps -o ppid= -p $PPID | tr -d ' ')
cmd=$(ps -o ppid= -p $step | tr -d ' ')
kill -9 $cmd $step
H
chmod +x .git/hooks/*"#,
  );
  let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent");
  assert!(common::killed(&out), "{}", text(&out));
  ok(&dir, "rm -f .git/hooks/pre-commit .git/hooks/post-commit");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "agent");
  ok(&dir, "$NV reconcile . >/dev/null");
  // The hook's change is in the commit and in Git's index; nv's edit, which the hook took out, is
  // still on disk and nowhere else.
  assert_eq!(ok(&dir, "git status --porcelain"), "M a.txt");
}

/// A reviewer of the pull request: what nv had from a server was given to Git, and the branch that
/// names it could not be made (a hook refused it). The next command found the commit among Git's
/// objects, took it for Git's own, and made no branch: nothing named nv's commit any more.
#[test]
fn a_kept_commit_whose_branch_failed_is_kept_by_the_next_command() {
  let dir = adopted("kept-retry");
  ok(&dir, "echo m >> a.txt && git commit -qam M && $NV reconcile . >/dev/null");
  let m = ok(&dir, "sed -n 's/^base //p' .nv/workspace");
  let mg = ok(&dir, "git rev-parse HEAD");
  ok(&dir, "git reset -q --hard HEAD~1 && $NV reconcile . >/dev/null && git reflog expire --expire=now --all && git gc -q --prune=now");
  // What a sync to a server's M leaves: nv on M, its files on disk, the point on Git's commit.
  ok(&dir, &format!("perl -pi -e 's/^base .*/base {m}/; s/^head .*/head {m}/' .nv/workspace && echo m >> a.txt"));
  ok(&dir, "echo c > c.txt && git add c.txt && git commit -qm C");
  ok(
    &dir,
    r#"cat > .git/hooks/reference-transaction <<'H'
#!/bin/sh
[ "$1" = prepared ] || exit 0
while read old new ref; do case "$ref" in refs/heads/nv-kept-*) exit 1;; esac; done
exit 0
H
chmod +x .git/hooks/reference-transaction"#,
  );
  let out = sh(&dir, "$NV reconcile .");
  assert!(!out.status.success(), "{}", text(&out));
  ok(&dir, "rm .git/hooks/reference-transaction");
  let said = ok(&dir, "$NV reconcile . 2>&1");
  assert!(said.contains("nv-kept-"), "{said}");
  assert_eq!(ok(&dir, &format!("git rev-parse refs/heads/nv-kept-{}", &m[..8])), mg, "{said}");
}

/// A reviewer of the pull request: a signal between the start of the committing step and the
/// moment the command hands signals to it let go of Git's index lock at once, while the step went
/// on to commit under it; a `git add` meanwhile would have been lost when the index was brought up.
#[test]
fn a_signal_as_the_step_starts_leaves_git_s_index_locked_until_the_step_is_done() {
  let dir = adopted("signal-step-start");
  let lock = ok(
    &dir,
    "echo agent >> a.txt && (NV_PAUSE_AT=step-spawned $NV commit . agent >/dev/null 2>&1 & nv=$!; sleep 0.7; kill -TERM $nv; \
     sleep 0.5; if [ -e .git/index.lock ]; then echo held; else echo let-go; fi; wait $nv; true)",
  );
  assert_eq!(lock, "held", "Git's index lock was let go of while the step was starting");
  assert!(!dir.join(".git/index.lock").exists());
  ok(&dir, "$NV reconcile . >/dev/null");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv);
}

/// A reviewer of the pull request: a signal that came after the step began handing signals to
/// Git, and before Git was started, was handed to nothing, and Git then made the commit, where an
/// interrupted `git commit` makes none.
#[test]
fn a_signal_before_the_step_starts_git_stops_the_commit() {
  let dir = adopted("signal-before-git");
  let before = ok(&dir, "git rev-parse HEAD");
  let said = ok(
    &dir,
    "echo agent >> a.txt && (NV_PAUSE_AT=step-gentle $NV commit . agent > ../signal-before-git-said 2>&1 & nv=$!; sleep 0.7; \
     kill -TERM $nv; wait $nv; echo exit $?; cat ../signal-before-git-said)",
  );
  assert_eq!(ok(&dir, "git rev-parse HEAD"), before, "Git committed after the signal: {said}");
  assert!(!dir.join(".git/index.lock").exists(), "{said}");
  ok(&dir, "$NV reconcile . >/dev/null");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv);
  assert_eq!(ok(&dir, "git status --porcelain"), "M a.txt", "{said}");
}

/// A reviewer of the pull request: the refusal of a commit that would take a path staged where a
/// file became a directory out of Git's index was made before Git's rules left out what nv had
/// recorded under it; a path Git leaves out is not committed, and refused nothing.
#[test]
fn a_path_git_leaves_out_does_not_refuse_the_commit_for_what_is_staged_above_it() {
  let dir = adopted("under-ignored");
  ok(&dir, "mkdir q && echo e > q/e && $NV snapshot . >/dev/null");
  ok(&dir, "rm -r q && echo f > q && git add q && rm q && mkdir q && echo e > q/e && echo /q/e >> .git/info/exclude");
  let said = ok(&dir, "echo agent >> a.txt && $NV commit . agent 2>&1");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "agent", "{said}");
  assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "a.txt", "{said}");
}

/// Found by the twenty-eighth round (a random tester beside Git): a file the rules leave out that
/// Git tracks (`git add -f`), removed and written again, was taken for an ignored file nv did not
/// know: no state had it, and a restore to one taken while it was there did not give it back.
#[test]
fn a_tracked_file_the_rules_leave_out_written_again_is_in_the_state() {
  let dir = adopted("tracked-ignored-again");
  ok(&dir, "echo keep > f && echo f > .gitignore && git add .gitignore && git add -f f && git commit -qm f && $NV reconcile . >/dev/null");
  ok(&dir, "rm f && $NV snapshot . >/dev/null && echo 'precious work' > f && $NV mark . green >/dev/null");
  ok(&dir, "echo broken > f && $NV restore . green >/dev/null");
  assert_eq!(ok(&dir, "cat f"), "precious work");
  assert_eq!(ok(&dir, "git status --porcelain"), "M f");
}

/// Found by the twenty-eighth round: a new file a snapshot recorded, then left out by the rules
/// before it was committed, is a file Git does not track: `nv commit` said there was nothing to
/// commit, and `nv status` went on saying it was recorded and that `nv commit` published it. The
/// next look takes it out of the state, file and all left where it is. A restore to a state from
/// before a removal Git's index made of an ignored file is the same.
#[test]
fn a_new_file_the_rules_leave_out_before_it_is_committed_is_not_waiting_to_be() {
  let dir = adopted("new-then-ignored");
  ok(&dir, "echo new > new.txt && $NV snapshot . >/dev/null && echo new.txt >> .git/info/exclude");
  assert_eq!(ok(&dir, "$NV status . 2>&1 | grep -c 'not yet published' || true"), "0");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "");
  assert_eq!(ok(&dir, "cat new.txt"), "new");
  // Committed by Git all the same (`git add -f`), it is tracked, and stays in the state.
  ok(&dir, "echo kept > forced.txt && $NV snapshot . >/dev/null && echo forced.txt >> .git/info/exclude && git add -f forced.txt");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "A forced.txt");
  // A restore to a state from before Git's index let go of an ignored file it had.
  let dir = adopted("restored-then-ignored");
  ok(&dir, "echo f2 > f2 && echo f2 >> .git/info/exclude && git add -f f2 && git commit -qm f2 && $NV reconcile . >/dev/null");
  ok(&dir, "echo edited > f2 && $NV mark . had >/dev/null && git rm -q --cached f2 && $NV commit . untrack >/dev/null");
  ok(&dir, "$NV restore . had >/dev/null");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "");
  assert_eq!(ok(&dir, "cat f2"), "edited");
}

/// A review of the pull request: a command that only looks leaves a torn end of the store as it
/// found it, and so keeps what it worked out to itself. Following Git's commits there, it saved
/// where the workspace stands and where it last agreed with Git, naming commits whose objects it
/// then dropped (a few commits); or, with enough of them, the store's index named objects the
/// segment never had (over 512). Either way the next command could not read the store. A look
/// that cannot write what it follows leaves it to be followed again.
#[test]
fn following_git_while_only_looking_at_a_torn_store_leaves_it_readable() {
  for (name, commits) in [("follow-torn-few", 1), ("follow-torn-many", 200)] {
    let dir = adopted(name);
    ok(&dir, &format!("for i in $(seq 1 {commits}); do echo $i > f$i.txt; git add f$i.txt; git commit -q -m c$i; done"));
    let seg = dir.join(".nv/store/objects.seg");
    let mut torn = std::fs::read(&seg).unwrap();
    torn.extend_from_slice(b"TORN");
    std::fs::write(&seg, &torn).unwrap();
    let out = sh(&dir, "$NV pending .");
    assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
    assert!(std::fs::read(&seg).unwrap() == torn, "{name}: a look changed the store's segment");
    // Readable as it is, by a look and by a command that records (which cuts the torn end), and
    // whole once that is done.
    let out = sh(&dir, "$NV pending .");
    assert!(out.status.success(), "{name}, looked at again: {}", String::from_utf8_lossy(&out.stderr));
    ok(&dir, "echo more > a.txt && $NV snapshot . >/dev/null && $NV verify .nv/store >/dev/null");
    assert_eq!(ok(&dir, "$NV git log --format=%s -1"), format!("c{commits}"), "{name}");
  }
}

/// Twenty-ninth round (a random tester beside Git): a developer's `git commit` lets go of Git's
/// index lock before its pre-commit hook runs, and lands once nv's step has looked at HEAD's log
/// and before its Git reads HEAD: nv's commit goes on top of the developer's. nv took the first
/// commit HEAD's log had since for its own, printed the developer's id, and brought Git's index
/// up to that commit: nv's change was left staged as taken back (`MM`), for the developer's next
/// commit to take out again. The commit Git says it made is nv's.
#[test]
fn a_developer_s_commit_landing_as_nv_s_starts_is_not_taken_for_nv_s() {
  let dir = adopted("dev-commit-lands");
  ok(
    &dir,
    r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
[ -n "$DEV" ] || exit 0
touch .git/dev-waiting
while [ ! -f .git/dev-go ]; do sleep 0.02; done
H
chmod +x .git/hooks/pre-commit"#,
  );
  let said = ok(
    &dir,
    r#"echo dev > d/x.txt && git add d/x.txt
(DEV=1 git commit -q -m developer) & dev=$!
while [ ! -f .git/dev-waiting ]; do sleep 0.01; done
echo agent >> a.txt
(NV_PAUSE_AT=step-gentle $NV commit . agent > .git/nv-said 2>&1) & nv=$!
while [ ! -f .nv/git-publishing ]; do sleep 0.01; done
sleep 0.5; touch .git/dev-go
wait $dev; wait $nv; cat .git/nv-said"#,
  );
  assert_eq!(ok(&dir, "git log --format=%s -3"), "agent\ndeveloper\nbase", "{said}");
  let head = ok(&dir, "git rev-parse HEAD");
  assert!(said.starts_with(&head), "nv printed another commit than its own ({head}): {said}");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "{said}");
  ok(&dir, "$NV reconcile . >/dev/null");
  let (git, nv) = heads(&dir);
  assert_eq!(git, nv, "{said}");
}

/// Twenty-ninth round: a post-commit hook that stages a file and commits it, while the user has
/// something staged and nv commits its paths alone. The hook's `git add` went into the index nv
/// built for Git, which nv then dropped: Git's index lacked the hook's file (`D  hk`, `?? hk`),
/// and the next `git commit` removed it. Git alone leaves the index as the hook left it.
#[test]
fn a_post_commit_hook_s_commit_stays_in_git_s_index_beside_the_user_s_staging() {
  let dir = adopted("post-commit-hook-commits");
  ok(
    &dir,
    r#"cat > .git/hooks/post-commit <<'H'
#!/bin/sh
[ -n "$HK" ] && exit 0
echo stamp > hk && git add hk && HK=1 git commit -q --no-verify -m stamp
H
chmod +x .git/hooks/post-commit"#,
  );
  let said = ok(&dir, "echo st > s && git add s && echo agent >> a.txt && $NV commit . agent 2>&1");
  assert_eq!(ok(&dir, "git log --format=%s -3"), "stamp\nagent\nbase", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "{said}");
}

/// Twenty-ninth round: a post-commit hook that amends the commit, where a pre-commit hook added to
/// a file the commit takes. Git's index was brought up to nv's commit, which the amend left
/// behind, and not left as Git leaves it: what the pre-commit hook added was staged, which nobody
/// staged. The same in a directory Git has alone, as Git leaves it.
#[test]
fn a_post_commit_amend_leaves_git_s_index_as_git_leaves_it() {
  let hooks = r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
[ -n "$HK" ] && exit 0
echo "added by pre-commit" >> a.txt && git add a.txt
H
cat > .git/hooks/post-commit <<'H'
#!/bin/sh
[ -n "$HK" ] && exit 0
HK=1 git commit -q --amend --no-verify -m "$(git log -1 --format=%s) amended"
H
chmod +x .git/hooks/pre-commit .git/hooks/post-commit"#;
  let alone = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-post-commit-amend-alone");
  let _ = std::fs::remove_dir_all(&alone);
  std::fs::create_dir_all(&alone).unwrap();
  ok(&alone, "git init -q -b main . && printf 'one\\ntwo\\nthree\\n' > a.txt && echo 1 > s && git add -A && git commit -q -m base");
  ok(&alone, hooks);
  ok(&alone, "echo st > s && git add s && echo agent >> a.txt && git commit -q -m agent -- a.txt s");
  let dir = adopted("post-commit-amend");
  ok(&dir, "echo 1 > s && git add s && git commit -q -m s && $NV reconcile . >/dev/null");
  ok(&dir, hooks);
  let said = ok(&dir, "echo st > s && git add s && echo agent >> a.txt && $NV commit . agent 2>&1");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "agent amended", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain"), ok(&alone, "git status --porcelain"), "{said}");
  assert_eq!(ok(&dir, "git rev-parse :a.txt"), ok(&dir, "git rev-parse HEAD:a.txt"), "{said}");
}

/// Twenty-ninth round: a pre-commit hook that makes a commit of its own inherits the index nv
/// built for Git, and commits nv's change; Git's commit then finds nothing to commit. nv said
/// "nothing to commit" and left Git's index from before (`MM`): the next `git commit` took nv's
/// change back. A commit of nothing but nv's paths, as the files are, is the commit nv meant,
/// whoever made it: Git's index is brought up to it, and nv names it.
#[test]
fn a_pre_commit_hook_s_commit_of_nv_s_change_is_nv_s() {
  let dir = adopted("pre-commit-hook-commits-nvs");
  ok(
    &dir,
    r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
[ -n "$HK" ] && exit 0
HK=1 git commit -q --no-verify --allow-empty -m "hook own"
H
chmod +x .git/hooks/pre-commit"#,
  );
  let said = ok(&dir, "echo agent >> a.txt && $NV commit . agent 2>&1");
  ok(&dir, "rm .git/hooks/pre-commit");
  assert_eq!(ok(&dir, "git log --format=%s -2"), "hook own\nbase", "{said}");
  // Git's own word is shown as it said it (it found nothing left to commit), and then the commit.
  assert!(said.lines().last().unwrap_or_default().starts_with(&ok(&dir, "git rev-parse HEAD")), "{said}");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "{said}");
  assert_eq!(ok(&dir, "$NV check ."), "in step", "{said}");
  ok(&dir, "echo dev >> d/x.txt && git add d/x.txt && git commit -q -m dev");
  assert!(ok(&dir, "git show HEAD:a.txt").contains("agent"), "the developer's commit took nv's change back");
}

/// The pre-commit hook of the twenty-ninth round's reviewer: a commit of its own, of a file of its
/// own, on an index of its own; Git's commit for nv then fails (HEAD moved under it).
const HOOK_S_OWN_COMMIT: &str = r#"cat > .git/hooks/pre-commit <<'H'
#!/bin/sh
[ -n "$HK" ] && exit 0
mkdir -p hk && echo "made by the hook" > hk/o
( export GIT_INDEX_FILE="$PWD/.git/hk-index" HK=1; git read-tree HEAD && git add hk/o && git commit -q --no-verify -m "hook's own" )
rm -f .git/hk-index
step=$(ps -o ppid= -p $PPID | tr -d ' ')
cmd=$(ps -o ppid= -p $step | tr -d ' ')
SIGNAL
H
chmod +x .git/hooks/pre-commit"#;

/// Twenty-ninth round: `nv commit` killed (its process group: its step lives on) while a hook
/// made a commit of its own and Git's commit then failed. Git's complaint went to the command
/// that was gone, and killed Git; the step took the first commit since for the one its Git had
/// made, and the next command took the hook's commit in as the workspace's own: a restore to a
/// state from before it was let through, and undid the hook's commit.
#[test]
fn a_hook_s_own_commit_when_nv_commit_was_killed_is_not_nv_s() {
  let dir = adopted("hook-commit-command-killed");
  ok(&dir, &HOOK_S_OWN_COMMIT.replace("SIGNAL", "kill -9 $cmd; sleep 0.3"));
  let state = ok(&dir, "echo agent >> a.txt && $NV snapshot . | cut -d' ' -f1");
  let out = sh(&dir, "$NV commit . agent");
  assert!(common::killed(&out), "{}", text(&out));
  let said = ok(&dir, "$NV reconcile . 2>&1");
  ok(&dir, "rm .git/hooks/pre-commit");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "hook's own", "{said}");
  assert!(!said.contains("earlier `nv commit`"), "{said}");
  let restored = sh(&dir, &format!("$NV restore . {state}"));
  assert!(!restored.status.success(), "{}", text(&restored));
  assert!(text(&restored).contains("from before Git moved"), "{}", text(&restored));
  assert!(dir.join("hk/o").exists());
}

/// Twenty-ninth round: the same hook, and `nv commit` interrupted (a Ctrl-C) while it ran. Git,
/// interrupted, said nothing; the step took the hook's commit for its Git's, and brought Git's
/// index up to it for nv's paths: the user's staging of a new file and of a removal was gone.
#[test]
fn a_hook_s_own_commit_when_nv_commit_was_interrupted_leaves_the_user_s_staging() {
  let dir = adopted("hook-commit-interrupted");
  ok(&dir, &HOOK_S_OWN_COMMIT.replace("SIGNAL", "kill -INT $cmd; sleep 2"));
  ok(&dir, "echo n > new && git add new && git rm -q d/x.txt");
  let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent");
  assert!(!out.status.success(), "{}", text(&out));
  let said = ok(&dir, "$NV reconcile . 2>&1");
  ok(&dir, "rm .git/hooks/pre-commit");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "hook's own", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain -- new d a.txt"), "M a.txt\nD  d/x.txt\nA  new", "{said}");
}

/// Twenty-ninth round: a post-commit hook stages a file and commits it, and kills `nv commit` and
/// its step. The next command found the commit and brought Git's index up to it alone: what the
/// hook staged and committed after it, which went into the index nv built for Git, was not in
/// Git's index (`D  hk`), and the next `git commit` removed it. The index Git wrote after its
/// commit, with what hooks did to it since, takes the place of Git's.
#[test]
fn a_killed_commit_leaves_what_a_post_commit_hook_staged() {
  let dir = adopted("post-commit-hook-killed");
  ok(
    &dir,
    r#"cat > .git/hooks/post-commit <<'H'
#!/bin/sh
[ -n "$HK" ] && exit 0
echo stamp > hk && git add hk && HK=1 git commit -q --no-verify -m stamp
step=$(ps -o ppid= -p $PPID | tr -d ' ')
cmd=$(ps -o ppid= -p $step | tr -d ' ')
kill -9 $cmd $step
H
chmod +x .git/hooks/post-commit"#,
  );
  let out = sh(&dir, "echo agent >> a.txt && $NV commit . agent");
  assert!(common::killed(&out), "{}", text(&out));
  ok(&dir, "rm .git/hooks/post-commit");
  let said = ok(&dir, "$NV reconcile . 2>&1");
  assert_eq!(ok(&dir, "git log --format=%s -3"), "stamp\nagent\nbase", "{said}");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "{said}");
}

/// Thirtieth round: a post-commit hook that commits in another repository (`cd ../mirror && git
/// add m && git commit`) ran with the index nv's commit was made from as its `GIT_INDEX_FILE`,
/// staged the other repository's file in it, and nv made that index Git's: `git fsck` named a
/// blob the repository did not have, and the next `git commit` failed. What a hook stages that the
/// repository has is kept, as after Git's own commit.
#[test]
fn a_hook_that_stages_in_another_repository_leaves_gits_index_whole() {
  let dir = adopted("hook-other-repo");
  let mirror = dir.parent().unwrap().join("colocated-hook-other-repo-mirror");
  let _ = std::fs::remove_dir_all(&mirror);
  std::fs::create_dir_all(&mirror).unwrap();
  ok(&mirror, "git init -q -b main . && echo m0 > m && git add m && git commit -qm m0");
  std::fs::write(
    dir.join(".git/hooks/post-commit"),
    format!(
      "#!/bin/sh\necho built > built.txt && git add built.txt\n(cd {} && date +%N > m && git add m && git commit -qm sync) >/dev/null 2>&1\nexit 0\n",
      mirror.display()
    ),
  )
  .unwrap();
  ok(&dir, "chmod +x .git/hooks/post-commit && echo agent >> a.txt && $NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git ls-files -s m; git fsck 2>&1 | grep -c missing || true"), "0");
  assert_eq!(ok(&dir, "git status --porcelain"), "A  built.txt", "what the hook staged here is staged, as after `git commit`");
  ok(&dir, "echo z > z.txt && git add z.txt && git commit -qm next");
  assert_eq!(ok(&dir, "git log --format=%s -3"), "next\nagent\nbase");
}

/// Thirtieth round: a hook that starts a job in the background without sending its output
/// elsewhere held what Git gave it, and `nv commit` waited for the end of that until the job
/// ended, on every commit; `git commit` returns at once.
#[test]
fn a_job_a_hook_leaves_running_does_not_hold_up_the_commit() {
  let dir = adopted("hook-background");
  let pids = dir.parent().unwrap().join("colocated-hook-background.pids");
  let _ = std::fs::remove_file(&pids);
  for hook in ["pre-commit", "post-commit"] {
    std::fs::write(dir.join(".git/hooks").join(hook), format!("#!/bin/sh\nsleep 20 &\necho $! >> {}\nexit 0\n", pids.display())).unwrap();
  }
  let took = ok(
    &dir,
    "chmod +x .git/hooks/*-commit && echo agent >> a.txt && s=$(date +%s%N) && $NV commit . agent >/dev/null && e=$(date +%s%N) && echo $(( (e - s) / 1000000 ))",
  );
  let _ = sh(&dir, &format!("kill $(cat {}) 2>/dev/null", pids.display()));
  assert!(took.parse::<u64>().unwrap() < 4000, "nv commit took {took} ms");
  assert_eq!(ok(&dir, "git log --format=%s -1; git status --porcelain"), "agent");
}

/// Thirtieth round: where a pre-commit hook commits nv's change itself, nv brought Git's index up
/// to that commit with a reset that wrote ORIG_HEAD over what a merge had left there. Git's own
/// commit leaves ORIG_HEAD alone.
#[test]
fn a_commit_a_hook_made_leaves_orig_head_alone() {
  let dir = adopted("orig-head");
  ok(&dir, "git switch -q -c side && echo s > s && git add s && git commit -qm side && git switch -q main");
  ok(&dir, "echo m >> a.txt && git commit -qam main2 && git merge -q --no-edit side");
  let orig = ok(&dir, "git rev-parse ORIG_HEAD");
  ok(
    &dir,
    "printf '#!/bin/sh\\n[ -n \"$HOOK_IN\" ] && exit 0\\nexport HOOK_IN=1\\ngit commit -q --no-verify -m hook >/dev/null 2>&1\\nexit 0\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  let _ = sh(&dir, "echo agent >> a.txt && $NV commit . agent");
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "hook");
  assert_eq!(ok(&dir, "git rev-parse ORIG_HEAD"), orig);
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Thirtieth round: with `GIT_LITERAL_PATHSPECS` (or one of the other variables that say how
/// every pathspec is read) in the environment, `nv commit` of a new file failed: "git
/// check-ignore did not answer". nv's own Git does not take them on; the commit's hooks do.
#[test]
fn the_pathspec_variables_reach_the_hooks_and_not_nvs_own_git() {
  let dir = adopted("pathspec-env");
  ok(
    &dir,
    "printf '#!/bin/sh\\nenv | grep _PATHSPECS= >> ../colocated-pathspec-env.seen\\nexit 0\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  for (n, name) in ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS"].iter().enumerate() {
    let _ = std::fs::remove_file(dir.parent().unwrap().join("colocated-pathspec-env.seen"));
    let out = sh(&dir, &format!("echo {n} >> a.txt && echo new > new{n}.txt && {name}=1 $NV commit . c{n}"));
    assert!(out.status.success(), "{name}: {}", text(&out));
    assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), format!("a.txt\nnew{n}.txt"), "{name}");
    assert_eq!(ok(&dir, "cat ../colocated-pathspec-env.seen"), format!("{name}=1"));
  }
  assert_eq!(ok(&dir, "git status --porcelain"), "");
}

/// Thirtieth round: `nv pending` took Git's commits in (the store appended to, where the
/// workspace stands written): looking never changes anything. It says that Git has moved.
#[test]
fn pending_after_a_commit_of_gits_changes_nothing() {
  let dir = adopted("pending-looks");
  ok(&dir, "echo b >> a.txt && git commit -qam raw");
  let sums = "cd .nv && find store workspace git-synced -type f -exec cksum {} + | sort -k3";
  let before = ok(&dir, sums);
  let out = sh(&dir, "$NV pending .");
  assert!(out.status.success() && text(&out).contains("Git has moved"), "{}", text(&out));
  assert_eq!(ok(&dir, sums), before);
  // A command that builds on where the workspace stands takes it in, as ever.
  ok(&dir, "$NV reconcile . >/dev/null");
  assert_ne!(ok(&dir, sums), before);
}

/// Thirtieth round: with stderr not writable, `nv commit` beside Git ended 101 (a panic) and made
/// no commit, where it had to say that a path was held back. What it could not say is how it
/// ends: exit 2, with the commit made.
#[test]
fn a_warning_that_cannot_be_written_is_how_the_commit_ends_not_a_panic() {
  // A file every write to fails is Linux's; macOS has none.
  if !std::path::Path::new("/dev/full").exists() {
    return;
  }
  let dir = adopted("stderr-full");
  ok(&dir, "echo b > b.txt && git add b.txt && git commit -qm b");
  ok(&dir, "echo x >> a.txt && git rm -q --cached b.txt && echo changed >> b.txt");
  let out = sh(&dir, "$NV commit . m1 2>/dev/full");
  assert_eq!(out.status.code(), Some(2), "{}", text(&out));
  assert_eq!(ok(&dir, "git log -1 --format=%s; git show --name-only --format= HEAD"), "m1\na.txt");
}

/// Thirtieth round: beside Git, `GIT_INDEX_FILE` was left unread, and Git's own index committed
/// from and changed. It is refused, before anything is touched; the repository's own index,
/// named so, is no other.
#[test]
fn an_index_the_environment_names_is_refused_beside_git() {
  let dir = adopted("index-file-env");
  ok(&dir, "cp .git/index ../colocated-index-file-env.idx && echo x >> a.txt");
  let before = ok(&dir, "cksum < .git/index; git log --format=%H");
  let out = sh(&dir, "GIT_INDEX_FILE=$PWD/../colocated-index-file-env.idx $NV commit . m1");
  assert_eq!(out.status.code(), Some(2), "{}", text(&out));
  assert!(text(&out).contains("GIT_INDEX_FILE"), "{}", text(&out));
  assert_eq!(ok(&dir, "cksum < .git/index; git log --format=%H"), before);
  ok(&dir, "GIT_INDEX_FILE=.git/index $NV commit . m2 >/dev/null");
  assert_eq!(ok(&dir, "git log -1 --format=%s; git status --porcelain"), "m2");
}

/// Thirtieth round: after a commit killed while its step ran, `nv check` called nv's own commit
/// "Git moved", `nv status` did not say why the change was listed, and neither named the lock on
/// Git's index a killed publishing leaves.
#[test]
fn what_a_killed_commit_left_is_said_for_what_it_is() {
  let dir = adopted("killed-said");
  ok(&dir, "printf '#!/bin/sh\\n: > .git/hook-started\\nsleep 0.5\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit");
  ok(
    &dir,
    "echo c >> a.txt; $NV commit . agent >/dev/null 2>&1 & pid=$!; i=0; while [ ! -e .git/hook-started ] && [ $i -lt 400 ]; do sleep 0.05; i=$((i+1)); done; kill -9 $pid; wait $pid 2>/dev/null; sleep 2; true",
  );
  assert_eq!(ok(&dir, "git log -1 --format=%s"), "agent");
  let checked = text(&sh(&dir, "$NV check ."));
  assert!(checked.contains("nv's last commit") && !checked.contains("Git moved"), "{checked}");
  assert!(text(&sh(&dir, "$NV status .")).contains("nv's last commit"));
  ok(&dir, "printf 'held by nv while it publishes; no Git is writing this\\n' > .git/index.lock");
  assert!(text(&sh(&dir, "$NV check .")).contains("takes it away"));
  ok(&dir, "$NV reconcile . >/dev/null");
  assert!(!dir.join(".git/index.lock").exists());
  assert_eq!(ok(&dir, "$NV check ."), "in step");
}

/// The names of the thirty-first round's first finding, which Git takes and no tree of nv's may
/// have: `.NV` in a subdirectory, and a path of 1,025 bytes. How each is made, a part of what is
/// said of it, and the directory it is in.
const UNTAKEN: [(&str, &str, &str, &str); 2] = [
  ("dot-nv", "mkdir -p t && echo x > t/.NV", "t/.NV", "t"),
  (
    "long",
    "p=$(printf 'd%.0s' $(seq 200)); mkdir -p $p/$p/$p/$p/$p && echo x > $p/$p/$p/$p/$p/$(printf 'f%.0s' $(seq 20))",
    "dddddddddd/dddddddddd",
    "$(printf 'd%.0s' $(seq 200))",
  ),
];

/// Thirty-first round: one raw Git commit of a name nv refuses (`t/.NV`, a 1,025-byte path)
/// stopped every command of nv's in that directory for good: snapshot, commit, mark and restore
/// failed with "a tree names an entry `.NV`", taking the file out again did not help, and `nv
/// check` said nv would take it in next time. nv now stands on Git's commit without taking its
/// history in, leaves the path out of what it records, and says so; recording, restoring and
/// committing go on, and what was recorded before is still somewhere to go.
#[test]
fn a_git_commit_nv_cannot_take_in_is_stood_on_and_nv_goes_on() {
  for (case, make, said_of, top) in UNTAKEN {
    // macOS opens no path of more than 1,024 bytes (`PATH_MAX`), so neither Git nor nv meets one there.
    if cfg!(target_os = "macos") && case == "long" {
      continue;
    }
    let dir = adopted(&format!("untaken-{case}"));
    ok(&dir, "echo before >> a.txt && $NV mark . before >/dev/null && git checkout -q a.txt");
    ok(&dir, &format!("{make} && git add -A && git commit -q -m untaken"));
    // The next command follows Git, and says what it could not take in.
    let marked = sh(&dir, "echo work >> a.txt && $NV mark . work");
    assert!(marked.status.success(), "{case}: {}", text(&marked));
    assert!(text(&marked).contains("cannot take in") && text(&marked).contains(said_of), "{case}: {}", text(&marked));
    // What a reset of Git's threw away comes back, and the file nv cannot have is left as Git has it.
    ok(&dir, "git reset -q --hard && $NV restore . work >/dev/null");
    assert_eq!(ok(&dir, "tail -1 a.txt; git status --porcelain"), "work\n M a.txt", "{case}");
    // Recorded and published as ever: Git makes the commit, and the file nv left out stays in it.
    ok(&dir, "echo new > new.txt && $NV snapshot . >/dev/null && $NV commit . agent >/dev/null");
    assert_eq!(ok(&dir, "git show HEAD --format=%s --name-only"), "agent\n\na.txt\nnew.txt", "{case}");
    assert_eq!(ok(&dir, "git status --porcelain; git ls-files | grep -c ."), "4", "{case}");
    assert_eq!(ok(&dir, "$NV status . 2>/dev/null; $NV since . base"), "", "{case}");
    // `nv check` says how it stands, and what gets past it; it does not promise a take-in that cannot come.
    let checked = sh(&dir, "$NV check .");
    assert_eq!(checked.status.code(), Some(0), "{case}: {}", text(&checked));
    let said = text(&checked);
    assert!(said.contains("cannot take in") && said.contains(said_of) && said.contains("git rebase"), "{case}: {said}");
    assert!(!said.contains("next time"), "{case}: {said}");
    // What needs the history to be nv's says why it cannot be done, and does nothing.
    let pushed = sh(&dir, "$NV push .");
    assert_eq!(pushed.status.code(), Some(2), "{case}: {}", text(&pushed));
    assert!(text(&pushed).contains("cannot take in"), "{case}: {}", text(&pushed));
    // Taken out of the tree again by Git, it is still in the history, and nv goes on all the same.
    ok(&dir, &format!("git rm -rq {top} && git commit -q -m 'taken out'"));
    ok(&dir, "echo again >> new.txt && $NV mark . later >/dev/null && $NV commit . again >/dev/null");
    assert_eq!(ok(&dir, "git show HEAD --format=%s --name-only; git status --porcelain"), "again\n\nnew.txt", "{case}");
    // A state from before Git moved is refused as any is, and somewhere to go once Git is back there.
    let refused = sh(&dir, "$NV restore . before");
    assert_eq!(refused.status.code(), Some(2), "{case}: {}", text(&refused));
    assert!(text(&refused).contains("before Git moved"), "{case}: {}", text(&refused));
    ok(&dir, "git reset -q --hard HEAD~4 && $NV restore . before >/dev/null");
    assert_eq!(ok(&dir, "tail -1 a.txt; git status --porcelain; $NV check ."), "before\n M a.txt\nin step", "{case}");
    // Nothing unreadable was stored, and every commit nv took in gives back its Git id.
    ok(&dir, "$NV verify .nv/store");
  }
}

/// Thirty-second round: `git reset --soft HEAD~1` of a commit that added a name nv refuses
/// (`t/.NV`, a 1,025-byte path) left the file staged in Git's index; `nv check` said "in step",
/// and snapshot, mark, commit and restore refused the file as a new one, and the watcher ended as
/// it started. Git has it, in its index: it is Git's, as the paths of a commit nv stands on are.
/// nv leaves it out of what it records, never writes or removes it, leaves it staged when it
/// publishes, and says so; Git's commit of it is stood on as any is.
#[test]
fn a_name_nv_cannot_have_staged_in_git_is_left_to_git() {
  for (case, make, said_of, top) in UNTAKEN {
    // macOS opens no path of more than 1,024 bytes (`PATH_MAX`), so neither Git nor nv meets one there.
    if cfg!(target_os = "macos") && case == "long" {
      continue;
    }
    let dir = adopted(&format!("untaken-staged-{case}"));
    ok(&dir, &format!("{make} && git add -A && git commit -q -m untaken && $NV reconcile . >/dev/null 2>&1"));
    ok(&dir, "git reset -q --soft HEAD~1 && $NV mark . there >/dev/null");
    let staged = "git diff --cached --name-only | wc -l";
    assert_eq!(ok(&dir, staged), "1", "{case}");
    // Recording goes on, and the file is not among what nv records.
    let snapped = sh(&dir, "echo work >> a.txt && $NV snapshot .");
    assert!(snapped.status.success(), "{case}: {}", text(&snapped));
    let looked = sh(&dir, "$NV status .");
    assert_eq!(String::from_utf8_lossy(&looked.stdout).trim(), "M a.txt", "{case}");
    assert!(text(&looked).contains(said_of) && text(&looked).contains("staged in Git's index"), "{case}: {}", text(&looked));
    assert_eq!(ok(&dir, "$NV since . base"), "M a.txt", "{case}");
    let marked = sh(&dir, "$NV mark . work");
    assert!(marked.status.success(), "{case}: {}", text(&marked));
    // A restore leaves it as it is, staged.
    let restored = sh(&dir, "$NV restore . there");
    assert!(restored.status.success(), "{case}: {}", text(&restored));
    assert_eq!(ok(&dir, &format!("git status --porcelain | grep -v '^A ' ; {staged}")), "1", "{case}");
    ok(&dir, "$NV restore . work >/dev/null");
    // The watcher runs, and what it records is recorded.
    let watching = sh(&dir, "$NV watch . --start");
    assert!(watching.status.success(), "{case}: {}", text(&watching));
    ok(&dir, "echo n > n.txt && $NV snapshot . --recorded >/dev/null && $NV watch . --stop >/dev/null");
    // Published by Git, without it: the user's staging stays the user's.
    let committed = sh(&dir, "$NV commit . agent");
    assert!(committed.status.success(), "{case}: {}", text(&committed));
    assert_eq!(ok(&dir, "git show HEAD --format=%s --name-only"), "agent\n\na.txt\nn.txt", "{case}");
    assert_eq!(ok(&dir, &format!("git status --porcelain | grep -v '^A ' ; {staged}")), "1", "{case}");
    assert_eq!(ok(&dir, "$NV check ."), "in step", "{case}");
    // Git's commit of it is stood on, and nv goes on.
    ok(&dir, "git commit -q -m 'untaken again'");
    let after = sh(&dir, "echo more >> a.txt && $NV snapshot .");
    assert!(after.status.success() && text(&after).contains("cannot take in"), "{case}: {}", text(&after));
    assert_eq!(ok(&dir, "git status --porcelain; git ls-files | wc -l | tr -d ' '"), "M a.txt\n4", "{case}");
    // Taken out of Git's index and of its commit (`git rm --cached`, `--amend`), it is a new file
    // Git does not have, which recording refuses as anywhere: a look says so, and how to get past it.
    ok(&dir, &format!("git rm -rq --cached {top} && git commit -q --amend --allow-empty -m 'without it' && $NV reconcile . >/dev/null"));
    let looked = text(&sh(&dir, "$NV status ."));
    assert!(looked.contains(said_of) && looked.contains("not in Git's index") && looked.contains(".nv/exclude"), "{case}: {looked}");
    let refused = sh(&dir, "$NV snapshot .");
    assert_eq!(refused.status.code(), Some(2), "{case}: {}", text(&refused));
    ok(&dir, &format!("echo \"{top}/\" >> .nv/exclude && $NV snapshot . >/dev/null 2>&1 && $NV check ."));
  }
}

/// Thirty-first round: adopting again, after `adopt --undo`, failed on the same commit; so does
/// adopting a repository whose history has such a name. It is stood on, as a command stands on it.
#[test]
fn a_repository_whose_history_nv_cannot_take_in_is_adopted() {
  for (case, make, said_of, top) in UNTAKEN {
    // macOS opens no path of more than 1,024 bytes (`PATH_MAX`), so neither Git nor nv meets one there.
    if cfg!(target_os = "macos") && case == "long" {
      continue;
    }
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("colocated-untaken-adopt-{case}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ok(&dir, &format!("git init -q -b main . && echo a > a.txt && {make} && git add -A && git commit -q -m one"));
    ok(&dir, &format!("git rm -rq {top} && echo b > b.txt && git add b.txt && git commit -q -m two"));
    let adopted = sh(&dir, "$NV adopt .");
    assert!(adopted.status.success(), "{case}: {}", text(&adopted));
    assert!(text(&adopted).contains("cannot take in") && text(&adopted).contains(said_of), "{case}: {}", text(&adopted));
    assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "", "{case}");
    ok(&dir, "echo c >> b.txt && $NV commit . agent >/dev/null");
    assert_eq!(ok(&dir, "git show HEAD --format=%s --name-only; git status --porcelain"), "agent\n\nb.txt", "{case}");
    ok(&dir, "$NV adopt . --undo >/dev/null && $NV adopt . >/dev/null 2>&1 && $NV snapshot . >/dev/null");
  }
}

/// Thirty-first round: a restore cut short, then a commit made with Git, and every snapshot,
/// commit and mark failed with "`nv restore <dir> <id>` finishes it, and nothing is recorded
/// until then", the watcher ended, and the restore it named only gave it up. Git having moved, the
/// next command that records gives it up, says so, and records.
#[test]
fn a_restore_cut_short_is_given_up_by_the_next_command_once_git_moved() {
  for point in ["restore-noted", "restore-written"] {
    let dir = adopted(&format!("restore-cut-then-record-{point}"));
    let state = ok(&dir, "echo a2 > a.txt && $NV snapshot . | cut -d' ' -f1");
    ok(&dir, "echo a3 > a.txt && echo c > c.txt && $NV snapshot . >/dev/null");
    let out = sh(&dir, &format!("NV_DIE_AT={point} $NV restore . {state}"));
    assert!(common::killed(&out), "{point}: {:?} {}", out.status, text(&out));
    ok(&dir, "git add -A && git commit -q -m 'what is on disk'");
    // A look says what will become of it, and does nothing.
    let looked = text(&sh(&dir, "$NV status ."));
    assert!(looked.contains("gives it up") && !looked.contains("finishes it"), "{point}: {looked}");
    ok(&dir, "echo agent >> a.txt");
    let recorded = sh(&dir, "$NV snapshot .");
    assert!(recorded.status.success(), "{point}: {}", text(&recorded));
    assert!(text(&recorded).contains("given up"), "{point}: {}", text(&recorded));
    ok(&dir, "$NV mark . after >/dev/null && $NV commit . agent >/dev/null");
    assert_eq!(ok(&dir, "git show HEAD --format=%s --name-only; git status --porcelain"), "agent\n\na.txt", "{point}");
    assert_eq!(ok(&dir, "tail -1 a.txt"), "agent", "{point}");
  }
}

/// Thirty-first round: the first `nv status` after a snapshot appended the snapshot's trees to the
/// store (`objects.seg`, `roots.map`). A command that only looks leaves the store byte for byte as
/// it found it: what it works out stays with it, and is worked out again by the next.
#[test]
fn a_command_that_only_looks_leaves_the_store_byte_for_byte() {
  let dir = adopted("looks-leave-the-store");
  ok(&dir, "echo four >> a.txt && $NV snapshot . >/dev/null && echo y > d/y.txt && $NV snapshot . >/dev/null && echo new > n.txt");
  let store = "find .nv/store -type f | sort | xargs cksum";
  let before = ok(&dir, store);
  for look in ["status .", "since . base", "log .", "pending .", "check .", "status . --unrecorded"] {
    sh(&dir, &format!("$NV {look}"));
    assert_eq!(ok(&dir, store), before, "`nv {look}` wrote to the store");
  }
  // What it worked out is worked out again, the same.
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "M a.txt\nA d/y.txt\nA n.txt");
  assert_eq!(ok(&dir, "$NV since . base"), "M a.txt\nA d/y.txt\nA n.txt");
}

/// Thirty-second round: after a snapshot that brought the files back to a state seen before (the
/// commit's), the first `nv status`, `nv status --unrecorded` or `nv since . base` appended the
/// state's root to `roots.map`: its tree was in the store already, so nothing waited to be written
/// with it, and the root went straight to the file. Beside Git and with no Git beside it.
#[test]
fn a_command_that_only_looks_leaves_the_store_byte_for_byte_at_a_state_seen_before() {
  let beside = adopted("looks-leave-the-store-revisited");
  let alone = Path::new(env!("CARGO_TARGET_TMPDIR")).join("colocated-looks-leave-the-store-revisited-alone");
  let _ = std::fs::remove_dir_all(&alone);
  std::fs::create_dir_all(&alone).unwrap();
  ok(&alone, "$NV git init -q -b main . && echo 1 > a && $NV git add -A && $NV git commit -q -m base");
  assert!(!alone.join(".git").exists());
  for dir in [&beside, &alone] {
    let file = if dir.join("a.txt").exists() { "a.txt" } else { "a" };
    ok(dir, &format!("echo 2 > {file} && $NV snapshot . >/dev/null && $NV git show HEAD:{file} > {file} && $NV snapshot . >/dev/null"));
    let store = "find .nv/store -type f | sort | xargs cksum";
    let before = ok(dir, store);
    // Beside Git, `nv git` is Git. With none, it sets the snapshots aside to answer in Git's terms,
    // which moves where the workspace stands: not a look (`docs/limitations.md`).
    let gits: &[&str] = if dir == &beside { &["git status", "git diff"] } else { &[] };
    for look in ["status .", "status . --unrecorded", "since . base", "log .", "pending .", "check ."].iter().chain(gits) {
      sh(dir, &format!("$NV {look}"));
      assert_eq!(ok(dir, store), before, "`nv {look}` wrote to the store in {}", dir.display());
    }
    assert_eq!(ok(dir, "$NV status . 2>/dev/null"), "");
    assert_eq!(ok(dir, "$NV since . base"), "");
  }
}

/// Thirty-first round: `git rm --cached stamp.txt` and `stamp.txt` in `.gitignore`; `nv status`
/// and `nv since <dir> base` listed only the `.gitignore`, and `nv commit` then published the
/// removal of `stamp.txt` as well, as `git status` said it would. What they list is what the
/// commit publishes.
#[test]
fn a_removal_the_commit_publishes_is_listed_before_it() {
  let dir = adopted("listed-removal");
  ok(&dir, "echo s > stamp.txt && git add stamp.txt && git commit -q -m stamp && $NV reconcile . >/dev/null");
  ok(&dir, "git rm -q --cached stamp.txt && echo stamp.txt > .gitignore");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "A .gitignore\nD stamp.txt");
  assert_eq!(ok(&dir, "$NV since . base"), "A .gitignore\nD stamp.txt");
  // One whose removal is the user's staging and that the rules do not leave out is not published.
  ok(
    &dir,
    "echo k > kept.txt && git add kept.txt && git commit -q -m kept kept.txt && $NV reconcile . >/dev/null && git rm -q --cached kept.txt",
  );
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "A .gitignore\nD stamp.txt");
  ok(&dir, "$NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD --format=%s --name-status"), "agent\n\nA\t.gitignore\nD\tstamp.txt");
  assert!(dir.join("stamp.txt").exists());
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null; $NV since . base"), "");
}

/// A review of the thirty-first round: stood on, then a raw commit of Git's on top, then Git reset
/// back to the commit stood on, and a mark made there was refused as "before Git moved": nv made a
/// second commit of its own for the one it had stood on, on top of the one it stood on after. A
/// commit of Git's stood on once is the same commit to nv each time Git is back there.
#[test]
fn a_commit_stood_on_again_is_the_same_commit_to_nv() {
  let dir = adopted("stood-on-again");
  ok(&dir, "mkdir -p t && echo x > t/.NV && git add -A && git commit -q -m untaken");
  ok(&dir, "echo work >> a.txt && $NV mark . there 2>/dev/null && git checkout -q a.txt");
  ok(&dir, "echo b > b.txt && git add b.txt && git commit -q -m above && $NV snapshot . >/dev/null 2>&1");
  ok(&dir, "git reset -q --hard HEAD~1");
  let restored = sh(&dir, "$NV restore . there");
  assert!(restored.status.success(), "{}", text(&restored));
  assert_eq!(ok(&dir, "tail -1 a.txt; git status --porcelain"), "work\n M a.txt");
  assert_eq!(sh(&dir, "$NV check .").status.code(), Some(0));
}

/// A review of the thirty-first round: a follow onto a commit nv stands on, killed after it moved
/// the workspace and before it noted that the two agree there; then Git reset back to where they
/// last agreed. The next command took nv's private commit for a move of nv's, gave it to Git and
/// moved Git's HEAD to it, over the reset. Nothing private reaches Git.
#[test]
fn a_follow_killed_on_a_commit_stood_on_never_gives_git_the_private_commit() {
  let dir = adopted("stood-on-killed");
  let agreed = ok(&dir, "git rev-parse HEAD");
  ok(&dir, "mkdir -p t && echo x > t/.NV && git add -A && git commit -q -m untaken");
  let out = sh(&dir, "NV_DIE_AT=follow-moved $NV snapshot .");
  assert!(common::killed(&out), "{:?} {}", out.status, text(&out));
  ok(&dir, "git reset -q --hard HEAD~1");
  ok(&dir, "echo edit >> a.txt && $NV snapshot . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "git rev-parse HEAD"), agreed);
  assert_eq!(ok(&dir, "git log --all --format=%s | grep -c 'nv cannot take it in' || true"), "0");
  assert_eq!(ok(&dir, "git for-each-ref --format='%(refname)' | grep -c nv-kept || true"), "0");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "M a.txt\nin step");
}

/// A review of the thirty-first round: a look (`since`) that took in Git's commits kept every
/// object of them in memory until it was done, where a store is written at every few megabytes:
/// what it takes in is written as it goes, as a command that records writes it.
#[test]
fn a_look_that_takes_git_in_writes_as_it_goes() {
  let dir = adopted("look-takes-in-large");
  ok(&dir, "for n in 1 2 3; do head -c 5242880 /dev/urandom > big$n; done && git add -A && git commit -q -m large");
  let size = |dir: &Path| ok(dir, "wc -c < .nv/store/objects.seg").parse::<u64>().unwrap();
  let before = size(&dir);
  let out = sh(&dir, "NV_DIE_AT=follow-taken-in $NV since . base");
  assert!(common::killed(&out), "{:?} {}", out.status, text(&out));
  assert!(size(&dir) - before > 10 << 20, "{} bytes written before the import was done", size(&dir) - before);
  // And taken in again from where it was, as ever.
  assert_eq!(ok(&dir, "$NV since . base; $NV check ."), "in step");
}

/// A review of the thirty-first round: a raw commit of Git's that makes a file `t/.gitmodules` a
/// link, which no tree of nv's may have: nv's commit for it left the link out, and kept the file
/// it had been. What Git's commit no longer has, nv's no longer has either.
#[test]
fn a_file_git_makes_a_name_nv_cannot_have_is_gone_from_nvs_commit() {
  let dir = adopted("modules-made-link");
  ok(&dir, "mkdir -p t && echo m > t/.gitmodules && git add -A && git commit -q -m modules && $NV reconcile . >/dev/null");
  ok(&dir, "rm t/.gitmodules && ln -s ../a.txt t/.gitmodules && git add -A && git commit -q -m link");
  let state = ok(&dir, "echo e >> a.txt && $NV snapshot . 2>/dev/null | cut -d' ' -f1");
  let out = dir.parent().unwrap().join("colocated-modules-made-link-out");
  let _ = std::fs::remove_dir_all(&out);
  ok(&dir, &format!("$NV checkout .nv/store {state} {} >/dev/null", out.display()));
  assert!(std::fs::symlink_metadata(out.join("t/.gitmodules")).is_err(), "nv's commit kept the file Git's made a link");
  assert_eq!(std::fs::read_to_string(out.join("a.txt")).unwrap(), "one\ntwo\nthree\ne\n");
  let _ = std::fs::remove_dir_all(&out);
}

/// A review of the thirty-first round: a raw commit of Git's that makes a link `t/.gitmodules`
/// (left out of what nv records) a file again: nv's commit had the file, and went on leaving the
/// path out, so an edit to it was never recorded nor published. A path nv can have again is one
/// it records again.
#[test]
fn a_path_nv_left_out_is_recorded_once_git_makes_it_one_nv_can_have() {
  let dir = adopted("modules-link-made-file");
  // (Git adds no new link of that name, and takes a file made one.)
  ok(&dir, "mkdir -p t && echo m > t/.gitmodules && git add -A && git commit -q -m modules && $NV reconcile . >/dev/null");
  ok(&dir, "rm t/.gitmodules && ln -s ../a.txt t/.gitmodules && git add -A && git commit -q -m link && $NV reconcile . >/dev/null 2>&1");
  ok(&dir, "rm t/.gitmodules && echo m > t/.gitmodules && git add -A && git commit -q -m file && $NV reconcile . >/dev/null 2>&1");
  ok(&dir, "echo more >> t/.gitmodules && $NV snapshot . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "M t/.gitmodules");
  ok(&dir, "$NV commit . agent >/dev/null 2>&1");
  assert_eq!(ok(&dir, "git show HEAD --format=%s --name-only; git status --porcelain"), "agent\n\nt/.gitmodules");
}

/// A review of the thirty-first round: the watcher meant to run had died, and a raw commit of
/// Git's added `t/.NV`. `nv watch --stop` looks at every file before it stops expecting one, and
/// that look refused `t/.NV` as a new file, so the stop failed and a watcher was still expected.
/// It follows Git first, as every command that records does.
#[test]
fn a_stop_follows_git_before_it_looks() {
  let dir = adopted("stop-follows");
  ok(&dir, "$NV watch . --start >/dev/null && kill -9 $(cat .nv/watch.pid) && sleep 0.2");
  ok(&dir, "mkdir -p t && echo x > t/.NV && git add -A && git commit -q -m untaken");
  let stopped = sh(&dir, "$NV watch . --stop");
  assert!(stopped.status.success(), "{}", text(&stopped));
  assert!(ok(&dir, "$NV watch . --status").contains("not watched"));
  assert!(!dir.join(".nv/watch.expected").exists());
}

/// A review of the thirty-first round: a restore cut short, then a commit of Git's, and then the
/// watcher, before any command of nv's in the foreground: it looked against where nv stood
/// before Git moved, did not give the restore up, and ended. It follows Git first, as a command
/// does, and goes on.
#[test]
fn a_watcher_gives_up_a_restore_cut_short_once_git_moved() {
  for started in ["before", "after"] {
    let dir = adopted(&format!("watcher-gives-up-{started}"));
    let state = ok(&dir, "echo a2 > a.txt && $NV snapshot . | cut -d' ' -f1");
    ok(&dir, "echo a3 > a.txt && echo c > c.txt && $NV snapshot . >/dev/null");
    if started == "before" {
      ok(&dir, "$NV watch . --start >/dev/null");
    }
    let out = sh(&dir, &format!("NV_DIE_AT=restore-noted $NV restore . {state}"));
    assert!(common::killed(&out), "{started}: {:?} {}", out.status, text(&out));
    ok(&dir, "git add -A && git commit -q -m 'what is on disk'");
    if started == "after" {
      let watched = sh(&dir, "$NV watch . --start");
      assert!(watched.status.success(), "{started}: {}", text(&watched));
    }
    ok(&dir, "echo agent >> a.txt && sleep 0.3");
    let log = || std::fs::read_to_string(dir.join(".nv/watch.log")).unwrap_or_default();
    assert!(ok(&dir, "$NV watch . --status").contains("watched by process"), "{started}: {}", log());
    let marked = sh(&dir, "$NV mark . after --recorded");
    assert!(marked.status.success(), "{started}: {}", text(&marked));
    assert!(log().contains("given up"), "{started}: {}", log());
    ok(&dir, "$NV watch . --stop >/dev/null && $NV commit . agent >/dev/null");
    assert_eq!(ok(&dir, "git show HEAD --format=%s --name-only; git status --porcelain"), "agent\n\na.txt", "{started}");
  }
}

/// mizchi/newvcs#94: beside Git, a workspace publishes from the branch Git was on when it was
/// joined to its ref (`nv remote`). On another branch, or on none, what moves work between the
/// workspace and the ref is refused, naming both branches, with nothing touched, as Git's own
/// `git push` there goes to a branch of that name or is refused; what only looks says so. A commit
/// there is Git's, on Git's branch, as `git commit` is. Before, the commit of a local branch was
/// pushed to the shared ref, and `nv pending` said nothing was waiting.
#[test]
fn on_another_branch_than_the_one_it_publishes_from_nothing_goes_to_the_ref() {
  let dir = adopted("other-branch");
  let url = "http://127.0.0.1:9/t/other-branch";
  ok(&dir, &format!("$NV remote . {url} main"));
  ok(&dir, "git switch -q -c experiment && echo e >> a.txt && git commit -qam 'WIP experiment'");
  let state = || {
    ok(
      &dir,
      "cat .nv/workspace .nv/git-synced .nv/publishes-from; git rev-parse HEAD main experiment; git status --porcelain; find .nv -type f -not -name '*.lock' | sort | xargs cksum",
    )
  };
  let before = state();
  for command in ["push .", "sync .", "publish . --message x", "restore . before-sync", "restore . pushed"] {
    let out = sh(&dir, &format!("$NV {command}"));
    let said = text(&out);
    assert_eq!(out.status.code(), Some(2), "{command}: {said}");
    assert!(
      said.contains("Git is on `experiment`, and the workspace publishes from `main`, to `main` on")
        && said.contains("nothing was touched"),
      "{command}: {said}"
    );
    assert!(said.contains("`git switch main`"), "{command}: {said}");
    assert_eq!(state(), before, "{command} changed something");
  }
  // What only looks says so.
  for command in ["status .", "pending .", "check ."] {
    let said = text(&sh(&dir, &format!("$NV {command}")));
    assert!(said.contains("Git is on `experiment`, and the workspace publishes from `main`"), "{command}: {said}");
    assert!(said.contains("`nv push` and `nv sync` are refused until it is back on `main`"), "{command}: {said}");
  }
  // A commit there is Git's, on Git's branch.
  ok(&dir, "echo f >> a.txt && $NV commit . 'more experiment' >/dev/null");
  assert_eq!(ok(&dir, "git log --format=%s main"), "base");
  assert_eq!(ok(&dir, "git log --format=%s experiment"), "more experiment\nWIP experiment\nbase");
  // On no branch, as on another.
  ok(&dir, "git switch -q --detach main");
  let said = text(&sh(&dir, "$NV push ."));
  assert!(said.contains("Git is on no branch, and the workspace publishes from `main`"), "{said}");
  // Back on the branch, it goes ahead: here to a server that is not there.
  ok(&dir, "git switch -q main");
  let said = text(&sh(&dir, "$NV push ."));
  assert!(!said.contains("publishes from") && !said.contains("Git is on"), "{said}");
  assert!(!text(&sh(&dir, "$NV status .")).contains("publishes from"));
  // Joined to a ref from another branch, the workspace publishes from that one from then on.
  ok(&dir, &format!("git switch -q experiment && $NV remote . {url} experiment"));
  assert_eq!(ok(&dir, "cat .nv/publishes-from"), "branch experiment");
  let said = text(&sh(&dir, "$NV push ."));
  assert!(!said.contains("publishes from"), "{said}");
  // A workspace joined before the branch was noted publishes from the branch of the ref's name,
  // where Git has one; and its first push or sync from there notes it.
  ok(&dir, &format!("$NV remote . {url} main && rm .nv/publishes-from"));
  let said = text(&sh(&dir, "$NV sync ."));
  assert!(said.contains("Git is on `experiment`, and the workspace publishes from `main`"), "{said}");
  assert!(!dir.join(".nv/publishes-from").exists());
  ok(&dir, "git switch -q main");
  let _ = sh(&dir, "$NV sync .");
  assert_eq!(ok(&dir, "cat .nv/publishes-from"), "branch main");
}

/// Beside Git, `nv commit` is Git's commit, and Git signs it where it signs (`commit.gpgSign`):
/// nothing of nv's stands in for that. What nv makes of commits itself there (`nv rebuild`,
/// `nv publish`) is refused under it, nothing changed, as nv signs nothing (mizchi/newvcs#94).
#[test]
fn beside_git_git_signs_the_commit_and_nv_makes_none_unsigned() {
  let dir = adopted("signed");
  // A signing program of the test's own, which says what gpg says once it has signed.
  let gpg = dir.join("../colocated-signed-gpg");
  std::fs::write(
    &gpg,
    "#!/bin/sh\ncat >/dev/null\nprintf '\\n[GNUPG:] SIG_CREATED D 1 8 00 1700000000 X\\n' >&2\nprintf -- '-----BEGIN PGP SIGNATURE-----\\n\\nsigned\\n-----END PGP SIGNATURE-----\\n'\n",
  )
  .unwrap();
  ok(
    &dir,
    &format!("chmod +x {0} && git config commit.gpgSign true && git config gpg.program {0} && git config user.signingKey X", gpg.display()),
  );
  ok(&dir, "echo four >> a.txt && $NV commit . 'signed by Git' >/dev/null");
  assert!(ok(&dir, "git cat-file -p HEAD").contains("\ngpgsig -----BEGIN PGP SIGNATURE-----"), "Git signed nv's commit");
  assert_eq!(ok(&dir, "$NV check ."), "in step");
  let state = || ok(&dir, "cat .nv/workspace; git log --format='%H %s'; git status --porcelain");
  let before = state();
  for command in ["rebuild . 1 'made again'", "publish . --message 'made again'"] {
    let out = sh(&dir, &format!("$NV {command}"));
    let said = text(&out);
    assert_eq!(out.status.code(), Some(2), "{command}: {said}");
    assert!(said.contains("commit.gpgSign") && said.contains("Nothing was changed"), "{command}: {said}");
    assert_eq!(state(), before, "{command} changed something");
  }
  let _ = std::fs::remove_file(&gpg);
}

/// The thirty-ninth round's random tester beside Git: a file a snapshot recorded and nothing
/// committed, which a rule then left out, was unchanged to `nv since` until a snapshot let go of
/// it, and removed after, with no file touched. The answer is the same either side of the snapshot.
#[test]
fn since_says_of_a_file_the_rules_now_leave_out_what_the_next_snapshot_does() {
  let dir = adopted("since-left-out");
  ok(&dir, "echo u > u.u && $NV mark . m1 >/dev/null 2>&1 && echo '*.u' > .gitignore");
  let before = ok(&dir, "$NV since . m1 2>/dev/null");
  ok(&dir, "$NV snapshot . >/dev/null 2>&1");
  let after = ok(&dir, "$NV since . m1 2>/dev/null");
  assert_eq!(before, after, "before a snapshot and after one, no file touched");
  assert_eq!(after, "A .gitignore\nD u.u");
}

/// The thirty-ninth round's random tester beside Git: with a watcher running, `git rm --cached`
/// of a file a rule leaves out wrote nothing, and `nv status --unrecorded`, the way to see that a
/// watcher kept up, listed it. What Git's index lets go of is no write anyone missed; `nv status`
/// and `nv commit` still have it.
#[test]
fn a_removal_from_gits_index_is_not_a_write_the_watcher_missed() {
  let dir = adopted("unrecorded-dropped");
  ok(&dir, "echo bee > b.txt && git add -A && git commit -q -m b && $NV reconcile . >/dev/null 2>&1");
  ok(&dir, "$NV watch . --start >/dev/null && echo b.txt > .gitignore && git rm -q --cached b.txt && sleep 0.3");
  ok(&dir, "$NV snapshot . --recorded >/dev/null 2>&1");
  let unrecorded = ok(&dir, "$NV status . --unrecorded 2>/dev/null");
  let status = ok(&dir, "$NV status . 2>/dev/null");
  ok(&dir, "$NV watch . --stop >/dev/null");
  assert_eq!(unrecorded, "", "nothing was written that no snapshot has");
  assert_eq!(status, "A .gitignore\nD b.txt");
}

/// Forty-first round: with something staged by the person, nv's commit is a partial one, and a
/// pre-commit hook that formats what is staged and adds it again changed the commit and the files
/// but not Git's index, which kept every committed file as it was before the hook: the next
/// `git commit` that ran no hook took the formatting back out. The index ends up as the commit,
/// as after a `git commit` the person ran.
#[test]
fn what_a_hook_staged_in_a_commit_of_some_paths_is_in_gits_index() {
  let dir = adopted("hook-restaged-some");
  ok(
    &dir,
    "printf '#!/bin/sh\\nfor f in $(git diff --cached --name-only --diff-filter=AM); do sed \"s/[[:space:]]*$//\" \"$f\" > \"$f.t\" && mv \"$f.t\" \"$f\"; git add \"$f\"; done\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  ok(&dir, "printf 'x = 2   \\n' > x.py && git add x.py && printf 'y = 2   \\n' > y.py && $NV commit . agent >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:x.py HEAD:y.py"), "x = 2\ny = 2", "the hook formatted what was committed");
  assert_eq!(ok(&dir, "git status --porcelain"), "", "the index is the commit, and so are the files");
  // So a commit with no hook after it has nothing of the formatting to take back.
  assert!(!sh(&dir, "git commit -q --no-verify -m later").status.success(), "nothing to commit");
}

/// Forty-eighth round: an agent's restore, while a merge the developer ran had stopped on a
/// conflict, wrote the files the merge had brought back to what they were before it. Once the
/// developer concluded the merge, nv's next commit undid the other branch's work, and nothing said
/// so. While Git is in the middle of something, nothing is restored.
#[test]
fn a_restore_waits_for_a_merge_git_stopped_in() {
  let dir = adopted("restore-in-merge");
  ok(
    &dir,
    "git checkout -qb other && printf 'one\\nOTHER\\nthree\\n' > a.txt && echo added > new.txt && git add -A && git commit -qm other \
     && git checkout -q main && printf 'one\\nMAIN\\nthree\\n' > a.txt && git commit -qam main \
     && echo agent > ag.txt && $NV mark . before >/dev/null && (git merge other >/dev/null 2>&1; true)",
  );
  let out = sh(&dir, "$NV restore . before");
  assert!(!out.status.success(), "{}", text(&out));
  assert!(text(&out).contains("a merge"), "{}", text(&out));
  assert_eq!(ok(&dir, "cat new.txt"), "added");
  // Concluded with Git, the merge is the developer's, and nv's commit holds the agent's file only.
  ok(
    &dir,
    "printf 'one\\nRESOLVED\\nthree\\n' > a.txt && git add a.txt && git commit -q --no-edit && $NV commit . 'agent work' >/dev/null",
  );
  assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "ag.txt");
}

#[test]
// Forty-ninth round: Git brings work in without a MERGE_HEAD as well: a squash merge (stopped or
// not), a `cherry-pick -n` or a `stash pop` that left a conflict. Written back to a state, that
// work was undone by the next `nv commit`, unsaid.
fn a_restore_waits_for_work_git_brought_in_without_a_merge() {
  for (name, bring) in [
    ("squash-stopped", "(git merge --squash other >/dev/null 2>&1; true)"),
    ("squash-clean", "git merge --squash clean >/dev/null 2>&1"),
    ("pick-n", "(git cherry-pick -n other >/dev/null 2>&1; true)"),
    (
      "stash-pop",
      "printf 'one\\nSTASHED\\nthree\\n' > a.txt && git stash -q && git checkout -q other && (git stash pop >/dev/null 2>&1; true)",
    ),
  ] {
    let dir = adopted(&format!("restore-brought-{name}"));
    ok(
      &dir,
      "git checkout -qb other && printf 'one\\nOTHER\\nthree\\n' > a.txt && echo added > new.txt && git add -A && git commit -qm other \
       && git checkout -q main && git checkout -qb clean && echo clean > clean.txt && git add clean.txt && git commit -qm clean \
       && git checkout -q main && printf 'one\\nMAIN\\nthree\\n' > a.txt && git commit -qam main",
    );
    ok(&dir, &format!("echo agent > ag.txt && $NV mark . before >/dev/null && {bring}"));
    let before = ok(&dir, "git status --porcelain | sort");
    let out = sh(&dir, "$NV restore . before");
    assert!(!out.status.success(), "{name}: {}", text(&out));
    assert!(text(&out).contains("Git"), "{name}: {}", text(&out));
    // Seventy-sixth round: none of these has an abort, and the way out named is one Git has.
    assert!(!text(&out).contains("abort") && text(&out).contains("git reset"), "{name}: {}", text(&out));
    assert_eq!(ok(&dir, "git status --porcelain | sort"), before, "{name}");
  }
}

/// Forty-ninth round: a file the developer stopped tracking with Git (`git rm --cached` and a
/// commit, or `git reset HEAD~1` of the commit that added it) stays on disk, untracked, as Git has
/// it. `nv commit --recorded` and `--tracked` published it again with the agent's own edit.
#[test]
fn a_file_git_stopped_tracking_stays_out_of_every_look_and_every_commit() {
  // Fiftieth round: a plain `nv commit` (a look at every file) took it for a new file and
  // published it; so did `--recorded` where nv had recorded an edit of it before Git let go of it,
  // also after `nv commit` had said to `git commit` the removal and the developer had.
  for (case, before, untrack, look) in [
    ("rm-everywhere", "", "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2'", ""),
    ("reset-everywhere", "", "git reset -q HEAD~1", ""),
    (
      "edited-recorded",
      "echo edited > f2.txt && $NV record . f2.txt && $NV snapshot . --recorded >/dev/null",
      "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2'",
      "--recorded",
    ),
    (
      "edited-tracked",
      "echo edited > f2.txt && $NV record . f2.txt && $NV snapshot . --recorded >/dev/null",
      "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2'",
      "--tracked",
    ),
    (
      "edited-everywhere",
      "echo edited > f2.txt && $NV snapshot . >/dev/null",
      "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2'",
      "",
    ),
    // Fifty-first round: written before nv looked at Git again, or removed in nv and put back by
    // Git before Git let go of it, it was published again by every kind of commit.
    (
      "written-before-look-everywhere",
      "",
      "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2' && echo written > f2.txt && $NV record . f2.txt",
      "",
    ),
    (
      "written-before-look-recorded",
      "",
      "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2' && echo written > f2.txt && $NV record . f2.txt",
      "--recorded",
    ),
    ("reset-written-tracked", "", "git reset -q HEAD~1 && echo written > f2.txt && $NV record . f2.txt", "--tracked"),
    (
      "removal-recorded",
      "rm f2.txt && $NV snapshot . >/dev/null && git checkout -q -- f2.txt",
      "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2'",
      "",
    ),
    (
      "advised",
      "echo edited > f2.txt && $NV record . f2.txt && $NV snapshot . --recorded >/dev/null && git rm -q --cached f2.txt && ! $NV commit . early --recorded 2>/dev/null",
      "git commit -qm 'stop tracking f2'",
      "--recorded",
    ),
  ] {
    let dir = adopted(&format!("untracked-by-git-50-{case}"));
    ok(&dir, "echo local-only > f2.txt && git add f2.txt && git commit -qm 'add f2' && $NV reconcile . >/dev/null");
    ok(&dir, before);
    ok(&dir, &format!("{untrack} && echo agent >> a.txt && $NV record . a.txt"));
    let on_disk = ok(&dir, "cat f2.txt");
    ok(&dir, &format!("$NV commit . agent {look} >/dev/null"));
    assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "a.txt", "{case}");
    assert_eq!(ok(&dir, "git ls-tree --name-only HEAD"), "a.txt\nd", "{case}");
    assert_eq!(ok(&dir, "git status --porcelain"), "?? f2.txt", "{case}");
    assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "", "{case}");
    // A look at everything after, and a commit of another edit: still not published.
    ok(&dir, "echo more >> a.txt && $NV snapshot . >/dev/null && $NV commit . more >/dev/null");
    assert_eq!(ok(&dir, "git ls-tree --name-only HEAD"), "a.txt\nd", "{case}");
    // Going back leaves it where it is, as it leaves every file Git does not track.
    ok(&dir, "$NV restore . base >/dev/null 2>&1");
    assert_eq!(ok(&dir, "cat f2.txt"), on_disk, "{case}");
    // Added again with Git, it is tracked again, and an edit of it is published.
    ok(&dir, "git add f2.txt && git commit -qm 'track f2 again' && echo again > f2.txt && $NV commit . again >/dev/null");
    assert_eq!(ok(&dir, "git show HEAD:f2.txt"), "again", "{case}");
  }
}

#[test]
fn a_file_git_stopped_tracking_is_not_published_again() {
  for (case, untrack) in [
    ("rm-recorded", "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2'"),
    ("rm-tracked", "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2'"),
    ("reset-tracked", "git reset -q HEAD~1"),
    ("reset-recorded", "git reset -q HEAD~1"),
  ] {
    let dir = adopted(&format!("untracked-by-git-{case}"));
    ok(&dir, "echo local-only > f2.txt && git add f2.txt && git commit -qm 'add f2' && $NV reconcile . >/dev/null");
    ok(&dir, &format!("{untrack} && echo agent >> a.txt && $NV record . a.txt"));
    let look = if case.ends_with("recorded") { "--recorded" } else { "--tracked" };
    ok(&dir, &format!("$NV commit . agent {look} >/dev/null"));
    assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "a.txt", "{case}");
    assert_eq!(ok(&dir, "git status --porcelain"), "?? f2.txt", "{case}");
    assert_eq!(ok(&dir, "cat f2.txt"), "local-only", "{case}");
  }
}

/// Sixty-sixth round: a file Git added and stopped tracking in two commits nv took in at once (a
/// look between them, `nv status`, does not follow Git) was a file nv had never seen tracked, and
/// the next `nv commit` published it again.
#[test]
fn a_file_git_added_and_stopped_tracking_since_nv_last_followed_stays_out() {
  for (case, untrack) in [
    ("rm-cached", "git rm -q --cached secret && git commit -qm 'stop tracking secret'"),
    ("rm-cached-then-edited", "git rm -q --cached secret && git commit -qm 'stop tracking secret' && echo token2 > secret"),
    (
      "on-a-merge",
      "git checkout -qb side && echo s > s.txt && git add s.txt && git commit -qm s && git checkout -q main && git rm -q --cached secret && git commit -qm 'stop tracking secret' && git merge -q --no-edit side",
    ),
  ] {
    let dir = adopted(&format!("untracked-unseen-{case}"));
    ok(&dir, "echo token > secret && git add secret && git commit -qm 'add config' && $NV status . >/dev/null");
    ok(&dir, &format!("{untrack} && echo agent >> a.txt"));
    let on_disk = ok(&dir, "cat secret");
    ok(&dir, "$NV commit . agent >/dev/null");
    assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "a.txt", "{case}");
    assert_eq!(ok(&dir, "git ls-files secret; git status --porcelain"), "?? secret", "{case}");
    assert_eq!(ok(&dir, "cat secret"), on_disk, "{case}");
  }
}

/// Sixty-sixth round: a `.gitignore` line that says a file is not left out (`!keep.log`) outranked
/// the note of files Git stopped tracking, and the file was published again by every commit after
/// a write to it; and a plain commit after the hook reported a write to such a file stopped on "a
/// commit says two things of one path", publishing nothing.
#[test]
fn a_file_git_stopped_tracking_stays_out_whatever_the_rules_say_of_it() {
  for rules in ["*.log\\n!keep.log\\n", "!keep.log\\n", ""] {
    for (how, look) in [("record", ""), ("record", "--recorded"), ("snapshot", ""), ("snapshot", "--recorded")] {
      let case = format!("{}-{how}{look}", rules.len());
      let dir = adopted(&format!("untracked-negated-{case}"));
      ok(
        &dir,
        &format!("printf '{rules}' > .gitignore && echo k1 > keep.log && git add .gitignore && git add -f keep.log && git commit -qm keep"),
      );
      ok(&dir, "$NV reconcile . >/dev/null && git rm -q --cached keep.log && git commit -qm untrack && $NV reconcile . >/dev/null");
      let report = if how == "record" { "$NV record . keep.log a.txt" } else { "$NV snapshot . >/dev/null" };
      ok(&dir, &format!("echo k2 > keep.log && echo agent >> a.txt && {report}"));
      ok(&dir, &format!("$NV commit . agent {look} >/dev/null"));
      assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "a.txt", "{case}");
      assert_eq!(ok(&dir, "git status --porcelain --untracked=all"), "?? keep.log", "{case}");
      assert_eq!(ok(&dir, "cat keep.log"), "k2", "{case}");
    }
  }
}

/// Fifty-first round: a file Git's index has and its commit does not (`git add -f`, or a soft reset
/// of the commit that added it), which a rule of what is left out matches, is tracked to Git, and
/// `git commit -a` takes its edits. nv took it for ignored: an agent's reported write to it was in
/// no state, `nv commit` said nothing to commit, and `git checkout -- <file>` lost it.
#[test]
fn a_file_only_gits_index_has_is_tracked_whatever_the_rules_say() {
  for (case, look) in [("recorded", "--recorded"), ("tracked", "--tracked"), ("everywhere", "")] {
    let dir = adopted(&format!("staged-ignored-{case}"));
    ok(&dir, "echo '*.log' > .gitignore && echo 'out/' >> .gitignore && git add .gitignore && git commit -qm rules");
    for path in ["build.log", "out/o.txt"] {
      ok(&dir, &format!("mkdir -p out && echo dev > {path} && git add -f {path} && echo agent > {path} && $NV record . {path}"));
      assert!(ok(&dir, "$NV status .").contains(path), "{case} {path}");
      // Recorded, so the developer dropping the edit in Git does not lose it.
      let state = ok(&dir, &format!("$NV snapshot . {look} | grep -o '[0-9a-f]\\{{64\\}}' | head -1"));
      ok(&dir, &format!("git checkout -q -- {path}"));
      assert_eq!(
        ok(&dir, &format!("$NV checkout .nv/store {state} ../sic-{case} >/dev/null && cat ../sic-{case}/{path}; rm -rf ../sic-{case}")),
        "agent",
        "{case} {path}"
      );
      // Staged in full, it is published.
      ok(
        &dir,
        &format!("echo agent2 > {path} && git add -f {path} && $NV record . {path} && $NV commit . 'agent {path}' {look} >/dev/null"),
      );
      assert_eq!(ok(&dir, &format!("git show HEAD:{path}; git status --porcelain")), "agent2", "{case} {path}");
    }
  }
}

/// Fifty-first round: during a squash merge that applied clean, Git waits for `git commit` with no
/// `MERGE_HEAD`, and `nv commit` went ahead: it published the squash under the agent's message,
/// and the developer's commit found nothing. It waits, as a restore does.
#[test]
fn a_commit_waits_for_a_squash_merge_that_applied_clean() {
  let dir = adopted("commit-in-clean-squash");
  ok(&dir, "git checkout -qb feature && echo s > s.txt && git add s.txt && git commit -qm 'feature work' && git checkout -q main");
  ok(&dir, "git merge -q --squash feature && echo agent >> a.txt && $NV record . a.txt");
  let out = sh(&dir, "$NV commit . 'agent work'");
  assert!(!out.status.success(), "{}", text(&out));
  assert!(text(&out).contains("a squash merge"), "{}", text(&out));
  assert_eq!(ok(&dir, "git log -1 --format=%s; test -f .git/SQUASH_MSG && echo kept"), "base\nkept");
  // Concluded by the developer, the squash is theirs, and nv's commit holds the agent's edit only.
  ok(&dir, "git commit -q --no-edit && $NV commit . 'agent work' >/dev/null");
  assert_eq!(ok(&dir, "git show --name-only --format= HEAD; git log --format=%s -2 | tail -1"), "a.txt\nSquashed commit of the following:");
}

/// Fifty-second round: a squash merge whose files were put back by hand (`git restore --staged
/// --worktree .`) leaves `SQUASH_MSG`, and `nv commit` waits on it. What it said to do was to
/// abort it with Git, which has no abort for a squash: it says what concludes it and what gives it
/// up, and the second works.
#[test]
fn a_squash_merge_given_up_by_hand_says_how_to_be_done_with_it() {
  let dir = adopted("squash-given-up");
  ok(&dir, "git checkout -qb feature && echo s > s.txt && git add s.txt && git commit -qm 'feature work' && git checkout -q main");
  ok(
    &dir,
    "git merge -q --squash feature && git restore -q --staged --worktree . && test ! -e s.txt && echo agent >> a.txt && $NV record . a.txt",
  );
  let out = sh(&dir, "$NV commit . 'agent work'");
  assert!(!out.status.success(), "{}", text(&out));
  assert!(text(&out).contains("`git commit` concludes it") && text(&out).contains("`git reset`"), "{}", text(&out));
  assert!(!text(&out).contains("--abort"), "{}", text(&out));
  ok(&dir, "git reset -q && $NV commit . 'agent work' >/dev/null");
  assert_eq!(ok(&dir, "git show --name-only --format=%s HEAD"), "agent work\n\na.txt");
}

/// Fifty-second round: a file Git took off the disk (`git rm` and a commit, a switch to a branch
/// without it) and a writer then wrote again, before nv followed Git's move, was taken for one Git
/// stopped tracking: left out of every look, and its content in no state. A Git command that then
/// wrote over it (`git reset --hard`, `git switch -f`) lost it. What it holds, where that is not
/// what Git had, is kept as a state of its own and said, and it is still not published.
#[test]
fn a_file_git_removed_and_written_again_before_nv_looked_is_kept() {
  for (case, remove, overwrite) in [
    ("rm", "git rm -q f5 && git commit -qm 'drop f5'", "git reset -q --hard HEAD~1"),
    ("switch", "git switch -q side", "git switch -q -f main"),
  ] {
    let dir = adopted(&format!("rewritten-after-git-rm-{case}"));
    ok(
      &dir,
      "echo old > f5 && git add f5 && git commit -qm 'add f5' && git switch -qc side && git rm -q f5 && git commit -qm 'side drops f5' && git switch -q main && $NV reconcile . >/dev/null",
    );
    let said = ok(&dir, &format!("{remove} && echo 'agent work' > f5 && $NV record . f5 2>&1 && $NV snapshot . 2>&1"));
    ok(&dir, overwrite);
    assert_eq!(ok(&dir, "cat f5"), "old", "{case}");
    // Somewhere nv can go back to.
    let ids = ok(&dir, "$NV log . | awk '{print $NF}' | grep -E '^[0-9a-f]{64}$' | sort -u");
    let kept = ids.lines().any(|id| {
      let out = dir.join(format!("../kept-{case}-{}", &id[..12]));
      let _ = std::fs::remove_dir_all(&out);
      sh(&dir, &format!("$NV checkout .nv/store {id} {} >/dev/null 2>&1", out.display())).status.success()
        && std::fs::read_to_string(out.join("f5")).is_ok_and(|text| text == "agent work\n")
    });
    assert!(kept, "{case}: the writer's f5 is in no state: {said}");
    assert!(said.contains("f5"), "{case}: nothing said of f5: {said}");
  }
}

/// Fifty-third round: a file Git took away and a writer wrote again was kept once, when nv
/// followed Git, and every write reported after that was recorded nowhere: the path stays one Git
/// does not track, and `git switch -f` took the second write. Each write reported to such a path
/// is kept as a state of its own, never published, and the hook tells the session so.
#[test]
fn every_reported_write_to_a_file_git_took_away_is_kept() {
  let dir = adopted("rewritten-twice-after-git-rm");
  ok(
    &dir,
    "echo old > f && git add f && git commit -qm 'add f' && git switch -qc other && git switch -q main && git rm -q f && git commit -qm 'main drops f' && git switch -q other && $NV reconcile . >/dev/null",
  );
  ok(&dir, "git switch -q main && echo agent-one > f && $NV record . f && $NV snapshot . --recorded 2>&1");
  let full = std::fs::canonicalize(&dir).unwrap();
  std::fs::write(dir.join("f"), "agent-two\n").unwrap();
  let event =
    format!(r#"{{"hook_event_name":"PostToolUse","tool_name":"Edit","cwd":"{0}","tool_input":{{"file_path":"{0}/f"}}}}"#, full.display());
  std::fs::write(dir.join("../twice-event.json"), event).unwrap();
  let out = sh(&dir, "$NV hook claude < ../twice-event.json");
  assert!(out.status.success(), "{}", text(&out));
  let said = String::from_utf8_lossy(&out.stdout).into_owned();
  assert!(said.contains("additionalContext") && said.contains("kept as"), "the session is told: {said}");
  ok(&dir, "git switch -q -f other");
  assert_eq!(ok(&dir, "cat f"), "old");
  let ids = ok(&dir, "$NV log . | awk '{print $NF}' | grep -E '^[0-9a-f]{64}$' | sort -u");
  let kept = ids.lines().any(|id| {
    let out = dir.join(format!("../kept-twice-{}", &id[..12]));
    let _ = std::fs::remove_dir_all(&out);
    sh(&dir, &format!("$NV checkout .nv/store {id} {} >/dev/null 2>&1", out.display())).status.success()
      && std::fs::read_to_string(out.join("f")).is_ok_and(|f| f == "agent-two\n")
  });
  assert!(kept, "agent-two is in some state");
  // Never published.
  assert!(!text(&sh(&dir, "for c in $(git log --all --format=%H); do git show $c:f 2>/dev/null; done")).contains("agent"));
}

/// Fifty-fourth round: a write to a file Git stopped tracking that no command names was in no
/// state: one made by a shell command, which the hook takes in by looking at every file, and one
/// made while the watcher was down, which its first look takes in. Both looks passed over files
/// Git had let go of, and `git reset --hard ORIG_HEAD` took the write. A look at every file looks
/// at those too, and keeps what they hold as last round's fix keeps a reported write.
#[test]
fn a_write_nobody_named_to_a_file_git_took_away_is_kept_by_a_look_at_every_file() {
  for (name, how) in [("shell", "hook"), ("walk", "snapshot")] {
    let dir = adopted(&format!("unnamed-write-after-git-reset-{name}"));
    ok(&dir, "echo f1 > f.txt && git add f.txt && git commit -qm 'add f' && $NV reconcile . >/dev/null");
    ok(&dir, "git reset -q HEAD~1 && $NV reconcile . >/dev/null && echo unnamed > f.txt");
    if how == "hook" {
      let full = std::fs::canonicalize(&dir).unwrap();
      let event = format!(
        r#"{{"hook_event_name":"PostToolUse","tool_name":"Bash","cwd":"{}","tool_input":{{"command":"echo unnamed > f.txt"}},"tool_response":{{"stdout":""}}}}"#,
        full.display()
      );
      std::fs::write(dir.join(format!("../{name}-event.json")), event).unwrap();
      let out = sh(&dir, &format!("$NV hook claude < ../{name}-event.json"));
      assert!(out.status.success(), "{}", text(&out));
      let said = String::from_utf8_lossy(&out.stdout).into_owned();
      assert!(said.contains("kept as"), "{name}: the session is told: {said}");
    } else {
      ok(&dir, "$NV snapshot . >/dev/null");
    }
    ok(&dir, "git reset -q --hard ORIG_HEAD");
    assert_eq!(ok(&dir, "cat f.txt"), "f1");
    let ids = ok(&dir, "$NV log . | awk '{print $NF}' | grep -E '^[0-9a-f]{64}$' | sort -u");
    let kept = ids.lines().any(|id| {
      let out = dir.join(format!("../kept-unnamed-{name}-{}", &id[..12]));
      let _ = std::fs::remove_dir_all(&out);
      sh(&dir, &format!("$NV checkout .nv/store {id} {} >/dev/null 2>&1", out.display())).status.success()
        && std::fs::read_to_string(out.join("f.txt")).is_ok_and(|f| f == "unnamed\n")
    });
    assert!(kept, "{name}: the write is in some state");
    // Looked at again with nothing new, nothing more is kept.
    let before = ok(&dir, "$NV log . | wc -l");
    ok(&dir, "git reset -q HEAD~1 && $NV reconcile . >/dev/null && $NV snapshot . >/dev/null && $NV snapshot . >/dev/null");
    let after: usize = ok(&dir, "$NV log . | grep -c 'kept, not published' || true").parse().unwrap_or(0);
    assert!(after <= before.parse::<usize>().unwrap(), "{name}");
  }
}

/// A file Git stopped tracking, left on disk, and then made a directory: what is written in the
/// directory is not the file Git let go of. The rule nv keeps for the file (`/util`) matched the
/// directory too, and every file in it was left out: no snapshot, no status, nothing to commit,
/// and the next write lost the first (fifty-sixth round).
#[test]
fn a_directory_where_git_let_go_of_a_file_is_not_left_out() {
  let dir = adopted("dir-where-git-let-go-of-a-file");
  ok(&dir, "echo v1 > util && git add util && git commit -qm 'add util' && $NV reconcile . >/dev/null");
  ok(&dir, "git reset -q HEAD~1 && $NV snapshot . >/dev/null 2>&1; rm util && mkdir util && echo precious > util/mod.py");
  assert!(ok(&dir, "$NV status .").contains("util/mod.py"), "status lists it");
  ok(&dir, "$NV snapshot . >/dev/null");
  ok(&dir, "$NV commit . 'add util/' >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:util/mod.py"), "precious");
}

/// Fifty-sixth round: an edit that keeps a file's size and its time of writing (as `cp -p`,
/// `rsync -a` or `touch -r` leave it) is a change nv sees, by the time the file last changed in
/// any way, and Git does not, where it compares that time to the second or not at all
/// (`core.trustctime`). `nv commit` said "nothing to commit" and took Git's word for the file from
/// then on; with another file changed, it published that one and left the edit out unsaid. The
/// edit is committed with the rest.
#[test]
fn an_edit_that_keeps_size_and_time_is_committed_beside_git() {
  // Alone, with another edit, and with something the user staged (the commit is `--only` its paths).
  for (other, staged) in [(false, false), (true, false), (false, true)] {
    let dir = adopted(&format!("same-size-same-time-{other}-{staged}"));
    ok(&dir, "git config core.trustctime false && touch -t 202001010000 a.txt && git update-index -q --refresh");
    ok(&dir, "printf 'ONE\\ntwo\\nthree\\n' | dd of=a.txt conv=notrunc status=none && touch -t 202001010000 a.txt");
    if other {
      ok(&dir, "echo y > d/x.txt");
    }
    if staged {
      ok(&dir, "git update-index --chmod=+x d/x.txt");
    }
    let fooled = if other {
      " M d/x.txt"
    } else if staged {
      "MM d/x.txt"
    } else {
      ""
    };
    assert_eq!(String::from_utf8_lossy(&sh(&dir, "git status --porcelain").stdout).trim_end(), fooled, "Git is fooled");
    let said = ok(&dir, "$NV commit . 'edit a' 2>&1");
    assert_eq!(ok(&dir, "git show HEAD:a.txt"), "ONE\ntwo\nthree", "{said}");
    assert_eq!(
      String::from_utf8_lossy(&sh(&dir, "git status --porcelain").stdout).trim_end(),
      if staged { "MM d/x.txt" } else { "" },
      "{said}"
    );
    assert!(!ok(&dir, "$NV status . 2>&1").contains("a.txt"), "{said}");
  }
}

/// Fifty-sixth round: a tracked file outside a sparse checkout's definition, written on disk.
/// Git leaves it out of what it stages (`git add` refuses it, `git commit -a` passes over it), and
/// `nv commit` published the rest without it and said nothing; alone, Git made no commit. nv does
/// not leave a recorded edit out unsaid: it refuses, names the file and says how to commit it.
#[test]
fn an_edit_outside_the_sparse_definition_is_not_left_out_unsaid() {
  let dir = adopted("sparse-outside");
  ok(&dir, "git sparse-checkout set --no-cone /d/ && test ! -e a.txt");
  // Git takes the bit that keeps it out off a file it finds present.
  ok(&dir, "echo written > a.txt && echo y > d/x.txt && git status >/dev/null && git ls-files -t a.txt | grep -q '^H '");
  let head = ok(&dir, "git rev-parse HEAD");
  let out = sh(&dir, "$NV commit . both");
  let said = text(&out);
  assert!(!out.status.success(), "{said}");
  assert!(said.contains("a.txt") && said.contains("sparse"), "{said}");
  assert_eq!(ok(&dir, "git rev-parse HEAD"), head, "{said}");
  assert_eq!(ok(&dir, "cat a.txt"), "written");
  // Committed with Git, the rest is nv's to publish.
  ok(&dir, "git add --sparse a.txt && git commit -qm a");
  ok(&dir, "$NV commit . rest >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:d/x.txt; git show HEAD:a.txt"), "y\nwritten");
}

/// Fifty-sixth round: a linked worktree of the repository made inside the adopted directory
/// (`git worktree add wt`) is a repository of its own to Git (`?? wt/`), and its files are not
/// this one's. nv took them for this one's: `nv status` listed them, `nv commit` failed with
/// "Git did not make the commit", and a restore to before the worktree removed one of its files.
/// The `.git` file of a linked worktree names a directory with no objects of its own: they are
/// where its `commondir` says.
#[test]
fn a_linked_worktree_inside_the_directory_is_not_its_files() {
  let dir = adopted("worktree-inside");
  ok(&dir, "$NV mark . before >/dev/null && git branch b1 && git worktree add -q wt b1 && echo x > wt/a.txt");
  assert!(!ok(&dir, "$NV status . 2>&1").contains("wt/"), "status lists the worktree's files");
  ok(&dir, "echo edited > a.txt && $NV commit . edit >/dev/null");
  assert_eq!(ok(&dir, "git ls-tree -r --name-only HEAD"), "a.txt\nd/x.txt");
  ok(&dir, "$NV restore . before >/dev/null");
  assert_eq!(ok(&dir, "cat wt/a.txt; cd wt && git status --porcelain"), "x\n M a.txt");
}

/// Fifty-sixth round: `nv adopt` in a linked worktree (its `.git` a file) said the directory was
/// "not the top of a Git repository". It is the top of one; nv does not adopt it, and says so.
#[test]
fn adopting_a_linked_worktree_says_why_it_is_not_done() {
  let dir = adopted("adopt-linked-worktree");
  let _ = std::fs::remove_dir_all(dir.join("../adopt-linked-worktree-lw"));
  ok(&dir, "git branch b1 && git worktree add -q ../adopt-linked-worktree-lw b1");
  let out = sh(&dir.join("../adopt-linked-worktree-lw"), "$NV adopt .");
  let said = text(&out);
  assert!(!out.status.success(), "{said}");
  assert!(said.contains("linked worktree") && !said.contains("not the top"), "{said}");
  assert_eq!(ok(&dir.join("../adopt-linked-worktree-lw"), "ls -A"), ".git\na.txt\nd");
  ok(&dir, "git worktree remove --force ../adopt-linked-worktree-lw");
}

/// Fifty-sixth round: `nv rebuild` beside Git took in Git's commits before it refused: a command
/// that is not done here does nothing.
#[test]
fn a_rebuild_beside_git_is_refused_before_anything_is_done() {
  let dir = adopted("rebuild-refused");
  ok(&dir, "echo two > a.txt && git commit -qam two");
  let out = sh(&dir, "$NV rebuild . 1 again");
  let said = text(&out);
  assert!(!out.status.success() && said.contains("not done beside Git"), "{said}");
  assert!(!said.contains("took in"), "{said}");
}

/// Fifty-seventh round: a change to the user's file of patterns (`core.excludesFile`, or the
/// default one where the user's configuration is kept), or to the setting that names it, was not
/// a reason to look at everything for a command that trusts reported writes: a file it had left
/// out, written and reported while it was, was not committed once it was not left out.
#[test]
fn a_change_to_the_users_patterns_is_a_reason_to_look() {
  for how in ["content", "unset"] {
    let dir = adopted(&format!("users-patterns-{how}"));
    let patterns = dir.join(format!("../colocated-users-patterns-{how}.ignore"));
    std::fs::write(&patterns, "*.tmp\n").unwrap();
    ok(&dir, &format!("git config core.excludesFile '{}'", patterns.display()));
    ok(&dir, "echo x1 > x.tmp && $NV record . -- x.tmp && $NV snapshot . --recorded >/dev/null");
    match how {
      "content" => std::fs::write(&patterns, "").unwrap(),
      _ => drop(ok(&dir, "git config --unset core.excludesFile")),
    }
    ok(&dir, "$NV commit . 'with x.tmp' --recorded >/dev/null");
    assert_eq!(ok(&dir, "git show --name-only --format= HEAD"), "x.tmp", "{how}");
    let _ = std::fs::remove_file(&patterns);
  }
}

/// Fifty-seventh round: a file Git let go of, added back with `git add -N` (or `git add`) without
/// a commit, is tracked to Git again: `git commit -a` commits a write to it. nv still left it out
/// as untracked until Git's HEAD moved: `nv mark` left the write out, `nv status` showed nothing,
/// `nv commit` had nothing to commit, and a restore removed it from disk.
#[test]
fn a_file_git_tracks_again_without_a_commit_is_tracked_again() {
  for (case, add, look) in [
    ("intent-recorded", "git add -N f2.txt && echo agent > f2.txt", "--recorded"),
    ("intent-everywhere", "git add -N f2.txt && echo agent > f2.txt", ""),
    ("intent-tracked", "git add -N f2.txt && echo agent > f2.txt", "--tracked"),
    ("added-recorded", "echo agent > f2.txt && git add f2.txt", "--recorded"),
  ] {
    let dir = adopted(&format!("untracked-by-git-again-{case}"));
    ok(&dir, "echo local-only > f2.txt && git add f2.txt && git commit -qm 'add f2' && $NV reconcile . >/dev/null");
    ok(&dir, "git rm -q --cached f2.txt && git commit -qm 'stop tracking f2' && $NV snapshot . >/dev/null 2>&1");
    ok(&dir, &format!("{add} && $NV record . f2.txt"));
    assert!(ok(&dir, "$NV status . 2>/dev/null").contains("f2.txt"), "{case}");
    let state = ok(&dir, &format!("$NV mark . m2 {look} 2>/dev/null | grep -o '[0-9a-f]\\{{64\\}}' | head -1"));
    assert_eq!(
      ok(&dir, &format!("$NV checkout .nv/store {state} ../ga-{case} >/dev/null && cat ../ga-{case}/f2.txt; rm -rf ../ga-{case}")),
      "agent",
      "{case}"
    );
    ok(&dir, &format!("$NV commit . 'agent f2' {look} >/dev/null"));
    assert_eq!(ok(&dir, "git show HEAD:f2.txt; git status --porcelain"), "agent", "{case}");
  }
}

/// Fifty-seventh round: a tree Git holds and would not write today (a name twice, names out of
/// order, a mode with a zero before it, as old histories have) was taken in by following Git or by
/// adopting a history that had it: its commit had a Git id no tree of nv's gives back, and from
/// then on `nv verify` failed and every `nv export` was refused, whatever Git did next. It is a
/// commit nv cannot take in: stood on, nothing of it stored.
#[test]
fn a_tree_git_would_not_write_today_is_stood_on_not_taken_in() {
  for (case, entries) in [
    ("twice", "100644 a.txt A1;100644 a.txt B1"),
    ("unsorted", "100644 b.txt B1;100644 a.txt A1"),
    ("zero-padded", "100644 a.txt A1;0100644 b.txt B1"),
  ] {
    for how in ["follow", "adopt"] {
      let name = format!("odd-tree-{case}-{how}");
      let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("colocated-{name}"));
      let _ = std::fs::remove_dir_all(&dir);
      std::fs::create_dir_all(&dir).unwrap();
      ok(&dir, "git init -q -b main . && echo a > a.txt && git add -A && git commit -qm base");
      if how == "follow" {
        ok(&dir, "$NV adopt . >/dev/null");
      }
      let script = format!(
        "A1=$(git rev-parse HEAD:a.txt) && B1=$(echo b | git hash-object -w --stdin) && \
         t=$(python3 -I -c 'import sys\nout=b\"\"\nfor e in sys.argv[1].split(\";\"):\n  m,n,h=e.split(\" \")\n  out+=m.encode()+b\" \"+n.encode()+b\"\\0\"+bytes.fromhex(h)\nsys.stdout.buffer.write(out)' \"$(echo '{entries}' | sed \"s/A1/$A1/g; s/B1/$B1/g\")\" | git hash-object -t tree -w --stdin --literally) && \
         c=$(printf \"tree $t\\nparent $(git rev-parse HEAD)\\nauthor A <a@x> 1700000000 +0000\\ncommitter A <a@x> 1700000000 +0000\\n\\nodd\\n\" | git hash-object -t commit -w --stdin --literally) && \
         git reset -q --hard $c && echo next >> a.txt && git commit -qam next"
      );
      ok(&dir, &script);
      let said = if how == "adopt" { ok(&dir, "$NV adopt . 2>&1") } else { ok(&dir, "$NV reconcile . 2>&1") };
      assert!(said.contains("cannot take in"), "{name}: {said}");
      assert!(ok(&dir, "$NV verify .nv/store; echo rc=$?").ends_with("rc=0"), "{name}");
      // Git moved back before it, nv takes in the rest, and exports it.
      ok(&dir, "git reset -q --hard HEAD~2 && $NV reconcile . >/dev/null 2>&1 && git init -q --bare ../exp-$(basename $PWD)");
      assert!(
        ok(&dir, "$NV export . ../exp-$(basename $PWD) main >/dev/null 2>&1; echo rc=$?; rm -rf ../exp-$(basename $PWD)").ends_with("rc=0"),
        "{name}"
      );
      assert!(ok(&dir, "$NV verify .nv/store; echo rc=$?").ends_with("rc=0"), "{name}");
    }
  }
}

/// Sixty-fifth round: the workspace was moved while the pre-commit hook of `nv commit` ran. Git
/// reads the index again after its hook, by the name it was handed; under the old path there was
/// none, and Git committed an empty tree, which removed every file, and nv published it.
#[test]
#[cfg(target_os = "linux")]
fn a_commit_whose_workspace_is_moved_while_its_hook_runs_holds_every_file() {
  let dir = adopted("moved-in-hook");
  let moved = dir.with_file_name("colocated-moved-in-hook-moved");
  let _ = std::fs::remove_dir_all(&moved);
  ok(&dir, &format!("printf '#!/bin/sh\\nmv \"$PWD\" {}\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit", moved.display()));
  let said = text(&sh(&dir, "echo four >> a.txt && $NV commit . 'moved meanwhile'"));
  assert!(moved.join(".git").exists(), "the hook did not move the workspace");
  assert_eq!(ok(&moved, "git ls-tree -r --name-only HEAD"), "a.txt\nd/x.txt", "{}", ok(&moved, "git log --stat --format=%s"));
  // Sixty-sixth round: Git made the commit where the workspace went, and nv said it had not, and
  // that Git's index was as it was, where it was at the commit before: a `git commit` the user
  // made on that word took back the commit's files.
  assert_eq!(ok(&moved, "git log -1 --format=%s"), "moved meanwhile");
  assert!(!said.contains("did not make the commit"), "{said}");
  assert!(said.contains("was moved") && said.contains("nv check"), "{said}");
}

/// Sixty-fifth round: with a blob replaced (`git replace`), nv took the replacement in as the
/// commit's content: it published `fake` under a commit whose Git id says `real`, and the ref got
/// another Git id for it. A replacement is a way for a person to look at history; what a commit holds
/// is what its tree names, as `git push` sends it.
#[test]
fn a_replaced_object_is_not_what_a_commit_holds() {
  let dir = adopted("replaced");
  ok(
    &dir,
    "echo real > r && git add r && git commit -q -m real && git replace $(git rev-parse HEAD:r) $(echo fake | git hash-object -w --stdin)",
  );
  ok(&dir, "$NV reconcile .");
  let out = dir.with_file_name("colocated-replaced-out");
  let _ = std::fs::remove_dir_all(&out);
  ok(&dir, &format!("$NV checkout .nv/store $(sed -n 's/^base //p' .nv/workspace) {}", out.display()));
  assert_eq!(std::fs::read_to_string(out.join("r")).unwrap(), "real\n");
  assert_eq!(ok(&dir, "$NV git rev-parse HEAD"), ok(&dir, "git rev-parse HEAD"));
}

/// Seventy-eighth round: a state named wrongly (`nosuch`, too short an id, a name `mark` cannot
/// give) is refused before Git's moves are taken in: given wrongly, the command does nothing.
#[test]
fn a_state_named_wrongly_is_refused_before_git_is_followed() {
  let dir = adopted("named-wrongly");
  ok(&dir, "echo two > a.txt && git commit -qam raw");
  let before = ok(&dir, "cat .nv/workspace; git for-each-ref; git rev-parse HEAD");
  for (command, says) in [
    ("since . nosuch", "is not a name"),
    ("restore . nosuch", "is not a name"),
    ("restore . abc", "too short"),
    ("since . ~01", "is not a name"),
    ("mark . base", "cannot be a name"),
    ("mark . ../x", "cannot be a name"),
  ] {
    let out = sh(&dir, &format!("$NV {command}"));
    let said = text(&out);
    assert_eq!(out.status.code(), Some(2), "{command}: {said}");
    assert!(said.contains(says) && !said.contains("took in"), "{command}: {said}");
    assert_eq!(ok(&dir, "cat .nv/workspace; git for-each-ref; git rev-parse HEAD"), before, "{command}");
  }
  // Named rightly, it goes on, and takes Git's commit in first.
  assert!(text(&sh(&dir, "$NV since . base")).contains("took in"));
}
