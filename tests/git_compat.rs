//! Scripts written for Git, run under Git and under `nv git`, compared.
//! The cases, the list of them and the list of commands that must be refused
//! are plain files; `tools/git-compat.sh` is the runner and prints the table.

mod common;

use std::process::Command;

#[test]
fn nv_speaks_the_everyday_git_commands_and_refuses_the_rest() {
  let out = Command::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tools/git-compat.sh"))
    .arg(env!("CARGO_BIN_EXE_nv"))
    .output()
    .expect("the runner starts");
  let report = String::from_utf8_lossy(&out.stdout);
  assert!(out.status.success(), "{report}{}", String::from_utf8_lossy(&out.stderr));
  // Every listed case ran and agreed, and every listed command was refused.
  let listed = |file: &str| {
    std::fs::read_to_string(format!("{}/tools/{file}", env!("CARGO_MANIFEST_DIR")))
      .unwrap()
      .lines()
      .filter(|l| !l.is_empty() && !l.starts_with('#'))
      .count()
  };
  let reads = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/git-compat/reads")).unwrap().count();
  // A case that needs a newer Git than the one here is passed over, and says so.
  let skipped = report.lines().filter(|l| l.starts_with("skipped ")).count();
  assert_eq!(report.lines().filter(|l| l.starts_with("ok ")).count() + skipped, listed("git-compat-allowlist.txt") + reads, "{report}");
  assert!(report.contains(&format!("refused  {} commands", listed("git-compat-unsupported.txt"))), "{report}");
}

/// Counts that are not numbers are refused, as newer Git refuses them: Git 2.43 takes them, so
/// the case that compares nv with the Git on the machine cannot hold this (mizchi/newvcs#16).
#[test]
fn a_count_that_is_not_a_number_is_refused() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("count");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let git = |args: &[&str]| {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nv"));
    command.arg("git").args(args).current_dir(&dir).env("GIT_AUTHOR_NAME", "a").env("GIT_AUTHOR_EMAIL", "a@example.com");
    command.env("GIT_COMMITTER_NAME", "c").env("GIT_COMMITTER_EMAIL", "c@example.com");
    common::bounded(&mut command)
  };
  assert!(git(&["init", "-q", "-b", "main"]).status.success());
  std::fs::write(dir.join("a.txt"), "a\n").unwrap();
  assert!(git(&["add", "a.txt"]).status.success());
  assert!(git(&["commit", "-q", "-m", "one"]).status.success());
  for count in ["abc", "99999999999999999999"] {
    assert_eq!(git(&["log", "-n", count]).status.code(), Some(128), "log -n {count}");
  }
  // Below zero is no limit, in every Git.
  assert_eq!(String::from_utf8_lossy(&git(&["log", "--format=%s", "-n", "-1"]).stdout), "one\n");
}

/// `git fsck` says nothing about a sound repository; this is the other half.
#[test]
fn fsck_finds_an_object_that_is_not_what_its_name_says() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("fsck");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let git = |args: &[&str]| {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nv"));
    command.arg("git").args(args).current_dir(&dir).env("GIT_AUTHOR_NAME", "a").env("GIT_AUTHOR_EMAIL", "a@example.com");
    command.env("GIT_COMMITTER_NAME", "c").env("GIT_COMMITTER_EMAIL", "c@example.com");
    common::bounded(&mut command)
  };
  assert!(git(&["init", "-q", "-b", "main"]).status.success());
  let text: String = (0..400u32).map(|i| format!("line {i} of a file\n")).collect();
  std::fs::write(dir.join("file.txt"), &text).unwrap();
  assert!(git(&["add", "-A"]).status.success());
  assert!(git(&["commit", "-q", "-m", "one"]).status.success());
  let sound = git(&["fsck"]);
  assert!(sound.status.success() && sound.stdout.is_empty() && sound.stderr.is_empty(), "{sound:?}");

  // One byte changed on disk, wherever it falls: in an object's content it
  // no longer hashes to its name, in a record's header the objects after it are lost.
  let segment = dir.join(".nv/store/objects.seg");
  let original = std::fs::read(&segment).unwrap();
  for at in [original.len() / 4, original.len() / 2, original.len() - 3] {
    let mut bytes = original.clone();
    bytes[at] ^= 1;
    std::fs::write(&segment, &bytes).unwrap();
    let damaged = git(&["fsck"]);
    assert!(!damaged.status.success(), "a flipped byte at {at} went unnoticed");
    assert!(String::from_utf8_lossy(&damaged.stderr).contains("error: "), "{damaged:?}");
    // Looking did not make it worse: the file is as it was damaged, and reading commands leave it so.
    git(&["status", "--porcelain"]);
    git(&["log", "--oneline"]);
    assert_eq!(std::fs::read(&segment).unwrap(), bytes, "a read-only command changed a damaged store");
  }
  // Put right again, it is sound again.
  std::fs::write(&segment, &original).unwrap();
  assert!(git(&["fsck"]).status.success());
}

/// A tag may name a file, and a branch may not: `fsck` says so of a branch that does, as Git says
/// it, and of the tag nothing (a review of the thirty-second round's pull request: once a tag
/// could name a file, so could a branch, and `fsck` found nothing wrong).
#[test]
fn fsck_finds_a_branch_that_names_a_file() {
  let sh = nv_sh("fsck-branch-of-a-file");
  let (code, said) = sh(
    r#"set -e
git init -q -b main up && cd up && echo a > f && git add f && git commit -q -m one && git tag file HEAD:f && cd ..
$NV git clone -q up w && cd w
$NV git fsck && echo sound
mkdir -p .nv/store/refs/remotes/origin && cp .nv/store/refs/tags/file .nv/store/refs/remotes/origin/file
$NV git fsck && echo "sound with origin's"
cp .nv/store/refs/tags/file .nv/store/refs/heads/broken
set +e
$NV git fsck 2>&1; echo "fsck: $?"
"#,
  );
  assert_eq!(code, Some(0), "{said}");
  assert!(said.contains("sound\nsound with origin's\n"), "{said}");
  assert!(said.ends_with("error: refs/heads/broken: not a commit\nfsck: 8\n"), "{said}");
}

/// A tag of the name of a branch only origin has: Git checks the tag out with no branch, which nv
/// does not do, and `switch` says a branch is expected (fourth pass: nv made the branch).
#[test]
fn a_tag_named_like_a_branch_of_origins_is_not_that_branch() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("tag-like-origin");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    common::bounded(&mut command)
  };
  let setup = "git init -q --bare -b main o.git && git clone -q o.git s 2>/dev/null && cd s && echo a > a.txt && git add a.txt && git commit -qm a \
    && git push -q origin main 2>/dev/null && git checkout -q -b dev && echo d > d.txt && git add d.txt && git commit -qm d && git push -q origin dev 2>/dev/null \
    && cd .. && $NV git clone -q o.git w && cd w && $NV git tag dev main";
  assert!(sh(setup).status.success());
  let checkout = sh("cd w && $NV git checkout -q dev");
  assert_eq!(checkout.status.code(), Some(125), "{checkout:?}");
  let switch = sh("cd w && $NV git switch -q dev");
  assert_eq!(switch.status.code(), Some(128), "{switch:?}");
  assert!(String::from_utf8_lossy(&switch.stderr).contains("a branch is expected, got tag 'dev'"), "{switch:?}");
  let after = sh("cd w && $NV git branch --show-current && $NV git branch && ls");
  assert_eq!(String::from_utf8_lossy(&after.stdout), "main\n* main\na.txt\n");
}

/// A `commit -a` refused for a date nv does not read stages nothing, as one Git refuses does not
/// (fifth pass: the files were left staged, and the next commit of others published them).
#[test]
fn a_refused_commit_stages_nothing() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("refused-commit-a");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    common::bounded(&mut command)
  };
  assert!(sh("$NV git init -q -b main && echo a > a.txt && $NV git add a.txt && $NV git commit -qm a && echo b >> a.txt").status.success());
  let refused = sh("GIT_AUTHOR_DATE='Nov 14 2023 22:13:20 +0100' $NV git commit -qam b");
  assert_eq!(refused.status.code(), Some(125), "{refused:?}");
  assert_eq!(String::from_utf8_lossy(&sh("$NV git status --short").stdout), " M a.txt\n");
}

/// A file of the tree is made where no file of the tree can be, and put in place whole: a name as
/// long as a file system takes is written, and a checkout killed part-way leaves nothing in the
/// tree to be committed (sixth pass: a name beside the file was too long, and was left behind).
#[test]
fn a_file_is_made_out_of_the_tree_and_put_in_place() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("made-out-of-the-tree");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    common::bounded(&mut command)
  };
  let long = "n".repeat(255);
  let made = sh(&format!(
    "$NV git init -q -b main && echo a > {long} && for k in $(seq 1 30); do head -c 400000 /dev/zero | tr '\\0' a > big$k; done && $NV git add -A && $NV git commit -qm a && $NV git branch o \
     && echo b > {long} && for k in $(seq 1 30); do head -c 400000 /dev/zero | tr '\\0' b > big$k; done && $NV git commit -qam b && $NV git checkout -q o && cat {long} && $NV git checkout -q main && cat {long}"
  ));
  assert!(made.status.success(), "{made:?}");
  assert_eq!(String::from_utf8_lossy(&made.stdout), "a\nb\n");
  for round in 0..20 {
    sh(&format!(
      "$NV git checkout -q o >/dev/null 2>&1 & p=$!; perl -e 'select(undef,undef,undef,{}/1000)'; kill -9 $p 2>/dev/null; wait $p 2>/dev/null; true",
      2 + round * 3
    ));
    let left = sh("ls -a | grep -v '^\\.nv$' | grep '^\\.' | grep -v '^\\.\\.\\?$'; true");
    assert_eq!(String::from_utf8_lossy(&left.stdout), "", "a killed checkout left this in the tree");
    sh("$NV git reset -q --hard >/dev/null 2>&1; $NV git checkout -q main >/dev/null 2>&1; $NV git reset -q --hard >/dev/null 2>&1");
  }
}

/// Killed half-way, `switch`, `reset --hard` and `merge` left some files of the other commit with
/// nothing to say so, and a commit would have taken them for edits (mizchi/newvcs#12). Each now
/// notes what it is going to do before its first file, and the next `nv git` command that writes
/// finishes it, keeping an edit made in between; nothing is recorded until then.
#[test]
fn a_move_killed_half_way_is_finished_by_the_next_command() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("killed-moves");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    // Killed, as a shell that waited for it says so: a shell that runs the command in its own
    // place (macOS's) leaves only the signal.
    use std::os::unix::process::ExitStatusExt;
    let code = out.status.code().or(out.status.signal().map(|signal| 128 + signal));
    (code, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
  };
  let ok = |script: &str| {
    let (code, out, err) = sh(script);
    assert_eq!(code, Some(0), "{script}\n{out}{err}");
    out
  };
  // Two branches that differ in four files: one changed, one changed, one gone, one new.
  ok(
    "$NV git init -q -b main && echo 1 > a.txt && echo 1 > b.txt && echo 1 > c.txt && $NV git add -A && $NV git commit -qm one \
      && $NV git switch -qc other && echo 2 > a.txt && echo 2 > b.txt && $NV git rm -q c.txt && echo 2 > d.txt && $NV git add -A \
      && $NV git commit -qm two && $NV git switch -q main",
  );
  let files = || ok("for f in a b c d; do printf '%s:' $f; cat $f.txt 2>/dev/null || echo none; done");

  // A switch killed once it removed the first file.
  let (code, ..) = sh("NV_DIE_AT=git-move-file $NV git switch -q other");
  assert_eq!(code, Some(137), "the switch was killed");
  assert_eq!(files(), "a:1\nb:1\nc:none\nd:none\n", "half-way: the file that goes is gone, nothing else written");
  // Nothing is recorded from the half-moved files, and a look says what happened.
  let (code, _, err) = sh("$NV snapshot .");
  assert_ne!(code, Some(0), "a snapshot of the half-moved files is refused");
  assert!(err.contains("cut short"), "{err}");
  let (_, _, err) = sh("$NV git status --porcelain");
  assert!(err.contains("cut short"), "a look says so: {err}");
  // An edit made in between stays, on top of where the switch went.
  ok("echo mine > b.txt");
  let (code, _, err) = sh("$NV git reset -q");
  assert_eq!(code, Some(0), "{err}");
  assert!(err.contains("finished"), "the next command says it finished the switch: {err}");
  assert_eq!(files(), "a:2\nb:mine\nc:none\nd:2\n");
  assert_eq!(ok("$NV git rev-parse --abbrev-ref HEAD"), "other\n");
  assert_eq!(ok("$NV git status --porcelain"), " M b.txt\n");
  ok("$NV git checkout -q -- b.txt && $NV git switch -q main");

  // Killed after the workspace's commit was saved, before the branch moved.
  let (code, ..) = sh("NV_DIE_AT=git-move-head $NV git switch -q other");
  assert_eq!(code, Some(137));
  ok("$NV git add -A");
  assert_eq!(files(), "a:2\nb:2\nc:none\nd:2\n");
  assert_eq!(ok("$NV git rev-parse --abbrev-ref HEAD"), "other\n");
  assert_eq!(ok("$NV git status --porcelain"), "");
  ok("$NV git switch -q main");

  // A hard reset to the other branch, with an edit and an added file it discards.
  ok("echo edit > a.txt && echo e > e.txt && $NV git add e.txt");
  let main = ok("$NV git rev-parse main");
  let other = ok("$NV git rev-parse other");
  let (code, ..) = sh("NV_DIE_AT=git-move-file $NV git reset -q --hard other");
  assert_eq!(code, Some(137));
  assert_eq!(ok("$NV git rev-parse main"), main, "the branch has not moved yet");
  ok("$NV git add -A");
  assert_eq!(files(), "a:2\nb:2\nc:none\nd:2\n");
  assert!(!dir.join("e.txt").exists(), "what was added and in no commit is gone");
  assert_eq!(ok("$NV git rev-parse main"), other, "the branch moved where the reset meant");
  assert_eq!(ok("$NV git status --porcelain"), "");
  ok("$NV git reset -q --hard HEAD~1");

  // A merge killed half-way: main has a commit of its own, so it is a merge commit.
  ok("echo 3 > f.txt && $NV git add f.txt && $NV git commit -qm three");
  let (code, ..) = sh("NV_DIE_AT=git-move-file $NV git merge -q other -m merged");
  assert_eq!(code, Some(137));
  ok("$NV git add -A");
  assert_eq!(files(), "a:2\nb:2\nc:none\nd:2\n");
  assert_eq!(ok("$NV git log -1 --format=%s%n%p | wc -w").trim(), "3", "the merge commit, with its two parents");
  assert_eq!(ok("$NV git status --porcelain"), "");
}

/// `commit -a` stages every tracked file as it is on disk before it makes the commit. Killed in
/// between, it left them staged with no commit made, and the next commit, of something else,
/// published them under its own message (forty-fifth round). Git stages them in an index of its
/// own, which a kill leaves behind: the index is as it was. So is nv's, once the next command
/// holds the workspace.
#[test]
fn a_commit_all_killed_before_its_commit_leaves_the_staging_as_it_was() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("killed-commit-all");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    use std::os::unix::process::ExitStatusExt;
    let code = out.status.code().or(out.status.signal().map(|signal| 128 + signal));
    (code, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
  };
  let ok = |script: &str| {
    let (code, out, err) = sh(script);
    assert_eq!(code, Some(0), "{script}\n{out}{err}");
    out
  };
  ok("$NV git init -q -b main && echo 1 > f && echo 2 > y && echo 3 > s && $NV git add -A && $NV git commit -qm first");
  // Something staged before, which stays staged.
  ok("echo staged > s && $NV git add s && rm y && echo changed > f");
  let (code, ..) = sh("NV_DIE_AT=commit-all-staged $NV git commit -qam second");
  assert_eq!(code, Some(137), "the commit was killed");
  assert_eq!(ok("$NV git log --format=%s"), "first\n", "no commit was made");
  assert_eq!(ok("$NV git status --short"), " M f\nM  s\n D y\n", "what -a staged is not staged");
  // The next commit is of what it was given and of nothing else.
  ok("echo new > g && $NV git add g && $NV git commit -qm 'add g'");
  assert_eq!(ok("$NV git show --name-status --format=%s HEAD"), "add g\n\nA\tg\nM\ts\n");
  assert_eq!(ok("$NV git status --short"), " M f\n D y\n");

  // Killed once the commit is made: what -a staged is in it, and nothing is put back.
  let (code, ..) = sh("NV_DIE_AT=commit-all-made $NV git commit -qam third");
  assert_eq!(code, Some(137), "the commit was killed");
  assert_eq!(ok("$NV git log --format=%s"), "third\nadd g\nfirst\n");
  assert_eq!(ok("$NV git status --short"), "");
  assert!(!dir.join(".nv").join("git-commit-all").exists(), "the note of it is gone");
}

/// Killed once the commit was the head and its index written, and before it let go of what it
/// committed (ninety-third round): what was staged stayed staged, a `switch` carried it to another
/// branch and the next commit there put this branch's edits on it; a merge's note stayed, and the
/// next commit was a second, empty merge. Both are the commit's, as Git's index would have them.
#[test]
fn a_commit_killed_after_it_was_made_leaves_nothing_staged_and_no_merge() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("killed-commit-let-go");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
      ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    use std::os::unix::process::ExitStatusExt;
    let code = out.status.code().or(out.status.signal().map(|signal| 128 + signal));
    (code, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
  };
  let ok = |script: &str| {
    let (code, out, err) = sh(script);
    assert_eq!(code, Some(0), "{script}\n{out}{err}");
    out
  };
  ok("$NV git init -q -b main && echo a > a && echo b > b && $NV git add -A && $NV git commit -qm c1 && $NV git branch o");
  ok("echo b2 > b && echo e > e && $NV git add b e");
  let (code, ..) = sh("NV_DIE_AT=commit-all-made $NV git commit -qm g2");
  assert_eq!(code, Some(137), "the commit was killed");
  // And a command that records in between (ninety-fourth round: it let go of the commit's note,
  // and what the commit took was staged again).
  ok("echo t > t && $NV snapshot . >/dev/null && rm t");
  assert_eq!(ok("$NV git log --format=%s"), "g2\nc1\n");
  assert_eq!(ok("$NV git status --short"), "");
  ok("$NV git switch -q o");
  assert_eq!(ok("$NV git status --short"), "", "the staging of main's commit is carried to o");
  let (code, out, _) = sh("$NV git commit -qm x");
  assert_eq!(code, Some(1), "a commit made on o of what nobody staged there: {out}");
  assert_eq!(ok("$NV git ls-tree -r --name-only HEAD"), "a\nb\n");

  // A merge that stopped, settled and committed, killed once its commit is made.
  ok("echo ao > a && $NV git commit -qam co && $NV git switch -q main && echo am > a && $NV git commit -qam cm");
  let (code, ..) = sh("$NV git merge -q o");
  assert_eq!(code, Some(1), "the merge stops");
  ok("echo resolved > a && $NV git add a");
  let (code, ..) = sh("NV_DIE_AT=commit-all-made $NV git commit -qm m");
  assert_eq!(code, Some(137), "the commit was killed");
  ok("echo t > t && $NV snapshot . >/dev/null && rm t");
  assert_eq!(ok("$NV git log -1 --format=%s%n%p | wc -w").trim(), "3", "the merge commit, with its two parents");
  assert!(!ok("$NV git status").contains("merging"), "the merge is concluded");
  let (code, out, err) = sh("$NV git merge o");
  assert_eq!(code, Some(0), "{out}{err}");
  assert_eq!(out, "Already up to date.\n");
  let (code, out, _) = sh("$NV git commit -qm again");
  assert_eq!(code, Some(1), "a second, empty merge: {out}");
  assert_eq!(ok("$NV git log --format=%s"), "m\ncm\nco\ng2\nc1\n");
}

/// A move killed after it removed a file and before it removed the directory that file left
/// empty: the command that finishes it finds the file gone, and the directory goes too
/// (seventeenth round, C6: an empty `d2/` stayed, which the move it was meant to be leaves no
/// trace of).
#[test]
fn a_move_finished_after_a_kill_leaves_no_empty_directory() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("killed-move-dir");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    use std::os::unix::process::ExitStatusExt;
    let code = out.status.code().or(out.status.signal().map(|signal| 128 + signal));
    (code, String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
  };
  let ok = |script: &str| {
    let (code, out, err) = sh(script);
    assert_eq!(code, Some(0), "{script}\n{out}{err}");
    out
  };
  ok(
    "$NV git init -q -b main && echo 1 > a.txt && mkdir d2 && echo 1 > d2/f && $NV git add -A && $NV git commit -qm one \
      && $NV git switch -qc other && $NV git rm -q d2/f && echo 2 > a.txt && $NV git commit -qam two && $NV git switch -q main",
  );
  assert!(dir.join("d2/f").exists());
  let (code, ..) = sh("NV_DIE_AT=unplace-file $NV git switch -q other");
  assert_eq!(code, Some(137), "the switch was killed");
  assert!(!dir.join("d2/f").exists() && dir.join("d2").is_dir(), "killed between the file and its directory");
  let (code, _, err) = sh("$NV git reset -q");
  assert_eq!(code, Some(0), "{err}");
  assert!(!dir.join("d2").exists(), "the directory the move left empty is gone");
  assert_eq!(ok("$NV git status --porcelain; cat a.txt"), "2\n");
}

/// One side of a merge moved a file and the other removed it, or moved it elsewhere: Git stops
/// with a conflict (`rename/delete`, `rename/rename`) whose index entries nv does not keep. nv
/// refuses the merge as one it does not speak, with the repository as it was (fifteenth round:
/// the merge was made, the removal or one of the moves silently dropped).
#[test]
fn a_file_moved_on_one_side_and_removed_or_moved_elsewhere_on_the_other_is_refused() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("rename-delete");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    common::bounded(&mut command)
  };
  let ok = |script: &str| {
    let out = sh(script);
    assert!(out.status.success(), "{script}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
  };
  for (name, ours, theirs) in [
    ("moved-removed", "mv x y", "rm x"),
    ("removed-moved", "rm x", "mv x y"),
    ("moved-twice", "mv x y", "mv x z"),
    ("moved-edited-removed", "mv x y && echo five >> y", "rm x"),
  ] {
    ok(&format!(
      "mkdir {name} && cd {name} && $NV git init -q -b main && printf 'one\\ntwo\\nthree\\nfour\\n' > x && echo keep > k \
       && $NV git add -A && $NV git commit -qm base && $NV git branch other && {ours} && $NV git add -A && $NV git commit -qm ours \
       && $NV git checkout -q other && {theirs} && $NV git add -A && $NV git commit -qm theirs && $NV git checkout -q main"
    ));
    let look = format!("cd {name} && $NV git status --porcelain && $NV git log --format=%s%n%p && ls && cat *");
    let before = ok(&look);
    let refused = sh(&format!("cd {name} && $NV git merge -m merged other"));
    assert_eq!(refused.status.code(), Some(125), "{name}: {refused:?}");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("not supported"), "{name}: {refused:?}");
    assert_eq!(ok(&look), before, "{name}: the repository changed while refusing");
  }
}

/// One side of a merge moved a directory whole and the other added a file to it: Git sees the
/// A path added well below a tracked file that is now a directory, the file being the last the
/// index has: Git keeps the file in the index beside what was added, and refuses the commit for
/// it. nv refuses the `add`, with the index as it was (twenty-fifth round: nv staged the file's
/// removal and made a commit Git does not make).
#[test]
fn an_add_below_the_last_tracked_file_made_a_directory_is_refused() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("add-below-last-file");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    common::bounded(&mut command)
  };
  let out = sh(
    "$NV git init -q -b main . && echo x > d && $NV git add d && $NV git commit -qm one && rm d && mkdir -p d/sub && echo y > d/sub/h.txt && $NV git add d/sub/h.txt",
  );
  assert_eq!(out.status.code(), Some(125), "{out:?}");
  assert!(String::from_utf8_lossy(&out.stderr).contains("not supported"), "{out:?}");
  let status = sh("$NV git status --porcelain");
  assert_eq!(String::from_utf8_lossy(&status.stdout), " D d\n", "the index is as it was, as Git shows it");
}
/// directory renamed, and stops with a conflict (`file location`) whose entries in the index nv
/// does not keep. nv refuses the merge, with the repository as it was (twenty-fourth round: the
/// merge was made, and the file left in a directory the other side no longer had). A directory
/// removed rather than moved is no rename: the file added to it is merged, as Git merges it.
#[test]
fn a_file_added_to_a_directory_the_other_side_moved_is_refused() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("directory-rename");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    common::bounded(&mut command)
  };
  let ok = |script: &str| {
    let out = sh(script);
    assert!(out.status.success(), "{script}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
  };
  let moved = "mkdir new && $NV git mv old/x new/x && $NV git mv old/y new/y";
  let added = "echo added > old/added && $NV git add old/added";
  for (name, ours, theirs, refused) in [
    ("they-add", moved, added, true),
    ("we-add", added, moved, true),
    ("deeper", "mkdir -p top/new && $NV git mv old/x top/new/x && $NV git mv old/y top/new/y", added, true),
    ("removed", "$NV git rm -qr old", added, false),
  ] {
    ok(&format!(
      "mkdir {name} && cd {name} && $NV git init -q -b main && mkdir old && seq 1 9 > old/x && seq 11 19 > old/y && echo k > keep \
       && $NV git add -A && $NV git commit -qm base && $NV git branch other && {ours} && $NV git commit -qm ours \
       && $NV git checkout -q other && {theirs} && $NV git commit -qm theirs && $NV git checkout -q main"
    ));
    let look = format!(
      "cd {name} && $NV git status --porcelain && $NV git log --format=%s%n%p && find . -path ./.nv -prune -o -type f -print | sort"
    );
    let before = ok(&look);
    let merged = sh(&format!("cd {name} && $NV git merge -m merged other"));
    if refused {
      assert_eq!(merged.status.code(), Some(125), "{name}: {merged:?}");
      assert!(String::from_utf8_lossy(&merged.stderr).contains("not supported"), "{name}: {merged:?}");
      assert_eq!(ok(&look), before, "{name}: the repository changed while refusing");
    } else {
      assert_eq!(merged.status.code(), Some(0), "{name}: {merged:?}");
      assert!(dir.join(name).join("old/added").is_file(), "{name}");
    }
  }
}

/// Where `nv git` answers itself, a file it was told to add is tracked to a look at the tracked
/// files, as it is to `git commit -a`: the state such a look records has it, and going back to
/// that state removes nothing (fifteenth round, found beside Git and so here too: the state had
/// no such file, and going back to it removed the file from the disk).
#[test]
fn a_file_added_with_nv_git_is_tracked_to_a_look_at_the_tracked_files() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("added-is-tracked");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    assert!(out.status.success(), "{script}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
  };
  sh("$NV git init -q -b main && echo a > a.txt && $NV git add a.txt && $NV git commit -qm one");
  sh("echo new > new.txt && $NV git add new.txt");
  let said = sh("$NV snapshot . --tracked && $NV restore . '~0'");
  assert!(said.contains("0 files written, 0 removed"), "{said}");
  assert_eq!(sh("$NV git status --porcelain; cat new.txt"), "A  new.txt\nnew\n");
}

/// `blame` answers only for a file as committed, and does not follow a file a commit moved,
/// where Git would: each is refused as not supported, not answered otherwise.
#[test]
fn blame_refuses_what_it_does_not_answer_as_git() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("blame-refused");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let git = |args: &[&str]| {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nv"));
    command.arg("git").args(args).current_dir(&dir).env("GIT_AUTHOR_NAME", "a").env("GIT_AUTHOR_EMAIL", "a@example.com");
    command.env("GIT_COMMITTER_NAME", "c").env("GIT_COMMITTER_EMAIL", "c@example.com");
    common::bounded(&mut command)
  };
  assert!(git(&["init", "-q", "-b", "main"]).status.success());
  std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
  assert!(git(&["add", "a.txt"]).status.success());
  assert!(git(&["commit", "-q", "-m", "one"]).status.success());
  assert!(git(&["blame", "a.txt"]).status.success());
  // Changed on disk and not committed: refused, and blamed as committed when asked so.
  std::fs::write(dir.join("a.txt"), "one\n2\n").unwrap();
  let out = git(&["blame", "a.txt"]);
  assert_eq!(out.status.code(), Some(125), "{}", String::from_utf8_lossy(&out.stdout));
  assert!(String::from_utf8_lossy(&out.stderr).contains("not supported"));
  let out = git(&["blame", "HEAD", "--", "a.txt"]);
  assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).lines().nth(1).is_some_and(|l| l.ends_with(") two")));
  // Moved by a commit: followed across the move, as Git follows it (case 113).
  std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
  assert!(git(&["mv", "a.txt", "b.txt"]).status.success());
  assert!(git(&["commit", "-q", "-m", "moved"]).status.success());
  let out = git(&["blame", "b.txt"]);
  assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).lines().all(|l| l.contains(" a.txt ")), "{out:?}");
}

/// A commit killed once the workspace names it and before the index has its entries: the next
/// command takes the index to have them, and a `reset --hard` leaves the files the commit's
/// (seventeenth round: the index's old entries were written back over the committed files, and
/// the files of the commit before were then taken for HEAD's).
#[test]
fn a_commit_killed_before_its_index_leaves_the_files_the_commits() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("killed-commit-index");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    use std::os::unix::process::ExitStatusExt;
    let code = out.status.code().or(out.status.signal().map(|signal| 128 + signal));
    (code, String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
  };
  let (code, said) = sh("$NV git init -q -b main && echo 1 > a.txt && echo 1 > b.txt && $NV git add -A && $NV git commit -qm one");
  assert_eq!(code, Some(0), "{said}");
  let (code, said) = sh("echo 2 >> a.txt && echo 2 >> b.txt && NV_DIE_AT=commit-head-saved $NV git commit -qam two");
  assert_eq!(code, Some(137), "the commit was killed: {said}");
  let (code, said) = sh(
    "$NV git status --porcelain && $NV git reset -q --hard && $NV git status --porcelain && cat a.txt b.txt && $NV git show HEAD:a.txt && $NV git show HEAD:b.txt",
  );
  assert_eq!((code, said.as_str()), (Some(0), "1\n2\n1\n2\n1\n2\n1\n2\n"));
}

/// A commit killed once it is the head and before what it staged was let go of: what it staged is
/// what it committed, and no staging of the next branch switched to (eighteenth round: a `switch`
/// carried it over as staged, and the next commit put the other branch's edits on this one).
#[test]
fn what_a_killed_commit_staged_is_not_carried_to_another_branch() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("killed-commit-staged");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    use std::os::unix::process::ExitStatusExt;
    let code = out.status.code().or(out.status.signal().map(|signal| 128 + signal));
    (code, String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
  };
  let (code, said) = sh(
    "$NV git init -q -b main && echo 1 > a && echo 1 > b && $NV git add -A && $NV git commit -qm one \
     && $NV git switch -q -c topic && echo 2 >> a && $NV git commit -qam two",
  );
  assert_eq!(code, Some(0), "{said}");
  let (code, said) = sh("echo 2 >> b && NV_DIE_AT=commit-head-saved $NV git commit -qam three");
  assert_eq!(code, Some(137), "the commit was killed: {said}");
  let (code, said) =
    sh("$NV git status --porcelain && $NV git switch -q main && $NV git status --porcelain && cat a b && $NV git diff --cached");
  assert_eq!((code, said.as_str()), (Some(0), "1\n1\n"), "nothing staged on main, nor on topic");
  let (code, said) = sh("$NV git switch -q topic && $NV git status --porcelain && $NV git log --format=%s && cat b");
  assert_eq!((code, said.as_str()), (Some(0), "three\ntwo\none\n1\n2\n"));
}

/// `restore` of several files, one of which has to go under a directory where a file nobody
/// tracks stands: nothing is written, and the file in the way is named. Git removes that file
/// to make the directory; nv refuses, as for any other file it cannot give back (eighteenth
/// round: the first file was written, the second failed with the system's error, and the third
/// was left as it was).
#[test]
fn a_restore_with_an_untracked_file_where_a_directory_goes_writes_nothing() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("restore-under-untracked");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
  };
  let (code, said) = sh(
    "$NV git init -q -b main && echo a > a && echo 0 > 0 && echo zz > zz && $NV git add . && $NV git commit -qm one \
     && rm a && mkdir a && echo z > a/z && $NV git add -A && rm -r a && echo precious > a && echo mod0 > 0 && echo modzz > zz",
  );
  assert_eq!(code, Some(0), "{said}");
  let (code, said) = sh("$NV git restore 0 a/z zz");
  assert_eq!(code, Some(1), "{said}");
  assert!(said.contains("not tracked") && said.contains('a'), "{said}");
  assert_eq!(sh("cat 0 zz a").1, "mod0\nmodzz\nprecious\n", "nothing written");
}

/// A directory that may not be listed holds a file staged with an edit: the staged edit stands,
/// and is committed, as Git commits it; nothing in the directory is taken for gone (seventeenth
/// round: `add -A` staged its removal, and the commit removed it). Run as a user the mode binds.
#[test]
fn a_staged_file_in_a_directory_that_may_not_be_listed_is_not_taken_for_gone() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("unlistable-staged");
  let _ = std::process::Command::new("chmod").args(["-R", "u+rwx"]).arg(&dir).status();
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned())
  };
  let (code, said) = sh(
    "$NV git init -q -b main && echo 1 > top && mkdir -p sec/in && echo 1 > sec/in/f && echo 1 > sec/in/new0 && $NV git add top sec/in/f && $NV git commit -qm c \
     && echo 2 > sec/in/f && echo new > sec/in/new && $NV git add sec && chmod 000 sec/in \
     && $NV git status --porcelain 2>/dev/null && $NV git add -A 2>/dev/null && $NV git commit -qm x 2>/dev/null; chmod 755 sec/in \
     && $NV git log --name-status --format=%s -n1 && $NV git status --porcelain",
  );
  assert_eq!(code, Some(0), "{said}");
  // As root the mode binds nothing, and the directory is listed: the same then holds.
  assert_eq!(said, "M  sec/in/f\nA  sec/in/new\nA  sec/in/new0\nx\n\nM\tsec/in/f\nA\tsec/in/new\nA\tsec/in/new0\n");
}

fn nv_sh(name: &str) -> impl Fn(&str) -> (Option<i32>, String) {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  move |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    (out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
  }
}

/// An untracked link where a tracked directory is to be written: `reset --hard` removes it to put
/// the directory back, as Git does, and records it first, so that `nv restore` gives it back
/// (twenty-first round: it was removed, and nothing had recorded it). `switch` refuses (case 121).
#[test]
fn a_hard_reset_records_an_untracked_link_where_a_directory_goes() {
  let sh = nv_sh("reset-over-a-link");
  let (code, said) = sh(
    "$NV git init -q -b main && mkdir d && echo a > d/a && $NV git add -A && $NV git commit -qm one \
     && echo b > b && $NV git add b && $NV git commit -qm two && rm -r d && ln -s nowhere d",
  );
  assert_eq!(code, Some(0), "{said}");
  let (code, said) = sh("$NV git reset -q --hard HEAD~1");
  assert_eq!(code, Some(0), "{said}");
  assert_eq!(sh("cat d/a; $NV git log --format=%s -1").1, "a\none\n");
  let (_, logged) = sh("$NV log .");
  let kept = logged.lines().last().unwrap().split_whitespace().last().unwrap().to_string();
  let (code, said) = sh(&format!("$NV restore . {kept} && readlink d"));
  assert_eq!(code, Some(0), "{said}");
  assert!(said.ends_with("nowhere\n"), "{said}");
}

/// What `reset --hard`, `restore` and `checkout --` discard is recorded first, as a state beside
/// the commit that `nv restore` goes back to (twenty-first round: nothing could give it back).
/// The files are put back as Git puts them back.
#[test]
fn what_nv_git_discards_is_recorded_first() {
  let sh = nv_sh("discarded-is-kept");
  let ok = |script: &str| {
    let (code, said) = sh(script);
    assert_eq!(code, Some(0), "{script}: {said}");
    said
  };
  ok("$NV git init -q -b main && echo a > a && echo b > b && $NV git add . && $NV git commit -qm one");
  // The last state `nv log` names.
  let last = || ok("$NV log .").lines().last().unwrap().split_whitespace().last().unwrap().to_string();
  for (n, verb) in ["git reset -q --hard", "git restore a", "git restore .", "git checkout -- a", "git checkout -q -- ."].iter().enumerate()
  {
    ok(&format!("echo 'edit {n}' > a && echo 'staged {n}' > b && $NV git add b && echo 'on top {n}' > b"));
    ok(&format!("$NV {verb}"));
    // Put back as Git puts them back: as committed, or as the index has them.
    let b = if verb.contains("reset") {
      "b".to_string()
    } else if verb.ends_with('.') {
      format!("staged {n}")
    } else {
      format!("on top {n}")
    };
    assert_eq!(ok("cat a b"), format!("a\n{b}\n"), "{verb}");
    let kept = last();
    ok("$NV git reset -q --hard");
    ok(&format!("$NV restore . {kept}"));
    assert_eq!(ok("cat a"), format!("edit {n}\n"), "{verb}: the edit is had back");
    if verb.contains("reset") || verb.ends_with('.') {
      assert_eq!(ok("cat b"), format!("on top {n}\n"), "{verb}: and what was on top of the staging");
    }
    ok("$NV git reset -q --hard");
  }
}

/// A message that is not UTF-8, from a file or from stdin, is refused as not spoken (exit 125),
/// with nothing committed: nv stores a message as text (twenty-third round: it was taken in
/// with its bytes replaced).
#[test]
fn a_message_that_is_not_utf8_is_refused_whole() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("latin1-message");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let git = |args: &[&str]| {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nv"));
    command.arg("git").args(args).current_dir(&dir).env("GIT_AUTHOR_NAME", "a").env("GIT_AUTHOR_EMAIL", "a@example.com");
    command.env("GIT_COMMITTER_NAME", "c").env("GIT_COMMITTER_EMAIL", "c@example.com");
    common::bounded(&mut command)
  };
  assert!(git(&["init", "-q", "-b", "main"]).status.success());
  std::fs::write(dir.join("a.txt"), "a\n").unwrap();
  assert!(git(&["add", "a.txt"]).status.success());
  assert!(git(&["commit", "-q", "-m", "one"]).status.success());
  std::fs::write(dir.join("a.txt"), "b\n").unwrap();
  std::fs::write(dir.join("msg"), b"caf\xe9\n").unwrap();
  let out = git(&["commit", "-q", "-a", "-F", "msg"]);
  assert_eq!(out.status.code(), Some(125), "{}", String::from_utf8_lossy(&out.stderr));
  assert!(String::from_utf8_lossy(&out.stderr).contains("not supported"));
  assert_eq!(String::from_utf8_lossy(&git(&["log", "--format=%s"]).stdout), "one\n");
}

/// Configuration that changes what Git commits, or whether it commits, and that nv does not speak
/// is refused where it bears on the command, exit 125 and nothing changed: nv signs nothing, writes
/// no other encoding, lists no merged commits in a message, marks no base between the markers,
/// checks out no link as a file, keeps no message verbatim and rebases on no pull (twenty-eighth
/// round: each was passed over, and the commit was not Git's). Where it does not bear, the
/// command goes ahead: a merge that only moves forward makes no commit to sign.
#[test]
fn configuration_nv_does_not_speak_is_refused_with_nothing_changed() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("unspoken-configuration");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str, config: &[(&str, &str)]| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
      ("GIT_CONFIG_GLOBAL", "/dev/null"),
      ("GIT_CONFIG_NOSYSTEM", "1"),
    ] {
      command.env(key, value);
    }
    command.env("GIT_CONFIG_COUNT", config.len().to_string());
    for (n, (key, value)) in config.iter().enumerate() {
      command.env(format!("GIT_CONFIG_KEY_{n}"), key).env(format!("GIT_CONFIG_VALUE_{n}"), value);
    }
    common::bounded(&mut command)
  };
  let setup = "git init -q -b main o && cd o && echo 1 > f && git add f && git commit -q -m one && cd .. \
    && $NV git clone -q o w && cd w && git -C ../o commit -q --allow-empty -m upstream && git -C ../o tag up \
    && $NV git switch -q -c side && echo 2 > g && $NV git add g && $NV git commit -q -m two \
    && $NV git switch -q -c ahead && echo 3 > h && $NV git add h && $NV git commit -q -m three \
    && $NV git switch -q main && echo 4 > i && $NV git add i && $NV git commit -q -m four && ln -s f lnk && echo 5 >> f";
  let made = sh(setup, &[]);
  assert!(made.status.success(), "{made:?}");
  // Each branch by itself, as nv's `log` takes one (a review of the thirty-first round's pull
  // request: `log --all` was refused, and nothing after the status was compared).
  let state = || {
    let out = sh(
      "cd w && $NV git status --porcelain && for b in main side ahead origin/main; do $NV git log --format='%H %s' $b || exit 1; done \
       && $NV git tag && $NV git rev-parse origin/main",
      &[],
    );
    assert!(out.status.success(), "{out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
  };
  let before = state();
  for (config, command) in [
    (("commit.gpgSign", "true"), "commit -q -a -m x"),
    (("commit.gpgSign", "true"), "merge -q --no-edit side"),
    (("i18n.commitEncoding", "ISO-8859-1"), "commit -q -a -m x"),
    (("i18n.commitEncoding", "ISO-8859-1"), "merge -q --no-edit side"),
    (("tag.gpgSign", "yes"), "tag v1"),
    (("tag.gpgSign", "1"), "tag -a -m x v1"),
    (("merge.log", "true"), "merge -q --no-edit side"),
    (("merge.summary", "3"), "merge -q --no-edit side"),
    (("merge.conflictStyle", "diff3"), "merge -q --no-edit side"),
    (("merge.verifySignatures", "true"), "merge -q --no-edit side"),
    (("merge.autoStash", "true"), "merge -q --no-edit side"),
    (("merge.stat", "compact"), "merge -q --no-edit side"),
    (("mailmap.blob", "HEAD:.mailmap"), "log -1"),
    (("tag.sort", "-refname"), "tag"),
    (("branch.sort", "version:refname"), "branch"),
    (("column.ui", "always"), "branch"),
    (("column.tag", "column"), "tag -l"),
    (("color.branch", "always"), "branch"),
    (("column.status", "always"), "status"),
    (("diff.orderFile", "order"), "diff --name-status HEAD~1"),
    (("log.follow", "true"), "log --oneline -- f"),
    (("log.follow", "yes"), "show HEAD -- f"),
    (("diff.statNameWidth", "3"), "diff --stat"),
    (("diff.statNameWidth", "3"), "merge -q --no-edit side"),
    (("core.symlinks", "false"), "status"),
    (("core.symlinks", "false"), "switch -q side"),
    (("commit.cleanup", "verbatim"), "commit -q -a -m x"),
    (("pull.rebase", "true"), "pull -q"),
    (("branch.main.rebase", "merges"), "pull -q"),
    (("tag.forceSignAnnotated", "true"), "tag -m x v1"),
    (("core.ignoreCase", "true"), "add f"),
    (("core.ignoreCase", "true"), "commit -q -a -m x"),
    (("diff.renames", "false"), "diff"),
    (("diff.renames", "copies"), "status"),
    (("status.renames", "false"), "status"),
    (("status.showUntrackedFiles", "all"), "status"),
    (("core.abbrev", "12"), "log -1"),
    (("log.date", "iso"), "log -1"),
    (("format.pretty", "oneline"), "log -1"),
    (("color.ui", "always"), "diff"),
    (("color.status", "always"), "status"),
    // Thirty-first round: each was read as though it were not set.
    (("merge.renormalize", "true"), "merge -q --no-edit side"),
    // A pull whose merge is refused leaves origin's branches where they were (a review of the
    // thirty-first round's pull request: `origin/main` had moved), and takes back origin's tag
    // `up`, which its fetch made to say it.
    (("merge.renormalize", "true"), "pull -q --no-rebase"),
    (("commit.gpgSign", "true"), "pull --no-rebase"),
    (("core.ignoreStat", "true"), "add f"),
    (("core.ignoreStat", "true"), "status"),
    (("attr.tree", "HEAD"), "add f"),
    (("attr.tree", "HEAD"), "diff"),
    (("blame.date", "short"), "blame HEAD -- f"),
    (("blame.showRoot", "true"), "blame HEAD -- f"),
    (("branch.autoSetupMerge", "always"), "branch made"),
    (("branch.autoSetupMerge", "inherit"), "switch -q -c made"),
    (("core.sparseCheckout", "true"), "status"),
  ]
  .into_iter()
  // Only a file system that tells case apart has nv refuse core.ignoreCase.
  .filter(|((key, _), _)| *key != "core.ignoreCase" || cfg!(target_os = "linux"))
  {
    let out = sh(&format!("cd w && $NV git {command}"), &[config]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(125), "{config:?} {command}: {said}");
    assert!(said.contains("not supported") && said.contains(config.0), "{config:?} {command}: {said}");
    assert_eq!(state(), before, "{config:?} {command} changed something");
  }
  // Below the top, diff.relative has Git show only what is below (thirty-first round).
  let below = sh("cd w && mkdir -p below && cd below && $NV git diff --stat", &[("diff.relative", "true")]);
  let said = String::from_utf8_lossy(&below.stderr);
  assert!(below.status.code() == Some(125) && said.contains("diff.relative"), "{said}");
  assert_eq!(state(), before, "diff.relative changed something");
  // A message that reads as an option is a message, and quiets nothing (a review of the
  // thirty-first round's pull request: `commit -m -q` was taken for a quiet commit).
  let below = sh("cd w/below && $NV git commit -a -m -q", &[("diff.relative", "true")]);
  let said = String::from_utf8_lossy(&below.stderr);
  assert!(below.status.code() == Some(125) && said.contains("diff.relative"), "{said}");
  assert_eq!(state(), before, "diff.relative changed something");
  // Git colours and decorates what it prints for the pager it started, which it tells by
  // GIT_PAGER_IN_USE (thirtieth round: nv printed it plain).
  for (command, config) in [
    ("log --oneline", None),
    ("diff", None),
    ("status --short", None),
    ("diff", Some(("color.diff", "auto"))),
    ("log -1", Some(("color.ui", "never"))),
  ] {
    let out = sh(&format!("cd w && GIT_PAGER_IN_USE=true $NV git {command}"), &config.into_iter().collect::<Vec<_>>());
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(125), "{command} {config:?}: {said}");
    assert!(said.contains("not supported") && said.contains("GIT_PAGER_IN_USE"), "{command}: {said}");
  }
  let plain = sh(
    "cd w && GIT_PAGER_IN_USE=1 $NV git diff --stat && GIT_PAGER_IN_USE=1 $NV git status --porcelain \
     && GIT_PAGER_IN_USE=1 $NV git log -1 --format=%s && GIT_PAGER_IN_USE=0 $NV git log -1 --oneline",
    &[("color.ui", "false")],
  );
  assert!(plain.status.success(), "{plain:?}");
  // Where nothing it says bears on the command, the command goes ahead.
  let signed = [("commit.gpgSign", "true")];
  let forward = sh("cd w && $NV git switch -q side && $NV git merge -q ahead && $NV git log -1 --format=%s", &signed);
  assert_eq!(String::from_utf8_lossy(&forward.stdout), "three\n", "{forward:?}");
  let listed = sh(
    "cd w && $NV git tag -l && $NV git status --porcelain && $NV git log -1 --format=%h && $NV git log --format=%h -- f g",
    &[
      ("tag.gpgSign", "true"),
      ("core.symlinks", "true"),
      ("diff.renames", "true"),
      ("core.abbrev", "auto"),
      ("color.ui", "auto"),
      ("log.follow", "true"),
    ],
  );
  assert!(listed.status.success(), "{listed:?}");
  // `-a` asks for an annotated tag, which Git does not sign under tag.forceSignAnnotated.
  let annotated = sh("cd w && $NV git tag -a -m x v2 && $NV git cat-file -t v2", &[("tag.forceSignAnnotated", "true")]);
  assert_eq!(String::from_utf8_lossy(&annotated.stdout), "tag\n", "{annotated:?}");
  // A quiet commit below the top says nothing of what it changed, whatever diff.relative says.
  let quiet = sh("cd w/below && $NV git commit -qam quiet && $NV git log -1 --format=%s", &[("diff.relative", "true")]);
  assert_eq!(String::from_utf8_lossy(&quiet.stdout), "quiet\n", "{quiet:?}");
}

/// Variables of Git's that change which index or which files a command takes, refused where they
/// would (twenty-ninth round: `GIT_INDEX_FILE` was not read, and `git add` staged in nv's own index;
/// the pathspec variables were not read, and a pattern was taken as one).
#[test]
fn environment_nv_does_not_speak_is_refused_with_nothing_changed() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("unspoken-environment");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str, vars: &[(&str, &str)]| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
      ("GIT_CONFIG_GLOBAL", "/dev/null"),
      ("GIT_CONFIG_NOSYSTEM", "1"),
    ] {
      command.env(key, value);
    }
    command.env_remove("GIT_CONFIG_COUNT").env_remove("GIT_CONFIG_PARAMETERS");
    for (key, value) in vars {
      command.env(key, value);
    }
    common::bounded(&mut command)
  };
  let made = sh(
    "mkdir w && cd w && $NV git init -q -b main && echo 1 > f && $NV git add f && $NV git commit -q -m one && echo 2 > f && echo 3 > g.c",
    &[],
  );
  assert!(made.status.success(), "{made:?}");
  let state = || {
    let out = sh("cd w && $NV git status --porcelain && $NV git log --format='%H %s'", &[]);
    String::from_utf8_lossy(&out.stdout).into_owned()
  };
  let before = state();
  for (var, command) in [
    (("GIT_INDEX_FILE", "../other-index"), "add f"),
    (("GIT_INDEX_FILE", "../other-index"), "commit -q -a -m x"),
    (("GIT_INDEX_FILE", "../other-index"), "status"),
    (("GIT_LITERAL_PATHSPECS", "1"), "add '*.c'"),
    (("GIT_NOGLOB_PATHSPECS", "true"), "add '*.c'"),
    (("GIT_ICASE_PATHSPECS", "1"), "add G.C"),
    (("GIT_DIFF_OPTS", "-u1"), "diff"),
    (("GIT_EXTERNAL_DIFF", "echo"), "diff"),
    (("GIT_ATTR_SOURCE", "HEAD"), "add f"),
    (("GIT_ATTR_SOURCE", "HEAD"), "status"),
    // From the repository being made, as Git looks: `../made/../w` is `w`.
    (("GIT_TEMPLATE_DIR", "../w"), "init -q ../made"),
  ] {
    let out = sh(&format!("cd w && $NV git {command}"), &[var]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(125), "{var:?} {command}: {said}");
    assert!(said.contains("not supported") && said.contains(var.0), "{var:?} {command}: {said}");
    assert_eq!(state(), before, "{var:?} {command} changed something");
  }
  assert!(!dir.join("made").exists(), "a refused init made the repository");
  // A relative template is looked for from the repository `init` makes, and from where `clone`
  // is run, as Git 2.43 looks (a review of the thirty-first round's pull request: `init` looked
  // from where it was run).
  let inside = sh(
    "mkdir -p made/templates/hooks && echo x > made/templates/hooks/pre-commit && $NV git init -q made",
    &[("GIT_TEMPLATE_DIR", "templates")],
  );
  let said = String::from_utf8_lossy(&inside.stderr);
  assert_eq!(inside.status.code(), Some(125), "{said}");
  assert!(said.contains("GIT_TEMPLATE_DIR") && !dir.join("made/.nv").exists(), "{said}");
  let outside =
    sh("mkdir -p templates/hooks && echo x > templates/hooks/pre-commit && $NV git init -q other", &[("GIT_TEMPLATE_DIR", "templates")]);
  let said = String::from_utf8_lossy(&outside.stderr);
  assert!(outside.status.success() && said.contains("warning: templates not found in templates"), "{said}");
  // The repository made is empty when Git copies from it.
  let itself = sh("cd w && $NV git init -q ../itself", &[("GIT_TEMPLATE_DIR", ".")]);
  assert!(itself.status.success() && itself.stderr.is_empty(), "{itself:?}");
  // A `..` after a link is the link's parent, as the file system has it, whether the template is
  // named whole or from the repository not yet made: Git 2.43 copies the hook of `elsewhere`
  // through both (a review of the thirty-first round's pull request: `base/templates` was looked at).
  let linked = sh(
    "mkdir -p base elsewhere/target elsewhere/templates/hooks && echo x > elsewhere/templates/hooks/pre-commit && ln -s ../elsewhere/target base/alias",
    &[],
  );
  assert!(linked.status.success(), "{linked:?}");
  let whole = format!("{}/base/alias/../templates", dir.display());
  for (template, made) in [(whole.as_str(), "through-whole"), ("../base/alias/../templates", "through-made")] {
    let out = sh(&format!("$NV git init -q {made}"), &[("GIT_TEMPLATE_DIR", template)]);
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(125), "{template}: {said}");
    assert!(said.contains("GIT_TEMPLATE_DIR") && !dir.join(made).join(".nv").exists(), "{template}: {said}");
  }
  let cloned = sh("$NV git clone -q w copied", &[("GIT_TEMPLATE_DIR", "templates")]);
  let said = String::from_utf8_lossy(&cloned.stderr);
  assert!(cloned.status.code() == Some(125) && said.contains("GIT_TEMPLATE_DIR"), "{said}");
  // A path with nothing a pattern has means the same to every reading of it.
  let literal = sh("cd w && $NV git add g.c && $NV git status --porcelain", &[("GIT_LITERAL_PATHSPECS", "1")]);
  assert_eq!(String::from_utf8_lossy(&literal.stdout), " M f\nA  g.c\n", "{literal:?}");
}

/// A command refused writes nothing first: not the merged files of a merge refused for a
/// conflict nv does not settle as Git, or because Git would record the conflict (`rerere`), or
/// for a change here in the way of a file it merged cleanly (a review of the thirty-first round's
/// pull request), and not the note of which directory the index is about (thirty-first round:
/// the store grew, and `.nv/index.root` appeared, under refusals).
#[test]
fn a_refused_merge_or_removal_writes_nothing() {
  let sh = nv_sh("refused-writes-nothing");
  // `shasum`, which macOS has as Linux does, where it may have no `sha1sum`.
  let snap = "find .nv -type f ! -name lock | LC_ALL=C sort | xargs shasum";
  let (code, said) = sh(&format!(
    r#"set -e
$NV git init -q -b main w && cd w
printf '1\n2\n3\n' > a && echo s > x && $NV git add a x && $NV git commit -q -m base
$NV git checkout -q -b g && printf '1\n2\nG\n' > a && $NV git commit -q -a -m g
$NV git checkout -q -b h main && echo h > y && $NV git add y && $NV git commit -q -m h
$NV git checkout -q main && printf 'M\n2\nC\n' > a && echo m > y && $NV git add -A && $NV git commit -q -m m
{snap} > ../before
set +e
GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=rerere.enabled GIT_CONFIG_VALUE_0=true $NV git merge g; echo "rerere $?"
$NV git merge h; echo "add/add $?"
{snap} > ../after && cmp ../before ../after && echo "store as it was"
cd .. && $NV git init -q -b main k && cd k
printf '1\n2\n3\n4\n5\n' > a && echo s > x && $NV git add a x && $NV git commit -q -m base
$NV git checkout -q -b k && printf '1\n2\n3\n4\nK\n' > a && echo k > x && $NV git commit -q -a -m k
$NV git checkout -q main && printf 'M\n2\n3\n4\n5\n' > a && $NV git commit -q -a -m m && echo here > x
{snap} > ../before
$NV git merge k; echo "in the way $?"
{snap} > ../after && cmp ../before ../after && echo "store as it was, merged or not"
cd .. && $NV git init -q -b main e && cd e && echo a > a && ls -a .nv > ../listed
$NV git rm --cached -r a '*star'; echo "rm $?"
ls -a .nv | grep -vx lock | cmp - ../listed && echo "nothing noted"
"#
  ));
  assert_eq!(code, Some(0), "{said}");
  for line in ["rerere 125", "add/add 125", "store as it was", "in the way 2", "store as it was, merged or not", "rm 125", "nothing noted"]
  {
    assert!(said.lines().any(|l| l == line), "{line}: {said}");
  }
}

/// What `add` read a file as vouches for it at the commit only in the boot of the machine it was
/// noted in, as the index's own times do: before a crash, what the file system said of a file may
/// have been on the disk without its bytes (twenty-eighth round: the note kept no boot, and the
/// commit's index took its times on trust).
#[test]
fn what_add_read_a_file_as_is_not_believed_in_another_boot() {
  if !std::path::Path::new("/proc/sys/kernel/random/boot_id").exists() {
    return;
  }
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("read-as-boot");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    assert!(out.status.success(), "{script}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
  };
  let mtime = |path: &[u8]| newvcs::index::Index::open(&dir.join(".nv")).get(path).expect("in the index").mtime;
  // Times old enough to be believed, and a note of this boot: the commit takes them.
  sh("$NV git init -q -b main && echo a > a.txt && touch -d @1600000000 a.txt && $NV git add a.txt");
  let note = std::fs::read_to_string(dir.join(".nv/git-read-as")).unwrap();
  assert!(note.starts_with("boot "), "{note}");
  sh("$NV git commit -q -m one");
  assert_ne!(mtime(b"a.txt"), 0, "a file read in this boot is vouched for");
  // The same, noted in another boot: looked at again.
  sh("echo b > b.txt && touch -d @1600000000 b.txt && $NV git add b.txt");
  let note = std::fs::read_to_string(dir.join(".nv/git-read-as")).unwrap();
  let (_, rest) = note.split_once('\n').unwrap();
  std::fs::write(dir.join(".nv/git-read-as"), format!("boot another-boot\n{rest}")).unwrap();
  sh("$NV git commit -q -m two");
  assert_eq!(mtime(b"b.txt"), 0, "a file read in another boot is not vouched for");
  assert_eq!(sh("$NV git status --porcelain && $NV git log --format=%s"), "two\none\n");
}

/// A review of the pull request: `commit -a` with a message Git refuses (a NUL in it) staged every
/// file first, and what that staging noted of the files it read was kept when the commit was
/// refused. Git stages `-a` in an index of its own and keeps it only for a commit: nothing of it
/// is left behind, neither what is staged nor what was read.
#[test]
fn a_commit_all_refused_for_its_message_leaves_what_add_read_as_it_was() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("commit-all-nul");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
  };
  let (code, said) = sh(
    "$NV git init -q -b main && echo a > a.txt && echo b > b.txt && $NV git add a.txt b.txt && $NV git commit -q -m one && echo staged > a.txt && $NV git add a.txt",
  );
  assert_eq!(code, 0, "{said}");
  let read_as = std::fs::read(dir.join(".nv/git-read-as")).unwrap_or_default();
  let (code, said) = sh("echo edited > b.txt && printf 'two\\0x\\n' > ../commit-all-nul.msg && $NV git commit -a -F ../commit-all-nul.msg");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("a NUL byte in commit log message not allowed"), "{said}");
  assert_eq!(std::fs::read(dir.join(".nv/git-read-as")).unwrap_or_default(), read_as, "what add read is as it was");
  assert_eq!(sh("$NV git status --porcelain").1, "M  a.txt\n M b.txt\n");
}

/// What Git 2.56 says where Git 2.43 says otherwise, held here where the Git beside the cases may
/// be 2.43 and cases 122 and 152 are passed over (as the macOS CI's Git 2.56.1 printed it for the
/// thirty-first round's cases 155 and 156): a boundary left blank by `blame` keeps no column for a
/// `^`, and a `branch` that lists branches reads no `core.maxTreeDepth`, where `status` dies of it.
#[test]
fn what_git_2_56_says_is_said_beside_an_older_git() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("as-git-2-56");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let sh = |script: &str| {
    let mut command = Command::new("sh");
    command.arg("-c").arg(script).current_dir(&dir).env("NV", env!("CARGO_BIN_EXE_nv"));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", "a"),
      ("GIT_AUTHOR_EMAIL", "a@example.com"),
      ("GIT_COMMITTER_NAME", "c"),
      ("GIT_COMMITTER_EMAIL", "c@example.com"),
      ("GIT_CONFIG_GLOBAL", "/dev/null"),
      ("GIT_CONFIG_SYSTEM", "/dev/null"),
    ] {
      command.env(key, value);
    }
    let out = common::bounded(&mut command);
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr))
  };
  let (code, said) = sh(
    "$NV git init -q -b main && printf 'a\\nb\\n' > f && $NV git add f && $NV git commit -q -m one && printf 'a\\nB\\n' > f && $NV git commit -q -a -m two",
  );
  assert_eq!(code, 0, "{said}");
  let id = sh("$NV git rev-parse --short HEAD").1;
  let (code, said) = sh("GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=blame.blankBoundary GIT_CONFIG_VALUE_0=true $NV git blame f | cut -c1-9");
  assert_eq!(code, 0, "{said}");
  assert_eq!(said, format!("        (\n{} (\n", id.trim()), "a blank boundary is as wide as the ids, which are seven wide");
  let given = "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=core.maxTreeDepth GIT_CONFIG_VALUE_0=true";
  assert_eq!(sh(&format!("{given} $NV git branch")), (0, "* main\n".to_string()));
  let (code, said) = sh(&format!("{given} $NV git status --short"));
  assert_eq!((code, said.as_str()), (128, "fatal: bad numeric config value 'true' for 'core.maxtreedepth': invalid unit\n"));
}

/// A tag a fetch takes is said to be new only where the fetch made it (a review of the
/// thirty-first round's pull request: the line was said before the tag was written, and the write
/// went over a tag made in the meantime by another workspace on the store). Here the tag is made
/// between the fetch's look and its write, as the other workspace would make it.
#[test]
fn a_fetch_says_a_tag_is_new_only_where_it_made_it() {
  let sh = nv_sh("fetch-tag-made-between");
  let (code, said) = sh(
    r#"set -e
git init -q -b main up && cd up && echo a > f && git add f && git commit -q -m one && cd ..
$NV git clone -q up w
(cd up && echo b >> f && git commit -q -a -m two && git tag later && git tag other)
cd w
(NV_PAUSE_AT=fetch-tags-looked $NV git fetch 2> ../fetched) & sleep 1
mkdir -p .nv/store/refs/tags && cp .nv/store/refs/heads/main .nv/store/refs/tags/later
wait
cat ../fetched
echo "later is $($NV git log -1 --format=%s later)"
echo "other is $($NV git log -1 --format=%s other)"
"#,
  );
  assert_eq!(code, Some(0), "{said}");
  assert!(said.contains("later is one"), "the tag made here stays: {said}");
  assert!(said.contains("other is two"), "{said}");
  assert!(!said.lines().any(|l| l.contains("[new tag]") && l.contains("later")), "a tag the fetch did not make is not said: {said}");
  assert!(said.lines().any(|l| l.contains("[new tag]") && l.contains("other")), "{said}");
}

/// `checkout -b` in the middle of a merge leaves the merge behind, as Git 2.43 does, only once
/// it has made the branch and HEAD is on it (a review of the thirty-first round's pull request:
/// the merge was forgotten first, and a branch made by another workspace in between left HEAD
/// where it was with no merge under way). Here the branch is made between the look and the write.
#[test]
fn a_checkout_b_that_loses_the_race_keeps_the_merge() {
  let sh = nv_sh("checkout-b-in-a-merge-race");
  let (code, said) = sh(
    r#"set -e
$NV git init -q -b main && echo a > f && $NV git add f && $NV git commit -q -m one
$NV git checkout -q -b side && echo s > f && $NV git commit -q -a -m side
$NV git checkout -q main && echo m > f && $NV git commit -q -a -m main
$NV git merge -q side > /dev/null 2>&1 || true
test -f .nv/git-merge
(set +e; NV_PAUSE_AT=branch-looked $NV git checkout -b new > .nv/checkout-said 2>&1; echo "exit $?" >> .nv/checkout-said) & sleep 1
cp .nv/store/refs/heads/main .nv/store/refs/heads/new
wait
cat .nv/checkout-said
echo "head $(cat .nv/git-head)"
test -f .nv/git-merge && echo "still merging"
$NV git merge --abort && echo aborted
"#,
  );
  assert_eq!(code, Some(0), "{said}");
  assert!(said.contains("fatal: a branch named 'new' already exists\nexit 128"), "{said}");
  assert!(said.contains("head ref: main"), "HEAD stays where it was: {said}");
  assert!(said.contains("still merging") && said.contains("aborted"), "the merge is still under way: {said}");
}

/// `checkout -b <name> <start>` from a commit other than HEAD says the branch exists where
/// another workspace made it since the look, at that commit or another, as Git says of any
/// branch there: and moves no file and not HEAD (a review of the thirty-first round's pull
/// request: one made at the same commit was taken for its own, and one made elsewhere was found
/// once the files and HEAD had moved onto it).
#[test]
fn a_checkout_b_from_elsewhere_that_loses_the_race_moves_nothing() {
  for (competitor, dir) in [("start", "checkout-b-race-same"), ("main", "checkout-b-race-other")] {
    let sh = nv_sh(dir);
    let (code, said) = sh(&format!(
      r#"set -e
$NV git init -q -b main && echo a > f && $NV git add f && $NV git commit -q -m one
$NV git branch start && echo b > f && $NV git commit -q -a -m two
(set +e; NV_PAUSE_AT=branch-looked $NV git checkout -b new start > .nv/checkout-said 2>&1; echo "exit $?" >> .nv/checkout-said) & sleep 1
cp .nv/store/refs/heads/{competitor} .nv/store/refs/heads/new
wait
cat .nv/checkout-said
echo "head $(cat .nv/git-head)"
echo "f is $(cat f)"
"#
    ));
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("fatal: a branch named 'new' already exists\nexit 128"), "{competitor}: {said}");
    assert!(said.contains("head ref: main"), "{competitor}: HEAD stays where it was: {said}");
    assert!(said.contains("f is b"), "{competitor}: no file moved: {said}");
  }
}

/// `checkout NAME` where only origin has NAME makes the branch, following origin's. One another
/// workspace on the store made under that name since the look, at origin's commit or another,
/// is not written over and not taken for this one's: HEAD and the files stay.
#[test]
fn a_checkout_of_origins_branch_that_loses_the_race_moves_nothing() {
  for (competitor, dir) in [("start", "checkout-origin-race-same"), ("main", "checkout-origin-race-other")] {
    let sh = nv_sh(dir);
    let (code, said) = sh(&format!(
      r#"set -e
$NV git init -q -b main && echo a > f && $NV git add f && $NV git commit -q -m one
$NV git branch start && echo b > f && $NV git commit -q -a -m two
mkdir -p .nv/store/refs/remotes/origin && cp .nv/store/refs/heads/start .nv/store/refs/remotes/origin/new
(set +e; NV_PAUSE_AT=branch-looked $NV git checkout new > .nv/checkout-said 2>&1; echo "exit $?" >> .nv/checkout-said) & sleep 1
cp .nv/store/refs/heads/{competitor} .nv/store/refs/heads/new
wait
cat .nv/checkout-said
echo "head $(cat .nv/git-head)"
echo "new at $(cat .nv/store/refs/heads/new)"
echo "{competitor} at $(cat .nv/store/refs/heads/{competitor})"
echo "f is $(cat f)"
"#
    ));
    assert_eq!(code, Some(0), "{said}");
    assert!(said.contains("fatal: a branch named 'new' already exists\nexit 128"), "{competitor}: {said}");
    assert!(said.contains("head ref: main"), "{competitor}: HEAD stays where it was: {said}");
    assert!(said.contains("f is b"), "{competitor}: no file moved: {said}");
    let at = |line: &str| said.lines().find_map(|l| l.strip_prefix(line)).map(str::to_string);
    assert_eq!(at("new at "), at(&format!("{competitor} at ")), "{competitor}: the other workspace's branch stays: {said}");
  }
}

/// A clone of a repository whose HEAD is detached is refused, and makes nothing: Git would check
/// that commit out detached, which nv does not speak (thirty-second round: an empty, unborn
/// `master`, exit 0). Into a directory that is there and empty, the directory stays as it was.
#[test]
fn a_clone_of_a_detached_head_is_refused_and_makes_nothing() {
  let sh = nv_sh("clone-detached");
  let (code, said) = sh(
    "git init -q -b main src && cd src && echo a > a && git add a && git commit -qm one && echo b > b && git add b \
     && git commit -qm two && git checkout -q --detach HEAD~1 && cd .. && mkdir empty",
  );
  assert_eq!(code, Some(0), "{said}");
  let (code, said) = sh("$NV git clone src w");
  assert_eq!(code, Some(125), "{said}");
  assert!(said.contains("is not supported"), "{said}");
  let (code, said) = sh("$NV git clone -q src empty");
  assert_eq!(code, Some(125), "{said}");
  assert_eq!(sh("ls -A; ls -A empty").1, "empty\nsrc\n");
}

/// What is cloned is the directory named, never a Git checkout around it: a directory that is no
/// Git repository, inside a checkout whose HEAD is detached (CI's checkout of a pull request) or
/// on a branch, is refused as Git refuses it, with nothing made (macOS CI: refused as detached;
/// on a branch, the checkout around it was cloned).
#[test]
fn a_clone_of_a_directory_inside_a_checkout_is_not_a_clone_of_the_checkout() {
  let sh = nv_sh("clone-inside-detached");
  let (code, said) = sh(
    "git init -q -b main outer && cd outer && echo a > a && git add a && git commit -qm one && mkdir plain \
     && $NV git init -q w && cd w && echo f > f && $NV git add f && $NV git commit -qm f",
  );
  assert_eq!(code, Some(0), "{said}");
  for at in ["git checkout -q --detach", "git checkout -q main"] {
    for source in ["w", "plain"] {
      let (code, said) = sh(&format!("cd outer && {at} && $NV git clone -q {source} copied; echo $?; test ! -e copied"));
      assert_eq!(code, Some(0), "{at} {source}: {said}");
      assert!(said.contains("\n128\n") || said.starts_with("128\n"), "{at} {source}: {said}");
      assert!(said.contains(&format!("fatal: repository '{source}' does not exist\n")), "{at} {source}: {said}");
    }
  }
}

/// What a tag of a directory or a file names is not read as a commit (thirty-second round:
/// "a commit object is cut short", exit 128, after `show` had printed the tag). Where nv does
/// not show it, it refuses, saying nothing else, and changes nothing.
#[test]
fn a_tag_of_a_directory_is_refused_where_a_commit_is_meant() {
  let sh = nv_sh("tag-of-a-directory");
  let (code, said) = sh(
    "git init -q -b main src && cd src && echo a > a && git add a && git commit -qm one && git tag -a att -m tree 'HEAD^{tree}' \
     && git tag -a abt -m blob HEAD:a && cd .. && $NV git clone -q src w",
  );
  assert_eq!(code, Some(0), "{said}");
  for command in
    ["show att", "log abt", "rev-parse abt^{commit}", "rev-parse att~1", "diff abt", "merge abt", "checkout -b x abt", "ls-tree att"]
  {
    let (code, said) = sh(&format!("cd w && $NV git {command}"));
    assert_eq!(code, Some(125), "{command}: {said}");
    assert!(said.starts_with("nv: ") && said.contains("is not supported") && said.lines().count() == 1, "{command}: {said}");
  }
  assert_eq!(sh("cd w && $NV git status --short && $NV git branch && $NV git log --format=%s").1, "* main\none\n");
}

/// A file staged as new in a directory that stands where the commit switched to has a file: Git
/// switches and drops it; nv refuses, as it cannot give it back, and says it is staged, not
/// untracked (thirty-eighth round: in Git's words for an untracked file, which this is not).
#[test]
fn a_switch_over_a_staged_file_names_it_staged() {
  let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("switch-over-staged");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let git = |args: &[&str]| {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nv"));
    command.arg("git").args(args).current_dir(&dir).env("GIT_AUTHOR_NAME", "a").env("GIT_AUTHOR_EMAIL", "a@example.com");
    command.env("GIT_COMMITTER_NAME", "c").env("GIT_COMMITTER_EMAIL", "c@example.com").env("GIT_CONFIG_GLOBAL", "/dev/null");
    common::bounded(&mut command)
  };
  assert!(git(&["init", "-q", "-b", "main"]).status.success());
  std::fs::write(dir.join("a.txt"), "alpha\n").unwrap();
  assert!(git(&["add", "-A"]).status.success());
  assert!(git(&["commit", "-q", "-m", "init"]).status.success());
  assert!(git(&["rm", "-q", "a.txt"]).status.success());
  assert!(git(&["commit", "-q", "-m", "gone"]).status.success());
  std::fs::create_dir(dir.join("a.txt")).unwrap();
  std::fs::write(dir.join("a.txt/in.txt"), "inside\n").unwrap();
  assert!(git(&["add", "-A"]).status.success());
  let out = git(&["checkout", "-b", "f", "HEAD~1"]);
  let said = String::from_utf8_lossy(&out.stderr);
  assert_eq!(out.status.code(), Some(1), "{said}");
  assert!(said.contains("staged and not committed") && said.contains("a.txt/in.txt") && !said.contains("untracked"), "{said}");
  assert_eq!(String::from_utf8_lossy(&git(&["status", "--porcelain"]).stdout), "A  a.txt/in.txt\n");
  assert_eq!(std::fs::read_to_string(dir.join("a.txt/in.txt")).unwrap(), "inside\n");
}
