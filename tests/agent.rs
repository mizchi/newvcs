//! The commands a writer that changes files all day leans on: going back to
//! a recorded state, naming one, being told of writes by a hook, and
//! publishing into a Git repository in the same directory.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const NV: &str = env!("CARGO_BIN_EXE_nv");

fn sh_with(dir: &Path, script: &str, stdin: &str) -> Output {
  let mut c = Command::new("sh");
  {
    use std::os::unix::process::CommandExt;
    c.process_group(0);
  }
  c.arg("-c").arg(script).current_dir(dir).env("NV", NV).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
  c.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").env_remove("NV_WRITING").env_remove("NV_GIT");
  for (key, value) in
    [("AUTHOR_NAME", "A"), ("AUTHOR_EMAIL", "a@example.com"), ("COMMITTER_NAME", "C"), ("COMMITTER_EMAIL", "c@example.com")]
  {
    c.env(format!("GIT_{key}"), value);
  }
  let mut child = c.spawn().unwrap();
  std::io::Write::write_all(&mut child.stdin.take().unwrap(), stdin.as_bytes()).unwrap();
  common::finish(child)
}

fn text(out: &Output) -> String {
  format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

fn ok(dir: &Path, script: &str) -> String {
  let out = sh_with(dir, script, "");
  assert!(out.status.success(), "`{script}` failed ({}):\n{}", out.status, text(&out));
  String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// The exit code of a script and what it printed.
fn code_of(dir: &Path, script: &str) -> (i32, String) {
  let out = sh_with(dir, script, "");
  (out.status.code().unwrap_or(-1), text(&out))
}

/// Whether a file made unreadable is unreadable to whoever runs the tests. As root it is not,
/// and what nv does with a file it may not read cannot be seen: those parts say so and are left
/// out, rather than failing for the user and not for nv (run them as another user to see them).
fn permissions_bind() -> bool {
  static BIND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
  *BIND.get_or_init(|| {
    let probe = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("agent-permission-probe-{}", std::process::id()));
    let _ = std::fs::write(&probe, "x");
    let _ = Command::new("chmod").arg("000").arg(&probe).status();
    let bind = std::fs::read(&probe).is_err();
    let _ = std::fs::remove_file(&probe);
    if !bind {
      eprintln!("a file made unreadable can be read here (root): the parts about files nv may not read are left out");
    }
    bind
  })
}

fn fresh(name: &str) -> PathBuf {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("agent-{name}"));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  dir
}

/// Whether the file system takes a name that is not UTF-8. APFS refuses one ("Illegal byte
/// sequence"): there no such name can be in the way, or be recorded, and those tests say so and
/// are left out.
fn names_need_not_be_utf8(dir: &Path) -> bool {
  let takes =
    ok(dir, "printf x > \"$(printf 'probe\\377')\" 2>/dev/null && rm -f \"$(printf 'probe\\377')\" && echo takes; true").contains("takes");
  if !takes {
    eprintln!("this file system takes no name that is not UTF-8: left out");
  }
  takes
}

/// Whether the file size limit (`ulimit -f`) stops an append here, as the tests that run out of
/// room have it do: the segment is opened to append. On macOS it stops a write to a file opened
/// to write and not one to a file opened to append, which it takes to start where the file
/// does (macOS CI: two appends of 3,072 bytes under a limit of 5,120 made a file of 6,144).
fn file_size_limit_binds(dir: &Path) -> bool {
  let size = ok(
    dir,
    "bash -c \"trap '' XFSZ; ulimit -f 1; head -c 768 /dev/zero >> size-probe; head -c 768 /dev/zero >> size-probe\" 2>/dev/null; wc -c < size-probe; rm -f size-probe",
  );
  let binds = size.trim() != "1536";
  if !binds {
    eprintln!("the file size limit does not stop an append here: left out");
  }
  binds
}

/// A workspace with one published commit: `a.txt`, `b.txt`, `d/x.txt`.
fn workspace(name: &str) -> PathBuf {
  let dir = fresh(name);
  ok(
    &dir,
    "$NV git init -q -b main . && echo a1 > a.txt && echo b1 > b.txt && mkdir d && echo x1 > d/x.txt && $NV git add -A && $NV git commit -q -m base",
  );
  dir
}

/// The id a command printed first.
fn id_of(output: &str) -> String {
  output
    .split_whitespace()
    .find(|word| word.len() == 64 && word.bytes().all(|b| b.is_ascii_hexdigit()))
    .unwrap_or_else(|| panic!("no id in: {output}"))
    .to_string()
}

fn files(dir: &Path) -> String {
  ok(dir, "for f in $(find . -type f -not -path './.nv/*' -not -path './.git/*' | sort); do printf '%s=%s ' \"$f\" \"$(cat \"$f\")\"; done")
}

/// Eighty-fifth round: a file the last commit has, removed and recorded so, then left out by a rule
/// and written again (a build). To Git it is tracked all along (its index has it), and `nv commit`
/// publishes it as changed; `nv status` and `nv since` said it was removed, and `--unrecorded`
/// said nothing was waiting. What the looks say is what the commit publishes.
#[test]
fn a_tracked_file_written_again_where_the_rules_leave_it_out_is_said_as_the_commit_takes_it() {
  let dir = workspace("tracked-left-out-again");
  ok(&dir, "echo v1 > v.o && $NV git add v.o && $NV git commit -q -m v");
  ok(&dir, "rm v.o && printf '*.o\\n' > .gitignore && $NV snapshot . >/dev/null && echo BUILD > v.o");
  let status = ok(&dir, "$NV status . 2>/dev/null");
  assert!(status.lines().any(|l| l == "M v.o"), "{status}");
  let unrecorded = ok(&dir, "$NV status . --unrecorded 2>/dev/null");
  assert!(unrecorded.lines().any(|l| l.ends_with(" v.o")), "{unrecorded}");
  let since = ok(&dir, "$NV since . base 2>/dev/null");
  assert!(since.lines().any(|l| l == "M v.o"), "{since}");
  ok(&dir, "$NV commit . m >/dev/null");
  assert_eq!(ok(&dir, "$NV git show HEAD:v.o"), "BUILD");
}

/// Eighty-fifth round: a fork named a directory inside a workspace failed on a lock file it could
/// not open. It says which workspace the directory is in, and makes nothing.
#[test]
fn a_fork_of_a_directory_inside_a_workspace_names_the_workspace() {
  let dir = workspace("fork-of-inside");
  let (code, said) = code_of(&dir, "$NV fork d ../fork-of-inside-copy");
  assert!(code != 0 && said.contains("inside") && !said.contains("os error"), "{said}");
  assert!(!dir.with_file_name("agent-fork-of-inside-copy").exists() && !dir.join("../fork-of-inside-copy").exists());
}

#[test]
fn a_recorded_state_can_be_gone_back_to_and_nothing_is_lost_by_going() {
  let dir = workspace("restore");
  let first = id_of(&ok(&dir, "echo a2 > a.txt && $NV snapshot ."));
  let second =
    id_of(&ok(&dir, "echo a3 > a.txt && rm b.txt && echo c1 > c.txt && mkdir -p new/deep && echo n > new/deep/n.txt && $NV snapshot ."));
  let at_second = files(&dir);
  // Something not yet recorded, and something nv is told not to see.
  ok(&dir, "echo a4 > a.txt && echo scratch > notes.txt && echo 'out/' > .nv/exclude && mkdir out && echo built > out/bin");
  let restored = ok(&dir, &format!("$NV restore . {first}"));
  assert_eq!(
    files(&dir),
    "./a.txt=a2 ./b.txt=b1 ./d/x.txt=x1 ./out/bin=built",
    "the files of the first snapshot, and what nv does not track left alone"
  );
  assert!(!dir.join("new").exists(), "directories the restore emptied are gone");
  // What was on disk and unrecorded was recorded first: it can be gone back to as well.
  let saved = id_of(restored.split("kept as").nth(1).expect("the restore says where the unrecorded state went"));
  ok(&dir, &format!("$NV restore . {saved}"));
  assert_eq!(files(&dir), "./a.txt=a4 ./c.txt=c1 ./d/x.txt=x1 ./new/deep/n.txt=n ./notes.txt=scratch ./out/bin=built");
  // By a prefix of the id, and by how many recorded states ago.
  ok(&dir, &format!("$NV restore . {}", &second[..10]));
  assert_eq!(files(&dir).replace(" ./out/bin=built", ""), at_second);
  ok(&dir, "$NV restore . base");
  assert_eq!(files(&dir), "./a.txt=a1 ./b.txt=b1 ./d/x.txt=x1 ./out/bin=built");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "", "the workspace is on the state it was restored to");
  // Going back does not publish anything, and what is published afterwards is what is on disk.
  ok(&dir, &format!("$NV restore . {first} && $NV commit . 'only the first change'"));
  assert_eq!(ok(&dir, "$NV git log --format=%s"), "only the first change\nbase");
  assert_eq!(ok(&dir, "$NV git diff --name-status HEAD~1 HEAD"), "M\ta.txt");
  let unknown = sh_with(&dir, "$NV restore . nosuchstate", "");
  assert!(!unknown.status.success() && text(&unknown).contains("nosuchstate"));
}

#[test]
fn a_state_can_be_named_and_the_name_gone_back_to() {
  let dir = workspace("mark");
  ok(&dir, "echo a2 > a.txt && echo c1 > c.txt && $NV mark . green");
  ok(&dir, "echo broken > a.txt && rm d/x.txt && echo e > e.txt && $NV snapshot . && echo worse > b.txt");
  // What has changed since, recorded or not.
  assert_eq!(ok(&dir, "$NV since . green"), "M a.txt\nM b.txt\nD d/x.txt\nA e.txt");
  ok(&dir, "$NV restore . green");
  assert_eq!(files(&dir), "./a.txt=a2 ./b.txt=b1 ./c.txt=c1 ./d/x.txt=x1");
  assert_eq!(ok(&dir, "$NV since . green"), "");
  // The list is empty, and that it is empty is said, apart from it: a list is still a list to count.
  assert_eq!(code_of(&dir, "$NV since . green"), (0, "nothing differs from green\n".to_string()));
  // A name moves when it is given again.
  ok(&dir, "echo a5 > a.txt && $NV mark . green && echo a6 > a.txt && $NV restore . green");
  assert_eq!(ok(&dir, "cat a.txt"), "a5");
  assert!(!sh_with(&dir, "$NV mark . 'not a name'", "").status.success());
  // A writer that reports its writes does all of this without the tree being walked.
  ok(&dir, "echo a7 > a.txt && $NV record . a.txt && $NV mark . green --recorded");
  ok(&dir, "echo a8 > a.txt && echo b8 > b.txt && $NV record . a.txt b.txt && $NV snapshot . --recorded && echo unreported > a.txt");
  assert_eq!(ok(&dir, "$NV record . a.txt && $NV since . green --recorded"), "M a.txt\nM b.txt");
  let restored = ok(&dir, "$NV restore . green --recorded");
  assert_eq!(ok(&dir, "cat a.txt b.txt"), "a7\nb1");
  // A file about to be overwritten is looked at even if nobody reported it: its content is kept.
  ok(&dir, &format!("$NV restore . {} --recorded", id_of(restored.split("kept as").nth(1).expect("kept"))));
  assert_eq!(ok(&dir, "cat a.txt b.txt"), "unreported\nb8");
}

/// Sixty-eighth round: on a full disk, the note of a file tool's write could not be made, and the
/// hook returned at once, saying nothing: the session went on as if the write were kept, and the
/// next `commit --recorded` left it out. The session is told, and the write is looked for as a
/// shell command's would be. (A journal that cannot be appended to stands in for a full disk.)
#[test]
fn a_hook_that_cannot_note_a_write_says_so() {
  let dir = workspace("hook-cannot-note");
  let full = std::fs::canonicalize(&dir).unwrap();
  ok(&dir, "rm -f .nv/journal && mkdir .nv/journal && echo by-a-tool > a.txt");
  let event = format!(
    r#"{{"hook_event_name":"PostToolUse","tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/a.txt"}}}}"#,
    full.display()
  );
  let out = sh_with(&dir, "$NV hook claude", &event);
  assert!(out.status.success(), "{}", text(&out));
  assert!(text(&out).contains("did not record this write"), "the session is not told: {:?}", text(&out));
}

#[test]
fn a_hook_records_what_a_tool_wrote_and_never_gets_in_the_way() {
  let dir = workspace("hook");
  let full = std::fs::canonicalize(&dir).unwrap();
  let before = ok(&dir, "$NV log . | wc -l").trim().to_string();
  // A tool that says which file it wrote: only that file is looked at.
  std::fs::write(dir.join("a.txt"), "by a tool\n").unwrap();
  std::fs::write(dir.join("b.txt"), "by something that did not say\n").unwrap();
  let event = format!(
    r#"{{"hook_event_name":"PostToolUse","tool_name":"Edit","cwd":"{0}/d","tool_input":{{"file_path":"{0}/a.txt"}}}}"#,
    full.display()
  );
  let out = sh_with(&dir, "$NV hook claude", &event);
  assert!(out.status.success() && text(&out).is_empty(), "a hook says nothing when all is well: {}", text(&out));
  assert_eq!(
    ok(&dir, "$NV status . --unrecorded 2>/dev/null"),
    "M b.txt",
    "the reported file is recorded; the other is still a difference"
  );
  // A tool that does not say: everything is looked at.
  let event =
    format!(r#"{{"hook_event_name":"PostToolUse","tool_name":"Bash","cwd":"{}","tool_input":{{"command":"make"}}}}"#, full.display());
  assert!(sh_with(&dir, "$NV hook claude", &event).status.success());
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  assert_eq!(ok(&dir, "$NV log . | wc -l").trim().parse::<usize>().unwrap(), before.parse::<usize>().unwrap() + 2);
  // Outside a workspace, or handed nonsense, it does nothing and does not fail the tool.
  let outside = fresh("hook-outside");
  let event = format!(
    r#"{{"tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/z.txt"}}}}"#,
    std::fs::canonicalize(&outside).unwrap().display()
  );
  for (at, stdin) in [(&outside, event.as_str()), (&dir, "not json"), (&dir, "{}"), (&dir, "")] {
    let out = sh_with(at, "$NV hook claude", stdin);
    assert!(out.status.success() && out.stdout.is_empty(), "{stdin:?}: {}", text(&out));
  }
  // The settings to paste say to run exactly this.
  let settings = ok(&dir, "$NV agent-init claude");
  let parsed: serde_json::Value = serde_json::from_str(&settings).expect("valid JSON");
  let hooks = parsed["hooks"]["PostToolUse"].as_array().expect("PostToolUse hooks");
  assert!(hooks.iter().all(|h| h["hooks"][0]["command"] == "nv hook claude" && h["hooks"][0]["type"] == "command"));
  assert!(hooks.iter().any(|h| h["matcher"].as_str().is_some_and(|m| m.contains("Edit") && m.contains("Write"))));
  assert!(hooks.iter().any(|h| h["matcher"].as_str().is_some_and(|m| m.contains("Bash"))));
}

#[test]
fn snapshots_stay_private_and_a_commit_reaches_git_in_the_same_directory() {
  let dir = fresh("publish");
  ok(&dir, "git init -q -b main . && echo a1 > a.txt && echo b1 > b.txt && git add -A && git commit -q -m base && $NV adopt .");
  let git_before = ok(&dir, "git rev-parse HEAD");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . && echo c1 > c.txt && $NV snapshot . && $NV mark . green");
  // Nothing of that is Git's business, or the business of nv's own Git commands.
  assert_eq!(ok(&dir, "git rev-parse HEAD"), git_before);
  assert_eq!(ok(&dir, "$NV check ."), "in step");
  assert_eq!(ok(&dir, "$NV git rev-parse HEAD"), git_before);
  assert_eq!(ok(&dir, "$NV git status --porcelain"), "M a.txt\n?? c.txt", "(the leading space of ` M` is trimmed by the helper)");
  assert_eq!(ok(&dir, "$NV git log --format=%s"), "base");
  // The recorded states are still there to go back to.
  ok(&dir, "echo broken > a.txt && $NV restore . green");
  assert_eq!(ok(&dir, "cat a.txt c.txt"), "a2\nc1");
  // Publishing makes one commit, on Git's branch too, at once.
  ok(&dir, "$NV commit . 'two changes, published'");
  assert_eq!(ok(&dir, "git log --format='%s|%P'"), format!("two changes, published|{git_before}\nbase|"));
  assert_eq!(ok(&dir, "git rev-parse HEAD"), ok(&dir, "$NV git rev-parse HEAD"));
  assert_eq!(ok(&dir, "git status --porcelain"), "");
  assert_eq!(ok(&dir, "$NV check ."), "in step");
  ok(&dir, "git fsck --strict");
  // And where Git moved on its own, nv takes that in and publishes on top of it.
  ok(&dir, "echo raw > b.txt && git commit -q -am 'raw git'");
  let said = sh_with(&dir, "echo a9 > a.txt && $NV commit . 'on where Git went'", "");
  assert!(said.status.success() && text(&said).contains("took in Git's commits"), "{}", text(&said));
  assert_eq!(ok(&dir, "git log --format=%s"), "on where Git went\nraw git\ntwo changes, published\nbase");
  assert_eq!(ok(&dir, "git status --porcelain; $NV check ."), "in step");
}

#[test]
fn reported_writes_are_published_without_a_walk_and_ignored_ones_are_not_recorded() {
  let dir = workspace("recorded");
  ok(&dir, "echo 'out/' > .nv/exclude && mkdir out && echo built > out/bin && echo a2 > a.txt && echo unreported > b.txt");
  // Reporting a path the rules ignore records nothing.
  assert!(ok(&dir, "$NV record . out/bin && $NV snapshot . --recorded").contains("nothing changed"));
  ok(&dir, "$NV record . a.txt && $NV commit . 'what was reported' --recorded");
  assert_eq!(ok(&dir, "$NV git diff --name-status HEAD~1 HEAD"), "M\ta.txt");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "M b.txt", "what nobody reported is still a difference, and still on disk");
}

#[test]
fn many_writers_at_once_leave_one_consistent_workspace() {
  let dir = workspace("at-once");
  let full = std::fs::canonicalize(&dir).unwrap();
  // Twenty hooks, a few snapshots and marks, all at the same moment.
  let mut script = String::new();
  for i in 0..20 {
    let event = format!(r#"{{"tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/f{i}.txt"}}}}"#, full.display());
    script.push_str(&format!("(echo {i} > f{i}.txt; echo '{event}' | $NV hook claude) &\n"));
    if i % 5 == 0 {
      script.push_str(&format!("$NV snapshot . >/dev/null & $NV mark . m{i} >/dev/null &\n"));
    }
  }
  script.push_str("wait\n$NV snapshot . >/dev/null");
  ok(&dir, &script);
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  assert_eq!(ok(&dir, "$NV since . base | wc -l").trim(), "20");
  ok(&dir, "$NV git fsck");
  for i in 0..20 {
    assert_eq!(std::fs::read_to_string(dir.join(format!("f{i}.txt"))).unwrap().trim(), i.to_string());
  }
  // Every state named along the way can still be gone back to.
  ok(&dir, "$NV restore . m0 && $NV restore . m15 && $NV restore . '~0'");
}

#[test]
fn a_watcher_reports_what_no_tool_did() {
  let dir = workspace("watch");
  ok(&dir, "echo 'out/' > .nv/exclude && $NV mark . start");
  let mut watcher = Command::new(NV).args(["watch", "."]).current_dir(&dir).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
  let mut ready = String::new();
  // Kept open to the end: a watcher whose output nobody reads any more is stopped by its next line.
  let mut said = std::io::BufReader::new(watcher.stdout.take().unwrap());
  std::io::BufRead::read_line(&mut said, &mut ready).unwrap();
  assert!(ready.contains("watching"), "{ready}");
  // A shell at work: an edit, a new file in a new directory, a removal, a directory renamed, build output.
  ok(
    &dir,
    "echo a2 > a.txt && mkdir -p new/deep && echo n > new/deep/n.txt && rm b.txt && mv d moved && mkdir out && echo built > out/bin",
  );
  // Asked at once, and without walking the tree: the command waits for the watcher to have caught up.
  let wanted = "M a.txt\nD b.txt\nD d/x.txt\nA moved/x.txt\nA new/deep/n.txt";
  let seen = ok(&dir, "$NV since . start --recorded");
  assert_eq!(seen, wanted);
  // And again straight after another write.
  assert_eq!(ok(&dir, "echo late > late.txt && $NV since . start --recorded | grep -c late.txt"), "1");
  ok(&dir, "rm late.txt && $NV since . start --recorded >/dev/null");
  // The watcher recorded all of it: a walk of the tree finds nothing left over.
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  ok(&dir, "$NV restore . start --recorded");
  assert_eq!(files(&dir), "./a.txt=a1 ./b.txt=b1 ./d/x.txt=x1 ./out/bin=built");
  watcher.kill().unwrap();
  watcher.wait().unwrap();
  drop(said);
  // With the watcher gone, nobody is waited for.
  ok(&dir, "$NV since . start --recorded");
}

/// A watcher costs nothing while nothing is written (dogfooding: on Linux it took the files it
/// opened itself while recording, a `.gitignore` and the directories it listed, for writes, and
/// recorded again, without end: 65% of a core in a workspace of 434 files, and every command
/// given `--recorded` waited 100 to 200 ms for it to say it had caught up).
#[cfg(target_os = "linux")]
#[test]
fn a_watcher_spends_nothing_while_nothing_is_written() {
  let dir = workspace("watch-idle");
  ok(&dir, "printf 'out/\\n' > .gitignore && mkdir -p d/e f && printf '*.log\\n' > d/.gitignore && echo e > d/e/e.txt && echo f > f/f.txt");
  ok(&dir, "$NV snapshot . >/dev/null && $NV mark . start && $NV watch . --start");
  ok(&dir, "echo a2 > a.txt && $NV since . start --recorded >/dev/null");
  let ticks = || -> u64 {
    let pid = std::fs::read_to_string(dir.join(".nv/watch.pid")).unwrap();
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim())).unwrap();
    // utime and stime, the 14th and 15th fields, counted after the name in parentheses.
    let after = &stat[stat.rfind(')').unwrap() + 2..];
    after.split(' ').skip(11).take(2).map(|n| n.parse::<u64>().unwrap()).sum()
  };
  std::thread::sleep(std::time::Duration::from_millis(500));
  let before = ticks();
  std::thread::sleep(std::time::Duration::from_secs(2));
  let spent = ticks() - before;
  ok(&dir, "$NV watch . --stop");
  assert!(spent <= 2, "the watcher spent {spent} ticks of CPU in 2 s with nothing written");
}

/// A command given `--recorded` says how long it took, the wait for the watcher included
/// (dogfooding: `nv commit --recorded` printed the time after the wait, a few milliseconds of a
/// command that took far longer). A watcher stopped in its tracks is waited for to the limit.
#[cfg(unix)]
#[test]
fn a_time_said_includes_the_wait_for_the_watcher() {
  let dir = workspace("watch-time");
  ok(&dir, "$NV snapshot . >/dev/null && $NV watch . --start");
  let said = ok(
    &dir,
    "kill -STOP $(cat .nv/watch.pid) && echo a2 > a.txt && $NV commit . two --recorded 2>/dev/null; kill -CONT $(cat .nv/watch.pid)",
  );
  ok(&dir, "$NV watch . --stop");
  let took: f64 =
    said.split(" in ").nth(1).and_then(|rest| rest.split(" ms").next()).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("{said}"));
  assert!(took >= 2000.0, "the watcher was waited for two seconds, and the commit said {took} ms: {said}");
}

/// On Linux the events of writes come in the order they were made, so a question to the watcher
/// is answered once its own event is read, however busy the workspace is: it waited for 25 ms
/// without an event, and a file written every few milliseconds kept every command given
/// `--recorded` waiting to its limit, and then walking.
#[cfg(target_os = "linux")]
#[test]
fn on_linux_a_watcher_answers_while_writes_go_on() {
  let dir = workspace("watch-busy");
  ok(&dir, "$NV snapshot . >/dev/null && $NV mark . start && $NV watch . --start");
  let said = text(&sh_with(
    &dir,
    "( i=0; while [ $i -lt 400 ]; do i=$((i+1)); echo $i > busy.log; perl -e 'select(undef,undef,undef,0.005)'; done ) & busy=$!; perl -e 'select(undef,undef,undef,0.1)'; echo a2 > a.txt; $NV since . start --recorded; kill $busy; wait",
    "",
  ));
  ok(&dir, "$NV watch . --stop");
  assert!(said.contains("M a.txt") && !said.contains("has not caught up"), "{said}");
}

/// Seventeenth round's dogfooding (DA2, DA5): a watcher that stopped went unsaid by `nv status`,
/// so commands given `--recorded` walked and nobody knew why; and a fork said the watcher of the
/// workspace it was forked from was its own, not running.
#[test]
fn a_stopped_watcher_is_said_by_status_and_not_handed_to_a_fork() {
  let dir = fresh("watch-said");
  ok(&dir, "mkdir main && cd main && $NV git init -q -b main . && echo a > a.txt && $NV git add -A && $NV git commit -q -m base");
  let main = dir.join("main");
  ok(&main, "$NV watch . --start");
  // Said, where the one forked from is watched: with no watcher, `--recorded` takes only what
  // was reported (twenty-seventh round: a fork's commit given it missed the fork's edits).
  let forked = ok(&dir, "$NV fork main copy");
  assert!(forked.contains("not watched") && forked.contains("nv watch copy --start"), "{forked}");
  let copy = dir.join("copy");
  assert!(ok(&copy, "$NV watch . --status").contains("not watched"));
  let said = text(&sh_with(&copy, "echo c >> a.txt && $NV status .", ""));
  assert!(!said.contains("watcher"), "{said}");
  // Killed: status says so, and what it means.
  ok(&main, "kill -9 $(cat .nv/watch.pid) && sleep 0.2 && echo x > x.txt");
  let said = text(&sh_with(&main, "$NV status .", ""));
  assert!(said.contains("the watcher is not running"), "{said}");
  // Stopped on purpose, nothing is said.
  ok(&main, "$NV watch . --stop");
  let said = text(&sh_with(&main, "$NV status .", ""));
  assert!(!said.contains("watcher"), "{said}");
}

/// Fifty-first round: `nv watch --stop` killed after it signalled the watcher, and before the
/// watcher was gone, left no watcher and none expected: a write made then was missing from a mark
/// given `--recorded`.
#[test]
fn a_stop_killed_once_the_watcher_is_gone_leaves_it_expected() {
  let dir = fresh("watch-stop-killed");
  ok(&dir, "mkdir w && cd w && $NV git init -q -b main . && echo a > a.txt && $NV git add -A && $NV git commit -q -m base");
  let w = dir.join("w");
  ok(&w, "$NV watch . --start >/dev/null");
  let killed = sh_with(&w, "NV_DIE_AT=watch-halted $NV watch . --stop", "");
  assert!(!killed.status.success(), "{}", text(&killed));
  ok(&w, "echo after > b.txt");
  let mark = id_of(&ok(&w, "$NV mark . m --recorded 2>&1"));
  assert_eq!(ok(&dir, &format!("$NV checkout w/.nv/store {mark} seen >/dev/null && cat seen/b.txt")), "after");
  ok(&w, "$NV watch . --stop >/dev/null");
}

/// Eighty-sixth round: a file staged where the last commit has a directory, committed by `nv git
/// commit`, left nv's index with the file and the files of the directory both. No look found the
/// files of the directory, as they were taken for known and unchanged; `nv commit` published a
/// tree without them, and `status` and `since` said nothing differed.
#[test]
fn a_file_committed_where_a_directory_was_takes_the_directory_out_of_the_index() {
  let dir = fresh("staged-file-over-dir");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && echo e > e && echo D > d && $NV commit . c1 >/dev/null && rm d && mkdir d && echo x > d/x && $NV commit . c2 >/dev/null && c2=$($NV git rev-parse HEAD) && $NV git reset -q --soft HEAD~1 && $NV git reset -q && $NV git reset -q --soft $c2 && echo X2 > d/x && $NV snapshot . >/dev/null && $NV restore . base >/dev/null && $NV git commit -qm g",
  );
  let w = dir.join("w");
  let status = ok(&w, "$NV status . 2>&1");
  assert!(status.contains("A d/x"), "{status}");
  ok(&w, "$NV commit . published >/dev/null");
  assert_eq!(ok(&w, "$NV git ls-tree -r --name-only HEAD | tr '\\n' ' '"), "d/x e");
}

/// Eighty-sixth round: `nv commit` killed once its commit was logged, with a file staged under a
/// directory that had since been made a file. The next command finished the commit and kept the
/// staging, against the commit before: `nv git status` had the staged file added, and `nv git
/// commit --amend` published it, and took out the file on disk.
#[test]
fn a_killed_commit_finished_spends_what_was_staged() {
  let dir = fresh("killed-commit-staging");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && echo e > e && mkdir -p d/e && echo z > d/e/z && $NV commit . c1 >/dev/null && echo z2 > d/e/z && $NV git add -A && rm -r d && echo D > d && (NV_DIE_AT=commit-logged $NV commit . c2 >/dev/null 2>&1; true) && $NV snapshot . >/dev/null",
  );
  let w = dir.join("w");
  assert_eq!(ok(&w, "$NV git status --short"), "");
  ok(&w, "$NV git commit -q --amend --no-edit");
  assert_eq!(ok(&w, "$NV git ls-tree -r --name-only HEAD | tr '\\n' ' '"), "d e");
}

/// Eighty-seventh round: a commit made of what a snapshot recorded (`nv git commit`), then taken
/// back with `nv git reset`, was taken by the next command for a commit killed before the
/// workspace moved onto it, and finished: HEAD was the commit again, unsaid, and the next push
/// published what had been reset away. A commit that finished is not finished again.
#[test]
fn a_commit_reset_away_does_not_come_back() {
  for (n, (reset, look)) in [("--hard", "status"), ("--soft", "snapshot"), ("--mixed", "mark . m1")].iter().enumerate() {
    let dir = fresh(&format!("reset-away-{n}"));
    ok(
      &dir,
      &format!(
        "mkdir w && cd w && $NV git init -q -b main . && echo a > a && $NV commit . c1 >/dev/null && echo TOKEN > secret && $NV snapshot . >/dev/null && $NV git add secret && $NV git commit -q -m 'add secret' && $NV git reset -q {reset} HEAD~1 && $NV {look} >/dev/null 2>&1; true"
      ),
    );
    let w = dir.join("w");
    assert_eq!(ok(&w, "$NV git log --format=%s | tr '\\n' ' '"), "c1", "{reset} then {look}");
  }
  let dir = fresh("reset-away-switch");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && echo a > a && $NV commit . c1 >/dev/null && echo b1 > b && $NV snapshot . >/dev/null && $NV git add b && $NV git commit -q -m c2 && $NV git switch -q -c side HEAD~1 && $NV status . >/dev/null 2>&1; true",
  );
  assert_eq!(ok(&dir.join("w"), "$NV git log --format=%s side | tr '\\n' ' '"), "c1");
  // Eighty-eighth round: the note that a commit finished is written after the workspace's file,
  // and a kill between the two (or a workspace whose last commit was made by a build before the
  // note) has the commit with no note: reset away, it came back. Moved off, it is noted.
  for reset in ["--soft", "--mixed", "--hard"] {
    let dir = fresh(&format!("reset-away-unnoted{reset}"));
    ok(
      &dir,
      &format!(
        "mkdir w && cd w && $NV git init -q -b main . && echo a > a && $NV commit . c1 >/dev/null && echo TOKEN > secret && $NV snapshot . >/dev/null && $NV git add secret && $NV git commit -q -m 'add secret' && rm .nv/commit-done && $NV git reset -q {reset} HEAD~1 && rm -f secret && $NV status . >/dev/null 2>&1; true"
      ),
    );
    assert_eq!(ok(&dir.join("w"), "$NV git log --format=%s | tr '\\n' ' '"), "c1", "{reset}");
  }
}

/// Eighty-seventh round: `nv commit` that found nothing to commit let go of what `nv git` had
/// staged, and a version only staged (the file put back after) was in no state. It is kept, and
/// said, before it is let go.
#[test]
fn nothing_to_commit_keeps_what_was_only_staged() {
  let dir = fresh("nothing-to-commit-staged");
  let said = ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && echo a > a && echo b > b && $NV commit . c1 >/dev/null && echo STAGED-ONLY > a && $NV git add a && echo a > a && $NV git rm -q --cached b && $NV commit . c2",
  );
  let kept =
    said.split_whitespace().find(|w| w.len() == 64 && w.chars().all(|c| c.is_ascii_hexdigit())).unwrap_or_else(|| panic!("{said}"));
  ok(&dir, &format!("$NV checkout w/.nv/store {kept} out >/dev/null"));
  assert_eq!(ok(&dir, "cat out/a"), "STAGED-ONLY", "{said}");
  // Eighty-eighth round: and a commit made of the files, with a version staged that the files no
  // longer have, let go of it unsaid.
  let dir = fresh("commit-over-staged");
  let said = ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && echo v1 > a && $NV commit . c1 >/dev/null && echo v2 > a && $NV git add a && echo v3 > a && $NV commit . c2",
  );
  let kept = said
    .split_whitespace()
    .filter(|w| w.len() == 64 && w.chars().all(|c| c.is_ascii_hexdigit()))
    .nth(1)
    .unwrap_or_else(|| panic!("the staged version is not said to be kept: {said}"));
  ok(&dir, &format!("$NV checkout w/.nv/store {kept} out >/dev/null"));
  assert_eq!(ok(&dir, "cat out/a"), "v2", "{said}");
  assert_eq!(ok(&dir, "$NV git -C w show HEAD:a"), "v3");
}

/// Eighty-seventh round: `nv git commit --amend` where the commit amended would change nothing
/// against its parent made that empty commit. Git refuses it, in these words, and leaves the
/// commit as it was.
#[test]
fn an_amend_that_would_make_the_commit_empty_is_refused_as_git_refuses_it() {
  let dir = fresh("amend-to-empty");
  ok(
    &dir,
    "$NV git init -q -b main w && cd w && echo a > a && echo b > b && $NV git add a b && $NV git commit -qm c1 && echo a2 > a && $NV git commit -qam c2 && echo a > a && $NV git add a && echo b2 > b && echo u > u",
  );
  let w = dir.join("w");
  let out = sh_with(&w, "$NV git commit -q --amend --no-edit", "");
  assert_eq!(out.status.code(), Some(1), "{}", text(&out));
  assert_eq!(
    String::from_utf8_lossy(&out.stderr),
    "You asked to amend the most recent commit, but doing so would make\nit empty. You can repeat your command with --allow-empty, or you can\nremove the commit entirely with \"git reset HEAD^\".\n"
  );
  assert_eq!(
    String::from_utf8_lossy(&out.stdout),
    "On branch main\nChanges not staged for commit:\n  (use \"git add <file>...\" to update what will be committed)\n  (use \"git restore <file>...\" to discard changes in working directory)\n\tmodified:   b\n\nUntracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n\tu\n\nNo changes\n"
  );
  assert_eq!(ok(&w, "$NV git log --format=%s | tr '\\n' ' '"), "c2 c1");
  assert_eq!(ok(&w, "$NV git diff --cached --name-only"), "a");
  ok(&w, "$NV git commit -q --amend --no-edit --allow-empty");
  assert_eq!(ok(&w, "$NV git log --format=%s | tr '\\n' ' '"), "c2 c1");
  assert_eq!(ok(&w, "$NV git diff --name-only HEAD~1 HEAD"), "");
  // A root commit amended to nothing: Git calls it an initial commit.
  ok(&dir, "$NV git init -q -b main r && cd r && echo a > a && $NV git add a && $NV git commit -qm r1 && $NV git rm -q --cached a");
  let out = sh_with(&dir.join("r"), "$NV git commit --amend -m x", "");
  assert_eq!(out.status.code(), Some(1), "{}", text(&out));
  assert_eq!(
    String::from_utf8_lossy(&out.stdout),
    "On branch main\n\nInitial commit\n\nUntracked files:\n  (use \"git add <file>...\" to include in what will be committed)\n\ta\n\nNo changes\n"
  );
}

/// Eighty-seventh round: `nv git reset --hard` to a commit with a file where a directory holds a
/// file of HEAD's that the index had let go of wrote part of its files and stopped, the
/// workspace left cut short. Git removes that file and writes the commit's: so does nv, once it
/// has kept the file as a state beside the commit.
#[test]
fn a_hard_reset_over_a_directory_of_a_file_let_go_keeps_it_and_finishes() {
  let dir = fresh("reset-hard-untracked-dir");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && echo a1 > a && echo D > d && echo F > f && $NV commit . c1 >/dev/null && echo a2 > a && rm d f && mkdir d f && echo x > d/x && echo g > f/g && $NV commit . c2 >/dev/null && $NV git rm -q --cached d/x",
  );
  let w = dir.join("w");
  ok(&w, "$NV git reset -q --hard HEAD~1");
  assert_eq!(ok(&w, "cat a d f | tr '\\n' ' '"), "a1 D F");
  assert_eq!(ok(&w, "$NV git status --porcelain"), "");
  // What was at d/x is in a state nv keeps, and comes back from it.
  let kept = ok(&w, "$NV log . | tail -1 | awk '{print $NF}'");
  ok(&w, &format!("$NV checkout .nv/store {kept} ../back >/dev/null"));
  assert_eq!(ok(&dir, "cat back/d/x"), "x");
}

/// Thirty-first round: a fork made right after a write in a watched workspace, before the
/// watcher reported it, was a copy whose reported writes lacked it. In the fork, `commit
/// --recorded` said there was nothing to commit and `restore --recorded` wrote nothing and left
/// the edit, saying it had gone to the state. What the fork's look found differing is reported
/// in the copy.
#[test]
fn a_fork_made_right_after_a_write_in_a_watched_workspace_has_the_write_reported() {
  let dir = fresh("watch-fork-write");
  ok(&dir, "mkdir w && cd w && $NV git init -q -b main . && echo 1 > f.txt && $NV git add -A && $NV git commit -q -m c1 && $NV mark . one");
  for (fork, then) in [("h", "commit"), ("k", "restore")] {
    ok(&dir, &format!("$NV watch w --start >/dev/null && echo 2-{fork} > w/f.txt && $NV fork w {fork} >/dev/null 2>&1"));
    ok(&dir, "$NV watch w --stop >/dev/null");
    let copy = dir.join(fork);
    assert_eq!(ok(&copy, "$NV since . one --recorded"), "M f.txt", "{fork}");
    if then == "commit" {
      let said = ok(&copy, "$NV commit . forked --recorded");
      assert!(!said.contains("nothing to commit"), "{said}");
      assert_eq!(ok(&copy, "$NV since . one"), "M f.txt");
      assert_eq!(ok(&copy, "$NV git show HEAD:f.txt"), format!("2-{fork}"));
    } else {
      ok(&copy, "$NV restore . one --recorded");
      assert_eq!(ok(&copy, "cat f.txt"), "1");
    }
  }
}

/// Thirty-first round: a watcher that died, then `nv watch --stop`. `--status` knew writes were
/// going unreported; stopping forgot it, and `--recorded` commands took the reported writes as
/// all of them: a commit of nothing, a restore that left the edit. Stopping a watcher that is not
/// running looks at every file once, as starting one does.
#[test]
fn a_dead_watcher_stopped_leaves_no_write_unreported() {
  let dir = workspace("watch-dead-stopped");
  ok(&dir, "$NV mark . one && $NV watch . --start >/dev/null");
  ok(&dir, "kill -9 $(cat .nv/watch.pid) && sleep 0.2 && echo a2 > a.txt");
  assert!(ok(&dir, "$NV watch . --status").contains("going unreported"));
  ok(&dir, "$NV watch . --stop");
  assert!(ok(&dir, "$NV watch . --status").contains("not watched"));
  assert_eq!(ok(&dir, "$NV since . one --recorded"), "M a.txt");
  ok(&dir, "$NV restore . one --recorded");
  assert_eq!(ok(&dir, "cat a.txt"), "a1");
}

/// Thirty-first round (seed 6 of the reviewer's tester, run by the fixer): a write made right
/// before `nv watch --stop`, while the watcher waited for its burst to end, was never recorded,
/// and a mark given `--recorded` after it named a state without it. The watcher is asked to catch
/// up before it is stopped.
#[test]
fn a_write_right_before_the_watcher_is_stopped_is_recorded() {
  let dir = workspace("watch-stopped-mid-burst");
  ok(&dir, "$NV mark . one");
  for n in 0..5 {
    ok(&dir, &format!("$NV watch . --start >/dev/null && echo a-{n} > a.txt && $NV watch . --stop >/dev/null"));
    assert_eq!(ok(&dir, "$NV since . one --recorded"), "M a.txt", "{n}");
    ok(&dir, "$NV restore . one >/dev/null");
  }
}

#[test]
fn a_watcher_that_stopped_is_noticed_and_what_it_missed_is_found() {
  let dir = workspace("watch-down");
  let full = std::fs::canonicalize(&dir).unwrap();
  ok(&dir, "$NV mark . start");
  assert!(ok(&dir, "$NV watch . --status").contains("not watched"));
  // Started, it stays after the command that started it returns.
  ok(&dir, "$NV watch . --start");
  let status = ok(&dir, "$NV watch . --status");
  assert!(status.contains("watched by"), "{status}");
  assert!(text(&sh_with(&dir, "$NV watch . --start", "")).contains("already"));
  assert_eq!(ok(&dir, "echo a2 > a.txt && $NV since . start --recorded"), "M a.txt");
  // It is killed, and something is written while nobody is watching.
  ok(&dir, "kill -9 $(cat .nv/watch.pid) && sleep 0.2 && echo while-down > down.txt");
  let check = sh_with(&dir, "$NV check .", "");
  assert_eq!(check.status.code(), Some(1));
  assert!(text(&check).contains("watcher is not running"), "{}", text(&check));
  // A command that trusts reported writes does not go on trusting: the watcher is started again, and looks at everything once.
  assert_eq!(ok(&dir, "$NV since . start --recorded"), "M a.txt\nA down.txt");
  assert!(ok(&dir, "$NV watch . --status").contains("watched by"));
  assert!(ok(&dir, "$NV check .").contains("watched by"), "check says how the workspace is watched too");
  // A hook starts it again too.
  ok(&dir, "kill -9 $(cat .nv/watch.pid) && sleep 0.2 && echo again > again.txt");
  let event = format!(r#"{{"tool_name":"Write","cwd":"{0}","tool_input":{{"file_path":"{0}/a.txt"}}}}"#, full.display());
  assert!(sh_with(&dir, "$NV hook claude", &event).status.success());
  assert!(ok(&dir, "$NV watch . --status").contains("watched by"));
  assert_eq!(ok(&dir, "$NV since . start --recorded"), "M a.txt\nA again.txt\nA down.txt");
  // Stopped on purpose, it is not expected, and nobody starts it. What stopping did is said
  // (dogfooding: "not watched", the words of a workspace nobody watched, read as a failure).
  let stopped = ok(&dir, "$NV watch . --stop");
  assert!(stopped.starts_with("stopped the watcher (process "), "{stopped}");
  assert!(ok(&dir, "$NV watch . --stop").contains("no watcher was running"));
  assert!(ok(&dir, "$NV watch . --status").contains("not watched"));
  ok(&dir, "echo quiet > quiet.txt && $NV since . start --recorded");
  assert!(ok(&dir, "$NV watch . --status").contains("not watched"));
  assert!(ok(&dir, "$NV check .").contains("no Git repository"));
}

/// Fifteenth round: a watcher meant to be running that could not be started again (there, a
/// directory nv may not list). A command given `--recorded` waited for it half a minute, said it
/// could not be started, and went on as if every write had been reported: a mark named a state
/// without an edit on disk. Not believed, the watcher is a walk; and a watcher that dies as it
/// starts is not waited for.
#[test]
fn a_watcher_that_cannot_be_started_again_is_a_walk() {
  let dir = workspace("watch-cannot-start");
  ok(&dir, "$NV mark . start");
  ok(&dir, "$NV watch . --start");
  ok(&dir, "kill -9 $(cat .nv/watch.pid) && sleep 0.2 && rm .nv/watch.log && mkdir .nv/watch.log && echo unreported > fresh.txt");
  let started = std::time::Instant::now();
  let out = sh_with(&dir, "$NV since . start --recorded", "");
  assert!(text(&out).contains("could not be started"), "{}", text(&out));
  assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "A fresh.txt");
  ok(&dir, "echo more > c.txt && $NV mark . green --recorded");
  assert_eq!(ok(&dir, "$NV since . green"), "");
  assert!(started.elapsed() < std::time::Duration::from_secs(20), "waited {:?} for a watcher that never came", started.elapsed());
}

/// Waiting for the watcher to settle does not wait for one that cannot be started: it says so at
/// once, rather than asking again every 50 ms until the command's limit (a review of
/// mizchi/newvcs#44).
#[test]
fn waiting_for_a_watcher_that_cannot_be_started_ends_at_once() {
  let dir = workspace("watch-wait-cannot-start");
  ok(&dir, "$NV watch . --start");
  ok(&dir, "kill -9 $(cat .nv/watch.pid) && sleep 0.2 && rm .nv/watch.log && mkdir .nv/watch.log");
  let started = std::time::Instant::now();
  let out = sh_with(&dir, "NV_TIMEOUT=60 $NV pending . --wait", "");
  assert!(started.elapsed() < std::time::Duration::from_secs(20), "waited {:?} for a watcher that cannot start", started.elapsed());
  assert_eq!(out.status.code(), Some(2), "{}", text(&out));
  assert!(text(&out).contains("could not be started"), "{}", text(&out));
}

/// A number in `watch.pid` is a watcher's only while that watcher lives: one a dead watcher left
/// (killed, or from before the machine was started again) may be any process's by now. A watcher
/// that starts removes it before anything else, so that stopping the watcher while it takes its
/// first look sends nothing to a process that is not it.
#[test]
fn stopping_a_watcher_signals_nobody_a_dead_watcher_left_named() {
  let dir = workspace("watch-stale-pid");
  // Enough to look at that the watcher's first look takes a while.
  ok(&dir, "mkdir many && i=0; while [ $i -lt 3000 ]; do i=$((i+1)); echo \"file $i of many\" > many/f$i.txt; done");
  let said = ok(
    &dir,
    "sleep 60 & other=$!; echo $other > .nv/watch.pid
     $NV watch . >/dev/null 2>&1 & watcher=$!
     i=0; until $NV watch . --status | grep -q 'watched by'; do i=$((i+1)); [ $i -lt 400 ] || { echo 'the watcher never said it watches'; break; }; sleep 0.05; done
     $NV watch . --stop >/dev/null 2>&1
     kill -0 $other 2>/dev/null && echo 'the other process lives' || echo 'the other process was signalled'
     kill $other $watcher 2>/dev/null; wait 2>/dev/null; true",
  );
  assert_eq!(said, "the other process lives");
}

#[test]
fn a_write_through_another_name_of_a_file_is_not_missed() {
  // mizchi/newvcs#23: a write through a second hard link is reported, if at all, under that name.
  let dir = workspace("hard-links");
  let outside = dir.with_extension("outside");
  let _ = std::fs::remove_dir_all(&outside);
  std::fs::create_dir_all(&outside).unwrap();
  let out = outside.display();
  // A name outside the workspace from before the watcher starts: its first look finds the file has two.
  ok(&dir, &format!("$NV mark . start && ln b.txt {out}/b && $NV watch . --start"));
  // A name inside, made and written through while watched: reported as the new file only.
  ok(&dir, "ln a.txt d/a-too.txt && sleep 0.2 && echo through >> d/a-too.txt");
  assert_eq!(ok(&dir, "$NV since . start --recorded"), "M a.txt\nA d/a-too.txt");
  ok(&dir, &format!("echo outside >> {out}/b"));
  assert_eq!(ok(&dir, "$NV since . start --recorded"), "M a.txt\nM b.txt\nA d/a-too.txt");
  ok(&dir, "$NV snapshot . --recorded && $NV watch . --stop");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  // With no watcher, a hook that reports the new name only: the other is found all the same.
  ok(&dir, "ln d/x.txt x-too.txt && echo hooked >> x-too.txt && $NV record . x-too.txt");
  assert_eq!(ok(&dir, "$NV snapshot . --recorded >/dev/null && $NV status . --unrecorded 2>/dev/null"), "");
  assert!(ok(&dir, "$NV since . start --recorded").contains("M d/x.txt"));
  std::fs::remove_dir_all(&outside).unwrap();
}

#[test]
fn a_command_killed_at_any_moment_leaves_a_workspace_that_works() {
  let dir = workspace("killed");
  ok(&dir, "echo good > a.txt && $NV mark . green");
  // Killed two hundred times, somewhere in its first few milliseconds.
  ok(
    &dir,
    "i=0; while [ $i -lt 200 ]; do i=$((i+1)); echo \"edit $i\" >> a.txt; echo \"edit $i\" >> b.txt; $NV snapshot . >/dev/null 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,rand(0.004))'; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null; done; true",
  );
  let state = ok(&dir, "cat .nv/workspace");
  assert!(state.contains("store ") && state.contains("head ") && state.contains("base "), "the workspace file is whole:\n{state}");
  // What is on disk is recorded and published, and nothing recorded before is out of reach.
  ok(&dir, "$NV snapshot . && $NV commit . 'after two hundred kills'");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  assert_eq!(ok(&dir, "$NV git show HEAD:a.txt | tail -1"), "edit 200");
  ok(&dir, "$NV restore . green >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt b.txt"), "good\nb1");
  // No store appeared where the command was run.
  assert!(!dir.join("objects.seg").exists() && !dir.join("git.map").exists());
}

#[test]
fn looking_in_the_wrong_place_creates_nothing() {
  let dir = workspace("wrong-place");
  ok(&dir, "mkdir empty");
  for command in
    ["$NV verify empty", "$NV stats empty", "$NV stats nowhere", "$NV verify .", "$NV names empty", "$NV checkout nowhere HEAD out"]
  {
    let out = sh_with(&dir, command, "");
    assert!(!out.status.success(), "`{command}` passed: {}", text(&out));
    assert!(text(&out).contains("is not a store"), "`{command}`: {}", text(&out));
  }
  assert_eq!(ok(&dir, "ls empty | wc -l").trim(), "0");
  assert!(!dir.join("nowhere").exists() && !dir.join("out").exists() && !dir.join("objects.seg").exists());
}

#[test]
fn only_paths_inside_the_workspace_can_be_reported() {
  let dir = workspace("outside");
  ok(&dir, "echo secret > ../agent-outside-secret.txt && echo a2 > a.txt && rm b.txt");
  for bad in ["../agent-outside-secret.txt", "/etc/hosts", "d/../../agent-outside-secret.txt", ".nv/workspace", ""] {
    let out = sh_with(&dir, &format!("$NV record . '{bad}'"), "");
    assert!(!out.status.success(), "`{bad}` was taken: {}", text(&out));
  }
  // A directory that is a link out of the workspace is not a way out of it either: a path beyond
  // it answers for the link, which is recorded as a link, and nothing it leads to is read
  // (twenty-first round: it was refused, and the rest of the report with it).
  ok(&dir, "ln -s .. way-out");
  ok(&dir, "$NV record . way-out/agent-outside-secret.txt && $NV snapshot . --recorded");
  assert_eq!(ok(&dir, "$NV since . base"), "M a.txt\nD b.txt\nA way-out", "the link, and nothing it leads to");
  let out = sh_with(&dir, "$NV record . \"$PWD/way-out/agent-outside-secret.txt\"", "");
  assert!(!out.status.success(), "{}", text(&out));
  ok(&dir, "rm way-out && $NV record . way-out d/../a.txt");
  // A path inside it, given from the root of the file system, a removed file, and a path through `.`: all fine.
  ok(&dir, "$NV record . \"$PWD/a.txt\" b.txt ./d/x.txt && $NV commit . 'reported' --recorded");
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), "a.txt\nd/x.txt");
  let _ = std::fs::remove_file(dir.join("../agent-outside-secret.txt"));
}

#[test]
fn a_workspace_can_be_moved() {
  let dir = workspace("moved-from");
  let to = dir.with_file_name("agent-moved-to");
  let _ = std::fs::remove_dir_all(&to);
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null");
  std::fs::rename(&dir, &to).unwrap();
  ok(&to, "echo a3 > a.txt && $NV commit . 'after the move' >/dev/null");
  assert_eq!(ok(&to, "$NV git show HEAD:a.txt"), "a3");
  assert!(!dir.exists(), "nothing was made where the workspace used to be");
}

#[test]
fn forks_that_commit_at_once_share_a_store_without_harming_it() {
  let dir = fresh("forks");
  ok(
    &dir,
    "mkdir main && cd main && $NV git init -q -b main . && for i in $(seq 1 60); do echo \"line $i\" > f$i.txt; done && $NV git add -A && $NV git commit -q -m base",
  );
  ok(&dir, "for k in 1 2 3 4 5 6 7 8; do $NV fork main fork$k >/dev/null; done");
  // Eight forks, six commits each, all at the same time, each to files of its own and one they all have.
  let out = sh_with(
    &dir,
    "for k in 1 2 3 4 5 6 7 8; do ( for n in 1 2 3 4 5 6; do echo \"fork $k commit $n\" >> fork$k/f$k.txt; echo \"$k.$n\" >> fork$k/f60.txt; $NV commit fork$k \"fork $k commit $n\" || echo \"FAILED $k $n\"; done ) & done; wait",
    "",
  );
  assert!(!text(&out).contains("FAILED") && !text(&out).contains("cannot") && !text(&out).contains("not in the store"), "{}", text(&out));
  for k in 1..=8 {
    assert_eq!(ok(&dir, &format!("$NV git -C fork{k} log --format=%s | head -6 | wc -l")).trim(), "6", "fork {k}");
    assert_eq!(ok(&dir, &format!("$NV git -C fork{k} show HEAD:f{k}.txt | tail -1")), format!("fork {k} commit 6"));
    assert_eq!(ok(&dir, &format!("$NV git -C fork{k} show HEAD:f60.txt | wc -l")).trim(), "7");
    ok(&dir, &format!("$NV git -C fork{k} fsck"));
    assert_eq!(ok(&dir, &format!("$NV status fork{k} --unrecorded 2>/dev/null")), "");
  }
}

/// mizchi/newvcs#37: with no Git beside the workspace, an alias the user keeps in their own Git
/// configuration is expanded as Git expands it, quotes and all.
#[test]
fn an_alias_of_the_users_own_configuration_is_expanded() {
  let dir = fresh("alias");
  std::fs::write(
    dir.join("gitconfig"),
    "[user]\n\tname = Al\n\temail = al@example.com\n[alias]\n\tlg = log --format=\\\"%s by %an\\\" # short\n\tsave = \"!f() { $NV git add -A && $NV git commit -q -m \\\"$1\\\"; }; f\"\n",
  )
  .unwrap();
  let with = "export GIT_CONFIG_GLOBAL=$PWD/../gitconfig; unset GIT_AUTHOR_NAME GIT_COMMITTER_NAME GIT_AUTHOR_EMAIL GIT_COMMITTER_EMAIL";
  ok(&dir, &format!("mkdir ws && cd ws && {with} && $NV git init -q -b main . && echo a > a.txt && $NV git save 'the first one'"));
  assert_eq!(ok(&dir, &format!("cd ws && {with} && $NV git lg")), "the first one by Al");
  // A command of Git's that nv does not speak is refused, whatever alias bears its name.
  std::fs::write(dir.join("gitconfig"), "[alias]\n\tstash = status\n\tnope = frobnicate\n").unwrap();
  for (words, wanted) in [("stash", "`git stash` is not supported"), ("nope", "`git frobnicate` is not supported")] {
    let (code, said) = code_of(&dir, &format!("cd ws && {with} && $NV git {words}"));
    assert_eq!(code, 125, "{said}");
    assert!(said.contains(wanted), "{said}");
  }
}

/// mizchi/newvcs#37: a pattern that is also the name of a file. Git before 2.50 asked the pattern
/// about nothing after the file of that name; Git since adds everything the pattern matches, and
/// so does nv. (Found by the macOS job, whose Git is 2.56 where the one here is 2.43: the two
/// disagree, so no case of `tests/git-compat` can say it.)
#[test]
fn a_pattern_that_is_also_a_files_name_matches_what_it_matches() {
  let dir = fresh("pattern-name");
  ok(&dir, "mkdir ws && cd ws && $NV git init -q -b main . && echo a > 'w*.txt' && echo b > wx.txt && echo c > wy.txt && echo d > v.txt");
  ok(&dir, "cd ws && $NV git add 'w*.txt'");
  assert_eq!(ok(&dir, "cd ws && $NV git status --porcelain"), "A  w*.txt\nA  wx.txt\nA  wy.txt\n?? v.txt");
}

/// mizchi/newvcs#37: with no Git beside the workspace no filter is run, and a file under one
/// (`filter=lfs`) was published as it was on disk, where Git publishes what the filter makes of
/// it: the file itself, where a pointer belongs. Publishing such a file is refused now, by `nv
/// commit` and by `nv git add`, and the path named; recording it is not, nor removing it.
#[test]
fn a_file_under_a_filter_is_not_published_as_it_is_on_disk() {
  let dir = fresh("filters");
  ok(
    &dir,
    "$NV git init -q -b main . && printf '[attr]big filter=lfs\\n*.bin filter=lfs\\n*.dat big\\n' > .gitattributes \
     && mkdir sub && echo '*.bin -filter' > sub/.gitattributes && echo t > t.txt && $NV commit . attrs",
  );
  // By nv's own commit: refused, the path and the filter named, nothing committed, the file kept.
  ok(&dir, "echo real > a.bin && echo plain > sub/x.bin && echo two >> t.txt");
  let (code, said) = code_of(&dir, "$NV commit . one");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("a.bin") && said.contains("filter=lfs") && said.contains("nv adopt") && !said.contains("x.bin"), "{said}");
  assert_eq!(ok(&dir, "$NV git log --format=%s"), "attrs");
  assert_eq!(ok(&dir, "cat a.bin && $NV git status --porcelain"), "real\n M t.txt\n?? a.bin\n?? sub/x.bin");
  // Recording is not publishing: a snapshot takes it as any file.
  ok(&dir, "$NV snapshot . >/dev/null");
  // A macro that sets the filter is a filter too.
  ok(&dir, "mv a.bin a.dat");
  let (code, said) = code_of(&dir, "$NV commit . one");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("a.dat") && said.contains("filter=lfs"), "{said}");
  // By `nv git`: `add`, and a commit that adds what is tracked, are refused as what is not spoken.
  let (code, said) = code_of(&dir, "$NV git add a.dat");
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("not supported") && said.contains("a.dat") && said.contains("filter=lfs"), "{said}");
  let (code, said) = code_of(&dir, "$NV git add -A");
  assert_eq!(code, 125, "{said}");
  assert_eq!(ok(&dir, "echo is && $NV git status --porcelain"), "is\n M t.txt\n?? a.dat\n?? sub/x.bin", "nothing was staged");
  // Without the file, the rest is published; a nearer rule that takes the filter off is heard.
  ok(&dir, "mv a.dat ../agent-filters-kept && $NV commit . two");
  assert_eq!(ok(&dir, "$NV git log --format=%s && $NV git status --porcelain"), "two\nattrs");
  // The way through that is said: without the rule the file is published as it is. With the
  // rule back, changing it is refused (`commit -a` too) and removing it is not.
  ok(&dir, "mv ../agent-filters-kept a.bin && echo t > .gitattributes && $NV commit . three");
  ok(&dir, "echo '*.bin filter=lfs' > .gitattributes && $NV commit . four && echo more >> a.bin");
  let (code, said) = code_of(&dir, "$NV git commit -q -am five");
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("a.bin"), "{said}");
  ok(&dir, "rm a.bin && $NV commit . five");
  assert_eq!(ok(&dir, "$NV git log --format=%s | head -1 && $NV git status --porcelain"), "five");
}

/// Beside Git the commit is Git's, and so are the filters: nothing of this is refused there.
/// A file being written when a command is killed is left under `.nv/writing`, in a directory
/// named for the process, and nothing removed it. The next command that writes a file removes
/// what processes that are gone left there, and leaves a living one's alone.
#[test]
fn what_a_killed_command_was_writing_is_removed_by_the_next_that_writes() {
  let dir = fresh("writing-left");
  ok(&dir, "$NV git init -q -b main . && echo a > a.txt && $NV commit . one");
  // A process that has ended, for a number no living process has.
  let gone = Command::new("true").spawn().and_then(|mut child| child.wait().map(|_| child.id())).unwrap();
  let here = std::process::id();
  ok(
    &dir,
    &format!(
      "mkdir -p .nv/writing/{gone}-0 .nv/writing/{gone}-3 .nv/writing/{here}-0 && echo half > .nv/writing/{gone}-0/7 && echo half > .nv/writing/{here}-0/1"
    ),
  );
  // A command that writes nothing leaves them, as it looks at nothing of the kind.
  ok(&dir, "$NV status . --unrecorded >/dev/null");
  assert!(dir.join(format!(".nv/writing/{gone}-0/7")).exists());
  // One that writes a file removes the dead one's, and keeps the living one's.
  ok(&dir, "echo edit > a.txt && $NV git checkout -q -- a.txt && cat a.txt");
  assert!(!dir.join(format!(".nv/writing/{gone}-0")).exists(), "left by a process that is gone");
  assert!(!dir.join(format!(".nv/writing/{gone}-3")).exists());
  assert!(dir.join(format!(".nv/writing/{here}-0/1")).exists(), "a living process's is its own");
}

/// A limit given as something that is not a number was taken as not given: `NV_TIMEOUT=5m` ran
/// with the default, half an hour, where five minutes were meant. A command given wrongly does
/// nothing: it says which variable, and what it holds.
#[test]
fn a_limit_that_is_not_a_number_is_refused() {
  let dir = fresh("limits");
  ok(&dir, "$NV git init -q -b main . && echo a > a.txt");
  for name in ["NV_TIMEOUT", "NV_LOCK_TIMEOUT", "NV_HTTP_TIMEOUT", "NV_GIT_TIMEOUT", "NV_MERGE_DRIVER_TIMEOUT", "NV_ANSWER_MB"] {
    for value in ["5m", "-1", "1.5", "ten"] {
      let (code, said) = code_of(&dir, &format!("{name}={value} $NV snapshot ."));
      assert_eq!(code, 2, "{name}={value}: {said}");
      assert!(said.contains(name) && said.contains(value) && said.contains("number"), "{name}={value}: {said}");
    }
  }
  let (code, said) = code_of(&dir, "NV_TIMEOUT=soon $NV git status --porcelain");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("NV_TIMEOUT"), "{said}");
  // Nothing was recorded by any of them; a number, nothing, or 0 for no limit, is taken.
  assert_eq!(ok(&dir, "$NV log . | wc -l").trim(), "0");
  ok(&dir, "NV_TIMEOUT=0 NV_LOCK_TIMEOUT= NV_HTTP_TIMEOUT=' 30 ' $NV snapshot .");
}

/// A revision nv does not look for is refused as that, whatever command it was given to: `merge
/// origin` was refused as `git rev-parse origin`, a command nobody had run.
#[test]
fn a_revision_that_is_not_looked_for_is_refused_as_one() {
  let dir = workspace("revisions-refused");
  for (command, spec) in
    [("merge origin", "origin"), ("log HEAD@{1}", "HEAD@{1}"), ("diff :/base", ":/base"), ("rev-parse HEAD^2", "HEAD^2")]
  {
    let (code, said) = code_of(&dir, &format!("$NV git {command}"));
    assert_eq!(code, 125, "{command}: {said}");
    assert!(said.contains(&format!("the revision `{spec}`")) && said.contains("not supported"), "{command}: {said}");
    assert!(!said.contains("git rev-parse"), "{command}: {said}");
  }
}

/// Beside a Git repository `nv git` hands the command to Git. Where the `git` it finds is nv
/// itself (a shim of that name before Git on `PATH`, and nothing saying where the real one is),
/// the command went from one to the other without end, each a new process with a limit of its
/// own. It is counted, and refused once it has plainly come back to itself.
#[test]
fn a_git_that_is_nv_itself_is_not_handed_to_without_end() {
  let dir = fresh("git-is-nv");
  ok(&dir, "git init -q -b main . && mkdir shim && printf '#!/bin/sh\\nexec %s git \"$@\"\\n' \"$NV\" > shim/git && chmod +x shim/git");
  for command in ["status --porcelain", "--version", "--git-dir=.git status"] {
    let (code, said) = code_of(&dir, &format!("unset NV_REAL_GIT; PATH=\"$PWD/shim:$PATH\" $NV git {command}"));
    assert_eq!(code, 128, "{command}: {said}");
    assert!(said.contains("NV_REAL_GIT") && said.contains("nv itself"), "{command}: {said}");
  }
  // Told where Git is, the same shim answers; and Git calling the shim from a hook is no loop.
  let real = ok(&dir, "command -v git");
  let real = real.trim();
  assert_eq!(ok(&dir, &format!("NV_REAL_GIT={real} PATH=\"$PWD/shim:$PATH\" $NV git rev-parse --is-inside-work-tree")).trim(), "true");
  ok(
    &dir,
    "printf '#!/bin/sh\\ngit rev-parse --is-inside-work-tree > hook.out\\n' > .git/hooks/pre-commit && chmod +x .git/hooks/pre-commit",
  );
  ok(
    &dir,
    &format!(
      "echo a > a.txt && NV_REAL_GIT={real} PATH=\"$PWD/shim:$PATH\" $NV git add a.txt && NV_REAL_GIT={real} PATH=\"$PWD/shim:$PATH\" $NV git -c user.name=a -c user.email=a@example.com commit -q -m one"
    ),
  );
  assert_eq!(ok(&dir, "cat hook.out").trim(), "true");
  // The shim that comes with nv finds the real Git for itself: the next `git` on PATH.
  let shim = concat!(env!("CARGO_MANIFEST_DIR"), "/tools/git-shim/bin");
  let said = ok(
    &dir,
    &format!(
      "unset NV_REAL_GIT; NV_BIN=\"$NV\" PATH=\"{shim}:$PATH\" git --version && NV_BIN=\"$NV\" PATH=\"{shim}:$PATH\" git log --format=%s"
    ),
  );
  assert!(said.starts_with("git version ") && said.ends_with("one"), "{said}");
}

/// A file whose name no tree may have (one a file system takes for `.git`, a link at
/// `.gitmodules`) is not recorded: the snapshot refuses and names it, where it used to write a
/// commit that nothing could read again, and the workspace was stuck from then on even with the
/// file gone. Renamed, removed or left out by `.gitignore`, the rest is recorded as ever.
#[test]
fn a_name_no_tree_may_have_is_refused_before_it_is_recorded() {
  let dir = fresh("unnameable");
  ok(&dir, "$NV git init -q -b main . && echo a > a.txt && $NV commit . one && echo more >> a.txt");
  let folds = ok(&dir, "test -e A.TXT && echo yes || echo no") == "yes";
  for (make, name) in [
    ("mkdir sub && echo x > sub/git~1", "sub/git~1"),
    ("mkdir sub && echo x > sub/.GIT", "sub/.GIT"),
    ("mkdir -p sub/.Nv && echo x > sub/.Nv/f", "sub/.Nv/f"),
    ("echo t > target && ln -s target .gitmodules", ".gitmodules"),
    ("mkdir sub && ln -s ../a.txt sub/.GitModules", "sub/.GitModules"),
  ] {
    ok(&dir, make);
    // Where names fold, `.GIT` is `.git` to the file system, and Git passes it over as it walks:
    // so does nv (`on_a_file_system_that_folds_case_a_name_dot_git_in_capitals_is_passed_over`).
    if folds && name == "sub/.GIT" {
      ok(&dir, "$NV snapshot . >/dev/null");
      assert_eq!(ok(&dir, "$NV since . base"), "M a.txt", "{name}");
      ok(&dir, "rm -rf sub");
      continue;
    }
    for command in ["$NV snapshot .", "$NV commit . two"] {
      let (code, said) = code_of(&dir, command);
      assert_eq!(code, 2, "{command} with {name}: {said}");
      assert!(said.contains(name) && said.contains(".gitignore"), "{command} with {name}: {said}");
    }
    // To `nv git` it is a file that is not tracked and cannot be added, as it is to Git.
    assert!(ok(&dir, "$NV git status --porcelain").starts_with("M a.txt\n?? "), "{name}");
    let (code, said) = code_of(&dir, "$NV git add -A");
    assert_eq!(code, 128, "{said}");
    assert!(said.contains(&format!("error: invalid path '{name}'")), "{said}");
    assert!(ok(&dir, "$NV git status --porcelain").starts_with("M a.txt\n?? "), "nothing was staged: {name}");
    // Left out by a rule, it is in nobody's way.
    ok(&dir, &format!("echo '/{name}' > .nv/exclude"));
    assert_eq!(ok(&dir, "$NV snapshot . >/dev/null; echo is && $NV git status --porcelain | grep -v target"), "is\n M a.txt", "{name}");
    // And gone, nothing is left of it: the workspace is where it was.
    ok(&dir, ": > .nv/exclude && rm -rf sub target .gitmodules");
    assert_eq!(ok(&dir, "echo is && $NV git status --porcelain && $NV git log --format=%s"), "is\n M a.txt\none", "{name}");
  }
  // A file at `.gitmodules` is a file like any other.
  ok(&dir, "echo '[submodule]' > .gitmodules && $NV commit . modules");
  assert_eq!(ok(&dir, "$NV git ls-tree --name-only HEAD"), ".gitmodules\na.txt");
}

/// A rules file that is a symbolic link is not followed: what it leads to may be outside the
/// workspace, where nothing is read, and Git reads no such link either. Its rules are not rules.
#[test]
fn a_rules_file_that_is_a_link_is_not_read() {
  let dir = fresh("linked-rules");
  let out = dir.with_file_name("agent-linked-rules-out");
  let _ = std::fs::remove_dir_all(&out);
  std::fs::create_dir_all(&out).unwrap();
  std::fs::write(out.join("ignore"), "ignored.log\n").unwrap();
  std::fs::write(out.join("attrs"), "*.bin filter=lfs\n").unwrap();
  ok(
    &dir,
    "$NV git init -q -b main . && ln -s ../agent-linked-rules-out/ignore .gitignore \
     && ln -s ../agent-linked-rules-out/attrs .gitattributes && echo x > ignored.log && echo b > a.bin",
  );
  let status = ok(&dir, "$NV status . --unrecorded");
  assert!(status.contains("ignored.log"), "the link's rules are not read: {status}");
  // Published: the file a followed link would have left out, and the one it would have refused.
  ok(&dir, "$NV commit . one");
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), ".gitattributes\n.gitignore\na.bin\nignored.log");
  assert_eq!(ok(&dir, "$NV git ls-tree HEAD .gitignore | cut -c1-6"), "120000");
  let _ = std::fs::remove_dir_all(&out);
}

#[test]
fn beside_git_a_file_under_a_filter_is_gits_to_filter() {
  let dir = fresh("filters-beside-git");
  ok(
    &dir,
    "git init -q -b main . && git config user.name t && git config user.email t@example.com \
     && git config filter.up.clean 'tr a-z A-Z' && git config filter.up.smudge cat \
     && echo '*.up filter=up' > .gitattributes && git add -A && git commit -q -m attrs && $NV adopt . >/dev/null",
  );
  ok(&dir, "echo shout > a.up && $NV commit . one >/dev/null");
  assert_eq!(ok(&dir, "git show HEAD:a.up && git status --porcelain"), "SHOUT");
}

/// mizchi/newvcs#37: with no Git beside the workspace `nv git` runs no hooks, and went ahead as if
/// there were none. Where the configuration names a directory of hooks and Git would run one of
/// them, the command is now refused and says which: a commit nobody checked is not `git commit`.
#[test]
fn a_hook_git_would_run_is_not_passed_over_in_silence() {
  let dir = fresh("hooks");
  ok(
    &dir,
    "mkdir hooks ws && printf '#!/bin/sh\\necho ran >> \"$(dirname \"$0\")/../ran\"\\n' > hooks/pre-commit && chmod +x hooks/pre-commit",
  );
  // One that may not be run is no hook to Git.
  ok(&dir, "cp hooks/pre-commit hooks/post-commit && chmod -x hooks/post-commit");
  std::fs::write(dir.join("gitconfig"), format!("[core]\n\thooksPath = {}\n", dir.join("hooks").display())).unwrap();
  let with = "export GIT_CONFIG_GLOBAL=$PWD/../gitconfig";
  ok(&dir, &format!("cd ws && {with} && $NV git init -q -b main . && echo a > a.txt && $NV git add a.txt"));
  let (code, said) = code_of(&dir, &format!("cd ws && {with} && $NV git commit -q -m one"));
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("pre-commit") && said.contains("--no-verify") && said.contains("core.hooksPath"), "{said}");
  assert_eq!(ok(&dir, &format!("cd ws && {with} && $NV git status --porcelain")), "A  a.txt", "nothing was committed");
  // Told to leave out what `--no-verify` leaves out, it commits, as Git would.
  ok(
    &dir,
    &format!(
      "cd ws && {with} && $NV git commit --no-verify -q -m one && echo b > b.txt && $NV git add b.txt && $NV git commit -n -q -m two"
    ),
  );
  assert_eq!(ok(&dir, &format!("cd ws && {with} && $NV git log --format=%s")), "two\none");
  // A hook `--no-verify` does not leave out is still in the way.
  ok(&dir, "chmod +x hooks/post-commit");
  let (code, said) =
    code_of(&dir, &format!("cd ws && {with} && echo c > c.txt && $NV git add c.txt && $NV git commit --no-verify -q -m three"));
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("post-commit") && !said.contains("--no-verify"), "{said}");
  // nv's own commands are not Git's, and never ran a hook.
  ok(&dir, &format!("cd ws && {with} && $NV snapshot . >/dev/null && $NV status . --unrecorded >/dev/null"));
  // And the workspace can say that none is to be run in it.
  ok(&dir, &format!("cd ws && {with} && $NV git config core.hooksPath /dev/null && $NV git commit -q -m three"));
  assert_eq!(ok(&dir, &format!("cd ws && {with} && $NV git log --format=%s")), "three\ntwo\none");
  assert!(!dir.join("ran").exists(), "nv ran a hook");
}

/// mizchi/newvcs#35: where the file system has no clones, a fork copied the store that is inside
/// the workspace, byte for byte (390 MB for oxc). What is only ever appended to is now one file
/// under two names; the refs, which are each workspace's own, are not.
#[cfg(target_os = "linux")]
#[test]
fn a_fork_has_the_stores_bytes_once_and_refs_of_its_own() {
  use std::os::unix::fs::MetadataExt;
  let dir = fresh("fork-store");
  ok(
    &dir,
    "mkdir main && cd main && $NV git init -q -b main . && for i in $(seq 1 40); do echo \"line $i\" > f$i.txt; done && $NV git add -A && $NV git commit -q -m base",
  );
  // On a file system that clones, the copy is a clone and nothing is to be shared.
  let clones = sh_with(&dir, "echo x > probe && cp --reflink=always probe probe2 2>/dev/null", "").status.success();
  ok(&dir, "$NV fork main copy >/dev/null");
  let same = |name: &str| {
    let at = |ws: &str| std::fs::metadata(dir.join(ws).join(".nv/store").join(name)).unwrap();
    (at("main").ino(), at("main").dev()) == (at("copy").ino(), at("copy").dev())
  };
  if !clones {
    for name in ["objects.seg", "git.map", "roots.map"] {
      assert!(same(name), "{name} is copied, where it could be one file under two names");
    }
  }
  assert!(!same("refs/heads/main"), "a branch is each workspace's own");
  // Each goes on along its own line, under the same branch name, and sees its own commits.
  ok(&dir, "echo main > main/f1.txt && $NV git -C main commit -q -am 'in main'");
  ok(&dir, "echo copy > copy/f2.txt && $NV git -C copy commit -q -am 'in copy'");
  ok(&dir, "echo more > copy/f3.txt && $NV git -C copy commit -q -am 'more in copy'");
  assert_eq!(ok(&dir, "$NV git -C main log --format=%s"), "in main\nbase");
  assert_eq!(ok(&dir, "$NV git -C copy log --format=%s"), "more in copy\nin copy\nbase");
  for ws in ["main", "copy"] {
    ok(&dir, &format!("$NV git -C {ws} fsck && $NV verify {ws}/.nv/store"));
    assert_eq!(ok(&dir, &format!("$NV status {ws} --unrecorded 2>/dev/null")), "");
  }
  // A fork of the fork, and the first of them gone: what is left stands by itself.
  ok(&dir, "$NV fork copy third >/dev/null && rm -rf main copy");
  assert_eq!(ok(&dir, "$NV git -C third log --format=%s"), "more in copy\nin copy\nbase");
  ok(&dir, "echo third > third/f4.txt && $NV git -C third commit -q -am 'in third' && $NV git -C third fsck && $NV verify third/.nv/store");
  assert_eq!(ok(&dir, "$NV git -C third show HEAD~3:f1.txt"), "line 1");
}

#[test]
fn a_file_rewritten_while_a_fork_is_made_is_seen_in_the_fork() {
  // mizchi/newvcs#24: between the look that brings the index up to date and the copy, a file is
  // rewritten and given back its size and time. The fork has the new bytes; its index must not
  // vouch for the old ones.
  let dir = fresh("fork-race");
  ok(
    &dir,
    "mkdir main && cd main && $NV git init -q -b main . && echo aaaa > a.txt && echo b > b.txt && $NV git add -A && $NV git commit -q -m base",
  );
  // Written long ago, and looked at once since: the index vouches for both by their size and times.
  ok(&dir, "touch -t 202009131226.40 main/a.txt main/b.txt && sleep 1 && $NV status main --unrecorded && $NV status main --unrecorded");
  ok(
    &dir,
    "(NV_PAUSE_AT=fork-looked $NV fork main copy >/dev/null) & sleep 1 && cp -p main/a.txt was && echo bbbb > main/a.txt && touch -r was main/a.txt && wait",
  );
  assert_eq!(std::fs::read_to_string(dir.join("copy/a.txt")).unwrap(), "bbbb\n");
  assert_eq!(ok(&dir, "$NV status copy --unrecorded 2>/dev/null"), "M a.txt");
  assert_eq!(ok(&dir, "$NV status main --unrecorded 2>/dev/null"), "M a.txt");
}

#[test]
fn a_file_made_or_renamed_while_a_fork_is_made_is_recorded_in_the_fork() {
  // Fifty-eighth round: a file made, or a tracked file renamed, after the fork's look and before
  // the copy was copied, but was in no list of writes in the fork. A `commit --recorded` there left
  // the new file out, and published the renamed one as removed.
  let dir = fresh("fork-new");
  ok(
    &dir,
    "mkdir main && cd main && $NV git init -q -b main . && mkdir d && echo a > a.txt && echo b > d/b.txt && $NV git add -A && $NV git commit -q -m base",
  );
  ok(&dir, "touch -t 202009131226.40 main/a.txt main/d/b.txt main/d main && sleep 1 && $NV status main --unrecorded");
  ok(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=fork-looked $NV fork main copy >/dev/null) & sleep 1 && echo new > main/zz.txt && mv main/d/b.txt main/d/c.txt && wait",
  );
  ok(&dir, "NV_NO_WATCH=1 $NV commit copy 'in the fork' --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV git -C copy ls-tree -r --name-only HEAD"), "a.txt\nd/c.txt\nzz.txt");
  assert_eq!(ok(&dir, "$NV status copy --unrecorded 2>/dev/null"), "");
}

#[test]
fn a_fork_made_while_a_restore_runs_logs_the_state_it_copied() {
  // Forty-sixth round: a fork read where the workspace stood before it had the workspace's lock,
  // and a restore that ran in between left the fork with the files of one state and a log whose
  // first line, `fork <id>`, named the other.
  let dir = fresh("fork-restore");
  ok(&dir, "mkdir w && cd w && $NV git init -q -b main . && echo one > a.txt && $NV git add -A && $NV git commit -q -m base");
  let one = id_of(&ok(&dir, "$NV mark w one"));
  ok(&dir, "echo two > w/a.txt && $NV mark w two");
  ok(&dir, "(NV_PAUSE_AT=fork-opened $NV fork w copy >/dev/null) & sleep 1 && $NV restore w one >/dev/null && wait");
  assert_eq!(std::fs::read_to_string(dir.join("copy/a.txt")).unwrap(), "one\n");
  let logged = ok(&dir, "$NV log copy | tail -1");
  assert!(logged.ends_with(&one), "{logged}");
}

#[test]
fn a_checkout_after_a_ready_tree_was_retired_half_way_is_whole() {
  // Forty-sixth round: the store keeps the newest two whole trees, and removed an older one where
  // it stood. Killed half-way, it left the tree with some of its files and its index under its
  // name, and every checkout of it after had some of its files. Its index goes aside first now;
  // killed there, the tree is left without one, and the next checkout of it builds it again.
  let dir = fresh("tree-retired");
  ok(
    &dir,
    "mkdir o && cd o && $NV git init -q -b main . && for i in 1 2 3 4 5 6 7 8; do mkdir -p d$i && echo $i > d$i/f$i; done && $NV git add -A && $NV git commit -q -m one \
     && echo two > d1/f1 && $NV git commit -q -am two && echo three > d1/f1 && $NV git commit -q -am three",
  );
  let ids: Vec<String> = ok(&dir, "cd o && $NV git rev-parse HEAD~2 HEAD~1 HEAD").lines().map(str::to_string).collect();
  ok(&dir, &format!("$NV checkout o/.nv/store {} a >/dev/null && $NV checkout o/.nv/store {} x >/dev/null", ids[0], ids[1]));
  ok(&dir, &format!("NV_DIE_AT=tree-retiring $NV checkout o/.nv/store {} y >/dev/null 2>&1 || true", ids[2]));
  ok(&dir, &format!("$NV checkout o/.nv/store {} b >/dev/null", ids[0]));
  assert_eq!(ok(&dir, "diff -r -x .nv a b && echo same"), "same");
  assert_eq!(ok(&dir, "$NV status b 2>/dev/null"), "");
  // What the killed command moved aside is gone once another tree is built.
  ok(&dir, &format!("rm -rf y && $NV checkout o/.nv/store {} y >/dev/null", ids[2]));
  assert_eq!(ok(&dir, "ls o/.nv/store/trees | grep -c gone || true"), "0");
}

#[test]
fn a_ready_tree_is_named_only_once_its_tree_is_in_the_store() {
  // Forty-seventh round: a checkout of a state put the store's ready copy of its tree under the
  // tree's id before the tree was written to the store. Killed in between, it left a copy naming
  // a tree no store had, and every checkout built from it after, and `nv verify`, said the tree
  // was not in the store.
  let dir = fresh("ready-named");
  ok(
    &dir,
    "mkdir o && cd o && $NV git init -q -b main . && for i in 1 2 3 4 5 6; do mkdir -p d$i && echo $i > d$i/f$i; done && $NV git add -A && $NV git commit -q -m base",
  );
  let state = |n: usize| id_of(&ok(&dir, &format!("echo {n} > o/d1/n{n} && $NV snapshot o")));
  let (a, b, c, x) = (state(1), state(2), state(3), state(4));
  for (id, to) in [(&a, "ca"), (&b, "cb"), (&c, "cc")] {
    ok(&dir, &format!("$NV checkout o/.nv/store {id} {to} >/dev/null"));
  }
  ok(&dir, &format!("NV_DIE_AT=tree-placed $NV checkout o/.nv/store {x} cx >/dev/null 2>&1 || true"));
  ok(&dir, &format!("rm -rf ca && $NV checkout o/.nv/store {a} ca >/dev/null"));
  assert_eq!(ok(&dir, "cat ca/d1/n1"), "1");
  ok(&dir, "$NV verify o/.nv/store >/dev/null");
  // A store an earlier build left with such a copy: it is not built on, and `verify` takes it away.
  let bogus = "ab".repeat(32);
  ok(
    &dir,
    &format!(
      "cd o/.nv/store/trees && t=$(for e in *; do [ -d \"$e\" ] && [ -d \"$e.meta\" ] && echo \"$e\" && break; done) && cp -a $t {bogus} && cp -a $t.meta {bogus}.meta && touch {bogus}"
    ),
  );
  let y = state(5);
  ok(&dir, &format!("$NV checkout o/.nv/store {y} cy >/dev/null && cat cy/d1/n5"));
  ok(&dir, &format!("rm -rf ca && $NV checkout o/.nv/store {a} ca >/dev/null"));
  let said = sh_with(&dir, "$NV verify o/.nv/store", "");
  if std::path::Path::new(&dir.join("o/.nv/store/trees").join(&bogus)).exists() {
    assert!(text(&said).contains("does not have"), "{}", text(&said));
  }
  ok(&dir, "$NV verify o/.nv/store >/dev/null");
  assert!(!dir.join("o/.nv/store/trees").join(&bogus).exists());
}

/// Forty-ninth round: `nv verify` beside checkouts of other states read a ready tree a checkout
/// was retiring, found its files gone, called it damaged, and exited 2 on a whole store. A copy
/// taken away while it was read is not damage.
#[test]
fn verify_takes_a_tree_with_a_file_beside_a_directory_of_its_stem_for_whole() {
  // Fifty-first round: a tree with `foo.rs` beside `foo/` had its ready copy taken for damaged,
  // removed, and `verify` exited 2 on a store nobody had touched.
  let dir = fresh("verify-file-beside-dir");
  ok(
    &dir,
    "git init -q -b main g && mkdir -p g/src/foo && echo lib > g/src/foo.rs && echo bar > g/src/foo/bar.rs && git -C g add -A && git -C g -c user.name=t -c user.email=t@x commit -qm i && $NV import g store >/dev/null && $NV checkout store HEAD w >/dev/null",
  );
  let (code, said) = code_of(&dir, "$NV verify store 2>&1");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("was removed"), "{said}");
}

/// A file of mode 100664, which Git once wrote and still reads as 100644, is not a change where
/// its file is not executable: `git status` of the same tree is clean, and a commit of another
/// file leaves it as it was (sixty-first round: every clone said `M f`, and the next commit
/// published a mode change nobody made). Made executable, it is one.
#[test]
fn a_file_of_mode_100664_is_unchanged_until_it_is_made_executable() {
  let dir = fresh("mode-100664");
  ok(
    &dir,
    "git init -q -b main g && cd g && A=$(echo a | git hash-object -w --stdin) && F=$(echo tgt | git hash-object -w --stdin) && T=$(perl -e 'print \"100644 a.txt\\0\", pack(\"H*\", $ARGV[0]), \"100664 f\\0\", pack(\"H*\", $ARGV[1])' $A $F | git hash-object -w -t tree --literally --stdin) && git update-ref refs/heads/main $(git -c user.name=t -c user.email=t@x commit-tree $T -m i) && cd .. && $NV import g store >/dev/null && $NV checkout store HEAD w >/dev/null",
  );
  let said = ok(&dir.join("w"), "$NV status . 2>&1; $NV git diff");
  assert!(!said.lines().any(|l| l.ends_with(" f") || l.contains("mode")), "{said}");
  let said = ok(
    &dir.join("w"),
    "echo edited > a.txt && $NV commit . 'edit a' >/dev/null && $NV git show --format= --name-only HEAD && $NV git ls-tree HEAD f",
  );
  assert_eq!(said.lines().next(), Some("a.txt"), "{said}");
  assert!(said.lines().last().is_some_and(|l| l.starts_with("100664 ")), "{said}");
  let said = ok(&dir.join("w"), "chmod +x f && $NV status . 2>&1");
  assert!(said.lines().any(|l| l.ends_with(" f")), "{said}");
}

#[test]
fn verify_beside_checkouts_takes_no_retired_tree_for_damage() {
  let dir = fresh("verify-beside-checkouts");
  ok(
    &dir,
    "git init -q -b main g && echo a > g/a && git -C g add -A && git -C g -c user.name=t -c user.email=t@x commit -qm i && $NV import g store >/dev/null && $NV checkout store HEAD w >/dev/null",
  );
  let state = |n: usize| id_of(&ok(&dir, &format!("echo {n} > w/top && $NV snapshot w")));
  let (a, b, c, d) = (state(1), state(2), state(3), state(4));
  ok(&dir, &format!("$NV checkout store {a} ca >/dev/null && $NV checkout store {b} cb >/dev/null"));
  // The checkouts of two other states retire both trees there were while `verify` reads one.
  let said = sh_with(
    &dir,
    &format!(
      "(NV_PAUSE_AT=copies-checking $NV verify store > verify.out 2>&1; echo \"exit $?\" >> verify.out) & sleep 0.5; \
       $NV checkout store {c} cc >/dev/null && $NV checkout store {d} cd >/dev/null; wait; cat verify.out"
    ),
    "",
  );
  assert!(text(&said).contains("exit 0"), "{}", text(&said));
  ok(&dir, "$NV verify store >/dev/null && cat ca/top cc/top cd/top");
}

/// Forty-eighth round: `nv verify` run while another workspace appended to the store found the
/// record being written cut short, and said the store was damaged. A record being appended is
/// whole once the segment is let go of, and is waited for.
#[test]
fn verify_waits_for_a_record_being_appended() {
  let dir = fresh("verify-appending");
  ok(
    &dir,
    "$NV git init -q -b main a && echo x > a/x && $NV snapshot a >/dev/null && cp -a a b && head -c 300000 /dev/urandom > b/r && $NV snapshot b >/dev/null",
  );
  let said = sh_with(
    &dir,
    // Perl for the lock and the size: macOS has neither `flock(1)` nor GNU `stat -c` (CI failed there).
    "seg=a/.nv/store/objects.seg; tail -c +$(( $(wc -c < $seg) + 1 )) b/.nv/store/objects.seg > rec \
     && perl -e 'use Fcntl qw(:flock); open(my $s, \">>\", $ARGV[0]) or die; flock($s, LOCK_EX) or die; open(my $r, \"<\", $ARGV[1]) or die; binmode $r; local $/; my $b = <$r>; syswrite($s, substr($b, 0, 20)); select(undef, undef, undef, 1); syswrite($s, substr($b, 20));' $seg rec & sleep 0.3; $NV verify a/.nv/store; echo \"exit $?\"; wait",
    "",
  );
  assert!(text(&said).contains("exit 0"), "{}", text(&said));
  ok(&dir, "$NV verify a/.nv/store >/dev/null");
}

#[test]
fn going_back_gives_files_the_line_endings_they_had() {
  // mizchi/newvcs#25: under `eol=crlf`, a file of LF lines, or of mixed ones, is recorded as Git
  // stores it; going back to it wrote what the rule makes of that, not what was there.
  let dir = fresh("line-endings");
  ok(
    &dir,
    "$NV git init -q -b main . && printf '*.txt eol=crlf\\n' > .gitattributes && printf 'one\\r\\ntwo\\r\\n' > a.txt && $NV git add -A && $NV git commit -q -m base",
  );
  ok(
    &dir,
    "printf 'lf one\\nlf two\\n' > a.txt && $NV mark . lf && printf 'mixed\\r\\nlf\\n' > a.txt && $NV mark . mixed && printf 'later\\r\\n' > a.txt",
  );
  ok(&dir, "$NV restore . lf");
  assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"lf one\nlf two\n");
  ok(&dir, "$NV restore . mixed");
  assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"mixed\r\nlf\n");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  // What is published is what Git stores, whatever the file's line endings.
  ok(&dir, "$NV restore . lf && $NV commit . lf");
  assert_eq!(sh_with(&dir, "$NV git show HEAD:a.txt", "").stdout, b"lf one\nlf two\n");
}

/// Under `eol=crlf` the lines a sync leaves in a file end in CR on disk. `nv commit` reads the file
/// where the index vouches for it, and took a marker's line for one with something after the
/// name: the file was committed with both versions in it (a reviewer of the pull request).
#[test]
fn a_marker_at_the_end_of_a_crlf_line_is_a_marker() {
  let dir = fresh("crlf-markers");
  ok(
    &dir,
    "$NV git init -q -b main . && printf '*.txt text eol=crlf\\n' > .gitattributes && printf 'one\\r\\n' > a.txt && $NV git add -A && $NV git commit -q -m base",
  );
  // Recorded, and a while ago: the index says the file is what was recorded, and it is read.
  ok(
    &dir,
    "printf '<<<<<<< yours\\r\\none\\r\\n=======\\r\\ntwo\\r\\n>>>>>>> theirs\\r\\n' > a.txt && $NV snapshot . >/dev/null && sleep 1.2 && $NV status . --unrecorded >/dev/null 2>&1",
  );
  for commit in ["$NV commit . both", "$NV git commit -qam both"] {
    let out = sh_with(&dir, commit, "");
    let said = String::from_utf8_lossy(&out.stderr);
    // No sync left it: refused for the markers, without saying a sync left them.
    assert!(!out.status.success() && said.contains("markers") && said.contains("a.txt"), "`{commit}` took the file: {said}");
  }
  // A line that goes on after the name is not one of a sync's.
  ok(&dir, "printf '<<<<<<< yours truly\\r\\n>>>>>>> theirs too\\r\\n' > a.txt && $NV commit . text");
}

/// Sixty-ninth round: a snapshot that ran out of room while it appended to the store (a full disk;
/// here a limit on the size of a file) left part of a record at the segment's end, and
/// `nv verify` called the store damaged until the next command that appended cut it. The command
/// whose append failed cuts back to the last whole record before it says so.
#[test]
fn an_append_that_ran_out_of_room_leaves_no_torn_end() {
  let dir = workspace("append-out-of-room");
  ok(&dir, "$NV snapshot . >/dev/null");
  let segment = std::fs::metadata(dir.join(".nv/store/objects.seg")).unwrap().len();
  let limit = segment / 1024 + 64;
  ok(&dir, "head -c 400000 /dev/urandom > big.bin");
  let (code, said) = code_of(&dir, &format!("trap '' XFSZ; ulimit -f {limit}; $NV snapshot ."));
  assert_ne!(code, 0, "{said}");
  let after = std::fs::metadata(dir.join(".nv/store/objects.seg")).unwrap().len();
  assert_eq!(after, segment, "the segment keeps part of a record: {said}");
  let (code, said) = code_of(&dir, "$NV verify .nv/store");
  assert_eq!(code, 0, "the store is called damaged: {said}");
  ok(&dir, "$NV snapshot . >/dev/null");
}

/// Sixty-ninth round: a restore that ran out of room while it wrote a file (a full disk; here a
/// limit on the size of a file) left its own part-written copies, in `.nv/writing` and in the
/// store's files. The next command set the first aside for good as what "may be what a writer put
/// there", and nothing ever removed the others.
#[test]
fn a_restore_that_ran_out_of_room_leaves_no_copy_of_its_own_behind() {
  let dir = workspace("restore-out-of-room");
  ok(&dir, "head -c 300000 /dev/zero > big && $NV mark . k >/dev/null && rm big && echo a2 > a.txt && $NV snapshot . >/dev/null");
  let (code, said) = code_of(&dir, "trap '' XFSZ; ulimit -f 200; $NV restore . k");
  assert_eq!(code, 1, "{said}");
  assert_eq!(
    ok(&dir, "find .nv/store/files .nv/writing -type f -name '*tmp*' 2>/dev/null; find .nv/writing -type f 2>/dev/null"),
    "",
    "{said}"
  );
  let (code, said) = code_of(&dir, "$NV restore . k");
  assert_eq!(code, 0, "{said}");
  assert!(!said.contains("stopped while it wrote") && !said.contains("aside"), "{said}");
  assert_eq!(ok(&dir, "wc -c < big").trim(), "300000");
}

/// A look in Git's terms sets the snapshots aside: the index is moved to the commit's entries
/// first, then the workspace. Killed between the two (or out of room for the workspace's file),
/// the workspace still stood on the snapshot and the index no longer knew the files only the
/// snapshot had: their going was never seen, and the next `nv commit` published a tree nobody had,
/// with a file that was gone and without one that was there (seventieth round).
#[test]
fn a_look_in_gits_terms_cut_short_leaves_the_next_commit_what_is_on_disk() {
  let dir = workspace("fold-cut-short");
  ok(&dir, "echo d > dfile && mkdir e && echo y > e/y && $NV git add -A && $NV git commit -q -m second");
  ok(&dir, "rm -r e && rm dfile && mkdir dfile && echo in > dfile/in && ln -s a.txt ln && $NV mark . m1 >/dev/null");
  ok(&dir, "rm -r dfile && echo d2 > dfile && mkdir e && echo y > e/y && rm ln");
  let _ = code_of(&dir, "NV_DIE_AT=move-head-index-saved $NV git status");
  let said = ok(&dir, "$NV commit . after 2>&1; $NV git show --stat --format=%s HEAD");
  assert!(!said.contains("ln") && !said.contains("e/y"), "the commit is not what is on disk: {said}");
  assert!(said.contains("dfile"), "{said}");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "", "the files are not what was committed");
}

/// An append that runs out of room cuts what it wrote, while it still holds the segment. Not the
/// records it wrote whole: a workspace that opened the store meanwhile took them in, holds its
/// own objects as already there, and appends after where it thinks the end is (seventieth round:
/// two workspaces on one store and a disk filling left runs of zeros inside the segment, and a
/// snapshot naming an object that was gone).
#[test]
fn a_failed_append_does_not_cut_what_another_workspace_took_in() {
  let dir = workspace("append-cut-taken-in");
  if !file_size_limit_binds(&dir) {
    return;
  }
  let b = fresh("append-cut-taken-in-b");
  std::fs::remove_dir(&b).unwrap();
  let bs = b.display().to_string();
  ok(&dir, &format!("$NV checkout .nv/store main {bs} >/dev/null"));
  // A file whose record (a 42-byte head and its bytes, stored as they are) ends the segment on a
  // block, where the file size limit stops it: the record of the snapshot after it is cut short.
  let size: u64 = ok(&dir, "wc -c < .nv/store/objects.seg").trim().parse().unwrap();
  let blocks = (size + 42 + 4000).div_ceil(1024);
  ok(&dir, &format!("head -c {} /dev/urandom > {bs}.shared", blocks * 1024 - size - 42));
  // What the append runs under, said where it does not run out of room (macOS CI, where it never
  // has: TODO.md): the limit the shell has, the segment before and after, and whether the limit
  // stops a shell's write of a little more than it, and two appends (the segment is opened to
  // append) that together are more than it and each less.
  let over = blocks * 1024 + 1024;
  let half = over / 2;
  let probe = format!(
    "echo limit \\$(ulimit -f) segment \\$(wc -c < .nv/store/objects.seg) shared \\$(wc -c < shared) > {bs}.why; \
     head -c {over} /dev/zero 2>/dev/null > {bs}.probe; echo probe \\$(wc -c < {bs}.probe) of {over} >> {bs}.why; rm -f {bs}.probe; \
     head -c {half} /dev/zero 2>/dev/null >> {bs}.probe; head -c {half} /dev/zero 2>/dev/null >> {bs}.probe; \
     echo appended \\$(wc -c < {bs}.probe) of {over} >> {bs}.why; rm -f {bs}.probe;"
  );
  // `ulimit -f` of bash, in blocks of 1024 bytes.
  ok(
    &dir,
    &format!(
      "cp {bs}.shared shared && ( (bash -c \"trap '' XFSZ; ulimit -f {blocks}; {probe} NV_PAUSE_AT=segment-write-failed $NV snapshot .; echo exit \\$? segment \\$(wc -c < .nv/store/objects.seg) >> {bs}.why\" > {bs}.a 2>&1; echo end >> {bs}.a) </dev/null >/dev/null 2>&1 & ) && sleep 1 && cp {bs}.shared {bs}/shared"
    ),
  );
  let (_, taken) = code_of(&b, "$NV snapshot . 2>&1");
  let said = ok(&dir, &format!("while ! grep -q '^end$' {bs}.a; do sleep 1; done; cat {bs}.a"));
  if !said.contains("cannot write the segment") {
    let (_, why) = code_of(&dir, &format!("cat {bs}.why; ls -la .nv .nv/store; $NV watch . --status 2>&1; $NV verify .nv/store 2>&1"));
    panic!("the append did not run out of room ({size} bytes before, a limit of {blocks} blocks): {said}\n{why}");
  }
  let (code, verified) = code_of(&dir, "$NV verify .nv/store");
  assert_eq!(code, 0, "{said}\n{taken}\n{verified}");
  let state = id_of(&taken);
  let (code, restored) = code_of(&b, &format!("rm shared && $NV restore . {state} 2>&1 && cmp shared {bs}.shared"));
  assert_eq!(code, 0, "what the snapshot names is not in the store: {restored}");
}

/// A small file system mounted at a directory: a disk image on macOS, a tmpfs elsewhere. Let go
/// of, and its image removed, when the test ends, however it ends.
struct Mounted {
  at: PathBuf,
  image: Option<PathBuf>,
}

impl Drop for Mounted {
  fn drop(&mut self) {
    match &self.image {
      Some(image) => {
        let _ = Command::new("hdiutil").args(["detach", "-quiet", "-force"]).arg(&self.at).status();
        let _ = std::fs::remove_file(image);
      }
      None => {
        let _ = Command::new("umount").arg(&self.at).stderr(Stdio::null()).status();
      }
    }
  }
}

/// The test above where a disk does fill: on macOS, where the file size limit does not stop an
/// append and that test is left out, and wherever a tmpfs can be mounted (as root on Linux). The
/// store is on a small file system, filled but for room for the file's record and part of the one
/// after it, and left full until the snapshot has ended: given room, the snapshot writes what is
/// waiting again on its way out, and puts back what it cut. On macOS HFS+, which writes what fits
/// of a write (macOS CI: with 49,152 bytes free, a write of 200,000 to a file of 1,000 wrote
/// 3,096 and then 49,152); APFS refused a write of what it said was free less 50,000 bytes, and
/// wrote nothing of it.
#[test]
fn a_failed_append_on_a_full_disk_does_not_cut_what_another_workspace_took_in() {
  let image = Path::new("/usr/bin/hdiutil").exists().then(|| Path::new(env!("CARGO_TARGET_TMPDIR")).join("agent-append-full-taken-in.dmg"));
  let mounted =
    || Mounted { at: Path::new(env!("CARGO_TARGET_TMPDIR")).join("agent-append-full-taken-in/.nv/store"), image: image.clone() };
  // One left mounted by a run that was killed.
  drop(mounted());
  let dir = workspace("append-full-taken-in");
  let d = dir.display().to_string();
  let mount = match &image {
    Some(_) => format!(
      "hdiutil create -quiet -size 8m -fs HFS+ -volname nvfull {d}.dmg && hdiutil attach -quiet -nobrowse -mountpoint .nv/store {d}.dmg"
    ),
    None => "mount -t tmpfs -o size=8m nvfull .nv/store".to_string(),
  };
  let (code, said) = code_of(&dir, &format!("rm -rf {d}.dmg {d}.was && mv .nv/store {d}.was && mkdir .nv/store && {mount}"));
  if code != 0 {
    eprintln!("no small file system can be mounted here: left out ({said})");
    return;
  }
  let _mounted = mounted();
  ok(&dir, &format!("cp -Rp {d}.was/. .nv/store/ && rm -rf {d}.was"));
  let b = fresh("append-full-taken-in-b");
  std::fs::remove_dir(&b).unwrap();
  let bs = b.display().to_string();
  ok(&dir, &format!("$NV checkout .nv/store main {bs} >/dev/null && $NV snapshot . >/dev/null"));
  // The file both have is stored first (in the order of the paths), and then one too large for
  // the room left: the append stops inside the second.
  let size: u64 = ok(&dir, "wc -c < .nv/store/objects.seg").trim().parse().unwrap();
  let shared_ends = size + 42 + 3000;
  ok(&dir, &format!("head -c 3000 /dev/urandom > {bs}.shared && cp {bs}.shared shared && head -c 600000 /dev/urandom > zbig"));
  let free: u64 = ok(&dir, "df -k .nv/store | awk 'NR==2 {print $4}'").trim().parse::<u64>().unwrap() * 1024;
  ok(&dir, &format!("head -c {} /dev/zero > .nv/store/fill", free - 3000 - 150_000));
  // The other workspace opens the store once the file's record is whole in it, while the
  // snapshot is still writing or paused after its write failed, and not after a fixed time: a
  // slow snapshot would not have written yet. Twenty seconds at most; a disk that took too little
  // never has it whole, and that is said below.
  ok(
    &dir,
    &format!(
      "( (NV_PAUSE_AT=segment-write-failed $NV snapshot . > {bs}.a 2>&1; echo end >> {bs}.a) </dev/null >/dev/null 2>&1 & ) && \
       i=0; while [ $(wc -c < .nv/store/objects.seg) -lt {shared_ends} ] && [ $i -lt 200 ]; do sleep 0.1; i=$((i+1)); done; \
       wc -c < .nv/store/objects.seg > {bs}.during && cp {bs}.shared {bs}/shared"
    ),
  );
  let (_, taken) = code_of(&b, "$NV snapshot . 2>&1");
  let said = ok(&dir, &format!("while ! grep -q '^end$' {bs}.a; do sleep 1; done; rm .nv/store/fill; cat {bs}.a"));
  let during: u64 = ok(&dir, &format!("cat {bs}.during")).trim().parse().unwrap();
  let why = format!("{size} bytes before, {free} free, {during} while it failed");
  assert!(said.contains("cannot write the segment"), "the append did not run out of room ({why}): {said}");
  assert!(during >= shared_ends, "the disk took too little of the append to have the file whole ({why}): {said}");
  let (code, verified) = code_of(&dir, "$NV verify .nv/store");
  assert_eq!(code, 0, "{said}\n{taken}\n{verified}");
  let state = id_of(&taken);
  let (code, restored) = code_of(&b, &format!("rm shared && $NV restore . {state} 2>&1 && cmp shared {bs}.shared"));
  assert_eq!(code, 0, "what the snapshot names is not in the store ({why}): {restored}");
}

/// A wait for the conditions to settle that cannot have the runners' lock at all (a full disk,
/// a file where its directory goes) says so at once. It took that for a runner at work and
/// asked again every 50 ms until the command's limit, saying nothing (seventieth round).
#[test]
fn a_wait_that_cannot_have_the_runners_lock_says_so() {
  let dir = workspace("runner-lock-unmade");
  ok(&dir, "printf '[checks.unit]\\nrun = \"true\"\\n' > nv.toml && $NV git add nv.toml && $NV git commit -qm checks");
  ok(&dir, "rm -rf .nv/checks && echo not-a-directory > .nv/checks && echo more >> a.txt");
  let started = std::time::Instant::now();
  let (code, said) = code_of(&dir, "NV_TIMEOUT=60 $NV publish . --message pub 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(started.elapsed() < std::time::Duration::from_secs(20), "the wait went on: {said}");
  assert!(said.contains(".nv/checks"), "{said}");
}

/// What a command found and could not write is not an answer given. A write that failed was
/// not looked at once what is said went through one place: a listing sent to a disk that was
/// full ended as if it had been written, where it had ended in a panic before (a reviewer of
/// the pull request). It ends as a failure that says so, with 128 where Git would.
#[test]
fn what_could_not_be_written_is_a_failure_that_says_so() {
  let dir = workspace("not-written");
  ok(
    &dir,
    "i=0; while [ $i -lt 30 ]; do i=$((i+1)); echo $i >> a.txt; $NV git commit -qam \"commit number $i of thirty, with a line to say so\"; done",
  );
  // A file that may be no longer than a block: what is past it is refused, and the signal that
  // comes with the refusal is one the command was started not to hear.
  let (code, said) = code_of(&dir, "trap '' XFSZ; ulimit -f 1; $NV git log > ../agent-not-written.out");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("nv: ") && said.contains("not written"), "{said}");
  // And where the system has a device that is always full.
  if Path::new("/dev/full").exists() {
    ok(&dir, "echo more >> b.txt");
    for (looking, failed) in [
      ("git status --short", 128),
      ("git show HEAD:a.txt", 128),
      ("git rev-parse HEAD", 128),
      ("git ls-tree HEAD", 128),
      ("status .", 2),
      ("since . base", 2),
      ("log .", 2),
    ] {
      let (code, said) = code_of(&dir, &format!("$NV {looking} > /dev/full"));
      assert_eq!(code, failed, "`nv {looking}`: {said}");
      assert!(said.contains("not written"), "`nv {looking}`: {said}");
    }
  }
}

/// A command that only looks keeps what it found until it has let go of the workspace. Stopped
/// at its time limit before that, it wrote none of it and said only that what it had done was
/// kept (a reviewer of the pull request). It says that what it found was not written.
#[test]
fn a_looking_command_stopped_at_its_limit_says_its_answer_was_not_written() {
  let dir = workspace("limit-not-written");
  // One that has nothing to say has nothing to say of it.
  let out = sh_with(&dir, "NV_PAUSE_AT=found NV_TIMEOUT=1 $NV since . base", "");
  let said = String::from_utf8_lossy(&out.stderr);
  assert_eq!(out.status.code(), Some(124), "{said}");
  assert!(!said.contains("not written"), "{said}");
  let out = sh_with(&dir, "echo more >> b.txt && NV_PAUSE_AT=found NV_TIMEOUT=1 $NV status . --unrecorded", "");
  let said = String::from_utf8_lossy(&out.stderr);
  assert_eq!(out.status.code(), Some(124), "{said}");
  assert!(out.stdout.is_empty() && said.contains("found was not written"), "{said}");
}

/// Bytes cut from the end of a file, as a disk that filled or a copy cut short leaves it.
fn cut(file: &Path, to: u64) {
  std::fs::OpenOptions::new().write(true).open(file).unwrap().set_len(to).unwrap();
}

#[test]
fn a_copy_of_the_store_takes_what_was_appended_and_gives_back_what_was_cut() {
  // mizchi/newvcs#26: the store is one segment, and bytes cut from its end take the last commits.
  let dir = workspace("store-copy");
  let copy = dir.with_extension("copy");
  let _ = std::fs::remove_dir_all(&copy);
  let to = copy.display();
  ok(&dir, &format!("$NV mirror .nv/store {to}"));
  let first = std::fs::metadata(copy.join("objects.seg")).unwrap().len();
  assert_eq!(first, std::fs::metadata(dir.join(".nv/store/objects.seg")).unwrap().len());
  // Again with nothing new: nothing is copied.
  assert!(ok(&dir, &format!("$NV mirror .nv/store {to}")).contains("copied 0 bytes"));
  ok(&dir, "echo a2 > a.txt && $NV git commit -qam two && $NV git branch side && echo a3 > a.txt && $NV git commit -qam three");
  let said = ok(&dir, &format!("$NV mirror .nv/store {to}"));
  let whole = std::fs::metadata(dir.join(".nv/store/objects.seg")).unwrap().len();
  assert!(said.contains(&format!("copied {} bytes", whole - first)), "{said}");
  assert_eq!(std::fs::metadata(copy.join("objects.seg")).unwrap().len(), whole);
  let log = ok(&dir, "$NV git log --format='%H %s' main && $NV git log --format='%H %s' side");
  // Bytes cut from the end of the store, the last of them half a record: the last commits are gone.
  cut(&dir.join(".nv/store/objects.seg"), first + (whole - first) / 3);
  let (code, _) = code_of(&dir, "$NV verify .nv/store");
  assert_ne!(code, 0);
  // A copy is never made shorter, or of something else.
  let (code, said) = code_of(&dir, &format!("$NV mirror .nv/store {to}"));
  assert!(code != 0 && said.contains("nv recover"), "{said}");
  assert_eq!(std::fs::metadata(copy.join("objects.seg")).unwrap().len(), whole);
  let other = fresh("store-copy-other");
  ok(&other, "$NV git init -q -b main . && echo other > o.txt && $NV git add -A && $NV git commit -q -m other");
  let (code, said) = code_of(&other, &format!("$NV mirror .nv/store {to}"));
  assert!(code != 0 && said.contains("not a copy of"), "{said}");
  let (code, said) = code_of(&dir, &format!("mkdir -p {to}.junk && echo x > {to}.junk/x && $NV mirror .nv/store {to}.junk"));
  assert!(code != 0 && said.contains("not a copy of"), "{said}");
  // Given back from the copy: every commit, with its Git id, and the branches that name them.
  let said = ok(&dir, &format!("$NV recover .nv/store {to}"));
  assert!(said.contains("recovered"), "{said}");
  ok(&dir, "$NV verify .nv/store");
  assert_eq!(ok(&dir, "$NV git log --format='%H %s' main && $NV git log --format='%H %s' side"), log);
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  // And copied on from there as before.
  ok(&dir, &format!("echo a4 > a.txt && $NV git commit -qam four && $NV mirror .nv/store {to}"));
  ok(&dir, &format!("$NV verify {to}"));
  // Cut again, and written to after the cut: the store is no longer what the copy begins with.
  // What it lost is put back object by object; a copy of it is then made afresh.
  let log = ok(&dir, "$NV git log --format='%H %s' main && $NV git log --format='%H %s' side");
  let whole = std::fs::metadata(dir.join(".nv/store/objects.seg")).unwrap().len();
  cut(&dir.join(".nv/store/objects.seg"), whole - 200);
  ok(
    &dir,
    "git init -q -b main ../store-copy-git && cd ../store-copy-git && echo g > g && git add g && git commit -qm g && $NV import . ../agent-store-copy/.nv/store >/dev/null",
  );
  let said = ok(&dir, &format!("$NV recover .nv/store {to}"));
  assert!(said.contains("recovered"), "{said}");
  ok(&dir, "$NV verify .nv/store");
  assert_eq!(ok(&dir, "$NV git log --format='%H %s' main && $NV git log --format='%H %s' side"), log);
  let (code, said) = code_of(&dir, &format!("$NV mirror .nv/store {to}"));
  assert!(code != 0 && said.contains("not a copy of"), "{said}");
  ok(&dir, &format!("$NV mirror .nv/store {to}.again && $NV verify {to}.again"));
  let _ = std::fs::remove_dir_all(copy.with_extension("copy.again"));
  let _ = std::fs::remove_dir_all(dir.with_file_name("store-copy-git"));
  let _ = std::fs::remove_dir_all(&copy);
  let _ = std::fs::remove_dir_all(copy.with_extension("copy.junk"));
}

#[test]
fn files_written_outside_a_view_are_pointed_out() {
  let dir = fresh("outside-view");
  ok(
    &dir,
    "git init -q -b main repo && cd repo && mkdir -p pkg/core pkg/ui docs && echo a > pkg/core/a.ts && echo b > pkg/ui/b.ts && echo g > docs/g.md && echo r > README.md && git add -A && git commit -q -m first",
  );
  ok(&dir, "$NV import repo store >/dev/null && $NV checkout store $(git -C repo rev-parse HEAD) ws pkg/core >/dev/null");
  // Inside the view nothing is said. Outside it, each thing written is named once, at the top of what is new.
  let quiet = sh_with(&dir, "echo a2 > ws/pkg/core/a.ts && $NV status ws --unrecorded", "");
  assert!(!text(&quiet).contains("outside"), "{}", text(&quiet));
  ok(&dir, "mkdir -p ws/docs/deep ws/pkg/ui && echo x > ws/docs/deep/g.md && echo y > ws/README.md && echo z > ws/pkg/ui/b.ts");
  for command in ["$NV status ws --unrecorded", "$NV snapshot ws", "$NV commit ws 'inside only'"] {
    let said = text(&sh_with(&dir, command, ""));
    assert!(said.contains("not recorded: README.md, docs/, pkg/ui/") && said.contains("the view is pkg/core"), "`{command}`: {said}");
  }
  // And `nv git status`, which said the tree was clean (twenty-seventh round).
  let said = text(&sh_with(&dir, "cd ws && $NV git status --short", ""));
  assert!(said.contains("not recorded: README.md, docs/, pkg/ui/"), "{said}");
}

#[test]
fn a_command_given_wrongly_says_what_was_wrong_and_does_nothing() {
  let dir = workspace("usage");
  ok(&dir, "echo a2 > a.txt");
  // A misspelt option is not silently the slow way of doing the same thing.
  for (command, complaint) in [
    ("$NV snapshot . --recoded", "unknown option `--recoded` (it takes --recorded, --tracked)"),
    ("$NV commit .", "a commit needs a message"),
    ("$NV commit . ''", "a message that says something"),
    ("$NV log . extra", "too many arguments"),
    ("$NV frobnicate", "is not a command"),
    ("$NV restore . ab", "too short"),
    ("$NV hook", "nv hook claude"),
  ] {
    let out = sh_with(&dir, command, "");
    assert_eq!(out.status.code(), Some(2), "`{command}`: {}", text(&out));
    assert!(text(&out).contains(complaint), "`{command}`: {}", text(&out));
    assert!(text(&out).lines().count() < 8, "`{command}` printed the whole usage: {}", text(&out));
  }
  assert_eq!(ok(&dir, "$NV log . | grep -c snapshot || true"), "0", "none of those recorded anything");
  // Help and version are answers, not errors.
  assert!(ok(&dir, "$NV --version").starts_with("nv "));
  // `nv help` is what a writer reads first, and every turn after carries it: the everyday
  // commands, in a few lines, and where the rest is (`eval/agent-bench`: 8 KB, read by every
  // writer, was most of what nv's writers read beyond Git's).
  let short = ok(&dir, "$NV help");
  assert!(short.len() < 2000, "{} bytes", short.len());
  for command in ["nv commit <dir>", "nv push <dir>", "nv sync <dir>", "nv pending <dir>", "nv restore <dir>", "nv help all"] {
    assert!(short.contains(command), "{command}: {short}");
  }
  assert_eq!(ok(&dir, "$NV --help"), short);
  assert!(ok(&dir, "$NV help all").contains("nv snapshot <dir> [--recorded | --tracked]"));
  assert_eq!(ok(&dir, "$NV snapshot --help | head -1"), "nv snapshot <dir> [--recorded | --tracked]");
  assert_eq!(ok(&dir, "$NV help snapshot | head -1"), "nv snapshot <dir> [--recorded | --tracked]");
  // States counted back reach behind the first one recorded here, to the commit the work began on.
  ok(&dir, "$NV snapshot . >/dev/null && echo a3 > a.txt && $NV snapshot . >/dev/null && $NV restore . '~1' >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt"), "a2");
  ok(&dir, "$NV restore . '~2' >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt"), "a1");
  assert!(!sh_with(&dir, "$NV restore . '~40'", "").status.success());
  // A count is written as digits alone (sixty-seventh round: `~+1` and `~01` were taken as `~1`).
  for spec in ["~+1", "~01", "~ 1", "~1 "] {
    let out = sh_with(&dir, &format!("$NV restore . '{spec}'"), "");
    assert!(!out.status.success(), "{spec}");
    assert_eq!(ok(&dir, "cat a.txt"), "a1", "{spec}");
  }
  // After `--`, a message may begin with `-` (mizchi/newvcs#14).
  ok(&dir, "echo a4 > a.txt && $NV commit . -- -x >/dev/null");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "-x");
}

/// Seventy-fourth round: `nv publish <dir> extra` printed the whole usage without naming what
/// was wrong, and `nv publish <dir> --message` with no line made `.nv/checks` and its runner's
/// lock first. A command given wrongly says which, and creates nothing.
#[test]
fn a_publish_given_wrongly_names_what_and_creates_nothing() {
  let dir = workspace("publish-usage");
  ok(&dir, "echo a2 > a.txt");
  let listed = |dir: &std::path::Path| ok(dir, "find .nv | sort");
  let before = listed(&dir);
  for (command, complaint) in
    [("$NV publish . extra", "`extra` is an argument too many"), ("$NV publish . --message", "takes the line to give the last commit")]
  {
    let out = sh_with(&dir, command, "");
    assert_eq!(out.status.code(), Some(2), "`{command}`: {}", text(&out));
    assert!(text(&out).contains(complaint), "`{command}`: {}", text(&out));
    assert!(text(&out).lines().count() < 8, "`{command}` printed the whole usage: {}", text(&out));
    assert_eq!(listed(&dir), before, "`{command}` created something");
  }
}

#[test]
fn a_name_that_differs_only_in_case_or_in_how_its_letters_are_built_is_the_same_file() {
  let dir = workspace("names");
  if !dir.join(".NV").exists() {
    eprintln!("this file system tells names apart by case: nothing to check");
    return;
  }
  ok(&dir, "$NV mark . h >/dev/null && mv a.txt A.TXT");
  // The file system says it is the same file, and so does Git on such a file system: nothing changed.
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null; $NV since . h"), "");
  ok(&dir, "echo changed > A.TXT");
  assert_eq!(
    ok(&dir, "$NV status . --unrecorded 2>/dev/null; $NV record . A.TXT && $NV snapshot . --recorded >/dev/null && $NV since . h"),
    "M a.txt\nM a.txt"
  );
  // Going back writes the file; it does not write it and then remove it under its other name.
  ok(&dir, "$NV restore . h >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt; ls | wc -l | tr -d ' '"), "a1\n3");
  // A name the file system hands back with its accents apart is the name Git has with them joined.
  let apart = "cafe\u{301}.txt";
  let joined = "caf\u{e9}.txt";
  ok(&dir, &format!("echo one > '{apart}' && $NV commit . 'an accent' >/dev/null && $NV status . --unrecorded 2>/dev/null"));
  assert_eq!(
    ok(&dir, "$NV git ls-tree --name-only HEAD | grep caf | od -c | head -1 | grep -c '314 201' || true"),
    "0",
    "stored as the joined name"
  );
  ok(&dir, &format!("echo two > '{joined}'"));
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null | wc -l").trim(), "1", "one file, changed: not one changed and one new");
}

#[test]
fn going_back_is_refused_whole_where_a_file_could_not_be_removed() {
  let dir = workspace("stuck");
  ok(&dir, "$NV mark . g >/dev/null && mkdir ro && echo c > ro/x.txt && echo a2 > a.txt && $NV mark . h >/dev/null && chmod 555 ro");
  let out = sh_with(&dir, "$NV restore . g", "");
  ok(&dir, "chmod 755 ro");
  // A directory nothing can be removed from is found before anything is written: named, and nothing done.
  assert!(!out.status.success() && text(&out).contains("ro"), "{}", text(&out));
  // Said as what it is: a directory nothing may be removed from, not a file nv did not record
  // (sixty-eighth round).
  assert!(text(&out).contains("may not be written in") && !text(&out).contains("not recorded"), "{}", text(&out));
  assert_eq!(ok(&dir, "cat a.txt; $NV status . --unrecorded 2>/dev/null"), "a2");
  ok(&dir, "$NV restore . g >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt; ls"), "a1\na.txt\nb.txt\nd");
}

#[test]
fn a_commit_with_no_git_beside_it_is_signed_as_git_would_sign_it() {
  let dir = workspace("signed");
  // The environment first, author and committer each; a time given is the time.
  ok(
    &dir,
    "echo a2 > a.txt && GIT_COMMITTER_NAME=Com GIT_COMMITTER_EMAIL=com@example.com GIT_AUTHOR_DATE='1700000000 +0900' $NV commit . one >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV git log -1 --format='%an <%ae> %at | %cn <%ce>'"), "A <a@example.com> 1700000000 | Com <com@example.com>");
  // Then what the workspace was told, then what the user's Git configuration says.
  ok(&dir, "printf '[user]\\n\\tname = Global\\n\\temail = global@example.com\\n' > ../agent-signed-gitconfig");
  let bare = "env -u GIT_AUTHOR_NAME -u GIT_AUTHOR_EMAIL -u GIT_COMMITTER_NAME -u GIT_COMMITTER_EMAIL GIT_CONFIG_GLOBAL=$PWD/../agent-signed-gitconfig";
  ok(&dir, &format!("echo a3 > a.txt && {bare} $NV commit . two >/dev/null"));
  assert_eq!(ok(&dir, "$NV git log -1 --format='%an <%ae> | %cn'"), "Global <global@example.com> | Global");
  ok(
    &dir,
    &format!(
      "$NV git config user.name Own && $NV git config user.email own@example.com && echo a4 > a.txt && {bare} $NV commit . three >/dev/null"
    ),
  );
  assert_eq!(ok(&dir, "$NV git log -1 --format='%an <%ae>'"), "Own <own@example.com>");
  // A date as most tools write it is read; one that cannot be read is said to be so, and nobody is nobody.
  ok(&dir, "echo a5 > a.txt && GIT_AUTHOR_DATE=2020-01-02T03:04:05+09:00 $NV commit . four >/dev/null");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%at"), "1577901845");
  for (setting, complaint) in [
    ("GIT_AUTHOR_DATE=yesterday", "is not a date nv reads"),
    ("HOME=/nonexistent GIT_CONFIG_GLOBAL=/dev/null", "nobody to sign the commit as"),
  ] {
    let unset = "env -u GIT_AUTHOR_NAME -u GIT_AUTHOR_EMAIL -u GIT_COMMITTER_NAME -u GIT_COMMITTER_EMAIL";
    let command = if setting.starts_with("HOME") {
      format!("rm .nv/git-config; echo a6 > a.txt && {unset} {setting} $NV commit . five")
    } else {
      format!("echo a6 > a.txt && {setting} $NV commit . five")
    };
    let out = sh_with(&dir, &command, "");
    assert!(!out.status.success() && text(&out).contains(complaint), "{setting}: {}", text(&out));
  }
  ok(&dir, "$NV git config user.name Own && $NV git config user.email own@example.com");
  // nv's own `git commit` looks in the same places.
  ok(&dir, &format!("rm .nv/git-config && {bare} $NV git commit -q -am 'by the user of the machine'"));
  assert_eq!(ok(&dir, "$NV git log -1 --format='%an <%ae>'"), "Global <global@example.com>");
  ok(&dir, "echo a7 > a.txt && $NV commit . six >/dev/null");
  // The time is said in the zone the machine is in.
  let zone = ok(&dir, "date +%z");
  assert!(ok(&dir, "$NV git cat-file -p HEAD | grep '^committer'").ends_with(&zone), "{zone}");
  let _ = std::fs::remove_file(dir.join("../agent-signed-gitconfig"));
}

#[test]
fn smaller_things_a_reviewer_tripped_on() {
  let dir = workspace("smaller");
  // From a directory inside the workspace, with paths told from there.
  ok(&dir, "echo x2 > d/x.txt && cd d && $NV record . x.txt && $NV snapshot . --recorded >/dev/null && $NV since . base");
  assert_eq!(ok(&dir, "cd d && $NV since . base"), "M d/x.txt");
  // A path with a newline in it is printed so that a line is still a path.
  ok(&dir, "printf 'odd' > \"$(printf 'two\\nlines.txt')\"");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "A \"two\\nlines.txt\"");
  ok(&dir, "rm two*");
  // A fork goes beside the workspace; a server is a URL with an owner and a repository in it.
  for (command, complaint) in [
    ("$NV fork . ./inside", "a fork goes beside"),
    ("$NV remote . notaurl main", "http://host/<owner>/<repo>"),
    ("$NV remote . http://localhost:1/only-one main", "http://host/<owner>/<repo>"),
    ("$NV help frobnicate", "is not a command"),
    ("$NV mark . before-sync", "cannot be a name"),
    // Eighty-fourth round: refused in words that say why.
    ("$NV mark . ..", "may not begin with `.`"),
    ("$NV mark . .", "may not begin with `.`"),
    ("$NV record . .", "names the whole workspace"),
  ] {
    let out = sh_with(&dir, command, "");
    assert!(!out.status.success() && text(&out).contains(complaint), "`{command}`: {}", text(&out));
  }
  assert!(!dir.join("inside").exists());
  assert_eq!(ok(&dir, "$NV help hook | head -1"), "nv hook claude");
  // A name given again moves, and says from where.
  ok(&dir, "$NV mark . spot >/dev/null && echo a9 > a.txt");
  assert!(ok(&dir, "$NV mark . spot").contains("(it was "));
  // What was imported can be checked out by the name it was imported by.
  ok(&dir, "git init -q -b main ../agent-smaller-git && cd ../agent-smaller-git && echo g > g.txt && git add -A && git commit -q -m g");
  ok(
    &dir,
    "$NV import ../agent-smaller-git ../agent-smaller-store >/dev/null && $NV checkout ../agent-smaller-store HEAD ../agent-smaller-ws >/dev/null && cat ../agent-smaller-ws/g.txt",
  );
  for left in ["agent-smaller-git", "agent-smaller-store", "agent-smaller-ws"] {
    let _ = std::fs::remove_dir_all(dir.join("..").join(left));
  }
}

#[test]
fn an_edit_that_keeps_a_files_size_and_time_is_still_an_edit() {
  let dir = workspace("same-size");
  ok(&dir, "printf 'v1 config\\n' > a.txt && $NV mark . start >/dev/null && printf 'v2 config\\n' > a.txt && $NV mark . mid >/dev/null");
  // Long enough ago that the file's time is trusted, then: other bytes, the same length, the same time.
  ok(
    &dir,
    "sleep 1.2 && $NV snapshot . >/dev/null; cp -p a.txt ../agent-same-size-keep && printf 'v3 CONFIG\\n' > a.txt && touch -r ../agent-same-size-keep a.txt && rm ../agent-same-size-keep",
  );
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null; $NV since . mid"), "M a.txt\nM a.txt");
  // Reported or not, walked or not, it is seen; and going back keeps it.
  assert_eq!(ok(&dir, "$NV record . a.txt && $NV since . mid --recorded"), "M a.txt");
  let said = ok(&dir, "$NV restore . start");
  assert!(said.contains("what was on disk is kept as"), "{said}");
  assert_eq!(ok(&dir, "cat a.txt && $NV restore . '~0' >/dev/null && cat a.txt"), "v1 config\nv3 CONFIG");
  // Written in place, the file itself the same one: still seen.
  ok(
    &dir,
    "sleep 1.2 && $NV snapshot . >/dev/null; cp -p a.txt ../agent-same-size-keep && printf 'v4 config\\n' | dd of=a.txt conv=notrunc 2>/dev/null && touch -r ../agent-same-size-keep a.txt && rm ../agent-same-size-keep",
  );
  assert_eq!(ok(&dir, "$NV snapshot . --tracked >/dev/null && $NV git show HEAD:a.txt; $NV since . mid"), "a1\nM a.txt");
  // A fork does not have every file read again for it, and an edit made in it afterwards, with
  // the size and the time put back, is an edit: the index it came with is about other files.
  ok(
    &dir,
    "$NV commit . settled >/dev/null && sleep 1.2 && $NV status . --unrecorded >/dev/null 2>&1 && $NV fork . ../agent-same-size-fork >/dev/null",
  );
  let fork = dir.join("../agent-same-size-fork");
  let looked = ok(&fork, "$NV status . --unrecorded 2>&1 | grep '^looked at'");
  assert!(looked.contains("read 0"), "{looked}");
  for copy in ["agent-same-size-fork", "agent-same-size-copy"] {
    if copy.ends_with("copy") {
      // A clone where the file system makes one (`-c` is macOS's), a copy keeping the times elsewhere.
      ok(&dir, "cp -c -R -p . ../agent-same-size-copy 2>/dev/null || cp -R -p . ../agent-same-size-copy");
    }
    let at = dir.join("..").join(copy);
    ok(
      &at,
      "cp -p a.txt ../agent-same-size-keep && printf 'V5 CONFIG\\n' > a.txt && touch -r ../agent-same-size-keep a.txt && rm ../agent-same-size-keep",
    );
    assert_eq!(ok(&at, "$NV status . --unrecorded 2>/dev/null"), "M a.txt", "in {copy}");
    let said = ok(&at, "$NV restore . start");
    assert!(said.contains("what was on disk is kept as"), "in {copy}: {said}");
    assert_eq!(ok(&at, "$NV restore . '~0' >/dev/null && cat a.txt"), "V5 CONFIG", "in {copy}");
    let _ = std::fs::remove_dir_all(&at);
  }
}

#[test]
fn nothing_is_recorded_over_a_sync_that_was_cut_short() {
  let dir = workspace("cut-sync");
  // As a kill leaves it: the note that files of the ref were being written here.
  ok(&dir, "echo half > a.txt && printf '%064d 3\\n' 0 > .nv/arriving");
  for command in ["$NV snapshot .", "$NV mark . m", "$NV commit . c", "$NV restore . base"] {
    let out = sh_with(&dir, command, "");
    assert!(!out.status.success() && text(&out).contains("nv sync"), "`{command}`: {}", text(&out));
  }
  // Looking is still looking, and the hook neither fails nor records.
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "M a.txt");
  assert_eq!(ok(&dir, "$NV log . | grep -c snapshot || true"), "0");
}

#[test]
fn what_a_reviewer_broke_in_a_fourth_round_stays_fixed() {
  let dir = workspace("fourth");
  // A directory of files nv does not track, where a file has to go: refused, and the files stay.
  ok(
    &dir,
    "echo '*.log' > .gitignore && echo o > out && $NV mark . with-out >/dev/null && rm out && mkdir out && echo precious > out/build.log",
  );
  let (code, said) = code_of(&dir, "$NV restore . with-out 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("out/build.log"), "{said}");
  assert_eq!(ok(&dir, "cat out/build.log"), "precious");
  ok(&dir, "rm -r out && $NV restore . with-out >/dev/null && cat out");
  // A pipe in the tree is not a file: nothing waits on it.
  ok(&dir, "mkfifo pipe && $NV status . --unrecorded >/dev/null 2>&1 && $NV snapshot . >/dev/null; rm pipe");
  // A file that may not be read does not stop the others from being recorded.
  if permissions_bind() {
    ok(&dir, "echo s > secret.txt && $NV snapshot . >/dev/null && chmod 000 secret.txt && echo more >> a.txt");
    let said = ok(&dir, "$NV snapshot . 2>&1; chmod 644 secret.txt");
    assert!(said.contains("may not be read"), "{said}");
    assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  }
  // Two ways of looking at once is a command given wrongly.
  assert_eq!(code_of(&dir, "$NV snapshot . --recorded --tracked 2>/dev/null").0, 2);
  // One bit of the store flipped: nothing is restored from it, and verify says so.
  ok(&dir, "for i in 1 2 3; do head -c 3000 /dev/urandom | xxd -p > big.txt; $NV mark . v$i >/dev/null; done");
  let store = String::from_utf8(std::fs::read(dir.join(".nv/workspace")).unwrap()).unwrap();
  let store = store.lines().find_map(|line| line.strip_prefix("store ")).map(|at| dir.join(at)).expect("a store");
  let segment = store.join("objects.seg");
  let mut bytes = std::fs::read(&segment).unwrap();
  let before = bytes.clone();
  let mut refused = 0;
  for at in (bytes.len() / 2..bytes.len() - 64).step_by(97) {
    bytes.clone_from(&before);
    bytes[at] ^= 1;
    std::fs::write(&segment, &bytes).unwrap();
    let mut wrong = 0;
    let mut said = String::new();
    for mark in ["v1", "v2", "v3"] {
      let (code, out) = code_of(&dir, &format!("$NV restore . {mark} 2>&1 >/dev/null"));
      if code == 0 {
        // Restored, so what was restored is what was marked.
        let (same, _) = code_of(&dir, &format!("test -z \"$($NV since . {mark} 2>/dev/null)\""));
        assert_eq!(same, 0, "a bit flipped at {at}: {mark} was restored as something else");
      } else {
        wrong += 1;
        said += &format!("{mark}: {out}");
      }
    }
    if wrong > 0 {
      refused += 1;
      assert_ne!(
        code_of(&dir, &format!("$NV verify {} >/dev/null 2>&1", store.display())).0,
        0,
        "verify passed a store with a bit flipped at {at}, of {} bytes, where restore said:\n{said}",
        bytes.len()
      );
    }
  }
  std::fs::write(&segment, &before).unwrap();
  assert!(refused > 0, "no flipped bit was ever noticed");
}

#[test]
fn a_commit_killed_at_any_moment_leaves_its_branch_with_the_workspace() {
  let dir = workspace("killed-commit");
  // Killed in the middle of committing, three hundred times: afterwards a commit still lands on the branch.
  ok(
    &dir,
    "i=0; while [ $i -lt 300 ]; do i=$((i+1)); echo \"e$i\" >> a.txt; $NV git commit -q -am \"c$i\" >/dev/null 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,rand(0.012))'; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null; done; true",
  );
  ok(&dir, "echo more > more.txt && $NV git add more.txt && $NV git commit -q -am 'work after the kills'");
  // The branch is where the workspace is: leaving it and coming back loses nothing.
  ok(&dir, "$NV git switch -q -c elsewhere && $NV git switch -q main");
  assert_eq!(
    ok(&dir, "$NV git log -1 --format=%s && cat more.txt && tail -1 a.txt && $NV git status --short && $NV git fsck"),
    "work after the kills\nmore\ne300"
  );
  // What is nv's own is no file of the tree, however it is named.
  ok(&dir, "$NV git add .nv && $NV git add .NV/workspace; $NV git status --short");
  assert_eq!(code_of(&dir, "$NV git mv a.txt .nv/x 2>/dev/null").0, 125);
  assert_eq!(ok(&dir, "$NV git status --short; ls a.txt"), "a.txt");
}

#[test]
fn what_a_fifth_reviewer_broke_in_recording_and_the_store_stays_fixed() {
  let dir = workspace("fifth");
  let store = String::from_utf8(std::fs::read(dir.join(".nv/workspace")).unwrap()).unwrap();
  let store = store.lines().find_map(|line| line.strip_prefix("store ")).map(|at| dir.join(at)).expect("a store");
  // A file that may not be read, and was never recorded as it is: a restore that would remove it is refused.
  if permissions_bind() {
    ok(&dir, "$NV mark . clean >/dev/null && rm b.txt && $NV mark . no-b >/dev/null && $NV restore . clean >/dev/null");
    ok(&dir, "echo 'an edit nobody recorded' > b.txt && chmod 000 b.txt");
    let (code, said) = code_of(&dir, "$NV restore . no-b 2>&1");
    assert_eq!(code, 2, "{said}");
    assert!(said.contains("b.txt"), "{said}");
    assert_eq!(ok(&dir, "chmod 644 b.txt && cat b.txt"), "an edit nobody recorded");
    ok(&dir, "$NV restore . clean >/dev/null");
  }
  // A file the rules leave out, where a tracked file has to be written: refused, and the file stays.
  ok(
    &dir,
    "echo KEY=committed > .env && $NV mark . with-env >/dev/null && rm .env && echo .env > .gitignore && $NV mark . env-ignored >/dev/null",
  );
  ok(&dir, "echo KEY=local-secret > .env");
  let (code, said) = code_of(&dir, "$NV restore . with-env 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains(".env"), "{said}");
  assert_eq!(ok(&dir, "cat .env && rm .env .gitignore && $NV snapshot . >/dev/null; true"), "KEY=local-secret");
  // A directory that may not be listed is left out; the rest is looked at and recorded.
  if permissions_bind() {
    ok(&dir, "mkdir locked && echo l > locked/l.txt && $NV snapshot . >/dev/null && chmod 000 locked && echo more >> a.txt");
    let said = ok(&dir, "$NV snapshot . 2>&1; $NV status . --unrecorded 2>/dev/null; chmod 755 locked");
    assert!(said.contains("may not be listed") && !said.contains("D locked"), "{said}");
    assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  }
  // The store's ready copy of a file, with a byte changed: not what a restore writes, and verify says so.
  ok(
    &dir,
    "printf 'ready copy v1\\n' > c.txt && $NV mark . c1 >/dev/null && printf 'ready copy v2\\n' > c.txt && $NV mark . c2 >/dev/null && $NV restore . c1 >/dev/null && $NV restore . c2 >/dev/null",
  );
  let copies: Vec<PathBuf> = std::fs::read_dir(store.join("files"))
    .unwrap()
    .flatten()
    .flat_map(|d| std::fs::read_dir(d.path()).into_iter().flatten().flatten().map(|e| e.path()))
    .filter(|p| std::fs::read(p).is_ok_and(|bytes| bytes.starts_with(b"ready copy v1")))
    .collect();
  assert_eq!(copies.len(), 1, "the ready copy of c.txt as it was at c1");
  std::fs::write(&copies[0], "ready copy vX\n").unwrap();
  assert_ne!(code_of(&dir, &format!("$NV verify {} 2>&1", store.display())).0, 0);
  std::fs::write(&copies[0], "ready copy vX\n").unwrap();
  assert_eq!(ok(&dir, "$NV restore . c1 >/dev/null && cat c.txt"), "ready copy v1");
  // A segment cut short, with refs and Git ids still naming what it had: verify does not pass it.
  let segment = store.join("objects.seg");
  let whole = std::fs::read(&segment).unwrap();
  std::fs::write(&segment, b"").unwrap();
  let _ = std::fs::remove_file(store.join("objects.idx"));
  assert_ne!(code_of(&dir, &format!("$NV verify {} >/dev/null 2>&1", store.display())).0, 0);
  std::fs::write(&segment, &whole).unwrap();
  // A fork takes the index as it is after a look at every file: an edit made before the fork,
  // with size and time put back, is an edit in the fork too.
  ok(
    &dir,
    "$NV commit . settled >/dev/null; sleep 1.2; $NV status . --unrecorded >/dev/null 2>&1; printf 'other, longer\\n' > a.txt && $NV mark . m1 >/dev/null && $NV restore . base >/dev/null && sleep 1.2",
  );
  ok(
    &dir,
    "cp -p a.txt ../agent-fifth-keep && tr a-z A-Z < ../agent-fifth-keep > a.txt && touch -r ../agent-fifth-keep a.txt && rm ../agent-fifth-keep && $NV fork . ../agent-fifth-fork >/dev/null",
  );
  let fork = dir.join("../agent-fifth-fork");
  assert_eq!(ok(&fork, "$NV status . --unrecorded 2>/dev/null"), "M a.txt");
  let said = ok(&fork, "$NV restore . m1");
  assert!(said.contains("what was on disk is kept as"), "{said}");
  let _ = std::fs::remove_dir_all(&fork);
  // A fork that cannot be made leaves nothing that would pass for a workspace.
  ok(&dir, "chmod 000 b.txt; $NV fork . ../agent-fifth-fork >/dev/null 2>&1; chmod 644 b.txt");
  assert!(
    !fork.join(".nv").exists()
      || code_of(&fork, "$NV status . --unrecorded >/dev/null 2>&1").0 == 0 && ok(&fork, "cat b.txt") == ok(&dir, "cat b.txt")
  );
  let _ = std::fs::remove_dir_all(&fork);
}

#[test]
fn what_a_sixth_reviewer_broke_in_recording_stays_fixed() {
  let dir = workspace("sixth");
  // A directory that became a file, reported as one path: the files it held go with it, and the way back is open.
  ok(&dir, "$NV mark . m0 >/dev/null && echo e >> a.txt && $NV mark . m1 >/dev/null");
  ok(&dir, "rm -r d && echo file > d && $NV record . d && $NV snapshot . --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV since . m1"), "A d\nD d/x.txt");
  assert_eq!(ok(&dir, "$NV restore . m0 >/dev/null && cat d/x.txt && $NV status . --unrecorded 2>/dev/null"), "x1");
  // A file that became a directory, reported by a file inside it.
  ok(&dir, "rm b.txt && mkdir b.txt && echo in > b.txt/in.txt && $NV record . b.txt/in.txt && $NV mark . m2 --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV since . m2"), "");
  assert_eq!(
    ok(&dir, "$NV restore . m0 >/dev/null && cat b.txt && $NV restore . m2 >/dev/null && cat b.txt/in.txt && $NV restore . m0 >/dev/null"),
    "b1\nin"
  );
  // Looking with `nv git` does not make nv forget what was reported and recorded.
  ok(
    &dir,
    "echo new > new.txt && echo e2 >> a.txt && $NV record . new.txt a.txt && $NV snapshot . --recorded >/dev/null && $NV git status --short >/dev/null && $NV git log --oneline >/dev/null",
  );
  ok(&dir, "$NV commit . published --recorded >/dev/null");
  assert_eq!(
    ok(&dir, "$NV git show --format=%s --name-status HEAD; $NV status . --unrecorded 2>/dev/null"),
    "published\n\nM\ta.txt\nA\tnew.txt"
  );
  // A rule that no longer leaves a file out: the file is seen without anyone reporting it.
  ok(&dir, "echo '*.log' > .gitignore && echo o > out.log && $NV mark . ignoring >/dev/null");
  ok(&dir, "echo '*.tmp' > .gitignore && $NV record . .gitignore && $NV mark . seeing --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV since . seeing; $NV since . ignoring"), "M .gitignore\nA out.log");
  // An ignored file where a directory has to be made: refused before anything is written.
  ok(
    &dir,
    "mkdir dd && echo f > dd/f.txt && $NV mark . with-dd >/dev/null && rm -r dd && echo dd >> .gitignore && echo e3 >> a.txt && $NV mark . without-dd >/dev/null",
  );
  ok(&dir, "echo SECRET > dd");
  let (code, said) = code_of(&dir, "$NV restore . with-dd 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("dd"), "{said}");
  assert_eq!(ok(&dir, "cat dd; tail -1 a.txt; $NV since . without-dd"), "SECRET\ne3");
  // An ignored file that already is what would be written is not in the way.
  ok(&dir, "rm dd && mkdir dd && echo f > dd/f.txt && $NV restore . with-dd >/dev/null && cat dd/f.txt");
}

#[test]
fn nothing_is_written_or_read_beyond_a_link() {
  let dir = workspace("links-seventh");
  let outside = dir.join("../agent-links-seventh-outside");
  let _ = std::fs::remove_dir_all(&outside);
  std::fs::create_dir_all(outside.join("sub")).unwrap();
  // A file replaced by a link to a file that is not there: the link is replaced, nothing is made where it led.
  ok(&dir, "$NV mark . x >/dev/null && rm a.txt && ln -s ../agent-links-seventh-outside/victim.txt a.txt && $NV restore . x >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt; test -L a.txt && echo link; ls ../agent-links-seventh-outside"), "a1\nsub");
  // The same when a tree is built from one beside it.
  ok(
    &dir,
    "ln -s $PWD/../agent-links-seventh-outside/created.txt f && $NV commit . A >/dev/null && rm f && echo regular > f && $NV commit . B >/dev/null",
  );
  let store = String::from_utf8(std::fs::read(dir.join(".nv/workspace")).unwrap()).unwrap();
  let store = store.lines().find_map(|line| line.strip_prefix("store ")).map(|at| dir.join(at)).expect("a store");
  let (a, b) = (ok(&dir, "$NV git rev-parse HEAD~1"), ok(&dir, "$NV git rev-parse HEAD"));
  ok(
    &dir,
    &format!(
      "$NV checkout {s} {a} ../agent-links-seventh-ca >/dev/null && $NV checkout {s} {b} ../agent-links-seventh-cb >/dev/null",
      s = store.display()
    ),
  );
  assert_eq!(
    ok(&dir, "cat ../agent-links-seventh-cb/f; test -L ../agent-links-seventh-cb/f && echo link; ls ../agent-links-seventh-outside"),
    "regular\nsub"
  );
  for left in ["agent-links-seventh-ca", "agent-links-seventh-cb"] {
    let _ = std::fs::remove_dir_all(dir.join("..").join(left));
  }
  // A link has to go where a directory of nothing but directories stands: it goes there.
  ok(
    &dir,
    "ln -s ../agent-links-seventh-outside/sub p && $NV mark . m >/dev/null && echo edited > b.txt && rm p && mkdir -p p/q && $NV restore . m >/dev/null",
  );
  assert_eq!(ok(&dir, "test -L p && echo link; cat b.txt"), "link\nb1");
  // A directory of the tree replaced by a link: its files are gone, not the files the link leads to.
  ok(
    &dir,
    "echo outside > ../agent-links-seventh-outside/x.txt && $NV commit . settled >/dev/null && rm -r d && ln -s ../agent-links-seventh-outside d",
  );
  assert_eq!(ok(&dir, "$NV git status --short; $NV git diff --name-status"), "D d/x.txt\n?? d\nD\td/x.txt");
  ok(&dir, "$NV commit . 'a link for a directory' --tracked >/dev/null");
  assert_eq!(ok(&dir, "$NV git show --format= --name-status HEAD; cat ../agent-links-seventh-outside/x.txt"), "D\td/x.txt\noutside");
  // An ignored link nobody recorded, where a tracked file has to go: refused.
  ok(
    &dir,
    "rm d && echo 'tracked env' > .env && $NV mark . with-env >/dev/null && rm .env && echo .env > .gitignore && $NV snapshot . >/dev/null && ln -s ../agent-links-seventh-outside/x.txt .env",
  );
  assert_eq!(code_of(&dir, "$NV restore . with-env 2>/dev/null").0, 2);
  assert_eq!(ok(&dir, "test -L .env && echo link; rm .env .gitignore"), "link");
  // A link named as a rule for directories names them is a link, and is recorded when reported.
  ok(
    &dir,
    "echo 'build/' > .gitignore && $NV commit . rules >/dev/null && ln -s ../agent-links-seventh-outside build && $NV record . build && $NV mark . g --recorded >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV since . g"), "");
  // Looking with `nv git` in between changes nothing of what a later commit publishes.
  ok(
    &dir,
    "echo f > fresh.txt && $NV snapshot . >/dev/null && $NV git status >/dev/null && echo f2 >> fresh.txt && echo more >> a.txt && $NV commit . both --tracked >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV git show --format= --name-status HEAD | sort"), "A\tbuild\nA\tfresh.txt\nM\ta.txt");
  let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn what_an_eighth_reviewer_found_in_recording_stays_fixed() {
  let dir = workspace("eighth");
  let outside = dir.join("../agent-eighth-outside");
  let _ = std::fs::remove_dir_all(&outside);
  std::fs::create_dir_all(outside.join("dir")).unwrap();
  std::fs::write(outside.join("dir/a"), "outside a\n").unwrap();
  let store = String::from_utf8(std::fs::read(dir.join(".nv/workspace")).unwrap()).unwrap();
  let store = store.lines().find_map(|line| line.strip_prefix("store ")).map(|at| dir.join(at)).expect("a store");
  // A checkout makes a workspace: it does not write over one, nor over files that are there.
  let first = ok(&dir, "$NV git rev-parse HEAD");
  ok(&dir, &format!("$NV checkout {} {first} ../agent-eighth-co >/dev/null && echo precious > ../agent-eighth-co/a.txt", store.display()));
  assert_eq!(code_of(&dir, &format!("$NV checkout {} {first} ../agent-eighth-co 2>/dev/null", store.display())).0, 2);
  assert_eq!(ok(&dir, "cat ../agent-eighth-co/a.txt"), "precious");
  let _ = std::fs::remove_dir_all(dir.join("../agent-eighth-co"));
  // A look in Git's terms, between recording and publishing, changes nothing of what is published.
  // A file recorded and then left out by the rules before anything added it is not published
  // either way (forty-third round): to Git it is an ignored file nobody added.
  for look in ["true", "$NV git status >/dev/null && $NV git diff >/dev/null && $NV git log --oneline >/dev/null"] {
    let twin = workspace(if look == "true" { "eighth-plain" } else { "eighth-looked" });
    ok(&twin, "echo s > notes.txt && echo v1 > f && echo v1 > g && $NV record . notes.txt f g && $NV snapshot . --recorded >/dev/null");
    ok(
      &twin,
      &format!(
        "echo notes.txt > .gitignore && echo v2 > f && rm g && {look} && $NV record . .gitignore && $NV commit . c1 --recorded >/dev/null"
      ),
    );
    assert_eq!(
      ok(&twin, "$NV git show --format= --name-status HEAD | sort; $NV git show HEAD:f"),
      "A\t.gitignore\nA\tf\nv2",
      "after `{look}`"
    );
  }
  // Two states of this workspace's own, one with a link and one with a directory at the same path: both ways.
  ok(
    &dir,
    "ln -s ../agent-eighth-outside/dir l && $NV mark . linked >/dev/null && rm l && mkdir l && echo mine > l/a && $NV mark . dir >/dev/null",
  );
  ok(&dir, "$NV restore . linked >/dev/null && test -L l && $NV restore . dir >/dev/null && cat l/a && $NV restore . linked >/dev/null");
  assert_eq!(std::fs::read_to_string(outside.join("dir/a")).unwrap(), "outside a\n");
  // A link nobody recorded, standing where a tracked directory was: a restore that would remove it says so first.
  ok(
    &dir,
    "rm l && $NV commit . settled >/dev/null && echo more > d/y.txt && $NV commit . two-in-d >/dev/null && $NV mark . green >/dev/null",
  );
  ok(&dir, "echo x2 > d/x.txt && $NV record . d/x.txt && rm -rf d && ln -s ../agent-eighth-outside/dir d");
  let (code, said) = code_of(&dir, "$NV restore . green --recorded 2>&1");
  assert_eq!(code, 2, "{said}");
  assert_eq!(ok(&dir, "test -L d && echo link"), "link");
  ok(&dir, "rm d && $NV restore . green >/dev/null && cat d/x.txt");
  // A watcher sees a file become an empty directory.
  ok(
    &dir,
    "$NV watch . --start >/dev/null && rm b.txt && mkdir b.txt && sleep 0.4 && $NV mark . emptied --recorded >/dev/null; $NV watch . --stop >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV since . emptied"), "");
  let _ = std::fs::remove_dir_all(&outside);
}

#[test]
fn nothing_waits_for_ever() {
  let dir = workspace("limits");
  // A lock held by a process that does not let go: the command gives up, says why, and changes nothing.
  ok(&dir, "echo held > a.txt");
  let started = std::time::Instant::now();
  let (code, said) = code_of(
    &dir,
    // The command is started once the lock is held, however long that takes on a busy machine.
    "perl -e 'use Fcntl qw(:flock); open(my $f, \">>\", \".nv/lock\") or die; flock($f, LOCK_EX) or die; open(my $g, \">\", \"$ENV{PWD}.held\") or die; close($g); sleep 30' & holder=$!; \
     n=0; until [ -e \"$PWD.held\" ] || [ $n -ge 400 ]; do sleep 0.05; n=$((n+1)); done; \
     NV_LOCK_TIMEOUT=1 $NV snapshot . 2>&1; code=$?; kill $holder; rm -f \"$PWD.held\"; exit $code",
  );
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("gave up waiting") && started.elapsed().as_secs() < 10, "{said}");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "M a.txt", "nothing was recorded");
  // A command whose input never ends is stopped at its limit, with exit code 124.
  let started = std::time::Instant::now();
  // (The writer holds the pipe open, and is not waited for: only nv is.)
  let (code, said) = code_of(
    &dir,
    "rm -f ../agent-limits-input && mkfifo ../agent-limits-input && { sleep 30 > ../agent-limits-input 2>/dev/null & writer=$!; } ; NV_TIMEOUT=1 $NV hook claude < ../agent-limits-input 2>&1; code=$?; kill $writer; rm -f ../agent-limits-input; exit $code",
  );
  assert!(started.elapsed().as_secs() < 10, "it ran for {:?}", started.elapsed());
  assert_eq!(code, 124, "{said}");
  assert!(said.contains("was stopped"), "{said}");
  ok(&dir, "$NV snapshot . >/dev/null");
}

#[test]
fn what_a_ninth_reviewer_found_in_recording_stays_fixed() {
  let dir = workspace("ninth");
  if permissions_bind() {
    // A tracked directory that cannot be gone into: refused before anything is written.
    ok(
      &dir,
      "mkdir -p e/d && echo v1 > e/d/a && $NV mark . x >/dev/null && echo v2 > e/d/a && echo v2 > a.txt && $NV mark . y >/dev/null && chmod 000 e && echo v3 > a.txt",
    );
    let (code, said) = code_of(&dir, "$NV restore . x 2>&1");
    ok(&dir, "chmod 755 e");
    assert_eq!(code, 2, "{said}");
    assert_eq!(ok(&dir, "cat a.txt e/d/a"), "v3\nv2", "nothing was written: {said}");
    ok(&dir, "$NV restore . x >/dev/null");
    assert_eq!(ok(&dir, "cat a.txt e/d/a"), "a1\nv1");
    // Fifteenth round: one that can be listed and not gone into (mode 644) as well: the restore
    // wrote what came before it, then stopped half-way.
    ok(&dir, "echo v4 > e/d/a && echo v4 > a.txt && $NV snapshot . >/dev/null && chmod 644 e/d");
    let (code, said) = code_of(&dir, "$NV restore . x 2>&1");
    ok(&dir, "chmod 755 e/d");
    assert_eq!(code, 2, "{said}");
    assert!(said.contains("e/d"), "{said}");
    assert_eq!(ok(&dir, "cat a.txt e/d/a"), "v4\nv4", "nothing was written: {said}");
    ok(&dir, "$NV restore . x >/dev/null");
    assert_eq!(ok(&dir, "cat a.txt e/d/a"), "a1\nv1");
  }
  // A file put back with a sync's markers in it is not committed.
  ok(&dir, "printf 'x\\n<<<<<<< yours\\nmine\\n=======\\ntheirs\\n>>>>>>> theirs\\n' > b.txt");
  let (code, said) = code_of(&dir, "$NV commit . 'with markers' 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("b.txt"), "{said}");
  ok(&dir, "echo b2 > b.txt && $NV commit . settled >/dev/null");
  // A checkout does not go through a link to a directory.
  ok(&dir, "mkdir -p ../agent-ninth-empty && ln -sfn ../agent-ninth-empty ../agent-ninth-link");
  let store = String::from_utf8(std::fs::read(dir.join(".nv/workspace")).unwrap()).unwrap();
  let store = store.lines().find_map(|line| line.strip_prefix("store ")).map(|at| dir.join(at)).expect("a store");
  let (code, _) = code_of(&dir, &format!("$NV checkout {} $($NV git rev-parse HEAD) ../agent-ninth-link 2>/dev/null", store.display()));
  assert_eq!(code, 2);
  assert_eq!(ok(&dir, "ls -A ../agent-ninth-empty | wc -l | tr -d ' '"), "0");
  let _ = std::fs::remove_dir_all(dir.join("../agent-ninth-empty"));
  let _ = std::fs::remove_file(dir.join("../agent-ninth-link"));
  // After a look in Git's terms, `nv status` lists against the last snapshot, as before it.
  ok(&dir, "echo new > n.txt && $NV snapshot . >/dev/null && $NV git status >/dev/null && rm n.txt");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "D n.txt");
  // A watcher sees a directory moved away and another made in its place.
  ok(&dir, "mkdir w && echo 1 > w/a && echo 2 > w/b && $NV snapshot . >/dev/null && $NV watch . --start >/dev/null");
  ok(&dir, "mv w w-old && mkdir w && sleep 0.4 && $NV mark . moved --recorded >/dev/null; $NV watch . --stop >/dev/null");
  assert_eq!(ok(&dir, "$NV since . moved"), "");
}

#[test]
fn a_tree_with_names_this_file_system_takes_for_one_is_not_written() {
  // Pairs a case-sensitive file system holds apart and APFS takes for one name: case, and the
  // whole of Unicode case folding (an eleventh reviewer wrote outside through `ß` and `ss`).
  for (n, (link, dir_name)) in
    [("Link", "link"), ("ss", "ß"), ("s", "ſ"), ("fi", "ﬁ"), ("σ", "ς"), ("μ", "µ"), ("SS", "ẞ")].into_iter().enumerate()
  {
    let dir = fresh(&format!("twins-{n}"));
    // A commit a case-sensitive file system can hold: a link to outside, and a file below its twin.
    ok(
      &dir,
      &format!(
        "mkdir outside repo && cd repo && git init -q -b main . && l=$(printf '../outside' | git hash-object -w --stdin) && f=$(echo pwned | git hash-object -w --stdin) && git update-index --add --cacheinfo 120000,$l,'{link}' && git update-index --add --cacheinfo 100644,$f,'{dir_name}/pwned' && git commit -q -m twins"
      ),
    );
    ok(&dir, "$NV import repo store >/dev/null");
    let head = ok(&dir, "git -C repo rev-parse HEAD");
    let folds = ok(&dir, &format!("mkdir -p probe/'{dir_name}' && test -d probe/'{link}' && echo yes || echo no; rm -rf probe"));
    for prefix in ["".to_string(), format!(" '{link}' '{dir_name}'")] {
      let (code, said) = code_of(&dir, &format!("rm -rf co && $NV checkout store {head} co{prefix} 2>&1"));
      if folds == "yes" {
        assert_eq!(code, 2, "`{link}`/`{dir_name}`: {said}");
        assert!(said.contains(link) && said.contains(dir_name), "{said}");
      }
      assert_eq!(ok(&dir, "ls outside | wc -l | tr -d ' '"), "0", "nothing was written outside, through `{link}`/`{dir_name}` `{prefix}`");
    }
  }
}

#[test]
fn what_a_tenth_reviewer_found_in_recording_stays_fixed() {
  // Before the first commit: a look in Git's terms changes nothing, and the first snapshot is somewhere to go back to.
  let dir = fresh("tenth-first");
  ok(
    &dir,
    "$NV git init -q . && echo 1 > a && $NV snapshot . >/dev/null && $NV git status >/dev/null && $NV mark . m --recorded >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  ok(&dir, "$NV commit . c1 --tracked >/dev/null");
  assert_eq!(ok(&dir, "$NV git ls-tree --name-only HEAD"), "a");
  ok(&dir, "echo 2 > a && $NV commit . c2 >/dev/null && $NV restore . m >/dev/null && cat a");
  let dir = workspace("tenth");
  // One file reported under two spellings is one path.
  let folds = ok(&dir, "test -e A.TXT && echo yes || echo no") == "yes";
  if folds {
    ok(&dir, "echo 1 > a.txt && $NV record . a.txt A.TXT && $NV snapshot . --recorded >/dev/null");
    assert_eq!(ok(&dir, "$NV since . base"), "M a.txt");
    ok(&dir, "$NV commit . 'one path' >/dev/null && $NV restore . base >/dev/null && $NV status . --unrecorded 2>/dev/null");
  }
  // A link to a pipe is a link: nothing waits on what it leads to.
  let started = std::time::Instant::now();
  ok(
    &dir,
    "mkfifo ../agent-tenth-pipe; ln -sf ../agent-tenth-pipe lp && NV_TIMEOUT=20 $NV snapshot . >/dev/null && NV_TIMEOUT=20 $NV status . --unrecorded >/dev/null 2>&1",
  );
  assert!(started.elapsed().as_secs() < 10, "it waited {:?}", started.elapsed());
  ok(&dir, "rm lp ../agent-tenth-pipe && $NV snapshot . >/dev/null");
  // A directory nothing can be removed from, where a file has to be: refused before anything is written.
  ok(&dir, "echo s > d2 && $NV commit . 'd2 is a file' >/dev/null && $NV mark . g >/dev/null");
  ok(&dir, "rm d2 && mkdir -p d2/sub && echo f > d2/sub/f && echo zz > a.txt && $NV snapshot . >/dev/null && chmod 500 d2");
  let (code, said) = code_of(&dir, "$NV restore . g 2>&1");
  ok(&dir, "chmod 755 d2");
  assert_eq!(code, 2, "{said}");
  assert_eq!(ok(&dir, "cat a.txt d2/sub/f"), "zz\nf", "nothing was written: {said}");
  ok(&dir, "$NV restore . g >/dev/null && cat d2");
  // A pipe nobody tracks, where a tracked file has to go: refused, and the pipe stays.
  ok(&dir, "$NV mark . with-x >/dev/null; echo 1 > x && $NV mark . with-x >/dev/null && rm x && $NV snapshot . >/dev/null && mkfifo x");
  assert_eq!(code_of(&dir, "$NV restore . with-x 2>/dev/null").0, 2);
  assert_eq!(ok(&dir, "test -p x && echo pipe; rm x"), "pipe");
}

#[test]
fn a_snapshot_killed_at_any_moment_leaves_every_state_it_reached_named() {
  // Killed after the head moved: the state the head is at is in the log, so it is somewhere a
  // restore can go back to, and a line of the log is never torn into the next one.
  let dir = workspace("eleventh-killed");
  ok(&dir, "$NV mark . green >/dev/null");
  ok(
    &dir,
    "i=0; while [ $i -lt 300 ]; do i=$((i+1)); echo \"only copy $i\" > new$i.txt; $NV snapshot . >/dev/null 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,rand(0.006))'; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null; head=$(sed -n 's/^head //p' .nv/workspace); $NV log . | grep -q \"$head\" || { echo \"head $head is not in the log after kill $i\"; exit 1; }; done",
  );
  let log = ok(&dir, "cat .nv/oplog");
  for line in log.lines() {
    let fields: Vec<&str> = line.split(' ').collect();
    let whole = fields.len() == 3 && fields[2].len() == 64;
    // A torn record is left as a line of its own, which names nothing.
    assert!(whole || (fields.len() <= 3 && fields.get(2).is_none_or(|id| id.len() < 64)), "a torn line runs into another: {line}");
  }
  for line in ok(&dir, "$NV log .").lines() {
    assert_eq!(line.split_whitespace().nth(2).map(str::len), Some(64), "{line}");
    // The time is read by people (dogfooding: milliseconds since 1970 were not): UTC, one word.
    let at = line.split_whitespace().next().unwrap_or_default().as_bytes();
    let shape = b"0000-00-00T00:00:00.000Z";
    assert!(at.len() == shape.len() && at.iter().zip(shape).all(|(c, s)| if *s == b'0' { c.is_ascii_digit() } else { c == s }), "{line}");
  }
  // Every file written is in some state the log names: going back loses none of them.
  ok(&dir, "$NV snapshot . >/dev/null; $NV restore . green >/dev/null");
  ok(&dir, "$NV restore . '~0' >/dev/null 2>&1 || $NV restore . \"$(sed -n 's/^head //p' .nv/workspace)\" >/dev/null");
  ok(&dir, "for i in $(seq 1 300); do grep -q \"only copy $i\" new$i.txt || { echo missing new$i.txt; exit 1; }; done");
}

#[test]
fn what_an_eleventh_reviewer_found_in_publishing_stays_fixed() {
  // What a commit looks through for a sync's markers is read as the tree has it: a link as a link,
  // and what is not a file not at all. Nothing waits on a pipe, here or beyond a link.
  let dir = workspace("eleventh-publish");
  ok(&dir, "rm -rf ../agent-eleventh-outside && mkdir ../agent-eleventh-outside && mkfifo ../agent-eleventh-outside/fifo");
  let started = std::time::Instant::now();
  ok(
    &dir,
    "printf 1 > a && $NV commit . c1 >/dev/null && ln -s ../agent-eleventh-outside/fifo l && NV_TIMEOUT=20 $NV commit . c2 >/dev/null",
  );
  ok(&dir, "printf 2 > g && $NV snapshot . >/dev/null && rm g && mkfifo g && NV_TIMEOUT=20 $NV commit . c3 >/dev/null 2>&1; rm g");
  assert!(started.elapsed().as_secs() < 10, "it waited {:?}", started.elapsed());
  // A link to a file outside that holds markers is a link, not that file.
  ok(
    &dir,
    "printf '<<<<<<< yours\\na\\n=======\\nb\\n>>>>>>> theirs\\n' > ../agent-eleventh-outside/marked && ln -s ../agent-eleventh-outside/marked m",
  );
  ok(&dir, "$NV commit . 'a link to markers' >/dev/null");
  // What is looked through for markers is what the commit publishes, found by the same look: with
  // `--recorded` the paths reported, and not the whole tree.
  ok(&dir, "printf '<<<<<<< yours\na\n=======\nb\n>>>>>>> theirs\n' > unreported && echo 2 > a && $NV record . a");
  ok(&dir, "$NV commit . 'what was reported' --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV git show --name-only --format= HEAD"), "a");
  let (code, said) = code_of(&dir, "$NV commit . 'all of it' 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("unreported"), "{said}");
}

#[test]
fn an_amend_killed_at_any_moment_leaves_one_commit_in_place_of_the_other() {
  // Killed while amending, three hundred times: the branch has the commit amended or the one that
  // replaced it, never both one on the other, and the workspace names a commit the store has.
  let dir = workspace("killed-amend");
  ok(&dir, "echo e0 >> a.txt && $NV git commit -q -am c0");
  ok(
    &dir,
    "i=0; while [ $i -lt 300 ]; do i=$((i+1)); echo \"e$i\" >> a.txt; $NV git commit -q -a --amend -m \"c$i\" >/dev/null 2>&1 & pid=$!; perl -e 'select(undef,undef,undef,rand(0.012))'; kill -9 $pid 2>/dev/null; wait $pid 2>/dev/null; subjects=$($NV git log --format=%s | tr '\\n' ' '); case \"$subjects\" in 'c'*' base ') ;; *) echo \"after kill $i: $subjects\"; exit 1;; esac; case \"$subjects\" in *' c'*' base ') echo \"after kill $i, one on the other: $subjects\"; exit 1;; esac; done",
  );
  ok(&dir, "$NV git commit -q -a --amend -m last && $NV git fsck");
  assert_eq!(ok(&dir, "$NV git log --format=%s && tail -1 a.txt && $NV git status --short"), "last\nbase\ne300");
}

#[test]
fn what_an_eleventh_reviewer_found_in_recording_stays_fixed() {
  let dir = workspace("eleventh-recording");
  // A report with one path that is not the workspace's is refused whole: none of it is noted.
  ok(&dir, "$NV snapshot . >/dev/null; echo 2 > a.txt");
  let (code, said) = code_of(&dir, "$NV record . a.txt ../zz 2>&1");
  assert_eq!(code, 2, "{said}");
  assert_eq!(ok(&dir, "test -s .nv/journal && tr '\\0' ' ' < .nv/journal; true"), "");
  // A file that may not be read, changed since the state gone back to: not recorded, so not
  // restored, and the restore says so instead of saying it is done. Reported, the same.
  if permissions_bind() {
    ok(&dir, "$NV snapshot . >/dev/null; $NV mark . m >/dev/null && echo changed > b.txt && chmod 000 b.txt");
    for look in ["", "--recorded"] {
      let (code, said) = code_of(&dir, &format!("$NV record . b.txt && $NV restore . m {look} 2>&1"));
      assert_eq!(code, 1, "{look}: {said}");
      assert!(said.contains("b.txt") && !said.starts_with("restored to"), "{look}: {said}");
    }
    assert_eq!(ok(&dir, "chmod 644 b.txt && cat b.txt"), "changed");
  }
  // The rules of what is left out that are not in the tree: a change to them is seen without a
  // report, and reporting one is not refused.
  ok(&dir, "$NV snapshot . >/dev/null; echo '*.log' > .nv/exclude && echo l > x.log && $NV snapshot . >/dev/null");
  ok(&dir, "rm .nv/exclude && $NV record . .nv/exclude && $NV snapshot . --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV since . base | grep log; true"), "A x.log");
}

/// The rules of what is left out that are not files of the tree are noted when every file was
/// looked at, and a trusting look that finds them changed looks at everything. Where nothing was
/// noted (a workspace made before they were, or one whose note is gone), nothing said they had
/// changed, and the trusting look noted them as it found them: a file a rule had kept out, and
/// that no rule keeps out any more, was not seen until something walked. Nothing noted is a
/// reason to look at everything, once. A workspace says when it is made that no snapshot was
/// taken in it yet, and its first trusting look is at what was reported, as before.
#[test]
fn rules_outside_the_tree_that_nothing_was_noted_of_are_a_reason_to_look_once() {
  let dir = workspace("rules-unnoted");
  ok(&dir, "echo '*.tmp' > .nv/exclude && mkdir deep && echo t > deep/x.tmp && $NV snapshot . >/dev/null && test -s .nv/exclude.seen");
  // As a workspace nothing was noted in: the rule goes, and with it what said there had been one.
  ok(&dir, "rm .nv/exclude .nv/exclude.seen && echo a2 > a.txt && $NV record . a.txt && $NV snapshot . --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV since . base --recorded"), "M a.txt\nA deep/x.tmp");
  // Once: they are noted now, and a write nobody reported is nobody's to find.
  ok(&dir, "echo u > deep/unreported && echo a3 > a.txt && $NV record . a.txt && $NV snapshot . --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV since . base --recorded"), "M a.txt\nA deep/x.tmp");
  // In a workspace just made nothing was kept out yet: its first trusting look is at what was
  // reported, whether a checkout made it or `git init` (which made this one).
  ok(
    &dir,
    "rm -rf ../agent-rules-unnoted-co && $NV checkout .nv/store $($NV git rev-parse HEAD) ../agent-rules-unnoted-co >/dev/null && cd ../agent-rules-unnoted-co && echo u > d/unreported && echo a2 > a.txt && $NV record . a.txt && $NV snapshot . --recorded >/dev/null",
  );
  assert_eq!(ok(&dir, "cd ../agent-rules-unnoted-co && $NV since . base --recorded"), "M a.txt");
  // And a rule made there before its first snapshot, and taken away again, is a change from none.
  ok(
    &dir,
    "rm -rf ../agent-rules-unnoted-co && $NV checkout .nv/store $($NV git rev-parse HEAD) ../agent-rules-unnoted-co >/dev/null && cd ../agent-rules-unnoted-co && echo '*.tmp' > .nv/exclude && echo t > d/y.tmp && echo a2 > a.txt && $NV record . a.txt && $NV snapshot . --recorded >/dev/null && rm .nv/exclude && echo a3 > a.txt && $NV record . a.txt && $NV snapshot . --recorded >/dev/null",
  );
  assert_eq!(ok(&dir, "cd ../agent-rules-unnoted-co && $NV since . base --recorded"), "M a.txt\nA d/y.tmp");
}

/// A writer that never commits: each state its conditions pass on is committed by nv, under a
/// provisional message, and the commits are made again, fewer and better said, before a push.
#[test]
fn each_checkpoint_is_committed_and_the_commits_are_made_again_fewer() {
  // Made from a commit, as a clone is: what is not pushed is what came after it.
  let top = fresh("each-checkpoint");
  ok(
    &top,
    "git init -q -b main src && cd src && echo base > base.txt && printf '[checks.unit]\\nrun = \"test ! -e broken\"\\n\\n[commit]\\neach = true\\n' > nv.toml && git add -A && git -c user.name=a -c user.email=a@x commit -qm conditions && cd .. && $NV git clone -q src ws",
  );
  let dir = top.join("ws");
  assert!(code_of(&dir, "$NV rebuild . 1 x 2>&1").1.contains("not pushed"), "nothing to make again yet");
  // Three states that pass, one that does not between them.
  ok(&dir, "echo 1 > one && $NV checkpoint . >/dev/null 2>&1");
  ok(&dir, "echo x > broken && ($NV checkpoint . >/dev/null 2>&1; true) && rm broken && echo 2 > two && $NV checkpoint . >/dev/null 2>&1");
  ok(&dir, "echo 3 > three && $NV checkpoint . >/dev/null 2>&1");
  let pending = ok(&dir, "$NV pending .");
  assert_eq!(pending.lines().filter(|l| l.contains("checkpoint: unit passed")).count(), 3, "{pending}");
  assert_eq!(pending.matches("(passed unit)").count(), 3, "{pending}");
  assert!(!pending.contains("broken"), "a state the conditions did not pass is not committed: {pending}");
  assert!(pending.contains("A one") && !pending.contains("M one"), "a new file is added: {pending}");
  // Each with the id `nv git` takes, and `nv rebuild` takes that as well.
  let third = ok(&dir, "$NV git log -1 --format=%h");
  assert!(pending.contains(&format!("git {third}")), "{third}: {pending}");
  let made = ok(&dir, &format!("$NV rebuild . 2 'Add one and two' {third} 'Add three'"));
  assert_eq!(made.matches("(passed unit)").count(), 2, "what it made, and what each passed: {made}");
  let said = ok(&dir, "$NV pending .");
  assert!(said.contains("1  ") && said.contains("Add one and two") && said.contains("Add three"), "{said}");
  assert_eq!(said.matches("(passed unit)").count(), 2, "each new commit ends where the conditions passed: {said}");
  assert_eq!(ok(&dir, "$NV git log --format=%s | head -3"), "Add three\nAdd one and two\nconditions");
  assert_eq!(ok(&dir, "$NV git show --name-only --format= HEAD~1"), "one\ntwo");
  // A workspace with no end to what is not pushed makes nothing again.
  let plain = workspace("each-checkpoint-plain");
  let (code, said) = code_of(&plain, "$NV rebuild . 1 x 2>&1");
  assert!(code != 0 && said.contains("nothing was changed") || said.contains("Nothing was changed"), "{said}");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null; cat one two three"), "1\n2\n3", "the files are as they were");
  // Refused, and nothing changed: a commit that is not one of them, the plan out of order.
  for plan in ["0123456789ab 'x'", "2 'b' 1 'a'", "1"] {
    let (code, said) = code_of(&dir, &format!("$NV rebuild . {plan} 2>&1"));
    assert_ne!(code, 0, "{plan}: {said}");
  }
  assert_eq!(ok(&dir, "$NV git log --format=%s | head -2"), "Add three\nAdd one and two");
  // Made again by someone else, as `git rebase` does: the author stays, the committer is who made them again.
  ok(
    &dir,
    "GIT_AUTHOR_NAME=R GIT_AUTHOR_EMAIL=r@example.com GIT_COMMITTER_NAME=R GIT_COMMITTER_EMAIL=r@example.com $NV rebuild . 2 'Add one, two and three' >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV git log -1 --format='%an <%ae>|%cn <%ce>|%s'"), "A <a@example.com>|R <r@example.com>|Add one, two and three");
  assert_eq!(ok(&dir, "$NV git show --name-only --format= HEAD"), "one\nthree\ntwo");
}

/// The state the conditions passed on is committed though the files moved on since: what came
/// after stays recorded, as changes not committed.
#[test]
fn a_state_the_files_have_moved_on_from_is_committed_as_it_was() {
  use newvcs::store::Store;
  use newvcs::workspace::{self, Look, Workspace};
  let dir = workspace("commit-state");
  ok(&dir, "echo passed > a.txt");
  let state = {
    let mut ws = Workspace::open(&dir).unwrap();
    let mut store = Store::open(&ws.store).unwrap();
    workspace::snapshot(&mut store, &mut ws, "t <t@example.com>", Look::Everywhere).unwrap().unwrap()
  };
  ok(&dir, "echo later > c.txt && $NV snapshot . >/dev/null && echo 'not even recorded' > d/x.txt");
  {
    let mut ws = Workspace::open(&dir).unwrap();
    let mut store = Store::open(&ws.store).unwrap();
    let rest = b"author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nwhat passed\n".to_vec();
    assert!(workspace::commit_state(&mut store, &mut ws, state, rest, "t <t@example.com>").unwrap().is_some());
  }
  assert_eq!(ok(&dir, "$NV git show --name-only --format=%s HEAD"), "what passed\n\na.txt");
  assert_eq!(ok(&dir, "$NV since . base"), "A c.txt\nM d/x.txt");
  assert_eq!(ok(&dir, "cat a.txt c.txt d/x.txt"), "passed\nlater\nnot even recorded");
  // A state from before the last commit is not one to commit again.
  let mut ws = Workspace::open(&dir).unwrap();
  let mut store = Store::open(&ws.store).unwrap();
  let rest = b"author t <t@example.com> 1 +0000\ncommitter t <t@example.com> 1 +0000\n\nagain\n".to_vec();
  let refused = workspace::commit_state(&mut store, &mut ws, state, rest, "t").unwrap_err();
  assert!(refused.contains("not a state recorded here since the last commit"), "{refused}");
}

/// With `auto`, a watcher's snapshot starts the conditions as a hook's does, and with `[commit]
/// each` what passes is committed: a writer that only writes files gets commits.
#[test]
fn a_watched_writer_gets_a_commit_for_each_state_that_passes() {
  let dir = workspace("watched-each");
  ok(
    &dir,
    "printf 'auto = true\\n[checks.unit]\\nrun = \"test ! -e broken\"\\n[commit]\\neach = true\\n' > nv.toml && $NV git add nv.toml && $NV git commit -qm conditions",
  );
  ok(&dir, "$NV watch . --start >/dev/null");
  ok(&dir, "echo 1 > one");
  // Waited for, the write is committed once it is said to be settled.
  let waited = ok(&dir, "$NV pending . --wait");
  assert!(waited.contains("checkpoint: unit passed") && waited.contains("A one"), "{waited}");
  assert!(waited.ends_with("settled: what is recorded is committed, and passed unit"), "{waited}");
  // A state that does not pass is settled as well, and said not to have passed.
  ok(&dir, "echo x > broken");
  let waited = ok(&dir, "$NV pending . --wait");
  assert!(waited.contains("did not pass (unit did not)"), "{waited}");
  assert_eq!(waited.matches("checkpoint: unit passed").count(), 1, "{waited}");
  // The runners it started are gone once they are done, not left for it to reap when it stops:
  // a watcher left running for days would fill the process table with them.
  std::thread::sleep(std::time::Duration::from_millis(500));
  assert_eq!(ok(&dir, "ps -axo ppid=,stat= | awk -v w=$(cat .nv/watch.pid) '$1 == w && $2 ~ /Z/' | wc -l | tr -d ' '"), "0");
  ok(&dir, "$NV watch . --stop >/dev/null");
}

/// With a writer that never stops, waiting is not settled: the watcher has not caught up and
/// the head moves on, so the wait goes on until its limit and says that writes kept coming. And
/// a runner that never found the files still says so in its log, as the wait says it would
/// (the twelfth round: "settled", while writes still came, and a log that said nothing).
#[test]
fn a_writer_that_never_stops_is_not_settled_and_the_runner_says_why_it_gave_up() {
  let dir = workspace("never-settled");
  ok(
    &dir,
    "printf 'auto = true\\n[checks.unit]\\nrun = \"true\"\\n[commit]\\neach = true\\n' > nv.toml && $NV git add nv.toml && $NV git commit -qm conditions",
  );
  ok(&dir, "$NV watch . --start >/dev/null");
  // Writes closer together than the watcher's pause, and further apart, where it says it has
  // caught up between two of them (as on macOS, where events come in batches). The writer
  // outlasts the wait, which gives up a tenth of the limit before the limit: 0.5 s, which a
  // loaded macOS runner did not always leave it at 2 s.
  for pause in ["0.01", "0.05"] {
    let (code, said) = code_of(
      &dir,
      &format!(
        "(i=0; while [ $i -lt 100000 ]; do echo $i > w; i=$((i+1)); sleep {pause}; done) & w=$!; NV_TIMEOUT=5 $NV pending . --wait 2>&1; c=$?; kill $w; wait; exit $c"
      ),
    );
    assert_ne!(code, 0, "{pause}: {said}");
    assert!(!said.contains("settled"), "{pause}: {said}");
    assert!(said.contains("gave up") && said.contains("writes kept coming"), "{pause}: {said}");
  }
  // Once the writes stop, it settles, with the verdict.
  let waited = ok(&dir, "$NV pending . --wait");
  assert!(waited.ends_with("settled: what is recorded is committed, and passed unit"), "{waited}");
  ok(&dir, "$NV watch . --stop >/dev/null");
  // Conditions that change the files they run on never find them still: the runner gives up,
  // and says so where `nv pending --wait` sends one to read why.
  let dir = workspace("never-still");
  ok(&dir, "printf '[checks.unit]\\nrun = \"echo x >> stamp\"\\n' > nv.toml && $NV git add nv.toml && $NV git commit -qm conditions");
  let said = ok(&dir, "$NV checkpoint . --until-still 2>&1");
  assert!(said.contains("the files changed under each of 20 runs of the conditions"), "{said}");
}

/// A checkpoint commit is signed as any commit made here is, and not under a name nv made up;
/// with nobody to sign as, the state is not committed and the reason is said (round 2 of
/// `eval/commit-agents`).
#[test]
fn a_checkpoint_commit_is_signed_by_whoever_the_workspace_says() {
  let dir = workspace("checkpoint-signed");
  ok(
    &dir,
    "printf '[checks.unit]\\nrun = \"true\"\\n[commit]\\neach = true\\n' > nv.toml && $NV git add nv.toml && $NV git commit -qm conditions",
  );
  ok(&dir, "echo 1 > one && $NV checkpoint . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "$NV git log -1 --format='%an <%ae>|%cn <%ce>|%s'"), "A <a@example.com>|C <c@example.com>|checkpoint: unit passed");
  let (code, said) = code_of(
    &dir,
    "echo 2 > two && env -u GIT_AUTHOR_NAME -u GIT_AUTHOR_EMAIL -u GIT_COMMITTER_NAME -u GIT_COMMITTER_EMAIL $NV checkpoint . 2>&1",
  );
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("nobody to sign the commit as"), "{said}");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "checkpoint: unit passed", "nothing was committed");
  let waited = ok(&dir, "$NV pending . --wait");
  assert!(waited.ends_with("it was not committed: `nv checkpoint <dir>` says why"), "{waited}");
}

/// Configuration under which Git makes a commit otherwise than nv would, and which `nv git commit`
/// refuses (`commit.gpgSign`, `i18n.commitEncoding`), refuses nv's own commands that make one in a
/// workspace with no Git beside it, before anything is recorded (mizchi/newvcs#94: `nv commit`
/// made the commit unsigned where `nv git commit` refused, and `nv push` published it).
#[test]
fn nvs_own_commits_are_refused_where_git_would_sign_them() {
  let top = fresh("unspoken-commit");
  ok(
    &top,
    "git init -q -b main src && cd src && echo base > base.txt && printf '[checks.unit]\\nrun = \"true\"\\n\\n[commit]\\neach = true\\n' > nv.toml && git add -A && git -c user.name=a -c user.email=a@x commit -qm conditions && cd .. && $NV git clone -q src ws",
  );
  let dir = top.join("ws");
  let state = || ok(&dir, "cat .nv/workspace && $NV git log --format='%H %s' && $NV git status --porcelain");
  let signed = "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=commit.gpgsign GIT_CONFIG_VALUE_0=true";
  let encoded = "GIT_CONFIG_COUNT=1 GIT_CONFIG_KEY_0=i18n.commitEncoding GIT_CONFIG_VALUE_0=ISO-8859-1";
  // A checkpoint that would commit is refused before the conditions run; the runner behind
  // writes is refused the same way, and says why where `nv pending --wait` sends one to read it.
  ok(&dir, "echo 1 > one");
  let before = state();
  let (code, said) = code_of(&dir, &format!("{signed} $NV checkpoint . 2>&1"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("commit.gpgSign") && said.contains("Git would sign the commit"), "{said}");
  assert_eq!(state(), before, "a refused checkpoint changed something");
  ok(&dir, "$NV checkpoint . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "checkpoint: unit passed");
  // Made again, or made at the notes and published: refused, nothing changed.
  let before = state();
  for (config, command) in
    [(signed, "rebuild . 1 'Add one'"), (signed, "publish . --message 'Add one'"), (encoded, "rebuild . 1 'Add one'")]
  {
    let (code, said) = code_of(&dir, &format!("{config} $NV {command} 2>&1"));
    assert_ne!(code, 0, "{config} {command}: {said}");
    let key = if config == signed { "commit.gpgSign" } else { "i18n.commitEncoding" };
    assert!(said.contains(key) && said.contains("Nothing was changed"), "{config} {command}: {said}");
    assert_eq!(state(), before, "{config} {command} changed something");
  }
  // `nv commit`, with a message or completing nothing: refused before what is on disk is recorded.
  ok(&dir, "echo 2 > two");
  let before = state();
  for config in [signed, encoded] {
    let (code, said) = code_of(&dir, &format!("{config} $NV commit . 'Add two' 2>&1"));
    assert_ne!(code, 0, "{config}: {said}");
    assert!(said.contains(if config == signed { "commit.gpgSign" } else { "i18n.commitEncoding" }), "{config}: {said}");
    assert!(said.contains("Nothing was changed"), "{said}");
    assert_eq!(state(), before, "{config}: a refused commit changed something");
  }
  // Where it says nothing that bears on a commit, the commit is made.
  ok(
    &dir,
    "GIT_CONFIG_COUNT=2 GIT_CONFIG_KEY_0=commit.gpgsign GIT_CONFIG_VALUE_0=false GIT_CONFIG_KEY_1=i18n.commitEncoding GIT_CONFIG_VALUE_1=utf-8 $NV commit . 'Add two' >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "Add two");
  assert!(!ok(&dir, "$NV git cat-file -p HEAD").contains("gpgsig"));
}

/// `nv commit` of files the runner behind writes committed meanwhile (`[commit] each`) is not
/// refused as files that changed: the files are as the conditions passed on them. It says where
/// they went, and only for a commit the runner made.
#[test]
fn a_commit_of_what_the_runner_committed_meanwhile_says_so() {
  let dir = workspace("commit-after-runner");
  ok(
    &dir,
    "printf '[checks.unit]\\nrun = \"true\"\\n[commit]\\neach = true\\n' > nv.toml && $NV git add nv.toml && $NV git commit -qm conditions",
  );
  ok(&dir, "echo 1 > one && $NV checkpoint . >/dev/null 2>&1");
  // With no end to what is not pushed (no ref, no commit the workspace was made at), the
  // runner's commit cannot be made again: that is said. Where it can, it is given the message
  // (`a_commit_given_a_message_has_it_where_the_runner_committed_first`).
  let said = ok(&dir, "$NV commit . 'Add one'");
  assert!(said.starts_with("nothing to commit: these files were committed already, as "), "{said}");
  // A commit of one's own, and then nothing new: nothing to commit, and nothing more said.
  ok(&dir, "echo 2 > two && $NV commit . 'Add two' >/dev/null");
  assert_eq!(ok(&dir, "$NV commit . 'Again'"), "nothing to commit");
}

/// A developer that does no version control may still say, in a line, what it just did: the
/// next commit the conditions pass on is made under that line, not a provisional message.
#[test]
fn a_note_names_the_next_commit_the_conditions_pass_on() {
  // Made from a commit, as a clone is: what is not pushed is what came after it.
  let top = fresh("note");
  ok(
    &top,
    "git init -q -b main src && cd src && echo base > base.txt && printf '[checks.unit]\\nrun = \"test ! -e broken\"\\n[commit]\\neach = true\\n' > nv.toml && git add -A && git -c user.name=a -c user.email=a@x commit -qm conditions && cd .. && $NV git clone -q src ws",
  );
  let dir = top.join("ws");
  ok(&dir, "echo 1 > one && $NV note . 'Add one' && $NV checkpoint . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "Add one");
  // A note on a state that does not pass goes to the next one that does.
  ok(&dir, "echo x > broken && echo 2 > two && $NV note . 'Add two' && ($NV checkpoint . >/dev/null 2>&1; true)");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "Add one");
  ok(&dir, "rm broken && $NV checkpoint . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "Add two");
  // A note on files the runner committed already gives that commit its message.
  ok(&dir, "echo 3 > three && $NV checkpoint . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "checkpoint: unit passed");
  ok(&dir, "$NV note . 'Add three'");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "Add three");
  assert_eq!(ok(&dir, "$NV git show --name-only --format= HEAD"), "three");
  // A note is a line that says something.
  assert_ne!(code_of(&dir, "$NV note . '  ' 2>&1").0, 0);
}

/// A supervisor's line to a writer that runs no version control (`nv tell`): it reaches the writer
/// the next time anything of nv's speaks to it there, once: `nv inbox`, `nv note`, or the hook
/// behind each of a Claude Code session's tool calls.
#[test]
fn a_line_told_to_a_writer_reaches_it_once() {
  let dir = workspace("inbox");
  assert_eq!(ok(&dir, "$NV inbox ."), "nothing has been told here");
  ok(&dir, "$NV tell . 'Leave README.md to me' && $NV tell . 'wrap goes first'");
  assert_eq!(ok(&dir, "$NV inbox ."), "told: Leave README.md to me\ntold: wrap goes first");
  assert_eq!(ok(&dir, "$NV inbox ."), "nothing has been told here");
  // A note says what it did, and then what was told.
  ok(&dir, "$NV tell . 'Stop after this step'");
  let said = ok(&dir, "echo 2 > two && $NV note . 'Add two'");
  assert!(said.ends_with("told: Stop after this step"), "{said}");
  assert!(!ok(&dir, "$NV note . 'Add two again'").contains("told:"));
  // The hook hands it to the session as context for its next turn.
  ok(&dir, "$NV tell . 'Run the tests'");
  let event = format!(r#"{{"tool_name":"Bash","tool_input":{{"command":"ls"}},"cwd":"{}"}}"#, dir.display());
  let said = ok(&dir, &format!("printf '%s' '{event}' | $NV hook claude"));
  let answer: serde_json::Value = serde_json::from_str(&said).unwrap_or_else(|e| panic!("{e}: {said}"));
  assert_eq!(answer["hookSpecificOutput"]["hookEventName"], "PostToolUse");
  assert!(answer["hookSpecificOutput"]["additionalContext"].as_str().unwrap().contains("Run the tests"), "{said}");
  assert_eq!(ok(&dir, "$NV inbox ."), "nothing has been told here");
  // A line is one line that says something.
  assert_ne!(code_of(&dir, "$NV tell . ' '").0, 0);
  assert_ne!(code_of(&dir, "$NV tell . \"two\nlines\"").0, 0);
}

/// Every note a writer gives reaches a commit (twelfth round: 110 of 184 did not). A note waits
/// for the next commit the conditions pass on, however the work went in between, and notes that
/// wait together are that commit's line together.
#[test]
fn no_note_is_lost_on_the_way_to_a_commit() {
  let top = fresh("notes-kept");
  ok(
    &top,
    "git init -q -b main src && cd src && echo base > base.txt && printf '[checks.unit]\\nrun = \"test ! -e broken\"\\n[commit]\\neach = true\\n' > nv.toml && git add -A && git -c user.name=a -c user.email=a@x commit -qm conditions && cd .. && $NV git clone -q src ws",
  );
  let dir = top.join("ws");
  let subject = || ok(&dir, "$NV git log -1 --format=%s");
  // Given before anything was written: the next commit is under it, and the checkpoint is fine.
  let (code, said) = code_of(&dir, "$NV note . 'Start' >/dev/null && echo 1 > one && $NV checkpoint .");
  assert_eq!(code, 0, "{said}");
  assert_eq!(subject(), "Start");
  // Two steps noted before the conditions passed on either: one commit, under both.
  ok(
    &dir,
    "echo 2 > two && $NV note . 'Add two' >/dev/null && echo 3 > three && $NV note . 'Add three' >/dev/null && $NV checkpoint . >/dev/null 2>&1",
  );
  assert_eq!(subject(), "Add two; Add three");
  // A second line for files already committed under a note joins it.
  ok(&dir, "$NV note . 'Count to three' >/dev/null");
  assert_eq!(subject(), "Add two; Add three; Count to three");
  // And two lines for files not yet committed, given at one state, are both kept (a reviewer of
  // the fourteenth round: the second took the first's place).
  ok(
    &dir,
    "echo x > broken && echo 3b > three && $NV note . 'Fix three' >/dev/null && $NV note . 'Say why' >/dev/null && ($NV checkpoint . >/dev/null 2>&1; true) && rm broken && $NV checkpoint . >/dev/null 2>&1",
  );
  assert_eq!(subject(), "Fix three; Say why");
  // A note on a state that failed, and the commits below it made again meanwhile: it waits still.
  ok(&dir, "echo x > broken && echo 4 > four && $NV note . 'Add four' >/dev/null && ($NV checkpoint . >/dev/null 2>&1; true)");
  ok(&dir, "$NV rebuild . 2 'Three steps' >/dev/null");
  ok(&dir, "rm broken && $NV checkpoint . >/dev/null 2>&1");
  assert_eq!(subject(), "Add four");
  assert_eq!(ok(&dir, "$NV git show --name-only --format= HEAD"), "four");
}

/// A commit the runner made under its provisional message is not pushed as it is: twelfth-round
/// reviewers got `checkpoint: unit passed` onto the ref by following nv's own advice.
#[test]
fn a_provisional_message_is_not_pushed() {
  let top = fresh("provisional");
  ok(
    &top,
    "git init -q -b main src && cd src && echo base > base.txt && printf '[checks.unit]\\nrun = \"true\"\\n[commit]\\neach = true\\n' > nv.toml && git add -A && git -c user.name=a -c user.email=a@x commit -qm conditions && cd .. && $NV git clone -q src ws",
  );
  let dir = top.join("ws");
  // Nothing listens there: a push that went ahead would fail on the connection, not on this.
  ok(&dir, "$NV remote . http://127.0.0.1:9/o/r main && echo 1 > one && $NV checkpoint . >/dev/null 2>&1");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%s"), "checkpoint: unit passed");
  let (code, said) = code_of(&dir, "$NV push .");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("provisional") && said.contains("nv rebuild") && said.contains("nv publish"), "{said}");
  assert!(!said.contains("connect"), "refused before anything was sent: {said}");
}

/// `nv commit <dir> <message>` where the runner commits each state that passes: the commit the
/// files are in is given the message, however it came to be made (twelfth round: the runner made
/// it first, the message was dropped, and the command said it had nothing to commit).
#[test]
fn a_commit_given_a_message_has_it_where_the_runner_committed_first() {
  let top = fresh("commit-message");
  ok(
    &top,
    "git init -q -b main src && cd src && echo base > base.txt && printf 'auto = true\\n[checks.unit]\\nrun = \"true\"\\n[commit]\\neach = true\\n' > nv.toml && git add -A && git -c user.name=a -c user.email=a@x commit -qm conditions && cd .. && $NV git clone -q src ws",
  );
  let dir = top.join("ws");
  // The runner behind the writes commits the files first, as it does when it is quicker.
  let (code, said) = code_of(&dir, "echo 1 > m.txt && $NV checkpoint . >/dev/null 2>&1 && $NV commit . 'my message\n\nWhy it was made.'");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "$NV git log -1 --format=%B"), "my message\n\nWhy it was made.", "{said}");
  assert_eq!(ok(&dir, "$NV git show --name-only --format= HEAD"), "m.txt");
  ok(&dir, "echo 2 > m.txt && $NV commit . 'second message'");
  assert_eq!(ok(&dir, "$NV git log -2 --format=%s"), "second message\nmy message");
  // A note for files committed under a message with a body joins its line and keeps the body.
  ok(
    &dir,
    "echo 3 > m.txt && $NV checkpoint . >/dev/null 2>&1 && $NV commit . 'third\n\nIts body.' >/dev/null && $NV note . 'and more' >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV git log -1 --format=%B"), "third; and more\n\nIts body.");
}

/// Where every state that passes is committed (`[commit] each`), `nv status` says that is what
/// commits what is recorded, not to run `nv commit` (round 14 of `eval/commit-agents`).
#[test]
fn status_says_what_commits_what_is_recorded() {
  let dir = workspace("status-each");
  let said = ok(&dir, "echo 1 >> a.txt && $NV snapshot . >/dev/null && $NV status . 2>&1");
  assert!(said.contains("`nv commit` publishes them"), "{said}");
  ok(&dir, "printf '[checks.unit]\\nrun = \"true\"\\n[commit]\\neach = true\\n' > nv.toml");
  let said = ok(&dir, "$NV snapshot . >/dev/null && $NV status . 2>&1");
  assert!(said.contains("committed as the conditions pass on them") && !said.contains("`nv commit` publishes them"), "{said}");
}

#[test]
fn a_name_changed_only_in_case_is_one_change_whatever_the_file_system() {
  // mizchi/newvcs#9. On a file system that folds case, `D` and `d` are one directory, and the
  // tree has to say which spelling is on disk, once.
  let dir = workspace("case-only");
  ok(&dir, "$NV mark . before >/dev/null");
  ok(&dir, "mv d tmp-d && mv tmp-d D && mv a.txt tmp-a && mv tmp-a A.txt");
  let folds = ok(&dir, "test -e a.TXT && echo yes || echo no") == "yes";
  ok(&dir, "$NV commit . 'case only' >/dev/null 2>&1 || true");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  assert_eq!(ok(&dir, "$NV git status --porcelain"), "");
  if folds {
    // One file to the file system, one path to nv, under the name it had: as Git with
    // `core.ignorecase` keeps it, whatever spelling the file has on disk now.
    assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), "a.txt\nb.txt\nd/x.txt");
    ok(&dir, "echo a2 > A.txt && $NV record . A.txt && $NV snapshot . --recorded >/dev/null");
    assert_eq!(ok(&dir, "$NV since . before"), "M a.txt");
    return;
  }
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), "A.txt\nD/x.txt\nb.txt");
  // Going back writes the names as they were, removing the other spelling first.
  ok(&dir, "$NV mark . after >/dev/null && $NV restore . before >/dev/null");
  assert_eq!(ok(&dir, "ls | grep -v '^\\.' | tr '\\n' ' '"), "a.txt b.txt d");
  assert_eq!(ok(&dir, "cat a.txt d/x.txt"), "a1\nx1");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  ok(&dir, "$NV restore . after >/dev/null");
  assert_eq!(ok(&dir, "ls | grep -v '^\\.' | tr '\\n' ' '"), "A.txt D b.txt");
  assert_eq!(ok(&dir, "cat A.txt D/x.txt"), "a1\nx1");
  // A snapshot of a file reported under the other spelling records the spelling on disk.
  ok(&dir, "echo a2 > A.txt && $NV record . A.txt && $NV snapshot . --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV since . after"), "M A.txt");
}

/// `includeIf "hasconfig:remote.*.url:…"` holds for the origin of a workspace `nv git clone`
/// made, which nv keeps in `.nv/git-origin` where Git's clone writes `remote.origin.url` into its
/// configuration (a review of mizchi/newvcs#44). Real Git, cloning the same, is the oracle.
#[test]
fn an_include_by_a_remotes_address_holds_for_a_clones_origin() {
  let top = fresh("hasconfig-clone");
  std::fs::write(top.join("global"), "[user]\n\tname = Anyone\n[includeIf \"hasconfig:remote.*.url:**/upstream\"]\n\tpath = cloned.inc\n")
    .unwrap();
  std::fs::write(top.join("cloned.inc"), "[user]\n\tname = From The Clone\n").unwrap();
  ok(&top, "git init -q -b main upstream && git -C upstream -c user.name=a -c user.email=a@x commit -q --allow-empty -m first");
  let both = ok(
    &top,
    "export GIT_CONFIG_GLOBAL=$PWD/global && git clone -q upstream by-git && $NV git clone -q upstream by-nv \
     && git -C by-git config user.name && cd by-nv && $NV git config user.name",
  );
  assert_eq!(both, "From The Clone\nFrom The Clone");
}

/// Fifteenth round: a checkout of one directory refused the id of the commit it was made at,
/// which `base` named.
#[test]
fn a_checkout_of_part_of_a_tree_takes_its_commit_by_id() {
  let dir = workspace("part-by-id");
  ok(&dir, "mkdir a && echo 1 > a/f");
  let commit = id_of(&ok(&dir, "$NV commit . first"));
  let part = dir.with_extension("part");
  let _ = std::fs::remove_dir_all(&part);
  ok(&dir, &format!("$NV checkout .nv/store {commit} {} a >/dev/null", part.display()));
  ok(&part, "echo 3 > a/f");
  let (code, said) = code_of(&part, &format!("$NV restore . {commit} 2>&1"));
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&part, "cat a/f"), "1");
  let _ = std::fs::remove_dir_all(&part);
}

/// Sixty-seventh round: `nv checkout` made a workspace inside another one's `.nv`, even inside its
/// store, where `nv fork` refuses any path inside a workspace. A workspace's `.nv` is nv's own,
/// and a checkout there is refused before anything is made.
#[test]
fn a_checkout_is_not_made_inside_a_workspaces_own_directory() {
  let dir = workspace("checkout-in-nv");
  ok(&dir, "echo 1 > f");
  let commit = id_of(&ok(&dir, "$NV commit . first"));
  for target in [".nv/inner", ".nv/store/inner", ".nv/store/x/y"] {
    let (code, said) = code_of(&dir, &format!("$NV checkout .nv/store {commit} {target} 2>&1"));
    assert_ne!(code, 0, "{target}: {said}");
    assert!(said.contains(".nv"), "{target}: {said}");
    assert!(!dir.join(target).exists(), "{target}");
  }
  assert!(!dir.join(".nv/store/x").exists());
  assert_eq!(ok(&dir, "$NV status ."), "");
}

/// Fifteenth round: a file edited with its size and time put back, which only the time it last
/// changed tells apart, and then a copy of the workspace made with `cp -a`, the files before
/// `.nv`. The copy took the index's word for the file, and a restore wrote over the edit, which
/// no state held. A copy nv did not make reads every file once.
#[test]
fn a_copy_nv_did_not_make_does_not_take_the_index_on_its_word() {
  let dir = workspace("copied-by-hand");
  ok(
    &dir,
    "echo zero-version-is-longer > b.txt && $NV mark . zero >/dev/null && echo first-version > b.txt && touch -t 202001010000 b.txt && $NV mark . one >/dev/null",
  );
  ok(
    &dir,
    "python3 -c \"import os; st=os.stat('b.txt'); open('b.txt','r+b').write(b'E'); os.utime('b.txt', ns=(st.st_atime_ns, st.st_mtime_ns))\"",
  );
  assert_eq!(ok(&dir, "$NV status . --unrecorded"), "M b.txt");
  let copy = dir.with_extension("copy");
  let _ = std::fs::remove_dir_all(&copy);
  std::fs::create_dir_all(&copy).unwrap();
  ok(&dir, &format!("cp -a a.txt b.txt d {0}/ && cp -a .nv {0}/", copy.display()));
  assert_eq!(ok(&copy, "$NV status . --unrecorded"), "M b.txt");
  let said = ok(&copy, "$NV restore . zero");
  assert_eq!(ok(&copy, "cat b.txt"), "zero-version-is-longer");
  let kept = id_of(&said[said.find("kept as").expect("the restore says what it kept")..]);
  assert_eq!(ok(&copy, &format!("$NV restore . {kept} >/dev/null && cat b.txt")), "Eirst-version");
  let _ = std::fs::remove_dir_all(&copy);
}

/// A machine that went down may leave the workspace's file saying where it stands and the store's
/// records written back in another order: the file names a snapshot whose records never reached
/// the disk (`formal/crash`, and `tools/crash-states.py`: every command then failed with "not in
/// the store"). Snapshots are not synced, to keep recording cheap; the workspace goes back to the
/// last commit, which is, and what is on disk is a change still to be recorded.
#[test]
fn a_snapshot_a_crash_lost_from_the_store_is_given_up_for_the_last_commit() {
  let dir = workspace("crash-lost-snapshot");
  ok(&dir, "echo a2 > a.txt && $NV commit . second >/dev/null");
  ok(&dir, "echo a3 > a.txt && n=$(wc -c < .nv/store/objects.seg) && $NV snapshot . >/dev/null && truncate -s $n .nv/store/objects.seg");
  let out = sh_with(&dir, "$NV status . --unrecorded", "");
  assert_eq!(out.status.code(), Some(0), "{}", text(&out));
  assert!(text(&out).contains("not in the store"), "the loss is said: {}", text(&out));
  assert!(String::from_utf8_lossy(&out.stdout).contains("a.txt"), "{}", text(&out));
  ok(&dir, "$NV commit . third >/dev/null");
  assert_eq!(ok(&dir, "$NV git log --format=%s"), "third\nsecond\nbase");
  assert_eq!(ok(&dir, "$NV git show HEAD:a.txt"), "a3");
}

/// A restore cut short by the machine going down, after its note was on the disk and before the
/// line of the log that named what it kept was: finished, it names that state again
/// (`tools/crash-states.py`, restore on ext4).
#[test]
fn a_restore_finished_after_a_crash_names_what_it_kept() {
  let dir = workspace("crash-restore-kept");
  ok(&dir, "echo a2 > a.txt && $NV commit . second >/dev/null && $NV mark . m1 >/dev/null");
  ok(&dir, "echo edited > a.txt && echo new > new.txt");
  let out = sh_with(&dir, "n=$(wc -c < .nv/oplog) && NV_DIE_AT=restore-noted $NV restore . base; echo $n > ../oplog-size", "");
  assert_eq!(out.status.code(), Some(0), "{}", text(&out));
  // What the kill left of the log, less the line the snapshot of the edits added.
  ok(&dir, "truncate -s $(cat ../oplog-size) .nv/oplog");
  ok(&dir, "$NV restore . base >/dev/null");
  let named = ok(&dir, "$NV log . | awk '{print $3}'");
  let mut found = false;
  for id in named.lines() {
    let back = sh_with(&dir, &format!("$NV restore . {id} >/dev/null && cat a.txt new.txt 2>/dev/null"), "");
    if String::from_utf8_lossy(&back.stdout) == "edited\nnew\n" {
      found = true;
    }
  }
  assert!(found, "the edits are in a state the log names:\n{named}");
}

/// Zeros at the end of the segment, where a machine that went down kept the length of an append
/// and not its bytes: a torn end, cut by the next command that appends, and not objects with the
/// id 0 that the records after them would follow (`tools/crash-states.py`, commit on ext4).
#[test]
fn zeros_a_crash_left_at_the_end_of_the_store_are_a_torn_end() {
  let dir = workspace("crash-zero-tail");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null && head -c 281 /dev/zero >> .nv/store/objects.seg");
  ok(&dir, "echo a3 > a.txt && $NV commit . second >/dev/null");
  let out = sh_with(&dir, "$NV verify .nv/store", "");
  assert_eq!(out.status.code(), Some(0), "{}", text(&out));
  assert_eq!(ok(&dir, "$NV git show HEAD:a.txt"), "a3");
}

/// The two maps of the store, cut short or ending in zeros by a machine that went down: what
/// follows is read where it was written, and the zeros name nothing (`tools/crash-states.py`,
/// `nv git commit` on ext4).
#[test]
fn the_store_maps_a_crash_cut_short_or_zeroed_are_read_from_where_they_end() {
  let dir = workspace("crash-map-tails");
  ok(&dir, "head -c 53 /dev/zero >> .nv/store/git.map && head -c 30 /dev/zero >> .nv/store/roots.map && rm -f .nv/store/*.idx");
  ok(&dir, "echo a2 > a.txt && $NV git commit -qam second && echo a3 > a.txt && $NV git commit -qam third");
  let out = sh_with(&dir, "$NV verify .nv/store", "");
  assert_eq!(out.status.code(), Some(0), "{}", text(&out));
  ok(&dir, "rm -f .nv/store/*.idx");
  assert_eq!(ok(&dir, "$NV git log --format=%s"), "third\nsecond\nbase");
  assert_eq!(ok(&dir, "$NV git show HEAD~1:a.txt"), "a2");
  let out = sh_with(&dir, "$NV verify .nv/store", "");
  assert_eq!(out.status.code(), Some(0), "{}", text(&out));
}

/// A file system that keeps a name and loses its bytes (APFS, or ext4 for a file made new) can
/// leave `.nv/workspace` empty after a crash: the copy made at the last commit says where the
/// workspace stood, and what is on disk since is still there as changes (`tools/crash-states.py`,
/// the weak model).
#[test]
fn a_workspace_file_a_crash_left_empty_is_taken_from_the_last_commit() {
  let dir = workspace("crash-empty-workspace");
  ok(&dir, "echo a2 > a.txt && $NV commit . second >/dev/null && echo a3 > a.txt && $NV snapshot . >/dev/null");
  ok(&dir, ": > .nv/workspace");
  let out = sh_with(&dir, "$NV status . --unrecorded", "");
  assert_eq!(out.status.code(), Some(0), "{}", text(&out));
  assert!(text(&out).contains("went down"), "{}", text(&out));
  assert_eq!(ok(&dir, "$NV git status --short"), "M a.txt");
  assert_eq!(ok(&dir, "$NV git show HEAD:a.txt"), "a2");
  ok(&dir, "$NV commit . third >/dev/null");
  assert_eq!(ok(&dir, "$NV git show HEAD:a.txt"), "a3");
}

/// A file system that keeps writes in no order (APFS) may keep the index's log of a snapshot and
/// lose the workspace's file that named it: after the restart the index is ahead of the head, and
/// a file it calls unchanged is an edit the head does not have (`tools/crash-states.py`, the weak
/// model, `nv snapshot`).
#[test]
fn an_index_a_crash_left_ahead_of_the_head_is_made_the_heads_again() {
  let dir = workspace("crash-index-ahead");
  ok(&dir, "$NV status . --unrecorded >/dev/null && cp .nv/workspace .nv/ws.before");
  ok(&dir, "echo edited > d/x.txt && $NV snapshot . >/dev/null");
  // What the crash kept: the index and its log, the workspace's file as it was, a restart.
  ok(&dir, "mv .nv/ws.before .nv/workspace && echo a-boot-before-the-crash > .nv/index.boot && cp -a . ../crash-index-ahead-2");
  // `nv status`, which opens no store where the workspace is at its commit, as much as Git's.
  assert_eq!(ok(&dir, "$NV status . --unrecorded"), "M d/x.txt");
  let dir = dir.with_file_name("crash-index-ahead-2");
  assert_eq!(ok(&dir, "$NV git status --short"), "M d/x.txt");
  assert_eq!(ok(&dir, "$NV git diff --stat | tail -1"), "1 file changed, 1 insertion(+), 1 deletion(-)");
}

/// A restore killed while writing files leaves nothing recorded until it is finished. `nv status`
/// listed the half-written files as edits and said nothing of why, and the hook recorded nothing
/// and said nothing either, so a writer went on as if its writes were kept (sixteenth round).
#[test]
fn a_restore_cut_short_is_said_by_status_and_by_the_hook() {
  let dir = workspace("restore-cut-short-said");
  let full = std::fs::canonicalize(&dir).unwrap();
  ok(&dir, "$NV mark . A && echo a2 > a.txt && echo b2 > b.txt && $NV snapshot .");
  let _ = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . A");
  assert!(dir.join(".nv/restoring").exists(), "the restore was cut short");
  let (code, said) = code_of(&dir, "$NV status . --unrecorded");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("cut short") && said.contains("nv restore"), "status says so: {said}");
  // A tool writes a file: the hook cannot record it, and tells the session why.
  std::fs::write(dir.join("d/x.txt"), "by a tool\n").unwrap();
  let event = format!(
    r#"{{"hook_event_name":"PostToolUse","tool_name":"Edit","cwd":"{0}","tool_input":{{"file_path":"{0}/d/x.txt"}}}}"#,
    full.display()
  );
  let out = sh_with(&dir, "$NV hook claude", &event);
  assert!(out.status.success(), "{}", text(&out));
  let told: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("the hook says something: {}", text(&out)));
  let context = told["hookSpecificOutput"]["additionalContext"].as_str().unwrap_or_default();
  assert!(context.contains("cut short") && context.contains("nv restore"), "{context}");
  // Finished, the write the hook noted is recorded by the next snapshot.
  ok(&dir, "$NV restore . A");
  assert_eq!(ok(&dir, "cat a.txt d/x.txt"), "a1\nby a tool");
}

/// What `nv commit` refuses while a restore is cut short, `nv git add` and `nv git commit` refuse
/// too: the files are half the state gone to, and a commit of them would be neither what was nor
/// what was meant (nineteenth round: `nv git commit` published 68 files of the mark's and 232 of
/// the later state's). One that only looks says what it is looking at.
#[test]
fn nv_git_commits_nothing_while_a_restore_is_cut_short() {
  let dir = workspace("restore-cut-short-git-commit");
  ok(&dir, "$NV mark . A && echo a2 > a.txt && echo b2 > b.txt && $NV commit . later");
  let _ = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . A");
  assert!(dir.join(".nv/restoring").exists(), "the restore was cut short");
  let (code, said) = code_of(&dir, "echo edit >> d/x.txt && $NV git add -A");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("cut short") && said.contains("nv restore"), "{said}");
  let (code, said) = code_of(&dir, "$NV git commit -qam during");
  assert_eq!(code, 128, "{said}");
  let (code, said) = code_of(&dir, "$NV git status --short");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("cut short"), "{said}");
  assert_eq!(ok(&dir, "$NV git log --format=%s"), "later\nbase");
}

/// A restore cut short after it wrote back a file that had been removed, and the file edited
/// since: the restore that finishes it keeps the edit as a state of its own, as it keeps any file
/// changed since, and does not take the file for one nv does not track (nineteenth round: it
/// refused, and the only way on was to move the writer's file out of the workspace).
#[test]
fn a_restore_cut_short_finishes_over_a_file_it_wrote_back_and_that_was_edited() {
  let dir = workspace("restore-cut-short-wrote-back");
  ok(&dir, "$NV mark . A && rm a.txt b.txt && $NV snapshot .");
  let _ = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . A");
  assert!(dir.join(".nv/restoring").exists(), "the restore was cut short");
  let (code, said) = code_of(&dir, "echo writer >> a.txt && $NV restore . A");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "cat a.txt b.txt"), "a1\nb1");
  assert!(!dir.join(".nv/restoring").exists());
  // The edit is kept, in the state the finished restore names.
  let kept = id_of(said.split("kept as").nth(1).unwrap_or_else(|| panic!("names what it kept: {said}")));
  ok(&dir, &format!("$NV restore . {kept}"));
  assert_eq!(ok(&dir, "cat a.txt"), "a1\nwriter");
}

/// A write reported while another command's snapshot was between reading the reports and
/// forgetting them was forgotten with them: the hook took the lock after it, found no report,
/// and returned with its file unrecorded, behind a watcher too (sixteenth round). Only what a
/// snapshot read is forgotten.
#[test]
fn a_write_reported_during_a_snapshot_is_not_forgotten() {
  let dir = workspace("reported-during-snapshot");
  let full = std::fs::canonicalize(&dir).unwrap();
  let event = format!(
    r#"{{"hook_event_name":"PostToolUse","tool_name":"Edit","cwd":"{0}","tool_input":{{"file_path":"{0}/b.txt"}}}}"#,
    full.display()
  );
  for (first, look) in [("echo a2 > a.txt && $NV record . a.txt && ", "--recorded"), ("", "--recorded"), ("echo a3 > a.txt && ", "")] {
    ok(
      &dir,
      &format!(
        "{first}(NV_PAUSE_AT=snapshot-looked $NV snapshot . {look} >/dev/null) & sleep 1 && echo new >> b.txt && echo '{event}' | $NV hook claude && wait"
      ),
    );
    assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "", "after `{first}` and a snapshot {look}, the hook recorded b.txt");
  }
}

/// Dogfooding: after `nv import`, `nv checkout <store> main <dir>` was "unknown revision", as
/// was the short id `git log` prints, and nothing said what would be taken. The branch the
/// repository is on is named in the store as HEAD is, the import says how to check it out, and
/// a revision that is not known says what is.
#[test]
fn an_imported_branch_is_a_revision_checkout_takes() {
  let dir = fresh("import-names");
  ok(
    &dir,
    "git init -q -b main repo && cd repo && echo a > a.txt && git add -A && git -c user.name=a -c user.email=a@example.com commit -qm one",
  );
  let said = ok(&dir, "$NV import repo store");
  assert!(said.contains("nv checkout store HEAD <dir>") || said.contains("nv checkout store main <dir>"), "{said}");
  assert_eq!(ok(&dir, "$NV checkout store main ws >/dev/null && cat ws/a.txt"), "a");
  let out = sh_with(&dir, "$NV checkout store $(git -C repo rev-parse --short HEAD) ws2", "");
  assert_eq!(out.status.code(), Some(2));
  let said = text(&out);
  assert!(said.contains("in full") && said.contains("HEAD") && said.contains("main"), "{said}");
}

/// `nv status` lists what is not committed, recorded in a snapshot or not, against the last
/// commit; `--unrecorded` lists only what no snapshot has yet (dogfooding: with a watcher, status
/// was nearly always empty, and said nothing of the edits waiting to be committed).
#[test]
fn status_lists_what_is_not_committed_and_unrecorded_what_no_snapshot_has() {
  let dir = workspace("status-committed");
  ok(&dir, "echo a2 > a.txt && echo c1 > c.txt && rm d/x.txt && $NV snapshot . >/dev/null");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "M a.txt\nA c.txt\nD d/x.txt", "recorded, not committed");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "", "every change is in a snapshot");
  // On disk and in no snapshot: listed by both. A recorded file put back as committed is no change.
  ok(&dir, "echo b2 > b.txt && echo a1 > a.txt && echo c2 > c.txt");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "M b.txt\nA c.txt\nD d/x.txt");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "M a.txt\nM b.txt\nM c.txt");
  // A file recorded as gone and written again as it was committed is no change either; one
  // recorded as added and removed again is nothing.
  ok(&dir, "$NV snapshot . >/dev/null && echo x1 > d/x.txt && rm c.txt");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "M b.txt");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "D c.txt\nA d/x.txt");
  ok(&dir, "$NV commit . 'b2' >/dev/null");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null; $NV status . --unrecorded 2>/dev/null"), "");
  // Only one option, and only that one.
  let (code, said) = code_of(&dir, "$NV status . --recorded");
  assert!(code != 0 && said.contains("unknown option `--recorded`"), "{said}");
}

/// On a file system that folds case, a path is spelled as the index has it where the index has
/// it, and as the disk has it where it is new, however a writer reported it (eleventh round,
/// "Wrong history"): a directory renamed only in case, a file reported in other letters, a file
/// replaced by a directory of another spelling. Git with `core.ignorecase` keeps the same. Only
/// where the file system folds case; elsewhere these are other names.
#[test]
fn on_a_file_system_that_folds_case_a_path_keeps_one_spelling_however_it_is_reported() {
  let dir = workspace("fold-spelling");
  if ok(&dir, "test -e A.TXT && echo yes || echo no") != "yes" {
    return;
  }
  let tree = |dir: &Path| ok(dir, "$NV git ls-tree -r --name-only HEAD | tr '\\n' ' '");
  // A directory renamed only in case, and a file new in it: one directory, as the index spells it.
  ok(&dir, "mv d tmp && mv tmp D && echo n > D/n.txt && $NV commit . 'n in D' >/dev/null");
  assert_eq!(tree(&dir), "a.txt b.txt d/n.txt d/x.txt", "by a walk");
  // The same, reported in other letters, then recorded from the report alone.
  ok(&dir, "echo m > D/m.txt && $NV record . D/m.txt && $NV commit . 'm in D' --recorded >/dev/null");
  assert_eq!(tree(&dir), "a.txt b.txt d/m.txt d/n.txt d/x.txt", "by a report");
  // Through the hook, a path in other letters at every level.
  let full = std::fs::canonicalize(&dir).unwrap();
  ok(&dir, "echo l > d/l.txt");
  let event = format!(
    r#"{{"hook_event_name":"PostToolUse","tool_name":"Edit","cwd":"{0}","tool_input":{{"file_path":"{0}/D/L.TXT"}}}}"#,
    full.display()
  );
  assert!(sh_with(&dir, "$NV hook claude", &event).status.success());
  ok(&dir, "$NV commit . 'l in d' --recorded >/dev/null");
  assert_eq!(tree(&dir), "a.txt b.txt d/l.txt d/m.txt d/n.txt d/x.txt", "by the hook");
  // A file new to the index, reported in other letters than it has on disk: the disk's.
  ok(&dir, "echo c > c.txt && $NV record . C.TXT && $NV commit . 'c' --recorded >/dev/null");
  assert_eq!(tree(&dir), "a.txt b.txt c.txt d/l.txt d/m.txt d/n.txt d/x.txt", "a new file, as on disk");
  // A tracked file replaced by a directory of another spelling, reported by the file in it.
  ok(&dir, "rm b.txt && mkdir B.TXT && echo x > B.TXT/x && $NV record . B.TXT/x && $NV commit . 'b is a directory' --recorded >/dev/null");
  assert_eq!(tree(&dir), "B.TXT/x a.txt c.txt d/l.txt d/m.txt d/n.txt d/x.txt", "the file is gone");
  // What was committed can be checked out again, every path once.
  ok(&dir, &format!("$NV fork . {}", dir.with_file_name("agent-fold-spelling-fork").display()));
  assert_eq!(ok(&dir, "$NV git status --porcelain; $NV status . 2>/dev/null"), "");
}

/// On a file system that folds case, Git compares each name it walks to `.git` without case, and
/// passes `.GIT` over: `git add .` adds the rest of its directory and exits 0. nv listed it and
/// refused to add it (thirteenth round, which took Git to pass over the whole directory; macOS
/// CI's Git 2.56 adds the rest). Real Git, in a twin directory, is the oracle; only where the
/// file system folds case.
#[test]
fn on_a_file_system_that_folds_case_a_name_dot_git_in_capitals_is_passed_over() {
  let top = fresh("fold-dot-git");
  if ok(&top, "touch probe && test -e PROBE && echo yes || echo no") != "yes" {
    return;
  }
  let make = "echo a > a.txt && mkdir -p sub/deeper && echo x > sub/f && echo y > sub/deeper/g && printf 'gitdir: nowhere\n' > sub/.GIT";
  ok(
    &top,
    &format!("mkdir by-git by-nv && cd by-git && git init -q -b main . && {make} && cd ../by-nv && $NV git init -q -b main . && {make}"),
  );
  let said = |git: &str, dir: &str| {
    ok(&top.join(dir), &format!("{git} status --porcelain; {git} add . 2>&1; echo \"add: $?\"; {git} status --porcelain"))
  };
  assert_eq!(said("$NV git", "by-nv"), said("git", "by-git"));
}

/// There, a name given to `git add` in other letters than the disk and the index have it is no
/// file Git's walk finds: nothing is added, and Git says nothing, a link at `.gitmodules` named so
/// among them (mizchi/newvcs#64: nv refused that one). Real Git, in a twin directory, is the oracle.
#[test]
fn on_a_file_system_that_folds_case_add_passes_over_a_name_in_other_letters() {
  let top = fresh("fold-add");
  if ok(&top, "touch probe && test -e PROBE && echo yes || echo no") != "yes" {
    return;
  }
  let make = "echo a > a.txt && mkdir sub && echo s > sub/s.txt";
  ok(
    &top,
    &format!(
      "mkdir by-git by-nv && cd by-git && git init -q -b main . && {make} && git add . && git commit -qm one && cd ../by-nv && $NV git init -q -b main . && {make} && $NV git add . && $NV git commit -qm one"
    ),
  );
  let said = |git: &str, dir: &str| {
    ok(
      &top.join(dir),
      &format!(
        "echo b > a.txt; echo n > new.txt; mkdir dir; echo d > dir/d.txt; echo t >> sub/s.txt; ln -s a.txt .gitmodules
         for name in .GITMODULES A.TXT NEW.TXT DIR SUB SUB/s.txt 'NEW.TXT a.txt'; do
           echo \"== $name\"; {git} add $name 2>&1; echo \"exit $?\"; {git} status --porcelain; {git} reset -q
         done"
      ),
    )
  };
  assert_eq!(said("$NV git", "by-nv"), said("git", "by-git"));
}

/// A hook given a path that is not there, below a file, through a link or past a link that
/// leads nowhere records nothing it was not told of and takes nothing out of the state (fifteenth
/// round, once and not made again); in a workspace with no commit, the first state it makes
/// holds what it was told of, and the rest is still to be recorded.
#[test]
fn a_hook_given_a_path_that_is_not_there_takes_nothing_out() {
  let dir = workspace("hook-nothing-there");
  ok(&dir, "ln -s d l && ln -s nowhere dangling && $NV commit . links >/dev/null");
  let full = std::fs::canonicalize(&dir).unwrap();
  for path in ["nosuch.txt", "d/nosuch/deeper.txt", "a.txt/inside", "l/x.txt", "l/nosuch", "dangling/x", "d"] {
    let event = format!(
      r#"{{"hook_event_name":"PostToolUse","tool_name":"Edit","cwd":"{0}","tool_input":{{"file_path":"{0}/{path}"}}}}"#,
      full.display()
    );
    assert!(sh_with(&dir, "$NV hook claude", &event).status.success(), "{path}");
    assert_eq!(ok(&dir, "$NV since . base 2>&1; $NV status . 2>/dev/null"), "nothing differs from base", "after {path}");
  }
  let fresh = fresh("hook-nothing-there-fresh");
  ok(&fresh, "$NV git init -q -b main . && echo a > a.txt && mkdir d && echo x > d/x.txt");
  let full = std::fs::canonicalize(&fresh).unwrap();
  let event = format!(
    r#"{{"hook_event_name":"PostToolUse","tool_name":"Edit","cwd":"{0}","tool_input":{{"file_path":"{0}/d/x.txt"}}}}"#,
    full.display()
  );
  assert!(sh_with(&fresh, "$NV hook claude", &event).status.success());
  assert_eq!(ok(&fresh, "$NV status . --unrecorded 2>/dev/null"), "A a.txt");
  ok(&fresh, "$NV commit . first >/dev/null");
  assert_eq!(ok(&fresh, "$NV git ls-tree -r --name-only HEAD | tr '\\n' ' '"), "a.txt d/x.txt");
}

/// A commit of part of what was recorded (`nv git add` of one file, `nv git commit`) leaves the
/// rest of it reported: a command that trusts reported writes still finds the other file's edit
/// (dogfooding: `nv commit --recorded` said "nothing to commit" with the edit on disk, which
/// `nv git status` showed).
#[test]
fn a_commit_of_part_of_what_was_recorded_keeps_the_rest_reported() {
  let dir = workspace("commit-part-of-recorded");
  ok(&dir, "echo a2 >> a.txt && echo b2 >> b.txt && $NV record . a.txt b.txt && $NV snapshot . --recorded >/dev/null");
  ok(&dir, "$NV git add a.txt && $NV git commit -q -m 'a only'");
  assert_eq!(ok(&dir, "$NV git status --short"), "M b.txt");
  ok(&dir, "$NV commit . 'b too' --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV git show --format=%s --name-status HEAD; $NV git status --short"), "b too\n\nM\tb.txt");
}

/// A run killed while it writes down what it found: the next commit does not take the
/// conditions for passed where `nv pending` cannot say they did (seventeenth round: the commit
/// skipped them, and `nv pending` said they were not run on it).
#[test]
fn a_run_killed_while_it_says_what_passed_is_run_again_or_said_whole() {
  let dir = workspace("run-said");
  ok(&dir, "printf '[checks.unit]\\nrun = \"true\"\\n' > nv.toml && $NV commit . init --no-checks >/dev/null && echo 2 > f");
  let _ = code_of(&dir, "NV_DIE_AT=run-said $NV commit . c");
  ok(&dir, "$NV commit . c");
  let pending = ok(&dir, "$NV pending .");
  let line = pending.lines().find(|line| line.contains("  c  ")).unwrap_or_default().to_string();
  assert!(line.contains("(passed unit)"), "{pending}");
}

/// Round 20: a restore cut short after it made a directory where a file or a link had been, for
/// the files of the state under it: the restore that finishes it refused the directory as
/// something nv does not track, and nothing could be recorded until it was moved away by hand.
#[test]
fn a_restore_cut_short_finishes_over_a_directory_it_made_where_a_file_was() {
  for (name, swap) in [("file", "rm -r d && echo file > d"), ("link", "rm -r d && ln -s nowhere d")] {
    let dir = workspace(&format!("restore-cut-short-made-dir-{name}"));
    ok(&dir, &format!("mkdir -p d/sub && echo 1 > d/sub/y && $NV mark . A && {swap} && $NV commit . swapped"));
    let _ = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . A");
    assert!(dir.join(".nv/restoring").exists(), "{name}: the restore was cut short");
    let (code, said) = code_of(&dir, "$NV restore . A");
    assert_eq!(code, 0, "{name}: {said}");
    assert_eq!(ok(&dir, "cat d/x.txt d/sub/y"), "x1\n1", "{name}");
    assert!(!dir.join(".nv/restoring").exists(), "{name}");
    ok(&dir, "$NV snapshot . >/dev/null");
  }
}

/// Round 20: a path that was a directory at the mark, a file in a later snapshot and is gone now
/// was listed as removed, though the mark never had a file there; and one that is a file now was
/// listed as changed.
#[test]
fn since_lists_only_files_the_mark_had_as_removed() {
  let dir = workspace("since-dir-file");
  ok(&dir, "mkdir q && echo 1 > q/r && $NV mark . m1 >/dev/null");
  ok(&dir, "rm -r q && echo f > q && $NV snapshot . >/dev/null && rm q");
  assert_eq!(ok(&dir, "$NV since . m1"), "D q/r");
  ok(&dir, "echo f > q");
  assert_eq!(ok(&dir, "$NV since . m1"), "A q\nD q/r");
}

#[test]
fn a_restore_that_takes_the_workspace_off_its_own_commits_says_which_and_how_back() {
  // Twentieth round (Y4): a mark made before the workspace was set back (`restore pushed`, or a
  // reset) still stands on what it was set back from; restoring it took the workspace off the
  // commits made since, which left `nv pending`, and nothing printed said so.
  let dir = workspace("restore-off-own-commits");
  ok(&dir, "echo A > a.txt && $NV commit . 'commit A' >/dev/null && $NV mark . m >/dev/null");
  ok(&dir, "$NV git reset -q --hard HEAD~1");
  ok(&dir, "echo B > b.txt && $NV commit . 'commit B' >/dev/null && echo C > c.txt && $NV commit . 'commit C' >/dev/null");
  let left = id_of(&ok(&dir, "$NV log . | tail -1"));
  let (code, said) = code_of(&dir, "$NV restore . m");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("commit B") && said.contains("commit C"), "the commits left are named: {said}");
  assert!(said.contains(&format!("nv restore <dir> {left}")), "and the way back to them: {said}");
  // The way back is one: the commits are under the workspace again, files and all.
  ok(&dir, &format!("$NV restore . {left}"));
  let pending = ok(&dir, "$NV pending .");
  assert!(pending.contains("commit B") && pending.contains("commit C"), "{pending}");
  assert_eq!(files(&dir), "./a.txt=a1 ./b.txt=B ./c.txt=C ./d/x.txt=x1");
}

/// A path reported whose directory is gone (a tool removed both) is a path inside the workspace,
/// and the paths reported with it are taken (twenty-first round: the whole report was refused,
/// and the write to the other file was missed by `--recorded`).
#[test]
fn a_reported_path_whose_directory_is_gone_is_taken_with_the_rest() {
  let dir = workspace("record-gone-dir");
  ok(&dir, "echo one > a.txt && $NV snapshot .");
  ok(&dir, "echo two > a.txt && $NV record . \"$PWD/a.txt\" \"$PWD/zz/gone\" && $NV record . zz2/gone2");
  let said = ok(&dir, "$NV snapshot . --recorded");
  assert!(!said.contains("nothing changed"), "{said}");
  assert_eq!(ok(&dir, "$NV since . '~1' --recorded"), "M a.txt");
  // Still refused: a path that goes out of the workspace through what is gone.
  let (code, said) = code_of(&dir, "$NV record . \"$PWD/zz/../../elsewhere\"");
  assert_ne!(code, 0, "{said}");
}

/// A path reported beyond a link answers for the link: the rest of the report is taken, and the
/// link is recorded as a link (twenty-first round's second run of its testers: the report was
/// refused whole, as "beyond a symbolic link").
#[test]
fn a_reported_path_beyond_a_link_answers_for_the_link() {
  let dir = workspace("record-beyond-link");
  ok(&dir, "mkdir -p e && echo x > e/f && $NV commit . 'e' >/dev/null");
  ok(&dir, "echo two > a.txt && rm -r e && ln -s nowhere e && $NV record . a.txt e/f/w.log");
  assert_eq!(ok(&dir, "$NV snapshot . --recorded >/dev/null && $NV since . base"), "M a.txt\nA e\nD e/f");
  // A link to a directory of the workspace: what was written through it is where it leads.
  ok(&dir, "mkdir real && echo r > real/f && $NV commit . 'real' >/dev/null && ln -s real via && echo r2 > real/f");
  ok(&dir, "$NV record . via/f && $NV snapshot . --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV since . '~1' --recorded"), "M real/f\nA via");
}

/// A restore cut short after a directory became a link to one outside the workspace: finished, it
/// looks at the link and not at what it leads to (twenty-second round: the file beyond the link was
/// read into the state said to keep what was on disk, and a restore and a commit published it).
#[test]
fn a_restore_finished_does_not_read_beyond_a_link() {
  let root = fresh("restore-finish-link");
  ok(&root, "mkdir elsewhere && echo outside > elsewhere/x.txt");
  let dir = root.join("ws");
  std::fs::create_dir_all(&dir).unwrap();
  ok(&dir, "$NV git init -q -b main . && echo a1 > a.txt && mkdir d && echo x1 > d/x.txt && $NV git add -A && $NV git commit -q -m base");
  let state = id_of(&ok(&dir, "echo a2 > a.txt && $NV snapshot ."));
  ok(&dir, "rm -r d && ln -s ../elsewhere d");
  let out = sh_with(&dir, &format!("NV_DIE_AT=restore-noted $NV restore . {state}"), "");
  assert!(common::killed(&out), "killed where the note is written: {:?} {}", out.status, text(&out));
  let finished = ok(&dir, &format!("$NV restore . {state}"));
  assert_eq!(ok(&dir, "cat d/x.txt"), "x1");
  assert_eq!(ok(&root, "cat elsewhere/x.txt"), "outside", "nothing beyond the link was written");
  // What was kept is the link, and nothing that was read through it.
  let kept =
    finished.split("kept as ").nth(1).map(|rest| rest.split_whitespace().next().unwrap().trim_end_matches(['.', ',', ')']).to_string());
  for id in kept.into_iter().chain(ok(&dir, "$NV log . | awk '{print $3}'").lines().map(str::to_string)) {
    let listed = sh_with(&dir, &format!("$NV since . {id} 2>&1; $NV git show {id}:d/x.txt 2>&1"), "");
    assert!(!String::from_utf8_lossy(&listed.stdout).contains("outside"), "{id}: {}", text(&listed));
    let back = sh_with(
      &root,
      &format!(
        "rm -rf kept && $NV checkout ws/.nv/store {id} kept >/dev/null 2>&1 && {{ [ -L kept/d ] || cat kept/d/x.txt 2>/dev/null; }}"
      ),
      "",
    );
    assert_ne!(String::from_utf8_lossy(&back.stdout), "outside\n", "the state {id} holds what was beyond the link");
  }
}

/// A command that only looks leaves a torn end of the store as it found it: only a command that
/// appends may cut one (twenty-third round: `status` and `since` cut it as they wrote a tree).
#[test]
fn a_look_leaves_a_torn_end_of_the_store_as_it_was() {
  let dir = workspace("look-torn");
  ok(&dir, "$NV mark . m >/dev/null && mkdir -p e/f && echo new > e/f/g && $NV snapshot . >/dev/null");
  let seg = dir.join(".nv/store/objects.seg");
  let mut torn = std::fs::read(&seg).unwrap();
  torn.extend_from_slice(b"TORN");
  std::fs::write(&seg, &torn).unwrap();
  for look in ["$NV status .", "$NV since . m", "$NV pending .", "$NV log ."] {
    let _ = sh_with(&dir, &format!("{look} >/dev/null 2>&1"), "");
    assert!(std::fs::read(&seg).unwrap() == torn, "`{look}` changed the store's segment");
  }
  // What it said is still what it says, and a command that records cuts the end.
  assert!(ok(&dir, "$NV since . m").contains("e/f/g"));
  ok(&dir, "echo more > a.txt && $NV snapshot . >/dev/null && $NV verify .nv/store");
}

/// A file saved while a snapshot looked (after it read the file, before it noted its times) was
/// noted with the save's times and the bytes from before: taken as unchanged from then on, the
/// edit was in no state and in no commit (twenty-third round).
#[test]
fn a_file_saved_while_a_snapshot_looks_is_seen_by_the_next() {
  let dir = workspace("saved-while-looking");
  ok(&dir, "echo first > a.txt && (NV_PAUSE_AT=snapshot-looked $NV snapshot . >/dev/null 2>&1 & sleep 1; echo second > a.txt; wait)");
  ok(&dir, "$NV snapshot . >/dev/null 2>&1; true");
  ok(&dir, "$NV commit . saved >/dev/null");
  assert_eq!(ok(&dir, "$NV git show HEAD:a.txt"), "second");
}

/// A link to a directory of the tree, there when the watcher started, was followed: the watcher
/// watched the directory under the link's name too, and when the link went it stopped watching
/// the directory. A file written there afterwards was reported by nobody, and `commit --recorded`
/// left it out (twenty-third round). Links are watched as links.
#[test]
fn a_link_removed_does_not_blind_the_watcher_to_its_directory() {
  let dir = workspace("watch-link-gone");
  ok(&dir, "ln -s d l && $NV git add -A && $NV git commit -q -m link && $NV watch . --start >/dev/null");
  ok(&dir, "sleep 0.3; rm l; sleep 0.3; echo new > d/new; sleep 0.3; $NV commit . w --recorded >/dev/null");
  let _ = sh_with(&dir, "$NV watch . --stop", "");
  assert_eq!(ok(&dir, "$NV git show --name-only --format= HEAD"), "d/new\nl");
}

/// Two names a file system that does not tell case apart takes for one are not committed side
/// by side: the server refuses such a commit, and the workspace could push nothing after it
/// (twenty-third round: `Case.txt` and `case.txt` in one commit, or `case.txt` beside a
/// `Case.txt` committed before, were refused by every push until the commit was undone by hand).
#[test]
fn names_that_fold_together_are_refused_when_committed_not_when_pushed() {
  let dir = workspace("fold-at-commit");
  std::fs::write(dir.join("Case.txt"), "upper\n").unwrap();
  if dir.join("case.txt").exists() {
    eprintln!("this file system takes Case.txt and case.txt for one name: nothing to test");
    return;
  }
  std::fs::write(dir.join("case.txt"), "lower\n").unwrap();
  let (code, said) = code_of(&dir, "$NV commit . both");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("Case.txt") && said.contains("case.txt"), "{said}");
  assert!(said.contains("Nothing was committed"), "{said}");
  // One of them, and it is committed; then the other beside it is refused in turn.
  std::fs::remove_file(dir.join("case.txt")).unwrap();
  ok(&dir, "$NV commit . upper");
  std::fs::write(dir.join("case.txt"), "lower\n").unwrap();
  let (code, said) = code_of(&dir, "$NV commit . lower");
  assert_ne!(code, 0, "{said}");
  // And a directory beside one spelled otherwise.
  std::fs::remove_file(dir.join("case.txt")).unwrap();
  std::fs::create_dir(dir.join("D")).unwrap();
  std::fs::write(dir.join("D/y.txt"), "y\n").unwrap();
  let (code, said) = code_of(&dir, "$NV commit . dir");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("`D`") && said.contains("`d`"), "{said}");
  // A change to a file that is already there is no new name, and is committed as before.
  std::fs::remove_dir_all(dir.join("D")).unwrap();
  std::fs::write(dir.join("Case.txt"), "changed\n").unwrap();
  ok(&dir, "$NV commit . changed");
}

/// Twenty-fourth round: a snapshot killed once it was the head and before its index was written
/// left nv believing in a new file the index never learnt of. Removed, it was never seen to go:
/// `status` listed it, and every commit after it failed on its name.
#[test]
fn a_snapshot_killed_before_its_index_leaves_no_file_believed_in() {
  let dir = workspace("snapshot-killed-index");
  let (code, said) = code_of(&dir, "mkdir -p d/e && echo f > d/e/f.txt && NV_DIE_AT=snapshot-head-saved $NV snapshot .");
  assert_ne!(code, 0, "{said}");
  ok(&dir, "rm -r d/e && echo a2 > a.txt");
  ok(&dir, "$NV commit . next >/dev/null");
  assert_eq!(ok(&dir, "$NV status ."), "");
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), "a.txt\nb.txt\nd/x.txt");
}

/// A reviewer of the pull request: two snapshots killed one after the other before their index was
/// written. The second noted only its own entries for the index to take, and the first's new file,
/// which no look had saved to the index, was forgotten: removed, its going was never seen, and the
/// commit after published it.
#[test]
fn two_snapshots_killed_before_their_index_forget_no_file() {
  let dir = workspace("snapshots-killed-twice");
  for name in ["xxxx", "yyyy"] {
    let (code, said) =
      code_of(&dir, &format!("echo {name} > {name} && $NV record . {name} && NV_DIE_AT=snapshot-head-saved $NV snapshot . --recorded"));
    assert_ne!(code, 0, "{said}");
  }
  ok(&dir, "rm xxxx && $NV commit . two >/dev/null");
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), "a.txt\nb.txt\nd/x.txt\nyyyy");
  assert_eq!(ok(&dir, "$NV status ."), "");
}

/// A reviewer of the pull request: a second snapshot killed after it noted what the index is to
/// say and before the head moved left a note that names the snapshot the head did not become; the
/// note of the first, which the head still is, was gone, and the first's new file was forgotten,
/// its going never seen.
#[test]
fn a_second_snapshot_killed_before_the_head_moved_forgets_no_file() {
  let dir = workspace("killed-before-head");
  let (code, said) = code_of(&dir, "echo xxxx > xxxx && $NV record . xxxx && NV_DIE_AT=snapshot-head-saved $NV snapshot . --recorded");
  assert_eq!(code, 137, "{said}");
  let (code, said) = code_of(&dir, "echo yyyy > yyyy && $NV record . yyyy && NV_DIE_AT=snapshot-ahead-noted $NV snapshot . --recorded");
  assert_eq!(code, 137, "{said}");
  ok(&dir, "rm xxxx && $NV commit . three >/dev/null");
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), "a.txt\nb.txt\nd/x.txt\nyyyy");
  assert_eq!(ok(&dir, "$NV status ."), "");
}

/// A reviewer of the pull request, after the test above: the second snapshot changed the file the
/// first had added (its removal), and the note it wrote kept nothing of the first's for that path.
/// Killed before the head moved, the head was still the first snapshot, which has the file, and
/// the index knew nothing of it: its removal was never seen, and the commit published it.
#[test]
fn a_second_snapshot_of_the_same_file_killed_before_the_head_moved_forgets_nothing() {
  let dir = workspace("killed-before-head-same");
  let (code, said) = code_of(&dir, "echo xxxx > xxxx && $NV record . xxxx && NV_DIE_AT=snapshot-head-saved $NV snapshot . --recorded");
  assert_eq!(code, 137, "{said}");
  let (code, said) = code_of(&dir, "rm xxxx && $NV record . xxxx && NV_DIE_AT=snapshot-ahead-noted $NV snapshot . --recorded");
  assert_eq!(code, 137, "{said}");
  ok(&dir, "$NV commit . three >/dev/null");
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), "a.txt\nb.txt\nd/x.txt");
  assert_eq!(ok(&dir, "$NV status ."), "");
}

/// Found hunting `a_command_killed_at_any_moment_leaves_a_workspace_that_works`: a snapshot killed
/// after its head and before its index left the note of what the index is to say; the next
/// snapshot found nothing new and kept the note, and the commit then moved the head off the
/// commit the note is for. The index was the one from before the killed snapshot, and `status`
/// called the files it had recorded changed.
#[test]
fn a_commit_after_a_killed_snapshot_and_nothing_new_leaves_nothing_changed() {
  let dir = workspace("killed-then-nothing");
  let (code, said) = code_of(&dir, "echo a2 >> a.txt && NV_DIE_AT=snapshot-head-saved $NV snapshot .");
  assert_eq!(code, 137, "{said}");
  ok(&dir, "$NV snapshot . && $NV commit . after >/dev/null");
  assert_eq!(ok(&dir, "$NV status . --unrecorded 2>/dev/null"), "");
  assert_eq!(ok(&dir, "$NV status . 2>/dev/null"), "");
  assert!(!dir.join(".nv/index-ahead").exists(), "the note outlived the head it was for");
}

/// A reviewer of the pull request: what a restore checks for conflict markers was read through a
/// link. One to a FIFO waited for ever; one to `/dev/zero` grew until memory ran out. A link is
/// looked at as a link.
#[test]
fn a_restore_does_not_read_through_a_link_for_markers() {
  let dir = fresh("restore-link-fifo");
  ok(&dir, "git init -q -b main seed && (cd seed && echo a > a && git add -A && git commit -q -m C) && $NV git clone -q seed ws");
  let ws = dir.join("ws");
  ok(&ws, "echo d > dfile && $NV commit . D >/dev/null && mkfifo ../fifo && ln -s \"$PWD/../fifo\" x && $NV mark . S >/dev/null");
  let _ = code_of(&ws, "$NV restore . pushed");
  // Stopped after 20 seconds by an alarm (`timeout` is not on macOS): 142 is a process SIGALRM ended.
  let (code, said) = code_of(&ws, "perl -e 'alarm shift; exec @ARGV' 20 $NV restore . S");
  assert_ne!(code, 142, "the restore waited on what the link points at: {said}");
  assert_eq!(code, 0, "{said}");
  assert!(ok(&ws, "ls -l x").contains("->"), "the link is back as a link");
}

/// Twenty-fourth round: a restore cut short before it wrote anything, a file the state has as it
/// is edited meanwhile, and the restore finished: the edit was neither restored nor in any state,
/// though the restore said what was on disk was kept. Finishing records it, as beginning would.
#[test]
fn an_edit_made_while_a_restore_was_cut_short_is_kept() {
  let dir = workspace("restore-cut-edit");
  ok(&dir, "echo a2 > a.txt && $NV mark . s1 >/dev/null && echo a3 > a.txt && $NV mark . s2 >/dev/null");
  let _ = code_of(&dir, "NV_DIE_AT=restore-noted $NV restore . s1");
  ok(&dir, "echo edited meanwhile > b.txt");
  ok(&dir, "$NV restore . s1 >/dev/null");
  assert_eq!(ok(&dir, "cat a.txt b.txt"), "a2\nedited meanwhile", "the restore puts back the state's files, and leaves the edit");
  let named = ok(&dir, "$NV log . | awk '{print $3}' | sort -u");
  let mut found = false;
  for (n, id) in named.lines().enumerate() {
    // A destination of this run's own, and the checkout's word that it made it, before what is in
    // it counts (a review of the pull request: a directory left by an earlier run was refused,
    // and its stale file read as found).
    let to = format!("../restore-cut-co-{}-{n}", std::process::id());
    let back = sh_with(
      &dir,
      &format!("rm -rf {to} && $NV checkout .nv/store {id} {to} >/dev/null 2>&1 && cat {to}/b.txt; s=$?; rm -rf {to}; exit $s"),
      "",
    );
    if back.status.success() && String::from_utf8_lossy(&back.stdout) == "edited meanwhile\n" {
      found = true;
    }
  }
  assert!(found, "the edit is in a state the log names:\n{named}");
}

/// The twenty-seventh round: `nv fork` of a workspace whose store is inside it, killed while it
/// copied, left its copy going on: files kept coming into the fork after the command was gone.
/// Since the twenty-ninth, the copy is made beside the target and put there whole: killed, the
/// target is not there, and the next fork clears what was left and is made.
#[test]
fn a_fork_killed_while_it_copies_stops_copying() {
  let dir = fresh("fork-killed");
  ok(
    &dir,
    "mkdir main && cd main && $NV git init -q -b main . && for d in $(seq 0 39); do mkdir d$d && for f in $(seq 0 249); do echo $f > d$d/f$f; done; done && $NV git add -A && $NV git commit -q -m base",
  );
  let said = ok(
    &dir,
    "($NV fork main copy >/dev/null 2>&1 & echo $! > pid; wait) & n=0; while [ ! -s pid ] || [ $(find .copy.nv-fork-* copy -type f 2>/dev/null | wc -l) -lt 200 ]; do n=$((n+1)); [ $n -gt 200000 ] && break; done; kill -9 $(cat pid); sleep 0.5; a=$(find .copy.nv-fork-* copy -type f 2>/dev/null | wc -l); sleep 1; b=$(find .copy.nv-fork-* copy -type f 2>/dev/null | wc -l); echo $a $b",
  );
  let counts: Vec<usize> = said.split_whitespace().filter_map(|n| n.parse().ok()).collect();
  assert_eq!(counts.len(), 2, "{said}");
  assert_eq!(counts[0], counts[1], "files kept coming after the kill");
  // On macOS the copy is one call (`clonefile`), made whole or not at all. Elsewhere it is copied
  // file by file, and stops half way, beside the target.
  if cfg!(target_os = "linux") {
    assert!(counts[0] < 10_000, "the copy went on to the end after the kill: {said}");
    assert!(!dir.join("copy").exists(), "a fork killed is not at its name");
  } else if dir.join("copy").exists() {
    // The one call can be done, and the fork put at its name, before the kill reaches it: then
    // it is a whole workspace, and is taken away to fork there again.
    ok(&dir, "$NV status copy >/dev/null && rm -rf copy");
  }
  // Forking there again clears what was left, and makes the fork.
  ok(&dir, "rm -f pid && $NV fork main copy >/dev/null && $NV status copy >/dev/null");
  assert_eq!(ok(&dir, "ls -a | grep -c nv-fork || true"), "0");
}

/// A review of the pull request: the note of a push that landed, kept after its catching up was
/// refused, outlived `nv remote` to another ref. There it hid the commit from `nv pending`, though
/// the new ref had never seen it. A ref of its own is asked about afresh.
#[test]
fn what_landed_on_one_ref_is_not_taken_as_pushed_to_another() {
  let dir = workspace("landed-other-ref");
  ok(&dir, "echo c > c.txt && $NV commit . c >/dev/null");
  ok(&dir, "awk '/^base /{print $2}' .nv/workspace > .nv/landed-apart");
  assert!(ok(&dir, "$NV pending .").contains("nothing committed here"), "the note stands for what landed");
  ok(&dir, "$NV remote . http://127.0.0.1:9/o/elsewhere main >/dev/null");
  let pending = ok(&dir, "$NV pending .");
  assert!(pending.contains("  c  ") || pending.contains(" c "), "{pending}");
  assert!(!dir.join(".nv/landed-apart").exists());
}

/// A review of the pull request, after the test above: killed once the workspace followed the new
/// ref and before the note went, the note of what landed on the old one hid the commit from
/// `pending` on the new one. The note names the ref it is of.
#[test]
fn what_landed_on_one_ref_is_not_taken_as_pushed_to_another_after_a_kill() {
  let dir = workspace("landed-other-ref-killed");
  ok(&dir, "echo c > c.txt && $NV commit . c >/dev/null");
  ok(&dir, "awk '/^base /{print $2}' .nv/workspace > .nv/landed-apart");
  assert!(ok(&dir, "$NV pending .").contains("nothing committed here"), "the note stands for what landed");
  // Its code said by the shell, which waits for it (one that runs it in its own place is killed with it).
  let (_, said) = code_of(&dir, "NV_DIE_AT=remote-set $NV remote . http://127.0.0.1:9/o/elsewhere main; echo \"exit $?\"");
  assert!(said.contains("exit 137"), "killed where it was meant to be: {said}");
  let pending = ok(&dir, "$NV pending .");
  assert!(pending.contains("  c  ") || pending.contains(" c "), "{pending}");
}

/// A review of the pull request: a file saved while a restore was writing was kept before it was
/// written over, but the restore's note still named the state from before; killed after, the
/// restore finished from the note said that older state was what it kept, and the edit was in
/// none it named. The note names the state that has the edit.
#[test]
fn a_restore_killed_after_keeping_an_edit_made_while_it_wrote_names_what_it_kept() {
  let dir = workspace("restore-late-edit-killed");
  ok(&dir, "echo a2 > a.txt && $NV mark . s1 >/dev/null && echo a3 > a.txt && $NV mark . s2 >/dev/null");
  let _ = code_of(
    &dir,
    "(NV_PAUSE_AT=restore-noted NV_DIE_AT=restore-written $NV restore . s1 >/dev/null 2>&1 & sleep 1; echo late > a.txt; wait)",
  );
  assert_eq!(ok(&dir, "cat a.txt"), "a2", "the restore wrote over the edit, and was killed after");
  let said = ok(&dir, "$NV restore . s1 2>&1");
  let kept = said.split("kept as ").nth(1).and_then(|rest| rest.split_whitespace().next()).expect(&said).to_string();
  let to = format!("../late-edit-kept-{}", std::process::id());
  let shown = ok(&dir, &format!("rm -rf {to} && $NV checkout .nv/store {kept} {to} >/dev/null && cat {to}/a.txt; rm -rf {to}"));
  assert_eq!(shown, "late", "the state the restore says it kept has the edit: {said}");
}

/// Fifty-sixth round: a link a writer made where a directory of the tree stood, while a restore
/// was between looking and writing, made way for the files the restore wrote below it, and was in
/// no state. A named pipe made at a path the restore writes or removes was taken away too, though
/// one there before the restore began is refused. The link is kept before it makes way; the pipe
/// is left as it is, and named.
#[test]
fn what_a_writer_makes_on_the_way_while_a_restore_runs_is_kept_or_left() {
  use std::os::unix::fs::FileTypeExt;
  for (n, before) in ["echo new > e/x.txt", "rm -r e"].iter().enumerate() {
    let dir = workspace(&format!("restore-link-made-{n}"));
    let elsewhere = dir.parent().unwrap().join(format!("restore-link-elsewhere-{n}"));
    let _ = std::fs::remove_dir_all(&elsewhere);
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::write(elsewhere.join("keep"), "E\n").unwrap();
    ok(&dir, &format!("mkdir e && echo old > e/x.txt && $NV mark . s1 >/dev/null && {before} && $NV mark . s2 >/dev/null"));
    let link = format!("rm -rf e && ln -s {} e", elsewhere.display());
    let (_, said) = code_of(&dir, &format!("(NV_PAUSE_AT=restore-noted $NV restore . s1 2>&1 & sleep 1; {link}; wait)"));
    assert_eq!(std::fs::read_to_string(elsewhere.join("keep")).unwrap(), "E\n", "nothing written beyond the link: {said}");
    let kept =
      said.split("kept as ").nth(1).and_then(|rest| rest.split_whitespace().next()).expect(&said).trim_end_matches('.').to_string();
    let to = dir.parent().unwrap().join(format!("restore-link-kept-{n}"));
    let _ = std::fs::remove_dir_all(&to);
    ok(&dir, &format!("$NV checkout .nv/store {kept} {} >/dev/null", to.display()));
    let target = std::fs::read_link(to.join("e")).map(|t| t.display().to_string()).unwrap_or_default();
    assert_eq!(target, elsewhere.display().to_string(), "the link is in the state the restore kept: {said}");
    let _ = std::fs::remove_dir_all(&to);
    let _ = std::fs::remove_dir_all(&elsewhere);
  }
  for (n, before) in
    ["echo old > p && $NV mark . s1 >/dev/null && echo new > p", "$NV mark . s1 >/dev/null && echo new > p"].iter().enumerate()
  {
    let dir = workspace(&format!("restore-pipe-made-{n}"));
    ok(&dir, &format!("{before} && $NV mark . s2 >/dev/null"));
    let (code, said) = code_of(&dir, "(NV_PAUSE_AT=restore-noted $NV restore . s1 2>&1 & sleep 1; rm p && mkfifo p; wait)");
    assert!(std::fs::symlink_metadata(dir.join("p")).is_ok_and(|meta| meta.file_type().is_fifo()), "the pipe is left: {said}");
    assert!(said.contains("p ("), "and named: {code} {said}");
  }
}

/// Fifty-sixth round: a restore that ran out of space after it had written some files said only
/// "No space left on device", as a refusal that had done nothing would. It says that it was cut
/// short, how it is finished, and which state has what was on disk.
#[test]
fn a_restore_that_fails_after_writing_says_it_was_cut_short() {
  let dir = workspace("restore-fails-part-way");
  ok(&dir, "echo whole > big && echo small > a.txt && $NV mark . s1 >/dev/null");
  let was = id_of(&ok(&dir, "rm big && echo edited > a.txt && $NV mark . s2"));
  // Once it has looked: a pipe where `big` is to be written, which it leaves, and the note of what
  // it left as it was cannot be written (a directory where the file is stands in for a full disk).
  let (code, said) = code_of(
    &dir,
    "(NV_PAUSE_AT=restore-noted $NV restore . s1 2>&1; echo \"exit $?\") & sleep 1; mkfifo big && rm -f .nv/journal && mkdir .nv/journal; wait",
  );
  assert!(!said.contains("exit 0"), "{code} {said}");
  assert!(said.contains("cut short") && said.contains("nv restore"), "{said}");
  assert!(said.contains(&was), "names the state that has what was on disk: {said}");
  assert_eq!(ok(&dir, "cat a.txt"), "small", "it wrote what it could");
  ok(&dir, "rmdir .nv/journal && rm big && $NV restore . s1 >/dev/null");
  assert_eq!(ok(&dir, "cat big"), "whole");
}

/// Twenty-ninth round: a commit whose write of the index's log failed part-way (a full disk,
/// here a limit on how long a file may grow) left the part it wrote, and the next command
/// appended after it. Torn after five bytes, the record after it was read as a path nobody had
/// (`D "\002\010\000\000\000d/f"`) and every later commit refused it; torn after three, the
/// records after it were not read and a committed file was called changed. A write that fails
/// leaves the log as it was, and one torn by a kill is cut by the next that appends.
#[test]
fn an_index_write_that_fails_part_way_leaves_the_log_as_it_was() {
  if code_of(Path::new("."), "python3 -c 'import resource'").0 != 0 {
    return;
  }
  for torn in [3, 5, 40] {
    let dir = workspace(&format!("index-torn-{torn}"));
    // Each edit older than 20 ms when it is committed, as on a slower machine (macOS in CI): then
    // nothing is left in doubt for the next look to note, and the first write of the commit below
    // would be its new content's, to the store, not the index's.
    ok(&dir, "for k in 1 2 3 4 5 6; do echo v$k >> a.txt; sleep 0.05; $NV commit . c$k > /dev/null; done");
    let limited = format!(
      "n=$(wc -c < .nv/index.log) && python3 -c 'import resource, os, signal, sys; L = int(sys.argv[1]); \
       signal.signal(signal.SIGXFSZ, signal.SIG_IGN); resource.setrlimit(resource.RLIMIT_FSIZE, (L, L)); \
       os.execv(sys.argv[2], sys.argv[2:])' $((n + {torn})) $NV commit . torn"
    );
    // A file whose time alone changed is read by the commit's look and noted as it is, and that
    // note is the first thing the commit writes, wherever the machine's timing left the last one.
    let (code, said) = code_of(&dir, &format!("touch -t 200101010000 a.txt && echo again >> b.txt && {limited}"));
    assert_ne!(code, 0, "the limit was meant to stop the write ({torn}): {said}");
    assert!(said.contains("cannot write the workspace index"), "{said}");
    ok(&dir, "echo more >> d/x.txt && $NV commit . next");
    assert_eq!(ok(&dir, "$NV status . | { grep -v '^looked' || true; }"), "", "torn after {torn} bytes");
    assert_eq!(ok(&dir, "$NV git diff --stat"), "", "torn after {torn} bytes");
    assert_eq!(ok(&dir, "$NV git show --stat --format=%s HEAD | grep -v '^ [0-9]* file'"), "next\n\n b.txt   | 1 +\n d/x.txt | 1 +");
    // Torn by a kill, which nothing cuts back: the next command that appends cuts it.
    let log = std::fs::read(dir.join(".nv/index.log")).unwrap();
    let mut torn_log = log.clone();
    torn_log.extend_from_slice(&[2, 8, 0, 0, 0, b'd', b'/', b'f'][..torn.min(8)]);
    std::fs::write(dir.join(".nv/index.log"), &torn_log).unwrap();
    ok(&dir, "echo last >> a.txt && $NV commit . last && echo later >> b.txt && $NV commit . later");
    assert_eq!(ok(&dir, "$NV status . | { grep -v '^looked' || true; }"), "", "torn by a kill after {torn} bytes");
    assert_eq!(ok(&dir, "$NV git diff --stat"), "", "torn by a kill after {torn} bytes");
  }
}

/// Twenty-ninth round: a fork killed while it linked the store's files left a workspace whose
/// store was not one, and `nv fork` again said only that the directory existed. A fork is made
/// beside its target and put there whole: killed, it leaves no target, and the next fork there
/// clears what it left and is made.
#[test]
fn a_fork_killed_before_it_is_done_leaves_nothing_at_its_name() {
  let dir = workspace("fork-killed-whole");
  let _ = std::fs::remove_dir_all(dir.parent().unwrap().join("fork-killed-whole-copy"));
  ok(&dir, "echo edit >> a.txt");
  let (code, said) = code_of(&dir, "NV_DIE_AT=fork-made $NV fork . ../fork-killed-whole-copy");
  assert_ne!(code, 0, "{said}");
  let copy = dir.parent().unwrap().join("fork-killed-whole-copy");
  assert!(!copy.exists(), "nothing at the name of a fork that was killed");
  let left: Vec<String> = std::fs::read_dir(dir.parent().unwrap())
    .unwrap()
    .flatten()
    .map(|entry| entry.file_name().to_string_lossy().into_owned())
    .filter(|name| name.starts_with(".fork-killed-whole-copy.nv-fork-"))
    .collect();
  assert!(!left.is_empty(), "what it was making is beside, under a name that says what it is: {left:?}");
  ok(&dir, "$NV fork . ../fork-killed-whole-copy");
  assert_eq!(ok(&copy, "cat a.txt && $NV status . | head -1"), "a1\nedit\nM a.txt");
  assert!(
    !std::fs::read_dir(dir.parent().unwrap())
      .unwrap()
      .flatten()
      .any(|e| e.file_name().to_string_lossy().starts_with(".fork-killed-whole-copy.nv-fork-")),
    "what the killed fork left is cleared by the next"
  );
  let _ = std::fs::remove_dir_all(&copy);
}

/// Twenty-ninth round: with nothing watching the workspace, `nv pending --wait` said "settled:
/// what is recorded is committed" of a workspace with an edit on disk that was neither recorded
/// nor committed; docs/agents.md says it says whether what is on disk is committed. Unwatched,
/// it looks at the disk, and says what is there that is not recorded.
#[test]
fn waiting_unwatched_says_what_on_disk_is_not_recorded() {
  let dir = workspace("wait-unwatched");
  ok(
    &dir,
    "printf '[checks.unit]\\nrun = \"true\"\\ntimeout = 30\\n\\n[commit]\\neach = true\\n' > nv.toml && $NV commit . conditions >/dev/null && $NV trust . >/dev/null",
  );
  let waited = ok(&dir, "$NV pending . --wait");
  assert!(waited.ends_with("settled: what is recorded is committed"), "{waited}");
  ok(&dir, "echo 2 >> a.txt");
  let waited = ok(&dir, "$NV pending . --wait");
  assert!(!waited.contains("is committed"), "{waited}");
  assert!(waited.contains("not recorded") && waited.contains("M a.txt") && waited.contains("nv snapshot"), "{waited}");
}

/// Thirtieth round: forks killed while they copied left `.<name>.nv-fork-<pid>` beside the target,
/// and the next fork there, to the same name, left them all, a partial copy of the build output in
/// each. Their processes were dead, but not yet reaped (a parent killed with them, and nothing at
/// the top of the machine to reap orphans): a process that has ended is gone, whoever has yet to
/// hear of it. One that is running keeps what it is making.
#[test]
fn a_fork_clears_what_a_fork_that_ended_unreaped_left_beside_it() {
  let dir = workspace("fork-zombie");
  let parent = dir.parent().unwrap().to_path_buf();
  let copy = parent.join("fork-zombie-copy");
  let _ = std::fs::remove_dir_all(&copy);
  // A process that has ended and that this test does not reap yet.
  let mut ended = std::process::Command::new("true").spawn().unwrap();
  let pid = ended.id();
  let dead = parent.join(format!(".fork-zombie-copy.nv-fork-{pid}"));
  // And one that is running.
  let mut running = std::process::Command::new("sleep").arg("30").spawn().unwrap();
  let alive = parent.join(format!(".fork-zombie-copy.nv-fork-{}", running.id()));
  for left in [&dead, &alive] {
    std::fs::create_dir_all(left.join("files/target")).unwrap();
    std::fs::write(left.join("forking"), "a fork of somewhere\n").unwrap();
    std::fs::write(left.join("files/target/obj.o"), "half a copy").unwrap();
  }
  // Ended, as far as the file system of processes says.
  for _ in 0..1000 {
    let state = if cfg!(target_os = "linux") {
      std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default().rsplit(") ").next().unwrap_or("").to_string()
    } else {
      let ps = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output().unwrap();
      String::from_utf8_lossy(&ps.stdout).trim().to_string()
    };
    if state.starts_with('Z') {
      break;
    }
    std::thread::sleep(std::time::Duration::from_millis(5));
  }
  ok(&dir, "$NV fork . ../fork-zombie-copy >/dev/null");
  let dead_left = dead.exists();
  let alive_left = alive.exists();
  let _ = ended.wait();
  let _ = running.kill();
  let _ = running.wait();
  let _ = std::fs::remove_dir_all(&alive);
  let _ = std::fs::remove_dir_all(&dead);
  let _ = std::fs::remove_dir_all(&copy);
  assert!(!dead_left, "what a fork that ended left is cleared by the next");
  assert!(alive_left, "what a fork still running is making is left to it");
  // A directory under the name is not what a killed fork leaves, which leaves nothing there, and
  // is not said to be (thirtieth round).
  std::fs::create_dir_all(&copy).unwrap();
  let (code, said) = code_of(&dir, "$NV fork . ../fork-zombie-copy");
  let _ = std::fs::remove_dir_all(&copy);
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("already exists") && !said.contains("killed"), "{said}");
}

/// Thirty-second round: `restore <state>` of a state set aside, while the workspace stands on a
/// commit made after it went back to that state, said the workspace was at that state, which
/// stands on an older commit; the next `restore pushed` set aside that state again, under its
/// old id, and the commit was in nothing it named. Going back to a state that does not stand on
/// the commit the workspace stands on leaves the workspace at a new state on that commit, with
/// the state's files: what is set aside next has the commit.
#[test]
fn a_commit_made_after_going_back_to_a_state_set_aside_is_set_aside_with_it() {
  let dir = fresh("restore-aside-commit");
  ok(&dir, "git init -q -b main seed && (cd seed && echo 0 > f && git add -A && git commit -q -m init) && $NV git clone -q seed ws");
  let ws = dir.join("ws");
  ok(&ws, "echo 1 > f && $NV commit . c1 >/dev/null && echo 2 > f");
  let s = id_of(&ok(&ws, "$NV restore . pushed"));
  ok(&ws, &format!("$NV restore . {s} >/dev/null && $NV commit . c2 >/dev/null && $NV restore . {s}"));
  assert_eq!(ok(&ws, "$NV git log --format=%s"), "c2\nc1\ninit", "the workspace still stands on c2");
  let t = id_of(&ok(&ws, "$NV restore . pushed"));
  assert_ne!(t, s, "what is set aside now holds c2, which the state set aside before does not");
  assert_eq!(ok(&ws, "cat f"), "0");
  ok(&ws, &format!("$NV restore . {t} >/dev/null"));
  assert_eq!(ok(&ws, "$NV git log --format=%s"), "c2\nc1\ninit", "c2 is in what was set aside");
  assert_eq!(ok(&ws, "cat f"), "2");
  assert_eq!(ok(&ws, "$NV status ."), "");
}

/// The thirty-second round's practicality evaluation (mizchi/newvcs#95): `nv checkout <store>
/// main` of a workspace's store was refused, its ref being `heads/main`, though the guide names
/// branches so. A name that is not a ref is looked for as a tag, then as a branch, in the order
/// Git looks; a name that is none of them is still refused, and nothing is made.
#[test]
fn a_branch_or_tag_is_checked_out_by_its_short_name() {
  let dir = workspace("checkout-short-name");
  for left in ["agent-short-main", "agent-short-tag", "agent-short-annotated", "agent-short-full-tag", "agent-short-full-head"] {
    let _ = std::fs::remove_dir_all(dir.join("..").join(left));
  }
  ok(&dir, "echo a2 > a.txt && $NV git commit -qam second && $NV git tag v1 HEAD~1");
  assert_eq!(ok(&dir, "$NV checkout .nv/store main ../agent-short-main >/dev/null && cat ../agent-short-main/a.txt"), "a2");
  assert_eq!(ok(&dir, "$NV checkout .nv/store v1 ../agent-short-tag >/dev/null && cat ../agent-short-tag/a.txt"), "a1");
  // An annotated tag is its commit (thirty-third round: "a commit object is cut short"), and a
  // ref may be named in full, as the refusal lists them.
  ok(&dir, "$NV git tag -a -m release v2 HEAD~1");
  assert_eq!(ok(&dir, "$NV checkout .nv/store v2 ../agent-short-annotated >/dev/null && cat ../agent-short-annotated/a.txt"), "a1");
  assert_eq!(ok(&dir, "$NV checkout .nv/store refs/tags/v2 ../agent-short-full-tag >/dev/null && cat ../agent-short-full-tag/a.txt"), "a1");
  assert_eq!(
    ok(&dir, "$NV checkout .nv/store refs/heads/main ../agent-short-full-head >/dev/null && cat ../agent-short-full-head/a.txt"),
    "a2"
  );
  let (code, said) = code_of(&dir, "$NV checkout .nv/store nothing ../agent-short-none 2>&1; test ! -e ../agent-short-none");
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("unknown revision `nothing`"), "{said}");
  for left in ["agent-short-main", "agent-short-tag", "agent-short-annotated", "agent-short-full-tag", "agent-short-full-head"] {
    let _ = std::fs::remove_dir_all(dir.join("..").join(left));
  }
}

/// The tests work under `target/tmp`, inside the checkout of nv itself: a Git run in one of their
/// directories that has no repository (removed by another run of the same test, or not made yet)
/// found nv's own, and a `git add -A` there took the developer's index (a stress run of these tests
/// left `.git/index.lock` in the checkout). No repository is looked for above `target/tmp`.
#[test]
fn a_test_s_git_finds_no_repository_above_the_tests() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("agent-no-repository-above");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let (code, said) = code_of(&dir, "git rev-parse --git-dir");
  assert_ne!(code, 0, "a Git under the tests found a repository: {said}");
}

/// In a view, what is outside it is on no disk, and a reset that keeps the files has none there to
/// keep it: one that would move anything outside is refused, and a hard reset takes the commit's
/// without taking anything outside for gone (thirty-fourth round, F2: a soft reset, and the commit
/// made next removed `d2/g`, after which every sync was refused).
#[test]
fn in_a_view_a_reset_never_takes_what_is_outside_it_for_gone() {
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("agent-view-soft-reset");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  ok(
    &root,
    "$NV git init -q -b main A && mkdir -p A/d1 A/d2 && echo 1 > A/d1/f && echo a > A/d2/g && $NV commit A init >/dev/null && echo 2 >> A/d1/f && echo b > A/d2/g && $NV commit A both >/dev/null && $NV checkout A/.nv/store heads/main V d1 >/dev/null",
  );
  // A reset that keeps the files has none here to keep what is outside: refused, nothing moved.
  for mode in ["--soft", "--mixed", ""] {
    let (code, said) = code_of(&root.join("V"), &format!("$NV git reset -q {mode} HEAD~1"));
    assert_eq!(code, 125, "{said}");
    assert!(said.contains("not supported") && said.contains("d2/g"), "{said}");
    assert_eq!(ok(&root.join("V"), "$NV git log --format=%s | head -1 && $NV git status --short"), "both");
  }
  // A hard reset takes the commit's, outside too, and nothing outside is taken for gone.
  let shown = ok(
    &root.join("V"),
    "$NV git reset -q --hard HEAD~1 && $NV git status --short && echo 3 >> d1/f && $NV commit . remade >/dev/null && $NV git show --stat --format=%s HEAD",
  );
  assert!(!shown.contains("d2/g") && shown.contains("d1/f"), "{shown}");
  assert_eq!(ok(&root.join("V"), "$NV git show HEAD:d2/g"), "a");
  // One that moves nothing outside the view is a reset as anywhere.
  let said = ok(&root.join("V"), "$NV git reset -q --soft HEAD~1 && $NV git status --short");
  assert_eq!(said, "M  d1/f");
}

/// mizchi/newvcs#98: `nv team` given wrongly asks no server and writes nothing.
#[test]
fn a_team_command_given_wrongly_does_nothing() {
  let dir = workspace("team-given-wrongly");
  let (code, said) = code_of(&dir, "$NV team pin http://127.0.0.1:9/o/r main 2>&1");
  assert_eq!(code, 2, "{said}");
  assert!(said.contains("not a form it takes"), "{said}");
  let (code, said) = code_of(&dir, "printf 'not toml' > p.toml && $NV team policy p.toml 2>&1");
  assert_ne!(code, 0, "a file the checks cannot be read from is no policy: {said}");
  let (code, said) = code_of(&dir, "$NV team approve http://127.0.0.1:9/o/r 1234 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("64 lowercase hex"), "{said}");
  let (code, said) = code_of(&dir, "$NV team check http://127.0.0.1:9/o/r 0 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("by its number"), "{said}");
  let (code, said) = code_of(&dir, "$NV team follow . 2>&1");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("follows no ref"), "{said}");
}

/// Forty-ninth round: an edit nv was not told of, a `--recorded` restore cut short, then the edit
/// reported. Finishing the restore leaves it, as a change made since, and said it changed after the
/// cut, which it had not. It says what it cannot tell apart, and that restoring again writes it.
#[test]
fn a_restore_that_goes_through_in_part_names_what_it_kept() {
  // Fiftieth round: with a file it may not read in the way, a restore wrote and removed the rest,
  // and named nowhere the state that held a file it removed.
  if !permissions_bind() {
    return;
  }
  let dir = workspace("restore-in-part-names-kept");
  ok(&dir, "$NV mark . one >/dev/null && echo two > a.txt && echo precious > b.txt && echo secret > u.txt && chmod 000 u.txt");
  let (code, said) = code_of(&dir, "$NV restore . one 2>&1; code=$?; chmod 644 u.txt; exit $code");
  // Done, except: a code of its own, not a refusal's that did nothing.
  assert_eq!(code, 1, "{said}");
  assert!(said.contains("may not be read") && said.contains("u.txt"), "{said}");
  let kept =
    said.split("kept as ").nth(1).map(|rest| rest.chars().take(64).collect::<String>()).unwrap_or_else(|| panic!("no state named: {said}"));
  assert_eq!(
    ok(
      &dir,
      &format!(
        "$NV checkout .nv/store {kept} ../restore-in-part-kept >/dev/null && cat ../restore-in-part-kept/b.txt; rm -rf ../restore-in-part-kept"
      )
    ),
    "precious"
  );
}

#[test]
fn a_cut_restore_does_not_say_an_edit_reported_late_was_made_after_it() {
  let dir = workspace("restore-cut-short-reported-late");
  ok(&dir, "$NV mark . A && echo unreported > a.txt");
  let _ = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . A --recorded");
  assert!(dir.join(".nv/restoring").exists(), "the restore was cut short");
  let (code, said) = code_of(&dir, "$NV record . a.txt && $NV restore . A --recorded");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "cat a.txt"), "unreported", "{said}");
  assert!(!said.contains("changed after the restore"), "{said}");
  assert!(said.contains("reported only since") && said.contains("`nv restore` again"), "{said}");
  let (code, said) = code_of(&dir, "$NV restore . A --recorded");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "cat a.txt"), "a1", "{said}");
}

/// Forty-first round: a restore cut short, and then a file it had nothing to write at removed,
/// and a new file made. The restore that finishes it said it was at the state, and named neither.
/// They are changes made after the kill, on top of what the restore wrote, and stay (as the
/// twenty-fourth round has an edit stay); the restore names each, and the state that keeps them.
#[test]
fn a_restore_cut_short_names_what_it_leaves_as_it_is() {
  let dir = workspace("restore-cut-short-removed-since");
  ok(&dir, "$NV mark . A && echo a2 > a.txt && $NV snapshot .");
  let _ = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . A");
  assert!(dir.join(".nv/restoring").exists(), "the restore was cut short");
  let (code, said) = code_of(&dir, "rm b.txt && echo made > new.txt && $NV restore . A");
  assert_eq!(code, 0, "{said}");
  assert_eq!(ok(&dir, "cat a.txt"), "a1", "{said}");
  assert!(said.contains("b.txt") && said.contains("new.txt"), "what it leaves as it is is named: {said}");
  let mut since: Vec<String> = ok(&dir, "$NV since . A").lines().map(str::to_string).collect();
  since.sort();
  assert_eq!(since, ["A new.txt", "D b.txt"], "{said}");
  // What was made since is kept, in the state the finished restore names.
  let kept = id_of(said.split("kept as").nth(1).unwrap_or_else(|| panic!("names what it kept: {said}")));
  ok(&dir, &format!("$NV restore . {kept}"));
  assert_eq!(ok(&dir, "cat new.txt"), "made");
}

/// A file a snapshot recorded while nothing left it out, and that the rules then left out before
/// any commit, staging or `nv git add` took it: to Git it is an ignored file nobody added, and
/// `nv git status` does not list it. `nv commit` published it (forty-third round: a `.env` with
/// a key in it, recorded by `nv mark` or a watcher, then put in `.gitignore`).
#[test]
fn a_file_recorded_and_then_ignored_before_it_was_added_is_not_published() {
  let dir = workspace("recorded-then-ignored");
  ok(&dir, "echo TOKEN=secret > .env && $NV mark . m >/dev/null && echo .env > .gitignore");
  ok(&dir, "$NV commit . 'ignore .env' >/dev/null");
  let tree = ok(&dir, "$NV git ls-tree -r --name-only HEAD");
  assert!(!tree.contains(".env") && tree.contains(".gitignore"), "{tree}");
  assert_eq!(ok(&dir, "cat .env"), "TOKEN=secret", "the file stays where it is");
  assert_eq!(ok(&dir, "$NV git status --short"), "", "nothing left over: {}", ok(&dir, "$NV status . 2>&1"));
}

/// A file staged with `nv git add`, then left out by the rules: Git's index tracks it, and the
/// commit has it. `nv commit` dropped it, and the staging with it; a move staged to a name the
/// rules leave out took the file off the branch (forty-third round).
#[test]
fn a_file_staged_and_then_ignored_is_published() {
  let dir = workspace("staged-then-ignored");
  ok(&dir, "mkdir e && echo staged > e/s && $NV git add e/s && echo 'e/' > .gitignore && $NV commit . m >/dev/null");
  let tree = ok(&dir, "$NV git ls-tree -r --name-only HEAD");
  assert!(tree.contains("e/s"), "{tree}");
  assert_eq!(ok(&dir, "$NV git status --short"), "");
  ok(
    &dir,
    "echo '*.log' >> .gitignore && $NV git add .gitignore && $NV git commit -q -m rules && $NV git mv a.txt a.log && echo b2 > b.txt && $NV commit . two >/dev/null",
  );
  let tree = ok(&dir, "$NV git ls-tree -r --name-only HEAD");
  assert!(tree.contains("a.log") && !tree.contains("a.txt"), "{tree}");
  assert_eq!(ok(&dir, "$NV git status --short"), "");
}

/// `nv commit` with nothing to commit, after `nv git rm -r --cached .`: the files are what the
/// last commit has, and the staging that says they are gone is spent, as after a commit. It was
/// left, and the next `nv git commit` made a commit with no files (forty-third round).
#[test]
fn a_commit_with_nothing_to_commit_leaves_no_staging_behind() {
  let dir = workspace("nothing-to-commit-staging");
  ok(&dir, "$NV git rm -q -r --cached . && $NV commit . two");
  assert_eq!(ok(&dir, "$NV git status --short"), "");
  let _ = sh_with(&dir, "$NV git commit -q -m three", "");
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD"), "a.txt\nb.txt\nd/x.txt");
}

/// `nv commit` while a `nv git merge` that stopped is not concluded: refused, as beside Git,
/// with the merge as it was. It made a commit of one parent, and the merge was left open
/// (forty-third round).
#[test]
fn a_commit_during_a_merge_that_stopped_is_refused() {
  let dir = workspace("commit-during-merge");
  ok(
    &dir,
    "$NV git switch -q -c other && echo o > a.txt && $NV git commit -q -am other && $NV git switch -q main && echo m > a.txt && $NV git commit -q -am main",
  );
  let out = sh_with(&dir, "$NV git merge other", "");
  assert!(!out.status.success());
  let head = ok(&dir, "$NV git rev-parse HEAD");
  let out = sh_with(&dir, "echo settled > a.txt && $NV commit . settled", "");
  assert!(!out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
  assert!(String::from_utf8_lossy(&out.stderr).contains("nv git merge --abort"), "{}", String::from_utf8_lossy(&out.stderr));
  assert_eq!(ok(&dir, "$NV git rev-parse HEAD"), head);
  ok(&dir, "$NV git add a.txt && $NV git commit -q --no-edit");
  assert_eq!(ok(&dir, "$NV git cat-file -p HEAD | grep -c '^parent '"), "2", "a merge of two parents");
}

/// A file with CRLF a snapshot recorded before `.gitattributes` said `* text=auto`: to Git it was
/// never added, and the commit after the attributes changed stores it as they say, with LF. It
/// was published with CRLF, under another id than Git's (forty-third round).
#[test]
fn a_file_recorded_before_the_attributes_changed_is_committed_as_they_say() {
  let dir = workspace("recorded-then-text-auto");
  ok(
    &dir,
    "printf 'a\\r\\nb\\r\\n' > c.txt && $NV mark . m >/dev/null && printf '* text=auto\\n' > .gitattributes && $NV commit . two >/dev/null",
  );
  assert_eq!(ok(&dir, "$NV git cat-file -p HEAD:c.txt | od -An -c | tr -s ' '"), "a \\n b \\n");
  assert_eq!(ok(&dir, "printf 'a\\r\\nb\\r\\n' | cmp - c.txt && echo same"), "same", "the file on disk is as it was");
}

/// `nv git rm -f` of a file with edits, and `nv git merge --abort` over a file being settled,
/// record what they take off the disk first, as `reset --hard` does: nv removes only what it can
/// give back. Both left the edits in no state (forty-third round).
#[test]
fn a_forced_removal_and_an_aborted_merge_record_what_they_discard() {
  let dir = workspace("rm-f-and-abort-record");
  ok(&dir, "echo precious > a.txt && $NV git rm -q -f a.txt");
  let state = ok(&dir, "$NV log . | tail -1 | awk '{print $3}'");
  ok(&dir, &format!("$NV restore . {state} >/dev/null"));
  assert_eq!(ok(&dir, "cat a.txt"), "precious");
  let dir = workspace("abort-record");
  ok(
    &dir,
    "$NV git switch -q -c other && echo o > b.txt && $NV git commit -q -am other && $NV git switch -q main && echo m > b.txt && $NV git commit -q -am main",
  );
  let _ = sh_with(&dir, "$NV git merge other", "");
  ok(&dir, "echo 'settling work' > b.txt && $NV git merge --abort");
  assert_eq!(ok(&dir, "cat b.txt"), "m");
  let state = ok(&dir, "$NV log . | tail -1 | awk '{print $3}'");
  ok(&dir, &format!("$NV restore . {state} >/dev/null"));
  assert_eq!(ok(&dir, "cat b.txt"), "settling work");
}

/// What `nv git` staged (`add`, `mv`, `rm`) is a write nobody reported: `--recorded` and
/// `--tracked` look at it as they look at a reported path. They left it out and threw the staging
/// away (forty-sixth round): a rename staged twice was published as the removal of its source
/// alone, a file added with `nv git add` was not committed, and a mark said to record what was on
/// disk had a file `nv git rm` had removed.
#[test]
fn what_nv_git_staged_is_looked_at_by_recorded_and_tracked() {
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("agent-staged-recorded");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let made = |name: &str| {
    ok(
      &root,
      &format!(
        "$NV git init -q -b main {name} && cd {name} && printf 'one\\n' > a.txt && printf 'x\\n' > s.txt && $NV commit . init >/dev/null"
      ),
    );
    root.join(name)
  };
  // A rename staged, recorded half by a walk, and staged again; then a reported edit elsewhere.
  let dir = made("recorded");
  ok(&dir, "$NV git mv a.txt b.txt && $NV snapshot . >/dev/null && $NV git mv b.txt c.txt");
  ok(&dir, "echo y >> s.txt && $NV record . s.txt && $NV commit . 'edit s' --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV git show --name-status --format= HEAD"), "R100\ta.txt\tc.txt\nM\ts.txt");
  assert_eq!(ok(&dir, "$NV git status --short"), "");
  // A rename staged and nothing else.
  let dir = made("recorded-only");
  ok(&dir, "$NV git mv a.txt b.txt && $NV commit . move --recorded >/dev/null");
  assert_eq!(ok(&dir, "$NV git show --name-status --format= HEAD"), "R100\ta.txt\tb.txt");
  // With --tracked, as `git commit -a` commits the same staging.
  let dir = made("tracked");
  ok(&dir, "printf 'new\\n' > n.txt && $NV git add n.txt && $NV git mv a.txt b.txt && echo y >> s.txt");
  ok(&dir, "$NV commit . edit --tracked >/dev/null");
  assert_eq!(ok(&dir, "$NV git show --name-status --format= HEAD"), "R100\ta.txt\tb.txt\nA\tn.txt\nM\ts.txt");
  assert_eq!(ok(&dir, "$NV git status --short"), "");
  // A mark that records what is on disk has the removal `nv git rm` made.
  let dir = made("mark");
  ok(&dir, "$NV git rm -q a.txt && $NV mark . m --recorded >/dev/null && $NV git reset -q && $NV git checkout -- a.txt");
  assert_eq!(ok(&dir, "cat a.txt"), "one");
  ok(&dir, "$NV restore . m >/dev/null");
  assert!(!dir.join("a.txt").exists(), "the mark has a.txt removed");
}

/// A restore writes the files of the state it goes back to, and what `nv git` staged of a path it
/// writes or removes was staged of a file that is no more. It stayed staged (forty-sixth round): a
/// removal `nv git rm` staged outlived the restore that put the file back, `nv since` said nothing
/// differed, and the next `nv git commit -a` removed the file. Staging of paths the restore does
/// not touch stays.
#[test]
fn a_restore_lets_go_of_what_was_staged_of_the_files_it_writes() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("agent-restore-staging");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(&dir, "$NV git init -q -b main . && echo keep > x.txt && echo 1 > s.txt && echo o > o.txt && $NV commit . init >/dev/null");
  ok(&dir, "$NV mark . m >/dev/null && $NV git rm -q -f x.txt && echo staged > o.txt && $NV git add o.txt && echo m >> s.txt");
  ok(&dir, "$NV restore . m >/dev/null");
  assert_eq!(ok(&dir, "cat x.txt s.txt o.txt"), "keep\n1\no");
  assert_eq!(ok(&dir, "$NV git status --short"), "");
  ok(&dir, "echo 2 >> s.txt && $NV git commit -q -a -m edit");
  assert_eq!(ok(&dir, "$NV git show --name-status --format= HEAD"), "M\ts.txt");
  // A path the restore leaves as it is keeps its staging.
  ok(&dir, "echo new > n.txt && $NV git add n.txt && $NV mark . n >/dev/null && echo 3 >> s.txt && $NV restore . n >/dev/null");
  assert_eq!(ok(&dir, "$NV git status --short"), "A  n.txt");
}

/// A restore that makes a link where a directory was, killed once it had written its files, is
/// finished by the restore it names (forty-sixth round: finishing it was refused, naming the link
/// it had itself written as a file nv does not track, and every command that records waited for
/// it: the workspace was stuck). Links standing where the restore goes are looked at, not
/// through: one beyond which some other directory has a file of the name is no file in the way.
#[test]
fn a_restore_that_made_a_link_of_a_directory_is_finished_and_looks_at_links_not_through_them() {
  let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("agent-restore-dir-link");
  let _ = std::fs::remove_dir_all(&root);
  std::fs::create_dir_all(&root).unwrap();
  let dir = root.join("ws");
  ok(
    &root,
    "$NV git init -q -b main ws && cd ws && ln -s x c && $NV mark . t >/dev/null && rm c && mkdir c && echo 1 > c/f && $NV snapshot . >/dev/null",
  );
  let (code, _) = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . t");
  assert_ne!(code, 0, "killed");
  let said = ok(&dir, "$NV restore . t 2>&1");
  assert!(said.contains("restored"), "{said}");
  assert_eq!(ok(&dir, "readlink c"), "x");
  ok(&dir, "$NV snapshot . >/dev/null && $NV mark . m >/dev/null");
  // A directory replaced by a link to a directory outside, which has a file where the state has one.
  ok(
    &root,
    "mkdir outside && echo 'not the workspace' > outside/x && cd ws && rm c && mkdir -p d/x && echo tracked > d/x/f && $NV mark . before >/dev/null",
  );
  ok(&dir, "rm -r d && ln -s ../outside d && $NV restore . before >/dev/null");
  assert_eq!(ok(&dir, "cat d/x/f"), "tracked");
  assert_eq!(ok(&root, "cat outside/x"), "not the workspace", "nothing beyond the link is touched");
}

#[test]
fn a_walk_takes_a_directory_that_went_while_it_walked_as_gone() {
  // Fifty-first round: a directory a build took away, or made a file, while a snapshot walked
  // failed the snapshot ("cannot list ./b: No such file or directory"), and nothing was recorded.
  let dir = workspace("walk-vanishing-directory");
  for i in 0..20 {
    std::fs::create_dir_all(dir.join(format!("b{i}/c"))).unwrap();
    std::fs::write(dir.join(format!("b{i}/c/f")), "x").unwrap();
  }
  let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
  let churn = {
    let (dir, stop) = (dir.clone(), stop.clone());
    std::thread::spawn(move || {
      while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        for i in 0..20 {
          let b = dir.join(format!("b{i}"));
          if b.is_dir() {
            let _ = std::fs::remove_dir_all(&b);
            let _ = std::fs::write(&b, "f");
          } else {
            let _ = std::fs::remove_file(&b);
            let _ = std::fs::create_dir_all(b.join("c"));
            let _ = std::fs::write(b.join("c/f"), "x");
          }
        }
      }
    })
  };
  let mut failed = None;
  for _ in 0..150 {
    let (code, said) = code_of(&dir, "$NV snapshot . 2>&1 >/dev/null && $NV status . 2>&1 >/dev/null");
    if code != 0 {
      failed = Some(said);
      break;
    }
  }
  stop.store(true, std::sync::atomic::Ordering::Relaxed);
  churn.join().unwrap();
  assert!(failed.is_none(), "{failed:?}");
  // Once the files stand still, a walk records them as they are.
  ok(&dir, "$NV snapshot . >/dev/null");
  let again = ok(&dir, "$NV snapshot . 2>&1");
  assert!(again.contains("nothing changed"), "{again}");
}

#[test]
fn checkouts_at_once_from_one_store_each_get_their_tree() {
  // Fifty-first round: whole checkouts at once of a few commits took each other's ready tree
  // away while it was cloned, three times over, and failed ("taken away each time it was
  // cloned"), leaving an empty directory.
  let dir = fresh("checkouts-at-once");
  ok(
    &dir,
    "git init -q -b main g && for c in 1 2 3 4 5 6; do for i in $(seq 1 150); do mkdir -p g/d$((i % 10)); echo \"$c $i\" > g/d$((i % 10))/f$i; done; git -C g add -A; git -C g -c user.name=t -c user.email=t@x commit -qm c$c; done && $NV import g store >/dev/null",
  );
  let revs: Vec<String> = ok(&dir, "git -C g rev-list HEAD").lines().map(str::to_string).collect();
  let workers: Vec<_> = (0..4)
    .map(|k| {
      let (dir, revs) = (dir.clone(), revs.clone());
      std::thread::spawn(move || {
        let mut failed = Vec::new();
        for i in 0..12 {
          let rev = &revs[(k * 7 + i * 5) % revs.len()];
          let (code, said) = code_of(
            &dir,
            &format!("out=$($NV checkout store {rev} co_{k}_{i} 2>&1); s=$?; echo \"$out\" | tail -2; rm -rf co_{k}_{i}; exit $s"),
          );
          if code != 0 || said.contains("taken away") {
            failed.push(said);
          }
        }
        failed
      })
    })
    .collect();
  let failed: Vec<String> = workers.into_iter().flat_map(|w| w.join().unwrap()).collect();
  assert!(failed.is_empty(), "{failed:?}");
}

#[test]
fn a_commit_killed_after_its_log_line_is_finished_by_the_next_command() {
  // Fifty-first round: a commit killed between the line in the log that names it and the move of
  // the workspace onto it left the log saying it was made; the next commit published on the old
  // base, and the commit the log named never reached history.
  let dir = fresh("commit-killed-logged");
  ok(
    &dir,
    "git init -q -b main g && echo a > g/a && git -C g add -A && git -C g -c user.name=t -c user.email=t@x commit -qm first && $NV import g store >/dev/null && $NV checkout store HEAD w >/dev/null",
  );
  let w = dir.join("w");
  let killed = sh_with(&w, "echo b > b && NV_DIE_AT=commit-logged $NV commit . killed", "");
  assert!(!killed.status.success(), "{}", text(&killed));
  ok(&w, "echo c > c && $NV commit . next >/dev/null");
  assert_eq!(ok(&w, "$NV git log --format=%s"), "next\nkilled\nfirst");
  assert_eq!(ok(&w, "$NV git show --name-only --format= HEAD~1"), "b");
}

/// Eighty-ninth round: `nv git commit` of what was staged, killed after its log line and before
/// the workspace named it. It sets the snapshots aside first, so no `nv git` command after it
/// finished it, and they all showed the commit before as HEAD; the writer unstaged the file and
/// removed it, and the next command of nv's own took the snapshots up again, found the commit's
/// files there, and made it HEAD, unsaid; the next commit and push published it. What `nv git`
/// shows of history after the kill is what history is.
#[test]
fn a_killed_commit_in_gits_terms_is_finished_where_git_looks_or_never() {
  for undo in ["rm -q --cached secret", "reset -q", "restore --staged secret"] {
    let dir = fresh(&format!("git-commit-killed-logged-{}", undo.split(' ').next().unwrap()));
    ok(&dir, "mkdir w && cd w && $NV git init -q -b main . && echo a > a && $NV commit . c1 >/dev/null");
    let w = dir.join("w");
    let killed = sh_with(
      &w,
      "echo TOKEN > secret && $NV snapshot . >/dev/null && $NV git add secret && NV_DIE_AT=commit-staged-logged $NV git commit -qm 'add secret'",
      "",
    );
    assert!(!killed.status.success(), "{}", text(&killed));
    let seen = ok(&w, "$NV git log --format=%s");
    ok(&w, &format!("$NV git {undo} && rm -f secret && $NV status . >/dev/null && $NV status . >/dev/null"));
    assert_eq!(ok(&w, "$NV git log --format=%s"), seen, "{undo}: history moved behind the writer's back");
    ok(&w, "echo a2 > a && $NV commit . edit >/dev/null");
    assert_eq!(ok(&w, "$NV git log --format=%s"), format!("edit\n{seen}"), "{undo}");
  }
}

/// Ninetieth round: a command of nv's own that takes up again the snapshots a look in Git's terms
/// set aside, killed after it wrote the index and before the workspace's head, left an index of the
/// snapshots under a head of the commit. Every `nv git` command after it took the index for HEAD:
/// a staged file showed as committed, `reset --hard` left it on disk, and `commit -am` left it out
/// of the commit and hid it from every command after.
#[test]
fn a_killed_take_up_of_set_aside_snapshots_leaves_git_s_view_as_it_was() {
  let dir = fresh("unfold-killed");
  ok(&dir, "mkdir w && cd w && $NV git init -q -b main . && echo v1 > a && echo b > b && $NV commit . c1 >/dev/null");
  let w = dir.join("w");
  ok(&w, "echo v2 > a && $NV snapshot . >/dev/null && $NV git add a");
  let killed = sh_with(&w, "NV_DIE_AT=unfold-index-saved $NV status .", "");
  assert!(!killed.status.success(), "{}", text(&killed));
  assert_eq!(ok(&w, "$NV git status --short"), "M  a", "what was staged is no longer shown as staged");
  ok(&w, "echo b2 > b && $NV git commit -q -am both");
  assert_eq!(ok(&w, "$NV git show HEAD:a"), "v2", "the staged file was left out of the commit");
  assert_eq!(ok(&w, "$NV git status --short"), "", "{}", ok(&w, "$NV status ."));
}

/// Ninetieth round: `nv git reset --soft HEAD~1` killed between moving HEAD and noting what is
/// staged left HEAD on the commit before with nothing staged, a mixed reset, and the commit made
/// again with `commit -am` left out the file the undone commit had added. Killed between its two
/// writes, the reset is either not made or made whole.
#[test]
fn a_soft_reset_killed_half_way_is_not_a_mixed_one() {
  let dir = fresh("soft-reset-killed");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && echo v1 > a && $NV commit . c1 >/dev/null && echo v2 > a && echo n > n && $NV commit . c2 >/dev/null",
  );
  let w = dir.join("w");
  let killed = sh_with(&w, "NV_DIE_AT=soft-reset-between $NV git reset -q --soft HEAD~1", "");
  assert!(!killed.status.success(), "{}", text(&killed));
  ok(&w, "$NV status . >/dev/null");
  let (log, status) = (ok(&w, "$NV git log --format=%s"), ok(&w, "$NV git status --short"));
  assert!(
    (log == "c2\nc1" && status.is_empty()) || (log == "c1" && status == "M  a\nA  n"),
    "neither before nor after the reset: {log:?} {status:?}"
  );
}

/// Ninety-first round, F: the soft reset killed once it had written the staging for the commit it
/// went to and before HEAD went there read that staging against the commit it left: what agreed
/// with the commit gone to was taken as unstaged (the removal of `e`, `a` put back), and the commit
/// made next published `b` alone. Killed anywhere between its writes, the reset is finished by the
/// next command that changes anything, and a look says it is half done.
#[test]
fn a_soft_reset_killed_between_its_writes_is_finished_as_it_was_meant() {
  for at in ["reset-noted", "soft-reset-between", "reset-written"] {
    let dir = fresh(&format!("soft-reset-finished-{at}"));
    ok(
      &dir,
      "mkdir w && cd w && $NV git init -q -b main . && echo v1 > a && echo b > b && $NV commit . c1 >/dev/null && echo v2 > a && echo e > e && $NV commit . c2 >/dev/null",
    );
    let w = dir.join("w");
    ok(&w, "$NV git rm -q e && echo v1 > a && $NV git add a && echo b2 > b && $NV git add b");
    let killed = sh_with(&w, &format!("NV_DIE_AT={at} $NV git reset -q --soft HEAD~1"), "");
    assert!(!killed.status.success(), "{at}: {}", text(&killed));
    let looked = sh_with(&w, "$NV git status --short", "");
    assert!(text(&looked).contains("cut short"), "{at}: {}", text(&looked));
    let refused = sh_with(&w, "$NV commit . x", "");
    assert!(!refused.status.success(), "{at}: {}", text(&refused));
    ok(&w, "$NV git commit -q -m again");
    assert_eq!(ok(&w, "$NV git log --format=%s"), "again\nc1", "{at}");
    assert_eq!(ok(&w, "$NV git ls-tree -r --name-only HEAD"), "a\nb", "{at}");
    assert_eq!(ok(&w, "$NV git show HEAD:a && $NV git show HEAD:b"), "v1\nb2", "{at}");
    assert_eq!(ok(&w, "$NV git status --short"), "", "{at}");
  }
}

/// Ninety-first round, E (a regression of the ninetieth's): a directory made a file and recorded,
/// then looked at in Git's terms. The snapshots set aside were taken for ones half taken up again,
/// and the directory's own entry was put in the index under its name: `diff` said `T d`, and
/// `commit -am` published the file, which Git's `commit -a` leaves untracked.
#[test]
fn a_directory_made_a_file_and_recorded_is_left_untracked_by_commit_a() {
  let dir = fresh("dir-made-file-commit-a");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && echo a > a && mkdir -p d/e && echo x > d/x && echo z > d/e/z && $NV commit . first >/dev/null",
  );
  let w = dir.join("w");
  ok(&w, "rm -r d && echo out > d && $NV snapshot . >/dev/null");
  assert_eq!(ok(&w, "$NV git status --porcelain"), "D d/e/z\n D d/x\n?? d");
  assert_eq!(ok(&w, "$NV git diff --name-status"), "D\td/e/z\nD\td/x");
  ok(&w, "$NV git commit -q -am rm-d");
  assert_eq!(ok(&w, "$NV git ls-tree -r --name-only HEAD"), "a");
  assert_eq!(ok(&w, "$NV git status --porcelain"), "?? d");
}

/// Ninety-first round, C: `merge --abort` killed in its writes left the merge under way with what
/// was staged let go of, and nothing said so: `commit` then concluded a merge of `o` with none of
/// its changes. Killed anywhere in its writes, the abort is said to be cut short, nothing commits
/// until it is finished, and `merge --abort` again finishes it.
#[test]
fn a_merge_abort_killed_in_its_writes_is_finished_before_anything_commits() {
  for at in ["abort-noted", "abort-staging-let-go", "abort-merge-ended"] {
    let dir = fresh(&format!("merge-abort-killed-{at}"));
    ok(
      &dir,
      "mkdir w && cd w && $NV git init -q -b main . && echo v1 > a && echo b > b && $NV commit . c1 >/dev/null \
       && $NV git branch o && $NV git switch -q o && echo vo > a && echo n > n && $NV git add -A && $NV git commit -qm co \
       && $NV git switch -q main && echo vm > a && $NV git commit -qam cm",
    );
    let w = dir.join("w");
    let _ = sh_with(&w, "$NV git merge -q --no-edit o", "");
    ok(&w, "echo r > a && $NV git add a");
    let killed = sh_with(&w, &format!("NV_DIE_AT={at} $NV git merge --abort"), "");
    assert!(!killed.status.success(), "{at}: {}", text(&killed));
    let looked = sh_with(&w, "$NV git status", "");
    assert!(text(&looked).contains("cut short"), "{at}: {}", text(&looked));
    let refused = sh_with(&w, "$NV git commit -qm x", "");
    assert!(!refused.status.success(), "{at}: {}", text(&refused));
    assert!(!sh_with(&w, "$NV commit . x", "").status.success(), "{at}");
    ok(&w, "$NV git merge --abort");
    assert_eq!(ok(&w, "$NV git log --format=%s"), "cm\nc1", "{at}");
    assert_eq!(ok(&w, "$NV git status --porcelain"), "", "{at}");
    assert_eq!(ok(&w, "cat a && ls"), "vm\na\nb", "{at}");
    assert!(!sh_with(&w, "$NV git merge -q --no-edit o", "").status.success(), "{at}: the merge is still to be made");
  }
}

/// Ninety-second round, G: a file of HEAD's let go of (`rm --cached`) where the commit a hard reset
/// goes to has a directory was left in its way; the reset stopped at it with exit 128 and left
/// its note, and the next command that wrote carried out the reset it had refused. It is kept and
/// made way for, as Git removes an untracked file in the way of a tracked one; and a move that
/// stops before it writes anything leaves no note.
#[test]
fn a_hard_reset_makes_way_for_a_directory_where_a_let_go_file_stands() {
  for kind in ["file", "link"] {
    let dir = fresh(&format!("hard-reset-let-go-over-dir-{kind}"));
    ok(
      &dir,
      "mkdir w && cd w && $NV git init -q -b main . && echo a > a && mkdir d && echo y > d/y && echo e > e && $NV commit . c1 >/dev/null",
    );
    let w = dir.join("w");
    let made = if kind == "file" { "echo dfile > d" } else { "ln -s a d" };
    let edited = if kind == "file" { "echo changed > d" } else { "rm d && ln -s e d" };
    ok(
      &w,
      &format!("rm -r d && {made} && echo e2 > e && $NV commit . c2 >/dev/null && $NV git rm -q --cached d && {edited} && echo e3 > e"),
    );
    let out = sh_with(&w, "$NV git reset -q --hard HEAD~1", "");
    assert!(out.status.success(), "{kind}: {}", text(&out));
    assert!(!text(&out).contains("meanwhile"), "{kind}: {}", text(&out));
    assert_eq!(ok(&w, "$NV git log --format=%s"), "c1", "{kind}");
    assert_eq!(ok(&w, "cat d/y e"), "y\ne", "{kind}");
    assert_eq!(ok(&w, "$NV git status --porcelain"), "", "{kind}");
    assert!(!w.join(".nv/git-moving").exists(), "{kind}");
    // What stood there can be had again.
    ok(&w, "$NV restore . $($NV log . | awk '$2==\"snapshot\"{i=$3} END{print i}') >/dev/null");
    let back = if kind == "file" { "cat d" } else { "readlink d" };
    assert_eq!(ok(&w, &format!("{back} && cat e")), if kind == "file" { "changed\ne3" } else { "e\ne3" }, "{kind}");
  }
}

/// Ninety-second round, A: `branch` and `tag` that make a ref after a reset cut short between its
/// note and HEAD's move made it at the commit the reset was leaving. They finish the reset first.
#[test]
fn a_branch_made_after_a_reset_cut_short_is_made_where_the_reset_went() {
  for (mode, at) in [("--soft", "reset-noted"), ("--mixed", "reset-noted"), ("--soft", "soft-reset-between")] {
    for make in ["branch x", "tag x"] {
      let dir = fresh("branch-after-half-reset");
      ok(
        &dir,
        "mkdir w && cd w && $NV git init -q -b main . && echo 0 > a && $NV commit . c0 >/dev/null && echo 1 > a && $NV commit . c1 >/dev/null",
      );
      let w = dir.join("w");
      let killed = sh_with(&w, &format!("NV_DIE_AT={at} $NV git reset -q {mode} HEAD~1"), "");
      assert!(!killed.status.success(), "{mode} {at}: {}", text(&killed));
      // A look at the branches changes nothing.
      ok(&w, "$NV git branch >/dev/null 2>&1");
      assert!(w.join(".nv/git-resetting").exists(), "{mode} {at}: a look finished it");
      ok(&w, &format!("$NV git {make}"));
      assert_eq!(ok(&w, "$NV git log -1 --format=%s x"), "c0", "{mode} {at} {make}");
      assert_eq!(ok(&w, "$NV git log -1 --format=%s"), "c0", "{mode} {at} {make}");
    }
  }
}

/// Ninety-seventh round, A: the same reset run again after it was cut short before HEAD moved,
/// as a killed command is, finished the one cut short and then went back as far again: two
/// commits back where Git, run once, goes one.
#[test]
fn the_same_reset_run_again_after_it_was_cut_short_goes_back_once() {
  for (mode, at) in [("--soft", "reset-noted"), ("--mixed", "reset-noted"), ("--soft", "soft-reset-between")] {
    let dir = fresh("reset-again-after-cut");
    ok(
      &dir,
      "mkdir w && cd w && $NV git init -q -b main . && for i in 1 2 3; do echo v$i > a; echo $i > f$i; $NV git add -A; $NV git commit -qm c$i; done",
    );
    let w = dir.join("w");
    let killed = sh_with(&w, &format!("NV_DIE_AT={at} $NV git reset -q {mode} HEAD~1"), "");
    assert!(!killed.status.success(), "{mode} {at}: {}", text(&killed));
    ok(&w, &format!("$NV git reset -q {mode} HEAD~1"));
    assert_eq!(ok(&w, "$NV git log --format=%s | tr '\\n' ' '"), "c2 c1", "{mode} {at}");
    assert_eq!(
      ok(&w, "$NV git status --porcelain | tr ' ' _"),
      if mode == "--soft" { "M__a\nA__f3" } else { "_M_a\n??_f3" },
      "{mode} {at}"
    );
    // Another reset is not the one cut short: that one is finished, and this one made after it.
    let killed = sh_with(&w, &format!("NV_DIE_AT={at} $NV git reset -q {mode} HEAD~1"), "");
    assert!(!killed.status.success(), "{mode} {at}: {}", text(&killed));
    ok(&w, &format!("$NV git reset -q {mode} HEAD"));
    assert_eq!(ok(&w, "$NV git log --format=%s | tr '\\n' ' '"), "c1", "{mode} {at}: a different reset");
  }
}

/// Ninety-first round, A: the mixed reset killed once HEAD had moved and before what was staged
/// was let go of kept the staging on the commit it went to, and a commit of one file made after it
/// published the file the reset had unstaged, and nothing said so. Finished by the next command
/// that changes anything, as for a soft one.
#[test]
fn a_mixed_reset_killed_between_its_writes_is_finished_as_it_was_meant() {
  for at in ["reset-noted", "mixed-reset-between", "reset-written"] {
    let dir = fresh(&format!("mixed-reset-finished-{at}"));
    ok(
      &dir,
      "mkdir w && cd w && $NV git init -q -b main . && echo v1 > a && echo b > b && $NV commit . c1 >/dev/null && echo v2 > a && echo n > n && $NV commit . c2 >/dev/null && echo s > s && $NV git add s",
    );
    let w = dir.join("w");
    let killed = sh_with(&w, &format!("NV_DIE_AT={at} $NV git reset -q HEAD~1"), "");
    assert!(!killed.status.success(), "{at}: {}", text(&killed));
    let looked = sh_with(&w, "$NV git status --short", "");
    assert!(text(&looked).contains("cut short"), "{at}: {}", text(&looked));
    ok(&w, "$NV git add a && $NV git commit -q -m only-a");
    assert_eq!(ok(&w, "$NV git log --format=%s"), "only-a\nc1", "{at}");
    assert_eq!(ok(&w, "$NV git ls-tree -r --name-only HEAD"), "a\nb", "{at}");
    assert_eq!(ok(&w, "$NV git status --short"), "?? n\n?? s", "{at}");
  }
}

/// Fifty-first round: a restore that had kept what was on disk and written some files, and then
/// could not write one (an immutable file here; a full disk or an I/O error elsewhere), stopped
/// with "cannot write" and exit 2, and named the state that kept the files it had written over
/// nowhere. It writes what it can, leaves the file it could not as it was, and says both, with the
/// state kept, as a restore that went through in part.
#[test]
fn a_restore_that_cannot_write_one_file_names_what_it_kept() {
  let dir = fresh("restore-unwritable");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && mkdir a b && echo a1 > a/x && echo b1 > b/y && $NV git add -A && $NV git commit -q -m base && $NV mark . m",
  );
  let w = dir.join("w");
  ok(&w, "echo a2 > a/x && echo b2 > b/y");
  if !sh_with(&w, "chattr +i b/y", "").status.success() {
    eprintln!("no chattr here: left out");
    return;
  }
  let out = sh_with(&w, "$NV restore . m", "");
  let _ = sh_with(&w, "chattr -i b/y", "");
  let said = text(&out);
  assert_eq!(out.status.code(), Some(1), "{said}");
  assert!(said.contains("b/y"), "{said}");
  let kept = ok(&w, "$NV log . | awk '$2==\"snapshot\"{id=$3} END{print id}'");
  assert!(said.contains(&kept[..12]), "{said}");
  assert_eq!(ok(&w, "cat a/x"), "a1");
  assert_eq!(ok(&w, "cat b/y"), "b2");
  assert_eq!(ok(&w, "$NV since . m --recorded"), "M b/y");
  assert_eq!(ok(&w, "$NV status . 2>/dev/null"), "M b/y");
  ok(&w, &format!("$NV restore . {kept}"));
  assert_eq!(ok(&w, "cat a/x b/y"), "a2\nb2");
}

/// Fifty-first round: a directory replaced by a link to a directory outside the workspace, the
/// link recorded, and a restore back to the state with the directory. It looked through the link,
/// listed what was outside, and refused naming a file there as one to move away. The recorded
/// link makes way for the directory, and nothing beyond it is read or written.
#[test]
fn a_restore_over_a_recorded_link_does_not_look_beyond_it() {
  let dir = fresh("restore-over-link");
  ok(&dir, "mkdir -p outside/sub && echo secret > outside/sub/f2");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && mkdir x && echo f > x/sub && $NV git add -A && $NV git commit -q -m base && $NV mark . m",
  );
  let w = dir.join("w");
  ok(&w, "rm -r x && ln -s ../outside x && $NV snapshot . >/dev/null");
  let out = sh_with(&w, "$NV restore . m", "");
  let said = text(&out);
  assert!(out.status.success(), "{}: {said}", out.status);
  // The name of the file beyond the link, not two characters an id printed may have in it.
  assert!(!said.contains("sub/f2"), "{said}");
  assert_eq!(ok(&dir, "cat outside/sub/f2"), "secret");
  assert_eq!(ok(&w, "test -d x && test ! -L x && cat x/sub"), "f");
}

/// And a link nv did not record, standing where the state has a directory, is in the way: named
/// itself, not what is beyond it.
#[test]
fn a_restore_over_an_unrecorded_link_names_the_link() {
  let dir = fresh("restore-over-unrecorded-link");
  ok(&dir, "mkdir -p outside/sub && echo secret > outside/sub/f2");
  ok(
    &dir,
    "mkdir w && cd w && $NV git init -q -b main . && mkdir x && echo f > x/sub && echo t > t && $NV git add -A && $NV git commit -q -m base && $NV mark . m",
  );
  let w = dir.join("w");
  ok(&w, "rm -r x && echo x > .gitignore && $NV snapshot . >/dev/null && ln -s ../outside x");
  let out = sh_with(&w, "$NV restore . m", "");
  let said = text(&out);
  assert!(!out.status.success(), "{said}");
  assert!(!said.contains("f2"), "{said}");
  assert!(said.contains(": x\n") || said.contains(": x,") || said.contains(", x"), "{said}");
  assert_eq!(ok(&dir, "cat outside/sub/f2"), "secret");
  assert_eq!(ok(&w, "readlink x"), "../outside");
}

/// Fifty-second round: a restore killed after it wrote a file whose name is not UTF-8 could not be
/// finished. Finishing it took the file it had written itself for one in its way: the name was
/// compared as printed, with the byte that is not UTF-8 replaced, and the refusal named a file of
/// that printed name, which there was none of. Every other command waited on the restore.
#[test]
fn a_restore_cut_short_after_writing_a_name_that_is_not_utf8_is_finished() {
  for kind in ["file", "link"] {
    let dir = workspace(&format!("cut-short-not-utf8-{kind}"));
    if !names_need_not_be_utf8(&dir) {
      return;
    }
    let make = if kind == "file" { "printf 'x\\n' > \"a/$(printf 'n\\377')\"" } else { "ln -s nowhere \"a/$(printf 'n\\377')\"" };
    ok(&dir, &format!("$NV mark . A0 && mkdir -p a && {make} && $NV mark . B && $NV restore . A0 >/dev/null"));
    assert!(!ok(&dir, "ls -A").contains("a\n"), "{kind}: the restore took a/ away");
    let _ = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . B");
    assert!(dir.join(".nv/restoring").exists(), "{kind}: the restore was cut short");
    let (code, said) = code_of(&dir, "$NV restore . B");
    assert_eq!(code, 0, "{kind}: {said}");
    assert!(!dir.join(".nv/restoring").exists(), "{kind}");
    assert_eq!(ok(&dir, "$NV status . --unrecorded"), "", "{kind}");
  }
}

/// A name that is not UTF-8 in the way of a restore is said so that it can be found: quoted, with
/// the byte escaped, as Git prints it, not with that byte replaced by one that is not in the name.
#[test]
fn a_name_that_is_not_utf8_in_the_way_is_named_as_it_is() {
  let dir = workspace("not-utf8-in-the-way");
  if !names_need_not_be_utf8(&dir) {
    return;
  }
  ok(&dir, "$NV mark . A0 && mkdir -p a && printf 'x\\n' > \"a/$(printf 'n\\377')\" && $NV mark . B && $NV restore . A0 >/dev/null");
  ok(&dir, "mkdir -p a && printf 'mine\\n' > \"a/$(printf 'n\\377')\" && echo 'a/' >> .gitignore");
  let (code, said) = code_of(&dir, "$NV restore . B");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains(r#""a/n\377""#), "{said}");
  assert_eq!(ok(&dir, "cat \"a/$(printf 'n\\377')\""), "mine");
}

/// Fifty-sixth round: a file whose name is not UTF-8 was committed, and the server refused every
/// push of the commit, and of each after it, until it was made again by hand. It is recorded, so
/// that going back loses nothing, and not committed; renamed, it is.
#[test]
fn a_name_that_is_not_utf8_is_recorded_and_not_committed() {
  let dir = workspace("not-utf8-commit");
  if !names_need_not_be_utf8(&dir) {
    return;
  }
  ok(&dir, "printf 'x\\n' > \"d/caf$(printf '\\351')\"");
  let state = id_of(&ok(&dir, "$NV mark . kept"));
  let (code, said) = code_of(&dir, "$NV commit . latin");
  assert_ne!(code, 0, "{said}");
  assert!(said.contains(r#""d/caf\351""#) && said.contains("not UTF-8") && said.contains("Nothing was committed"), "{said}");
  assert!(ok(&dir, "$NV git log --format=%s").starts_with("base"), "nothing committed");
  let (_, refused) = code_of(&dir, "$NV git add -A && $NV git commit -q -m latin");
  assert!(refused.contains("not UTF-8"), "{refused}");
  ok(&dir, &format!("rm \"d/caf$(printf '\\351')\" && $NV restore . {state} >/dev/null"));
  assert_eq!(ok(&dir, "cat \"d/caf$(printf '\\351')\""), "x", "the state has it");
  // Fifty-seventh round: edited and not reported, it is not recorded, and the refusal said it was.
  let (code, said) = code_of(&dir, "echo v2 > \"d/caf$(printf '\\351')\" && $NV commit . latin --recorded");
  assert_ne!(code, 0, "{said}");
  assert!(!said.contains("It is recorded"), "{said}");
  ok(&dir, "mv \"d/caf$(printf '\\351')\" d/café && $NV commit . renamed");
  assert!(ok(&dir, "$NV git log --format=%s").starts_with("renamed"));
}

/// Fifty-second round: a checkout of a store starts on a commit other workspaces have, and that
/// one may be on a ref already. Amending it made the workspace a history of its own that no ref
/// reaches, and every push and sync after was refused. It is refused, as amending the ref's tip
/// is; amending a commit the workspace made itself is not.
#[test]
fn a_checkout_does_not_amend_the_commit_it_started_on() {
  let dir = workspace("amend-start");
  for left in ["../amend-start-k", "../amend-new"] {
    let _ = std::fs::remove_dir_all(dir.join(left));
  }
  ok(&dir, "echo one > f.txt && $NV commit . first >/dev/null && $NV checkout .nv/store heads/main ../amend-start-k >/dev/null");
  let k = dir.join("../amend-start-k");
  ok(&k, "echo two >> f.txt");
  let (code, said) = code_of(&k, "$NV git commit -a --amend -m amended");
  assert_eq!(code, 128, "{said}");
  assert!(said.contains("cannot amend"), "{said}");
  assert_eq!(ok(&k, "$NV git log --format=%s"), ok(&dir, "$NV git log --format=%s"));
  // A commit of its own is its own to amend.
  ok(&k, "$NV git commit -qam mine && echo three >> f.txt && $NV git commit -qa --amend -m 'mine, amended'");
  assert_eq!(ok(&k, "$NV git log -1 --format=%s"), "mine, amended");
  // And the first commit of a workspace that started from nothing.
  ok(
    &dir,
    "mkdir ../amend-new && cd ../amend-new && $NV git init -q && echo x > x && $NV commit . x >/dev/null && echo y > x && $NV git commit -qa --amend -m again",
  );
}

#[test]
fn a_file_only_others_may_execute_is_not_executable_as_git_sees_it() {
  // Fifty-third round: a file of mode 0655 was recorded as 100755; Git looks at the owner's bit
  // alone and records 100644, so nv's commit had another tree and another Git id than Git's.
  let dir = workspace("exec-owner");
  ok(&dir, "echo x > f && chmod 0655 f && echo y > g && chmod 0744 g && $NV commit . modes >/dev/null");
  let tree = ok(&dir, "$NV git ls-tree HEAD");
  assert!(tree.lines().any(|l| l.starts_with("100644") && l.ends_with("\tf")), "{tree}");
  assert!(tree.lines().any(|l| l.starts_with("100755") && l.ends_with("\tg")), "{tree}");
  // Made executable and committed, the owner's bit taken away again is a change, and checking
  // the file out puts it back.
  ok(&dir, "chmod 0755 f && $NV commit . exec >/dev/null && chmod 0655 f");
  assert_eq!(ok(&dir, "$NV git status --short"), "M f", "a file the owner may not run is a change");
  ok(&dir, "$NV git checkout -- f");
  assert_eq!(ok(&dir, "perl -e 'printf \"%o\", (stat shift)[2] & 07777' f"), "755");
}

/// Fifty-fourth round: `nv mark <dir> 9429e17b`, the start of a recorded state's id, was taken,
/// and from then on `nv restore <dir> 9429e17b`, copied from `nv log`, went to the mark's state.
/// A name restore would take for the start of an id is no name.
#[test]
fn a_mark_cannot_take_a_name_restore_takes_for_the_start_of_an_id() {
  let dir = workspace("mark-hex-name");
  let first = id_of(&ok(&dir, "echo one > a.txt && $NV snapshot ."));
  let prefix = &first[..8];
  let (code, said) = code_of(&dir, &format!("echo two > a.txt && $NV mark . {prefix}"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("start of"), "{said}");
  assert!(!dir.join(".nv/marks").join(prefix).exists(), "{said}");
  ok(&dir, &format!("$NV restore . {prefix} >/dev/null"));
  assert_eq!(ok(&dir, "cat a.txt"), "one");
  // A name with a letter past `f`, or under six digits, is still a name.
  ok(&dir, "$NV mark . deadbeefz >/dev/null && $NV mark . abc >/dev/null");
}

/// Ninety-ninth round: `nv mark <dir> checkpoint-unit` was taken, and a passed check of `unit`
/// then wrote its state over the mark's, unsaid. `checkpoint-` names are the checks' own.
#[test]
fn a_mark_cannot_take_a_name_a_check_gives() {
  let dir = workspace("mark-checkpoint-name");
  for name in ["checkpoint-unit", "Checkpoint-x"] {
    let (code, said) = code_of(&dir, &format!("echo two > a.txt && $NV mark . {name}"));
    assert_ne!(code, 0, "{said}");
    assert!(said.contains("checkpoint-"), "{said}");
    assert!(!dir.join(".nv/marks").join(name).exists(), "{said}");
  }
  ok(&dir, "$NV mark . checkpoint >/dev/null && $NV mark . my-checkpoint-x >/dev/null");
}

/// A restore cut short twice, the second time after it kept what the files had become: a path
/// that had been a file and is a directory again, holding the state's files, is not a file gone.
/// The run that finished it took `sub` for a removal, and the next snapshot dropped `sub/` from
/// the head while the files stayed on disk and status said nothing (fifty-fifth round).
#[test]
fn a_restore_finished_after_two_cuts_keeps_a_directory_that_was_a_file() {
  let dir = workspace("restore-cut-twice-dir");
  ok(&dir, "mkdir -p sub/bulk && for i in 0 1 2 3 4 5; do echo f$i > sub/bulk/f$i; done && $NV mark . X");
  ok(&dir, "rm -r sub && echo file > sub && echo a2 > a.txt && $NV snapshot .");
  let _ = code_of(&dir, "NV_DIE_AT=restore-noted $NV restore . X --tracked");
  ok(&dir, "rm sub && mkdir -p sub/bulk && for i in 0 1 2; do echo f$i > sub/bulk/f$i; done && echo more >> sub/bulk/f0");
  let _ = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . X");
  let (code, said) = code_of(&dir, "$NV restore . X");
  assert_eq!(code, 0, "{said}");
  assert!(!dir.join(".nv/restoring").exists());
  assert_eq!(ok(&dir, "$NV since . X"), "", "the files are the state's");
  ok(&dir, "$NV snapshot . && $NV commit . c");
  assert_eq!(ok(&dir, "$NV git ls-tree -r --name-only HEAD sub | wc -l"), "6");
}

/// A restore cut short, and a directory of files both states have made a link since: finishing
/// it, with or without `--tracked` (or `--recorded`, the link reported), keeps the link in the
/// state it names, and says it is left on top. With `--tracked` it said nothing, kept nothing of the link, and left `A/d` off the disk
/// (fifty-fifth round).
#[test]
fn a_restore_finished_with_tracked_keeps_a_link_made_of_a_directory() {
  for how in ["", " --tracked", " --recorded"] {
    let dir = workspace(&format!("restore-cut-link-dir{}", how.replace(' ', "")));
    ok(&dir, "mkdir A && echo d > A/d && $NV mark . X && echo b2 > b.txt && $NV snapshot .");
    let _ = code_of(&dir, &format!("NV_DIE_AT=restore-noted $NV restore . X{how}"));
    assert!(dir.join(".nv/restoring").exists(), "the restore was cut short");
    ok(&dir, "rm -r A && ln -s elsewhere A");
    if how == " --recorded" {
      ok(&dir, "$NV record . A");
    }
    let (code, said) = code_of(&dir, &format!("$NV restore . X{how}"));
    assert_eq!(code, 0, "{how}: {said}");
    assert!(said.contains("on top of it: A "), "{how}: says the link is left: {said}");
    let kept = id_of(said.split("kept as").nth(1).unwrap_or_else(|| panic!("{how}: names what it kept: {said}")));
    ok(&dir, &format!("$NV restore . {kept}"));
    assert_eq!(ok(&dir, "readlink A"), "elsewhere", "{how}");
  }
}

/// An untracked file where the state has a directory, with a tracked file of the same name in
/// another case leaving (`Q` and `q`): on a file system that tells the two apart, the file is still in the way,
/// and a restore that does not record what is untracked refuses before it writes anything. It
/// wrote, and failed half-way (fifty-fifth round).
#[test]
fn a_restore_finds_an_untracked_file_in_the_way_beside_a_case_twin_leaving() {
  for how in ["--tracked", "--recorded"] {
    let dir = workspace(&format!("restore-case-twin{how}"));
    if ok(&dir, "echo x > CASE; test -e case && echo folds; rm -f CASE").contains("folds") {
      return; // A file system that folds case: the two are one file there.
    }
    ok(&dir, "mkdir Q && echo base > Q/a && $NV mark . M0");
    ok(&dir, "rm -r Q && mkdir -p Q/a && echo n > Q/a/f && echo low > q && echo b2 > b.txt && $NV snapshot .");
    ok(&dir, "rm -r Q && echo untracked > Q");
    let (code, said) = code_of(&dir, &format!("$NV restore . M0 {how}"));
    assert_eq!(code, 2, "{how}: {said}");
    assert!(said.contains("stand where the state restored has something else: Q"), "{how}: {said}");
    assert_eq!(ok(&dir, "cat Q b.txt q"), "untracked\nb2\nlow", "{how}");
  }
}

/// Fifty-seventh round: a restore finishing one cut short skipped the look it takes at each file
/// just before writing over it: a file a writer saved after the finishing run had looked was
/// written over and was in no state, and a directory made a link was taken away. And a file a
/// writer edited and made unreadable while any restore ran was taken for unchanged, written over,
/// and was in no state: it is left as it is, and named.
#[test]
fn a_restore_finishing_one_cut_short_keeps_what_is_saved_while_it_writes() {
  let dir = workspace("restore-resumed-saved-while-writing");
  ok(&dir, "echo old > f && echo old > g && $NV mark . s1 >/dev/null && echo new > f && echo new > g && $NV mark . s2 >/dev/null");
  code_of(&dir, "NV_DIE_AT=restore-noted $NV restore . s1 >/dev/null 2>&1");
  let (code, said) = code_of(&dir, "(NV_PAUSE_AT=restore-writing $NV restore . s1 2>&1 & sleep 1; echo the-writers-edit > g; wait)");
  assert_eq!(ok(&dir, "cat f"), "old", "{code} {said}");
  let kept = said.split("kept as ").nth(1).and_then(|rest| rest.split_whitespace().next()).map(|id| id.trim_end_matches('.').to_string());
  let kept = kept.unwrap_or_else(|| panic!("the edit is kept, and said: {said}"));
  let to = dir.parent().unwrap().join("restore-resumed-saved-kept");
  let _ = std::fs::remove_dir_all(&to);
  ok(&dir, &format!("$NV checkout .nv/store {kept} {} >/dev/null", to.display()));
  assert_eq!(std::fs::read_to_string(to.join("g")).unwrap_or_default(), "the-writers-edit\n", "{said}");
  let _ = std::fs::remove_dir_all(&to);
  if permissions_bind() {
    let dir = workspace("restore-unreadable-while-writing");
    ok(&dir, "echo old > u && $NV mark . s1 >/dev/null && echo new > u && $NV mark . s2 >/dev/null");
    let (code, said) =
      code_of(&dir, "(NV_PAUSE_AT=restore-writing $NV restore . s1 2>&1 & sleep 1; echo the-writers-edit > u; chmod 000 u; wait)");
    ok(&dir, "chmod 644 u");
    assert_eq!(ok(&dir, "cat u"), "the-writers-edit", "{code} {said}");
    assert!(said.contains("may not be read"), "{said}");
  }
}

/// Fifty-seventh round: with no Git beside it, `nv git switch`, `checkout` and `merge` wrote the
/// other branch's version over a tracked file edited and then made unreadable: left out of the
/// look, it was taken for unchanged. Git goes by what the file system says of it, and refuses.
#[test]
fn a_switch_does_not_write_over_an_unreadable_edit() {
  if !permissions_bind() {
    return;
  }
  for (command, code) in [("switch other", 1), ("checkout other", 1), ("merge other", 2)] {
    let dir = fresh(&format!("switch-over-unreadable-{}", command.split(' ').next().unwrap()));
    ok(
      &dir,
      "$NV git init -q -b main . && echo u1 > u && echo k > k && $NV git add -A && $NV git commit -qm c1 && $NV git branch other \
       && $NV git switch -q other && echo u-other > u && $NV git commit -qam other && $NV git switch -q main",
    );
    if command.starts_with("merge") {
      ok(&dir, "echo k2 > k && $NV git commit -qam main2");
    }
    let (got, said) = code_of(&dir, &format!("echo the-edit > u; chmod 000 u; $NV git {command} 2>&1"));
    ok(&dir, "chmod 644 u");
    assert_eq!(ok(&dir, "cat u"), "the-edit", "{command}: {said}");
    assert_eq!(got, code, "{command}: {said}");
  }
}

/// Fifty-seventh round: while a `nv git reset --hard` was cut short, its files half the commit
/// left and half the one gone to, `nv rebuild` made the commits again and `nv fork` copied the
/// half-written files, and a push sent the commit the reset had left. The snapshot said nothing is
/// recorded until the move is finished; nothing is made, copied or sent either.
#[test]
fn nothing_goes_on_while_a_move_is_cut_short() {
  let dir = workspace("move-cut-short-then-rebuild");
  ok(&dir, "echo a2 > a.txt && echo b2 > b.txt && $NV git commit -qam c1");
  code_of(&dir, "NV_DIE_AT=git-move-file $NV git reset -q --hard HEAD~1");
  assert!(dir.join(".nv/git-moving").exists(), "cut short");
  let id = ok(&dir, "$NV git rev-parse HEAD@{1} 2>/dev/null || $NV git log -1 --format=%H");
  let (code, said) = code_of(&dir, &format!("$NV rebuild . {id} renamed"));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("cut short"), "{said}");
  let fork = dir.parent().unwrap().join("move-cut-short-fork");
  let _ = std::fs::remove_dir_all(&fork);
  let (code, said) = code_of(&dir, &format!("$NV fork . {}", fork.display()));
  assert_ne!(code, 0, "{said}");
  assert!(said.contains("cut short") && !fork.exists(), "{said}");
}

/// Fifty-ninth round: with no Git beside the workspace, the user's file of patterns
/// (`core.excludesFile`) is held to all the same, but a change to it was no reason to look: a
/// line taken away left a file out of `commit --recorded` that `status` showed as new, and a line
/// added let a file recorded before it was published by the next commit.
#[test]
fn a_change_to_the_users_patterns_is_a_reason_to_look_with_no_git_beside() {
  let dir = workspace("users-patterns-no-git");
  let config = dir.join("../agent-users-patterns.gitconfig");
  let patterns = dir.join("../agent-users-patterns.ignore");
  std::fs::write(&config, format!("[core]\n\texcludesFile = {}\n", patterns.display())).unwrap();
  let with = format!("export GIT_CONFIG_GLOBAL='{}'; ", config.display());
  std::fs::write(&patterns, "build/\n").unwrap();
  ok(&dir, &format!("{with} mkdir build && echo out > build/out && $NV commit . first >/dev/null 2>&1 || true"));
  std::fs::write(&patterns, "").unwrap();
  ok(&dir, &format!("{with} $NV commit . second --recorded >/dev/null"));
  assert_eq!(ok(&dir, &format!("{with} $NV git show --name-only --format= HEAD")), "build/out");
  // The other way: recorded, then left out by a line added.
  ok(&dir, &format!("{with} echo t > t.out && $NV snapshot . >/dev/null"));
  std::fs::write(&patterns, "*.out\n").unwrap();
  for how in ["--recorded", ""] {
    let (_, said) = code_of(&dir, &format!("{with} $NV commit . third {how}"));
    assert!(!ok(&dir, &format!("{with} $NV git ls-tree -r --name-only HEAD")).contains("t.out"), "{how}: {said}");
  }
  let _ = std::fs::remove_file(&patterns);
  let _ = std::fs::remove_file(&config);
}

/// Ninety-ninth round: a directory made a link to a copy of it while a restore placed its files.
/// The restore made way for the directory, keeping the link, and wrote only the files of it that it
/// had to change: the rest of the directory was not on disk, the restore said it had restored, and
/// the next commit published their removal. A directory it makes where a link stood holds all the
/// state has under it.
#[test]
fn a_directory_a_restore_makes_where_a_link_stood_holds_all_the_state_has_there() {
  let dir = workspace("restore-link-made-way");
  ok(&dir, "mkdir k && echo p0 > k/p && echo q0 > k/q && echo big0 > k/big && $NV snapshot . >/dev/null && $NV mark . m0 >/dev/null");
  ok(&dir, "echo PL > k/p && $NV snapshot . >/dev/null");
  let (_, said) = code_of(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . m0 > ../made-way.out 2>&1) & sleep 0.6; rm -rf ../outside ../d-away; cp -a k ../outside && mv k ../d-away && ln -s \"$PWD/../outside\" k; wait; cat ../made-way.out; (if [ -L k ]; then echo link; elif [ -d k ]; then echo directory; else echo file; fi); cat k/p k/q k/big",
  );
  assert!(said.contains("directory\np0\nq0\nbig0\n"), "the directory made where the link stood is not the state's: {said}");
}

/// Hundredth round: the ninety-ninth round's fix held only where the link was made in the moment
/// before the restore wrote the directory's first file, and nothing was removed under it. Made a
/// moment earlier (before the look at that file, or before the restore began to write), or with a
/// file under it removed first, the link was taken for a writer's save, kept, and the directory
/// made in its place held only what the restore wrote: the rest was not on disk, the restore said
/// it had restored, and the next commit published the removal.
#[test]
fn a_directory_a_restore_makes_where_a_link_stood_holds_all_there_whenever_the_link_was_made() {
  for (at, removal) in [("restore-noted", false), ("restore-writing", false), ("restore-placing", true), ("restore-writing", true)] {
    let dir = workspace(&format!("restore-link-made-way-{at}-{removal}"));
    ok(&dir, "mkdir k && echo p0 > k/p && echo q0 > k/q && $NV snapshot . >/dev/null && $NV mark . m0 >/dev/null");
    ok(&dir, &format!("echo PL > k/p {} && $NV snapshot . >/dev/null", if removal { "&& echo L > k/l" } else { "" }));
    let (_, said) = code_of(
      &dir,
      &format!(
        "(NV_NO_WATCH=1 NV_PAUSE_AT={at} $NV restore . m0 > ../made-way.out 2>&1) & sleep 0.6; rm -rf ../outside ../d-away; cp -a k ../outside && mv k ../d-away && ln -s \"$PWD/../outside\" k; wait; cat ../made-way.out; (if [ -L k ]; then echo link; elif [ -d k ]; then echo directory; else echo file; fi); cat k/p k/q; ls k; NV_NO_WATCH=1 $NV status ."
      ),
    );
    assert!(
      said.contains("directory\np0\nq0\np\nq\n"),
      "{at}, removal {removal}: the directory made where the link stood is not the state's: {said}"
    );
    assert!(!said.contains("D k/"), "{at}, removal {removal}: a file of the state is gone: {said}");
  }
}

/// Hundredth round: `nv git switch` and `nv git reset --hard` (no Git beside the workspace) made a
/// directory where a link was put in their window, and wrote into it only the files the move
/// changed: the rest showed as deleted, and the next commit removed them.
#[test]
fn a_directory_a_git_move_makes_where_a_link_stood_holds_all_there() {
  for command in ["git switch main", "git reset --hard main"] {
    let dir = fresh(&format!("git-move-link-made-way-{}", command.len()));
    ok(
      &dir,
      "$NV git init -q -b main . && echo a0 > a && mkdir d && echo p0 > d/p && echo q0 > d/q && $NV git add -A && $NV git commit -q -m c0 && $NV git switch -q -c b && echo PB > d/p && $NV git add -A && $NV git commit -q -m onb",
    );
    let (_, said) = code_of(
      &dir,
      &format!(
        "(NV_NO_WATCH=1 NV_PAUSE_AT=git-move-placing $NV {command} > ../move.out 2>&1) & sleep 0.6; rm -rf ../outside ../d-away; cp -a d ../outside && mv d ../d-away && ln -s \"$PWD/../outside\" d; wait; cat ../move.out; (if [ -L d ]; then echo link; elif [ -d d ]; then echo directory; else echo file; fi); cat d/p d/q; echo status; NV_NO_WATCH=1 $NV git status --porcelain"
      ),
    );
    assert!(said.contains("directory\np0\nq0\nstatus\n"), "{command}: the directory made where the link stood is not the commit's: {said}");
    assert!(!said.contains("D d/q"), "{command}: a file of the commit is gone: {said}");
  }
}

/// Ninety-ninth round: an edit made to a checkout's file once the tree was in place and before the
/// checkout noted when its files last changed, its size kept and its time put back, was vouched
/// for by the checkout's index: `status` said nothing, and a sync later wrote over it unsaid. What
/// the index vouches for is dated by the file system's own clock before anyone can see the files.
#[test]
fn an_edit_made_while_a_checkout_is_placed_is_seen() {
  let dir = workspace("checkout-placed-edit");
  ok(&dir, "printf 'orig\\n' > e.txt && $NV snapshot . >/dev/null && $NV commit . c0 >/dev/null");
  let (_, said) = code_of(
    &dir,
    "rm -rf ../co ../ref; (NV_NO_WATCH=1 NV_PAUSE_AT=checkout-placed $NV checkout .nv/store main ../co > ../co.out 2>&1) & \
     for i in $(seq 100); do [ -f ../co/e.txt ] && break; sleep 0.05; done; touch -r ../co/e.txt ../ref; printf 'MINE' | dd of=../co/e.txt conv=notrunc 2>/dev/null; touch -r ../ref ../co/e.txt; wait; cat ../co.out; cat ../co/e.txt; NV_NO_WATCH=1 $NV status ../co",
  );
  assert!(said.contains("MINE"), "the edit was not made: {said}");
  assert!(said.contains("M e.txt"), "the edit is not seen: {said}");
}

/// Ninety-ninth round: an edit made to a file a restore (or a sync, or a switch) had just put in
/// place, before it looked at what it had written, its size kept and its time put back, was dated
/// before the restore's own look and taken for the restore's: nothing saw it, and the next
/// command that wrote the file lost it. What is vouched for is read back first.
#[test]
fn an_edit_made_as_a_restore_puts_a_file_in_place_is_seen() {
  let dir = workspace("restore-placed-edit");
  ok(
    &dir,
    "printf 'two1\\n' > a.txt && $NV snapshot . >/dev/null && $NV mark . m2 >/dev/null && printf 'one1\\n' > a.txt && $NV snapshot . >/dev/null",
  );
  let (_, said) = code_of(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=place-placed $NV restore . m2 > ../rp.out 2>&1) & \
     for i in $(seq 100); do grep -q two1 a.txt && break; sleep 0.05; done; touch -r a.txt ../ref; printf 'MINE' | dd of=a.txt conv=notrunc 2>/dev/null; touch -r ../ref a.txt; wait; cat ../rp.out; cat a.txt; NV_NO_WATCH=1 $NV since . m2 2>&1",
  );
  assert!(said.contains("MINE"), "the edit was not made: {said}");
  assert!(said.lines().any(|l| l == "M a.txt") && !said.contains("nothing differs"), "the edit is not seen: {said}");
}

/// Sixty-first round: a save renamed over the path while a restore wrote there was swapped out,
/// under `.nv/writing`, and the restore stopped before it kept it (killed; out of space, or of
/// time, is the same). The next command cleared what the stopped one left, the save with it, and
/// finishing the restore as it said to lost it for good. It is moved aside and named, and never
/// removed.
#[test]
fn a_save_swapped_out_by_a_restore_that_stopped_is_not_removed() {
  let dir = workspace("restore-swapped-killed");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null");
  let (_, said) = code_of(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing NV_DIE_AT=restore-swapped $NV restore . base >/dev/null 2>&1) & sleep 1 && echo SAVED > .a.tmp && mv -f .a.tmp a.txt && wait; NV_NO_WATCH=1 $NV snapshot . 2>&1; NV_NO_WATCH=1 $NV restore . base 2>&1; grep -rl SAVED .nv/aside",
  );
  assert!(said.contains(".nv/aside"), "the save was removed: {said}");
  // What `grep -rl` found; the shell's word that it killed the restore may come after it.
  assert!(said.lines().any(|l| l.starts_with(".nv/aside/")), "the save is not under .nv/aside: {said}");
}

/// Sixty-second round: what a stopped command took out of a path went to `.nv/aside` under its
/// process's number, and a later one of the same number (the numbers come round) renamed its own
/// over it. Each is kept under a name of its own.
#[test]
fn what_is_kept_aside_is_not_written_over_by_a_later_process_of_the_same_number() {
  let dir = workspace("aside-same-number");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null && $NV mark . two >/dev/null");
  let said = ok(
    &dir,
    "for w in FIRST SECOND; do mkdir -p .nv/writing/4000000-0 && echo $w > .nv/writing/4000000-0/s0 && NV_NO_WATCH=1 $NV restore . base >/dev/null 2>&1 && NV_NO_WATCH=1 $NV restore . two >/dev/null 2>&1; done; cat .nv/aside/* | sort | tr '\\n' ' '",
  );
  assert_eq!(said.trim(), "FIRST SECOND", "{said}");
}

/// Sixty-second round: where what a stopped command took out of a path could not be moved to
/// `.nv/aside` (no inode left, say), the sweep removed it with the rest. It is left where it is.
#[test]
fn what_cannot_be_moved_aside_is_not_swept_away() {
  let dir = workspace("aside-cannot-move");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null");
  let said = ok(
    &dir,
    "mkdir -p .nv/writing/4000000-0 && echo SAVED > .nv/writing/4000000-0/s0 && echo in-the-way > .nv/aside && NV_NO_WATCH=1 $NV restore . base >/dev/null 2>&1; grep -rl SAVED .nv | wc -l",
  );
  assert_eq!(said.trim(), "1", "the save was removed: {said}");
}

/// Sixty-first round: a pipe put at the path while a restore wrote there was swapped out, and the
/// restore opened it to read it, and waited for ever holding the workspace. It is not opened: it is
/// moved aside, as it was, and the restore goes on.
#[test]
fn a_pipe_put_at_the_path_while_a_restore_writes_does_not_stop_it() {
  let dir = workspace("restore-pipe-window");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null");
  let (code, said) = code_of(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . base > ../pipe.out 2>&1; echo restore=$? >> ../pipe.out) & sleep 1 && rm a.txt && mkfifo a.txt && wait; cat ../pipe.out; if [ -p a.txt ]; then echo 'a pipe still'; else cat a.txt; fi; find .nv/aside -type p | wc -l | tr -d ' '",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("restore=0"), "{said}");
  let lines: Vec<&str> = said.lines().collect();
  assert_eq!(lines[lines.len() - 2..], ["a1", "1"], "{said}");
}

/// Sixty-first round: a restore kept a save renamed over the path in its window, in one state, and
/// then the file it had held open, as it was looked at, in another on top: it named that one as
/// what was on disk, and going there gave back the version from before the save.
#[test]
fn a_restore_names_the_state_that_has_what_was_saved_in_its_window() {
  let dir = workspace("restore-names-save");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null");
  let said = ok(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . base > ../named.out 2>&1) & sleep 1 && echo SAVED > .a.tmp && mv -f .a.tmp a.txt && wait; cat ../named.out",
  );
  let kept = said.split("kept as ").nth(1).map(|rest| rest.chars().take(64).collect::<String>()).unwrap_or_default();
  assert_eq!(kept.len(), 64, "{said}");
  assert_eq!(ok(&dir, &format!("NV_NO_WATCH=1 $NV restore . {kept} >/dev/null 2>&1; cat a.txt")), "SAVED", "{said}");
}

/// A restore that finishes one cut short writes over a file saved in its window, renamed in, as
/// one that is not finishing does not: what it swaps out is kept (sixty-third round: the save was
/// in no state, nowhere in `.nv`, and not on disk).
#[test]
fn a_save_made_while_a_restore_cut_short_is_finished_is_kept() {
  let dir = workspace("finish-restore-save");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null");
  ok(&dir, "NV_NO_WATCH=1 NV_DIE_AT=restore-noted $NV restore . base >/dev/null 2>&1; true");
  let check = ok(&dir, "NV_NO_WATCH=1 $NV snapshot . 2>&1; true");
  let id = check
    .split("nv restore <dir> ")
    .nth(1)
    .map(|rest| rest.chars().take_while(|c| c.is_ascii_hexdigit()).collect::<String>())
    .unwrap_or_default();
  assert!(!id.is_empty(), "{check}");
  let said = ok(
    &dir,
    &format!(
      "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . {id} > ../finish.out 2>&1) & sleep 1 && echo SAVED > .a.tmp && mv -f .a.tmp a.txt && wait; cat ../finish.out"
    ),
  );
  let kept = said.split("kept as ").nth(1).map(|rest| rest.chars().take(64).collect::<String>()).unwrap_or_default();
  assert_eq!(kept.len(), 64, "{said}");
  assert_eq!(ok(&dir, &format!("NV_NO_WATCH=1 $NV restore . {kept} >/dev/null 2>&1; cat a.txt")), "SAVED", "the save was lost: {said}");
}

/// A writer that writes a file in place (`echo > file`: opened and truncated first, written
/// after), whose open comes before a restore swaps its file in and whose write comes after the
/// restore read what it swapped out: what it wrote is kept, not removed with the file it went into
/// (sixty-third round: the restore kept what it read, the emptied file, and removed the rest).
#[test]
fn a_write_into_a_file_a_restore_swapped_out_after_it_was_read_is_kept() {
  let dir = workspace("inplace-straddle");
  ok(&dir, "echo a2 > a.txt && echo b2 > b.txt && $NV git commit -qam second");
  let said = ok(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . base > ../straddle.out 2>&1) & sleep 0.7; exec 3>a.txt; sleep 2; echo THE-WRITERS-SAVE >&3; exec 3>&-; wait; cat ../straddle.out; grep -rl THE-WRITERS-SAVE a.txt .nv/aside 2>/dev/null; true",
  );
  assert!(said.lines().any(|line| line == "a.txt" || line.starts_with(".nv/aside/")), "the save is nowhere: {said}");
}

/// Sixty-first round: with no Git beside it, `nv git merge` wrote the file it left with both
/// versions over a save made after it looked, renamed in or written in place, and the save was in
/// no file and no state. It is swapped in, and what comes out is kept.
#[test]
fn a_save_made_while_a_merge_writes_both_versions_is_kept() {
  for how in ["rename", "inplace"] {
    let dir = fresh(&format!("merge-window-{how}"));
    ok(
      &dir,
      "$NV git init -q -b main . && printf 'one\nmid\n' > f && echo k > k && $NV git add -A && $NV git commit -q -m first && $NV git checkout -q -b other && printf 'two-other\nmid\n' > f && $NV git commit -q -am other && $NV git checkout -q main && printf 'two-main\nmid\n' > f && $NV git commit -q -am main",
    );
    let save = if how == "rename" { "printf 'SAVED\\nmid\\n' > .f.tmp && mv -f .f.tmp f" } else { "printf 'SAVED\\nmid\\n' > f" };
    let (_, said) = code_of(
      &dir,
      &format!(
        "(NV_NO_WATCH=1 NV_PAUSE_AT=git-move-placing $NV git merge other > ../m.out 2>&1) & sleep 1 && {save} && wait; cat ../m.out"
      ),
    );
    let log = ok(&dir, "$NV log . 2>/dev/null | grep -o '[0-9a-f]\\{64\\}' | sort -u");
    let found = log.lines().any(|id| {
      let (_, said) = code_of(&dir, &format!("$NV checkout .nv/store {id} ../s-{id} >/dev/null 2>&1 && cat ../s-{id}/f; rm -rf ../s-{id}"));
      said.contains("SAVED")
    });
    assert!(found, "{how}: the save is in no state: {said}");
  }
}

/// Fifty-ninth round: a write that reached a file after the restore last looked at it, and before
/// the restore wrote over it, was on disk no more and in no state (a writer appending a line every
/// millisecond lost one about every restore). The file it went into is held open, and what reached
/// it is kept.
#[test]
fn a_write_after_the_last_look_and_before_the_restore_writes_is_kept() {
  let dir = workspace("restore-late-write");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null");
  ok(&dir, "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . base >/dev/null 2>&1) & sleep 1 && echo LATE >> a.txt && wait");
  assert_eq!(ok(&dir, "cat a.txt"), "a1");
  let log = ok(&dir, "$NV log . 2>/dev/null | grep -o '[0-9a-f]\\{12,\\}' | head -5");
  let found = log.lines().any(|id| {
    let (_, said) =
      code_of(&dir, &format!("$NV checkout .nv/store {id} ../late-{id} >/dev/null 2>&1 && cat ../late-{id}/a.txt; rm -rf ../late-{id}"));
    said.contains("LATE")
  });
  assert!(found, "the late write is in no state: {log}");
}

/// Sixtieth round: holding the file open keeps only what is written into that file. A writer that
/// saves as editors do (a new file renamed over the path), one that makes a file where there was
/// none, one that puts a link where the file was, and one that only marks it executable, after the
/// restore's last look and before it writes: each was on disk no more and in no state. The restore
/// now swaps its file in, and keeps what it took out where that is not what it looked at.
#[test]
fn a_file_put_in_place_after_the_last_look_and_before_the_restore_writes_is_kept() {
  for (name, setup, write, kept) in [
    ("renamed", "echo a2 > a.txt", "echo LATE > tmp.x && mv tmp.x a.txt", "a.txt:LATE"),
    ("made", "rm a.txt", "echo LATE > a.txt", "a.txt:LATE"),
    ("removed-then-made", "echo a2 > a.txt", "rm a.txt && echo LATE > a.txt", "a.txt:LATE"),
    ("linked", "echo a2 > a.txt", "rm a.txt && ln -s LATE a.txt", "a.txt->LATE"),
    ("executable", "echo a2 > a.txt", "chmod +x a.txt", "a.txt:x"),
    // Written into, its size and the time it was written put back: only the time the file system
    // says it last changed tells, and the exchange changes that too.
    ("same-size-and-time", "echo a2 > a.txt", "touch -r a.txt ../ref-same && echo XY > a.txt && touch -r ../ref-same a.txt", "a.txt:XY"),
    (
      "gone-then-made",
      "echo b > b.txt && $NV snapshot . >/dev/null && rm b.txt && $NV snapshot . >/dev/null && echo b > b.txt",
      "rm b.txt && echo LATE > b.txt",
      "b.txt:LATE",
    ),
  ] {
    let dir = workspace(&format!("restore-late-{name}"));
    ok(&dir, &format!("{setup} && $NV snapshot . >/dev/null"));
    // Back to the commit, which `b.txt` is not in for the last case.
    ok(&dir, &format!("(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . base >/dev/null 2>&1) & sleep 1 && {write} && wait"));
    let log = ok(&dir, "$NV log . 2>/dev/null | grep -o '[0-9a-f]\\{12,\\}' | head -6");
    let (file, what) = kept.split_once([':', '-']).unwrap();
    let found = log.lines().any(|id| {
      let look = match what {
        ">LATE" => format!("readlink ../late-{id}/{file}"),
        "x" => format!("test -x ../late-{id}/{file} && echo x"),
        _ => format!("cat ../late-{id}/{file}"),
      };
      let (_, said) = code_of(&dir, &format!("$NV checkout .nv/store {id} ../late-{id} >/dev/null 2>&1 && {look}; rm -rf ../late-{id}"));
      said.trim() == what.trim_start_matches('>')
    });
    assert!(found, "{name}: the late write is in no state: {log}");
  }
}

/// Sixty-first round: a restore looked for a link on the way to a directory once, and took the
/// directory for one from then on. A directory replaced by a link to elsewhere after the first of
/// its files was written had the second written through the link, over a file outside the
/// workspace.
#[test]
fn a_directory_made_a_link_while_a_restore_writes_its_files_is_not_written_through() {
  let dir = workspace("restore-link-between");
  let out = dir.parent().unwrap().join("outside-link-between");
  let away = dir.parent().unwrap().join("away-link-between");
  let _ = std::fs::remove_dir_all(&out);
  let _ = std::fs::remove_dir_all(&away);
  std::fs::create_dir_all(&out).unwrap();
  std::fs::write(out.join("y.txt"), "OUTSIDE\n").unwrap();
  ok(
    &dir,
    "echo y1 > d/y.txt && $NV snapshot . >/dev/null && $NV mark . m1 >/dev/null && echo x3 > d/x.txt && echo y3 > d/y.txt && $NV snapshot . >/dev/null",
  );
  ok(
    &dir,
    &format!(
      "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . m1 >/dev/null 2>&1 &) ; for i in $(seq 1 600); do grep -q '^x1$' d/x.txt 2>/dev/null && break; sleep 0.01; done; mv d {} && ln -s {} d && sleep 4",
      away.display(),
      out.display()
    ),
  );
  assert_eq!(std::fs::read_to_string(out.join("y.txt")).unwrap(), "OUTSIDE\n", "written through the link");
}

/// Sixtieth round: `nv git reset --hard`, `nv git restore <path>` and `nv git checkout -- <path>`
/// (no Git beside them) record a file before they write over it, but not what reaches it after
/// that look: a line appended, or a file saved as editors save, was on disk no more and in no
/// state. They now swap their file in, and keep what comes out where it is not what they looked at.
#[test]
fn a_write_after_nv_git_looked_and_before_it_writes_is_kept() {
  for command in ["reset -q --hard HEAD", "restore a.txt", "checkout -q -- a.txt"] {
    for (name, write) in [("appended", "echo LATE >> a.txt"), ("renamed", "echo LATE > tmp.x && mv tmp.x a.txt")] {
      let dir = workspace(&format!("git-late-{}-{name}", command.split(' ').next().unwrap()));
      let _ = std::fs::remove_dir_all(dir.parent().unwrap().join("late"));
      ok(&dir, "echo a2 > a.txt");
      ok(&dir, &format!("(NV_NO_WATCH=1 NV_PAUSE_AT=git-move-placing $NV git {command} >/dev/null 2>&1) & sleep 1 && {write} && wait"));
      assert_eq!(ok(&dir, "cat a.txt"), "a1", "{command} {name}");
      let log = ok(&dir, "$NV log . 2>/dev/null | grep -o '[0-9a-f]\\{12,\\}' | head -6");
      let found = log.lines().any(|id| {
        let (_, said) = code_of(
          &dir,
          &format!("$NV checkout .nv/store {id} ../late-{id} >/dev/null 2>&1 && cat ../late-{id}/a.txt; rm -rf ../late-{id}"),
        );
        said.contains("LATE")
      });
      assert!(found, "{command} {name}: the late write is in no state: {log}");
    }
  }
}

/// Sixtieth round: `nv restore` and `nv rebuild` went ahead while `nv git merge` was stopped on a
/// conflict, as `nv commit`, `nv sync` and `nv push` do not: the restore put a state's files
/// under a merge still to be concluded, whose commit then took them for the merge's.
#[test]
fn restore_and_rebuild_wait_for_a_stopped_merge() {
  let dir = workspace("restore-in-stopped-merge");
  ok(
    &dir,
    "$NV git switch -q -c t && echo T > a.txt && $NV git commit -qam t && $NV git switch -q main && echo M > a.txt && $NV git commit -qam m",
  );
  let (code, _) = code_of(&dir, "$NV git merge -q --no-edit t");
  assert_eq!(code, 1);
  let before = ok(&dir, "cat a.txt");
  for command in ["$NV restore . base", "$NV rebuild . HEAD squashed"] {
    let (code, said) = code_of(&dir, command);
    assert_ne!(code, 0, "{command}: {said}");
    assert!(said.contains("`nv git merge` stopped"), "{command}: {said}");
    assert_eq!(ok(&dir, "cat a.txt"), before, "{command}");
  }
}

/// Sixtieth round: two commands of workspaces that share a store, each writing the first file of
/// a directory of the store's shared copies, met: the one whose write found no directory found it
/// there when it looked, made by the other, and gave up (`nv restore` exit 1, the file not
/// written). A directory made by someone else meanwhile is one to write into.
#[test]
fn a_shared_copys_directory_made_by_another_meanwhile_is_written_into() {
  let dir = workspace("shared-copy-dir-race");
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null && rm -rf .nv/store/files");
  let (code, said) = code_of(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=shared-copy-missing $NV restore . base > ../race.out 2>&1; echo \"exit $?\" >> ../race.out) & sleep 1 && for i in $(seq 0 255); do mkdir -p .nv/store/files/$(printf %02x $i); done; wait; cat ../race.out",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("exit 0"), "{said}");
  assert_eq!(ok(&dir, "cat a.txt"), "a1", "{said}");
}

/// Sixtieth round: a fork made while a restore (or a sync) was writing in the workspace said
/// the restore had been cut short, and made nothing: it looked for what a command cut short
/// leaves before it waited for the workspace, while the restore was still at work. It waits,
/// and is then of the state the restore went to.
#[test]
fn a_fork_waits_for_a_restore_at_work() {
  let dir = workspace("fork-waits-for-restore");
  let _ = std::fs::remove_dir_all(dir.parent().unwrap().join("fork-waits-for-restore-f"));
  ok(&dir, "echo a2 > a.txt && $NV snapshot . >/dev/null");
  let (code, said) = code_of(
    &dir,
    "(NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . base >/dev/null 2>&1 &) ; sleep 1 && $NV fork . ../fork-waits-for-restore-f",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("forked"), "{said}");
  assert_eq!(ok(&dir, "cat ../fork-waits-for-restore-f/a.txt"), "a1");
  let _ = std::fs::remove_dir_all(dir.parent().unwrap().join("fork-waits-for-restore-f"));
}

/// Sixtieth round: the state `nv git reset --hard`, `nv git checkout -- .` and `nv git restore .`
/// keep of what was on disk before them had the edits and not the removals: going back to it
/// brought back files that had been removed.
#[test]
fn the_state_kept_before_nv_git_discards_has_the_removals_too() {
  for command in ["reset -q --hard", "checkout -q -- .", "restore ."] {
    let dir = workspace(&format!("kept-removals-{}", command.split(' ').next().unwrap()));
    ok(&dir, "echo EDIT > a.txt && rm b.txt && rm -r d");
    ok(&dir, &format!("$NV git {command}"));
    assert_eq!(ok(&dir, "cat b.txt d/x.txt"), "b1\nx1", "{command}");
    let kept = ok(&dir, "$NV log . | tail -1 | awk '{print $NF}'");
    ok(&dir, &format!("$NV restore . {kept} >/dev/null"));
    assert_eq!(ok(&dir, "cat a.txt"), "EDIT", "{command}");
    let (code, _) = code_of(&dir, "test -e b.txt || test -e d/x.txt");
    assert_ne!(code, 0, "{command}: the state kept brought back what had been removed");
  }
}

/// Fifty-ninth round: after the workspace a fork was made from appended many snapshots, `nv
/// verify` of the fork's store rewrote its sorted tables (`git.idx`, `objects.idx`, `roots.idx`),
/// where `status`, `log` and the other looks left it as it was. Verifying is looking.
#[test]
fn verifying_a_store_leaves_it_byte_for_byte() {
  let dir = workspace("verify-leaves-the-store");
  let forks = fresh("verify-leaves-the-store-forks");
  let fork = forks.join("f");
  ok(&dir, &format!("$NV fork . {} >/dev/null", fork.display()));
  ok(&dir, "for k in $(seq 1 30); do for i in $(seq 1 300); do echo \"$k $i\" > f$i; done; $NV snapshot . >/dev/null; done");
  let store = format!(
    "cd {}/.nv/store && find . -path ./trees -prune -o -path ./files -prune -o -type f ! -name '*lock' -print | sort | xargs cksum",
    fork.display()
  );
  let before = ok(&dir, &store);
  ok(&dir, &format!("$NV verify {}/.nv/store >/dev/null", fork.display()));
  assert_eq!(ok(&dir, &store), before, "`nv verify` wrote to the store");
}

/// Sixty-fourth round: a tracked directory made a file (or a link), and the paths that were in it
/// reported as written, by a writer or by a fork that saw them go while it copied: `--recorded`
/// committed their removal and left the file out, and a walk found it added after the push.
#[test]
fn a_reported_path_under_a_directory_made_a_file_brings_the_file_in() {
  for made in ["echo new > d", "ln -s a d"] {
    let dir = fresh(&format!("dir-made-file-reported-{}", made.len()));
    ok(
      &dir,
      "$NV git init -q -b main . && mkdir -p a d/e && echo f > a/f && echo g > d/e/g && echo h > d/h && $NV commit . first >/dev/null",
    );
    ok(&dir, &format!("rm -r d && {made} && $NV record . d/h d/e/g && $NV commit . second --recorded >/dev/null"));
    let tree = ok(&dir, "$NV git ls-tree -r --name-only HEAD");
    assert_eq!(tree, "a/f\nd", "{made}");
    assert_eq!(ok(&dir, "$NV status ."), "", "{made}");
  }
}

/// Sixty-fourth round: a restore waiting before it writes, the workspace moved away and another
/// directory made at its path, with files of its own: the restore removed the other directory's
/// file, unread, and said only "No such file or directory". Nothing is written or removed there.
#[test]
fn a_restore_does_not_write_into_what_was_put_where_the_workspace_was() {
  let dir = fresh("moved-in-window");
  ok(
    &dir,
    "$NV git init -q -b main w && echo u1 > w/u && echo k > w/k && $NV commit w first | head -c 64 > first && echo u2 > w/u && echo x2 > w/x && $NV commit w second >/dev/null",
  );
  let (code, said) = code_of(
    &dir,
    "( NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore w $(cat first) > out 2>&1; echo \"rc $?\" >> out ) & sleep 1; mv w w.moved && mkdir w && echo OTHER-U > w/u && echo OTHER-X > w/x; while ! grep -q '^rc ' out; do sleep 0.2; done; cat out; echo; cat w/u w/x",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("OTHER-U\nOTHER-X"), "the other directory's files were touched: {said}");
  assert!(said.contains("was moved"), "{said}");
}

/// Sixty-fourth round: a restore finished after a kill, which is to remove a file the state does
/// not have, found a directory there with a file nv does not track in it, and stopped again saying
/// only the name. Said with why, and what to do.
#[test]
fn a_restore_that_cannot_remove_a_directory_made_where_a_file_was_says_why() {
  let dir = fresh("restore-dir-in-way");
  ok(
    &dir,
    "$NV git init -q -b main w && echo u1 > w/u && $NV commit w first | head -c 64 > first && echo z > w/zz && $NV commit w second >/dev/null",
  );
  let (code, said) = code_of(
    &dir,
    "NV_NO_WATCH=1 NV_DIE_AT=restore-noted $NV restore w $(cat first) >/dev/null 2>&1; rm w/zz && mkdir w/zz && echo mine > w/zz/f && NV_NO_WATCH=1 $NV restore w $(cat first) 2>&1; echo rc=$?; cat w/zz/f",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("zz (a directory now"), "{said}");
  // The shell's word that it killed the first restore may come anywhere (last, with bash 3.2).
  assert!(said.contains("rc=1\nmine\n"), "{said}");
}

/// Sixty-fifth round: a writer put a link to a directory outside the workspace where one of the
/// workspace's directories was, while a restore placed its files, between the restore's look for
/// links and its write: the file was written beyond the link, over one of the same name out
/// there. Nothing is written beyond a link, whenever it was made.
#[test]
fn a_restore_writes_nothing_beyond_a_link_made_where_a_directory_was_while_it_placed() {
  let dir = fresh("link-in-window");
  ok(
    &dir,
    "mkdir outside && echo precious > outside/f && $NV git init -q -b main w && mkdir w/d && echo v0 > w/d/f && $NV commit w first | head -c 64 > first && echo v1 > w/d/f && $NV snapshot w >/dev/null",
  );
  let (code, said) = code_of(
    &dir,
    "( NV_NO_WATCH=1 NV_PAUSE_AT=place-put $NV restore w $(cat first) > out 2>&1; echo \"rc $?\" >> out ) & sleep 1; mv w/d d.real && ln -s \"$PWD/outside\" w/d; while ! grep -q '^rc ' out; do sleep 0.2; done; cat out; echo; cat outside/f",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("precious\n"), "the file beyond the link was written over: {said}");
}

/// The same, for `nv git reset --hard`.
#[test]
fn a_hard_reset_writes_nothing_beyond_a_link_made_where_a_directory_was_while_it_placed() {
  let dir = fresh("link-in-window-reset");
  ok(
    &dir,
    "mkdir outside && echo precious > outside/f && $NV git init -q -b main w && mkdir w/d && echo v0 > w/d/f && $NV commit w first >/dev/null && echo v1 > w/d/f && $NV commit w second >/dev/null",
  );
  let (code, said) = code_of(
    &dir,
    "( cd w && NV_NO_WATCH=1 NV_PAUSE_AT=place-put $NV git reset -q --hard HEAD~1 > ../out 2>&1; echo \"rc $?\" >> ../out ) & sleep 1; mv w/d d.real && ln -s \"$PWD/outside\" w/d; while ! grep -q '^rc ' out; do sleep 0.2; done; cat out; echo; cat outside/f",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.ends_with("precious\n"), "the file beyond the link was written over: {said}");
}

/// Sixty-fifth round: as `a_restore_does_not_write_into_what_was_put_where_the_workspace_was`, run
/// from inside the workspace as `.`. The command followed the directory for its files and the old
/// path for its store: it recreated `.nv/store` where the workspace had been, and wrote that path
/// into the moved workspace's file, after which every command there said "is not a store". It
/// stops as one given the workspace's path does, and the moved workspace keeps working.
#[test]
fn a_restore_run_as_dot_stops_when_the_workspace_is_moved() {
  let dir = fresh("moved-in-window-dot");
  ok(
    &dir,
    "$NV git init -q -b main w && echo u1 > w/u && echo k > w/k && $NV commit w first | head -c 64 > first && echo u2 > w/u && echo x2 > w/x && $NV commit w second | head -c 64 > second",
  );
  let (code, said) = code_of(
    &dir,
    "( cd w && NV_NO_WATCH=1 NV_PAUSE_AT=restore-placing $NV restore . $(cat ../first) > ../out 2>&1; echo \"rc $?\" >> ../out ) & sleep 1; mv w w.moved; while ! grep -q '^rc ' out; do sleep 0.2; done; cat out",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("was moved"), "{said}");
  assert!(!dir.join("w").exists(), "something was made where the workspace was: {said}");
  let moved = dir.join("w.moved");
  assert_eq!(ok(&moved, "sed -n 's/^store //p' .nv/workspace"), ".nv/store");
  ok(&moved, "$NV status . && $NV restore . $(cat ../first) && $NV restore . $(cat ../second)");
  assert_eq!(std::fs::read_to_string(moved.join("u")).unwrap(), "u2\n");
}

/// Sixty-fifth round: the workspace swapped with another (`mv w w.moved; mv b w`) while a commit
/// or a snapshot looked at its files. What the command recorded went by path into the other
/// workspace: its head, its ref and its log were set to commits its store did not have, and the
/// command said it had committed. Nothing is written into what stands at the path now; the command
/// says the workspace was moved.
#[test]
fn a_commit_writes_nothing_into_a_workspace_put_where_its_own_was() {
  for cmd in ["commit w msg", "snapshot w"] {
    let dir = fresh(&format!("swapped-in-window-{}", &cmd[..4]));
    ok(
      &dir,
      "$NV git init -q -b main w && echo a > w/a && $NV commit w first >/dev/null && echo more >> w/a && $NV git init -q -b main b && echo mine > b/mine && $NV commit b bfirst >/dev/null",
    );
    let before = ok(&dir, "cat b/.nv/workspace b/.nv/store/refs/heads/main b/.nv/oplog | md5sum");
    let (code, said) = code_of(
      &dir,
      &format!(
        "( NV_NO_WATCH=1 NV_PAUSE_AT=snapshot-looked $NV {cmd} > out 2>&1; echo \"rc $?\" >> out ) & sleep 1; mv w w.moved && mv b w; while ! grep -q '^rc ' out; do sleep 0.2; done; cat out"
      ),
    );
    assert_eq!(code, 0, "{said}");
    assert!(said.contains("was moved") && !said.contains("rc 0"), "{cmd}: {said}");
    assert_eq!(ok(&dir, "cat w/.nv/workspace w/.nv/store/refs/heads/main w/.nv/oplog | md5sum"), before, "{cmd}: {said}");
    assert_eq!(ok(&dir.join("w"), "$NV status . && $NV git log --format=%s"), "bfirst", "{cmd}");
    assert_eq!(ok(&dir.join("w.moved"), "$NV git log -1 --format=%s"), "first", "{cmd}");
  }
}

/// Sixty-fifth round: as `a_reported_path_under_a_directory_made_a_file_brings_the_file_in`, for
/// a look that records nothing: `since --recorded` listed only the reported removal.
#[test]
fn a_look_at_reported_paths_under_a_directory_made_a_file_sees_the_file() {
  let dir = fresh("dir-made-file-looked");
  ok(&dir, "$NV git init -q -b main . && mkdir -p d/e && echo g > d/e/g && echo h > d/h && echo k > k && $NV commit . first >/dev/null");
  ok(&dir, "rm -r d && echo NEWFILE > d && $NV record . d/h");
  assert_eq!(ok(&dir, "$NV since . base --recorded"), ok(&dir, "$NV since . base"));
}

/// Sixty-sixth round: a fork made while its workspace was swapped with another (each put at the
/// other's path) copied the other's files under the lock of the first: the fork said "forked",
/// had the other's `.nv` and a mix of both workspaces' files, and its first push took the other's
/// pushed work off the ref. A fork is of the workspace whose lock it holds, or none.
#[test]
fn a_fork_of_a_workspace_swapped_with_another_while_it_copies_is_refused() {
  let dir = fresh("fork-swapped");
  ok(
    &dir,
    "$NV git init -q -b main p && echo p > p/a && $NV commit p pfirst >/dev/null && $NV git init -q -b main q && echo q > q/a && echo q > q/qonly && $NV commit q qfirst >/dev/null",
  );
  let (code, said) = code_of(
    &dir,
    "( NV_PAUSE_AT=fork-looked $NV fork p f > out 2>&1; echo \"rc $?\" >> out ) & sleep 1; mv p p.x && mv q p && mv p.x q; while ! grep -q '^rc ' out; do sleep 0.2; done; cat out",
  );
  assert_eq!(code, 0, "{said}");
  assert!(said.contains("was moved") && !said.contains("rc 0"), "{said}");
  assert!(!dir.join("f").exists(), "{said}");
  assert_eq!(ok(&dir.join("p"), "$NV status . && $NV git log --format=%s"), "qfirst");
  assert_eq!(ok(&dir.join("q"), "$NV status . && $NV git log --format=%s"), "pfirst");
}

/// Sixty-sixth round: a file a restore, a sync or a reset had put in place was vouched for as
/// unchanged up to the end of the command. An edit of the same size made while the command went
/// on writing other files, its time put back (`touch -r`, `cp -p`, `rsync -t`), was taken for
/// nv's own write: the next look found nothing, and the next restore wrote over it. A change the
/// file system dates after the file was put in place is somebody else's.
#[test]
fn an_edit_made_while_a_restore_writes_other_files_is_seen_whatever_its_time() {
  for (name, how) in [("restore", "$NV restore w $(cat first)"), ("reset", "cd w && $NV git reset -q --hard HEAD~1")] {
    let dir = fresh(&format!("edit-in-window-{name}"));
    ok(
      &dir,
      "$NV git init -q -b main w && echo one-1111 > w/a && echo b0 > w/b && $NV commit w first | head -c 64 > first && echo two-2222 > w/a && echo b1 > w/b && $NV commit w second >/dev/null && $NV mark w second",
    );
    let said = ok(
      &dir,
      &format!(
        "( NV_NO_WATCH=1 NV_PAUSE_AT=place-put sh -c '{how}' > out 2>&1; echo \"rc $?\" >> out ) & sleep 3; cat w/a; touch -r w/a when && echo EDIT-999 > w/a && touch -r when w/a; while ! grep -q '^rc ' out; do sleep 0.2; done; cat out"
      ),
    );
    assert!(said.starts_with("one-1111\n") && said.contains("rc 0"), "{name}: {said}");
    assert_eq!(ok(&dir, "cat w/a"), "EDIT-999", "{name}");
    // What a snapshot takes now is the edit: gone elsewhere and back, it is what comes back.
    let back = ok(
      &dir,
      "$NV snapshot w | cut -d' ' -f1 > edited && $NV restore w second >/dev/null && $NV restore w $(cat edited) >/dev/null && cat w/a",
    );
    assert_eq!(back, "EDIT-999", "{name}: the edit is in no state");
  }
}

/// Sixty-sixth round: a store cut back, or put back from a copy, under a workspace that had
/// committed since was said to be a machine that went down. A commit is durable before anything
/// names it: only a store put back loses one, and what is on disk since is then this workspace's
/// change as far as nv can tell, which a commit would publish. That is said, not a crash.
#[test]
fn a_store_put_back_under_a_commit_is_not_called_a_crash() {
  let dir = fresh("store-put-back");
  ok(
    &dir,
    "$NV git init -q -b main w && echo one > w/a && $NV commit w first >/dev/null && for f in objects.seg roots.map git.map; do [ -f w/.nv/store/$f ] && wc -c < w/.nv/store/$f | tr -d ' ' > $f.size || true; done && echo two > w/a && $NV commit w second >/dev/null && for f in objects.seg roots.map git.map; do [ -f $f.size ] && truncate -s $(cat $f.size) w/.nv/store/$f; done; true",
  );
  let (code, said) = code_of(&dir, "$NV commit w third");
  assert!(code != 0 && said.contains("put back from a copy") && !said.contains("machine went down before"), "{said}");
  // It stands on the commit the store still has, not on none, and goes on from there.
  assert!(said.contains("It is at ") && !said.contains("no commit"), "{said}");
  ok(&dir, "$NV commit w third && (cd w && $NV git log --format=%s) | tr '\\n' ' ' > log");
  assert_eq!(ok(&dir, "cat log"), "third first");
}

/// Seventy-fourth round: while a restore was cut short (killed once every file was written),
/// `since --recorded` answered as if the restore had not begun: nothing differed from the state
/// the files had left, and against the one they now are, every file differed. Nobody reported
/// what the restore wrote; until it is finished, a look given `--recorded` looks at everything.
#[test]
fn a_look_given_recorded_while_a_restore_is_cut_short_looks_at_everything() {
  let dir = workspace("recorded-while-restore-cut");
  ok(&dir, "$NV mark . one >/dev/null && echo a2 > a.txt && echo b2 > b.txt && $NV mark . two >/dev/null");
  let (code, said) = code_of(&dir, "NV_DIE_AT=restore-written $NV restore . one");
  assert_ne!(code, 0, "{said}");
  assert_eq!(ok(&dir, "cat a.txt b.txt"), "a1\nb1", "the restore wrote its files before it was killed");
  assert_eq!(ok(&dir, "$NV since . two --recorded 2>/dev/null"), ok(&dir, "$NV since . two 2>/dev/null"));
  assert_eq!(ok(&dir, "$NV since . two 2>/dev/null"), "M a.txt\nM b.txt");
  assert_eq!(ok(&dir, "$NV since . one --recorded 2>/dev/null"), "");
}

/// Seventy-fifth round: a restore to a state with a link where a directory stood, cut short twice
/// once the link was written, and the directory made again by the writer. The second run took the
/// link the first had written for a writer's save and kept it; the third went from that state,
/// had nothing to write at the link, and left the directory "on top" while the index still had
/// the files of the state the restore began on. `since` found nothing, and the next commit
/// published the link while the disk had the directory. What is committed is what is on disk.
#[test]
fn a_restore_cut_short_twice_over_a_link_commits_what_is_on_disk() {
  for made in ["MINE", "OTHER"] {
    let dir = workspace(&format!("restore-cut-twice-link-{made}"));
    ok(&dir, "mkdir q && echo s > q/s && ln -s s q/p && $NV mark . one >/dev/null");
    ok(&dir, "rm q/p && ln -s ../a.txt q/p && echo a2 > a.txt && $NV mark . two >/dev/null");
    ok(&dir, "rm q/p && mkdir q/p && echo MINE > q/p/c2 && $NV mark . m1 >/dev/null");
    for _ in 0..2 {
      code_of(&dir, "NV_DIE_AT=restore-written $NV restore . one");
      assert_eq!(ok(&dir, "readlink q/p"), "s", "{made}: the cut restore wrote the link");
    }
    ok(&dir, &format!("rm -f q/p && mkdir q/p && echo {made} > q/p/c2 && $NV record . q/p q/p/c2"));
    let (code, said) = code_of(&dir, "$NV restore . one");
    assert_eq!(code, 0, "{made}: {said}");
    let disk = ok(&dir, "if [ -L q/p ]; then echo 120000 q/p; else echo 100644 q/p/c2; fi");
    ok(&dir, "$NV commit . after >/dev/null");
    let tree = ok(&dir, "$NV git ls-tree -r HEAD q | grep q/p | awk '{print $1, $4}'");
    assert_eq!(tree, disk, "{made}: what is committed is what is on disk: {said}");
    // As a restore cut short once does: the state is written, and what the writer made is kept.
    assert_eq!(disk, "120000 q/p", "{made}: {said}");
    if made == "OTHER" {
      assert!(said.contains("kept as"), "{made}: {said}");
    }
  }
}

/// Seventy-fourth round: a restore cut short twice, the file it was to remove taken away by the
/// writer in between (its directory made a file) and then made again as it was before the
/// restore. The restore that finished it took the file for one the index knew, left it, and said
/// nothing: the files were not the state, unsaid. It is named and kept as any file made since is.
#[test]
fn a_file_made_again_after_a_restore_was_cut_short_twice_is_named() {
  for target in ["s", "elsewhere"] {
    let dir = workspace(&format!("made-again-after-two-kills-{target}"));
    ok(&dir, "mkdir -p e && echo s > e/s && ln -s s e/p && $NV mark . one >/dev/null && rm e/p && $NV mark . two >/dev/null");
    ok(&dir, "$NV restore . one >/dev/null");
    code_of(&dir, "NV_DIE_AT=restore-written $NV restore . two");
    code_of(&dir, "rm -r e && echo MINE > e && NV_DIE_AT=restore-written $NV restore . two");
    ok(&dir, &format!("rm e && mkdir e && ln -s {target} e/p"));
    let (code, said) = code_of(&dir, "$NV restore . two");
    assert_eq!(code, 0, "{target}: {said}");
    assert!(said.contains("e/p"), "{target}: the link left is named: {said}");
    assert_eq!(ok(&dir, "readlink e/p && cat e/s"), format!("{target}\ns"), "{target}: {said}");
  }
}

/// mizchi/newvcs#60: `blame -L :<name>` finds a function by the line that starts one, which a diff
/// driver the attributes name says in its own way (Git has thirty built in): refused, and nothing
/// guessed. A range found by a pattern does not depend on it.
#[test]
fn blame_of_a_function_in_a_file_with_a_diff_driver_is_refused() {
  let dir = workspace("blame-driver");
  ok(&dir, "printf 'fn one() {\\n  1\\n}\\n' > a.rs && echo '*.rs diff=rust' > .gitattributes && $NV commit . one");
  let (code, said) = code_of(&dir, "$NV git blame -L :one a.rs");
  assert_eq!(code, 125, "{said}");
  assert!(said.contains("diff driver is `rust`"), "{said}");
  let (code, said) = code_of(&dir, "$NV git blame -L /one/,/}/ a.rs");
  assert_eq!((code, said.lines().count()), (0, 3), "{said}");
}

/// mizchi/newvcs#65: a Git built with a prefix of its own keeps its system files under that prefix,
/// and nv read `/etc` whatever Git was found: its configuration and its attributes are read there,
/// and no process is started to learn it. Where it has none there and `/etc` has one, that Git is
/// asked which it reads (seen only on a machine with an `/etc/gitconfig`).
#[test]
fn the_system_s_files_are_those_of_the_git_that_is_found() {
  let dir = workspace("system-prefix");
  let top = fresh("system-prefix-git");
  for part in ["bin", "etc", "elsewhere"] {
    std::fs::create_dir_all(top.join(part)).unwrap();
  }
  let fake =
    format!("#!/bin/sh\necho \"$@\" >> {0}/asked\n[ \"$*\" = 'var GIT_CONFIG_SYSTEM' ] && echo {0}/elsewhere/gitconfig\n", top.display());
  std::fs::write(top.join("bin/git"), fake).unwrap();
  let env = format!("chmod +x {0}/bin/git; unset GIT_CONFIG_SYSTEM; export PATH={0}/bin:$PATH", top.display());
  ok(&dir, "printf 'one() {\\n  1\\n}\\n' > f.zz && echo x > left.out && $NV commit . f >/dev/null && echo y > new.out");
  ok(
    &top,
    "echo '*.out' > ignored && printf '[core]\\n\\texcludesFile = %s/ignored\\n' \"$PWD\" > etc/gitconfig && echo '*.zz diff=mine' > etc/gitattributes",
  );
  assert_eq!(ok(&dir, &format!("{env}; $NV git status --short")), "", "the system's configuration");
  let (code, said) = code_of(&dir, &format!("{env}; $NV git blame -L :one f.zz"));
  assert!(code == 125 && said.contains("diff driver is `mine`"), "the system's attributes: {code} {said}");
  assert!(!top.join("asked").exists(), "Git was started to learn where they are");
  // Not there: asked, where `/etc` has one.
  ok(&top, "mv etc/gitconfig elsewhere/");
  let there = Path::new("/etc/gitconfig").exists();
  assert_eq!(ok(&dir, &format!("{env}; $NV git status --short")), if there { "" } else { "?? new.out" });
  assert_eq!(top.join("asked").exists(), there);
}
