//! Checkpoints: the states of a workspace that passed the acceptance conditions `nv.toml`
//! declares, the commit message a hook drafts for them, and a commit that is not made of a
//! state the conditions did not pass.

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

/// A workspace with one commit, and the conditions given.
fn workspace(name: &str, conditions: &str) -> PathBuf {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("checks-{name}"));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  std::fs::write(dir.join("nv.toml"), conditions).unwrap();
  ok(&dir, "$NV git init -q -b main . && echo a > a.txt && $NV git add -A && $NV git commit -q -m base");
  dir
}

const PIPELINE: &str = r#"
[checks.unit]
run = "test -f ok"

[checks.later]
run = "grep -q good a.txt"
after = ["unit"]

[message]
run = "echo \"touches $(grep -c '^diff --git' | tr -d ' ') files\""
"#;

#[test]
fn a_state_is_a_checkpoint_as_far_as_its_conditions_pass() {
  let dir = workspace("pipeline", PIPELINE);
  // Nothing passes: no checkpoint, and the one after the failed one is not run.
  let (code, said) = code_of(&dir, "$NV checkpoint . 2>&1");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("unit") && said.contains("failed") && said.contains("later") && said.contains("not run"), "{said}");
  assert_eq!(code_of(&dir, "$NV since . checkpoint-unit 2>&1").0, 2, "no checkpoint was made");
  // The first passes: that state is a checkpoint of it, and the second is run and fails.
  ok(&dir, "touch ok");
  let (code, said) = code_of(&dir, "$NV checkpoint . 2>&1");
  assert_eq!(code, 1, "{said}");
  assert_eq!(ok(&dir, "$NV since . checkpoint-unit"), "", "the state that passed is the checkpoint");
  assert_eq!(code_of(&dir, "$NV since . checkpoint-later 2>&1").0, 2);
  // All of them pass: every checkpoint, and a message drafted for the state.
  ok(&dir, "echo good >> a.txt");
  let said = ok(&dir, "$NV checkpoint . 2>&1");
  assert!(said.contains("passed"), "{said}");
  assert_eq!(ok(&dir, "$NV since . checkpoint-later; $NV since . checkpoint-unit"), "");
  // Committed with no message: the drafted one.
  ok(&dir, "$NV commit . >/dev/null");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "touches 2 files");
  // An explicit message is the one used.
  ok(&dir, "echo good again >> a.txt && $NV commit . 'said so' >/dev/null");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "said so");
}

#[test]
fn a_commit_is_not_made_of_a_state_its_conditions_do_not_pass() {
  let dir = workspace("gate", PIPELINE);
  ok(&dir, "touch ok && echo bad >> a.txt");
  let (code, said) = code_of(&dir, "$NV commit . 'not yet' 2>&1");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("later"), "{said}");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "base");
  // Asked for in so many words, it is made all the same.
  ok(&dir, "$NV commit . 'anyway' --no-checks >/dev/null");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "anyway");
  // With no conditions declared, a commit is a commit, as before.
  let plain = workspace("plain", "");
  ok(&plain, "echo b >> a.txt && $NV commit . plain >/dev/null");
  let (code, said) = code_of(&plain, "echo c >> a.txt && $NV commit . 2>&1");
  assert_eq!(code, 2, "with no message and no hook to draft one: {said}");
}

#[test]
fn a_run_the_files_changed_under_is_no_checkpoint_and_a_check_that_hangs_is_stopped() {
  let dir = workspace(
    "moving",
    r#"
[checks.writes]
run = "echo more >> a.txt"

[checks.slow]
run = "sleep 30"
timeout = 1
"#,
  );
  let started = std::time::Instant::now();
  let (code, said) = code_of(&dir, "$NV checkpoint . 2>&1");
  assert!(started.elapsed().as_secs() < 20, "{said}");
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("changed while"), "{said}");
  assert!(said.contains("slow") && said.contains("did not finish"), "{said}");
  assert_eq!(code_of(&dir, "$NV since . checkpoint-writes 2>&1").0, 2, "no checkpoint of a state the files are no longer in");
  // Conditions that wait on each other in a circle are refused, saying which.
  let circle = workspace("circle", "[checks.a]\nrun = \"true\"\nafter = [\"b\"]\n[checks.b]\nrun = \"true\"\nafter = [\"a\"]\n");
  let (code, said) = code_of(&circle, "$NV checkpoint . 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("circle"), "{said}");
  let unknown = workspace("unknown", "[checks.a]\nrun = \"true\"\nafter = [\"nope\"]\n");
  assert!(code_of(&unknown, "$NV checkpoint . 2>&1").1.contains("nope"));
}

/// A reviewer's finding (twelfth round): the conditions changed while a runner ran, and its next
/// round committed the new state, which declares that nothing passes, as passing the old ones.
#[test]
fn each_run_is_of_the_conditions_its_state_declares() {
  let dir = workspace("declared", "[checks.unit]\nrun = \"sleep 1; true\"\n\n[commit]\neach = true\n");
  ok(
    &dir,
    "echo b > b.txt && { $NV checkpoint . --until-still >runner.out 2>&1 & pid=$!; } && sleep 0.4 \
     && printf '[checks.unit]\\nrun = \"false\"\\n\\n[commit]\\neach = true\\n' > nv.toml && echo c > c.txt \
     && wait $pid",
  );
  // Whatever was committed declares the conditions it passed: none says `false`.
  let committed = ok(&dir, "for c in $($NV git log --format=%h); do $NV git show $c:nv.toml; done");
  assert!(!committed.contains("false"), "a state that declares `false` was committed as passing:\n{committed}");
  assert_eq!(code_of(&dir, "$NV checkpoint . 2>&1").0, 1);
  // A state that declares no conditions at all, `nv.toml` gone, declares no commits either: it
  // is not committed under what the runner began with.
  let gone = workspace("declared-none", "[checks.unit]\nrun = \"sleep 1; true\"\n\n[commit]\neach = true\n");
  let before = ok(&gone, "$NV git log --format=%h | wc -l");
  ok(
    &gone,
    "echo b > b.txt && { $NV checkpoint . --until-still >runner.out 2>&1 & pid=$!; } && sleep 0.4 && rm nv.toml && echo c > c.txt && wait $pid",
  );
  let committed = ok(&gone, "for c in $($NV git log --format=%h); do $NV git show --name-only --format= $c; done");
  assert!(!committed.contains("c.txt"), "a state with no nv.toml was committed:\n{committed}");
  let _ = before;
}

/// A write recorded after a runner's last round and before it let go: the hook behind the write
/// found a runner still there and started none, and the runner ended without it. The write
/// waited for the next one (TODO.md, "checkpoints").
#[test]
fn a_write_recorded_as_the_runner_lets_go_is_run_on() {
  let dir = workspace("letting-go", "auto = true\n\n[checks.unit]\nrun = \"test -f ok\"\n");
  let event = format!(r#"{{"tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/ok"}}}}"#, dir.display());
  ok(
    &dir,
    &format!(
      "echo b > b.txt && {{ NV_PAUSE_AT=runner-letting-go $NV checkpoint . --until-still >runner.out 2>&1 & pid=$!; }} \
       && sleep 0.7 && touch ok && printf '%s' '{event}' | $NV hook claude && wait $pid"
    ),
  );
  assert_eq!(code_of(&dir, "$NV since . checkpoint-unit 2>&1").0, 0, "{}", std::fs::read_to_string(dir.join("runner.out")).unwrap());
}

#[test]
fn checkpoints_are_found_in_the_background_as_work_is_recorded() {
  let dir = workspace("auto", "auto = true\n\n[checks.unit]\nrun = \"test -f ok\"\n");
  // A tool writes, and its hook records the write: the conditions are run behind it.
  let event = format!(r#"{{"tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/ok"}}}}"#, dir.display());
  ok(&dir, &format!("touch ok && printf '%s' '{event}' | $NV hook claude"));
  let mut found = false;
  for _ in 0..100 {
    if code_of(&dir, "$NV since . checkpoint-unit 2>/dev/null").0 == 0 {
      found = true;
      break;
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
  }
  assert!(found, "no checkpoint came of the write: {}", ok(&dir, "cat .nv/checks/runner.log 2>/dev/null; true"));
  assert_eq!(ok(&dir, "$NV since . checkpoint-unit"), "");
}

/// A command a signal stops ends by that signal, though its own work ends first while the signal
/// is being acted on: a sync stopped by SIGHUP once exited 2, with the error its interrupted work
/// gave (the thirteenth round's fourth pass). Held here at the two places that race: the command
/// done (`found`), and the thread that acts on the signal before it ends the process.
#[test]
fn a_command_a_signal_stops_ends_by_the_signal() {
  let dir = workspace("signal-ends", "[checks.unit]\nrun = \"true\"\n");
  // The condition is run as a child, which is what has the command act on a signal itself.
  let said = ok(&dir, "NV_PAUSE_AT=found,signal-stopping $NV checkpoint . >/dev/null 2>&1 & p=$!; sleep 1; kill -HUP $p; wait $p; echo $?");
  assert_eq!(said, "129", "ended by SIGHUP, as 128 + 1");
}

/// A reviewer's finding (fourteenth round): a writer changed a file while the conditions ran and
/// put it back before they ended. The files at the end were the state the run began on, and the
/// state was named a checkpoint of conditions that never saw it. Without a report of either
/// write (the file's times say it was written), and with both reported (the states recorded in
/// between say so), and for a file that was made and removed, which only a report can tell.
#[test]
fn a_file_changed_and_put_back_while_the_conditions_ran_is_no_checkpoint() {
  let unit = "[checks.unit]\nrun = \"sleep 1; grep -q GOOD f; r=$?; sleep 1; exit $r\"\n";
  let quiet = workspace("aba-quiet", unit);
  ok(&quiet, "echo BAD > f && $NV git add f && $NV git commit -q -m bad");
  let (_, said) = code_of(
    &quiet,
    "{ $NV checkpoint . >out 2>&1 & pid=$!; } && sleep 0.5 && echo GOOD > f && sleep 1 && echo BAD > f; wait $pid; cat out",
  );
  assert_eq!(code_of(&quiet, "$NV since . checkpoint-unit 2>&1").0, 2, "a state the condition did not see passed:\n{said}");

  let reported = workspace("aba-reported", unit);
  ok(&reported, "echo BAD > f && $NV git add f && $NV git commit -q -m bad");
  let event = format!(r#"{{"tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/f"}}}}"#, reported.display());
  let (_, said) = code_of(
    &reported,
    &format!(
      "{{ $NV checkpoint . >out 2>&1 & pid=$!; }} && sleep 0.5 && echo GOOD > f && printf '%s' '{event}' | $NV hook claude \
       && sleep 1 && echo BAD > f && printf '%s' '{event}' | $NV hook claude; wait $pid; cat out"
    ),
  );
  assert_eq!(code_of(&reported, "$NV since . checkpoint-unit 2>&1").0, 2, "a state the condition did not see passed:\n{said}");

  let made = workspace("aba-made", "[checks.unit]\nrun = \"sleep 1; test -f ok; r=$?; sleep 1; exit $r\"\n");
  let event = format!(r#"{{"tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/ok"}}}}"#, made.display());
  let (_, said) = code_of(
    &made,
    &format!(
      "echo b > b.txt && {{ $NV checkpoint . >out 2>&1 & pid=$!; }} && sleep 0.5 && touch ok && printf '%s' '{event}' | $NV hook claude \
       && sleep 1 && rm ok && printf '%s' '{event}' | $NV hook claude; wait $pid; cat out"
    ),
  );
  assert_eq!(code_of(&made, "$NV since . checkpoint-unit 2>&1").0, 2, "a state the condition did not see passed:\n{said}");
}

/// A reviewer's finding (fourteenth round): history below the state was made again while the
/// conditions ran (`nv rebuild`), which records the same files on the new commits. The run passed
/// on those files, and the runner, not finding its state among those since the last commit,
/// committed nothing: `nv pending --wait` said settled, and the passing files stayed uncommitted.
#[test]
fn files_that_passed_are_committed_though_history_below_them_was_made_again() {
  // Made at a commit, which is what `nv rebuild` makes history again above.
  let top = Path::new(env!("CARGO_TARGET_TMPDIR")).join("checks-rebuilt");
  let _ = std::fs::remove_dir_all(&top);
  std::fs::create_dir_all(top.join("git")).unwrap();
  std::fs::write(
    top.join("git/nv.toml"),
    "[checks.unit]\nrun = \"sleep $(cat ../delay 2>/dev/null || echo 0)\"\n\n[commit]\neach = true\n",
  )
  .unwrap();
  ok(
    &top,
    "cd git && git init -q -b main && git add -A && git commit -q -m base && cd .. && $NV import git store >/dev/null && $NV checkout store HEAD ws >/dev/null",
  );
  let dir = top.join("ws");
  ok(&dir, "for i in 1 2 3; do echo $i > f && $NV checkpoint . >/dev/null 2>&1 || exit 1; done");
  let said = ok(
    &dir,
    "echo 1.5 > ../delay && echo new > h && { $NV checkpoint . >out 2>&1 & pid=$!; } && sleep 0.4 \
     && $NV rebuild . 3 squashed >/dev/null && wait $pid; cat out; $NV git log --format=%s",
  );
  assert_eq!(ok(&dir, "$NV git show HEAD:h"), "new", "the files that passed were not committed:\n{said}");
  assert_eq!(ok(&dir, "$NV git show HEAD:f"), "3");
}

/// A reviewer's finding (fourteenth round): `nv checkpoint` while the runner behind a write was
/// running ran the conditions a second time at once (tests that share a build directory do not
/// survive that), and, the runner having committed the state first, exited 2 though everything
/// passed and was committed.
#[test]
fn a_checkpoint_asked_for_while_the_runner_runs_waits_for_it() {
  let dir = workspace(
    "second-runner",
    "auto = true\n\n[checks.unit]\nrun = \"echo start >> ../checks-second-runner.ran; sleep 1; echo end >> ../checks-second-runner.ran\"\n\n[commit]\neach = true\n",
  );
  let ran = dir.with_file_name("checks-second-runner.ran");
  let _ = std::fs::remove_file(&ran);
  let event = format!(r#"{{"tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/x"}}}}"#, dir.display());
  let (code, said) = code_of(&dir, &format!("echo x > x && printf '%s' '{event}' | $NV hook claude && sleep 0.3 && $NV checkpoint . 2>&1"));
  let ran = std::fs::read_to_string(&ran).unwrap_or_default();
  assert_eq!(code, 0, "{said}\n{ran}");
  assert!(!ran.contains("start\nstart"), "the conditions ran twice at once:\n{ran}");
  assert_eq!(ok(&dir, "$NV git show HEAD:x"), "x");
}

/// A runner killed with SIGKILL, which it cannot act on, leaves no condition running behind it:
/// what the condition started is stopped with it, child and grandchild (a reviewer, fourteenth
/// round: the condition is in a process group of its own, and nothing stopped it when the runner
/// was gone).
#[test]
fn a_runner_killed_outright_leaves_no_condition_running() {
  let dir =
    workspace("killed-runner", "[checks.slow]\nrun = \"echo $$ > cond.pid; sleep 60 & echo $! > child.pid; wait\"\ntimeout = 120\n");
  let said = ok(
    &dir,
    "$NV checkpoint . >/dev/null 2>&1 & p=$!; for i in $(seq 100); do test -s child.pid && break; sleep 0.1; done; kill -KILL $p; wait $p; sleep 1; for f in cond.pid child.pid; do case \"$(ps -o stat= -p $(cat $f))\" in ''|Z*) echo \"$f gone\";; *) echo \"$f alive\";; esac; done",
  );
  // (A zombie is gone: where nobody reaps orphans, as in some containers, that is what is left.
  // Whatever is left is stopped here, so that a failure leaves nothing behind either.)
  let _ = sh(&dir, "kill -KILL $(cat cond.pid) $(cat child.pid) 2>/dev/null");
  assert_eq!(said, "cond.pid gone\nchild.pid gone", "{said}");
}
