//! `nv take`: another workspace's checkpoint, taken in early. What it passed there is merged with
//! what is here, this workspace's own conditions run on the two together in a copy, and only
//! where they pass do the files here change.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const NV: &str = env!("CARGO_BIN_EXE_nv");

fn sh(dir: &Path, script: &str) -> Output {
  let mut c = Command::new("sh");
  c.arg("-c").arg(script).current_dir(dir).env("NV", NV);
  c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null");
  for (key, value) in
    [("AUTHOR_NAME", "A"), ("AUTHOR_EMAIL", "a@example.com"), ("COMMITTER_NAME", "C"), ("COMMITTER_EMAIL", "c@example.com")]
  {
    c.env(format!("GIT_{key}"), value);
  }
  common::bounded(&mut c)
}

fn ok(dir: &Path, script: &str) -> String {
  let (code, said) = code_of(dir, script);
  assert_eq!(code, 0, "`{script}` failed:\n{said}");
  said.trim().to_string()
}

fn code_of(dir: &Path, script: &str) -> (i32, String) {
  let out = sh(dir, script);
  (out.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// Refused, or not passed: with this code, saying this, and leaving `mine` as it was.
fn not_taken(dir: &Path, script: &str, code: i32, says: &str) -> String {
  let was = files(dir, "mine");
  let (got, said) = code_of(dir, script);
  assert_eq!(got, code, "`{script}`:\n{said}");
  assert!(said.contains(says), "`{script}` does not say `{says}`:\n{said}");
  assert_eq!(files(dir, "mine"), was, "`{script}` changed the files here:\n{said}");
  assert_eq!(beside(dir), "", "a copy was left behind");
  said
}

fn files(dir: &Path, of: &str) -> String {
  ok(dir, &format!("cd {of} && find . -path ./.nv -prune -o -type f -print | LC_ALL=C sort | xargs tail -n +1"))
}

/// What is left beside the workspaces that is none of them.
fn beside(dir: &Path) -> String {
  ok(dir, "ls -A | grep '^\\.' || true")
}

/// Two workspaces of one history: `mine`, and `theirs`, a fork of it. Both files have ten lines,
/// and the condition is that `limit` holds no more than the files `*.part` there are.
fn two(name: &str) -> PathBuf {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("take-{name}"));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(dir.join("mine")).unwrap();
  std::fs::write(dir.join("mine/nv.toml"), "[checks.few]\nrun = \"echo counting; test $(ls | grep -c part) -le $(cat limit)\"\n").unwrap();
  ok(
    &dir,
    "cd mine && $NV git init -q -b main . && seq 1 10 > a.txt && seq 1 10 > b.txt && echo 2 > limit && $NV git add -A && $NV git commit -q -m base",
  );
  ok(&dir, "$NV fork mine theirs");
  dir
}

const THEIRS: &str = "cd theirs && perl -pi -e 's/^2$/two/' a.txt && echo new > their.part && rm b.txt && $NV checkpoint . 2>&1";

#[test]
fn a_checkpoint_of_another_workspace_is_taken_in_where_the_conditions_here_pass_on_both() {
  let dir = two("in");
  ok(&dir, THEIRS);
  // Written there after the checkpoint, and not part of it.
  ok(&dir, "echo later > theirs/later.txt");
  ok(&dir, "cd mine && perl -pi -e 's/^9$/nine/' a.txt && echo mine > my.part");
  let theirs = files(&dir, "theirs");
  // Tried, and nothing here changes.
  let said = not_taken(&dir, "$NV take mine theirs --try 2>&1", 0, "few: passed");
  assert!(said.contains("not taken in"), "{said}");
  let said = ok(&dir, "$NV take mine theirs 2>&1");
  assert!(said.contains("3 files") && said.contains("few"), "{said}");
  assert_eq!(ok(&dir, "cat mine/a.txt | tr '\\n' ' '"), "1 two 3 4 5 6 7 8 nine 10", "both sides' lines");
  assert_eq!(ok(&dir, "ls mine | tr '\\n' ' '"), "a.txt limit my.part nv.toml their.part");
  // It is a change of this workspace, not a commit; and the other one is as it was.
  assert_eq!(ok(&dir, "$NV git -C mine log --format=%s"), "base");
  assert_eq!(files(&dir, "theirs"), theirs);
  assert_eq!(beside(&dir), "");
  // Taken out again, by the state it names.
  let before = said.split("nv restore ").nth(1).and_then(|s| s.split_whitespace().nth(1)).unwrap().trim_matches('`').to_string();
  ok(&dir, &format!("$NV restore mine {before}"));
  assert_eq!(ok(&dir, "ls mine | tr '\\n' ' '"), "a.txt b.txt limit my.part nv.toml");
  assert_eq!(ok(&dir, "cat mine/a.txt | tr '\\n' ' '"), "1 2 3 4 5 6 7 8 nine 10");
  // And in again: what was taken out is not taken for something still here.
  let said = ok(&dir, "$NV take mine theirs 2>&1");
  assert!(said.contains("3 files"), "{said}");
  not_taken(&dir, "$NV take mine theirs 2>&1", 0, "in already");
}

#[test]
fn a_checkpoint_the_conditions_here_do_not_pass_with_is_not_taken_in() {
  let dir = two("fails");
  ok(&dir, THEIRS);
  // Each passes alone, and the two together do not.
  ok(&dir, "cd mine && echo 1 > one.part && echo 2 > two.part && $NV checkpoint . 2>&1");
  let said = not_taken(&dir, "$NV take mine theirs 2>&1", 1, "few: failed");
  assert!(said.contains("not taken in"), "{said}");
  // What the condition said is kept where it says, once the copy it ran in is gone.
  let log = said
    .split_whitespace()
    .map(|w| w.trim_matches(|c| "(),:".contains(c)))
    .find(|w| w.ends_with("few.log"))
    .expect("names the log")
    .to_string();
  assert_eq!(ok(&dir, &format!("cat {log}")), "counting");
}

#[test]
fn changes_that_meet_are_named_and_nothing_is_run_or_touched() {
  let dir = two("clash");
  ok(&dir, THEIRS);
  ok(&dir, "cd mine && perl -pi -e 's/^2$/zwei/' a.txt && echo more >> b.txt");
  let said = not_taken(&dir, "$NV take mine theirs 2>&1", 2, "a.txt");
  assert!(said.contains("b.txt"), "removed there, changed here: {said}");
  assert!(!said.contains("few"), "{said}");
  // A file one side has where the other has a directory.
  let dir = two("clash-dir");
  ok(&dir, "cd theirs && mkdir d && echo x > d/x && $NV checkpoint . 2>&1");
  ok(&dir, "cd mine && echo file > d");
  not_taken(&dir, "$NV take mine theirs 2>&1", 2, "d/x");
  // An untracked file where one of theirs has to go.
  let dir = two("clash-untracked");
  ok(&dir, "cd theirs && echo x > gen && $NV checkpoint . 2>&1");
  ok(&dir, "cd mine && echo gen > .gitignore && echo kept > gen");
  not_taken(&dir, "$NV take mine theirs 2>&1", 2, "gen");
}

#[test]
fn a_later_checkpoint_is_taken_in_on_top_of_the_earlier_one() {
  let dir = two("again");
  ok(&dir, THEIRS);
  ok(&dir, "echo mine > mine/my.part && $NV take mine theirs 2>&1");
  // The same line again, a file of theirs taken away, and one it had removed put back.
  ok(&dir, "cd theirs && perl -pi -e 's/^two$/TWO/' a.txt && rm their.part && seq 1 10 > b.txt && $NV checkpoint . 2>&1");
  ok(&dir, "$NV take mine theirs 2>&1");
  assert_eq!(ok(&dir, "sed -n 2p mine/a.txt; ls mine | tr '\\n' ' '"), "TWO\na.txt b.txt limit my.part nv.toml");
  // Committed on both sides in between, there under a commit of its own: the same.
  ok(&dir, "$NV commit mine 'both' --no-checks && $NV commit theirs 'theirs'");
  ok(&dir, "cd theirs && perl -pi -e 's/^TWO$/deux/' a.txt && $NV checkpoint . 2>&1");
  ok(&dir, "$NV take mine theirs 2>&1");
  assert_eq!(ok(&dir, "sed -n 2p mine/a.txt"), "deux");
  // Undone here by hand (`reset --hard` to before any of it): the whole of it comes again.
  ok(&dir, "$NV git -C mine reset -q --hard HEAD~1");
  assert_eq!(ok(&dir, "sed -n 2p mine/a.txt"), "2");
  ok(&dir, "cd theirs && echo t > t.txt && $NV checkpoint . 2>&1 && cd .. && $NV take mine theirs 2>&1");
  assert_eq!(ok(&dir, "sed -n 2p mine/a.txt; cat mine/t.txt"), "deux\nt");
}

/// Two that take from each other: what comes back is what was taken here, and does not meet what
/// this workspace has made of it since.
#[test]
fn two_that_take_from_each_other_do_not_meet_themselves() {
  let dir = two("both-ways");
  // Line 2 is `theirs`'s, line 9 is `mine`'s; each goes on after every taking.
  let edit = |of: &str, line: u32, text: &str| {
    ok(&dir, &format!("cd {of} && perl -pi -e 's/.*/{text}/ if $. == {line}' a.txt && $NV checkpoint . 2>&1"));
  };
  let holds = |of: &str, want: &str| assert_eq!(ok(&dir, &format!("sed -n '2p;9p' {of}/a.txt | tr '\\n' ' '")), want, "{of}");
  edit("theirs", 2, "t1");
  edit("mine", 9, "m1");
  ok(&dir, "$NV take mine theirs 2>&1 && $NV checkpoint mine 2>&1");
  edit("theirs", 2, "t2");
  ok(&dir, "$NV take theirs mine 2>&1 && $NV checkpoint theirs 2>&1");
  holds("theirs", "t2 m1");
  edit("mine", 9, "m2");
  ok(&dir, "$NV take mine theirs 2>&1 && $NV checkpoint mine 2>&1");
  holds("mine", "t2 m2");
  // Each takes the other's before either has the other's in a checkpoint: crossed.
  edit("mine", 9, "m3");
  edit("theirs", 2, "t3");
  ok(&dir, "$NV take mine theirs 2>&1 && $NV take theirs mine 2>&1");
  edit("mine", 9, "m4");
  edit("theirs", 2, "t4");
  ok(&dir, "$NV take mine theirs 2>&1");
  holds("mine", "t4 m4");
  // Put back there, what was taken from here is put back here too.
  edit("theirs", 9, "9");
  let (code, said) = code_of(&dir, "$NV take mine theirs 2>&1");
  assert!(code == 2 && said.contains("a.txt"), "changed here since, and put back there: {said}");
  // By way of a third: what the first already brought does not meet the second's own next.
  let dir = two("third");
  ok(&dir, "$NV fork mine third");
  let edit = |of: &str, line: u32, text: &str| {
    ok(&dir, &format!("cd {of} && perl -pi -e 's/.*/{text}/ if $. == {line}' a.txt && $NV checkpoint . 2>&1"));
  };
  edit("third", 5, "c1");
  ok(&dir, "$NV take theirs third 2>&1 && $NV checkpoint theirs 2>&1 && $NV take mine theirs 2>&1");
  edit("third", 5, "c2");
  ok(&dir, "$NV take mine third 2>&1");
  assert_eq!(ok(&dir, "sed -n 5p mine/a.txt"), "c2");
}

#[test]
fn only_a_state_every_condition_there_passed_on_is_taken() {
  let dir = two("which");
  not_taken(&dir, "$NV take mine theirs 2>&1", 2, "no checkpoint");
  ok(&dir, THEIRS);
  // The latest state does not pass there: the last that did is what is taken.
  let (code, _) = code_of(&dir, "cd theirs && echo 0 > limit && echo bad >> a.txt && $NV checkpoint . 2>&1");
  assert_eq!(code, 1);
  ok(&dir, "$NV take mine theirs 2>&1");
  assert_eq!(ok(&dir, "tail -n 1 mine/a.txt; cat mine/limit"), "10\n2");
  not_taken(&dir, "$NV take mine mine 2>&1", 2, "itself");
  not_taken(&dir, "$NV take mine nowhere 2>&1", 2, "nowhere");
  // No condition here: nothing to try it with.
  let dir = two("none-here");
  ok(&dir, THEIRS);
  ok(&dir, "rm mine/nv.toml");
  not_taken(&dir, "$NV take mine theirs 2>&1", 2, "declares no conditions");
  // A workspace of another history.
  let dir = two("strangers");
  ok(
    &dir,
    "rm -rf theirs && cp -R mine/nv.toml . && mkdir theirs && mv nv.toml theirs && cd theirs && $NV git init -q -b main . && echo 2 > limit && $NV git add -A && $NV git commit -q -m other && $NV checkpoint . 2>&1",
  );
  not_taken(&dir, "$NV take mine theirs 2>&1", 2, "no commit in common");
}

#[test]
fn the_conditions_run_are_the_ones_here_and_those_that_arrive_wait_to_be_read() {
  let dir = two("conditions");
  ok(&dir, "cd theirs && printf '[checks.few]\\nrun = \"touch ../ran-theirs\"\\n' > nv.toml && $NV checkpoint . 2>&1 && rm ../ran-theirs");
  let said = ok(&dir, "$NV take mine theirs 2>&1");
  assert!(said.contains("nv trust"), "{said}");
  assert!(!dir.join("ran-theirs").exists(), "a condition of the other workspace ran here unread");
  let (code, said) = code_of(&dir, "$NV checkpoint mine 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(!dir.join("ran-theirs").exists());
  ok(&dir, "$NV trust mine && $NV checkpoint mine 2>&1");
  assert!(dir.join("ran-theirs").exists());
}

#[test]
fn files_changed_here_while_the_conditions_ran_are_not_what_passed() {
  let dir = two("moved");
  ok(
    &dir,
    "cd mine && printf '[checks.slow]\\nrun = \"touch ../started; sleep 2\"\\n' > nv.toml && $NV commit . slow --no-checks && rm -rf ../theirs && $NV fork . ../theirs",
  );
  ok(&dir, "cd theirs && echo x > x.txt && $NV checkpoint . 2>&1 && rm ../started");
  let (code, said) = code_of(
    &dir,
    "($NV take mine theirs 2>&1; echo \"exit $?\") > out & i=0; while [ ! -e started ] && [ $i -lt 200 ]; do sleep 0.05; i=$((i+1)); done; echo mine > mine/m.txt; wait; cat out",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("exit 1") && said.contains("changed"), "{said}");
  assert_eq!(ok(&dir, "ls mine | tr '\\n' ' '"), "a.txt b.txt limit m.txt nv.toml");
}

#[test]
fn a_take_killed_is_finished_by_the_next_and_its_copy_is_removed() {
  // In the copy, which has the three files written first, and then here.
  for point in ["take-file", "take-head", "take-tried", "take-pending", "take-file:4", "take-file:6", "take-head:2", "take-written"] {
    let dir = two(&format!("killed-{}", point.replace(':', "-")));
    ok(&dir, THEIRS);
    ok(&dir, "echo mine > mine/my.part");
    let (code, _) = code_of(&dir, &format!("NV_DIE_AT={point} $NV take mine theirs 2>&1"));
    assert_ne!(code, 0);
    let said = ok(&dir, "$NV take mine theirs 2>&1");
    assert_eq!(ok(&dir, "sed -n 2p mine/a.txt; ls mine | tr '\\n' ' '"), "two\na.txt limit my.part nv.toml their.part", "{point}: {said}");
    assert_eq!(beside(&dir), "", "{point}");
    assert!(!ok(&dir, "$NV checkpoint mine 2>&1").contains("cut short"));
  }
}

/// Killed once the files were written and before what was taken in was noted: the next checkpoint
/// is still merged from the one that is here. And conditions that came with it wait to be read,
/// without keeping what was cut short from being finished.
#[test]
fn what_a_killed_take_left_is_known_for_what_it_is() {
  for (point, alone) in [("take-file:5", "take-file:2"), ("take-head:2", "take-head:2"), ("take-written", "take-written")] {
    let dir = two(&format!("killed-noted-{}", point.replace(':', "-")));
    ok(&dir, THEIRS);
    ok(&dir, "cd mine && perl -pi -e 's/^9$/nine/' a.txt");
    assert_ne!(code_of(&dir, &format!("NV_DIE_AT={point} $NV take mine theirs 2>&1")).0, 0);
    ok(&dir, "cd theirs && perl -pi -e 's/^two$/TWO/' a.txt && $NV checkpoint . 2>&1");
    let said = ok(&dir, "$NV take mine theirs 2>&1");
    assert_eq!(ok(&dir, "sed -n '2p;9p' mine/a.txt | tr '\\n' ' '"), "TWO nine", "{point}: {said}");
    // What came is an `nv.toml`: finished all the same, and held.
    let dir = two(&format!("killed-held-{}", point.replace(':', "-")));
    ok(&dir, "cd theirs && printf '[checks.few]\nrun = \"touch ../ran-theirs\"\n' > nv.toml && $NV checkpoint . 2>&1 && rm ../ran-theirs");
    assert_ne!(code_of(&dir, &format!("NV_DIE_AT={alone} $NV take mine theirs 2>&1")).0, 0);
    let (code, said) = code_of(&dir, "$NV take mine theirs 2>&1");
    assert!(code == 2 && said.contains("nv trust"), "{point}: {code} {said}");
    assert_eq!(beside(&dir), "", "{point}");
    assert!(!dir.join("ran-theirs").exists());
    ok(&dir, "$NV trust mine && $NV checkpoint mine 2>&1");
  }
  // Killed before anything was written, nothing is taken for what is here.
  let dir = two("killed-before");
  ok(&dir, THEIRS);
  ok(&dir, "cd mine && perl -pi -e 's/^9$/nine/' a.txt");
  assert_ne!(code_of(&dir, "NV_DIE_AT=take-pending $NV take mine theirs 2>&1").0, 0);
  ok(&dir, "$NV take mine theirs 2>&1");
  assert_eq!(ok(&dir, "sed -n '2p;9p' mine/a.txt | tr '\\n' ' '; ls mine/*.part"), "two nine mine/their.part");
}

/// A directory made a file on the other side, and a file made a directory, with nothing here in
/// the way; and with something.
#[test]
fn a_directory_and_a_file_change_places() {
  let dir = two("places");
  ok(&dir, "cd mine && mkdir d && echo x > d/x && echo f > f && $NV commit . both --no-checks && rm -rf ../theirs && $NV fork . ../theirs");
  ok(&dir, "cd theirs && rm -r d f && echo d > d && mkdir f && echo y > f/y && $NV checkpoint . 2>&1");
  ok(&dir, "$NV fork mine edited && echo mine > edited/d/mine && $NV fork mine changed && echo mine > changed/f");
  ok(&dir, "$NV take mine theirs 2>&1");
  assert_eq!(ok(&dir, "cat mine/d mine/f/y"), "d\ny");
  for (of, names) in [("edited", "d"), ("changed", "f")] {
    let was = files(&dir, of);
    let (code, said) = code_of(&dir, &format!("$NV take {of} theirs 2>&1"));
    assert!(code == 2 && said.contains(&format!("not to be merged: {names}")), "{of}: {code} {said}");
    assert_eq!(files(&dir, of), was);
  }
}

/// Killed at each file it writes while a directory becomes a file and a file a directory: the next
/// taking finishes it, and what is on disk is what was taken in.
#[test]
fn a_change_of_places_cut_short_is_finished() {
  let dir = two("places-killed");
  ok(
    &dir,
    "cd mine && mkdir d && echo x > d/x && echo z > d/z && echo f > f && $NV commit . both --no-checks && rm -rf ../theirs && $NV fork . ../theirs",
  );
  ok(&dir, "cd theirs && rm -r d f && echo d > d && mkdir f && echo y > f/y && $NV checkpoint . 2>&1");
  let mut killed = 0;
  for nth in 1..=12 {
    ok(&dir, "rm -rf here && $NV fork mine here && echo own > here/own");
    let (code, _) = code_of(&dir, &format!("NV_DIE_AT=take-file:{nth} $NV take here theirs 2>&1"));
    killed += u32::from(code != 0);
    let said = ok(&dir, "$NV take here theirs 2>&1");
    let now = code_of(&dir, "cd here && cat d f/y own && $NV status . 2>&1");
    assert!(now.0 == 0 && now.1.starts_with("d\ny\nown"), "file {nth}: {said}\n{now:?}");
  }
  // What was written in the directory after the kill is not nv's to remove, nor in the way of the rest.
  let mut met = 0;
  for nth in 1..=killed {
    ok(&dir, "rm -rf here && $NV fork mine here");
    assert_ne!(code_of(&dir, &format!("NV_DIE_AT=take-file:{nth} $NV take here theirs 2>&1")).0, 0);
    if ok(&dir, "test -f here/d && echo file || echo no") == "file" {
      continue;
    }
    let cut = ok(&dir, "test -e here/d/x && echo no || echo yes") == "yes";
    ok(&dir, "mkdir -p here/d && echo late > here/d/late");
    let (code, said) = code_of(&dir, "$NV take here theirs 2>&1");
    assert_eq!(ok(&dir, "cat here/d/late"), "late", "file {nth}: {said}");
    if cut {
      met += 1;
      assert!(said.contains("left as they are: d"), "file {nth}: {code} {said}");
      assert_eq!(ok(&dir, "cat here/f/y"), "y", "file {nth}: {said}");
    }
  }
  assert!(met > 0, "never killed between the directory's files and the file");
  // Two paths written and two removed, or more, in the copy and then here.
  assert!(killed >= 8, "killed {killed} times");
}

/// What stands where the copy would go is not nv's to remove.
#[test]
fn a_directory_in_the_place_of_the_copy_is_left_alone() {
  let dir = two("place");
  ok(&dir, THEIRS);
  // The number of the process is known before nv is: `exec` keeps the shell's.
  let (code, said) = code_of(&dir, "sh -c 'mkdir .mine.nv-take-$$ && echo kept > .mine.nv-take-$$/file && exec $NV take mine theirs' 2>&1");
  assert_eq!(code, 2, "{said}");
  assert_eq!(ok(&dir, "cat .mine.nv-take-*/file"), "kept");
}

/// A directory of the tree that may not be written in: said before anything is run or written.
#[test]
fn a_directory_that_may_not_be_written_in_is_named_first() {
  let dir = two("closed");
  ok(&dir, "cd mine && mkdir d && echo x > d/x && echo y > d/y && $NV commit . d --no-checks && rm -rf ../theirs && $NV fork . ../theirs");
  ok(&dir, "cd theirs && rm d/x && $NV checkpoint . 2>&1 && chmod a-w ../mine/d");
  let said = not_taken(&dir, "$NV take mine theirs 2>&1", 2, "may not be written in");
  assert!(!said.contains("few"), "{said}");
  ok(&dir, "chmod u+w mine/d && $NV take mine theirs 2>&1 && test ! -e mine/d/x");
}

/// Workspaces on one store, which is in neither, and workspaces that share nothing but history.
#[test]
fn workspaces_need_share_no_more_than_history() {
  let dir = two("stores");
  ok(
    &dir,
    "rm -rf theirs && cp -R mine/.nv/store store && id=$($NV git -C mine rev-parse HEAD) && rm -rf mine && $NV checkout store $id mine && $NV checkout store $id theirs && cp -R store other && $NV checkout other $id apart",
  );
  ok(&dir, THEIRS);
  ok(&dir, "$NV take mine theirs 2>&1");
  ok(&dir, "$NV take apart theirs 2>&1");
  for of in ["mine", "apart"] {
    assert_eq!(ok(&dir, &format!("sed -n 2p {of}/a.txt; cat {of}/their.part")), "two\nnew");
    ok(&dir, &format!("$NV commit {of} taken 2>&1"));
  }
  // In a workspace of some directories, what is outside them has nowhere to be tried.
  ok(&dir, "cd theirs && mkdir sub && echo s > sub/s && cp nv.toml sub/ && $NV commit . sub 2>&1");
  ok(&dir, "$NV checkout store $(cd theirs && $NV git rev-parse HEAD) view nv.toml sub limit");
  ok(&dir, "cd theirs && echo t > sub/s && echo out > out.txt && $NV checkpoint . 2>&1");
  let (code, said) = code_of(&dir, "$NV take view theirs 2>&1");
  assert!(code == 2 && said.contains("out.txt"), "{code} {said}");
}

/// Beside Git, what is taken in is a change in the files that Git has not committed, and Git's
/// own index and history are as they were.
#[test]
fn beside_git_it_is_a_change_not_committed() {
  let dir = two("git");
  ok(
    &dir,
    "rm -rf theirs && mkdir g && cp mine/*.txt mine/limit mine/nv.toml g && cd g && git init -q -b main . && git add -A && git commit -q -m base && $NV adopt . && cd .. && $NV fork g theirs",
  );
  ok(&dir, "cd theirs && echo x > x.txt && $NV checkpoint . 2>&1");
  ok(&dir, "$NV take g theirs 2>&1");
  assert_eq!(ok(&dir, "cd g && git status --porcelain && git log --format=%s"), "?? x.txt\nbase");
  assert_eq!(beside(&dir), "");
}

/// Against a server: what was taken in early and then arrives by the ref, or is pushed from here
/// first, is there once. And what the ref had there and not here comes by the ref.
#[test]
fn what_was_taken_in_early_meets_itself_at_the_ref() {
  let Ok(server) = std::env::var("NV_SERVER") else {
    eprintln!("NV_SERVER is not set: skipping the test against a server");
    return;
  };
  let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
  for first in ["mine", "theirs"] {
    let url = format!("{}/t/take-{first}-{unique}", server.trim_end_matches('/'));
    let dir = two(&format!("ref-{first}"));
    ok(&dir, &format!("$NV remote mine {url} main && $NV push mine && rm -rf theirs && $NV clone {url} main theirs && $NV trust theirs"));
    ok(&dir, "cd theirs && perl -pi -e 's/^2$/two/' a.txt && echo new > their.part && $NV checkpoint . 2>&1");
    ok(&dir, "cd mine && perl -pi -e 's/^9$/nine/' a.txt && cd .. && $NV take mine theirs 2>&1");
    let second = if first == "mine" { "theirs" } else { "mine" };
    ok(&dir, &format!("$NV commit {first} 'one' 2>&1 && $NV push {first} 2>&1"));
    ok(&dir, &format!("$NV sync {second} 2>&1"));
    assert_eq!(ok(&dir, &format!("cat {second}/a.txt | tr '\\n' ' '")), "1 two 3 4 5 6 7 8 nine 10", "{first} first");
    // Of `theirs` nothing is left to commit where `mine` published it; of `mine`, its own line.
    let left = ok(&dir, &format!("$NV git -C {second} diff HEAD | grep '^[-+][^-+]' || true"));
    assert_eq!(left, if first == "mine" { "" } else { "-9\n+nine" }, "{first} first");
    // Behind the ref the other stands on: caught up first.
    ok(
      &dir,
      &format!(
        "cd {first} && echo more > more.txt && $NV commit . more 2>&1 && $NV push . 2>&1 && echo x > x.txt && $NV checkpoint . 2>&1"
      ),
    );
    let (code, said) = code_of(&dir, &format!("$NV take {second} {first} 2>&1"));
    assert!(code == 2 && said.contains("nv sync"), "{code} {said}");
    ok(&dir, &format!("$NV sync {second} 2>&1 && $NV take {second} {first} 2>&1"));
    assert_eq!(ok(&dir, &format!("cat {second}/x.txt")), "x");
    ok(&dir, &format!("$NV commit {second} last 2>&1 && $NV push {second} 2>&1 && $NV sync {first} 2>&1"));
    assert_eq!(files(&dir, "mine"), files(&dir, "theirs"), "{first} first");
  }
}
