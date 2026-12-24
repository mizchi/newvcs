//! The safe range: with `NV_SAFE=1`, or `nv safe on`, the commands outside what the reviews have
//! found sound for a while are refused before they write anything.

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const NV: &str = env!("CARGO_BIN_EXE_nv");

fn sh(dir: &Path, script: &str) -> Output {
  let mut c = Command::new("sh");
  c.arg("-c")
    .arg(script)
    .current_dir(dir)
    .env("NV", NV)
    .env("GIT_CONFIG_GLOBAL", "/dev/null")
    .env("GIT_CONFIG_SYSTEM", "/dev/null")
    .env("XDG_CONFIG_HOME", dir.join("config"))
    .env_remove("NV_SAFE");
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

/// Refused, with exit 2, saying it is outside the safe range.
fn refused(dir: &Path, script: &str) -> String {
  let out = sh(dir, script);
  let said = String::from_utf8_lossy(&out.stderr).to_string();
  assert_eq!(out.status.code(), Some(2), "`{script}` was not refused:\n{}{said}", String::from_utf8_lossy(&out.stdout));
  assert!(said.contains("safe range"), "{said}");
  said
}

/// A store with a library and an application, and a checkout of the application.
fn store(name: &str) -> PathBuf {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("safe-{name}"));
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(&dir, "git init -q -b main lib && cd lib && mkdir src && echo a > src/a.rs && git add -A && git commit -q -m lib");
  ok(&dir, "git init -q -b main app && cd app && mkdir src && echo m > src/main.rs && git add -A && git commit -q -m app");
  ok(&dir, "$NV import lib store >/dev/null && $NV import app store >/dev/null && $NV name store /o/lib $(git -C lib rev-parse HEAD)");
  ok(&dir, "$NV checkout store $(git -C app rev-parse HEAD) work >/dev/null");
  dir
}

#[test]
fn views_are_outside_the_safe_range() {
  let dir = store("views");
  refused(&dir, "NV_SAFE=1 $NV checkout store $(git -C app rev-parse HEAD) part src");
  assert!(!dir.join("part").exists());
  refused(&dir, "NV_SAFE=1 $NV clone http://127.0.0.1:9/o/r main cloned src");
  assert!(!dir.join("cloned").exists());
  // A whole checkout is in it.
  ok(&dir, "NV_SAFE=1 $NV checkout store $(git -C app rev-parse HEAD) whole >/dev/null");
  // A view made before is refused what writes.
  ok(&dir, "$NV checkout store $(git -C app rev-parse HEAD) part src >/dev/null && echo x >> part/src/main.rs");
  refused(&dir, "NV_SAFE=1 $NV commit part edit");
  refused(&dir, "NV_SAFE=1 $NV sync part");
  refused(&dir, "NV_SAFE=1 $NV push part");
  assert!(!ok(&dir, "$NV pending part").contains("edit"));
}

#[test]
fn links_are_outside_the_safe_range() {
  let dir = store("links");
  ok(&dir, "$NV link work vendor/lib /o/lib src >/dev/null && $NV commit work linked >/dev/null");
  let before = ok(&dir, "cat work/nv.links");
  refused(&dir, "NV_SAFE=1 $NV link work vendor/other /o/lib src");
  refused(&dir, "NV_SAFE=1 $NV unlink work vendor/lib");
  refused(&dir, "NV_SAFE=1 $NV links work --update");
  assert_eq!(ok(&dir, "cat work/nv.links"), before);
  assert!(!dir.join("work/vendor/other").exists());
  // Looking at them is in it.
  assert!(ok(&dir, "NV_SAFE=1 $NV links work").starts_with("vendor/lib\t/o/lib@"));
}

/// A fork that shares commits not yet pushed with its parent: one of them made again on either
/// side, and the other's taken back, was lost (forty-fourth round). A fork of commits all pushed
/// shares none that either can make again.
#[test]
fn a_fork_of_commits_not_pushed_is_outside_the_safe_range() {
  let dir = store("fork");
  ok(&dir, "echo two >> work/src/main.rs && $NV commit work two >/dev/null");
  refused(&dir, "NV_SAFE=1 $NV fork work forked");
  assert!(!dir.join("forked").exists());
  ok(&dir, "$NV fork work forked >/dev/null");
}

/// Another workspace's checkpoint taken in is new, and no review has been over it.
#[test]
fn taking_a_checkpoint_in_is_outside_the_safe_range() {
  let dir = store("take");
  ok(&dir, "$NV checkout store $(git -C app rev-parse HEAD) other >/dev/null");
  refused(&dir, "NV_SAFE=1 $NV take work other");
  refused(&dir, "NV_SAFE=1 $NV take work other --try");
}

#[test]
fn the_safe_range_is_set_once_for_the_user() {
  let dir = store("setting");
  assert_eq!(ok(&dir, "$NV safe"), "off");
  ok(&dir, "$NV safe on");
  assert_eq!(ok(&dir, "$NV safe"), "on");
  refused(&dir, "$NV link work vendor/lib /o/lib src");
  // The environment has the last word, for one command.
  ok(&dir, "NV_SAFE=0 $NV link work vendor/lib /o/lib src >/dev/null");
  ok(&dir, "$NV safe off");
  assert_eq!(ok(&dir, "$NV safe"), "off");
  ok(&dir, "$NV unlink work vendor/lib >/dev/null");
  // A value that is neither is an error, and nothing is done.
  let out = sh(&dir, "NV_SAFE=maybe $NV link work vendor/x /o/lib src");
  assert_eq!(out.status.code(), Some(2));
  assert!(String::from_utf8_lossy(&out.stderr).contains("NV_SAFE"), "{}", String::from_utf8_lossy(&out.stderr));
  assert!(!dir.join("work/vendor/x").exists());
  let out = sh(&dir, "$NV safe maybe");
  assert_eq!(out.status.code(), Some(2));
}

/// Going back where line endings are converted: rounds 44 and 45 found states that gave back
/// other line endings than the disk had. Refused there, whether the rule is Git's configuration
/// or an attribute; where nothing converts, a restore is in the range.
#[test]
fn a_restore_where_line_endings_are_converted_is_outside_the_safe_range() {
  let dir = store("eol");
  ok(&dir, "cd app && $NV adopt . >/dev/null && echo two >> src/main.rs && $NV mark . two >/dev/null");
  ok(&dir, "cd app && NV_SAFE=1 $NV restore . base >/dev/null && NV_SAFE=1 $NV restore . two >/dev/null");
  ok(&dir, "cd app && git config core.autocrlf input");
  refused(&dir, "cd app && NV_SAFE=1 $NV restore . base");
  ok(&dir, "cd app && git config --unset core.autocrlf && printf '*.txt text eol=crlf\\n' > .gitattributes");
  refused(&dir, "cd app && NV_SAFE=1 $NV restore . base");
  assert!(ok(&dir, "cat app/src/main.rs").ends_with("two"));
  ok(&dir, "cd app && printf '*.png -text\\n' > .gitattributes && NV_SAFE=1 $NV restore . base >/dev/null");
}

/// Line endings converted by rules the range had not looked at (forty-sixth round): the user's
/// own attributes file, the one `core.attributesFile` names, a `.gitattributes` below the top, and
/// `working-tree-encoding` and filters, which convert as surely. And a state recorded while the
/// files were converted, gone back to once nothing converts any more: what it noted of them was
/// as the rules then wrote them, and comes back as they are now (CRLF made LF).
#[test]
fn a_restore_where_line_endings_are_or_were_converted_is_outside_the_safe_range() {
  let dir = store("eol-elsewhere");
  ok(&dir, "cd app && $NV adopt . >/dev/null && echo two >> src/main.rs && NV_SAFE=1 $NV mark . two >/dev/null");
  ok(&dir, "mkdir -p config/git && printf '* text=auto\\n' > config/git/attributes");
  refused(&dir, "cd app && NV_SAFE=1 $NV restore . base");
  ok(&dir, "rm config/git/attributes && printf '* text=auto\\n' > attrs && cd app && git config core.attributesFile ../attrs");
  refused(&dir, "cd app && NV_SAFE=1 $NV restore . base");
  ok(&dir, "cd app && git config --unset core.attributesFile && printf '*.rs text eol=crlf\\n' > src/.gitattributes");
  refused(&dir, "cd app && NV_SAFE=1 $NV restore . base");
  ok(&dir, "cd app && printf '*.u16 working-tree-encoding=UTF-16LE\\n' > src/.gitattributes");
  refused(&dir, "cd app && NV_SAFE=1 $NV restore . base");
  ok(&dir, "cd app && printf '*.rs filter=lfs\\n' > src/.gitattributes");
  refused(&dir, "cd app && NV_SAFE=1 $NV restore . base");
  ok(&dir, "cd app && rm src/.gitattributes && NV_SAFE=1 $NV restore . base >/dev/null");
  assert_eq!(ok(&dir, "cat app/src/main.rs"), "m");

  // Recorded under a conversion, gone back to without it.
  let dir = store("eol-was");
  ok(&dir, "cd app && printf 'one\\r\\ntwo\\r\\n' > f.txt && git add f.txt && git commit -qm crlf && git config core.autocrlf true");
  ok(&dir, "cd app && rm f.txt && git checkout -- f.txt && $NV adopt . >/dev/null && NV_SAFE=1 $NV mark . m >/dev/null");
  ok(&dir, "cd app && git config --unset core.autocrlf && echo changed > f.txt");
  refused(&dir, "cd app && NV_SAFE=1 $NV restore . m");
  assert_eq!(ok(&dir, "cat app/f.txt"), "changed");
}

/// A state recorded under a conversion by something other than `snapshot`, `mark` or `commit`
/// (forty-seventh round): the hook after a tool wrote a file, `nv checkpoint`, and `nv adopt`,
/// whose first state is the files Git wrote. None of them noted the conversion, and a restore to
/// that state once nothing converted gave LF where the file had CRLF.
#[test]
fn a_state_recorded_under_a_conversion_by_any_command_makes_restores_outside_the_safe_range() {
  for how in ["hook", "checkpoint", "adopt"] {
    let dir = store(&format!("eol-by-{how}"));
    ok(
      &dir,
      "cd app && printf 'a\\nb\\n' > a.txt && printf '[checks.ok]\\nrun = \"true\"\\n' > nv.toml && git add -A && git commit -qm init",
    );
    if how == "adopt" {
      ok(&dir, "cd app && git config core.autocrlf true && rm a.txt && git checkout -- a.txt && NV_SAFE=1 $NV adopt . >/dev/null");
    } else {
      ok(&dir, "cd app && $NV adopt . >/dev/null && git config core.autocrlf true && printf 'a\\r\\nc\\r\\n' > a.txt");
      let record = match how {
        "hook" => {
          "printf '{\"hook_event_name\":\"PostToolUse\",\"tool_name\":\"Write\",\"tool_input\":{\"file_path\":\"%s/a.txt\"},\"cwd\":\"%s\"}' \"$PWD\" \"$PWD\" | NV_SAFE=1 $NV hook claude"
        }
        _ => "NV_SAFE=1 $NV checkpoint . >/dev/null",
      };
      ok(&dir, &format!("cd app && {record}"));
    }
    ok(&dir, "cd app && git config --unset core.autocrlf && echo zz > a.txt");
    refused(&dir, "cd app && NV_SAFE=1 $NV restore . '~0'");
    assert_eq!(ok(&dir, "cat app/a.txt"), "zz", "{how}");
  }
}

/// Fifty-ninth round: beside Git, a commit Git made that nv had not taken in yet was not counted,
/// and the fork went ahead. A Git that moved is taken in first, with `nv reconcile`.
#[test]
fn a_fork_right_after_a_commit_git_made_is_outside_the_safe_range() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("safe-fork-git-moved");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  ok(&dir, "git init -q -b main w && cd w && echo a > a && git add -A && git commit -qm init && $NV adopt . >/dev/null");
  ok(&dir, "cd w && echo a2 > a && git commit -qam two");
  refused(&dir, "NV_SAFE=1 $NV fork w forked");
  assert!(!dir.join("forked").exists());
  ok(&dir, "$NV reconcile w >/dev/null");
  refused(&dir, "NV_SAFE=1 $NV fork w forked");
}

/// Sixty-second round: a commit made while `nv fork` started, before it held the workspace, was
/// not counted, and the fork went ahead with it. It is counted with the workspace held.
#[test]
fn a_commit_made_while_a_fork_starts_is_counted() {
  let dir = store("fork-race");
  let out = sh(
    &dir,
    "(NV_SAFE=1 NV_PAUSE_AT=fork-opened $NV fork work forked > fork.out 2>&1; echo fork=$? >> fork.out) & sleep 1; echo two >> work/src/main.rs && $NV commit work two >/dev/null; wait; cat fork.out",
  );
  let said = String::from_utf8_lossy(&out.stdout).to_string();
  assert!(said.contains("fork=2") && said.contains("safe range"), "{said}");
  assert!(!dir.join("forked").exists());
}
