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
  // Put back there and not committed so, what was taken from here is only not there.
  edit("theirs", 9, "9");
  let said = ok(&dir, "$NV take mine theirs 2>&1");
  assert!(said.contains("put back there since, not committed so: a.txt"), "{said}");
  holds("mine", "t4 m4");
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
  // What was written in the directory after the kill is not nv's to remove: the taking is undone.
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
      assert!(code == 2 && said.contains("since the `nv take` was cut short: d."), "file {nth}: {code} {said}");
      assert_eq!(ok(&dir, "cat here/f here/d/x here/d/z"), "f\nx\nz", "what was written is put back, file {nth}: {said}");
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

/// Workspaces `a`, `b`, ... of one history, each with `f` of twenty lines and `g` of five.
fn several(name: &str, of: &[&str]) -> PathBuf {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("take-{name}"));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(dir.join("p")).unwrap();
  std::fs::write(dir.join("p/nv.toml"), "[checks.t]\nrun = \"true\"\n").unwrap();
  ok(&dir, "cd p && $NV git init -q -b main . && seq 1 20 > f && seq 1 5 > g && $NV git add -A && $NV git commit -q -m base");
  for name in of {
    ok(&dir, &format!("$NV fork p {name}"));
  }
  dir
}

/// The same beside Git: each a repository of its own.
fn several_beside_git(name: &str, of: &[&str]) -> PathBuf {
  let dir = several(name, &[]);
  ok(&dir, "rm -rf p/.nv && cd p && git init -q -b main . && git add -A && git commit -q -m base && $NV adopt .");
  for name in of {
    ok(&dir, &format!("$NV fork p {name}"));
  }
  dir
}

fn line(dir: &Path, of: &str, n: usize) -> String {
  ok(dir, &format!("sed -n {n}p {of}"))
}

/// A second later, or the same work recorded in two workspaces is one state.
const LATER: &str = "sleep 1.1";

#[test]
fn a_line_its_writer_took_back_stays_out_by_whatever_way_it_comes() {
  let dir = several("back", &["a", "b", "c"]);
  ok(&dir, &format!("perl -pi -e 's/^5$/five/' c/f && $NV checkpoint c 2>&1 && {LATER}"));
  ok(&dir, "perl -pi -e 's/^10$/aa/' a/f && $NV take a c 2>&1");
  ok(&dir, &format!("perl -pi -e 's/^five$/5/' c/f && $NV checkpoint c 2>&1 && {LATER}"));
  ok(&dir, "perl -pi -e 's/^15$/bb/' b/f && $NV take b c 2>&1");
  ok(&dir, "$NV checkpoint a 2>&1 && $NV take b a 2>&1");
  assert_eq!((line(&dir, "b/f", 5), line(&dir, "b/f", 10), line(&dir, "b/f", 15)), ("5".into(), "aa".into(), "bb".into()));
  ok(&dir, "$NV checkpoint b 2>&1 && $NV take c b 2>&1");
  assert_eq!(line(&dir, "c/f", 5), "5");
}

#[test]
fn two_that_took_the_same_checkpoint_merge_from_it() {
  let dir = several("same", &["a", "b", "c"]);
  ok(&dir, &format!("perl -pi -e 's/^5$/five/; s/^15$/fifteen/' a/f && $NV checkpoint a 2>&1 && echo c > c/c && {LATER}"));
  ok(&dir, "$NV take b a 2>&1 && $NV take c a 2>&1");
  // One goes on with a line, the other takes another out.
  ok(&dir, "perl -pi -e 's/^five$/fuenf/' b/f && $NV checkpoint b 2>&1");
  ok(&dir, "perl -pi -e 's/^fifteen$/15/' c/f && $NV checkpoint c 2>&1");
  ok(&dir, "$NV take b c 2>&1 && $NV checkpoint b 2>&1 && $NV take c b 2>&1");
  for of in ["b/f", "c/f"] {
    assert_eq!((line(&dir, of, 5), line(&dir, of, 15)), ("fuenf".into(), "15".into()), "{of}");
  }
}

#[test]
fn work_goes_round_through_three_without_meeting_itself() {
  let dir = several_beside_git("round", &["a", "b", "c"]);
  for round in 1..=3 {
    for (n, (of, from)) in [("a", "c"), ("b", "a"), ("c", "b")].into_iter().enumerate() {
      let at = 4 * n + 2;
      ok(&dir, &format!("perl -pi -e 's/.*/{of} {round}/ if $. == {at}' {of}/f && $NV checkpoint {of} 2>&1"));
      if round > 1 || of != "a" {
        ok(&dir, &format!("$NV take {of} {from} 2>&1 && $NV checkpoint {of} 2>&1"));
      }
    }
  }
  assert_eq!((line(&dir, "c/f", 2), line(&dir, "c/f", 6), line(&dir, "c/f", 10)), ("a 3".into(), "b 3".into(), "c 3".into()));
}

/// Put back and not committed so, as `git reset --hard` and `git stash` do it, is nothing anybody
/// meant for the other's work: it comes again, and nothing of it is taken from its writer. Taken
/// out of a commit that had it, it stays out.
#[test]
fn what_was_put_back_is_taken_again_and_what_was_committed_out_is_not() {
  let dir = several_beside_git("reset", &["a", "b"]);
  ok(&dir, &format!("perl -pi -e 's/^5$/five/' b/f && echo new > b/new && $NV checkpoint b 2>&1 && {LATER} && $NV take a b 2>&1"));
  ok(&dir, "git -C a stash -q -u && perl -pi -e 's/^5$/5 by a/' a/g && $NV checkpoint a 2>&1");
  let said = ok(&dir, "$NV take b a 2>&1");
  assert!(said.contains("put back there since, not committed so: f, new"), "{said}");
  assert_eq!((line(&dir, "b/f", 5), line(&dir, "b/new", 1), line(&dir, "b/g", 5)), ("five".into(), "new".into(), "5 by a".into()));
  let said = ok(&dir, "$NV take a b 2>&1");
  assert!(said.contains("taken in before, put back since"), "{said}");
  assert_eq!((line(&dir, "a/f", 5), line(&dir, "a/new", 1)), ("five".into(), "new".into()));
  // Committed, by Git itself, and then taken out.
  ok(&dir, "cd a && git add -A && git commit -qm with && perl -pi -e 's/^five$/5/' f && rm new && git commit -qam without");
  ok(&dir, "perl -pi -e 's/^15$/more/' b/f && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
  assert_eq!((line(&dir, "a/f", 5), line(&dir, "a/f", 15)), ("5".into(), "more".into()));
  assert!(!dir.join("a/new").exists());
  ok(&dir, "$NV checkpoint a 2>&1 && $NV take b a 2>&1");
  assert_eq!(line(&dir, "b/f", 5), "5");
  assert!(!dir.join("b/new").exists());
}

/// What a workspace wrote itself, and took in again from one that had it from there, is its own to
/// take out.
#[test]
fn its_own_line_come_back_to_a_writer_is_still_its_own() {
  let dir = several("own", &["a", "b"]);
  ok(&dir, &format!("perl -pi -e 's/^5$/five/' b/f && $NV checkpoint b 2>&1 && {LATER} && $NV take a b 2>&1 && $NV checkpoint a 2>&1"));
  ok(&dir, "$NV take b a 2>&1 && perl -pi -e 's/^five$/5/' b/f && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
  assert_eq!(line(&dir, "a/f", 5), "5");
}

/// Two whose work is all in the other: neither is what the other is to be merged from less of.
#[test]
fn two_that_each_have_all_of_the_other_merge_from_that() {
  let dir = several("each", &["a", "b"]);
  ok(&dir, &format!("perl -pi -e 's/^5$/five/' b/f && $NV checkpoint b 2>&1 && {LATER} && $NV take a b 2>&1 && $NV checkpoint a 2>&1"));
  ok(&dir, "$NV take b a 2>&1 && $NV take a b 2>&1");
  ok(&dir, "perl -pi -e 's/^five$/fuenf/' b/f && $NV take b a 2>&1 && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
  assert_eq!(line(&dir, "a/f", 5), "fuenf");
}

#[test]
fn going_back_undoes_a_taking_whatever_is_recorded_after_it() {
  for then in ["checkpoint a", "commit a gone-back"] {
    let dir = several(&format!("restore-{}", &then[..4]), &["a", "b"]);
    ok(&dir, &format!("perl -pi -e 's/^1$/one/' a/f && perl -pi -e 's/^5$/five/' b/f && $NV checkpoint b 2>&1 && {LATER}"));
    let said = ok(&dir, "$NV take a b 2>&1");
    let id = said.split("nv restore a ").nth(1).unwrap().split('`').next().unwrap().to_string();
    ok(&dir, &format!("$NV restore a {id} 2>&1 && $NV {then} 2>&1"));
    assert_eq!(line(&dir, "a/f", 5), "5");
    ok(&dir, "$NV checkpoint a 2>&1 && $NV take b a 2>&1");
    assert_eq!(line(&dir, "b/f", 5), "five", "after {then}: its writer lost it");
    ok(&dir, "$NV take a b 2>&1");
    assert_eq!(line(&dir, "a/f", 5), "five", "after {then}");
  }
}

/// Gone back, and the same line written otherwise: what comes by a third meets it, and is not said
/// to be in.
#[test]
fn another_line_in_the_place_of_one_undone_is_not_it() {
  let dir = several("instead", &["a", "b", "c"]);
  ok(&dir, &format!("$NV mark a before && perl -pi -e 's/^5$/five/' b/f && $NV checkpoint b 2>&1 && {LATER}"));
  ok(&dir, "$NV take c b 2>&1 && $NV checkpoint c 2>&1 && $NV take a b 2>&1");
  ok(&dir, "$NV restore a before 2>&1 && perl -pi -e 's/^5$/cinq/' a/f");
  let (code, said) = code_of(&dir, "$NV take a c 2>&1");
  assert!(code == 2 && said.contains("the same lines changed in both"), "{code} {said}");
  assert_eq!(line(&dir, "a/f", 5), "cinq");
}

/// And where the writer went back themselves, that is what is taken, once it is checked.
#[test]
fn a_writer_who_went_back_is_followed() {
  let dir = several("gone", &["a", "b"]);
  ok(&dir, &format!("$NV mark b before && perl -pi -e 's/^5$/five/' b/f && $NV checkpoint b 2>&1 && {LATER} && $NV take a b 2>&1"));
  ok(&dir, "$NV restore b before 2>&1");
  let was = ok(&dir, "cat a/f");
  let (code, said) = code_of(&dir, "$NV take a b 2>&1");
  assert!(code == 2 && said.contains("has gone back from its last checkpoint") && said.contains("nv checkpoint"), "{code} {said}");
  assert_eq!(ok(&dir, "cat a/f"), was);
  ok(&dir, "$NV checkpoint b 2>&1 && $NV take a b 2>&1");
  assert_eq!(line(&dir, "a/f", 5), "5");
}

/// A directory removed, and another workspace made under its name: what the first gave is no work
/// of the second's to take back.
#[test]
fn a_workspace_made_again_under_a_name_is_another() {
  let dir = several("again", &["a", "b"]);
  ok(&dir, "perl -pi -e 's/^5$/five/' b/f && echo new > b/new && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
  ok(&dir, "rm -rf b && $NV fork p b && perl -pi -e 's/^15$/more/' b/f && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
  assert_eq!((line(&dir, "a/f", 5), line(&dir, "a/f", 15), line(&dir, "a/new", 1)), ("five".into(), "more".into(), "new".into()));
}

#[test]
fn a_commit_made_with_git_is_no_reason_to_forget() {
  let dir = several_beside_git("commit", &["a", "b"]);
  ok(&dir, "perl -pi -e 's/^5$/five/' b/f && $NV checkpoint b 2>&1 && $NV take a b 2>&1 && git -C a commit -qam with");
  ok(&dir, "perl -pi -e 's/^five$/fuenf/' b/f && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
  assert_eq!(line(&dir, "a/f", 5), "fuenf");
  // Both on a commit of Git's that nv has not been told of: a checkpoint stands on it.
  ok(&dir, "git -C b commit -qam b && git -C a reset -q --hard && git -C a pull -q --no-rebase --no-edit -X theirs ../b main");
  ok(&dir, "git -C b pull -q ../a main && perl -pi -e 's/^fuenf$/cinq/' b/f && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
  assert_eq!(line(&dir, "a/f", 5), "cinq");
}

/// A checkpoint on a commit Git made is in the log by its mark alone: it is what the two have in
/// common all the same.
#[test]
fn a_checkpoint_of_a_commit_of_gits_is_one_the_workspace_was_at() {
  let dir = several_beside_git("marked", &["a", "b"]);
  ok(&dir, "perl -pi -e 's/^5$/five/' a/f && git -C a commit -qam five && $NV checkpoint a 2>&1");
  ok(&dir, "$NV take b a 2>&1 && echo b > b/b && $NV checkpoint b 2>&1");
  ok(&dir, "perl -pi -e 's/^five$/cinq/' a/f && $NV take a b 2>&1");
  assert_eq!((line(&dir, "a/f", 5), line(&dir, "a/b", 1)), ("cinq".into(), "b".into()));
}

#[test]
fn in_the_middle_of_a_merge_of_gits_nothing_is_taken_in() {
  let dir = several_beside_git("merge", &["a", "b"]);
  ok(&dir, "echo x > b/x && $NV checkpoint b 2>&1");
  ok(
    &dir,
    "cd a && git checkout -qb side && perl -pi -e 's/^5$/side/' f && git commit -qam side && git checkout -q main && perl -pi -e 's/^5$/main/' f && git commit -qam main && ! git merge -q side",
  );
  let (code, said) = code_of(&dir, "$NV take a b 2>&1");
  assert!(code == 2 && said.contains("Git is in the middle of"), "{code} {said}");
  assert!(!dir.join("a/x").exists());
  ok(&dir, "git -C a merge --abort && $NV take a b 2>&1");
  assert_eq!(line(&dir, "a/x", 1), "x");
}

/// A file Git writes otherwise than it keeps it is changed by nobody for that.
#[test]
fn a_file_under_ident_or_a_filter_is_as_the_commit_has_it() {
  for (name, rule) in [("ident", "ident"), ("filter", "filter=up")] {
    let dir = several_beside_git(&format!("rule-{name}"), &[]);
    ok(&dir, "cd p && rm -rf .nv && git config filter.up.clean 'tr A-Z a-z' && git config filter.up.smudge 'tr a-z A-Z'");
    ok(
      &dir,
      &format!(
        "cd p && (echo '$Id$'; echo one; seq 2 20) > v.c && echo '*.c {rule}' > .gitattributes && git add -A && git commit -qm rule && rm v.c && git checkout -q v.c && $NV adopt . 2>&1"
      ),
    );
    ok(&dir, "$NV fork p a && $NV fork p b && cp b/v.c v.c && rm b/v.c && $NV checkpoint b 2>&1 && $NV take a b --try 2>&1");
    // Beside the line that is written otherwise.
    ok(&dir, "sed 's/^one$/first/; s/^ONE$/FIRST/' v.c > b/v.c && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
    assert_eq!(ok(&dir, "cat a/v.c"), ok(&dir, "cat b/v.c"), "{name}");
  }
}

/// A file saved while the two are being put here is the writer's, wherever in it the save falls.
#[test]
fn a_file_saved_while_it_is_written_is_kept() {
  // Between the two looks at it before it is written over, and between the last and the writing.
  for point in ["take-looked", "take-placing"] {
    saved_while_written(point);
  }
}

fn saved_while_written(point: &str) {
  let dir = several(&format!("saved-{point}"), &["a", "b"]);
  ok(&dir, "perl -pi -e 's/^5$/five/' b/f && $NV checkpoint b 2>&1");
  let taking = format!("(NV_PAUSE_AT={point} $NV take a b > said 2>&1; echo $? > code) & sleep");
  // The point is reached some time after the start: a save every 20 ms, and each has to be somewhere.
  let (_, said) = code_of(
    &dir,
    &format!(
      "{taking} 0.01; while ! [ -e a/.nv/take-pending ] && ! [ -e code ]; do sleep 0.01; done; for i in $(seq 1 200); do echo \"save $i\" >> a/f; [ -e code ] && break; sleep 0.02; done; wait; echo $i; cat said"
    ),
  );
  let saves: usize = said.lines().next().unwrap().trim().parse().unwrap();
  assert!(saves > 10, "{said}");
  let mut held = ok(&dir, "cat a/f");
  for id in ok(&dir, "$NV log a | awk '{print $3}' | sort -u").lines() {
    let (code, text) =
      code_of(&dir, &format!("rm -rf at && $NV fork a at >/dev/null 2>&1 && $NV restore at {id} >/dev/null 2>&1 && cat at/f"));
    if code == 0 {
      held.push('\n');
      held.push_str(&text);
    }
  }
  for n in 1..=saves {
    assert!(held.lines().any(|line| line == format!("save {n}")), "save {n} is nowhere ({point}):\n{said}");
  }
}

/// Killed between two files, and the one not written yet edited: what the other has of it is not
/// in, and is not taken for it.
#[test]
fn an_edit_to_a_file_a_killed_taking_had_not_written_leaves_the_others_to_be_taken() {
  let dir = several("half", &["a", "b"]);
  ok(&dir, &format!("perl -pi -e 's/^5$/five/' b/f && perl -pi -e 's/^1$/one/' b/g && $NV checkpoint b 2>&1 && {LATER}"));
  // Two files are written in the copy first.
  let (code, _) = code_of(&dir, "NV_DIE_AT=take-file:3 $NV take a b 2>&1");
  assert_ne!(code, 0);
  assert_ne!(line(&dir, "a/f", 5) == "5", line(&dir, "a/g", 1) == "1", "one of the two is written");
  let left = if line(&dir, "a/f", 5) == "5" { ("f", 15, 5, "five") } else { ("g", 5, 1, "one") };
  ok(&dir, &format!("perl -pi -e 's/.*/mine/ if $. == {}' a/{}", left.1, left.0));
  ok(&dir, "$NV take a b 2>&1");
  let of = format!("a/{}", left.0);
  assert_eq!((line(&dir, &of, left.1), line(&dir, &of, left.2)), ("mine".into(), left.3.into()));
  ok(&dir, "$NV checkpoint a 2>&1 && $NV take b a 2>&1");
  assert_eq!((line(&dir, "b/f", 5), line(&dir, "b/g", 1)), ("five".into(), "one".into()));
}

/// The other workspace is only read, and read as what somebody else may have written.
#[test]
fn nothing_of_the_others_is_written_or_waited_for() {
  // Every file and directory of it: what it is, when it was written, and what is in it.
  fn all(at: &Path, out: &mut Vec<String>) {
    use std::os::unix::fs::MetadataExt;
    for entry in std::fs::read_dir(at).unwrap() {
      let path = entry.unwrap().path();
      let meta = std::fs::symlink_metadata(&path).unwrap();
      let held = if meta.is_file() { blake3::hash(&std::fs::read(&path).unwrap()).to_string() } else { String::new() };
      out.push(format!("{} {:o} {} {}.{} {held}", path.display(), meta.mode(), meta.len(), meta.mtime(), meta.mtime_nsec()));
      if meta.is_dir() {
        all(&path, out);
      }
    }
    out.sort();
  }
  let sum = |dir: &Path| {
    let mut out = Vec::new();
    all(&dir.join("b"), &mut out);
    out
  };
  let dir = several("read", &["a", "o"]);
  // Of its own, not sharing the files of the store.
  ok(&dir, "cp -r o b && rm -rf o && echo new > b/new && $NV checkpoint b 2>&1 && rm b/.nv/store/roots.map && cp -r b was");
  let was = sum(&dir);
  ok(&dir, "$NV take a b --try 2>&1 && $NV take a b 2>&1");
  assert_eq!(sum(&dir), was);
  for note in ["oplog", "checks/passed", "taken", "store/objects.idx", "store/roots.map"] {
    let fresh = "rm -rf a b && $NV fork p a && cp -r was b";
    ok(&dir, &format!("{fresh} && rm -f b/.nv/{note} && mkfifo b/.nv/{note}"));
    let (code, said) = code_of(&dir, "NV_TIMEOUT=20 $NV take a b 2>&1");
    assert!(code == 0 || code == 2 && said.contains("is no file"), "{note}: {code} {said}");
    ok(&dir, &format!("{fresh} && seq 1 9 > precious && rm -f b/.nv/{note} && ln -s ../../../precious b/.nv/{note} && cp precious kept"));
    code_of(&dir, "NV_TIMEOUT=20 $NV take a b 2>&1");
    ok(&dir, "cmp precious kept");
  }
  // A cache of trees that is wrong: they are worked out from the commits.
  ok(&dir, "rm -rf a b && $NV fork p a && $NV fork p o && cp -r o b && rm -rf o && echo new > b/new && $NV checkpoint b 2>&1");
  ok(&dir, "perl -e 'open F,\"+<\",\"b/.nv/store/roots.map\"; seek F,-33,2; print F \"\\0\"x33'");
  ok(&dir, "$NV take a b 2>&1");
  assert_eq!(ok(&dir, "ls a | tr '\\n' ' '"), "f g new nv.toml");
}

/// What the conditions leave behind goes with the copy, and nothing outside it is touched.
#[test]
fn the_copy_goes_whole_and_takes_nothing_with_it() {
  let dir = several("copy", &["a", "b"]);
  ok(&dir, "echo build/ > a/.gitignore && echo x > b/x && $NV checkpoint b 2>&1 && echo c > cached && chmod 444 cached");
  std::fs::write(
    dir.join("a/nv.toml"),
    "[checks.t]\nrun = \"mkdir build && ln ../cached build/cached && chmod 500 build; (while sleep 0.1; do echo x >> ../ran; done) >/dev/null 2>&1 & sleep 0.3\"\n",
  )
  .unwrap();
  ok(&dir, "$NV take a b 2>&1");
  assert_eq!(beside(&dir), "");
  use std::os::unix::fs::PermissionsExt;
  let mode = |of: &str| std::fs::metadata(dir.join(of)).unwrap().permissions().mode() & 0o777;
  assert_eq!((mode("cached"), mode("a/.nv/store/objects.seg") & 0o111), (0o444, 0));
  let ran = ok(&dir, "wc -c < ran");
  std::thread::sleep(std::time::Duration::from_millis(400));
  assert_eq!(ok(&dir, "wc -c < ran"), ran, "what a condition left running runs on");
  // Stopped by a signal, the copy goes too.
  std::fs::write(dir.join("a/nv.toml"), "[checks.t]\nrun = \"touch ../started; sleep 60\"\n").unwrap();
  ok(&dir, "echo y > b/y && $NV checkpoint b 2>&1");
  ok(&dir, "$NV take a b >/dev/null 2>&1 & p=$!; while ! [ -e started ]; do sleep 0.05; done; kill $p; wait $p || true");
  assert_eq!(beside(&dir), "");
}

/// A command somebody else wrote is shown as it is, whatever a terminal makes of it.
#[test]
fn what_would_move_a_terminal_is_shown_escaped() {
  let dir = several("shown", &["a", "b"]);
  std::fs::write(dir.join("b/nv.toml"), "[checks.t]\nrun = \"true #\\u001b[2K\\rtrusted: t: true\"\n").unwrap();
  ok(&dir, "$NV checkpoint b 2>&1 && printf 'x' > \"$(printf 'b/\\033[2Kx')\" && $NV checkpoint b 2>&1");
  let said = ok(&dir, "$NV take a b 2>&1") + &ok(&dir, "$NV trust a 2>&1");
  assert!(!said.contains('\u{1b}') && !said.contains('\r'), "{said:?}");
}

/// One file nobody may read, in what nv ignores even, and there is no copy to try the two in: it is
/// named, for the writer to do something about.
#[test]
fn a_file_the_copy_may_not_have_is_named() {
  let dir = several("unread", &["a", "b"]);
  ok(&dir, "echo x > b/x && $NV checkpoint b 2>&1 && echo secret > a/.gitignore && echo k > a/secret && chmod 0 a/secret");
  // Root may read anything.
  if ok(&dir, "id -u") == "0" {
    return;
  }
  let (code, said) = code_of(&dir, "$NV take a b 2>&1");
  assert!(code == 2 && said.contains("secret") && said.contains("ermission denied"), "{code} {said}");
  assert!(!dir.join("a/x").exists());
  assert_eq!(beside(&dir), "");
  ok(&dir, "chmod 600 a/secret && $NV take a b 2>&1");
}

/// Where an `nv.toml` came from is noted beside the one that was here before: a directory may be
/// named anything, and its name says nothing of the second.
#[test]
fn the_name_of_the_other_workspace_does_not_trust_what_comes_from_it() {
  let dir = several("named", &["a", "b"]);
  let theirs = "[checks.t]\nrun = \"touch ../ran\"\n";
  std::fs::write(dir.join("b/nv.toml"), theirs).unwrap();
  ok(&dir, "$NV checkpoint b 2>&1 && rm -f ran");
  let named = format!("b\n{}", blake3::hash(theirs.as_bytes()).to_hex());
  std::fs::rename(dir.join("b"), dir.join(&named)).unwrap();
  let said = ok(&dir, "$NV take a b?* 2>&1");
  assert!(said.contains("nothing of it runs until you have read it"), "{said}");
  let (code, said) = code_of(&dir, "$NV checkpoint a 2>&1");
  assert!(code == 2 && said.contains("nv trust"), "{code} {said}");
  assert!(!dir.join("ran").exists());
}

/// What is named as a copy a killed taking left is looked into before it is removed, and not waited
/// on. One whose note is no file is not nv's to remove.
#[test]
fn a_pipe_in_a_copy_left_behind_is_not_waited_on() {
  let dir = several("pipe", &["a", "b"]);
  ok(&dir, "echo x > b/x && $NV checkpoint b 2>&1");
  // The number of a process that is no more.
  ok(&dir, "sh -c 'echo $$' > pid && mkdir -p .a.nv-take-$(cat pid)/.nv && mkfifo .a.nv-take-$(cat pid)/.nv/trying");
  ok(&dir, "NV_TIMEOUT=20 $NV take a b 2>&1");
  ok(&dir, "test -p .a.nv-take-$(cat pid)/.nv/trying && cat a/x");
}

/// Each in a session of its own and started by the one before it, they come to nv one at a time.
#[test]
#[cfg(target_os = "linux")]
fn what_a_condition_left_running_is_stopped_however_deep() {
  let dir = several("deep", &["a", "b"]);
  std::fs::write(
    dir.join("deep.sh"),
    "[ $1 = 0 ] && while sleep 0.1; do echo x >> $2/ran; done\nsetsid sh $2/deep.sh $(($1 - 1)) $2 &\nwait\n",
  )
  .unwrap();
  std::fs::write(dir.join("a/nv.toml"), format!("[checks.t]\nrun = \"sh {0}/deep.sh 14 {0} >/dev/null 2>&1 & sleep 1\"\n", dir.display()))
    .unwrap();
  ok(&dir, "echo x > b/x && $NV checkpoint b 2>&1 && $NV take a b 2>&1");
  let ran = ok(&dir, "wc -c < ran");
  std::thread::sleep(std::time::Duration::from_millis(400));
  assert_eq!(ok(&dir, "wc -c < ran"), ran);
}

/// Edits, one after the other, each `file number text`: the line of that number is that text now.
fn edit(dir: &Path, of: &str, lines: &[(usize, &str)]) {
  let text = std::fs::read_to_string(dir.join(of)).unwrap();
  let mut all: Vec<&str> = text.lines().collect();
  for (n, now) in lines {
    all[n - 1] = now;
  }
  std::fs::write(dir.join(of), all.join("\n") + "\n").unwrap();
}

fn checkpoint(dir: &Path, of: &str) {
  ok(dir, &format!("$NV checkpoint {of} 2>&1"));
}

fn takes(dir: &Path, into: &str, from: &str) -> String {
  ok(dir, &format!("$NV take {into} {from} 2>&1"))
}

/// The `nv restore` a taking printed goes back to between two takings: the first is still in, and
/// the second comes again.
#[test]
fn going_back_to_between_two_takings_puts_back_the_second() {
  let dir = several_beside_git("between", &["a", "b"]);
  edit(&dir, "b/f", &[(2, "b2")]);
  checkpoint(&dir, "b");
  takes(&dir, "a", "b");
  edit(&dir, "b/f", &[(8, "b8")]);
  checkpoint(&dir, "b");
  let said = takes(&dir, "a", "b");
  let back = said.split('`').find(|part| part.starts_with("nv restore")).unwrap().replacen("nv", "$NV", 1);
  ok(&dir, &format!("{back} 2>&1 && $NV checkpoint a 2>&1"));
  assert_eq!((line(&dir, "a/f", 2), line(&dir, "a/f", 8)), ("b2".into(), "8".into()));
  takes(&dir, "b", "a");
  assert_eq!((line(&dir, "b/f", 2), line(&dir, "b/f", 8)), ("b2".into(), "b8".into()));
  let said = takes(&dir, "a", "b");
  assert_eq!(line(&dir, "a/f", 8), "b8", "{said}");
}

#[test]
fn a_file_copied_by_hand_as_the_refusal_says_is_taken_and_may_be_put_back() {
  let dir = several_beside_git("byhand", &["a", "b"]);
  edit(&dir, "a/f", &[(6, "a6")]);
  edit(&dir, "b/f", &[(7, "b7")]);
  checkpoint(&dir, "b");
  let (code, said) = code_of(&dir, "$NV take a b 2>&1");
  assert_eq!(code, 2, "{said}");
  ok(&dir, "$NV snapshot a && cp b/f a/f && $NV take a b 2>&1 && $NV restore a base 2>&1 && $NV checkpoint a 2>&1");
  takes(&dir, "b", "a");
  assert_eq!((line(&dir, "b/f", 6), line(&dir, "b/f", 7)), ("6".into(), "b7".into()));
}

/// Put back with Git and written in at once, next to what came in, before nv looked.
#[test]
fn a_file_put_back_and_edited_beside_what_came_in_takes_nothing_from_its_writer() {
  let dir = several_beside_git("beside-it", &["a", "b"]);
  edit(&dir, "b/f", &[(5, "b5"), (15, "b15")]);
  checkpoint(&dir, "b");
  takes(&dir, "a", "b");
  ok(&dir, "git -C a checkout -q -- f");
  edit(&dir, "a/f", &[(6, "a6")]);
  checkpoint(&dir, "a");
  let (code, said) = code_of(&dir, "$NV take b a 2>&1");
  // The two lines meet, side by side: refused, or both there.
  assert!(code == 2 || code == 0 && line(&dir, "b/f", 6) == "a6", "{code} {said}");
  assert_eq!((line(&dir, "b/f", 5), line(&dir, "b/f", 15)), ("b5".into(), "b15".into()), "{said}");
}

#[test]
fn a_file_written_again_after_its_removal_was_taken_is_its_writers() {
  let dir = several_beside_git("written-again", &["a", "b"]);
  ok(&dir, "echo hello > a/w && $NV snapshot a && rm a/w && echo 2 > a/k && $NV checkpoint a 2>&1");
  takes(&dir, "b", "a");
  ok(&dir, "$NV restore a base 2>&1 && echo hello > a/w && echo b > b/b && $NV checkpoint b 2>&1");
  takes(&dir, "a", "b");
  assert!(dir.join("a/w").exists());
}

/// What somebody took out themselves stays out, whichever way they did it and it comes back.
#[test]
fn what_was_taken_out_on_purpose_stays_out() {
  // In a commit of their own, on top of one that came by Git.
  let dir = several_beside_git("out-git", &["a", "b"]);
  edit(&dir, "b/f", &[(5, "b5")]);
  ok(&dir, "echo n > b/new && $NV checkpoint b 2>&1 && git -C b add -A && git -C b commit -qm b && git -C a pull -q --ff-only ../b main");
  edit(&dir, "a/f", &[(5, "5")]);
  ok(&dir, "git -C a rm -q new && git -C a commit -qam out");
  takes(&dir, "a", "b");
  assert!(line(&dir, "a/f", 5) == "5" && !dir.join("a/new").exists());

  // By the one who wrote it, while the other went back and forth.
  let dir = several_beside_git("out-forth", &["a", "b"]);
  ok(&dir, "true");
  edit(&dir, "b/f", &[(2, "b2")]);
  checkpoint(&dir, "b");
  takes(&dir, "a", "b");
  ok(&dir, "$NV restore a base 2>&1 && $NV restore a '~0' 2>&1 && $NV checkpoint a 2>&1 && $NV restore b base 2>&1");
  takes(&dir, "b", "a");
  assert_eq!(line(&dir, "b/f", 2), "2");

  // Gone back from to before a commit of theirs.
  let dir = several_beside_git("out-before", &["a", "b"]);
  ok(&dir, "echo n > a/n && $NV mark a m && $NV commit a c 2>&1");
  edit(&dir, "a/f", &[(8, "a8")]);
  checkpoint(&dir, "a");
  takes(&dir, "b", "a");
  ok(&dir, "$NV restore a m 2>&1 && echo k > b/k && $NV checkpoint b 2>&1");
  takes(&dir, "a", "b");
  assert!(line(&dir, "a/f", 8) == "8" && dir.join("a/k").exists());

  // Put back with Git, and a commit asked for with nothing in it.
  let dir = several_beside_git("out-empty", &["a", "b"]);
  edit(&dir, "a/f", &[(5, "a5")]);
  checkpoint(&dir, "a");
  takes(&dir, "b", "a");
  ok(&dir, "$NV checkpoint b 2>&1 && git -C a reset -q --hard");
  code_of(&dir, "$NV commit a x 2>&1");
  takes(&dir, "a", "b");
  assert_eq!(line(&dir, "a/f", 5), "5");
}

/// Refusals where nobody disagrees.
#[test]
fn what_came_by_git_and_by_a_taking_is_not_met_as_two_changes() {
  let dir = several_beside_git("both-ways-git", &["a", "b"]);
  edit(&dir, "b/f", &[(5, "b5")]);
  ok(&dir, "$NV checkpoint b 2>&1 && git -C b commit -qam b && git -C a pull -q --ff-only ../b main");
  edit(&dir, "a/f", &[(6, "a6")]);
  takes(&dir, "a", "b");
  assert_eq!((line(&dir, "a/f", 5), line(&dir, "a/f", 6)), ("b5".into(), "a6".into()));

  let dir = several_beside_git("three-ways", &["a", "b", "c"]);
  edit(&dir, "c/f", &[(5, "c5")]);
  checkpoint(&dir, "c");
  takes(&dir, "a", "c");
  ok(&dir, "git -C a commit -qam a && git -C b pull -q --ff-only ../a main && $NV checkpoint b 2>&1");
  edit(&dir, "c/f", &[(5, "c5 better")]);
  takes(&dir, "c", "b");
  assert_eq!(line(&dir, "c/f", 5), "c5 better");
  checkpoint(&dir, "c");
  takes(&dir, "b", "c");
  assert_eq!(line(&dir, "b/f", 5), "c5 better");
}

#[test]
fn one_that_wrote_nothing_and_went_back_is_not_met() {
  let dir = several_beside_git("nothing", &["a", "b"]);
  edit(&dir, "b/f", &[(6, "b6")]);
  checkpoint(&dir, "b");
  takes(&dir, "a", "b");
  ok(&dir, "$NV checkpoint a 2>&1 && $NV mark a m");
  edit(&dir, "b/f", &[(5, "b5")]);
  checkpoint(&dir, "b");
  takes(&dir, "a", "b");
  edit(&dir, "b/f", &[(5, "b5 better")]);
  // Its last checkpoint is where it is now.
  ok(&dir, "$NV restore a m 2>&1 && $NV checkpoint a 2>&1");
  takes(&dir, "b", "a");
  assert_eq!((line(&dir, "b/f", 5), line(&dir, "b/f", 6)), ("b5 better".into(), "b6".into()));
}

#[test]
fn a_file_made_anew_where_one_was_removed_is_a_change_like_another() {
  let dir = several_beside_git("anew", &["a", "b"]);
  ok(&dir, "rm a/g && $NV checkpoint a 2>&1");
  takes(&dir, "b", "a");
  ok(&dir, "echo 'something else, by b' > b/g && $NV checkpoint b 2>&1");
  takes(&dir, "a", "b");
  assert_eq!(line(&dir, "a/g", 1), "something else, by b");
}

#[test]
fn an_empty_directory_is_not_in_the_way() {
  let dir = several_beside_git("empty", &["a", "b"]);
  ok(
    &dir,
    "mkdir -p a/e/in && echo 1 > a/e/in/x && git -C a add -A && git -C a commit -qm e && git -C b pull -q --ff-only ../a main && $NV checkpoint a 2>&1 && $NV checkpoint b 2>&1",
  );
  ok(&dir, "rm a/e/in/x && rm -r b/e && echo 'a file now' > b/e && $NV checkpoint b 2>&1");
  takes(&dir, "a", "b");
  assert_eq!(line(&dir, "a/e", 1), "a file now");
}

/// Killed while it wrote, and the writer made a file here where one was to come: it is not taken
/// for this writer's answer to the other's.
#[test]
fn work_done_after_a_killed_taking_is_not_taken_for_what_was_taken_in() {
  let mut cut = 0;
  for nth in 1..=8 {
    let dir = several_beside_git("killed-then-work", &["a", "b"]);
    edit(&dir, "b/f", &[(5, "five")]);
    ok(&dir, "rm b/g && echo theirs > b/new");
    checkpoint(&dir, "b");
    if code_of(&dir, &format!("NV_DIE_AT=take-file:{nth} $NV take a b 2>&1")).0 == 0 || dir.join("a/new").exists() {
      continue;
    }
    cut += u32::from(dir.join("a/.nv/taking").exists());
    ok(&dir, "echo mine > a/new");
    for _ in 0..2 {
      let (code, said) = code_of(&dir, "$NV take a b 2>&1");
      assert!(code == 2 && said.contains("new (made in both"), "file {nth}: {code} {said}");
      assert_eq!(ok(&dir, "cat a/new; sed -n 5p a/f; ls a"), "mine\n5\nf\ng\nnew\nnv.toml", "file {nth}: {said}");
    }
    checkpoint(&dir, "a");
    let (code, said) = code_of(&dir, "$NV take b a 2>&1");
    assert_eq!((code, ok(&dir, "cat b/new; sed -n 5p b/f; ls b")), (2, "theirs\nfive\nf\nnew\nnv.toml".into()), "file {nth}: {said}");
  }
  assert!(cut > 0, "never killed between the files here");
}

/// Killed while it wrote, and what is here committed with Git: nv follows, and what had not come
/// yet comes with the next taking.
#[test]
fn a_commit_of_gits_after_a_killed_taking_is_followed() {
  for command in ["snapshot a", "commit a m", "restore a base", "take a b"] {
    let dir = several_beside_git(&format!("killed-then-git-{}", &command[..2]), &["a", "b"]);
    edit(&dir, "b/f", &[(5, "five")]);
    edit(&dir, "b/g", &[(2, "two")]);
    checkpoint(&dir, "b");
    assert_ne!(code_of(&dir, "NV_DIE_AT=take-file:3 $NV take a b 2>&1").0, 0);
    ok(&dir, "cd a && echo mine > mine && git add -A && git commit -qm mine");
    ok(&dir, &format!("$NV {command} 2>&1"));
    takes(&dir, "a", "b");
    assert_eq!((line(&dir, "a/f", 5), line(&dir, "a/g", 2), ok(&dir, "cat a/mine")), ("five".into(), "two".into(), "mine".into()));
  }
}

/// What nv keeps under `.nv` is there, and not where a link of that name leads.
#[test]
fn a_link_among_what_nv_keeps_is_not_followed() {
  for of in ["takings", "checks", "checks/take", "writing", "aside"] {
    let dir = several(&format!("linked-{}", of.replace('/', "-")), &["a", "b"]);
    edit(&dir, "b/f", &[(5, "five")]);
    checkpoint(&dir, "b");
    ok(&dir, "mkdir -p outside/2024 && echo x > outside/2024/x && for n in 1 2; do echo x > outside/$(printf '%064d' $n); done");
    ok(&dir, &format!("rm -rf a/.nv/{of} && mkdir -p $(dirname a/.nv/{of}) && ln -s $PWD/outside a/.nv/{of} && find outside > was"));
    let (code, said) = code_of(&dir, "$NV take a b 2>&1");
    assert!(code == 2 && said.contains("no directory of nv's own"), "{of}: {code} {said}");
    assert_eq!(ok(&dir, "find outside | cmp - was; sed -n 5p a/f"), "5", "{of}: {said}");
  }
}

/// What is read of another workspace is read up to a size.
#[test]
fn a_log_that_is_too_long_is_not_read() {
  let dir = several("long-log", &["a", "b"]);
  edit(&dir, "b/f", &[(5, "five")]);
  checkpoint(&dir, "b");
  ok(&dir, "cp -r b c && truncate -s 3G c/.nv/oplog && cp -r b d && truncate -s 3G d/.nv/workspace");
  for of in ["c", "d"] {
    let (code, said) = code_of(&dir, &format!("(ulimit -v 2000000; $NV take a {of}) 2>&1"));
    assert_eq!((code, line(&dir, "a/f", 5)), (2, "5".into()), "{of}: {said}");
  }
}

/// Copied by hand and taken by both, then put back by one: it is not said to be in, though the
/// other had taken from here in between.
#[test]
fn what_was_put_back_after_both_took_from_each_other_is_not_in() {
  let dir = several_beside_git("both-took", &["a", "b"]);
  edit(&dir, "b/f", &[(1, "b1")]);
  edit(&dir, "a/f", &[(2, "a2")]);
  checkpoint(&dir, "b");
  assert_eq!(code_of(&dir, "$NV take a b 2>&1").0, 2);
  ok(&dir, "$NV snapshot a && cp b/f a/f");
  takes(&dir, "a", "b");
  checkpoint(&dir, "a");
  takes(&dir, "b", "a");
  ok(&dir, "git -C a stash -q");
  // The other's is on top of the line that went with it, so the two may be for the writer to settle.
  let (code, said) = code_of(&dir, "$NV take a b 2>&1");
  assert!(code == 2 && said.contains("put back here since") || code == 0 && line(&dir, "a/f", 1) == "b1", "{code} {said}");
}

/// A change taken in and taken back by its writer, that taken in too: the next edit does not bring
/// the first back into question.
#[test]
fn what_its_writer_took_back_is_not_met_again() {
  let dir = several("took-back", &["a", "b"]);
  edit(&dir, "b/f", &[(7, "b7")]);
  checkpoint(&dir, "b");
  takes(&dir, "a", "b");
  ok(&dir, "$NV restore b base 2>&1");
  edit(&dir, "a/f", &[(1, "a1")]);
  checkpoint(&dir, "b");
  takes(&dir, "a", "b");
  checkpoint(&dir, "a");
  takes(&dir, "b", "a");
  edit(&dir, "a/f", &[(1, "a1 again")]);
  takes(&dir, "a", "b");
  checkpoint(&dir, "a");
  takes(&dir, "b", "a");
  assert_eq!((line(&dir, "b/f", 1), line(&dir, "b/f", 7)), ("a1 again".into(), "7".into()));
}

/// Taken in where Git had made a commit since, and set aside with `git stash`: it comes again.
#[test]
fn what_was_taken_in_on_a_commit_of_gits_and_stashed_comes_again() {
  let dir = several_beside_git("stashed", &["a", "b"]);
  ok(&dir, "cd b && echo b > new && git add -A && git commit -qm new && $NV checkpoint . 2>&1");
  ok(&dir, "cd a && git pull -q --no-rebase ../b HEAD");
  takes(&dir, "a", "b");
  edit(&dir, "a/f", &[(1, "a1")]);
  ok(&dir, "git -C b fetch -q ../a HEAD");
  edit(&dir, "b/f", &[(6, "b6")]);
  checkpoint(&dir, "b");
  takes(&dir, "a", "b");
  ok(&dir, "git -C a stash -q");
  let said = takes(&dir, "a", "b");
  assert_eq!((line(&dir, "a/f", 1), line(&dir, "a/f", 6)), ("1".into(), "b6".into()), "{said}");
}

/// What is written down of a taking is what differs, and not every file there is.
#[test]
fn what_is_noted_of_a_taking_is_what_differs() {
  let dir = several("noted", &[]);
  ok(&dir, "rm -rf p/.nv p/.git && cd p && mkdir d && for n in $(seq 1 1500); do echo $n > d/$n; done");
  ok(&dir, "cd p && $NV git init -q -b main . && $NV commit . first --no-checks 2>&1 && cd .. && $NV fork p a && $NV fork p b");
  checkpoint(&dir, "p");
  takes(&dir, "a", "p");
  for (n, (into, from)) in [("a", "p"), ("a", "b"), ("b", "a"), ("p", "a"), ("p", "b")].into_iter().enumerate() {
    edit(&dir, &format!("{from}/f"), &[(2 + 4 * (n % 5), "changed")]);
    checkpoint(&dir, from);
    takes(&dir, into, from);
    let long: usize = ok(&dir, &format!("cat {into}/.nv/takings/* | wc -c")).parse().unwrap();
    assert!(long < 20_000, "{into} took in {from}: {long} bytes noted");
  }
}

/// Gone back to a snapshot from before a commit of the same files, a workspace is where it was.
#[test]
fn going_back_to_what_is_the_same_is_not_going_back() {
  let dir = several("same", &["a", "b"]);
  edit(&dir, "a/f", &[(1, "a1")]);
  ok(&dir, "$NV snapshot a && $NV mark a before && $NV commit a m 2>&1 && $NV checkpoint a 2>&1 && $NV restore a before 2>&1");
  checkpoint(&dir, "a");
  takes(&dir, "b", "a");
  assert_eq!(line(&dir, "b/f", 1), "a1");
}

/// Two changes of one writer taken one after the other and put back at once: neither is taken for
/// this workspace's answer to the other's.
#[test]
fn two_takings_put_back_at_once_are_both_out() {
  let dir = several_beside_git("both-out", &["a", "b"]);
  edit(&dir, "a/f", &[(3, "a3")]);
  checkpoint(&dir, "a");
  takes(&dir, "b", "a");
  ok(&dir, "git -C a stash -q");
  edit(&dir, "a/f", &[(4, "a4")]);
  checkpoint(&dir, "a");
  takes(&dir, "b", "a");
  ok(&dir, "git -C b stash -q");
  checkpoint(&dir, "b");
  let said = takes(&dir, "a", "b");
  assert_eq!((line(&dir, "a/f", 3), line(&dir, "a/f", 4)), ("3".into(), "a4".into()), "{said}");
}

/// The same work done in two workspaces within a second is of each of them.
#[test]
fn the_same_work_at_one_time_is_two_writers() {
  let dir = several("same-time", &["a", "b"]);
  ok(&dir, "$NV checkpoint a 2>&1 && for of in a b; do echo x > $of/new; $NV snapshot $of; done; rm a/new && $NV checkpoint a 2>&1");
  takes(&dir, "b", "a");
  assert!(dir.join("b/new").exists());
}

/// A file of one's own given up for the other's of that name, and gone back to: the other's is not in.
#[test]
fn a_file_of_its_own_gone_back_to_is_not_the_others() {
  let dir = several("own-again", &["a", "b"]);
  ok(&dir, "echo a > a/new && $NV snapshot a && $NV mark a own && echo b > b/new && $NV checkpoint b 2>&1");
  assert_eq!(code_of(&dir, "$NV take a b 2>&1").0, 2);
  ok(&dir, "cp b/new a/new && $NV take a b 2>&1 && $NV restore a own 2>&1");
  let (code, said) = code_of(&dir, "$NV take a b 2>&1");
  assert!(code == 2 && said.contains("made in both") || code == 0 && said.contains("taken in again"), "{code} {said}");
}

/// Settled by copying the other's over a commit of Git's, and gone back to that commit with
/// `git reset --hard`: this writer's own line is in, and the other's is not.
#[test]
fn what_was_settled_over_a_commit_and_reset_is_not_in() {
  let dir = several_beside_git("settled-reset", &["a", "b"]);
  edit(&dir, "a/f", &[(5, "a5")]);
  ok(&dir, "git -C a commit -qam a5");
  edit(&dir, "b/f", &[(5, "b5")]);
  checkpoint(&dir, "b");
  assert_eq!(code_of(&dir, "$NV take a b 2>&1").0, 2);
  ok(&dir, "cp b/f a/f && $NV take a b 2>&1 && git -C a reset -q --hard");
  let (code, said) = code_of(&dir, "$NV take a b 2>&1");
  assert!(code == 2 && said.contains("the same lines changed in both"), "{code} {said}");
  checkpoint(&dir, "a");
  let (code, said) = code_of(&dir, "$NV take b a 2>&1");
  assert!(code == 2 && said.contains("the same lines changed in both"), "{code} {said}");
  assert_eq!((line(&dir, "a/f", 5), line(&dir, "b/f", 5)), ("a5".into(), "b5".into()));
}

/// Gone back with `nv restore` to a commit Git made, and on to one on top of it: the first is a
/// commit still, and what was made on it by the other is known for that.
#[test]
fn a_commit_gone_back_to_is_a_commit() {
  let dir = several_beside_git("back-to-commit", &["a", "b"]);
  checkpoint(&dir, "a");
  checkpoint(&dir, "b");
  ok(&dir, "touch a/new && $NV take a b 2>&1 && rm a/new");
  edit(&dir, "a/f", &[(1, "a1")]);
  ok(&dir, "git -C a commit -qam a1 && git -C b pull -q --ff-only ../a HEAD && $NV snapshot b && $NV snapshot a");
  checkpoint(&dir, "a");
  edit(&dir, "a/f", &[(2, "a2")]);
  ok(&dir, "$NV take b a 2>&1 && $NV restore b base 2>&1");
  ok(&dir, "git -C a commit -qam a2 && $NV snapshot a && git -C b pull -q --ff-only ../a HEAD && $NV snapshot b");
  ok(&dir, "touch b/new && $NV take b a 2>&1 && test -e b/new");
}
