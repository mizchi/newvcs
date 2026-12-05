//! End to end against a real Git repository built in a temporary directory.

mod common;

use newvcs::store::Store;
use newvcs::workspace::{self, Look, Workspace};
use newvcs::{git, hex};
use std::path::{Path, PathBuf};
use std::process::Command;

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
      .env("GIT_CONFIG_GLOBAL", "/dev/null")
      .env("GIT_CONFIG_SYSTEM", "/dev/null"),
  );
  assert!(out.status.success(), "{script}\nfailed ({}):\n{}", out.status, String::from_utf8_lossy(&out.stderr));
  String::from_utf8(out.stdout).unwrap()
}

/// A history with what makes Git trees awkward: an executable, a symlink, a
/// file that becomes a directory, names that sort differently as files and
/// directories, a merge, a deletion, and an empty commit.
fn repository(name: &str) -> PathBuf {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(dir.join("repo")).unwrap();
  sh(
    &dir.join("repo"),
    r##"
    git init -q -b main .
    mkdir -p docs pkg/core pkg/ui
    echo "# readme" > README.md
    echo "guide" > docs/guide.md
    printf 'export const a = 1;\n' > pkg/core/a.ts
    printf 'export const b = 2;\n' > pkg/ui/b.ts
    printf '#!/bin/sh\necho hi\n' > run.sh && chmod +x run.sh
    ln -s README.md link
    echo x > "a.b" && mkdir a && echo y > a/inner && echo z > "a b"
    git add -A && git commit -q -m "first"
    git commit -q --allow-empty -m "empty"
    git checkout -q -b side
    echo "side" > pkg/ui/side.ts && git add -A && git commit -q -m "side work"
    git checkout -q main
    printf 'export const a = 1;\nexport const c = 3;\n' > pkg/core/a.ts
    git rm -q docs/guide.md && rm "a.b" && mkdir a.b && echo d > a.b/now-a-dir
    git add -A && git commit -q -m "main work"
    git merge -q --no-ff side -m "merge side"
    printf 'export const a = 1;\nexport const c = 4;\n' > pkg/core/a.ts
    git commit -q -am "after merge"
    "##,
  );
  dir
}

#[test]
fn a_git_history_maps_back_to_the_same_ids() {
  let dir = repository("ids");
  let mut store = Store::create(&dir.join("store")).unwrap();
  let done = git::import(&mut store, &dir.join("repo"), "HEAD", None).unwrap();
  assert_eq!(done.commits, 6);
  assert_eq!(done.mismatches, Vec::<String>::new());
  // Importing again finds everything there.
  let again = git::import(&mut store, &dir.join("repo"), "HEAD", None).unwrap();
  assert_eq!((again.commits, again.already), (0, 6));
  drop(store);

  // From the store alone, in another process's shoes: every commit id comes out again.
  let mut store = Store::create(&dir.join("store")).unwrap();
  let (checked, wrong) = git::verify(&mut store).unwrap();
  assert_eq!((checked, wrong), (6, Vec::new()));
}

#[test]
fn a_workspace_of_one_directory_commits_without_the_rest() {
  let dir = repository("subdir");
  let (repo, store_dir) = (dir.join("repo"), dir.join("store"));
  let mut store = Store::create(&store_dir).unwrap();
  git::import(&mut store, &repo, "HEAD", None).unwrap();
  let head = store.resolve(sh(&repo, "git rev-parse HEAD").trim()).expect("imported");

  // Only pkg/core is written, and only its one blob is read.
  let ws_dir = dir.join("ws");
  let done = workspace::checkout(&mut store, head, &ws_dir, vec![b"pkg/core".to_vec()]).unwrap();
  assert_eq!((done.files, done.materialised), (1, 1));
  assert!(ws_dir.join("pkg/core/a.ts").exists());
  assert!(!ws_dir.join("README.md").exists() && !ws_dir.join("pkg/ui").exists());
  let mut ws = Workspace::open(&ws_dir).unwrap();
  assert!(workspace::status(&ws, Look::Everywhere).unwrap().0.is_empty());
  assert_eq!(workspace::commit(&mut store, &mut ws, "t <t@example.com>", "nothing", Look::Everywhere).unwrap(), None);

  // Edit, add and delete inside the view; a file outside it is not this workspace's business.
  std::fs::write(ws_dir.join("pkg/core/a.ts"), "export const a = 100;\n").unwrap();
  std::fs::write(ws_dir.join("pkg/core/new.ts"), "export const n = 0;\n").unwrap();
  std::fs::write(ws_dir.join("stray.txt"), "outside the view\n").unwrap();
  let marks: Vec<String> = workspace::status(&ws, Look::Everywhere)
    .unwrap()
    .0
    .iter()
    .map(|(p, new, old)| format!("{}{}{}", String::from_utf8_lossy(p), new.is_some() as u8, old.is_some() as u8))
    .collect();
  assert_eq!(marks, ["pkg/core/a.ts11", "pkg/core/new.ts10"]);
  let made = workspace::commit(&mut store, &mut ws, "t <t@example.com>", "from a subdirectory", Look::Everywhere)
    .unwrap()
    .expect("there were changes");

  // Git accepts the result, and sees exactly those two paths changed on top of HEAD.
  let (oid, written) = git::export(&mut store, &made, &repo, "refs/heads/from-nv").unwrap();
  assert_eq!(written, 6, "two blobs, the trees pkg/core, pkg and root, and the commit");
  assert_eq!(sh(&repo, "git diff --name-status main from-nv"), "M\tpkg/core/a.ts\nA\tpkg/core/new.ts\n");
  assert_eq!(sh(&repo, "git rev-parse from-nv^").trim(), sh(&repo, "git rev-parse main").trim());
  assert_eq!(sh(&repo, "git rev-parse from-nv").trim(), hex(&oid));
  assert_eq!(sh(&repo, "git show from-nv:README.md"), "# readme\n");
  sh(&repo, "git fsck --strict --no-dangling");
}

#[test]
fn workspaces_share_files_and_a_fork_keeps_untracked_output() {
  let dir = repository("share");
  let mut store = Store::create(&dir.join("store")).unwrap();
  git::import(&mut store, &dir.join("repo"), "HEAD", None).unwrap();
  let head = store.resolve(sh(&dir.join("repo"), "git rev-parse HEAD").trim()).unwrap();

  let first = workspace::checkout(&mut store, head, &dir.join("one"), Vec::new()).unwrap();
  assert!(first.materialised > 0 && first.files > first.materialised, "the symlink is a file but not a materialised blob");
  // The whole tree, as Git has it: modes and the link included.
  assert_eq!(std::fs::read_link(dir.join("one/link")).unwrap(), Path::new("README.md"));
  assert_eq!(sh(&dir.join("one"), "test -x run.sh && cat a.b/now-a-dir && cat 'a b' && cat a/inner"), "d\nz\ny\n");
  // Let the first checkout's files age past the point where an index trusts their time.
  std::thread::sleep(std::time::Duration::from_millis(40));
  // A second workspace reads nothing from the store: every file is already materialised.
  let second = workspace::checkout(&mut store, head, &dir.join("two"), Vec::new()).unwrap();
  assert_eq!((second.files, second.materialised), (first.files, 0));
  // Writing in one does not show in the other.
  std::fs::write(dir.join("one/README.md"), "changed here\n").unwrap();
  assert_eq!(std::fs::read_to_string(dir.join("two/README.md")).unwrap(), "# readme\n");

  // A fork carries what no commit holds: build output and the like, which a rule keeps out of sight.
  std::fs::write(dir.join("two/.nv/exclude"), "target/\n").unwrap();
  std::fs::create_dir_all(dir.join("two/target")).unwrap();
  std::fs::write(dir.join("two/target/cache.bin"), "warm").unwrap();
  workspace::fork(&dir.join("two"), &dir.join("three")).unwrap();
  assert_eq!(std::fs::read_to_string(dir.join("three/target/cache.bin")).unwrap(), "warm");
  let forked = Workspace::open(&dir.join("three")).unwrap();
  assert_eq!(forked.base, Some(head));
  let (differences, _) = workspace::status(&forked, Look::Everywhere).unwrap();
  assert!(differences.is_empty(), "the fork has the rule too, and sees no build output");
  // Without the rule the output is a file like any other.
  std::fs::remove_file(dir.join("three/.nv/exclude")).unwrap();
  let (seen, _) = workspace::status(&forked, Look::Everywhere).unwrap();
  assert_eq!(seen.iter().map(|d| d.0.as_slice()).collect::<Vec<_>>(), [b"target/cache.bin".as_slice()]);
  std::fs::write(dir.join("three/.nv/exclude"), "target/\n").unwrap();
  let (differences, looked) = workspace::status(&forked, Look::Everywhere).unwrap();
  assert!(differences.is_empty());
  // The fork kept the files' times, so its index still vouches for them.
  assert!(looked.reads <= 1, "only the symlink, made at checkout, may need a look: {looked:?}");
  assert!(workspace::fork(&dir.join("two"), &dir.join("three")).is_err());
}

#[test]
fn snapshots_record_work_and_a_commit_publishes_it_as_one() {
  let dir = repository("snapshots");
  let (repo, mut store) = (dir.join("repo"), Store::create(&dir.join("store")).unwrap());
  git::import(&mut store, &repo, "HEAD", None).unwrap();
  let head = store.resolve(sh(&repo, "git rev-parse HEAD").trim()).unwrap();
  let ws_dir = dir.join("ws");
  workspace::checkout(&mut store, head, &ws_dir, Vec::new()).unwrap();
  let mut ws = Workspace::open(&ws_dir).unwrap();
  let author = "t <t@example.com>";
  // Let the checkout's writes age past the point where the index trusts a file's time.
  std::thread::sleep(std::time::Duration::from_millis(40));
  assert_eq!(workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere).unwrap(), None);

  // Three steps of work, a snapshot after each. One of them is undone by the next.
  std::fs::write(ws_dir.join("pkg/core/a.ts"), "step one\n").unwrap();
  let one = workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere).unwrap().expect("changed");
  std::fs::write(ws_dir.join("scratch.txt"), "temporary\n").unwrap();
  std::fs::write(ws_dir.join("pkg/core/a.ts"), "step two\n").unwrap();
  let two = workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere).unwrap().expect("changed");
  std::fs::remove_file(ws_dir.join("scratch.txt")).unwrap();
  std::fs::remove_file(ws_dir.join("run.sh")).unwrap();
  let three = workspace::snapshot(&mut store, &mut ws, author, Look::Everywhere).unwrap().expect("changed");
  assert!(one != two && two != three);
  assert_eq!((ws.base, ws.head), (Some(head), Some(three)));

  // Published: one commit on the imported head, with the net change only.
  let published =
    workspace::commit(&mut store, &mut ws, author, "three steps", Look::Everywhere).unwrap().expect("there is work to publish");
  assert_eq!((ws.base, ws.head), (Some(published), Some(published)));
  git::export(&mut store, &published, &repo, "refs/heads/published").unwrap();
  assert_eq!(sh(&repo, "git diff --name-status main published"), "M\tpkg/core/a.ts\nD\trun.sh\n");
  assert_eq!(sh(&repo, "git rev-list --count main..published").trim(), "1");
  assert_eq!(sh(&repo, "git show published:pkg/core/a.ts"), "step two\n");
  // The steps are still there to go back to.
  let kinds: Vec<String> = ws.operations().into_iter().map(|(_, what, _)| what).collect();
  assert_eq!(kinds, ["snapshot", "snapshot", "snapshot", "commit"]);
  assert_eq!(workspace::commit(&mut store, &mut ws, author, "again", Look::Everywhere).unwrap(), None);
}

#[test]
fn unchanged_files_are_not_read() {
  let dir = repository("index");
  let mut store = Store::create(&dir.join("store")).unwrap();
  git::import(&mut store, &dir.join("repo"), "HEAD", None).unwrap();
  let head = store.resolve(sh(&dir.join("repo"), "git rev-parse HEAD").trim()).unwrap();
  let ws_dir = dir.join("ws");
  let done = workspace::checkout(&mut store, head, &ws_dir, Vec::new()).unwrap();
  let ws = Workspace::open(&ws_dir).unwrap();

  // Files whose blob was materialised a moment ago have a time too fresh to
  // trust, so the first look reads them; nothing is reported either way.
  let (found, first) = workspace::status(&ws, Look::Everywhere).unwrap();
  assert!(found.is_empty());
  // Having read them and found them unchanged, it does not read them a second time.
  std::thread::sleep(std::time::Duration::from_millis(40));
  let (_, again) = workspace::status(&ws, Look::Everywhere).unwrap();
  let (_, third) = workspace::status(&ws, Look::Everywhere).unwrap();
  assert!(first.reads >= again.reads && third.reads == 0, "{first:?} {again:?} {third:?}");

  // A second workspace clones files written before: their times are old, and none is read.
  std::thread::sleep(std::time::Duration::from_millis(40));
  workspace::checkout(&mut store, head, &dir.join("ws2"), Vec::new()).unwrap();
  let ws2 = Workspace::open(&dir.join("ws2")).unwrap();
  let (found, looked) = workspace::status(&ws2, Look::Everywhere).unwrap();
  assert!(found.is_empty());
  assert_eq!(looked.stats, done.files);
  // Only the symlink, made at checkout, is too fresh to take on trust.
  assert!(looked.reads <= 1, "{looked:?}");

  // A change of the same length is still seen: the time moved.
  std::fs::write(dir.join("ws2/README.md"), "# README\n").unwrap();
  let (found, looked) = workspace::status(&ws2, Look::Everywhere).unwrap();
  assert_eq!(found.len(), 1);
  assert!(looked.reads <= 2, "{looked:?}");
  // And a file touched but not changed is read, found the same, and not reported.
  let now = std::time::SystemTime::now();
  std::fs::File::options().write(true).open(dir.join("ws2/pkg/ui/b.ts")).unwrap().set_modified(now).unwrap();
  assert_eq!(workspace::status(&ws2, Look::Everywhere).unwrap().0.len(), 1);
}

#[test]
fn a_writer_that_reports_its_writes_is_not_walked_after() {
  let dir = repository("recorded");
  let mut store = Store::create(&dir.join("store")).unwrap();
  git::import(&mut store, &dir.join("repo"), "HEAD", None).unwrap();
  let head = store.resolve(sh(&dir.join("repo"), "git rev-parse HEAD").trim()).unwrap();
  let ws_dir = dir.join("ws");
  workspace::checkout(&mut store, head, &ws_dir, Vec::new()).unwrap();
  let mut ws = Workspace::open(&ws_dir).unwrap();

  // Two writes go through the tool; a third is made behind its back.
  std::fs::write(ws_dir.join("pkg/ui/b.ts"), "reported\n").unwrap();
  ws.record(b"pkg/ui/b.ts").unwrap();
  std::fs::write(ws_dir.join("new.txt"), "reported too\n").unwrap();
  ws.record(b"new.txt").unwrap();
  std::fs::write(ws_dir.join("README.md"), "not reported\n").unwrap();

  let (found, looked) = workspace::status(&ws, Look::Recorded).unwrap();
  let paths: Vec<String> = found.iter().map(|d| String::from_utf8_lossy(&d.0).into_owned()).collect();
  assert_eq!(paths, ["new.txt", "pkg/ui/b.ts"]);
  assert_eq!(looked.stats, 2, "only the reported paths are looked at");
  workspace::snapshot(&mut store, &mut ws, "t <t@example.com>", Look::Recorded).unwrap().expect("changed");
  // The unreported write is still found by a walk, so nothing is lost: it is only later.
  let (found, _) = workspace::status(&ws, Look::Everywhere).unwrap();
  assert_eq!(found.len(), 1);
  assert_eq!(found[0].0, b"README.md");
}

/// A command that only looks holds the workspace while it reads, and used to hold it for as
/// long as it wrote too: with its output in a pager left open (`nv git log | less`), every
/// other command there, the hook after a tool's write among them, waited for the lock and gave
/// up. What such a command says is written once it has let go of the workspace.
#[test]
fn a_command_that_looks_does_not_hold_the_workspace_while_nobody_reads_what_it_says() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("held-by-a-pager");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  // 3,000 files with long names, and 1,500 commits: each listing is several times what a pipe holds.
  sh(
    &dir,
    &format!(
      r##"
      mkdir repo && cd repo && git init -q -b main .
      i=0; while [ $i -lt 3000 ]; do mkdir -p sub/d$((i%40)); echo "file $i" > sub/d$((i%40))/a-file-with-a-name-of-some-length-$i; i=$((i+1)); done
      git add -A && git commit -q -m seed
      {{ i=0; while [ $i -lt 1500 ]; do i=$((i+1))
          printf 'commit refs/heads/main\ncommitter c <c@example.com> %d +0000\ndata <<EOM\na commit with a line of some length to say what it is, number %d\nEOM\n' $((1700000000+i)) $i
          [ $i -gt 1 ] || printf 'from refs/heads/main^0\n'
          printf 'M 644 inline counter\ndata <<EOD\n%d\nEOD\n\n' $i
        done; }} | git fast-import --quiet && git reset -q --hard
      cd .. && {nv} git clone -q repo ws
      "##
    ),
  );
  // Each in turn: its output goes to a reader that reads nothing for three seconds, and in the
  // meantime another command wants the workspace, and waits two seconds for it at most.
  for looking in ["git ls-tree -r HEAD", "git log", "git show --stat HEAD~1500", "status ."] {
    if looking == "status ." {
      sh(
        &dir.join("ws"),
        "i=0; while [ $i -lt 3000 ]; do echo new > sub/d$((i%40))/an-untracked-file-with-a-name-of-some-length-$i; i=$((i+1)); done",
      );
    }
    let said = sh(
      &dir.join("ws"),
      &format!(
        r##"
        ( {nv} {looking} | ( sleep 3; wc -c ) ) > ../counted 2>&1 & 
        perl -e 'select(undef,undef,undef,0.7)'
        if NV_LOCK_TIMEOUT=2 {nv} record . sub/d1/a-file-with-a-name-of-some-length-1 >/dev/null 2>&1; then echo free; else echo held; fi
        wait; cat ../counted
        "##
      ),
    );
    let mut lines = said.lines();
    assert_eq!(lines.next(), Some("free"), "`nv {looking}` held the workspace while nobody read what it said");
    // And all of what it had to say was said: more than a pipe holds.
    let bytes: usize = lines.next_back().unwrap_or_default().trim().parse().unwrap_or(0);
    assert!(bytes > 100_000, "`nv {looking}` said {bytes} bytes: {said}");
  }
  // However much it is: past 16 MB what was said was written while the workspace was held, as
  // all had been (a reviewer of the pull request). A change of 20 MB, shown as Git shows it.
  let said = sh(
    &dir.join("ws"),
    &format!(
      r##"
      echo small > big.txt && {nv} git add big.txt && {nv} git commit -q -m big
      yes 'a line of some forty characters, over and over' | head -c 20000000 > big.txt
      {nv} git diff > ../whole-diff
      rm -f ../read-some ../probed ../diff-ended
      # The reader takes one byte, says so, and reads no more until the other command has asked
      # for the workspace: no moment of the test is a guess at how long something takes.
      ( {nv} git diff; echo $? > ../diff-ended ) | perl -e '
        read(STDIN, $b, 1) or exit 1; open(F, ">", "../read-some"); close F;
        $n = 0; until (-e "../probed" || $n++ > 600) {{ select(undef, undef, undef, 0.05) }}
        # Never told that the other command had asked: nothing more is read, and what is
        # counted is not the size of the change.
        -e "../probed" or do {{ print "the reader was never told to go on\n"; exit 1 }};
        $all = 1; while ($r = read(STDIN, $b, 65536)) {{ $all += $r }} print "$all\n"' > ../counted 2>&1 &
      n=0; until [ -e ../read-some ] || [ $n -ge 600 ]; do n=$((n+1)); perl -e 'select(undef,undef,undef,0.05)'; done
      # A reader that read nothing in all that time: the test has nothing to say, and says so.
      # Both ends of the pipe are stopped with it, and this script: they are one process group
      # (`tests/common`), and a `git diff` that never wrote would be waited for otherwise.
      if [ ! -e ../read-some ]; then echo "the reader read nothing" >&2; kill -9 0; fi
      if NV_LOCK_TIMEOUT=1 {nv} record . sub/d1/a-file-with-a-name-of-some-length-1 >/dev/null 2>&1; then echo free; else echo held; fi
      : > ../probed; wait
      echo "$(cat ../counted) $(wc -c < ../whole-diff | tr -d ' ') $(cat ../diff-ended)"
      "##
    ),
  );
  let mut lines = said.lines();
  assert_eq!(lines.next(), Some("free"), "`nv git diff` of 20 MB held the workspace while nobody read what it said");
  // All of it, as it is written to a file, and the command ended well.
  let counts: Vec<&str> = lines.next_back().unwrap_or_default().split_whitespace().collect();
  assert!(counts.len() == 3 && counts[0] == counts[1] && counts[2] == "0", "read, written to a file, exit status: {said}");
  assert!(counts[1].parse::<usize>().unwrap_or(0) > 20_000_000, "{said}");
}

/// A checkout of part of a tree writes its files into the new directory one by one. Killed on
/// the way, it left the name a file had while it was made (`.nv-<pid>-<n>`) among the files, and
/// the next checkout said only that the directory was not empty. The names are under the
/// directory's `.nv` from the first file on, and what the directory is, is said.
#[test]
fn what_a_command_killed_while_it_wrote_left_in_the_workspace_is_gone_after_the_next() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("killed-writes");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  // Each kill comes between a file written whole and its rename (twelfth round: two
  // `.workspace.tmp*` were left in one workspace, one for each kill).
  let left = sh(
    &dir,
    &format!(
      r##"
      mkdir repo
      cd repo
      git init -q -b main .
      echo one > f
      git add -A
      git commit -q -m seed
      cd ..
      {nv} import repo store >/dev/null
      {nv} checkout store HEAD ws >/dev/null
      cd ws
      for n in 1 2 3; do
        echo "edit $n" > f
        if NV_DIE_AT=write-whole {nv} snapshot . >/dev/null 2>&1; then echo "not killed"; exit 1; fi
      done
      # And one an older build left beside the file, for a process long gone.
      : > .nv/.workspace.tmp999999999
      echo last > f
      {nv} snapshot . >/dev/null
      find .nv -name '*.tmp*' | sort
      for d in .nv/writing/*; do [ -e "$d" ] && [ -n "$(ls -A "$d")" ] && echo "$d"; done; true
      "##
    ),
  );
  assert_eq!(left, "", "left by the kills");
}

#[test]
fn a_checkout_of_a_directory_that_was_killed_leaves_no_name_of_its_own_among_the_files() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("killed-checkout");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &dir,
    &format!(
      r##"
      mkdir repo
      cd repo
      git init -q -b main .
      i=0; while [ $i -lt 3000 ]; do mkdir -p sub/d$((i%40)); echo "file $i" > sub/d$((i%40))/f$i; i=$((i+1)); done
      git add -A
      git commit -q -m seed
      echo more > sub/more
      git add -A
      git commit -q -m more
      cd ..
      {nv} import repo store >/dev/null
      "##
    ),
  );
  let counted = sh(
    &dir,
    &format!(
      r##"
      {nv} checkout store HEAD fresh sub >/dev/null
      half=0; stray=0; said=0
      i=0; while [ $i -lt 40 ]; do i=$((i+1)); rm -rf out
        {nv} checkout store HEAD out sub >/dev/null 2>&1 & pid=$!
        perl -e 'select(undef,undef,undef,0.002+rand(0.04))'; kill -9 $pid 2>/dev/null || true; wait $pid 2>/dev/null || true
        if [ -d out ] && [ ! -e out/.nv/workspace ] && [ -n "$(ls -A out)" ]; then
          half=$((half+1))
          # Finished by the next checkout of it, and then what a checkout of it is.
          if {nv} checkout store HEAD out sub > last.said 2>&1 && diff -r --no-dereference -x .nv out fresh >/dev/null; then said=$((said+1)); fi
          [ -z "$(find out -name '.nv-*' -not -path 'out/.nv/*')" ] || stray=$((stray+1))
        fi
      done; echo "$half $stray $said"
      "##
    ),
  );
  let counts: Vec<usize> = counted.split_whitespace().map(|n| n.parse().unwrap()).collect();
  let (half, stray, said) = (counts[0], counts[1], counts[2]);
  assert!(half > 0, "no checkout of 40 was killed on the way: {counted}");
  assert_eq!((stray, said), (0, half), "of {half} killed on the way: {counted}");
  // Removed, the directory is checked out whole.
  sh(
    &dir,
    &format!(
      "rm -rf out && {nv} checkout store HEAD out sub >/dev/null && test $(find out/sub -type f | wc -l) -eq 3001 && test ! -e out/.nv/checking-out"
    ),
  );
  // The file a checkout asks the file system about names with, left by a kill in a directory
  // that has nothing else, is nobody's: the next checkout removes it and goes on (seen once in
  // the kills above: "is there already and is not empty").
  sh(
    &dir,
    &format!(
      "mkdir probed && : > probed/.nv-case-probe-999999999 && {nv} checkout store HEAD probed sub >/dev/null && test ! -e probed/.nv-case-probe-999999999 && test -e probed/.nv/workspace"
    ),
  );
  // Only that file: one by its name that holds something is somebody's, and stays, and the
  // directory is not empty. And nothing is looked for beyond a link: a checkout through one is
  // refused before the directory it leads to is listed (a reviewer of the pull request: the
  // file was removed in both cases, by its name alone).
  sh(
    &dir,
    &format!(
      "mkdir held && echo mine > held/.nv-case-probe-999999999 && if {nv} checkout store HEAD held sub >/dev/null 2>&1; then exit 1; fi && test \"$(cat held/.nv-case-probe-999999999)\" = mine"
    ),
  );
  sh(
    &dir,
    &format!(
      "mkdir beyond && : > beyond/.nv-case-probe-999999999 && ln -s beyond linked && if {nv} checkout store HEAD linked sub >/dev/null 2>&1; then exit 1; fi && test -e beyond/.nv-case-probe-999999999"
    ),
  );
  // A checkout of a whole tree is a clone of the store's copy of it, which is built under a
  // name of the process's own: killed while it is built, the half-built copy stayed in the
  // store for good, one for every kill. The next tree built removes those of processes gone.
  // (What is left is counted after every kill: counted once at the end, a build that got done
  // before its kill left nothing to count, on a machine quick enough, a reviewer said.)
  let counted = sh(
    &dir,
    &format!(
      r##"
      i=0; left=0; while [ $i -lt 3 ]; do i=$((i+1)); rm -rf whole
        # Each from a store with no copy of the tree: one that was built before a kill fell
        # would be found by every checkout after it, and none of those would build anything.
        for made in store/trees/*; do case "$made" in *tmp*) ;; *) rm -rf "$made" ;; esac; done
        # Killed where it is meant to be: the tree built under the process's name, and not yet
        # under its own. The command waits there, and the kill waits for the tree to be there.
        NV_PAUSE_AT=tree-built {nv} checkout store HEAD whole >/dev/null 2>&1 & pid=$!
        n=0; until ls store/trees 2>/dev/null | grep -q "tmp$pid" || [ $n -ge 200 ]; do n=$((n+1)); perl -e 'select(undef,undef,undef,0.02)'; done
        kill -9 $pid 2>/dev/null || true; wait $pid 2>/dev/null || true
        left=$((left + $(ls store/trees 2>/dev/null | grep -c "tmp$pid" || true)))
      done
      rm -rf whole
      {nv} checkout store $(git -C repo rev-parse HEAD~1) whole >/dev/null
      echo "$left $(ls store/trees | grep -c 'tmp' || true)"
      "##
    ),
  );
  let counts: Vec<usize> = counted.split_whitespace().map(|n| n.parse().unwrap()).collect();
  assert!(counts[0] >= 3, "a checkout killed with its tree built left none of it: {counted}");
  assert_eq!(counts[1], 0, "{counted}");
  // With the store's copy there, a whole checkout is one clone of it. Killed on the way, it left
  // the directory with some or all of the files and nothing of nv's: a directory that said
  // nothing of what it was. The clone is made under a name of the process's own beside the
  // directory, and put in its place whole, with a note of the checkout: what a kill leaves is
  // no directory, an empty one, one that says it is a checkout that was stopped, or a workspace.
  let counted = sh(
    &dir,
    &format!(
      r##"
      {nv} checkout store HEAD ready >/dev/null
      bare=0; said=0; stopped=0
      i=0; while [ $i -lt 30 ]; do i=$((i+1)); rm -rf whole .whole.nv-checkout-*
        {nv} checkout store HEAD whole >/dev/null 2>&1 & pid=$!
        perl -e 'select(undef,undef,undef,0.002+rand(0.05))'; kill -9 $pid 2>/dev/null || true; wait $pid 2>/dev/null || true
        sleep 0.1
        if [ -d whole ] && [ -n "$(ls -A whole)" ] && [ ! -e whole/.nv/workspace ]; then
          stopped=$((stopped+1))
          [ -e whole/.nv/checking-out ] || bare=$((bare+1))
          if {nv} checkout store HEAD whole > last.said 2>&1 && diff -r --no-dereference -x .nv whole ready >/dev/null; then said=$((said+1)); fi
        fi
      done
      # What a kill left beside the directory is removed by the next checkout made there.
      rm -rf whole
      {nv} checkout store HEAD whole >/dev/null
      test -e whole/.nv/workspace
      test ! -e whole/.nv/checking-out
      echo "$bare $stopped $said $(ls -A | grep -c 'nv-checkout' || true) $(find whole/sub -type f | wc -l)"
      "##
    ),
  );
  let counts: Vec<usize> = counted.split_whitespace().map(|n| n.parse().unwrap()).collect();
  assert_eq!((counts[0], counts[3], counts[4]), (0, 0, 3001), "bare, stopped, said, left beside, files: {counted}");
  assert_eq!(
    counts[1], counts[2],
    "each directory a kill left with files in it is finished by the next checkout, and is the tree: {counted}"
  );
  // Each of the two, as a kill leaves it: the clone under its own name, of a process gone, is
  // removed by the next checkout of that directory; the directory put in place and not finished
  // is refused where it does not say of which commit it is (and finished where it does: the
  // test after this one).
  sh(
    &dir,
    &format!(
      "mkdir -p .beside.nv-checkout-999999999/files/sub && printf '%064d' 0 > .beside.nv-checkout-999999999/checking-out && {nv} checkout store HEAD beside >/dev/null && test ! -e .beside.nv-checkout-999999999 && test -e beside/.nv/workspace"
    ),
  );
  // Only that: a directory by such a name that does not say it is a checkout's is somebody's,
  // whatever the number in its name, and so is what is in one beside the two things a checkout
  // puts there (a reviewer of the pull request: removed with all its files, by its name).
  sh(
    &dir,
    &format!(
      "mkdir -p .named.nv-checkout-999999999/sub && echo mine > .named.nv-checkout-999999999/sub/mine && {nv} checkout store HEAD named >/dev/null && test \"$(cat .named.nv-checkout-999999999/sub/mine)\" = mine && test -e named/.nv/workspace"
    ),
  );
  sh(
    &dir,
    &format!(
      "mkdir -p .mixed.nv-checkout-999999999/files && printf '%064d' 0 > .mixed.nv-checkout-999999999/checking-out && echo mine > .mixed.nv-checkout-999999999/mine && {nv} checkout store HEAD mixed >/dev/null && test \"$(cat .mixed.nv-checkout-999999999/mine)\" = mine && test -e mixed/.nv/workspace"
    ),
  );
  let said = sh(
    &dir,
    &format!("mkdir -p placed/.nv placed/sub && echo 0 > placed/.nv/checking-out && {nv} checkout store HEAD placed 2>&1 || true"),
  );
  assert!(said.contains("stopped before it was done"), "{said}");
}

/// What a whole checkout makes beside its target is named for the target only where that name
/// is text: one that is not was written out at three bytes for each of its own, and a name of
/// 200 bytes became one no file system takes (a reviewer of the pull request). A command is not
/// given such a name (the next test); `workspace::checkout` is.
#[cfg(target_os = "linux")]
#[test]
fn a_whole_checkout_into_a_name_that_is_not_text_has_a_short_name_beside_it() {
  use std::os::unix::ffi::OsStrExt;
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("unnamed-checkout");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &dir,
    &format!(
      r##"
      mkdir repo
      cd repo
      git init -q -b main .
      mkdir sub
      echo a > sub/a
      git add -A
      git commit -q -m seed
      cd ..
      {nv} import repo store >/dev/null
      {nv} checkout store HEAD warm >/dev/null
      "##
    ),
  );
  let mut store = newvcs::store::Store::open(&dir.join("store")).unwrap();
  let commit = store.resolve("HEAD").unwrap();
  let target = dir.join(std::ffi::OsStr::from_bytes(&[0xff; 200]));
  newvcs::workspace::checkout(&mut store, commit, &target, Vec::new()).unwrap();
  assert!(target.join(".nv").join("workspace").exists() && target.join("sub").join("a").exists());
  let left: Vec<_> =
    std::fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().contains("nv-checkout")).collect();
  assert!(left.is_empty(), "{left:?}");
}

/// An argument that is not text is refused as that, and nothing is done: it was a panic.
#[test]
fn an_argument_that_is_not_text_is_refused() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("not-text");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  let said = sh(
    &dir,
    &format!(
      r##"
      name=$(perl -e 'print "\xff" x 5')
      for command in "checkout store HEAD" "git init" "git add"; do
        code=0
        {nv} $command "$name" > said 2>&1 || code=$?
        echo "$command: $code $(grep -c 'not UTF-8' said) $(grep -c panicked said)"
      done
      ls -A | grep -v '^said$' || true
      "##
    ),
  );
  assert_eq!(said, "checkout store HEAD: 2 1 0\ngit init: 125 1 0\ngit add: 125 1 0\n", "{said}");
}

/// A checkout that was stopped left a directory that said what it was, and that had to be removed
/// by hand: the next checkout refused it and finished nothing. The next checkout of the commit
/// the directory says it is of finishes it: what is there has to be what the commit has there,
/// which is found out before anything is written, and what is missing is written.
#[test]
fn a_checkout_that_was_stopped_is_finished_by_the_next_of_that_commit() {
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("finished-checkout");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(&dir).unwrap();
  let nv = env!("CARGO_BIN_EXE_nv");
  sh(
    &dir,
    &format!(
      r##"
      mkdir repo
      cd repo
      git init -q -b main .
      i=0; while [ $i -lt 400 ]; do mkdir -p sub/d$((i%8)); echo "file $i" > sub/d$((i%8))/f$i; i=$((i+1)); done
      echo top > top
      printf '#!/bin/sh\n' > sub/d0/run
      chmod +x sub/d0/run
      ln -s f0 sub/d0/link
      echo '*.crlf text eol=crlf' > sub/.gitattributes
      printf 'one\ntwo\n' > sub/d0/t.crlf
      git add -A 2>/dev/null
      # A link to another repository: a directory in a checkout, and not one of its files.
      git update-index --add --cacheinfo 160000,1111111111111111111111111111111111111111,sub/d0/module
      git commit -q -m seed
      echo more > sub/more
      git add sub/more
      git commit -q -m more
      test "$(git ls-tree HEAD sub/d0/module | cut -c1-6)" = 160000
      cd ..
      {nv} import repo store >/dev/null
      {nv} checkout store HEAD ref sub >/dev/null
      {nv} checkout store HEAD ref-whole >/dev/null
      test -d ref/sub/d0/module
      test "$(od -An -c ref/sub/d0/t.crlf | tr -d ' \n')" = 'one\r\ntwo\r\n'
      "##
    ),
  );
  // A directory as a kill leaves it, made to order: the note, and of the files what `$1` names.
  let stopped = |name: &str, with: &str| {
    sh(
      &dir,
      &format!(
        r##"
        if NV_DIE_AT=checkout-noted {nv} checkout store HEAD {name} sub >/dev/null 2>&1; then echo "not killed"; exit 1; fi
        test -f {name}/.nv/checking-out
        test ! -e {name}/.nv/workspace
        mkdir -p {name}/sub
        for d in {with}; do cp -a ref/sub/$d {name}/sub/; done
        "##
      ),
    )
  };
  // As the commit has it, and a workspace with nothing changed in it.
  let whole = |name: &str| {
    sh(
      &dir,
      &format!(
        r##"
        diff -r --no-dereference -x .nv ref {name}
        test -e {name}/.nv/workspace
        test ! -e {name}/.nv/checking-out
        test -x {name}/sub/d0/run
        test "$(readlink {name}/sub/d0/link)" = f0
        # Nothing changed, said by a status that ended well: one that failed says nothing too,
        # and why it failed is left to be read.
        changed=$({nv} status {name})
        test -z "$changed"
        "##
      ),
    )
  };
  // With nothing but the note; and with some of the files, which are left as they are.
  stopped("bare", "");
  sh(&dir, &format!("{nv} checkout store HEAD bare sub"));
  whole("bare");
  stopped("some", "d0 d1 d2 .gitattributes");
  let said = sh(
    &dir,
    &format!(
      r##"
      before=$(ls -i some/sub/d0/f0 some/sub/d0/t.crlf some/sub/d2/f2 | awk '{{print $1}}' | tr '\n' ' ')
      {nv} checkout store HEAD some sub
      test "$before" = "$(ls -i some/sub/d0/f0 some/sub/d0/t.crlf some/sub/d2/f2 | awk '{{print $1}}' | tr '\n' ' ')"
      "##
    ),
  );
  assert!(said.contains("finished") && said.contains("154 of them were there"), "{said}");
  whole("some");
  // A file that is not what the commit has there, one the commit does not have, one that lost
  // its mode, a link where a file is: each is named, and nothing is written, the note included.
  for (name, spoil, named) in [
    ("edited", "echo mine >> edited/sub/d1/f1", "sub/d1/f1"),
    ("added", "echo mine > added/sub/d1/mine", "sub/d1/mine"),
    ("mode", "chmod -x mode/sub/d0/run", "sub/d0/run"),
    ("linked", "rm linked/sub/d1/f9 && ln -s f1 linked/sub/d1/f9", "sub/d1/f9"),
    ("outside", "echo mine > outside/mine", "mine"),
  ] {
    stopped(name, "d0 d1");
    let said = sh(
      &dir,
      &format!(
        r##"
        {spoil}
        if {nv} checkout store HEAD {name} sub > last.said 2>&1; then echo "went ahead"; fi
        cat last.said
        test ! -e {name}/sub/d2
        test ! -e {name}/sub/more
        test -f {name}/.nv/checking-out
        test ! -e {name}/.nv/workspace
        "##
      ),
    );
    assert!(
      !said.contains("went ahead") && said.contains(&format!("`{named}`")) && said.contains("stopped before it was done"),
      "{name}: {said}"
    );
  }
  // Put right, it is finished: the file as the commit has it again, or gone and written.
  sh(&dir, &format!("cp ref/sub/d1/f1 edited/sub/d1/f1 && {nv} checkout store HEAD edited sub >/dev/null"));
  whole("edited");
  sh(&dir, &format!("rm added/sub/d1/mine linked/sub/d1/f9 && for d in added linked; do {nv} checkout store HEAD $d sub >/dev/null; done"));
  whole("added");
  whole("linked");
  // A link where a directory of the commit is: nothing is written beyond it.
  stopped("beyond", "d0");
  let said = sh(
    &dir,
    &format!(
      "mkdir elsewhere && ln -s ../../elsewhere beyond/sub/d1 && if {nv} checkout store HEAD beyond sub 2>&1; then echo 'went ahead'; fi; test -z \"$(ls -A elsewhere)\""
    ),
  );
  assert!(!said.contains("went ahead") && said.contains("`sub/d1`"), "{said}");
  // Of another commit, it is not this checkout to finish; and of more of the tree than is asked
  // for, the rest of it is in the way.
  stopped("other", "d0");
  let said = sh(
    &dir,
    &format!("if {nv} checkout store $(git -C repo rev-parse HEAD~1) other sub 2>&1; then echo 'went ahead'; fi; test ! -e other/sub/d1"),
  );
  assert!(!said.contains("went ahead") && said.contains("of another commit"), "{said}");
  // Stopped before it had said what it was, or half-way through saying it: nothing is there but
  // what it made to say it in, and the next checkout makes the workspace. With a file there as
  // well, half a note says nothing, and nothing is written.
  let said = sh(
    &dir,
    &format!(
      r##"
      mkdir -p unsaid/.nv
      : > unsaid/.nv/lock
      {nv} checkout store HEAD unsaid sub >/dev/null
      mkdir -p halfsaid/.nv
      printf 'abc123' > halfsaid/.nv/checking-out
      {nv} checkout store HEAD halfsaid sub >/dev/null
      mkdir -p halfsaid-with/.nv halfsaid-with/sub
      printf 'abc123' > halfsaid-with/.nv/checking-out
      echo mine > halfsaid-with/sub/more
      if {nv} checkout store HEAD halfsaid-with sub 2>&1; then echo "went ahead"; fi
      test "$(cat halfsaid-with/sub/more)" = mine
      "##
    ),
  );
  assert!(!said.contains("went ahead") && said.contains("stopped before it was done"), "{said}");
  whole("unsaid");
  whole("halfsaid");
  // Killed again with its files written and no workspace yet, and finished by the next.
  stopped("twice", "d0");
  sh(
    &dir,
    &format!(
      "if NV_DIE_AT=checkout-written {nv} checkout store HEAD twice sub >/dev/null 2>&1; then exit 1; fi; test -e twice/sub/more && test ! -e twice/.nv/workspace && {nv} checkout store HEAD twice sub >/dev/null"
    ),
  );
  whole("twice");
  // Two checkouts that both found the directory empty: the first is killed with its files
  // written, and the second, which waited for it, finds what the first left and not the empty
  // directory it had looked at. Of another commit, it refuses; it wrote its files over the
  // first's, and left a workspace with files of both (a reviewer of the pull request).
  let said = sh(
    &dir,
    &format!(
      r##"
      mkdir raced
      ( NV_PAUSE_AT=checkout-looked {nv} checkout store $(git -C repo rev-parse HEAD~1) raced sub > second.said 2>&1; echo $? > second.ended ) &
      perl -e 'select(undef,undef,undef,0.3)'
      if NV_DIE_AT=checkout-written {nv} checkout store HEAD raced sub >/dev/null 2>&1; then echo "not killed"; exit 1; fi
      wait
      cat second.said; echo "ended $(cat second.ended)"
      test -e raced/sub/more
      test ! -e raced/.nv/workspace
      "##
    ),
  );
  assert!(said.contains("of another commit") && !said.contains("ended 0"), "{said}");
  // Of the same commit, the second finishes what the first left, having looked at each file.
  let said = sh(
    &dir,
    &format!(
      r##"
      mkdir raced-same
      ( NV_PAUSE_AT=checkout-looked {nv} checkout store HEAD raced-same sub > second.said 2>&1; echo $? > second.ended ) &
      perl -e 'select(undef,undef,undef,0.3)'
      if NV_DIE_AT=checkout-written {nv} checkout store HEAD raced-same sub >/dev/null 2>&1; then echo "not killed"; exit 1; fi
      wait
      cat second.said
      echo "ended $(cat second.ended)"
      "##
    ),
  );
  assert!(said.contains("finished") && said.contains("405 of them were there") && said.contains("ended 0"), "{said}");
  whole("raced-same");
  // Killed with its index written and before it was a workspace: still a checkout that was
  // stopped, and finished as one.
  sh(
    &dir,
    &format!(
      r##"
      if NV_DIE_AT=checkout-indexed {nv} checkout store HEAD indexed sub >/dev/null 2>&1; then echo "not killed"; exit 1; fi
      test -f indexed/.nv/checking-out
      test ! -e indexed/.nv/workspace
      {nv} checkout store HEAD indexed sub >/dev/null
      "##
    ),
  );
  whole("indexed");
  // Killed when it had become a workspace: one that knows its files, so that an edit is one to
  // a look at what is tracked. (The workspace was said before its index was written: a kill
  // between left one with no index, to which nothing it tracked had changed, and everything
  // was new.)
  let said = sh(
    &dir,
    &format!(
      r##"
      if NV_DIE_AT=checkout-saved {nv} checkout store HEAD saved sub >/dev/null 2>&1; then echo "not killed"; exit 1; fi
      test -e saved/.nv/workspace
      test -f saved/.nv/checking-out
      echo edited >> saved/sub/d1/f1
      {nv} since saved base --tracked
      {nv} status saved
      # The note of its making, which the kill left, goes with the first thing recorded.
      {nv} snapshot saved >/dev/null
      test ! -e saved/.nv/checking-out
      "##
    ),
  );
  assert_eq!(said.trim_end(), "M sub/d1/f1\nM sub/d1/f1", "{said}");
  // A name as long as a name may be: what is made beside the directory has a name of its own
  // length, not the directory's and more.
  sh(
    &dir,
    &format!(
      r##"
      long=$(perl -e 'print "n" x 250')
      {nv} checkout store HEAD "$long" >/dev/null
      test -e "$long/.nv/workspace"
      test -z "$(ls -A | grep nv-checkout || true)"
      "##
    ),
  );
  // A whole checkout, killed with its files in place and before it was a workspace.
  let said = sh(
    &dir,
    &format!(
      r##"
      if NV_DIE_AT=checkout-placed {nv} checkout store HEAD all >/dev/null 2>&1; then echo "not killed"; exit 1; fi
      test -e all/top
      test -f all/.nv/checking-out
      test ! -e all/.nv/workspace
      {nv} checkout store HEAD all
      diff -r --no-dereference -x .nv ref-whole all
      test -e all/.nv/workspace
      test ! -e all/.nv/checking-out
      changed=$({nv} status all)
      test -z "$changed"
      "##
    ),
  );
  assert!(said.contains("finished"), "{said}");
  // While one checkout makes a directory, another of it waits, and then finds a workspace: it
  // does not finish what is not stopped.
  let said = sh(
    &dir,
    &format!(
      r##"
      NV_PAUSE_AT=checkout-noted {nv} checkout store HEAD both sub >/dev/null 2>&1 & first=$!
      n=0; until [ -f both/.nv/checking-out ] || [ $n -ge 200 ]; do n=$((n+1)); perl -e 'select(undef,undef,undef,0.02)'; done
      if {nv} checkout store HEAD both sub 2>&1; then echo "went ahead"; fi
      wait $first
      "##
    ),
  );
  assert!(!said.contains("went ahead") && said.contains("is there already"), "{said}");
  whole("both");
}

#[test]
fn a_whole_checkout_is_cloned_from_a_tree_the_store_keeps_or_derives() {
  let dir = repository("trees");
  let (repo, mut store) = (dir.join("repo"), Store::create(&dir.join("store")).unwrap());
  git::import(&mut store, &repo, "HEAD", None).unwrap();
  let files = |ws: &Path| -> Vec<String> {
    let listing = sh(ws, "find . -path ./.nv -prune -o \\( -type f -o -type l \\) -print | sed 's|^./||' | LC_ALL=C sort");
    listing.lines().map(str::to_string).collect()
  };
  let tracked = |rev: &str| -> Vec<String> {
    sh(&repo, &format!("git ls-tree -r --name-only {rev} | LC_ALL=C sort")).lines().map(str::to_string).collect()
  };
  let commit = |store: &mut Store, rev: &str| store.resolve(sh(&repo, &format!("git rev-parse {rev}")).trim()).unwrap();

  // The first whole checkout writes the tree; the second of the same commit writes nothing.
  let head = commit(&mut store, "HEAD");
  let first = workspace::checkout(&mut store, head, &dir.join("w1"), Vec::new()).unwrap();
  let again = workspace::checkout(&mut store, head, &dir.join("w2"), Vec::new()).unwrap();
  assert!(first.materialised > 0);
  assert_eq!((again.files, again.materialised), (first.files, 0));
  assert_eq!(files(&dir.join("w2")), tracked("HEAD"));

  // An older commit is that tree with the difference applied: a directory back
  // to a file, a file back, files gone. Three paths differ, so three are written.
  let old = commit(&mut store, "HEAD~3");
  let older = workspace::checkout(&mut store, old, &dir.join("w3"), Vec::new()).unwrap();
  assert_eq!(files(&dir.join("w3")), tracked("HEAD~3"));
  assert_eq!(std::fs::read_to_string(dir.join("w3/a.b")).unwrap(), "x\n");
  assert_eq!(std::fs::read_to_string(dir.join("w3/pkg/core/a.ts")).unwrap(), "export const a = 1;\n");
  assert_eq!(older.materialised, 3, "docs/guide.md, a.b and pkg/core/a.ts");
  // The workspace knows itself: nothing reads as changed, and what it commits is only what is edited.
  let mut ws = Workspace::open(&dir.join("w3")).unwrap();
  assert!(workspace::status(&ws, Look::Everywhere).unwrap().0.is_empty());
  std::fs::write(dir.join("w3/docs/guide.md"), "edited\n").unwrap();
  let made = workspace::commit(&mut store, &mut ws, "t <t@example.com>", "on the old commit", Look::Everywhere).unwrap().unwrap();
  git::export(&mut store, &made, &repo, "refs/heads/old-line").unwrap();
  assert_eq!(sh(&repo, "git diff --name-status HEAD~3 old-line"), "M\tdocs/guide.md\n");
  // Writing in a workspace does not reach the store's tree, nor a sibling cloned from it.
  std::fs::write(dir.join("w1/README.md"), "changed in w1\n").unwrap();
  assert_eq!(std::fs::read_to_string(dir.join("w2/README.md")).unwrap(), "# readme\n");
  workspace::checkout(&mut store, head, &dir.join("w4"), Vec::new()).unwrap();
  assert_eq!(std::fs::read_to_string(dir.join("w4/README.md")).unwrap(), "# readme\n");

  // The store keeps the newest few trees, not one per commit ever checked out.
  for (i, rev) in ["HEAD~1", "HEAD~2", "HEAD~4"].iter().enumerate() {
    let id = commit(&mut store, rev);
    workspace::checkout(&mut store, id, &dir.join(format!("w-more-{i}")), Vec::new()).unwrap();
    assert_eq!(files(&dir.join(format!("w-more-{i}"))), tracked(rev));
  }
  let kept =
    std::fs::read_dir(dir.join("store/trees")).unwrap().flatten().filter(|e| !e.file_name().to_string_lossy().contains('.')).count();
  assert_eq!(kept, 2);
}

#[test]
fn a_tree_with_a_mode_git_no_longer_writes_keeps_its_id() {
  // Git's own first commits have files of mode 100664. `git log --raw` shows them as 100644.
  let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("old-modes");
  let _ = std::fs::remove_dir_all(&dir);
  std::fs::create_dir_all(dir.join("repo")).unwrap();
  let repo = dir.join("repo");
  sh(&repo, "git init -q -b main .");
  let blob = |text: &str| sh(&repo, &format!("printf '{text}\\n' | git hash-object -w --stdin")).trim().to_string();
  // A tree object written by hand, entries in Git's order, modes as given.
  let tree = |entries: &[(&str, &str, &str)]| -> String {
    let mut bytes = Vec::new();
    for (mode, name, oid) in entries {
      bytes.extend_from_slice(format!("{mode} {name}\0").as_bytes());
      bytes.extend_from_slice(&newvcs::unhex(oid).unwrap());
    }
    std::fs::write(repo.join("tree.bin"), bytes).unwrap();
    sh(&repo, "git hash-object -w -t tree --literally tree.bin").trim().to_string()
  };
  let (hello, world, changed) = (blob("hello"), blob("world"), blob("changed"));
  let inner = tree(&[("100664", "deep.c", &world)]);
  let first_tree = tree(&[("100664", "Makefile", &hello), ("100644", "README", &world), ("40000", "src", &inner)]);
  let second_tree = tree(&[("100664", "Makefile", &changed), ("100644", "README", &world), ("40000", "src", &inner)]);
  let first = sh(&repo, &format!("git commit-tree {first_tree} -m first")).trim().to_string();
  let second = sh(&repo, &format!("git commit-tree {second_tree} -p {first} -m second")).trim().to_string();
  sh(&repo, &format!("git update-ref refs/heads/main {second}"));

  // What Git reports hides the mode; what Git stored has it.
  assert!(sh(&repo, "git log --raw --format= main").contains(":000000 100644"));
  assert!(sh(&repo, "git cat-file tree 'main^{tree}' | head -c 6").starts_with("100664"));
  let mut store = Store::create(&dir.join("store")).unwrap();
  let done = git::import(&mut store, &repo, "main", None).unwrap();
  assert_eq!((done.commits, done.mismatches), (2, Vec::<String>::new()));
  drop(store);
  let mut store = Store::create(&dir.join("store")).unwrap();
  assert_eq!(git::verify(&mut store).unwrap(), (2, Vec::new()));
}

/// mizchi/newvcs#34: an export asked Git about every object, and Git looks long for one it does
/// not have. A repository whose objects are all loose files is now asked nothing: the file is
/// there or it is not. What is in a pack, or another repository's through `alternates`, is still
/// Git's to say, and is not written a second time.
#[test]
fn an_export_writes_what_the_repository_lacks_wherever_it_keeps_the_rest() {
  let dir = repository("export-into");
  let mut store = Store::create(&dir.join("store")).unwrap();
  git::import(&mut store, &dir.join("repo"), "HEAD", None).unwrap();
  let head = sh(&dir.join("repo"), "git rev-parse HEAD").trim().to_string();
  let tip = store.of_git(&newvcs::unhex(&head).unwrap().try_into().unwrap()).expect("imported");
  let all: usize = sh(&dir.join("repo"), "git rev-list --objects --all | wc -l").trim().parse().unwrap();
  let export = |store: &mut Store, to: &str| {
    let (oid, written) = git::export(store, &tip, &dir.join(to), "refs/heads/out").unwrap();
    assert_eq!(hex(&oid), head, "{to}");
    sh(
      &dir.join(to),
      "git fsck --strict --no-dangling 2>&1 && test \"$(git rev-parse refs/heads/out)\" = \"$(git rev-parse refs/heads/out^{commit})\"",
    );
    written
  };
  // Nothing there: everything is written, once.
  sh(&dir, "git init -q --bare empty");
  assert_eq!(export(&mut store, "empty"), all);
  assert_eq!(export(&mut store, "empty"), 0);
  // All of it in a pack, and nothing loose.
  sh(
    &dir,
    "git clone -q --bare repo packed && cd packed && git repack -q -a -d && git prune-packed && test -z \"$(find objects -type f -path 'objects/??/*')\"",
  );
  assert_eq!(export(&mut store, "packed"), 0);
  // All of it another repository's.
  sh(&dir, "git init -q --bare borrowing && echo \"$PWD/packed/objects\" > borrowing/objects/info/alternates");
  assert_eq!(export(&mut store, "borrowing"), 0);
  // The older half in a pack, the rest missing: only the rest is written.
  sh(
    &dir,
    "git init -q --bare half && git -C repo push -q ../half HEAD~2:refs/heads/old && cd half && git repack -q -a -d && git prune-packed",
  );
  let had: usize = sh(&dir.join("half"), "git rev-list --objects --all | wc -l").trim().parse().unwrap();
  assert_eq!(export(&mut store, "half"), all - had);
  assert_eq!(export(&mut store, "half"), 0);
}
