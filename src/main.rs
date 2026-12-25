use newvcs::store::Store;
use newvcs::workspace::{self, Look, Workspace};
use newvcs::{Result, git, hex, remote};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

// Everything said on stdout goes through `output`, which keeps what a command that only looks
// says until the workspace is let go of: these stand where the standard ones would.
macro_rules! println {
  () => {
    newvcs::output::say(b"\n")
  };
  ($($arg:tt)*) => {{
    let mut line = format!($($arg)*);
    line.push('\n');
    newvcs::output::say(line.as_bytes())
  }};
}
macro_rules! print {
  ($($arg:tt)*) => {
    newvcs::output::say(format!($($arg)*).as_bytes())
  };
}
macro_rules! eprintln {
  () => {
    newvcs::output::say_aside(b"\n")
  };
  ($($arg:tt)*) => {{
    let mut line = format!($($arg)*);
    line.push('\n');
    newvcs::output::say_aside(line.as_bytes())
  }};
}
macro_rules! eprint {
  ($($arg:tt)*) => {
    newvcs::output::say_aside(format!($($arg)*).as_bytes())
  };
}

const USAGE: &str = "\
nv: an experiment in keeping Git's object ids without Git's storage

  nv import <git-repo> <store> [rev=HEAD] [max-commits]
        Import history, checking that every commit maps back to its Git id
  nv verify <store>
        Recompute every imported commit's Git id from the store alone
  nv mirror <store> <dir>
        Keep a second copy of the store in <dir>: what the store appended since
        the last copy is appended to it, and its refs are copied
  nv recover <store> <dir>
        Put back from the copy in <dir> what the store lost: objects cut from
        its end, their Git ids and roots, and refs naming what it no longer had
  nv checkout <store> <rev> <dir> [prefix...]
        Write the files under the prefixes (all, if none) as a workspace
  nv status <dir> [--unrecorded]
        The files that differ from the last commit: what is not committed,
        whether a snapshot or watcher recorded it or not. With --unrecorded,
        only what no snapshot has yet, and how many paths are recorded and not
        published is said after the list
  nv snapshot <dir> [--recorded | --tracked]
        Record what is on disk as a commit nobody else sees. With --recorded,
        look only at the paths given to `nv record`; with --tracked, only at
        the files already known, as `git commit -a` does (new files are not found).
        Either way it is this command's look that is narrowed: `nv commit`
        publishes everything recorded so far, by whichever command recorded it
  nv record <dir> <path>...
        Say that these paths were written (for a tool that knows its writes)
  nv commit <dir> [<message>] [--recorded | --tracked] [--no-checks]
        Publish the snapshots since the last commit as one commit; the rest
        of the tree is not needed. Where nv.toml declares conditions, the
        state must pass them first (--no-checks makes it anyway); with no
        message, the one its [message] hook drafted or drafts now
  nv checkpoint <dir>
        Record what is on disk and run the conditions nv.toml declares on
        it, in order: the state is then `checkpoint-<name>` for each that
        passed. Exits 1 where one did not, or the files changed meanwhile.
        With `[commit] each = true` in nv.toml a state that passed them all
        is committed, there and then, under its drafted message or a
        provisional one, to be made again with `nv rebuild` before a push
  nv take <dir> <other-dir> [--try]
        Take in the last checkpoint of another workspace on this machine: the
        last state that passed every condition it declares. It is merged with
        what is here in a copy, this workspace's own conditions are run
        there, and only where they pass do the files here change: changes of
        this workspace then, not committed. With --try, only say how it went.
        Exits 1 where they did not pass; 2, with nothing run, where the two
        changed the same lines
  nv publish <dir> [--message <line>]
        Wait as `nv pending --wait` does, make the commits not pushed into
        one at each `nv note`, of everything since the one before (what
        came after the last note under --message, or with it), and push
        them. Where the ref took changes to the same files, catch up and
        push again; where that leaves files with both versions, stop.
        With a `[body]` hook in nv.toml, each commit's body is what it
        prints, given the change on stdin and the note in NV_SUBJECT
  nv note <dir> <line>
        Say in a line what was just done: the next commit the conditions
        pass on (`[commit] each`), of these files or later ones, is made
        under it. Where that commit was made already, it is renamed
  nv tell <dir> <line>
        Leave a line for the writer of a workspace, from whoever supervises
        it: it is given once, the next time `nv inbox`, `nv note` or the
        hook behind its tool calls speaks to it there
  nv inbox <dir>
        The lines told here and not yet read, which are read now
  nv trust <dir>
        Let the commands of an nv.toml that came from a server run here,
        once you have read it: until then nothing of it runs
  nv pending <dir> [--wait]
        The commits made here and not pushed, oldest first: each with its
        number, its Git id and nv's, message, the conditions its files
        passed, and its paths. With --wait, first wait until nothing more is
        coming: the watcher has recorded every write, no run of the
        conditions is under way, and what is on disk is committed or did not
        pass; the last line says which. Exit 2 where it gave up waiting
  nv rebuild <dir> <commit> <message> [<commit> <message>]...
        Make the commits not pushed again, as fewer: one new commit for each
        pair, of what the commits up to and including <commit> changed since
        the one before, under <message>. <commit> is its number in
        `nv pending`, or the start of its Git id or nv's. Commits after the
        last one named are made again as they were. Where each <commit>
        passed the conditions, each new commit does; it is said where one
        did not. Each new commit keeps the author of the first commit it is
        made of, and when that was written, as a squash in Git does; its
        committer is whoever runs this, now. The files are not touched
  nv watch <dir> [--start | --stop | --status]
        Stay, and snapshot whatever is written there by whatever writes it:
        the operating system reports the writes, so nothing has to. With
        --start it stays after this command returns, and is started again
        by a hook or a command with --recorded should it ever be found gone
  nv log <dir>
        The workspace's operations
  nv restore <dir> <state> [--recorded | --tracked]
        Make the files what they were at a recorded state: a name given with
        `nv mark`, `base` (the last commit), `~N` (the state recorded N
        before the newest, `~0`: restores and syncs are not counted), the
        start of an id, `before-sync` (which undoes the last `nv sync`, files
        and all), or `pushed` (the ref as last seen: commits made here and not
        pushed are set aside, under an id it prints). What is on disk is
        recorded first, so nothing is lost by going
  nv mark <dir> <name> [--recorded | --tracked]
        Record what is on disk and name that state, e.g. `green`. A name
        given before moves to the new state
  nv since <dir> <state> [--recorded | --tracked]
        The paths that differ between a recorded state and the files now,
        one to a line; where none do, the list is empty and stderr says so.
        With --recorded these three look only at the paths given to
        `nv record` (and at what a restore would overwrite), not at the tree
  nv hook claude
        Read a Claude Code PostToolUse event on stdin and record what the
        tool wrote. `nv agent-init claude` prints the settings that run it
  nv remote <dir> <url-of-repository> <ref>
        Point the workspace at a server: http://host/<owner>/<repo> and a ref,
        e.g. http://localhost:8799/me/project main
  nv clone <url-of-repository> <ref> [<dir> [<path>...]]
        A new workspace of a ref, taken from the server from its first commit
        (a ref started on history imported from Git needs that import instead);
        given paths, a workspace of those directories alone, whose contents
        are all it fetches
  nv key <url> [--forget]
        Keep the key a server gave for a repository (or for all of a server:
        http(s)://host), read from standard input; every request below that
        address bears it. Kept in ~/.config/nv/keys, for this user alone.
        NV_TOKEN gives a key to one command instead.
  nv grant <url-of-repository> <label> read|write|worker|checker|supervisor [<url-of-another-repository>]
        With the server's own key: make a key of the repository and print it,
        once. Given another repository, the key that has the label there is
        given this repository too, and there is no new key to hand over
  nv team policy <file>
  nv team rule <url-of-repository> <ref> promoted|comm|none
  nv team approve|retire <url-of-repository> <policy>
  nv team pin <url-of-repository> <ref> <from-ref> <policy> [<commit>]
  nv team check|promote <url-of-repository> <candidate>
  nv team say <url-of-repository> <label> <text> [<candidate>]
  nv team events <url-of-repository> [<after>]
  nv team scope <url-of-repository> <ref> <minutes> <path>...
  nv team release|scopes <url-of-repository> <ref>
  nv team provenance <url-of-repository> <commit>
  nv team follow <dir> [<label>]
        A team on one server (mizchi/newvcs#98): a ref only promotion moves
        (`rule`, with the server's own key), check policies approved by their
        id (the id `policy` prints of the file the checks are read from), a
        candidate pinned by a supervisor key, checked by a checker key in a
        clean checkout with the checks of the policy as the ref it is for has
        it, and promoted. `follow` takes the events into `nv inbox`
  nv issue open <url-of-repository> <title> [<text>]
  nv pr open <url-of-repository> <title> <head-ref> <base-ref> [<text>]
  nv issue|pr comment <url-of-repository> <number> <text>
  nv issue|pr close|reopen <url-of-repository> <number>
  nv issue|pr label|unlabel|assign|unassign <url-of-repository> <number> <name>
  nv issue|pr retitle <url-of-repository> <number> <title>
  nv issue|pr edit <url-of-repository> <number> open|<comment> <text>
  nv issue|pr hide <url-of-repository> <number> <comment> [spam|abuse|off-topic|outdated|duplicate|resolved]
  nv pr review <url-of-repository> <number> approve|request-changes|comment [<text>]
  nv pr pin <url-of-repository> <number> <policy> [<commit>]
  nv issue|pr list <url-of-repository> [open|closed|merged|all]
  nv issue|pr show <url-of-repository> <number>
        Issues and pull requests, kept as files on the repository's ref
        `comm` (put under the rule `comm` before its first commit, with the
        server's own key). Each is one new file, landed on whatever the ref
        took meanwhile, with the label of the key that sent it; the server
        numbers each issue and pull request as it lands, and `open` prints
        the number. A `commenter` key writes these and no code. `pr pin`
        pins a candidate of the pull request's head (its tip, unless a
        commit is named) for its base, as `team pin` does; promoted, it
        merges the pull request, and only so is one merged. `edit`
        replaces the text of what opened it (`open`) or of a comment (the
        id `show` gives it), `retitle` the title, and `hide` hides a
        comment: each is a new file, and `show` shows the last edit of a
        text in its place and a hidden comment without its text
  nv revoke <url-of-repository> <label>
        Take a key back
  nv keys <url-of-repository>
        The labels of a repository's keys, and what each may do
  nv push <dir> [--flatten]
        Send the published commits the ref has not seen, then catch up with it.
        A merge among them is refused, a ref being one line of commits;
        --flatten sends it as one commit on its first parent
  nv sync <dir>
        Bring the workspace to the ref's tip, keeping its own work on top. A
        file both changed is merged as text; where the same lines changed it is
        left with both versions between markers, and the exit code is 1
  nv fetch <dir> [--quiet]
        Bring the ref's commits since the workspace last looked into the store,
        and the files they changed; no file on disk changes. `origin/<ref>`
        names that tip in `nv git` until a sync or a push sees a newer one
  nv fork <dir> <new-dir>
        Clone a workspace copy-on-write, build output included
  nv export <dir> <git-repo> <ref>
        Write the workspace's commit into a Git repository
  nv adopt <dir> [--undo [--drop]]
        Make an nv workspace of a Git repository's directory, in place. Git is
        left as it is and free to do anything; nv follows it. With --undo, take
        nv out again
  nv check <dir>
        Say whether Git and nv are in step there, and if not, who moved
  nv reconcile <dir>
        Take in where Git went, now (any command that needs to does it anyway)
  nv shell-init
        A shell function that sends `git` to `nv git` inside a workspace
  nv safe [on|off]
        Keep to the safe range, for this user: views, links, and a fork of
        commits not pushed are refused. NV_SAFE=1 or 0 says it for one command
  nv name <store> /<owner>/<repo> <rev>
        Give a commit a repository's name in the store, or move the name
  nv names <store>
        Every repository in the store, and one hash for the state of them all
  nv link <dir> <path> /<owner>/<repo> [dir-within-it]
        Put a directory of another repository at <path>, by its id: nothing
        is copied, and where it came from is written in the tracked `nv.links`
  nv links <dir> [--update]
        How each link stands; with --update, follow the repositories that moved
  nv unlink <dir> <path>
        Stop following: the directory stays, as ordinary files
  nv stats <store>
  nv help [command], nv --version

A <dir> may be the top of a workspace or any directory inside one. After
`--` nothing is an option: nv commit <dir> -- '-a message that begins so'
  nv git <command> [<args>]
        The everyday Git commands, on an nv store (see tools/git-shim)

Exit codes: 0 done; 1 done, and something is left to a person (a sync or a
push that left files with both versions, conditions that did not pass for
`nv commit` or `nv checkpoint`); 2 refused or failed, as the message says (a
push the ref refused because it took changes to the same files: `nv sync`,
then push again); 125 `nv git` does not speak what it was given.
";

use newvcs::AUTHOR;

/// What `nv push` and `nv publish` would do from another branch than the one the workspace
/// publishes from (`colocated::refuse_off_branch`).
const PUBLISH_WOULD: &str = "publish what is on {now} there";

/// The state the conditions passed on, when `nv commit` ran them before taking the workspace.
static GATED: std::sync::OnceLock<newvcs::Id> = std::sync::OnceLock::new();
/// What `nv pending --wait` found once it had waited, before taking the workspace.
static SETTLED: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// What to put in `.claude/settings.json` so that every write a tool makes is recorded.
const CLAUDE_HOOKS: &str = r#"{
  "hooks": {
    "PostToolUse": [
      { "matcher": "Edit|Write|MultiEdit|NotebookEdit", "hooks": [{ "type": "command", "command": "nv hook claude" }] },
      { "matcher": "Bash", "hooks": [{ "type": "command", "command": "nv hook claude" }] }
    ]
  }
}"#;

/// A Claude Code `PostToolUse` event: record what the tool wrote. A tool
/// that names the file it wrote costs a look at that file; one that does not
/// (a shell command) costs a walk. Whatever goes wrong, the tool is not
/// failed for it: this is called for every tool call there is.
fn claude_hook() -> Option<()> {
  let mut input = String::new();
  std::io::Read::read_to_string(&mut std::io::stdin(), &mut input).ok()?;
  let event: serde_json::Value = serde_json::from_str(&input).ok()?;
  let text = |value: &serde_json::Value| value.as_str().map(PathBuf::from);
  let written = text(&event["tool_input"]["file_path"]).or_else(|| text(&event["tool_input"]["notebook_path"]));
  let cwd = text(&event["cwd"]).or_else(|| std::env::current_dir().ok())?;
  let written = written.map(|path| if path.is_absolute() { path } else { cwd.join(path) });
  // The workspace the file is in, or the one the tool ran in.
  let from = written.as_ref().and_then(|path| path.parent().map(Path::to_path_buf)).unwrap_or(cwd);
  let root = from.ancestors().find(|dir| dir.join(".nv").join("workspace").is_file())?.to_path_buf();
  // A workspace that is meant to be watched and is not gets its watcher back here: this runs on every tool call.
  newvcs::watch::ensure(&root);
  // The write is noted before anything is waited for: the note is an append, and a snapshot that
  // cannot be taken now (another command holds the workspace past the limit) is taken by the next.
  // A note that cannot be made (a full disk) is said to the session, and the write is looked for
  // as a shell command's is, by a look at everything: returned from at once, the hook said
  // nothing, and the next `commit --recorded` left the write out (sixty-eighth round).
  let mut unnoted = None;
  if let Some(relative) = written.as_ref().and_then(|path| path.strip_prefix(&root).ok()) {
    unnoted = Workspace::open(&root).and_then(|ws| ws.record(relative.as_os_str().as_encoded_bytes())).err();
  }
  // The rest may fail on its way (a lock not had, a store not opened): a note not made is said all the same.
  let recorded = || -> Option<Vec<String>> {
    let _lock = workspace::lock(&root).ok()?;
    let mut ws = Workspace::open(&root).ok()?;
    let mut store = Store::open(&ws.store).ok()?;
    workspace::unfold(&mut store, &mut ws).ok()?;
    // Where Git moved on its own, that first: what is recorded is recorded on where the files are.
    let _ = newvcs::colocated::follow_gits_moves(&mut store, &mut ws);
    let look = match written.as_ref().and_then(|path| path.strip_prefix(&root).ok()) {
      Some(_) if unnoted.is_none() => Look::Recorded,
      _ => Look::Everywhere,
    };
    // A snapshot that is refused (a command cut short while writing files here, say) leaves the
    // write noted and unrecorded: the session is told why, or it goes on as if its writes were
    // kept (sixteenth round). The tool is not failed: the write itself happened.
    let refused = workspace::snapshot(&mut store, &mut ws, AUTHOR, look).err();
    // Where the repository declares conditions to run behind writes, they are started here.
    if refused.is_none() {
      newvcs::checks::start_behind(&root);
    }
    // What a supervisor told this writer goes to the session, as context for its next turn.
    let mut told: Vec<String> =
      newvcs::checks::take_told(&root).iter().map(|line| format!("told by the supervisor of this workspace: {line}")).collect();
    if let Some(why) = refused {
      told.push(format!("nv did not record this write in {}: {why}", root.display()));
    }
    Some(told)
  };
  let mut told = recorded().unwrap_or_default();
  if let Some(why) = &unnoted {
    told.insert(0, format!("nv did not record this write in {}: {why}", root.display()));
  }
  // A write to a file Git does not track any more is kept aside, not published: the session is
  // told where (fifty-third round: said on stderr only, which a hook that succeeds shows nobody).
  told.extend(newvcs::colocated::kept_said());
  if !told.is_empty() {
    let context = told.join("\n");
    println!("{}", serde_json::json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": context } }));
  }
  Some(())
}

/// A workspace and its store, for a command that builds on where the workspace
/// stands: if Git shares the directory and has moved, that is taken in first.
/// The directories of a view, as given to `checkout` or `clone`: each a path a tree may have,
/// with a slash at either end taken away.
fn view_of(given: &[String]) -> Result<Vec<Vec<u8>>> {
  given
    .iter()
    .map(|path| {
      let trimmed = path.trim_matches('/');
      if newvcs::manifest::path_ok(trimmed.as_bytes()) {
        Ok(trimmed.as_bytes().to_vec())
      } else {
        Err(format!("`{path}` is not a path a tree may have: nothing was written"))
      }
    })
    .collect()
}

fn opened(dir: &str) -> Result<(Workspace, Store)> {
  opened_as(dir, true)
}

/// As `opened`, for a command that records or looks and does not build on where the workspace
/// stands: it takes in what Git did, and never moves Git, whose HEAD moving would move under a
/// `git commit` waiting in its editor (seventy-seventh round: `nv since` did, and Git's commit
/// failed). The next command that builds on it brings Git along.
fn opened_looking(dir: &str) -> Result<(Workspace, Store)> {
  opened_as(dir, false)
}

fn opened_as(dir: &str, move_git: bool) -> Result<(Workspace, Store)> {
  let mut ws = Workspace::open(Path::new(dir))?;
  let mut store = Store::open(&ws.store)?;
  // Snapshots a look in Git's terms set aside are this workspace's again.
  workspace::unfold(&mut store, &mut ws)?;
  let followed =
    if move_git { newvcs::colocated::follow(&mut store, &mut ws)? } else { newvcs::colocated::follow_gits_moves(&mut store, &mut ws)? };
  if let Some(done) = followed {
    eprintln!("nv: {done}");
  }
  Ok((ws, store))
}

/// Write the body of each of these commits (not pushed, oldest first) with the `[body]` hook,
/// under its summary line, of its change on the one before; where the hook gives none, the commit
/// keeps what it had, and that is said. The commits made again.
/// `nv team ...` (mizchi/newvcs#98). Each form is held to its own count of arguments before
/// anything is asked of a server.
fn comm(args: &[String]) -> Result<()> {
  use newvcs::comm::{self, Area};
  let area = if args[0] == "issue" { Area::Issue } else { Area::Pull };
  let given: Vec<&str> = args[1..].iter().map(String::as_str).collect();
  let wrong = || format!("nv {}: not a form it takes\n{USAGE}", area.command());
  let number =
    |n: &str| n.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| format!("`{n}` is not the number of an issue or a pull request"));
  let text = |rest: &[&str]| rest.first().copied().unwrap_or_default().to_string();
  match (area, given.as_slice()) {
    (Area::Issue, ["open", url, title, rest @ ..]) if rest.len() <= 1 => {
      let n = comm::open(url, area, title, &text(rest), None)?;
      eprintln!("issue #{n} opened");
      println!("{n}");
    }
    (Area::Pull, ["open", url, title, head, base, rest @ ..]) if rest.len() <= 1 => {
      let n = comm::open(url, area, title, &text(rest), Some((head, base)))?;
      eprintln!("pull request #{n} opened: `{head}` into `{base}`");
      println!("{n}");
    }
    (_, ["comment", url, n, said]) => {
      comm::write(url, area, number(n)?, "comment", &[], said)?;
      eprintln!("commented on #{n}");
    }
    (_, [verb @ ("close" | "reopen"), url, n]) => {
      comm::write(url, area, number(n)?, verb, &[], "")?;
      eprintln!("#{n}: {verb}");
    }
    (_, [verb @ ("label" | "unlabel"), url, n, name]) => {
      comm::write(url, area, number(n)?, verb, &[("name", name)], "")?;
      eprintln!("#{n}: {verb} {name}");
    }
    (_, [verb @ ("assign" | "unassign"), url, n, who]) => {
      comm::write(url, area, number(n)?, verb, &[("who", who)], "")?;
      eprintln!("#{n}: {verb} {who}");
    }
    (_, ["retitle", url, n, title]) => {
      comm::retitle(url, area, number(n)?, title)?;
      eprintln!("#{n}: retitled");
    }
    (_, ["edit", url, n, of, said]) => {
      comm::edit(url, area, number(n)?, of, said)?;
      eprintln!("#{n}: {of} edited");
    }
    (_, ["hide", url, n, of, reason @ ..]) if reason.len() <= 1 => {
      comm::hide(url, area, number(n)?, of, reason.first().copied())?;
      eprintln!("#{n}: {of} hidden");
    }
    (Area::Pull, ["review", url, n, verdict, rest @ ..]) if rest.len() <= 1 => {
      if !matches!(*verdict, "approve" | "request-changes" | "comment") {
        return Err(format!("a review is `approve`, `request-changes` or `comment`, not `{verdict}`"));
      }
      let commit = comm::review(url, number(n)?, verdict, &text(rest))?;
      eprintln!("#{n}: {verdict}, of {}", &commit[..12.min(commit.len())]);
    }
    (_, ["list", url, state @ ..]) if state.len() <= 1 => {
      let state = match state.first().copied() {
        None => None,
        Some("all") => None,
        Some(s @ ("open" | "closed" | "merged")) => Some(s),
        Some(other) => return Err(format!("a state is `open`, `closed`, `merged` or `all`, not `{other}`")),
      };
      for item in comm::list(url, area, state)? {
        println!("{}", comm::line(&item));
      }
    }
    (_, ["show", url, n]) => print!("{}", comm::show(url, area, number(n)?)?),
    (Area::Pull, ["pin", url, n, policy, commit @ ..]) if commit.len() <= 1 => {
      let pr = number(n)?;
      let (head, base) = comm::refs(url, pr)?;
      let (c, commit, expect) = newvcs::team::pin(url, &base, &head, policy, commit.first().copied(), Some(pr))?;
      eprintln!(
        "candidate {c}: {} of `{head}` for `{base}`, which is to be at {} when it is promoted; promoted, it merges #{pr}",
        &commit[..12],
        &expect[..12]
      );
      println!("{c}");
    }
    _ => return Err(wrong()),
  }
  Ok(())
}

fn team(args: &[String]) -> Result<()> {
  use newvcs::team;
  let given: Vec<&str> = args[1..].iter().map(String::as_str).collect();
  let wrong = || format!("{}\n{USAGE}", "nv team: not a form it takes");
  match given.as_slice() {
    ["policy", file] => {
      let bytes = std::fs::read(file).map_err(|e| format!("cannot read {file}: {e}"))?;
      // What is approved is what a checker can run: a file that does not parse is not a policy.
      newvcs::checks::parse(std::str::from_utf8(&bytes).map_err(|_| format!("{file} is not UTF-8"))?)?;
      println!("{}", team::policy_of(&bytes));
    }
    ["rule", url, name, rule] => {
      team::rule(url, name, rule)?;
      match *rule {
        "promoted" => eprintln!("`{name}` is moved by promotion alone"),
        "comm" => eprintln!("`{name}` holds issues and pull requests: `nv issue` and `nv pr` write them there"),
        _ => eprintln!("`{name}` takes pushes again"),
      }
    }
    [verb @ ("approve" | "retire"), url, policy] => {
      team::approve(url, policy, *verb == "approve")?;
      match *verb {
        "approve" => eprintln!("the policy {} is approved", &policy[..12.min(policy.len())]),
        _ => eprintln!("the policy {} is approved no more: every candidate pinned under it is stale", &policy[..12.min(policy.len())]),
      }
    }
    ["pin", url, target, from, policy, commit @ ..] if commit.len() <= 1 => {
      let (n, commit, expect) = team::pin(url, target, from, policy, commit.first().copied(), None)?;
      eprintln!("candidate {n}: {} of `{from}` for `{target}`, which is to be at {} when it is promoted", &commit[..12], &expect[..12]);
      println!("{n}");
    }
    ["check", url, n] => {
      let checked = team::check(url, n)?;
      for (name, outcome, took) in &checked.results {
        println!("{name}: {} in {:.1} s", outcome.word(), took.as_secs_f64());
      }
      let said = if checked.passed { "passed" } else { "failed" };
      println!("candidate {n} {said}: recorded as attempt {}", checked.attempt);
      if !checked.passed {
        exit(1);
      }
    }
    ["promote", url, n] => {
      let receipt = team::promote(url, n)?;
      let s = |name: &str| receipt[name].as_str().unwrap_or_default().to_string();
      println!(
        "candidate {n} promoted: `{}` is at {} (it was at {}), event {}",
        s("ref"),
        s("to"),
        s("from"),
        receipt["event"].as_u64().unwrap_or_default()
      );
    }
    ["say", url, to, text, about @ ..] if about.len() <= 1 => {
      let event = team::say(url, to, about.first().copied(), text)?;
      eprintln!("said to `{to}`, as event {event}");
    }
    ["events", url, after @ ..] if after.len() <= 1 => {
      let mut after: u64 = match after.first() {
        Some(n) => n.parse().map_err(|_| format!("`{n}` is not the number of an event"))?,
        None => 0,
      };
      loop {
        let (events, more) = team::events(url, after)?;
        for event in &events {
          println!("{}", team::line(event));
        }
        match events.last().and_then(|e| e["seq"].as_u64()) {
          Some(last) if more => after = last,
          _ => break,
        }
      }
    }
    ["scope", url, name, minutes, paths @ ..] if !paths.is_empty() => {
      let minutes: u64 = minutes
        .parse()
        .ok()
        .filter(|m| (1..=team::SCOPE_MINUTES_MAX).contains(m))
        .ok_or_else(|| format!("`{minutes}` is not a number of minutes from 1 to {}", team::SCOPE_MINUTES_MAX))?;
      let until = team::scope(url, name, minutes, paths)?;
      eprintln!(
        "{} declared in `{name}` for {minutes} minutes after your last push or declaration (until {until} now)",
        counted(paths.len(), "path")
      );
    }
    ["release", url, name] => {
      team::release(url, name)?;
      eprintln!("what you declared in `{name}` is let go");
    }
    ["scopes", url, name] => {
      for (by, path, until) in team::scopes(url, name)? {
        println!("{by}\t{path}\tuntil {until}");
      }
    }
    ["provenance", url, commit] => {
      // A Git id, whole or its start, is the one the workspace this is run from knows by it: that
      // is the id `nv push` and `nv git log` print (sixty-fifth round).
      let is_hex = !commit.is_empty() && commit.bytes().all(|b| b.is_ascii_hexdigit());
      let commit = if is_hex && commit.len() != 64 && commit.len() >= 4 {
        let root = workspace::top_of(Path::new(".")).ok_or_else(|| {
          format!("`{commit}` is not an nv id: a Git id is looked up in the workspace this is run from, and this is run from none")
        })?;
        let ws = Workspace::open(&root)?;
        let mut store = Store::open(&ws.store)?;
        let lower = commit.to_ascii_lowercase();
        let found = match newvcs::unhex(&lower).filter(|_| lower.len() == 40) {
          Some(oid) => <[u8; 20]>::try_from(oid.as_slice()).ok().and_then(|oid| store.of_git(&oid)).into_iter().collect(),
          None => store.of_git_beginning(&lower),
        };
        match found.as_slice() {
          [id] => hex(id),
          [] => return Err(format!("no commit this workspace knows has the Git id `{commit}`")),
          _ => return Err(format!("more than one commit this workspace knows has a Git id beginning `{commit}`")),
        }
      } else {
        commit.to_string()
      };
      let commit = commit.as_str();
      let found = team::provenance(url, commit)?;
      let s = |name: &str| found[name].as_str().unwrap_or_default().to_string();
      println!(
        "submitted {}\nlanded    {}\non `{}` at position {}, pushed by {}",
        s("submitted"),
        s("landed"),
        s("ref"),
        found["seq"],
        s("by")
      );
      // Sent to more than one ref, it landed on each: the others are said too.
      for other in found["landings"].as_array().into_iter().flatten().filter(|l| l["landed"].as_str() != Some(&s("landed"))) {
        let o = |name: &str| other[name].as_str().unwrap_or_default().to_string();
        println!("also on `{}` as {} at position {}, pushed by {}", o("ref"), o("landed"), other["seq"], o("by"));
      }
      // Only the first of them are listed (sixty-seventh round: every one was, 2.23 MB for 6,000).
      let more = |count: &str, listed: &str| {
        found[count].as_u64().unwrap_or(0).saturating_sub(found[listed].as_array().map_or(0, |l| l.len() as u64))
      };
      if more("landingsCount", "landings") > 0 {
        println!("and on {} more refs", more("landingsCount", "landings"));
      }
      // Itself sent on by a writer that had synced it, it landed again as another.
      for next in found["sent"].as_array().into_iter().flatten() {
        let o = |name: &str| next[name].as_str().unwrap_or_default().to_string();
        println!("sent on to `{}`, landed as {} at position {}, pushed by {}", o("ref"), o("landed"), next["seq"], o("by"));
      }
      if more("sentCount", "sent") > 0 {
        println!("and sent on to {} more", more("sentCount", "sent"));
      }
      if found["signed"].as_bool() == Some(true) {
        println!("its signature was made over the commit as it was submitted:\n{}", s("commit"));
      }
    }
    ["follow", dir, label @ ..] if label.len() <= 1 => {
      let root = workspace::top_of(Path::new(dir)).ok_or("not in a workspace")?;
      let _held = workspace::lock(&root)?;
      let ws = Workspace::open(&root)?;
      let url = ws.remote.clone().ok_or("the workspace follows no ref of a server: `nv remote` first")?;
      let (told, up_to) = team::forward(&root, &url, label.first().copied())?;
      eprintln!("{} taken into the inbox, up to event {up_to}", counted(told, "event"));
    }
    _ => return Err(wrong()),
  }
  Ok(())
}

/// End with a code of its own, where nothing else is coming: a signal that has come ends the
/// process by itself first (a review of mizchi/newvcs#44: a checkpoint whose conditions failed
/// could end with 1 while a stop by a signal was under way).
fn exit(code: i32) -> ! {
  newvcs::limits::yield_to_a_signal();
  // What `main` does on its way out, a command that ends here does too (seventy-third round: a
  // sync that left files with both versions left its empty directory under `.nv/writing`).
  workspace::writing_finished();
  std::process::exit(code)
}

fn write_bodies(store: &mut Store, ws: &mut Workspace, hook: &newvcs::checks::Hook, ids: &[newvcs::Id]) -> Result<Vec<newvcs::Id>> {
  let mut again = Vec::new();
  let mut parent = match ids.first() {
    Some(first) => newvcs::commit::Commit::parents_of(store, first)?.first().copied(),
    None => return Ok(Vec::new()),
  };
  for id in ids {
    let commit = newvcs::commit::Commit::load(store, id)?;
    let said = String::from_utf8_lossy(&commit.rest).into_owned();
    let (head, message) = said.split_once("\n\n").unwrap_or((said.as_str(), ""));
    // The summary line is the note; what follows it is written afresh each time, so that a
    // publish run again (after a clash) does not give a commit its body twice.
    let subject = message.lines().next().unwrap_or_default().to_string();
    let change = newvcs::checks::change_between(store, parent, id)?;
    let message = match newvcs::checks::write_body(&ws.root, hook, id, &subject, &change) {
      Ok(body) => format!("{subject}\n\n{body}"),
      Err(why) => {
        eprintln!("nv: \"{subject}\" goes without a body: {why}");
        message.trim_end().to_string()
      }
    };
    again.push((*id, format!("{head}\n\n{message}\n").into_bytes()));
    parent = Some(*id);
  }
  workspace::rebuild(store, ws, &again, AUTHOR)
}

/// A commit's short Git id, and the conditions its files passed.
fn described(store: &mut Store, root: &Path, id: &newvcs::Id) -> Result<(String, Vec<String>)> {
  let git = newvcs::git::git_id_of(store, id).map(|oid| hex(&oid)[..7].to_string()).unwrap_or_else(|_| "-".repeat(7));
  let passed = match newvcs::commit::root_of(store, id)? {
    Some(tree) => newvcs::checks::passed_on_tree(root, &tree),
    None => Vec::new(),
  };
  Ok((git, passed))
}

/// A commit not pushed, by its number in `nv pending` or the start of its id.
fn commit_named(store: &mut Store, ws: &Workspace, name: &str) -> Result<newvcs::Id> {
  let chain = workspace::pending(store, ws)?;
  if let Ok(n) = name.parse::<usize>()
    && name.len() < 6
  {
    return chain
      .get(n.wrapping_sub(1))
      .map(|(id, _)| *id)
      .ok_or_else(|| format!("there is no commit {n} not pushed: `nv pending` lists them"));
  }
  let wanted = name.to_ascii_lowercase();
  let mut found: Vec<&newvcs::Id> = chain.iter().map(|(id, _)| id).filter(|id| hex(*id).starts_with(&wanted)).collect();
  // Or by its Git id, as `nv git log` and `nv pending` show it.
  for (id, _) in &chain {
    if newvcs::git::git_id_of(store, id).is_ok_and(|oid| hex(&oid).starts_with(&wanted)) && !found.contains(&id) {
      found.push(id);
    }
  }
  match found[..] {
    [one] if name.len() >= 6 => Ok(*one),
    [] => Err(format!("`{name}` is not a commit here that is not pushed: `nv pending` lists them")),
    _ => Err(format!("`{name}` names more than one commit, or is too short: give six characters or more")),
  }
}

fn signature(ws: &Workspace, role: &str) -> Result<String> {
  workspace::signature(ws, role)
}

/// A path for a line of output: as it is, or, where it holds a newline, a quote or bytes
/// that are not text, in double quotes with escapes, as Git prints such a path.
fn shown(path: &[u8]) -> String {
  String::from_utf8_lossy(&newvcs::gitcli::quoted(path, false)).into_owned()
}

/// Say, of a workspace that is a view of part of the tree, what was written outside that part.
fn warn_outside(ws: &Workspace) {
  let outside = workspace::outside_view(ws);
  if !outside.is_empty() {
    eprintln!(
      "nv: outside this workspace's view, and so not recorded: {}\nnv: the view is {}; a workspace of those paths, or of everything, would record them",
      outside.join(", "),
      ws.prefixes.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>().join(", ")
    );
  }
}

fn outside_the_safe_range(args: &[String]) -> Result<()> {
  let given = |i: usize| args.get(i).map(String::as_str);
  let view = |from: usize| args.iter().skip(from).any(|a| !a.starts_with("--"));
  match given(0) {
    Some("link") => newvcs::safe::refuse("`nv link`"),
    Some("take") => newvcs::safe::refuse("`nv take`"),
    Some("unlink") => newvcs::safe::refuse("`nv unlink`"),
    Some("links") if args.iter().any(|a| a == "--update") => newvcs::safe::refuse("`nv links --update`"),
    Some("clone") if view(4) => newvcs::safe::refuse("a clone of some directories of the tree (a view)"),
    Some("checkout") if view(4) => newvcs::safe::refuse("a checkout of some directories of the tree (a view)"),
    Some(command @ ("commit" | "sync" | "push" | "publish" | "rebuild" | "restore")) => {
      let Some(dir) = given(1) else { return Ok(()) };
      if newvcs::safe::on()? && Workspace::open(Path::new(dir)).is_ok_and(|ws| !ws.prefixes.is_empty()) {
        return newvcs::safe::refuse(&format!("`nv {command}` in a workspace of some directories of the tree (a view)"));
      }
      // Going back where line endings are converted, or were when something was recorded: the
      // forty-fourth to forty-sixth rounds found states that gave back other line endings than
      // the disk had.
      if command == "restore" && newvcs::safe::on()? {
        let once = Workspace::open(Path::new(dir)).is_ok_and(|ws| ws.root.join(".nv").join(newvcs::eol::CONVERTED_ONCE).exists());
        if once || newvcs::eol::converted_somewhere(Path::new(dir), true) {
          return newvcs::safe::refuse(
            "`nv restore` where line endings are converted, or were when something was recorded (`core.autocrlf`, or a `text`, `eol`, `crlf`, `working-tree-encoding` or `filter` rule in any attributes file)",
          );
        }
      }
      Ok(())
    }
    // Commits not pushed would be the fork's and the parent's both, and either could make them
    // again: the forty-fourth round lost a removal that way.
    Some("fork") => {
      let Some(dir) = given(1) else { return Ok(()) };
      if !newvcs::safe::on()? {
        return Ok(());
      }
      let Ok(ws) = Workspace::open(Path::new(dir)) else { return Ok(()) };
      fork_outside_the_safe_range(&ws)
    }
    _ => Ok(()),
  }
}

/// A fork of this workspace, as it is, is outside the safe range: asked before the fork, and
/// again once the fork holds the workspace (sixty-second round: a commit made in between went
/// with the fork).
fn fork_outside_the_safe_range(ws: &Workspace) -> Result<()> {
  {
    {
      // Beside Git, a commit Git made that nv has not taken in is one not pushed all the same, and
      // nothing has counted it yet (fifty-ninth round: a fork right after `git commit` went ahead).
      if newvcs::colocated::shared(&ws.root) && newvcs::colocated::moved_said(ws, "").is_some() {
        return newvcs::safe::refuse(
          "a fork of a workspace whose Git has moved since nv last looked: what it moved to may be commits not pushed (`nv reconcile <dir>` takes the move in, and the fork is then counted as any other)",
        );
      }
      // A push not heard back from may have landed: forked, its commits are the work of both, and
      // the fork sends them again as its own (sixty-third round: the fork's push said it had pushed
      // the parent's commit, and the fork's later reset below it took the parent's line off the ref).
      // A merge stopped for a person, `nv git`'s or Git's, is bringing in commits that may be
      // ones not pushed: settled in the fork, they are the fork's to push (sixty-third round: the
      // fork settled the parent's stopped merge of its branch and pushed the parent's commit).
      if (ws.root.join(".nv").join("git-merge").exists() && !ws.index_ahead()) || newvcs::colocated::bringing_in(&ws.root).is_some() {
        return newvcs::safe::refuse(
          "a fork of a workspace in the middle of a merge: what it brings in may be commits not pushed (finish or abort it, push, then fork)",
        );
      }
      if workspace::unheard_push(ws).is_some() {
        return newvcs::safe::refuse(
          "a fork of a workspace whose last push was not heard back from: it may have landed, and the fork would send it again as its own (`nv push <dir>` sends it again and hears back; then fork)",
        );
      }
      let mut store = Store::open(&ws.store)?;
      let pending = workspace::pending(&mut store, ws)?.len();
      if pending > 0 {
        return newvcs::safe::refuse(&format!(
          "a fork of a workspace with {} not pushed (push them first, then fork)",
          counted(pending, "commit")
        ));
      }
      Ok(())
    }
  }
}

fn run(args: &[String]) -> Result<()> {
  let arg = |i: usize| args.get(i).map(String::as_str).ok_or_else(|| USAGE.to_string());
  let started = *STARTED.get_or_init(Instant::now);
  let ms = |t: Instant| t.elapsed().as_secs_f64() * 1e3;
  // `--recorded` after the arguments: the writer reported every write, so the tree need not be walked.
  // `--tracked`: only the files already known, as `git commit -a` looks; what is new is not found.
  let look = |at: usize| {
    let given = |option: &str| args.iter().skip(at.min(2)).any(|a| a == option);
    if given("--recorded") {
      Look::Recorded
    } else if given("--tracked") {
      Look::Tracked
    } else {
      Look::Everywhere
    }
  };
  outside_the_safe_range(args)?;
  match arg(0)? {
    "import" => {
      let mut store = Store::create(Path::new(arg(2)?))?;
      let limit = args.get(4).and_then(|n| n.parse().ok());
      let rev = args.get(3).map_or("HEAD", String::as_str);
      let done = git::import(&mut store, Path::new(arg(1)?), rev, limit)?;
      // What was imported can be asked for by the name it was asked for by: `nv checkout <store> HEAD <dir>`.
      let mut checkout_as = None;
      let plain = rev.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b)) && !rev.contains("..") && !rev.starts_with('/');
      if limit.is_none() && plain {
        let tip = git::git(Path::new(arg(1)?)).args(["rev-parse", "--verify", "-q", &format!("{rev}^{{commit}}")]).output().ok();
        let tip = tip.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()).and_then(|oid| store.resolve(&oid));
        if let Some(tip) = tip {
          store.set_ref(rev, tip)?;
          // And by the branch HEAD is on, as `git log` and the user call it (dogfooding: `nv
          // checkout <store> main` was "unknown revision" after an import of `main`).
          let branch = git::git(Path::new(arg(1)?)).args(["symbolic-ref", "-q", "--short", "HEAD"]).output().ok();
          let branch = branch.map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string()).filter(|name| {
            rev == "HEAD"
              && !name.is_empty()
              && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
              && !name.contains("..")
          });
          if let Some(branch) = branch {
            store.set_ref(&branch, tip)?;
          }
          checkout_as = Some(rev.to_string());
        }
      }
      println!(
        "imported {} commits and {} blobs ({} commits were already there) in {:.0} ms",
        done.commits,
        done.blobs,
        done.already,
        ms(started)
      );
      print_stats(&store);
      println!("git ids reproduced: {} of {}", done.commits - done.mismatches.len(), done.commits);
      for m in done.mismatches.iter().take(10) {
        println!("  MISMATCH {m}");
      }
      if !done.mismatches.is_empty() {
        return Err(format!("{} commits did not map back to their git ids", done.mismatches.len()));
      }
      if let Some(rev) = checkout_as {
        println!("a workspace of it: nv checkout {} {rev} <dir>", arg(2)?);
      }
    }
    "mirror" => {
      let done = newvcs::mirror::mirror(Path::new(arg(1)?), Path::new(arg(2)?))?;
      println!(
        "copied {} bytes of the segment, {} of Git ids and roots, and {} refs to {}, which now has {} bytes of the segment ({:.1} ms)",
        done.bytes,
        done.map_bytes,
        done.refs,
        arg(2)?,
        done.segment,
        started.elapsed().as_secs_f64() * 1000.0
      );
    }
    "recover" => {
      let done = newvcs::mirror::recover(Path::new(arg(1)?), Path::new(arg(2)?))?;
      println!(
        "recovered {} objects, {} Git ids, {} roots{} ({:.1} ms)",
        done.objects,
        done.git_ids,
        done.roots,
        if done.refs.is_empty() { String::new() } else { format!(", and the refs {}", done.refs.join(", ")) },
        started.elapsed().as_secs_f64() * 1000.0
      );
      if !done.damaged.is_empty() {
        return Err(format!("these objects of the copy are damaged and were not put back: {}", done.damaged.join(", ")));
      }
    }
    "verify" => {
      let mut store = Store::open(Path::new(arg(1)?))?;
      // First that every object is what its name says and that the segment ends where a record does.
      let (objects, damaged) = store.check()?;
      if !damaged.is_empty() {
        return Err(format!("{} of {objects} objects are damaged, or the store is cut short:\n{}", damaged.len(), damaged.join("\n")));
      }
      // Then the ready copies a checkout clones without reading.
      let copies = workspace::check_copies(&mut store)?;
      if !copies.is_empty() {
        return Err(format!(
          "{}\nThe store itself is whole; a workspace made from one of these copies may hold the same bytes.",
          copies.join("\n")
        ));
      }
      let (checked, wrong) = git::verify(&mut store)?;
      println!("{checked} commits recomputed from the store in {:.0} ms, {} with a different git id", ms(started), wrong.len());
      if !wrong.is_empty() {
        return Err(format!("first mismatch: {}", wrong[0]));
      }
    }
    "checkout" => {
      // The directories of a view are held to what a tree may have before anything is made, as
      // a clone's are (forty-third round: `./a`, `../x`, `.nv` made an empty workspace).
      let prefixes = view_of(&args[4.min(args.len())..])?;
      let mut store = Store::open(Path::new(arg(1)?))?;
      // A name that is not a ref is a tag's, then a branch's, as Git looks (the thirty-second
      // round's practicality evaluation: `main` of a workspace's store, whose ref is `heads/main`,
      // was refused).
      // Named in full too (`refs/tags/v1`), and an annotated tag is the commit it names (thirty-third
      // round: "a commit object is cut short").
      let named = arg(2)?;
      let short = named.strip_prefix("refs/").unwrap_or(named);
      let found = store
        .resolve(named)
        .or_else(|| store.read_ref(short))
        .or_else(|| store.read_ref(&format!("tags/{short}")))
        .or_else(|| store.read_ref(&format!("heads/{short}")))
        .or_else(|| {
          let oid = newvcs::unhex(named).and_then(|b| <[u8; 20]>::try_from(b).ok())?;
          newvcs::git::by_git_id(&mut store, &oid)
        })
        .ok_or_else(|| unknown_revision(&store, &args[2]))?;
      let commit = newvcs::git::peel(&mut store, found)?;
      let done = workspace::checkout(&mut store, commit, Path::new(arg(3)?), prefixes)?;
      // Checked out by a branch's name, not by `HEAD` or an id: `nv remote` puts it on that branch
      // where the store has none of the ref's yet (DA3), and leaves one checked out otherwise as it is.
      let named = arg(2)?;
      if named != "HEAD" && store.read_ref(named).or_else(|| store.read_ref(&format!("heads/{named}"))).is_some() {
        newvcs::write_whole(&Path::new(arg(3)?).join(".nv").join("checked-out-as"), format!("{named}\n"))?;
      }
      println!(
        "{} files, {:.1} MB, {} blobs read from the store, in {:.0} ms",
        done.files,
        done.bytes as f64 / 1e6,
        done.materialised,
        ms(started)
      );
      if let Some(there) = done.finished {
        println!("finished a checkout that was stopped there: {there} of them were there, as the commit has them");
      }
    }
    "status" => {
      let mut ws = Workspace::open(Path::new(arg(1)?))?;
      // Snapshots a look in Git's terms set aside are what status lists against, as ever.
      // `unfold` also takes back a workspace a machine that went down left naming a snapshot the
      // store lost, before anything is listed against it: only where a snapshot is named, so that
      // a workspace at its commit opens no store to be listed. And where the index is of another
      // boot or the workspace's file was taken from its copy: the index may be ahead of the head.
      if ws.root.join(".nv").join("folded").exists()
        || ws.head != ws.base
        || ws.fell_back
        || newvcs::index::Index::of_another_boot(&ws.root.join(".nv"))
      {
        let mut store = Store::open(&ws.store)?;
        workspace::unfold(&mut store, &mut ws)?;
      }
      let unrecorded = args.iter().any(|a| a == "--unrecorded");
      let (found, looked) = workspace::status(&ws, Look::Everywhere)?;
      let blob = |(mode, bytes): &workspace::Content| newvcs::manifest::Entry {
        mode: *mode,
        id: newvcs::store::object_id(newvcs::store::Kind::Blob, bytes),
      };
      // Each path that differs: what it is now, and what it is compared with. By default that is
      // the last commit, so what snapshots recorded and the walk found since are put together; the
      // snapshots are a diff of two trees, which costs what they changed, not the tree's size.
      type Listed = (Option<newvcs::manifest::Entry>, Option<newvcs::manifest::Entry>, bool);
      let mut listed: std::collections::BTreeMap<Vec<u8>, Listed> = std::collections::BTreeMap::new();
      // What a snapshot added that Git does not track and the rules now leave out: not listed, as
      // the next snapshot lets go of it (`workspace::left_out_untracked`).
      let untracked: std::collections::HashSet<Vec<u8>> = if ws.head != ws.base && workspace::rules_may_have_moved(&ws, &found) {
        let mut store = Store::open(&ws.store)?;
        workspace::left_out_untracked(&mut store, &ws)?.into_iter().map(|(path, _)| path).collect()
      } else {
        Default::default()
      };
      let mut found: Vec<workspace::Difference> = found.into_iter().filter(|(path, _, _)| !untracked.contains(path)).collect();
      // A file Git tracks all along, written again where the rules leave it out: the next snapshot
      // takes it in, and the commit publishes it (eighty-fifth round: said removed).
      if ws.head != ws.base {
        let mut store = Store::open(&ws.store)?;
        let back = workspace::tracked_though_left_out(&mut store, &ws, &found)?;
        found.extend(back);
      }
      if !unrecorded && ws.head != ws.base {
        let mut store = Store::open(&ws.store)?;
        let mut root = |id: Option<newvcs::Id>| id.map_or(Ok(None), |id| newvcs::commit::root_of(&mut store, &id));
        let (from, to) = (root(ws.base)?, root(ws.head)?);
        for (path, now) in newvcs::manifest::diff(&mut store, from, to)?.into_iter().filter(|(path, _)| !untracked.contains(path)) {
          let was = match from {
            Some(tree) => newvcs::manifest::lookup(&mut store, tree, &path)?.filter(|e| !e.is_dir()),
            None => None,
          };
          listed.insert(path, (now, was, true));
        }
      }
      for (path, new, old) in found {
        let now = new.as_ref().map(blob);
        // Where no snapshot changed the path, the last commit has what the last snapshot has.
        listed.entry(path).and_modify(|(n, ..)| *n = now).or_insert((now, old, false));
      }
      // A file Git's index lets go of and Git's rules leave out is a removal `nv commit` publishes,
      // whatever nv recorded of it (thirty-first round: it was not listed). It is no write that
      // went unrecorded: Git's index changed, not a file (thirty-ninth round: with a watcher that
      // kept up, `--unrecorded` listed it).
      let dropped = if unrecorded { Vec::new() } else { newvcs::colocated::dropped_in_git(&ws)? };
      if !dropped.is_empty() {
        let mut store = Store::open(&ws.store)?;
        let base = ws.base.map_or(Ok(None), |base| newvcs::commit::root_of(&mut store, &base))?;
        for path in dropped {
          let was = match base {
            Some(tree) => newvcs::manifest::lookup(&mut store, tree, &path)?.filter(|e| !e.is_dir()),
            None => None,
          };
          if was.is_some() {
            listed.insert(path, (None, was, false));
          }
        }
      }
      // A file Git takes for what its commit has, though its bytes are not the commit's (a clean
      // filter): what a snapshot records of it is the file, and it is nothing to publish.
      let same = if listed.is_empty() && ws.head == ws.base {
        newvcs::colocated::SameToGit::default()
      } else {
        newvcs::colocated::SameToGit::of(&ws.root)
      };
      // How many of those listed a snapshot has: they wait only to be published.
      let mut recorded = 0;
      for (path, (now, was, in_snapshot)) in listed {
        if now == was || (!same.is_empty() && same.same(&path, now, was)) {
          continue;
        }
        recorded += usize::from(in_snapshot);
        let mark = match (now.is_some(), was.is_some()) {
          (true, true) => 'M',
          (true, false) => 'A',
          _ => 'D',
        };
        println!("{mark} {}", shown(&path));
      }
      eprintln!("looked at {} files, read {}, in {:.1} ms", looked.stats, looked.reads, ms(started));
      warn_outside(&ws);
      // A command cut short while writing files leaves them half one state and half another, and
      // nothing records until it is finished: said here too, or status is the one command that
      // shows the half-written files as edits and does not say why (sixteenth round).
      if let Err(why) = workspace::interrupted(&ws) {
        eprintln!("nv: {why}");
      }
      // Other things a reader would want to know are said, not listed: looking changes nothing,
      // so none of them is acted on here.
      // A watcher meant to run and not running, or watching where the workspace was: writes go
      // unreported, and a command given `--recorded` looks at every file (seventeenth round).
      if newvcs::watch::unwatched(&ws.root) {
        eprintln!("nv: {}", newvcs::watch::status(&ws.root));
      }
      // A lock on Git's index, which a killed `nv commit` may have left: Git refuses to stage until
      // it is gone (thirty-second round: not said here). Said with Git's move where Git moved.
      if let Some(said) = newvcs::colocated::moved_said(&ws, "this is against") {
        eprintln!("nv: {said}");
      } else if let Some(lock) = newvcs::colocated::lock_said(&ws.root) {
        eprintln!("nv: {lock}");
      }
      if let Some(standing) = newvcs::colocated::standing(&ws) {
        eprintln!("nv: {}", newvcs::colocated::standing_short(&standing));
      }
      if !looked.left_to_git.is_empty() {
        eprintln!("nv: {}", newvcs::colocated::left_to_git_said(&looked.left_to_git));
      }
      if !looked.unnameable.is_empty() {
        eprintln!("nv: {}", newvcs::colocated::unnameable_said(&looked.unnameable));
      }
      if let Some(said) = newvcs::colocated::off_branch_said(&ws) {
        eprintln!("nv: {said}");
      }
      // What is recorded and waits only to be published is said, and what publishes it: of the
      // list, or, listing only what no snapshot has, besides it.
      if ws.head != ws.base {
        let unpublished = if unrecorded {
          let mut store = Store::open(&ws.store)?;
          let mut root = |id: Option<newvcs::Id>| id.map_or(Ok(None), |id| newvcs::commit::root_of(&mut store, &id));
          let (from, to) = (root(ws.base)?, root(ws.head)?);
          let changed: Vec<_> =
            newvcs::manifest::diff(&mut store, from, to)?.into_iter().filter(|(path, _)| !untracked.contains(path)).collect();
          changed.len() - newvcs::colocated::same_as_committed(&mut store, &ws, &changed)?.len()
        } else {
          recorded
        };
        if unpublished > 0 {
          // Where each state that passes is committed, that is what commits these, not a command.
          let each = newvcs::checks::load(&ws.root).ok().flatten().is_some_and(|c| c.commit_each && !c.checks.is_empty());
          let then = if each {
            "they are committed as the conditions pass on them (`nv pending <dir> --wait` says when)"
          } else {
            "`nv commit` publishes them"
          };
          if unrecorded {
            eprintln!("nv: {unpublished} paths are recorded and not yet published: `nv since <dir> base` lists them, {then}");
          } else {
            eprintln!("nv: {unpublished} of these are recorded in snapshots and not yet published: {then}");
          }
        }
      }
    }
    "record" => {
      let ws = Workspace::open(Path::new(arg(1)?))?;
      // Told from the directory that was given, which may be below the workspace's top.
      let whole = |dir: &Path| std::fs::canonicalize(dir).map_err(|e| e.to_string());
      let below = whole(Path::new(arg(1)?))?.strip_prefix(whole(&ws.root)?).map(Path::to_path_buf).unwrap_or_default();
      let paths: Vec<PathBuf> = args[2.min(args.len())..]
        .iter()
        .map(|path| if Path::new(path).is_absolute() { PathBuf::from(path) } else { below.join(path) })
        .collect();
      ws.record_all(&paths.iter().map(|path| path.as_os_str().as_encoded_bytes()).collect::<Vec<_>>())?;
    }
    "snapshot" => {
      let (mut ws, mut store) = opened_looking(arg(1)?)?;
      let look = look(2);
      newvcs::colocated::tracked_as_git_tracks(&ws, look)?;
      match workspace::snapshot(&mut store, &mut ws, AUTHOR, look)? {
        Some(id) => println!("{} in {:.1} ms", hex(&id), ms(started)),
        None => println!("nothing changed ({:.1} ms)", ms(started)),
      }
      warn_outside(&ws);
    }
    "commit" => {
      newvcs::colocated::refuse_another_index(Path::new(arg(1)?))?;
      let (mut ws, mut store) = opened(arg(1)?)?;
      warn_outside(&ws);
      // A merge `nv git merge` stopped is concluded by `nv git commit`, which gives the commit both
      // parents, or undone by `nv git merge --abort`, as beside Git, where Git concludes it
      // (forty-third round: the commit had one parent, and the next `nv git commit` concluded the
      // merge with nothing of the other side's files).
      if !newvcs::colocated::shared(&ws.root) && ws.root.join(".nv").join("git-merge").exists() && !ws.index_ahead() {
        return Err(
          "`nv git merge` stopped, and is not concluded: `nv git commit` concludes it, once its files are settled and added, or `nv git merge --abort` undoes it. Nothing was touched".into(),
        );
      }
      let unsettled = workspace::unsettled(&ws);
      if !unsettled.is_empty() {
        return Err(format!(
          "these still hold both versions between <<<<<<< and >>>>>>> markers, from the last sync: {}\nEdit them to what they should be, then commit.",
          unsettled.join(", ")
        ));
      }
      // The message given, or else the one drafted for the state this commit is of.
      let given = args.get(2).filter(|a| !["--recorded", "--tracked", "--no-checks"].contains(&a.as_str()));
      let config = newvcs::checks::load(&ws.root)?;
      // Given one while commits of this workspace's own wait on the settling with nothing in them,
      // the settling made a commit of its own would leave them so: refused, before anything.
      if given.is_some() && !newvcs::colocated::shared(&ws.root) {
        // A sync cut short is finished first, and said first: what is left to settle is known
        // once it is (seventy-eighth round: sent to `nv commit <dir>`, which sent it to the sync).
        workspace::interrupted(&ws)?;
        let waiting = workspace::waiting_on_settling(&mut store, &ws)?;
        if !waiting.is_empty() {
          return Err(format!(
            "these commits made here hold nothing until the files the last sync held out of them are settled: {}. Given a message, the settling would be a commit of its own and they would stay empty; run `nv commit <dir>` with no message, which gives each of them its version",
            waiting.join("; ")
          ));
        }
      }
      // Given none, the settling of what a sync held out of a commit of this workspace's own
      // completes that commit, under its message.
      if given.is_none() && !newvcs::colocated::shared(&ws.root) && workspace::settles_into(&ws.root).is_some() {
        let (what, below) = match workspace::settles_into(&ws.root).map(|id| newvcs::commit::Commit::load(&mut store, &id)) {
          Some(Ok(commit)) => {
            let said = String::from_utf8_lossy(&commit.rest).into_owned();
            (
              said.split_once("\n\n").map_or("", |(_, m)| m).trim().lines().next().unwrap_or_default().to_string(),
              commit.parents.first().copied(),
            )
          }
          _ => (String::new(), None),
        };
        let (on, into) = (ws.base, workspace::settles_into(&ws.root));
        let waiting = workspace::pending(&mut store, &ws)?.len();
        if let Some((id, besides)) = workspace::complete_settling(&mut store, &mut ws, AUTHOR, look(3), None, GATED.get().is_some())? {
          if Some(id) == on && Some(id) != into {
            println!("nothing to commit: what the sync held out of {what} was committed apart, as {}", &hex(&id)[..12]);
            return Ok(());
          }
          if Some(id) == on {
            // Settled as the commit already has them: nothing was made (twenty-fourth round: this
            // said the files "were committed apart, as" the commit's own id).
            println!("nothing to commit: settled, the files the sync held out of {what} are as it has them, and it stands as it is");
            if !besides.is_empty() {
              println!("{} stay as they are, changes not committed: `nv commit <dir> <message>` commits them", besides.join(", "));
            }
            return Ok(());
          }
          // Everything on disk is in it: what `nv git add` had set apart is spent (second pass).
          if besides.is_empty() {
            let _ = std::fs::remove_file(ws.root.join(".nv").join("git-staged"));
          } else {
            // What was staged went into the commit, but for the paths left out of it (PR 46's review).
            let spent: Vec<Vec<u8>> = workspace::staged_paths(&ws.root)
              .into_iter()
              .filter(|path| !besides.iter().any(|b| b.as_bytes() == path.as_slice()))
              .collect();
            workspace::unstage(&ws.root, &spent)?;
            println!("{} stay as they are, changes not committed: `nv commit <dir> <message>` commits them", besides.join(", "));
          }
          if Some(id) == below {
            println!(
              "{} in {:.0} ms: the settling left {what} with nothing in it, so it is dropped, and what came after it is on top",
              hex(&id),
              ms(started)
            );
          } else {
            // A commit whose own version of the files did not merge clean is one with the one after
            // it, under the lines of both: said, where it was promised its own (twenty-seventh round).
            let left = workspace::pending(&mut store, &ws)?;
            let joined = waiting.saturating_sub(left.len());
            let how = if joined > 0 {
              let subject = left
                .iter()
                .find(|(_, c)| {
                  String::from_utf8_lossy(&c.rest)
                    .split_once("\n\n")
                    .is_some_and(|(_, m)| m.lines().next().unwrap_or_default().contains("; "))
                })
                .map(|(_, c)| {
                  let said = String::from_utf8_lossy(&c.rest).into_owned();
                  said.split_once("\n\n").map_or("", |(_, m)| m).lines().next().unwrap_or_default().to_string()
                })
                .unwrap_or_default();
              format!(
                ", joined with {} before it, whose own version of the files did not merge clean (\"{subject}\")",
                if joined == 1 { "the commit".to_string() } else { format!("the {joined} commits") }
              )
            } else {
              String::new()
            };
            println!(
              "{} in {:.0} ms: the settling completes {what}, under its message{how}, and what came after it is on top",
              hex(&id),
              ms(started)
            );
          }
          return Ok(());
        }
      }
      // Beside Git, the settling of what a sync held out of a commit of this workspace's own is a
      // commit of Git's: the commit Git is on, amended. Said, where asking for a message would send
      // the settling into a commit of its own and leave that one empty (dogfooding).
      if given.is_none()
        && newvcs::colocated::shared(&ws.root)
        && config.as_ref().is_none_or(|c| c.message.is_none())
        && let Some((short, paths)) = workspace::incomplete(&mut store, &ws)?
      {
        if let Some(said) = newvcs::remote::nothing_to_settle(&mut store, &ws)? {
          return Err(said);
        }
        let names = paths.iter().map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>().join(" ");
        let commit = newvcs::commit::Commit::load(&mut store, &short)?;
        let said = String::from_utf8_lossy(&commit.rest).into_owned();
        let subject = said.split_once("\n\n").map_or("", |(_, m)| m).trim().lines().next().unwrap_or_default().to_string();
        return Err(if ws.base == Some(short) {
          format!(
            "beside Git, settling is Git's to commit: `git add {names}` and `{}` complete the commit of yours Git is on ({subject}), under its message; `nv commit <dir> <message>` would make the settling a commit of its own. Nothing was touched.",
            workspace::git_settling_commit(&ws, true)
          )
        } else {
          format!(
            "beside Git, settling is Git's to commit: `git add {names}` and `{}`. The commit of yours they were held out of ({subject}) is not the one Git is on, and keeps what else it changed. Nothing was touched.",
            workspace::git_settling_commit(&ws, false)
          )
        });
      }
      // Refused before anything is recorded: a refused command changes nothing. What was cut
      // short is said first: a message would not get the commit past it (seventy-second round).
      if given.is_none() && config.as_ref().is_none_or(|c| c.message.is_none()) {
        workspace::interrupted(&ws)?;
        return Err("a commit needs a message: give one, or declare a [message] hook in nv.toml to draft one".into());
      }
      let message = if given.is_some() && GATED.get().is_none() {
        given.cloned().unwrap_or_default()
      } else {
        workspace::snapshot(&mut store, &mut ws, AUTHOR, look(3))?;
        // The files, not the state's id: the runner behind writes may have committed the state
        // the conditions passed on, which moves the head and leaves the files as they were.
        if let (Some(passed), Some(now)) = (GATED.get(), ws.head)
          && *passed != now
          && newvcs::commit::root_of(&mut store, passed)? != newvcs::commit::root_of(&mut store, &now)?
        {
          return Err("the files changed after the conditions passed on them: run `nv commit` again".into());
        }
        match given {
          Some(given) => given.clone(),
          None => {
            let state = ws.head.ok_or("nothing to commit")?;
            let hook = config.as_ref().and_then(|c| c.message.as_ref());
            newvcs::checks::draft(&ws.root, &state)
              .or_else(|| hook.and_then(|hook| newvcs::checks::write_draft(&ws.root, hook, &state).ok()))
              .ok_or("a commit needs a message: give one, or declare a [message] hook in nv.toml to draft one")?
          }
        }
      };
      let message = message.as_str();
      if message.trim().is_empty() {
        return Err("a commit needs a message that says something".into());
      }
      // A file holding both versions between a sync's markers is not published: refused by the
      // commit once it has recorded what is on disk, from what it recorded.
      // Beside a Git repository it is Git that makes the commit, by its own rules.
      if newvcs::colocated::shared(&ws.root) {
        match newvcs::colocated::commit(&mut store, &mut ws, AUTHOR, message, look(3))? {
          Some(oid) => println!("{oid} in {:.0} ms", ms(started)),
          None => println!("nothing to commit"),
        }
        return Ok(());
      }
      // The committer is the author unless the environment or the configuration names another, as with Git.
      let author = signature(&ws, "AUTHOR")?;
      let committer = signature(&ws, "COMMITTER")?;
      let rest = format!("author {author}\ncommitter {committer}\n\n{}\n", message.trim_end()).into_bytes();
      let based = ws.base;
      // What `nv git` staged and neither the files nor what is recorded have is kept as a state
      // before the commit spends the staging, and said (eighty-eighth round: a version staged and
      // then edited on disk was let go by the commit of the files, unsaid).
      let kept_staged = workspace::keep_staged(&mut store, &ws, AUTHOR)?;
      match workspace::commit_saying(&mut store, &mut ws, AUTHOR, rest, look(3))? {
        Some(id) => {
          workspace::take_branch_along(&mut store, &ws, based)?;
          // Everything recorded is in the commit: what `nv git add` had set apart for one is spent.
          let _ = std::fs::remove_file(ws.root.join(".nv").join("git-staged"));
          newvcs::colocated::published(&mut store, &ws)?;
          println!("{} in {:.0} ms", hex(&id), ms(started));
          if let Some(kept) = kept_staged {
            println!(
              "what `nv git` had staged and the files no longer have is let go, and kept as {} (not published): `nv checkout {} {} <new-dir>` writes it out",
              hex(&kept),
              ws.store.display(),
              hex(&kept)
            );
          }
        }
        // Committed already, by the runner behind writes (`[commit] each`): say so, and how to
        // give that commit the message this one was given.
        // Committed already, by the runner behind writes (`[commit] each`), under its provisional
        // message: that commit is given this one.
        None if based.is_some_and(|b| newvcs::checks::committed_by_runner(&ws.root, &b)) => {
          let root = ws.root.clone();
          match newvcs::checks::rename_provisional(&root, &mut store, &mut ws, message, AUTHOR)? {
            Some(id) => println!(
              "{} in {:.0} ms (the commit the conditions' runner had made of these files, given this message)",
              hex(&id),
              ms(started)
            ),
            None => println!(
              "nothing to commit: these files were committed already, as {}, behind the writes (`[commit] each`); `nv rebuild <dir> <n> <message>` gives that commit this message",
              &hex(&based.unwrap_or_default())[..12]
            ),
          }
        }
        // Nothing to commit and a stop still to go on from: said with 0, the stop stayed and the
        // push after it was refused (sixteenth round).
        None if workspace::incomplete(&mut store, &ws)?.is_some() => {
          return Err(
            "nothing to commit under this message: the files the last sync held out of a commit of this workspace's are settled, and what is left is to complete that commit. `nv commit <dir>` with no message completes it, under its own message; `nv restore <dir> before-sync` undoes the sync".into(),
          );
        }
        // The files are what the last commit has: what `nv git add` set apart against it is spent,
        // as after a commit (forty-third round: `nv git rm --cached` of every file was left staged,
        // and the next `nv git commit` made a commit with no files).
        // What was staged and nowhere else is kept as a state before it goes, and said (eighty-seventh
        // round: a version staged and then put back on disk was in no state).
        None => {
          let kept = kept_staged;
          let _ = std::fs::remove_file(ws.root.join(".nv").join("git-staged"));
          match kept {
            Some(kept) => println!(
              "nothing to commit; what `nv git` had staged is let go, and kept as {} (not published): `nv checkout {} {} <new-dir>` writes it out",
              hex(&kept),
              ws.store.display(),
              hex(&kept)
            ),
            None => println!("nothing to commit"),
          }
        }
      }
    }
    "checkpoint" => {
      let root = workspace::top_of(Path::new(arg(1)?)).ok_or("not in a workspace")?;
      let config = newvcs::checks::load(&root)?
        .filter(|c| !c.checks.is_empty())
        .ok_or(format!("{} declares no conditions: [checks.<name>] with `run = \"<command>\"`", newvcs::checks::FILE))?;
      // Behind a write: run until a run finds the files as it began, quietly.
      if args.iter().any(|a| a == "--until-still") {
        newvcs::checks::run_until_still(&root, &config, AUTHOR)?;
        return Ok(());
      }
      if config.commit_each {
        workspace::refuse_unspoken_commit(&root, "`nv checkpoint` (`[commit] each`)", true)?;
      }
      let run = newvcs::checks::run_alone(&root, &config, AUTHOR)?;
      eprint!("{}", run.said());
      if !run.passed() {
        exit(1);
      }
      let config = &run.config;
      if let Some(hook) = &config.message
        && newvcs::checks::draft(&root, &run.state).is_none()
        && let Err(why) = newvcs::checks::write_draft(&root, hook, &run.state)
      {
        eprintln!("nv: {why}");
      }
      if config.commit_each {
        match newvcs::checks::commit_checkpoint(&root, config, &run.state, AUTHOR)? {
          Some(id) => println!("{} passed every condition, and is committed as {}, in {:.1} ms", hex(&run.state), hex(&id), ms(started)),
          None => println!("{} passed every condition, and is what is committed already, in {:.1} ms", hex(&run.state), ms(started)),
        }
        return Ok(());
      }
      println!("{} passed every condition, in {:.1} ms", hex(&run.state), ms(started));
    }
    "take" => {
      use newvcs::take::Taken;
      let root = workspace::top_of(Path::new(arg(1)?)).ok_or("not in a workspace")?;
      let only_try = args.iter().any(|a| a == "--try");
      let there = arg(2)?;
      match newvcs::take::take(&root, Path::new(there), only_try, AUTHOR)? {
        Taken::Already(state) => println!("{}, the last checkpoint of {there}, is in already, in {:.1} ms", hex(&state), ms(started)),
        Taken::Not { state, run, logs, moved } => {
          eprint!("{}", run.said());
          let why = match moved {
            true => "the files here changed while the conditions ran, and what passed is not what is here: take it again".to_string(),
            false => {
              let said: Vec<String> = run
                .results
                .iter()
                .filter(|(_, outcome, _)| !matches!(outcome, newvcs::checks::Outcome::Passed | newvcs::checks::Outcome::NotRun))
                .map(|(name, _, _)| logs.join(format!("{name}.log")).display().to_string())
                .collect();
              let said = if said.is_empty() { String::new() } else { format!(" (what was said is in {})", said.join(", ")) };
              format!("the conditions here do not pass on the two together{said}")
            }
          };
          eprintln!("{}, the last checkpoint of {there}, is not taken in, and nothing here was touched: {why}", hex(&state));
          exit(1);
        }
        Taken::Passed { state, run, files: listed, before, held } => {
          eprint!("{}", run.said());
          let files = counted(listed.len(), "file");
          match before {
            None => println!(
              "{}, the last checkpoint of {there}, passes every condition here with what is here ({files}), and is not taken in (`--try`), in {:.1} ms",
              hex(&state),
              ms(started)
            ),
            Some(before) => println!(
              "took in {}, the last checkpoint of {there}: {files}, changes of this workspace now and not committed. `nv restore {} {}` goes back to before it, in {:.1} ms",
              hex(&state),
              arg(1)?,
              hex(&before),
              ms(started)
            ),
          }
          const NAMED: usize = 50;
          for (how, path) in listed.iter().take(NAMED) {
            println!("{how} {path}");
          }
          if listed.len() > NAMED {
            println!("and {} more", listed.len() - NAMED);
          }
          if let Some(held) = held {
            eprintln!("nv: {held}");
          }
        }
      }
    }
    "publish" => {
      // Its commits are nv's making beside Git as well.
      workspace::refuse_unspoken_commit(Path::new(arg(1)?), "`nv publish`", false)?;
      newvcs::colocated::refuse_off_branch(&Workspace::open(Path::new(arg(1)?))?, "`nv publish`", PUBLISH_WOULD)?;
      let (mut ws, mut store) = opened(arg(1)?)?;
      newvcs::colocated::refuse_standing(&ws, "`nv publish`")?;
      workspace::not_moved_half(&ws)?;
      // `--message <line>`: the line comes after the directory, as the arguments are laid out.
      let last_message = match (args.iter().any(|a| a == "--message"), args.get(2).filter(|a| !a.starts_with("--"))) {
        (true, Some(line)) => Some(line.clone()),
        (true, None) => return Err("`nv publish --message` takes the line to give the last commit".to_string()),
        (false, Some(_)) => return Err(USAGE.to_string()),
        (false, None) => None,
      };
      if let Some(settled) = SETTLED.get() {
        println!("{settled}");
      }
      // The last push was not heard back from, and may have landed: where the workspace stands is
      // found out first, as `nv sync` finds it, so that nothing is made again that the ref has.
      if workspace::unheard_push(&ws).is_some() {
        let synced = caught_up(&mut store, &mut ws)?;
        println!("{}", describe(&synced, &ws.root));
        if !synced.conflicts.is_empty() {
          eprintln!("nv: settle those files, then `nv publish` again");
          exit(1);
        }
        // Not found on the ref: that push is sent again, by itself, as `nv push` would send it;
        // what came after it is made at the notes below (twenty-eighth round: a commit since,
        // under the runner's provisional message, kept `nv push` from ever sending it again).
        if workspace::unheard_push(&ws).is_some() {
          let again = remote::send_again(&mut store, &mut ws, AUTHOR)?;
          if !again.synced.conflicts.is_empty() {
            println!("{}", describe(&again.synced, &ws.root));
            eprintln!("nv: settle those files, then `nv publish` again");
            exit(1);
          }
          let sent = again.updated + again.rebased + again.found;
          if sent > 0 {
            println!("the last push, not heard back from, is on the ref: {}", counted(sent, "commit"));
          }
        }
        if workspace::unheard_push(&ws).is_some() {
          return Err("the last push from this workspace was not heard back from, and the ref does not say whether it landed: `nv push <dir>` sends it again".to_string());
        }
      }
      let chain = workspace::pending(&mut store, &ws)?;
      if chain.is_empty() {
        // Work that is not committed is not published, and a publish that leaves it does not say
        // it is done (twenty-seventh round: exit 0 with an edit and two notes waiting).
        let (found, _) = workspace::status(&ws, workspace::Look::Everywhere)?;
        let mut root = |id: Option<newvcs::Id>| id.map_or(Ok(None), |id| newvcs::commit::root_of(&mut store, &id));
        if !found.is_empty() || root(ws.head)? != root(ws.base)? {
          eprintln!(
            "nv: nothing to publish: every commit made here is pushed, and changes here are not committed. A publish makes commits of what the conditions committed (`[commit] each` in nv.toml); without them `nv commit <dir> <message>` commits these, and `nv publish` or `nv push` sends them"
          );
          exit(1);
        }
        println!("nothing to publish: every commit made here is pushed");
        return Ok(());
      }
      // A commit at each note (a message that is not one the runner made up), of everything
      // since the one before; what came after the last note under `--message`, or with it.
      let message_of = |commit: &newvcs::commit::Commit| {
        let said = String::from_utf8_lossy(&commit.rest).into_owned();
        said.split_once("\n\n").map(|(_, m)| m.trim_end().to_string()).unwrap_or_default()
      };
      let author_of = |commit: &newvcs::commit::Commit| {
        String::from_utf8_lossy(&commit.rest).lines().find_map(|l| l.strip_prefix("author ").map(str::to_string))
      };
      let committer = signature(&ws, "COMMITTER")?;
      let mut plan: Vec<(newvcs::Id, Vec<u8>)> = Vec::new();
      let mut first: Option<String> = None;
      for (id, commit) in &chain {
        first = first.or_else(|| author_of(commit));
        let message = message_of(commit);
        if !message.starts_with(newvcs::checks::PROVISIONAL) {
          let author = first.take().map_or_else(|| signature(&ws, "AUTHOR"), Ok)?;
          plan.push((*id, format!("author {author}\ncommitter {committer}\n\n{message}\n").into_bytes()));
        }
      }
      let (last, last_commit) = chain.last().expect("not empty");
      if plan.last().map(|(id, _)| id) != Some(last) {
        match (last_message, plan.pop()) {
          (Some(message), noted) => {
            plan.extend(noted);
            let author = first.take().map_or_else(|| signature(&ws, "AUTHOR"), Ok)?;
            plan.push((*last, format!("author {author}\ncommitter {committer}\n\n{}\n", message.trim_end()).into_bytes()));
          }
          // What came after the last note goes with it.
          (None, Some((_, rest))) => plan.push((*last, rest)),
          (None, None) => {
            return Err(format!(
              "nothing says what these {} commits are: no `nv note` was made, and no `--message` given. Nothing was changed",
              chain.len()
            ));
          }
        }
        let _ = last_commit;
      }
      let mut made = workspace::rebuild(&mut store, &mut ws, &plan, AUTHOR)?;
      // A body for each from the `[body]` hook, given its summary line and its change.
      let hook = newvcs::checks::load(&ws.root)?.and_then(|c| c.body);
      if let Some(hook) = &hook {
        made = write_bodies(&mut store, &mut ws, hook, &made)?;
      }
      // Pushed, and where the ref took changes to the same files meanwhile, caught up with and
      // pushed again, as long as catching up leaves nothing for a person.
      let mut tries = 0;
      let done = loop {
        tries += 1;
        match remote::push(&mut store, &mut ws, AUTHOR) {
          Ok(done) => break done,
          Err(why) if why.contains("has changes to the same paths") && tries < 3 => {
            let subjects: Vec<String> = made
              .iter()
              .map(|id| newvcs::commit::Commit::load(&mut store, id).map(|c| message_of(&c).lines().next().unwrap_or_default().to_string()))
              .collect::<Result<_>>()?;
            let synced = caught_up(&mut store, &mut ws)?;
            // Put on a newer tip, the commits' change is not what their bodies were written of:
            // written again, of the change as it will land.
            if synced.conflicts.is_empty()
              && let Some(hook) = &hook
            {
              let now: Vec<newvcs::Id> = workspace::pending(&mut store, &ws)?.iter().map(|(id, _)| *id).collect();
              made = write_bodies(&mut store, &mut ws, hook, &now)?;
            }
            if !synced.conflicts.is_empty() {
              // A commit that held nothing but files the sync left unsettled is gone from the
              // tip: its line waits for the settling, as a note, not to be lost with it.
              let left: Vec<String> = workspace::pending(&mut store, &ws)?
                .iter()
                .map(|(_, c)| message_of(c).lines().next().unwrap_or_default().to_string())
                .collect();
              let lost: Vec<&String> = subjects.iter().filter(|s| !left.contains(s)).collect();
              if !lost.is_empty() {
                newvcs::checks::note(&ws.root, &lost.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("; "), AUTHOR)?;
              }
              println!("{}", describe(&synced, &ws.root));
              eprintln!("nv: the commits are made, and not pushed: settle those files, then `nv publish` again");
              exit(1);
            }
          }
          Err(why) => return Err(why),
        }
      };
      // As a push does: not by a workspace that sees part of the tree.
      if ws.prefixes.is_empty() {
        let _ = remote::fetch_for_export(&mut store, &ws);
      }
      let git = |store: &mut Store, id: &newvcs::Id| {
        newvcs::git::git_id_of(store, id).map_or_else(|_| hex(id)[..12].to_string(), |oid| hex(&oid)[..7].to_string())
      };
      println!("published {} as {}:", counted(chain.len(), "commit"), counted(made.len(), "commit"));
      for id in done.landed.iter() {
        let subject = message_of(&newvcs::commit::Commit::load(&mut store, id)?).lines().next().unwrap_or_default().to_string();
        println!("  {}  {subject}", git(&mut store, id));
      }
      if !done.merged_on_server.is_empty() {
        println!("{}", merged_on_server(&done));
      }
      let tip = ws.pushed.map(|id| git(&mut store, &id)).unwrap_or_default();
      println!(
        "`{}` on {} is now at {tip}, in {:.0} ms",
        ws.remote_ref.as_deref().unwrap_or("?"),
        ws.remote.as_deref().unwrap_or("?"),
        ms(started)
      );
      newvcs::checks::start_behind(&ws.root);
    }
    "note" => {
      let root = workspace::top_of(Path::new(arg(1)?)).ok_or("not in a workspace")?;
      println!("{}", newvcs::checks::note(&root, arg(2)?, AUTHOR)?);
      // What a supervisor told this writer, with the answer to what the writer said.
      for line in newvcs::checks::take_told(&root) {
        println!("told: {line}");
      }
      newvcs::checks::start_behind(&root);
    }
    "tell" => {
      let root = workspace::top_of(Path::new(arg(1)?)).ok_or("not in a workspace")?;
      newvcs::checks::tell(&root, arg(2)?)?;
    }
    "trust" => {
      let root = workspace::top_of(Path::new(arg(1)?)).ok_or("not in a workspace")?;
      let commands = newvcs::checks::trust(&root)?;
      if commands.is_empty() {
        println!("{} runs nothing here", newvcs::checks::FILE);
      }
      for command in commands {
        println!("trusted: {command}");
      }
    }
    "inbox" => {
      let root = workspace::top_of(Path::new(arg(1)?)).ok_or("not in a workspace")?;
      let told = newvcs::checks::take_told(&root);
      if told.is_empty() {
        println!("nothing has been told here");
      }
      for line in told {
        println!("told: {line}");
      }
    }
    "pending" => {
      // A command that only looks: where Git moved, its commits are not taken in here, as
      // `status` and `check` take nothing in (thirtieth round: `pending` appended them to the store
      // and wrote where the workspace stands). What is listed is what nv knows, and that is said.
      let mut ws = Workspace::open(Path::new(arg(1)?))?;
      let mut store = Store::open(&ws.store)?;
      workspace::unfold(&mut store, &mut ws)?;
      let ws = ws;
      if let Some(said) = newvcs::colocated::moved_said(&ws, "what is listed stands on") {
        eprintln!("nv: {said}");
      }
      if let Some(said) = newvcs::colocated::off_branch_said(&ws) {
        eprintln!("nv: {said}");
      }
      let chain = workspace::pending(&mut store, &ws)?;
      if chain.is_empty() {
        println!("nothing committed here that is not pushed");
        // Nothing, because what it has came from a ref it followed before (thirtieth round): it
        // has still to ask where it stands on this one.
        if ws.pushed.or(ws.start).is_none() && ws.remote.is_some() && ws.base.is_some() {
          println!(
            "(this workspace has not yet asked where it stands on its ref: what it has from a ref it followed before is not its own, and `nv sync` or `nv push` asks)"
          );
        }
      }
      if ws.pushed.or(ws.start).is_none() && !chain.is_empty() {
        // A ref named but not yet asked about is not no ref: `nv remote` to another address leaves
        // the workspace to ask where it stands (twenty-third round).
        if ws.remote.is_some() {
          println!(
            "(this workspace has not yet asked where it stands on its ref, and was not made at a commit: all of its history is listed until `nv sync` or `nv push` asks)"
          );
        } else {
          println!("(this workspace has no ref it pushes to, nor a commit it was made at: all of its history is listed)");
        }
      }
      let held = workspace::held_out(&mut store, &ws)?;
      // Those a push not heard back from sent: on the ref already, it may be (seventy-fourth
      // round: listed as any other, though they had landed).
      let sent = workspace::unheard_push(&ws)
        .and_then(|(count, last)| {
          let own = workspace::unheard_own(&ws);
          chain.iter().position(|(id, _)| *id == last || Some(*id) == own).or_else(|| {
            // Gone back below the last commit it sent, those under it were sent all the same
            // (seventy-fifth round: none of them was said to be).
            let mut under = std::collections::HashSet::new();
            let mut at = own.or(Some(last));
            for _ in 0..count.min(100_000) {
              let Some(id) = at else { break };
              under.insert(id);
              at = newvcs::commit::Commit::load(&mut store, &id).ok().and_then(|c| c.parents.first().copied());
            }
            chain.iter().rposition(|(id, _)| under.contains(id))
          })
        })
        .map_or(0, |at| at + 1);
      for (n, (id, commit)) in chain.iter().enumerate() {
        let said = String::from_utf8_lossy(&commit.rest).into_owned();
        let message = said.split_once("\n\n").map_or("", |(_, m)| m).trim();
        let first = message.lines().next().unwrap_or_default();
        let (git, passed) = described(&mut store, &ws.root, id)?;
        // A message the runner made up says what passed on the files it was made of; with nothing
        // run on its files as they are, it was put on top of other commits since.
        let passed = match passed.is_empty() {
          true if first.starts_with(newvcs::checks::PROVISIONAL) => {
            "not run on it as it is now: what its message says passed on it before a sync or a rebuild put it on top of other commits"
              .to_string()
          }
          true => "conditions not run on it".to_string(),
          false => format!("passed {}", passed.join(", ")),
        };
        let passed = if n < sent {
          format!("{passed}; sent by a push not heard back from: it may be on the ref, and `nv push <dir>` asks")
        } else {
          passed
        };
        println!("{:>3}  git {git}  nv {}  {first}  ({passed})", n + 1, &hex(id)[..12]);
        let before = match commit.parents.first() {
          Some(parent) => newvcs::commit::root_of(&mut store, parent)?,
          None => None,
        };
        for (path, entry) in &commit.changes {
          let was = match before {
            Some(root) => newvcs::manifest::lookup(&mut store, root, path)?.is_some(),
            None => false,
          };
          let what = match (entry.is_some(), was) {
            (true, false) => "A",
            (true, true) => "M",
            (false, _) => "D",
          };
          println!("       {what} {}", String::from_utf8_lossy(path));
        }
        for path in held.get(id).into_iter().flatten() {
          println!("       {path} (held out until it is settled)");
        }
        if let Some((_, under)) = workspace::moved_under(&ws).filter(|(moved, _)| moved.contains(id)) {
          println!(
            "       its message was written before it was put on top of: {} (they change files it changes); what it says of them may not hold. Read it: `nv rebuild` writes it again, or, given the same message, keeps it and says no more of it; a push does not wait on it",
            under.join("; ")
          );
        }
      }
      let unsettled = workspace::unsettled(&ws);
      if !unsettled.is_empty() {
        // The commit they complete: the last of this workspace's that changed them, which need
        // not be the last made here.
        let into = workspace::settles_into(&ws.root).and_then(|id| chain.iter().find(|(c, _)| *c == id)).map(|(_, commit)| {
          let said = String::from_utf8_lossy(&commit.rest).into_owned();
          said.split_once("\n\n").map_or("", |(_, m)| m).trim().lines().next().unwrap_or_default().to_string()
        });
        // Committed once the conditions pass, where nv.toml says each passing state is; otherwise
        // by `nv commit`, which needs a message unless they complete a commit of this workspace's
        // (dogfooding: "they go into the last commit above" was said with no commit above, and
        // `nv commit` then asked for a message).
        let auto = newvcs::checks::load(&ws.root).ok().flatten().is_some_and(|c| c.commit_each);
        let into = match into {
          Some(first) if !held.is_empty() => {
            format!(
              "each commit above that changed them gets its own version of them, with what the settling brought in, and {first} the settled one (one whose own version does not merge clean is one commit with the next, under the lines of both)"
            )
          }
          Some(first) => format!("they go into {first}, which they complete"),
          None if auto && !chain.is_empty() => "they go into the last commit above, which they complete".to_string(),
          None if auto => "they are a commit of their own".to_string(),
          None => "`nv commit <dir> <message>` commits them, as a commit of their own".to_string(),
        };
        let when = match (auto, workspace::settles_into(&ws.root).is_some()) {
          (true, _) => "Once they are settled and the conditions pass, ",
          (false, true) => "Once they are settled, `nv commit <dir>` with no message: ",
          (false, false) => "Once they are settled, ",
        };
        // A file none of the commits above changed came to hold both versions from an edit not
        // committed: settled, it stays one (twenty-fourth round: it was said to go into a commit).
        let noted: Vec<Vec<u8>> = workspace::stopped_at(&ws.root).map(|(_, paths)| paths).unwrap_or_default();
        let (of_commits, of_edits): (Vec<String>, Vec<String>) = unsettled.iter().cloned().partition(|path| {
          chain.is_empty()
            || noted.is_empty() && held.is_empty()
            || noted.iter().any(|held| held.as_slice() == path.as_bytes())
            || held.values().flatten().any(|held| held == path)
        });
        let in_none = if chain.is_empty() { "" } else { ", and so in none of the commits above" };
        if !of_commits.is_empty() {
          println!("still holding both versions{in_none}: {}. {when}{into}", of_commits.join(", "));
        }
        if !of_edits.is_empty() {
          println!(
            "still holding both versions, where an edit not committed met the ref's: {}. Once {} settled, {} a change not committed, as the edit was",
            of_edits.join(", "),
            if of_edits.len() == 1 { "it is" } else { "they are" },
            if of_edits.len() == 1 { "it stays" } else { "they stay" }
          );
        }
      }
      if let Some(settled) = SETTLED.get() {
        println!("{settled}");
      }
    }
    "rebuild" => {
      workspace::refuse_unspoken_commit(Path::new(arg(1)?), "`nv rebuild`", false)?;
      // Refused before Git's moves are taken in: a command not done here does nothing.
      if newvcs::colocated::shared(&Workspace::open(Path::new(arg(1)?))?.root) {
        return Err("rebuilding commits is not done beside Git: there, Git's own commands do it".to_string());
      }
      let (mut ws, mut store) = opened(arg(1)?)?;
      newvcs::colocated::refuse_standing(&ws, "`nv rebuild`")?;
      // Sixtieth round: it rebuilt commits under a merge still to be concluded.
      newvcs::remote::refuse_in_stopped_merge(&ws, "rebuilding")?;
      workspace::not_moved_half(&ws)?;
      let rest = &args[2..];
      if !rest.len().is_multiple_of(2) {
        return Err("`nv rebuild` takes pairs: a commit, and the message of the commit that ends with it".to_string());
      }
      let mut plan = Vec::new();
      // Each new commit is by whoever wrote the first of the commits it is made of, as a squash
      // in Git keeps it; who made it again is its committer.
      let chain = workspace::pending(&mut store, &ws)?;
      let committer = signature(&ws, "COMMITTER")?;
      let mut from = 0;
      for pair in rest.chunks(2) {
        let id = commit_named(&mut store, &ws, &pair[0])?;
        if pair[1].trim().is_empty() {
          return Err(format!("the commit ending with {} needs a message that says something", pair[0]));
        }
        let first = chain.get(from).map(|(_, commit)| String::from_utf8_lossy(&commit.rest).into_owned());
        let author = match first.as_deref().and_then(|rest| rest.lines().find_map(|line| line.strip_prefix("author "))) {
          Some(author) => author.to_string(),
          None => signature(&ws, "AUTHOR")?,
        };
        plan.push((id, format!("author {author}\ncommitter {committer}\n\n{}\n", pair[1].trim_end()).into_bytes()));
        from = chain.iter().position(|(c, _)| *c == id).map_or(from, |at| at + 1);
      }
      let before = workspace::pending(&mut store, &ws)?.len();
      let made = workspace::rebuild(&mut store, &mut ws, &plan, AUTHOR)?;
      let declared = newvcs::checks::load(&ws.root).ok().flatten().is_some_and(|c| !c.checks.is_empty());
      for (n, id) in made.iter().enumerate() {
        let (git, passed) = described(&mut store, &ws.root, id)?;
        let first = String::from_utf8_lossy(&newvcs::commit::Commit::load(&mut store, id)?.rest)
          .split_once("\n\n")
          .map_or(String::new(), |(_, m)| m.lines().next().unwrap_or_default().to_string());
        let said = if passed.is_empty() { "conditions not run on it".to_string() } else { format!("passed {}", passed.join(", ")) };
        println!("{:>3}  git {git}  nv {}  {first}  ({said})", n + 1, &hex(id)[..12]);
        if declared && passed.is_empty() {
          eprintln!("nv: commit {} ({git}) is of files the conditions have not passed on", n + 1);
        }
      }
      println!("{} not pushed made again as {}, in {:.0} ms; `nv pending` lists them", counted(before, "commit"), made.len(), ms(started));
    }
    "restore" => {
      // A name that names nothing is refused before Git's moves are taken in (seventy-eighth round).
      workspace::state_name_could_be(&Workspace::open(Path::new(arg(1)?))?, arg(2)?)?;
      // Going to where the ref was is a move of the branch the workspace publishes from.
      if matches!(arg(2)?, "before-sync" | "pushed") {
        newvcs::colocated::refuse_off_branch(
          &Workspace::open(Path::new(arg(1)?))?,
          &format!("`nv restore <dir> {}`", arg(2)?),
          "put {now} where the ref was",
        )?;
      }
      let (mut ws, mut store) = opened(arg(1)?)?;
      // Sixtieth round: it put a state's files under a merge still to be concluded, whose commit
      // then took them for the merge's.
      newvcs::remote::refuse_in_stopped_merge(&ws, "restore")?;
      let target = workspace::state_named(&mut store, &ws, arg(2)?)?;
      newvcs::colocated::tracked_as_git_tracks(&ws, look(3))?;
      let done = match arg(2)? {
        "before-sync" => workspace::restore_before_sync(&mut store, &mut ws, AUTHOR, look(3))?,
        "pushed" => {
          remote::own_taken_since(&mut store, &mut ws)?;
          let done = workspace::set_aside(&mut store, &mut ws, AUTHOR, look(3))?;
          if let Some(id) = done.kept {
            println!(
              "what this workspace had and the ref does not is set aside as {}: `nv since <dir> {}` lists it, `nv checkout {} {} <another-dir>` writes its files out",
              hex(&id),
              &hex(&id)[..12],
              ws.store.display(),
              hex(&id)
            );
          }
          if let Some(id) = done.began_with {
            // Seventy-fifth round: said of files saved while it ran, where nothing was cut short.
            let how = if done.finished_cut {
              "it was cut short and finished after files were edited: that state is the edits on top of what it had written"
            } else {
              "files were saved while it ran, before it wrote over them: that state has them"
            };
            println!("{how}, and what it was asked to set aside is {} (`nv since <dir> {}` lists it)", hex(&id), &hex(&id)[..12]);
          }
          done
        }
        _ => {
          // A state may stand on commits the workspace was set back from (a mark made before
          // `restore pushed` or a reset): going there takes the workspace off the commits made
          // since, and that is said, with the way back (twentieth round, Y4).
          // Only a restore that moves the published commit can do that, and only then is
          // history looked at: a restore costs what differs, not what was committed.
          let (was, base, pushed, start) = (ws.head, ws.base, ws.pushed, ws.start);
          let done = workspace::restore_to(&mut store, &mut ws, target, AUTHOR, look(3))?;
          let mut left = Vec::new();
          if ws.base != base {
            let again = workspace::unsettled_again(&mut store, &ws)?;
            if !again.is_empty() {
              eprintln!(
                "nv: {} with both versions again, as when the state was recorded: settle {} and commit before anything moves",
                again.join(", "),
                if again.len() == 1 { "it" } else { "them" }
              );
            }
            let now = workspace::pending(&mut store, &ws)?;
            left = workspace::pending_of(&mut store, base, pushed, start)?
              .into_iter()
              .filter(|(id, commit)| !now.iter().any(|(other, again)| other == id || workspace::made_again_as(commit, again)))
              .collect();
          }
          if let (false, Some(back)) = (left.is_empty(), done.kept.or(was)) {
            let mut text = format!("nv: the workspace no longer stands on {} it made:", counted(left.len(), "commit"));
            for (id, commit) in &left {
              let first = String::from_utf8_lossy(&commit.rest)
                .split_once("\n\n")
                .map_or(String::new(), |(_, m)| m.lines().next().unwrap_or_default().to_string());
              text.push_str(&format!("\n  nv {}  {first}", &hex(id)[..12]));
            }
            text.push_str(&format!("\nthey are not lost: `nv restore <dir> {}` goes back to them, files and all", hex(&back)));
            eprintln!("{text}");
          }
          done
        }
      };
      // A state that does not stand on the commit the workspace stands on: the workspace is at its
      // files on that commit, a state of its own, and that is the id to name (thirty-second round).
      let recorded_as = match (ws.head, ws.base) {
        (Some(head), Some(base)) if head != target && !["before-sync", "pushed"].contains(&arg(2)?) => format!(
          "; it does not stand on {}, the commit this workspace stands on, and the workspace is at its files on that commit, {}",
          &hex(&base)[..12],
          hex(&head)
        ),
        _ => String::new(),
      };
      // Beside Git, Git goes with nv at once: a commit made with Git before the next command of
      // nv's would otherwise be made on where the workspace was, and undo what it went back over.
      if let Some(done) = newvcs::colocated::follow(&mut store, &mut ws)? {
        eprintln!("nv: {done}");
      }
      let named = if arg(2)? == "before-sync" { format!(" (`{}`)", workspace::BEFORE_UNDO) } else { String::new() };
      let kept = done.kept.map(|id| format!("; what was on disk is kept as {}{named}", hex(&id))).unwrap_or_default();
      println!(
        "restored to {}: {} files written, {} removed, in {:.1} ms{kept}{recorded_as}",
        &hex(&target)[..12],
        done.written,
        done.removed,
        ms(started)
      );
      if !done.left.is_empty() {
        let mut left: Vec<String> = done.left.iter().map(|path| String::from_utf8_lossy(path).into_owned()).collect();
        left.sort();
        eprintln!(
          "nv: not as the state has {}, and left as {} on top of it: {}{}. The restore that was cut short had nothing to write there, \
           so this is a change made since, or one made before and reported only since. `nv restore` again writes the state over {}",
          if left.len() == 1 { "it" } else { "them" },
          if left.len() == 1 { "it is" } else { "they are" },
          left.join(", "),
          done.kept.map(|id| format!(" (all of it is in {}, kept)", &hex(&id)[..12])).unwrap_or_default(),
          if left.len() == 1 { "it" } else { "them" },
        );
      }
    }
    "mark" => {
      // A name that cannot be one is refused before Git's moves are taken in (seventy-eighth
      // round), and before Git's staged paths are noted to be looked at.
      workspace::mark_name(arg(2)?)?;
      let (mut ws, mut store) = opened_looking(arg(1)?)?;
      let was = workspace::state_named(&mut store, &ws, arg(2)?).ok();
      newvcs::colocated::tracked_as_git_tracks(&ws, look(3))?;
      let id = workspace::mark(&mut store, &mut ws, arg(2)?, AUTHOR, look(3))?;
      match was.filter(|was| *was != id) {
        Some(was) => println!("{} is {} (it was {})", arg(2)?, hex(&id), &hex(&was)[..12]),
        None => println!("{} is {}", arg(2)?, hex(&id)),
      }
    }
    "since" => {
      workspace::state_name_could_be(&Workspace::open(Path::new(arg(1)?))?, arg(2)?)?;
      let (ws, mut store) = opened_looking(arg(1)?)?;
      let state = workspace::state_named(&mut store, &ws, arg(2)?)?;
      let differs = workspace::since(&mut store, &ws, state, look(3))?;
      for (path, what) in &differs {
        println!("{what} {}", shown(path));
      }
      // The list stays a list to count; that it is empty is said beside it.
      if differs.is_empty() {
        eprintln!("nothing differs from {}", arg(2)?);
      }
    }
    "agent-init" if arg(1)? == "claude" => println!("{CLAUDE_HOOKS}"),
    "watch" => match args.get(2).map(String::as_str) {
      None => newvcs::watch::watch(Path::new(arg(1)?), AUTHOR)?,
      Some("--start") => println!("{}", newvcs::watch::start(Path::new(arg(1)?))?),
      Some("--stop") => println!("{}", newvcs::watch::stop(Path::new(arg(1)?), AUTHOR)?),
      Some("--status") => println!("{}", newvcs::watch::status(Path::new(arg(1)?))),
      Some(_) => return Err(USAGE.to_string()),
    },
    "log" => {
      // The time as one word, in UTC (dogfooding: milliseconds since 1970 were read by nobody).
      for (at, what, id) in Workspace::open(Path::new(arg(1)?))?.operations() {
        println!("{} {what:<8} {id}", newvcs::utc_millis(at));
      }
    }
    "remote" => {
      let (url, name) = server_ref(arg(2)?, arg(3)?)?;
      // Said, so that a typo in the address or the name is seen before the first push (dogfooding).
      let said = format!("`{}` follows `{name}` on {url}: `nv sync` catches up with it, `nv push` publishes to it", arg(1)?);
      let mut ws = Workspace::open(Path::new(arg(1)?))?;
      let again = ws.remote.as_deref() == Some(url) && ws.remote_ref.as_deref() == Some(name);
      // Not while it is in the middle of arriving at the ref it follows: the next command would
      // finish that arrival onto the other ref (seventy-seventh round: every sync was then refused
      // by the server, and every push given its raw refusal).
      if !again && workspace::arriving(&ws).exists() {
        return Err(format!(
          "a sync of `{}` was cut short while it was writing files here, and the workspace was not pointed elsewhere: `nv sync {}` finishes it, then `nv remote` again",
          ws.remote_ref.as_deref().unwrap_or_default(),
          arg(1)?
        ));
      }
      ws.set_remote(url, name)?;
      // The same ref given again keeps where the workspace stands on it, unless the ref says it
      // does not hold that: then the workspace asks anew, as the refusal of a false place says.
      if again && newvcs::remote::place_stands(&ws, url, name) == Some(false) {
        ws.forget_place()?;
      }
      // On no branch, and standing where the ref's branch is (or, with no such branch yet, checked
      // out by its name): on it from now on, as a clone of the ref is (DA3). Elsewhere, putting it
      // there would move a branch; checked out by `HEAD` or an id, it stays where it was put.
      let head_file = ws.root.join(".nv").join("git-head");
      if !newvcs::colocated::shared(&ws.root) && !std::fs::read_to_string(&head_file).is_ok_and(|text| text.starts_with("ref: ")) {
        let tip = Store::open(&ws.store)?.read_ref(&format!("heads/{name}"));
        let named = std::fs::read_to_string(ws.root.join(".nv").join("checked-out-as")).is_ok_and(|was| was.trim() == name);
        if (tip.is_none() && named) || (tip.is_some() && tip == ws.head) {
          newvcs::write_whole(&head_file, format!("ref: {name}\n"))?;
        }
      }
      // The branch it is on is the one it publishes from (mizchi/newvcs#94).
      newvcs::colocated::note_publishes_from(&ws)?;
      println!("{said}");
    }
    "key" => {
      let url = arg(1)?;
      if args.iter().any(|a| a == "--forget") {
        if !newvcs::keys::kept(url)? {
          return Err(format!("no key is kept for {}", url.trim_end_matches('/')));
        }
        newvcs::keys::keep(url, None)?;
      } else {
        // From standard input, so that it is in no list of commands run and no list of processes.
        let mut line = String::new();
        std::io::stdin().read_line(&mut line).map_err(|e| format!("cannot read the key from standard input: {e}"))?;
        let path = newvcs::keys::keep(url, Some(line.trim()))?;
        println!("kept in {}", path.display());
      }
    }
    "keys" => {
      for (label, may, hash) in remote::granted(arg(1)?)? {
        println!("{may:5} {label}  {}", &hash[..hash.len().min(12)]);
      }
    }
    "grant" => {
      let (key, unconfirmed) = remote::grant(arg(1)?, arg(2)?, arg(3)?, args.get(4).map(String::as_str))?;
      if unconfirmed > 0 {
        eprintln!("{}", still_fetching(unconfirmed, &format!("the key `{}` had before", arg(2)?)));
      }
      match key {
        // The key and nothing else on standard output: it is said once, and is for a file or a pipe.
        Some(key) => {
          eprintln!("`{}` may {} {}. The key, which the server will not say again:", arg(2)?, arg(3)?, arg(1)?.trim_end_matches('/'));
          println!("{key}");
        }
        None => {
          eprintln!("the key `{}` has in {} may {} {} too", arg(2)?, args[4].trim_end_matches('/'), arg(3)?, arg(1)?.trim_end_matches('/'))
        }
      }
    }
    "team" => team(args)?,
    "issue" | "pr" => comm(args)?,
    "revoke" => {
      let unconfirmed = remote::revoke(arg(1)?, arg(2)?)?;
      eprintln!("the key `{}` opens nothing in {} any more", arg(2)?, arg(1)?.trim_end_matches('/'));
      if unconfirmed > 0 {
        eprintln!("{}", still_fetching(unconfirmed, &format!("the key `{}`", arg(2)?)));
      }
    }
    "clone" => {
      let (url, name) = server_ref(arg(1)?, arg(2)?)?;
      // The directories of a view: each a path a tree may have, as the workspace has it (thirty-
      // second round's practicality evaluation, mizchi/newvcs#95: a writer of one directory had to
      // take every content of the ref first).
      let view = view_of(&args[4.min(args.len())..])?;
      // Into a directory named after the repository, unless one is given.
      let dir = match args.get(3) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(url.rsplit('/').next().unwrap_or_default()),
      };
      // A clone of this ref that was stopped before it had the ref's commit (killed, or its
      // server gone) is finished: a workspace with no commit, following this ref or none yet, and
      // nothing beside nv's own directory unless the ref's files were arriving (twenty-ninth
      // round: a clone killed early could only be refused, as a directory that was not empty).
      let names: Vec<std::ffi::OsString> =
        std::fs::read_dir(&dir).map(|entries| entries.flatten().map(|entry| entry.file_name()).collect()).unwrap_or_default();
      let stopped = dir.join(".nv").join("workspace").is_file()
        && Workspace::open(&dir).is_ok_and(|ws| {
          let follows = ws.remote.as_deref().map(|u| u.trim_end_matches('/')) == Some(url.trim_end_matches('/'))
            && ws.remote_ref.as_deref() == Some(name);
          let arriving = workspace::arriving(&ws).exists();
          // A clone of this ref noted as cut short is finished whatever was written there since: no
          // command would record it, and the arrival refuses what is in its way.
          let noted =
            workspace::clone_cut_short(&ws).is_some_and(|(u, n)| u.trim_end_matches('/') == url.trim_end_matches('/') && n == name);
          ws.base.is_none() && ws.head.is_none() && (follows || noted && ws.remote.is_none()) && (arriving || names.len() == 1 || noted)
        });
      if dir.exists() && !stopped && std::fs::read_dir(&dir).map_or(true, |mut entries| entries.next().is_some()) {
        if names.len() == 1 && names[0] == ".nv" && !dir.join(".nv").join("workspace").is_file() {
          return Err(format!(
            "`{}` holds nothing but the start of nv's own directory: a clone stopped before it had made a workspace there. Nothing was written. Remove it (rm -r {}) and clone again",
            dir.display(),
            dir.display()
          ));
        }
        if names.len() == 1 && Workspace::open(&dir).is_ok_and(|ws| ws.base.is_none() && ws.head.is_none() && ws.remote.is_none()) {
          return Err(format!(
            "`{}` is a workspace with no commit and nothing in it (a clone stopped before it was told the ref, or one made by `nv init`): nothing was written. `nv remote {} {url} {name}` and `nv sync {}` take the ref into it; or remove it and clone again",
            dir.display(),
            dir.display(),
            dir.display()
          ));
        }
        return Err(format!("`{}` is there already, and is not an empty directory: nothing was written", dir.display()));
      }
      let was_there = dir.exists();
      let _held = if stopped { Some(workspace::lock(&dir)?) } else { None };
      let cloned = (|| -> Result<(remote::Synced, PathBuf)> {
        if !stopped {
          std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
          workspace::init(&dir)?;
        }
        newvcs::write_whole(&dir.join(".nv").join("git-head"), format!("ref: {name}\n"))?;
        let mut ws = Workspace::open(&dir)?;
        if !stopped || ws.remote.is_none() {
          // Noted before it is told the ref, so that a kill from here on is said to be a clone
          // cut short until it has the ref's commit (forty-eighth round).
          newvcs::write_whole(&workspace::cloning(&dir), format!("{url}\n{name}\n"))?;
          if !view.is_empty() {
            ws.set_view(view.clone())?;
          }
          ws.set_remote(url, name)?;
        }
        newvcs::colocated::note_publishes_from(&ws)?;
        let mut store = Store::open(&ws.store)?;
        let done = remote::sync(&mut store, &mut ws, AUTHOR)?;
        if ws.base.is_none() {
          return Err(format!("`{name}` is not a ref of {url}: nothing was written"));
        }
        Ok((done, ws.root))
      })();
      match cloned {
        Ok((done, root)) => println!("{} into {} in {:.0} ms", describe(&done, &root), dir.display(), ms(started)),
        // A clone that was finishing one stopped before stays one the next clone finishes.
        Err(why) if stopped => return Err(why),
        Err(why) => {
          // A clone that did not come about leaves nothing that would pass for a workspace.
          let _ = if was_there { std::fs::remove_dir_all(dir.join(".nv")) } else { std::fs::remove_dir_all(&dir) };
          return Err(why);
        }
      }
    }
    "push" => {
      // Before Git's moves are taken in: refused, it touches nothing.
      newvcs::colocated::refuse_off_branch(&Workspace::open(Path::new(arg(1)?))?, "`nv push`", PUBLISH_WOULD)?;
      let (mut ws, mut store) = opened(arg(1)?)?;
      newvcs::colocated::refuse_standing(&ws, "`nv push`")?;
      newvcs::colocated::locked(&ws.root)?;
      // Commits the runner made under its provisional message are to be made again before anyone
      // sees them (`[commit] each`): not pushed as they are.
      if newvcs::checks::load(&ws.root).ok().flatten().is_some_and(|c| c.commit_each) {
        let provisional: Vec<String> = workspace::pending(&mut store, &ws)?
          .iter()
          .map(|(_, c)| {
            let said = String::from_utf8_lossy(&c.rest).into_owned();
            said.split_once("\n\n").and_then(|(_, m)| m.lines().next()).unwrap_or_default().to_string()
          })
          .filter(|subject| subject.starts_with(newvcs::checks::PROVISIONAL))
          .collect();
        // A push not heard back from is sent again all the same: what it carried had messages of
        // its own, and until it is known to have landed or not, nothing else can be made again.
        if !provisional.is_empty() && workspace::unheard_push(&ws).is_some() {
          let again = remote::send_again(&mut store, &mut ws, AUTHOR)?;
          if !again.synced.conflicts.is_empty() {
            println!("{}", describe(&again.synced, &ws.root));
            exit(1);
          }
          let sent = again.updated + again.rebased + again.found;
          if sent > 0 {
            println!("the last push, not heard back from, is on the ref: {}", counted(sent, "commit"));
          }
        }
        if !provisional.is_empty() {
          return Err(format!(
            "not pushed: {} still under the provisional message the conditions' runner gave {} (\"{}\"). `nv rebuild <dir> <n> <message>` gives {} messages of {}, and `nv publish` makes them at the notes and pushes",
            counted(provisional.len(), "commit"),
            if provisional.len() == 1 { "it" } else { "them" },
            provisional[0],
            if provisional.len() == 1 { "it" } else { "them" },
            if provisional.len() == 1 { "its own" } else { "their own" },
          ));
        }
      }
      // `git push` of nothing (`--no-sync`, as `nv git push` asks): nothing to send is nothing
      // to do, as Git has it; `nv push` of nothing catches up instead. An arrival cut short is
      // still finished first, as by any push.
      if args.iter().any(|a| a == "--no-sync")
        && ws.base.is_some()
        && ws.base == ws.pushed.or(ws.start)
        && !workspace::arriving(&ws).exists()
        && !workspace::undoing(&ws).exists()
      {
        if !args.iter().any(|a| a == "--quiet") {
          eprintln!("Everything up-to-date");
        }
        return Ok(());
      }
      let flatten = args.iter().any(|a| a == "--flatten");
      if flatten && newvcs::colocated::shared(&ws.root) {
        let lines: Vec<newvcs::Id> =
          workspace::pending(&mut store, &ws)?.iter().flat_map(|(_, commit)| commit.parents.iter().skip(1).copied()).collect();
        newvcs::colocated::keep_merged(&mut store, &ws.root, &lines)?;
      }
      let done = remote::push_as(&mut store, &mut ws, AUTHOR, flatten)?;
      if let Some(done) = newvcs::colocated::follow(&mut store, &mut ws)? {
        eprintln!("nv: {done}");
      }
      let landed = done.updated + done.rebased;
      let quiet = args.iter().any(|a| a == "--quiet") && done.synced.conflicts.is_empty();
      // Or only history from elsewhere, where the workspace made nothing itself: the ref is now that.
      if (landed > 0 || done.found > 0 || done.history > 0 || done.begun) && !quiet {
        // Git's id of the tip needs the content of every version of every file since the last
        // id known, those the server merged and nobody fetched among them: fetched as `nv git` does.
        // Not by a workspace that sees part of the tree, which would fetch what is outside its
        // view to say an id: it says nv's, where the store cannot give Git's.
        if ws.prefixes.is_empty() {
          let _ = remote::fetch_for_export(&mut store, &ws);
        }
        // Said why, where it is the view's (twenty-seventh round: taken for a fault).
        let why = if ws.prefixes.is_empty() { "" } else { ": Git's needs files outside this view" };
        let tip = ws.pushed.map(|id| match newvcs::git::git_id_of(&mut store, &id) {
          Ok(oid) => hex(&oid)[..7].to_string(),
          Err(_) => format!("{} (nv's id{why})", &hex(&id)[..12]),
        });
        // Where the server put them on a newer tip, they have ids of its making: named.
        // The workspace's own, newest last, and a few of them: history sent ahead of them is not
        // the writer's, and thousands of ids on one line are read by nobody (seventy-fourth round:
        // 4,096 ids after "yours", for one commit pushed).
        let yours = if !done.landed.is_empty() && (done.rebased > 0 || done.found > 0) {
          let own = if landed > 0 { landed } else { done.found }.clamp(1, done.landed.len());
          let own = &done.landed[done.landed.len() - own..];
          const SHOWN: usize = 8;
          let mut ids: Vec<String> = own[own.len().saturating_sub(SHOWN)..]
            .iter()
            .map(|id| match newvcs::git::git_id_of(&mut store, id) {
              Ok(oid) => hex(&oid)[..7].to_string(),
              Err(_) => hex(id)[..12].to_string(),
            })
            .collect();
          if own.len() > SHOWN {
            ids.insert(0, format!("{} more before", own.len() - SHOWN));
          }
          format!(" (yours: {})", ids.join(", "))
        } else {
          String::new()
        };
        let plural = |n: usize| if n == 1 { "commit" } else { "commits" };
        // Found there, landed by an earlier push of the same commits: not pushed now (twenty-
        // seventh round: a fork, and a push sent again after one not heard back from, said so).
        let found = match done.found {
          0 => String::new(),
          n => format!(
            "{n} {} already on the ref, landed by an earlier push of the same {} (one not heard back from, or the workspace this was forked from){}",
            plural(n),
            plural(n),
            if landed > 0 { String::new() } else { yours.clone() }
          ),
        };
        let pushed = match landed {
          0 => String::new(),
          _ => format!("pushed {landed} {}: {} as they were, {} put on a newer tip{yours}", plural(landed), done.updated, done.rebased),
        };
        let said: Vec<String> = [pushed, found].into_iter().filter(|part| !part.is_empty()).map(|part| part + "; ").collect();
        println!(
          "{}`{}` on {} is now at {}",
          said.concat(),
          ws.remote_ref.as_deref().unwrap_or("?"),
          ws.remote.as_deref().unwrap_or("?"),
          tip.unwrap_or_default()
        );
      }
      // A ref begins on a commit the repository has, or on nothing: the history from elsewhere
      // that this workspace stood on went with the push, and is said apart from what was made here
      // (thirty-second round).
      if done.history > 0 && !quiet {
        let n = done.history;
        println!(
          "`{}` was given the {n} {} of history this workspace stands on first, which the server did not have as they are (from Git, from another repository, or pushed before and put on a newer tip there): a ref begins on a commit the repository has, or on nothing, and `nv clone` takes it whole",
          ws.remote_ref.as_deref().unwrap_or("?"),
          if n == 1 { "commit" } else { "commits" }
        );
      }
      // Or begun at the commit the workspace stands on, which the repository had on another ref.
      if done.begun && !quiet {
        println!(
          "`{}` was started at the commit this workspace stands on, which the repository has on another ref: no commit was made in this workspace",
          ws.remote_ref.as_deref().unwrap_or("?")
        );
      }
      if !done.merged_on_server.is_empty() && !quiet {
        println!("{}", merged_on_server(&done));
      }
      // Landed into what another declared it works on: said, as the server said it, never refused.
      for (path, by, held) in &done.scoped {
        eprintln!("note: `{path}` is in `{held}`, which {by} declared it works on (`nv team scopes`)");
      }
      // Said as what came of them: merged with, or sent in case and not needed.
      let for_merge = match (done.sent_for_merge, done.merged_on_server.is_empty()) {
        (0, _) => String::new(),
        (n, false) => format!(" (and {n} the server merged {} with)", done.merged_on_server.join(", ")),
        (n, true) => format!(" (and {n} in case the server had to merge {}: it did not)", done.stated_paths.join(", ")),
      };
      // Contents of linked directories the server had already are said only where there are any.
      let linked = match done.adopted {
        0 => String::new(),
        n => format!(", {n} of linked directories not sent"),
      };
      // Nothing landed and the workspace knows no tip of the ref: no commit was made here (it
      // may stand on one imported from Git) and the ref is not on the server. Said, where "nothing else came from the ref"
      // alone reads as a ref that is there.
      if landed == 0 && ws.pushed.is_none() && done.synced.conflicts.is_empty() {
        if !quiet {
          println!(
            "nothing to push: no commit was made in this workspace, and `{}` does not exist on {} (the first commit pushed makes it); in {:.0} ms",
            ws.remote_ref.as_deref().unwrap_or("?"),
            ws.remote.as_deref().unwrap_or("?"),
            ms(started)
          );
        }
      } else if landed == 0 && !done.begun && done.contents_sent == 0 && done.synced.conflicts.is_empty() && !quiet {
        // Every commit is on the ref already (dogfooding: "0 file contents sent" read as a failure).
        println!(
          "nothing to push: `{}` on {} has every commit of this workspace; {} in {:.0} ms",
          ws.remote_ref.as_deref().unwrap_or("?"),
          ws.remote.as_deref().unwrap_or("?"),
          describe(&done.synced, &ws.root),
          ms(started)
        );
      } else if landed == 0 && done.found == 0 && done.contents_sent == 0 && !done.synced.conflicts.is_empty() {
        // Nothing went out: what the command did is what the catching-up did (thirty-second round:
        // a push that finished a sync cut short wrote files with both versions, and did not say so).
        // Where the workspace has no commit the ref lacks, nothing was held back: said as any push
        // of nothing is.
        if ws.base.is_some() && ws.base == ws.pushed {
          println!(
            "nothing to push: `{}` on {} has every commit of this workspace; {} in {:.0} ms",
            ws.remote_ref.as_deref().unwrap_or("?"),
            ws.remote.as_deref().unwrap_or("?"),
            describe(&done.synced, &ws.root),
            ms(started)
          );
        } else {
          println!("nothing was pushed: {} in {:.0} ms", describe(&done.synced, &ws.root), ms(started));
        }
      } else if !quiet {
        println!(
          "{} sent{for_merge}{linked}; {} in {:.0} ms",
          counted(done.contents_sent, "file content"),
          describe(&done.synced, &ws.root),
          ms(started)
        );
      }
      // And on what the push left: the ref's tip, where the server put the commits on it.
      newvcs::checks::start_behind(&ws.root);
      if done.rebased > 0 && newvcs::checks::load(&ws.root).ok().flatten().is_some_and(|c| c.auto && !c.checks.is_empty()) {
        println!("the conditions are run on what landed: `nv pending <dir> --wait` says how they end");
      }
      if !done.synced.conflicts.is_empty() {
        exit(1);
      }
    }
    "sync" => {
      newvcs::colocated::refuse_off_branch(&Workspace::open(Path::new(arg(1)?))?, "`nv sync`", "bring the ref's commits onto {now}")?;
      let (mut ws, mut store) = opened(arg(1)?)?;
      newvcs::colocated::refuse_standing(&ws, "`nv sync`")?;
      newvcs::colocated::locked(&ws.root)?;
      // `git pull --rebase` with anything staged is refused by Git, whatever the ref changed: the
      // index would not survive the rebase. Not at a pull that stopped, where adding is the way on.
      if AS_GIT.load(std::sync::atomic::Ordering::Relaxed)
        && workspace::settles_into(&ws.root).is_none()
        && !workspace::staged_apart(&mut store, &ws)?.is_empty()
      {
        eprintln!("error: cannot pull with rebase: Your index contains uncommitted changes.\nerror: Please commit or stash them.");
        exit(128);
      }
      let done = remote::sync(&mut store, &mut ws, AUTHOR)?;
      if let Some(done) = newvcs::colocated::follow(&mut store, &mut ws)? {
        eprintln!("nv: {done}");
      }
      // As `git pull -q`: nothing said of a catching-up that left nobody anything to do.
      let quiet =
        args.iter().any(|a| a == "--quiet") && done.conflicts.is_empty() && done.unstaged.is_empty() && done.moved_under.is_empty();
      if !quiet {
        println!("{} in {:.0} ms", describe(&done, &ws.root), ms(started));
      }
      // Where the conditions run behind writes, they are run on what the sync made as well: where
      // that is a commit of this workspace's put on a newer tip, the committer is told where to
      // hear how they end, so as not to push what nothing ran on.
      newvcs::checks::start_behind(&ws.root);
      if done.conflicts.is_empty() && done.commits > 0 && !workspace::pending(&mut store, &ws)?.is_empty() {
        match newvcs::checks::load(&ws.root).ok().flatten().filter(|c| !c.checks.is_empty()) {
          Some(c) if c.auto => println!("the conditions are run on what the sync made: `nv pending <dir> --wait` says how they end"),
          Some(_) => println!("the conditions have not run on what the sync made: `nv checkpoint <dir>` runs them"),
          None => {}
        }
      }
      // As `git pull` does: a sync that left something for a person does not look like one that did not.
      if !done.conflicts.is_empty() {
        exit(1);
      }
    }
    "fetch" => {
      let (mut ws, mut store) = opened(arg(1)?)?;
      let done = remote::fetch(&mut store, &mut ws)?;
      let name = ws.remote_ref.clone().unwrap_or_default();
      // Named by Git's id, as a push names the tip and `nv git log origin/<ref>` shows it (the
      // thirty-second round's practicality evaluation: nv's id was said, which nothing of Git's
      // takes). Its contents are fetched for it as a push fetches them; a view, which would fetch
      // what is outside it to say an id, says nv's and that it is nv's.
      if ws.prefixes.is_empty() && done.tip.is_some() && !newvcs::colocated::shared(&ws.root) {
        let _ = remote::fetch_for_export(&mut store, &ws);
      }
      let mut short = |id: &Option<newvcs::Id>| match id {
        None => "nothing".to_string(),
        Some(id) => match newvcs::git::git_id_of(&mut store, id) {
          Ok(oid) => hex(&oid)[..7].to_string(),
          Err(_) => format!("{} (nv's id)", &hex(id)[..12]),
        },
      };
      if done.tip == done.was && !args.iter().any(|a| a == "--quiet") {
        println!("nothing new on `{name}`: origin/{name} is at {}, as it was", short(&done.tip));
      } else if !args.iter().any(|a| a == "--quiet") && newvcs::colocated::shared(&ws.root) {
        // Beside Git, `origin/<ref>` is Git's own remote's, and Git has none of these commits until a
        // sync brings them: the tip is named by the Git id its commit will have (dogfooding: the nv
        // id, said to be `origin/main`, sent `nv git show origin/main:<path>` to another commit).
        let commits = if done.commits == 1 { "1 commit".to_string() } else { format!("{} commits", done.commits) };
        let git = match done.tip {
          Some(tip) => newvcs::git::git_id_of(&mut store, &tip).map(|oid| hex(&oid)[..12].to_string())?,
          None => "nothing".to_string(),
        };
        let fetched = if done.commits == 0 {
          format!("`{name}` moved, its commits already in this store")
        } else {
          format!("fetched {commits} of `{name}`")
        };
        println!(
          "{fetched}: its tip is {} (nv's id; Git id {git}), which Git has once `nv sync` brings it; `origin/{name}` in Git is Git's own remote's. Nothing on disk changed",
          done.tip.map_or("nothing".to_string(), |id| hex(&id)[..12].to_string())
        );
      } else if !args.iter().any(|a| a == "--quiet") {
        let commits = if done.commits == 1 { "1 commit".to_string() } else { format!("{} commits", done.commits) };
        let (tip, was) = (short(&done.tip), short(&done.was));
        // Where a sync that stopped brought the commits already, the ref moved all the same: said
        // so, not "fetched 0 commits" as though it had not (seventy-first round).
        let fetched = if done.commits == 0 {
          format!("origin/{name} moved, its commits already in this store")
        } else {
          format!("fetched {commits} of `{name}`")
        };
        println!("{fetched}: origin/{name} is at {tip} (was {was}); nothing on disk changed, `nv sync` puts the workspace on it");
      }
    }
    "fork" => {
      // A directory inside a workspace is not one to fork (eighty-fifth round: it failed on a lock
      // file it could not open).
      if !Path::new(arg(1)?).join(".nv").join("workspace").is_file()
        && let Some(top) = workspace::top_of(Path::new(arg(1)?))
      {
        return Err(format!(
          "{} is inside the workspace {}, and a fork is of a whole workspace: `nv fork {} <new dir>`. Nothing was made",
          arg(1)?,
          top.display(),
          top.display()
        ));
      }
      let watched = newvcs::watch::expected(Path::new(arg(1)?));
      let safe = newvcs::safe::on()?;
      workspace::fork_checked(Path::new(arg(1)?), Path::new(arg(2)?), &|ws| if safe { fork_outside_the_safe_range(ws) } else { Ok(()) })?;
      println!("forked in {:.0} ms", ms(started));
      // The watcher is the workspace's, not the fork's: said, since with none a command given
      // `--recorded` takes only what was reported (twenty-seventh round).
      if watched {
        println!(
          "{} is watched and the fork is not watched: `nv watch {} --start` has it watched, or a command given `--recorded` there takes only the writes reported to it",
          arg(1)?,
          arg(2)?
        );
      }
    }
    "export" => {
      let (ws, mut store) = opened(arg(1)?)?;
      newvcs::colocated::refuse_standing(&ws, "`nv export`")?;
      let base = ws.base.ok_or("the workspace has no commit")?;
      let fetched = remote::fetch_for_export(&mut store, &ws)?;
      if fetched > 0 {
        println!("fetched {fetched} file contents the history needs and this store did not have");
      }
      // A name by itself is a branch's, as it is to `git push`.
      let name = if arg(3)?.starts_with("refs/") { arg(3)?.to_string() } else { format!("refs/heads/{}", arg(3)?) };
      let (oid, written) = git::export(&mut store, &base, Path::new(arg(2)?), &name)?;
      println!("{} at {} ({written} git objects written) in {:.0} ms", arg(3)?, hex(&oid), ms(started));
    }
    "adopt" if (2..args.len()).any(|i| args[i + 1..].contains(&args[i])) => {
      return Err("nv adopt: an option is given twice: nothing was touched".into());
    }
    "adopt" if args[2..].iter().any(|a| a == "--undo") => {
      println!("{}", newvcs::colocated::unadopt(Path::new(arg(1)?), args[2..].iter().any(|a| a == "--drop"))?)
    }
    "adopt" if args[2..].iter().any(|a| a == "--drop") => {
      return Err("nv adopt: `--drop` is said of `--undo` only: `nv adopt <dir> --undo --drop`".into());
    }
    "adopt" => println!("{}", newvcs::colocated::adopt(Path::new(arg(1)?))?),
    "shell-init" => print!("{}", newvcs::colocated::SHELL_INIT),
    "safe" => {
      let to = match args.get(1).map(String::as_str) {
        None => None,
        Some("on") => Some(true),
        Some("off") => Some(false),
        Some(other) => return Err(format!("`nv safe` takes on or off, not `{other}`: nothing was changed")),
      };
      println!("{}", if newvcs::safe::set(to)? { "on" } else { "off" });
    }
    "name" => {
      let mut store = Store::open(Path::new(arg(1)?))?;
      let commit = store.resolve(arg(3)?).ok_or_else(|| format!("unknown revision `{}`", args[3]))?;
      newvcs::links::name(&store, arg(2)?, commit)?;
    }
    "names" => {
      let store = Store::open(Path::new(arg(1)?))?;
      let names = newvcs::links::names(&store);
      for (name, id) in &names {
        println!("{name} {}", hex(id));
      }
      println!("everything {}", hex(&newvcs::links::everything(&names)));
    }
    "link" => {
      let (mut ws, mut store) = opened(arg(1)?)?;
      newvcs::colocated::refuse_standing(&ws, "`nv link`")?;
      let sub = args.get(4).map_or("", String::as_str);
      let (paths, finished) = newvcs::links::link(&mut store, &mut ws, arg(2)?, arg(3)?, sub, AUTHOR)?;
      // One cut short and finished now wrote what it wrote before this one looked (forty-third
      // round: "0 paths", as if nothing had been done).
      if finished && paths == 0 {
        println!("finished the change that was cut short: {} is linked to {}, in {:.1} ms", arg(2)?, arg(3)?, ms(started));
      } else {
        println!("linked {} to {}: {paths} paths, in {:.1} ms", arg(2)?, arg(3)?, ms(started));
      }
    }
    "unlink" => {
      let (mut ws, mut store) = opened(arg(1)?)?;
      newvcs::colocated::refuse_standing(&ws, "`nv unlink`")?;
      newvcs::links::unlink(&mut store, &mut ws, arg(2)?, AUTHOR)?;
      println!("{} is no longer linked: its files stay, as files of this repository", arg(2)?);
    }
    "links" => {
      let (mut ws, mut store) = opened_looking(arg(1)?)?;
      if args.get(2).is_some_and(|a| a == "--update") {
        newvcs::colocated::refuse_standing(&ws, "`nv links --update`")?;
        for (path, paths) in newvcs::links::update(&mut store, &mut ws, AUTHOR)? {
          println!("{path}: {paths} paths");
        }
      } else {
        for s in newvcs::links::links(&mut store, &ws)? {
          let how = match (s.known, s.as_linked, s.up_to_date) {
            (false, _, _) => "that repository is not in this store: nothing to compare with".to_string(),
            (_, here, there) => {
              format!("{}, {}", if here { "as linked" } else { "changed here" }, if there { "up to date" } else { "behind" })
            }
          };
          println!("{}\t{}@{} {}\t{how}", s.link.path, s.link.name, &hex(&s.link.commit)[..12], s.link.sub);
        }
      }
    }
    "stats" => print_stats(&Store::open(Path::new(arg(1)?))?),
    _ => return Err(USAGE.to_string()),
  }
  Ok(())
}

/// What the server merged of a push, and with whose commits: as a sync that merged says, the
/// message of a commit put on them was written before them. The commit is on the ref, so there is
/// no writing it again; what it left unsaid is for the next commit to say.
fn merged_on_server(done: &remote::Pushed) -> String {
  let mut text = format!("merged on the server (merge=union): {}", done.merged_on_server.join(", "));
  if !done.merged_with.is_empty() {
    text.push_str(&format!(
      "; merged with what these commits did: {}. Your commit's message was written before them",
      done.merged_with.join("; ")
    ));
  }
  text
}

/// `1 commit`, `2 commits`.
fn counted(n: usize, what: &str) -> String {
  if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

/// Whether the command was asked for in Git's words (`nv git pull --rebase`), and should say what
/// comes next in them.
static AS_GIT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The sync a publish makes on the way. Where the ref and the commits changed a path in ways
/// that are not text to merge (a file gone on one side and edited on the other), the sync
/// touches nothing and says to commit, which a writer whose commits the conditions make does
/// not do. To a publish that is a stop for the writer, as a clash is: exit 1, the commits kept,
/// and the way on in the commands such a writer has.
fn caught_up(store: &mut Store, ws: &mut Workspace) -> Result<remote::Synced> {
  let why = match remote::sync(store, ws, AUTHOR) {
    Ok(synced) => return Ok(synced),
    Err(why) => why,
  };
  // Beside Git a publish rebuilds nothing, and the writer there commits: the sync's own words.
  let Some(paths) = remote::unmergeable(&why).filter(|_| !newvcs::colocated::shared(&ws.root)) else { return Err(why) };
  println!("{paths}");
  let name = ws.remote_ref.as_deref().unwrap_or("<ref>");
  // Who commits it: the conditions, where the workspace declares some and has what passes them
  // committed (`[commit] each`). Where it declares none `nv checkpoint` has nothing to run and
  // says so, and where they only run it commits nothing: there the writer commits.
  // And where the file that declares them is itself one of the paths, what it says here is not
  // what it says once it is as the ref has it (gone, it declares none): the writer commits.
  let theirs = paths.rsplit(": ").next().is_some_and(|named| named.split(", ").any(|path| path == "nv.toml"));
  let conditions =
    !theirs && newvcs::checks::load(&ws.root).ok().flatten().is_some_and(|config| !config.checks.is_empty() && config.commit_each);
  let committed = if conditions { "have that committed (`nv checkpoint <dir>`)" } else { "commit that (`nv commit <dir> <message>`)" };
  eprintln!(
    "nv: the commits are made, and not pushed, and nothing was touched. To go on: `nv fetch <dir>`, then make each of those paths what the ref has (`nv git show origin/{name}:<path> > <path>`, or remove the path where the ref has none), {committed}, and `nv publish` again; the change is then made again, on top. Or set the unpushed work aside with `nv restore <dir> pushed`, which says under which id it is kept."
  );
  exit(1);
}

fn describe(s: &remote::Synced, root: &Path) -> String {
  // A path named both as put back as the ref has it and as left as the writer's: one of the two is
  // what is on disk, and only that one is said (seventy-ninth round: the two told the writer to do
  // opposite things of one file). A regular file there is the ref's, put back.
  let both: Vec<&String> = s.put_back.iter().filter(|p| s.stood_over.contains(p)).collect();
  let is_file = |path: &String| std::fs::symlink_metadata(root.join(path)).is_ok_and(|meta| meta.is_file());
  let put_back: Vec<String> = s.put_back.iter().filter(|p| !both.contains(p) || is_file(p)).cloned().collect();
  let stood_over: Vec<String> = s.stood_over.iter().filter(|p| !both.contains(p) || !is_file(p)).cloned().collect();
  let nothing = s.commits == 0
    && s.written == 0
    && s.removed == 0
    && s.contents_fetched == 0
    && s.outside_view == 0
    && s.merged == 0
    && s.moved_under.is_empty()
    && s.unstaged.is_empty()
    && s.stood_over.is_empty()
    && s.stood_over_removed.is_empty()
    && s.saved_while_writing.is_empty()
    && s.written_late.is_empty()
    && s.put_back.is_empty()
    && s.edit_taken_back.is_empty()
    && s.undone_by_git.is_empty()
    && s.taken_back.is_empty();
  if nothing && s.conflicts.is_empty() && s.cancelled == 0 && s.superseded == 0 && s.folded <= 1 && s.before.is_none() {
    return if s.finished {
      "finished the sync that was cut short: it had brought everything, and nothing else came from the ref".to_string()
    } else {
      "nothing else came from the ref".to_string()
    };
  }
  let mut text = format!(
    "{}caught up {}: {} files written, {} removed, {} contents fetched, {} changes outside the view left alone",
    if s.finished { "finished the sync that was cut short; " } else { "" },
    counted(s.commits, "commit"),
    s.written,
    s.removed,
    s.contents_fetched,
    s.outside_view
  );
  if s.merged > 0 {
    text.push_str(&format!("; {} files both sides changed were merged", s.merged));
  }
  if !s.moved_under.is_empty() {
    text.push_str(&format!(
      "\nyour commit is now on top of commits that change the same files: {}. Its message was written before them: what it says of what was there may not hold (`nv rebuild` writes it again{})",
      s.moved_under.join("; "),
      if s.conflicts.is_empty() { "" } else { ", once the files below are settled and committed" }
    ));
  }
  // An edit not committed, put back on top, may have taken the lines both changed with it: such
  // a file holds no markers, and is said to hold none (sixteenth round: told it held both versions).
  // Merged from where the file was before the commit, the edit and the ref's change: what is on
  // disk is that merge, which is what was left there only where the edit made the lines the
  // ref's. Where the edit put back what the commit had changed, the ref's lines are there
  // (thirty-second round: it said "what is on disk is what you left there", and it was not).
  let (marked, unmarked): (Vec<&String>, Vec<&String>) = s.conflicts.iter().partition(|path| {
    newvcs::workspace::regular_file_at(root, path.as_bytes())
      .is_some_and(|bytes| newvcs::drivers::holds_a_marker(root, path.as_bytes(), &bytes))
  });
  let holding = match (marked.is_empty(), unmarked.is_empty()) {
    (false, true) => "Each holds both versions between <<<<<<< and >>>>>>> markers".to_string(),
    (true, _) => format!(
      "{} no markers: the edit not committed, merged with the ref's change from where the file was before your commit, left no clash in the lines both changed; what is on disk is that merge, which has the ref's lines where your edit put back what your commit had changed",
      if unmarked.len() == 1 { "It has" } else { "They have" }
    ),
    (false, false) => format!(
      "{} hold both versions between <<<<<<< and >>>>>>> markers; {} no markers, since the edit not committed, merged with the ref's change from where the file was before your commit, left no clash in the lines both changed (what is on disk is that merge)",
      marked.iter().map(|p| p.as_str()).collect::<Vec<_>>().join(", "),
      unmarked.iter().map(|p| format!("{p} has")).collect::<Vec<_>>().join(", ")
    ),
  };
  if !s.conflicts.is_empty() {
    text.push_str(&format!(
      "\nboth sides changed the same lines of: {}\n{holding}{}. {}",
      s.conflicts.join(", "),
      // Where the clash was with edits not committed, no commit was put on the tip to leave them out of.
      if newvcs::workspace::settles_into(root).is_some() { ", and each is left out of the commit put on the ref's tip" } else { "" },
      if newvcs::checks::load(root).ok().flatten().is_some_and(|c| c.commit_each) && s.folded > 1 {
        "Edit them: once the conditions pass on them, they complete the commit of yours put on the tip, under its message. Then `nv push`."
      } else if newvcs::checks::load(root).ok().flatten().is_some_and(|c| c.commit_each) {
        "Edit them: once the conditions pass on them, each commit of yours that changed them gets its own version of them, with what the settling brought in, and the last of them the settled one (one whose own version does not merge clean is one commit with the next, under the lines of both; where you have none, they are a commit of their own; `nv pending` lists what each is held out of). Then `nv push`."
      } else if AS_GIT.load(std::sync::atomic::Ordering::Relaxed) && newvcs::workspace::settles_into(root).is_some() {
        if s.folded > 1 {
          "Edit them and `git add` them, then `git rebase --continue`: they complete the commit of yours put on the tip, under its message, or under a new one given with `git commit -m <message>` instead. Then `git push`."
        } else {
          "Edit them and `git add` them, then `git rebase --continue`: they complete the commit of yours that changed them last, under its message, or under a new one given with `git commit -m <message>` instead; each earlier commit of yours that changed them gets its own version of them. Then `git push`."
        }
      } else if newvcs::colocated::shared(root) && newvcs::workspace::settles_into(root).is_some() {
        // Beside Git, settling is Git's: the commit it is on, amended, where that is the one the
        // files were held out of (dogfooding: `nv commit` with no message was advised, and refused).
        match Workspace::open(root) {
          Ok(ws) if ws.base.is_some() && ws.base == newvcs::workspace::settles_into(root) => format!(
            "Edit them and `git add` them, then `{}`: Git is on the commit of yours that changed them last, and they complete it, under its message. Then `nv push`.",
            newvcs::workspace::git_settling_commit(&ws, true)
          )
          .leak(),
          Ok(ws) => format!(
            "Edit them, `git add` them and `{}`: the commit of yours that changed them last is not the one Git is on, and keeps what else it changed. Then `nv push`.",
            newvcs::workspace::git_settling_commit(&ws, false)
          )
          .leak(),
          Err(_) => "Edit them, `git add` them and `git commit`, then `nv push`.",
        }
      } else {
        if newvcs::workspace::settles_into(root).is_some() && s.folded > 1 {
          "Edit them, then `nv commit <dir>` with no message: they complete the commit of yours put on the tip, under its message. Then `nv push`."
        } else if newvcs::workspace::settles_into(root).is_some() {
          "Edit them, then `nv commit <dir>` with no message: each commit of yours that changed them gets its own version of them, with what the settling brought in, and the last of them the settled one, each under its message (one whose own version does not merge clean is one commit with the next, under the lines of both; `nv pending` lists what each is held out of). Then `nv push`."
        } else {
          "Edit them, then `nv commit <dir> <message>` and `nv push`."
        }
      }
    ));
  }
  if s.cancelled > 0 {
    text.push_str(&format!(
      "\n{} commits made here and not yet pushed undid each other: there was nothing of them to put on the ref, and they are not on it",
      s.cancelled
    ));
  }
  if !put_back.is_empty() {
    text.push_str(&format!(
      "\nremoved here since the sync was cut short, and changed on the ref: {}. Put back as the ref has it: remove it again to remove it, with what the ref brought",
      put_back.join(", ")
    ));
  }
  if !s.edit_taken_back.is_empty() {
    text.push_str(&format!(
      "\nchanged here and not committed, and taken back since the sync was cut short to what was committed: {}. That is no change of yours there, so the ref's change is written (what was there is the committed version)",
      s.edit_taken_back.join(", ")
    ));
  }
  if !s.undone_by_git.is_empty() {
    text.push_str(&format!(
      "\nwritten by the sync cut short, and taken back since to what it was before (by an edit, or by Git's commands that took it in and out again), with nothing of yours left in it: {}. That is no change of yours there, so the ref's change is written",
      s.undone_by_git.join(", ")
    ));
  }
  if !s.taken_back.is_empty() {
    text.push_str(&format!(
      "\ntaken back on the ref, as the commits made again in place of ones pushed take them back: {} (`nv restore <dir> before-sync` goes back to before this sync)",
      s.taken_back.join(", ")
    ));
  }
  if s.superseded > 0 {
    text.push_str(&format!(
      "\n{} commits made here and not yet pushed are dropped: what they come to with the commits after them, the ref already has, under commits of its own",
      s.superseded
    ));
  }
  if s.folded > 1 {
    text.push_str(&format!(
      "\n{} commits made here and not yet pushed are now one commit on top of the ref's, under the lines of all of them",
      s.folded
    ));
  }
  if !s.unstaged.is_empty() {
    let kept = s.unstaged_kept.map(|id| format!("; what was staged of them is kept as {}", hex(&id))).unwrap_or_default();
    text.push_str(&format!(
      "\nunstaged, as the ref changed them since they were added: {}. What is on disk is merged with what the ref brought, and is to be added again{kept}",
      s.unstaged.join(", ")
    ));
  }
  if !stood_over.is_empty() {
    text.push_str(&format!(
      "\nchanged here while the sync was cut short, and not to be merged with what the ref brought: {}. Each is left as it is on disk, a change not committed on top of the ref's: commit it to keep it, or `nv git restore <path>` (`git restore <path>` beside Git) to take the ref's, where a directory or a link of yours that stands at the path, or a file of yours where one of its directories should be, is moved away first",
      stood_over.join(", ")
    ));
  }
  if !s.saved_while_writing.is_empty() {
    text.push_str(&format!(
      "\nsaved here while the sync wrote, and not to be merged with what the ref brought: {}. Each is left as it is on disk, a change not committed on top of the ref's: commit it to keep it, or `nv git restore <path>` (`git restore <path>` beside Git) to take the ref's, where a directory or a link of yours that stands at the path, or a file of yours where one of its directories should be, is moved away first",
      s.saved_while_writing.join(", ")
    ));
  }
  if let Some(kept) = s.written_late_kept {
    text.push_str(&format!(
      "\nwritten to while the sync wrote over them, after they were looked at: {}. What reached them then is in no file now: it is kept in state {}, which stands where the workspace stood before this sync (`nv checkout <store> {} <new-dir>` writes its files out in a directory of their own)",
      s.written_late.join(", "),
      &hex(&kept)[..12],
      hex(&kept)
    ));
  }
  if !s.stood_over_removed.is_empty() {
    text.push_str(&format!(
      "\nremoved on the ref, and changed here while the sync was cut short: {}. Each is left as it is on disk, a file the ref does not have and a change not committed: commit it to keep it, or remove it (`rm <path>`) to take the ref's removal; one moved is kept where it went, and an edit of it is made again there",
      s.stood_over_removed.join(", ")
    ));
  }
  // Finished, a sync cut short goes as far as it was going when it began: where the ref went on
  // since, that is said, with what takes it in (thirty-second round: it stopped short unsaid).
  if s.ref_ahead > 0 {
    text.push_str(&format!(
      "\nthe sync finished goes to where the ref was when it began, and the ref has {} more since, not taken in: once the files above are settled and committed, `nv sync <dir>` takes {} in",
      counted(s.ref_ahead, "commit"),
      if s.ref_ahead == 1 { "it" } else { "them" }
    ));
  }
  if s.before.is_some() {
    // Undoing a sync is refused while a push is not heard back from (thirty-seventh round: it was
    // offered, and then refused).
    if Workspace::open(root).is_ok_and(|ws| workspace::unheard_push(&ws).is_some()) {
      text.push_str("
the workspace as it was before is kept: `nv restore <dir> before-sync` undoes this catching-up once the last push from here is heard back from (`nv push <dir>` hears back)");
    } else {
      text.push_str(
        "
the workspace as it was before is kept: `nv restore <dir> before-sync` undoes this catching-up, files and all",
      );
    }
  }
  text
}

/// A revision `nv checkout` does not know, and what it would take: the store's refs by name, or a
/// commit's id in full (dogfooding: the short id `git log` prints was refused with no more said).
fn unknown_revision(store: &Store, rev: &str) -> String {
  let mut names: Vec<String> = store.refs_under("").into_iter().map(|(name, _)| name).collect();
  names.sort();
  let named = if names.is_empty() { "none".to_string() } else { names.join(", ") };
  format!(
    "unknown revision `{rev}`: a commit is named by a ref of the store ({named}), or by its id in full, Git's (40 digits) or nv's (64)"
  )
}

fn print_stats(store: &Store) {
  let s = store.stats;
  let on_disk = |name: &str| std::fs::metadata(PathBuf::from(&store.dir).join(name)).map_or(0, |m| m.len()) as f64 / 1e6;
  println!(
    "store: {} objects ({} as deltas), {:.1} MB raw, {:.1} MB in the segment, {:.1} MB of git ids, {:.1} MB of derived roots",
    s.objects,
    s.deltas,
    s.raw_bytes as f64 / 1e6,
    on_disk("objects.seg").max(s.stored_bytes as f64 / 1e6),
    on_disk("git.map"),
    on_disk("roots.map"),
  );
  for (name, [count, raw, stored]) in ["full blobs", "delta blobs", "trees", "commits"].iter().zip(s.by_class) {
    println!("  {name:<12} {count:>8} objects {:>9.1} MB raw {:>8.1} MB stored", raw as f64 / 1e6, stored as f64 / 1e6);
  }
}

/// What a server said of tokens for Git's readers it could not yet confirm revoked: they may
/// still fetch from the mirror until its alarm revokes them, or they expire within the hour.
fn still_fetching(unconfirmed: u64, whose: &str) -> String {
  format!(
    "{unconfirmed} token{} for Git's readers {whose} was handed may still fetch from the mirror: Artifacts did not confirm the revoke, which the server tries again until it does, or the token expires (an hour at most)",
    if unconfirmed == 1 { "" } else { "s" }
  )
}

/// A repository on a server and a ref of it, as given on the command line: held to their forms.
fn server_ref<'a>(url: &'a str, name: &'a str) -> Result<(&'a str, &'a str)> {
  let url = url.trim_end_matches('/');
  let named = url
    .strip_prefix("http://")
    .or_else(|| url.strip_prefix("https://"))
    .map(|rest| rest.split('/').filter(|part| !part.is_empty()).count());
  if named != Some(3) {
    return Err(format!("`{url}` is not a repository on a server: http://host/<owner>/<repo>"));
  }
  if !newvcs::ref_name_ok(name) {
    return Err(format!(
      "`{name}` is not a name for a ref: letters, digits, `-`, `_`, `.` and `/`, as Git takes a branch's name (no part that begins with `.` or ends in `.lock`, no `..`, not `HEAD`)"
    ));
  }
  Ok((url, name))
}

/// Every command but `git` and `hook`: how many arguments it takes besides options, and its options.
const COMMANDS: &[(&str, usize, usize, &[&str])] = &[
  ("import", 2, 4, &[]),
  ("verify", 1, 1, &[]),
  ("mirror", 2, 2, &[]),
  ("recover", 2, 2, &[]),
  ("checkout", 3, usize::MAX, &[]),
  ("status", 1, 1, &["--unrecorded"]),
  ("record", 2, usize::MAX, &[]),
  ("snapshot", 1, 1, &["--recorded", "--tracked"]),
  ("commit", 1, 2, &["--recorded", "--tracked", "--no-checks"]),
  ("checkpoint", 1, 1, &["--until-still"]),
  ("take", 2, 2, &["--try"]),
  ("note", 2, 2, &[]),
  ("tell", 2, 2, &[]),
  ("inbox", 1, 1, &[]),
  ("trust", 1, 1, &[]),
  ("publish", 1, 2, &["--message"]),
  ("pending", 1, 1, &["--wait"]),
  ("rebuild", 3, usize::MAX, &[]),
  ("watch", 1, 1, &["--start", "--stop", "--status"]),
  ("log", 1, 1, &[]),
  ("restore", 2, 2, &["--recorded", "--tracked"]),
  ("mark", 2, 2, &["--recorded", "--tracked"]),
  ("since", 2, 2, &["--recorded", "--tracked"]),
  ("agent-init", 1, 1, &[]),
  ("remote", 3, 3, &[]),
  ("clone", 2, usize::MAX, &[]),
  ("key", 1, 1, &["--forget"]),
  ("keys", 1, 1, &[]),
  ("grant", 3, 4, &[]),
  ("team", 2, 5 + 256, &[]),
  ("issue", 2, 6, &[]),
  ("pr", 2, 6, &[]),
  ("revoke", 2, 2, &[]),
  ("push", 1, 1, &["--no-sync", "--quiet", "--flatten"]),
  ("sync", 1, 1, &["--quiet"]),
  ("fetch", 1, 1, &["--quiet"]),
  ("fork", 2, 2, &[]),
  ("export", 3, 3, &[]),
  ("adopt", 1, 1, &["--undo", "--drop"]),
  ("check", 1, 1, &[]),
  ("reconcile", 1, 1, &[]),
  ("shell-init", 0, 0, &[]),
  ("safe", 0, 1, &[]),
  ("name", 3, 3, &[]),
  ("names", 1, 1, &[]),
  ("link", 3, 4, &[]),
  ("unlink", 2, 2, &[]),
  ("links", 1, 1, &["--update"]),
  ("stats", 1, 1, &[]),
];

/// What `nv help` says: the commands a writer uses every day, each in a line, and where the rest
/// is. A writer reads it first, and carries it through every turn after.
const SHORT: &str = "\
nv: version control for many writers committing often, exchangeable with Git

Every day, in a workspace <dir>:
  nv status <dir>                 what changed since the last commit, recorded or not
  nv commit <dir> [<message>]     commit what is on disk; given no message after a sync
                                  that clashed, complete the commits it held files out of
  nv push <dir>                   send the commits to the ref; refused where it changed them too
  nv sync <dir>                   bring in what the ref took, and your commits on top of it
  nv pending <dir> [--wait]       the commits made here and not pushed, and what each holds
  nv restore <dir> <state>        go back to a recorded state (`before-sync` undoes a sync)
  nv git <command> [<args>]       Git's everyday commands: log, show, diff, status, add, ...;
                                  toward the ref, `nv git push` is nv push, `pull --rebase` nv sync,
                                  `fetch` nv fetch, which changes no file

`nv help <command>` says all of one command, `nv help all` all of them.";

/// The lines of the usage text that are about one command.
fn usage_of(command: &str) -> String {
  let mut lines = USAGE.lines().skip_while(|line| {
    !line.starts_with(&format!("  nv {command}")) || line[5 + command.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '-')
  });
  let first = lines.next().unwrap_or_default();
  std::iter::once(first).chain(lines.take_while(|line| !line.starts_with("  nv "))).collect::<Vec<_>>().join("\n")
}

/// The arguments as the commands expect them (options last), or what is wrong with them.
/// `Ok(None)`: the question was answered here, by printing help.
fn shaped(args: &[String]) -> std::result::Result<Option<Vec<String>>, String> {
  let Some(command) = args.first().map(String::as_str) else { return Err(SHORT.to_string()) };
  match command {
    "help" | "--help" | "-h" => {
      match args.get(1).map(String::as_str) {
        Some(about) if about == "hook" || about == "git" || COMMANDS.iter().any(|(name, ..)| *name == about) => {
          println!("{}", usage_of(about))
        }
        Some("all") => println!("{USAGE}"),
        Some(about) => return Err(format!("nv: `{about}` is not a command. `nv help` lists them.")),
        None => println!("{SHORT}"),
      }
      return Ok(None);
    }
    "version" | "--version" | "-V" => {
      println!("nv {}", env!("CARGO_PKG_VERSION"));
      return Ok(None);
    }
    _ => {}
  }
  let Some((_, least, most, options)) = COMMANDS.iter().find(|(name, ..)| *name == command) else {
    return Err(format!("nv: `{command}` is not a command. `nv help` lists them."));
  };
  let (mut plain, mut given, mut literal) = (vec![command.to_string()], Vec::new(), false);
  for arg in &args[1..] {
    if literal || !arg.starts_with('-') || arg == "-" {
      plain.push(arg.clone());
    } else if arg == "--" {
      literal = true;
    } else if arg == "--help" || arg == "-h" {
      println!("{}", usage_of(command));
      return Ok(None);
    } else if options.contains(&arg.as_str()) {
      given.push(arg.clone());
    } else {
      // Refused, not ignored: `--recoded` for `--recorded` would otherwise quietly do the slow thing.
      let known = if options.is_empty() { "it takes none".to_string() } else { format!("it takes {}", options.join(", ")) };
      // A path that begins with `-` is taken for an option, as by Git: after `--` it is a path.
      let path = if *most == usize::MAX { "; a path that begins with `-` goes after `--`" } else { "" };
      return Err(format!("nv {command}: unknown option `{arg}` ({known}{path})\n{}", usage_of(command)));
    }
  }
  let count = plain.len() - 1;
  if count < *least || count > *most {
    let wanted = if count < *least { "too few arguments" } else { "too many arguments" };
    return Err(format!("nv {command}: {wanted}\n{}", usage_of(command)));
  }
  // `nv publish <dir> [--message <line>]`: a second argument is the line, and only with
  // `--message`; asked here, before anything is opened or waited for (seventy-fourth round: the
  // whole usage, unnamed, after `.nv/checks` and its runner's lock were made).
  if command == "publish" {
    let message = given.iter().any(|option| option == "--message");
    match (plain.get(2), message) {
      (Some(extra), false) => {
        return Err(format!(
          "nv publish: `{extra}` is an argument too many (a line for the last commit goes after --message; `nv help publish` says more)"
        ));
      }
      (None, true) => return Err("`nv publish --message` takes the line to give the last commit".to_string()),
      _ => {}
    }
  }
  if given.iter().filter(|option| *option == "--recorded" || *option == "--tracked").count() > 1 {
    return Err(format!("nv {command}: --recorded and --tracked are two ways of looking; give one\n{}", usage_of(command)));
  }
  plain.extend(given);
  Ok(Some(plain))
}

/// When the process began: a time a command says is the whole of it, the wait for a watcher
/// before `run` included (dogfooding: `nv commit --recorded` said a few milliseconds of a commit
/// that had waited far longer).
static STARTED: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn main() -> ExitCode {
  let code = command();
  workspace::writing_finished();
  code
}

fn command() -> ExitCode {
  STARTED.get_or_init(Instant::now);
  // Output cut short by `| head` is the reader's choice, not a failure to report.
  // SAFETY: called once, before any thread or output exists.
  unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
  // An argument that is not text is not one nv takes, beside Git either: said, and nothing done.
  let mut args: Vec<String> = Vec::new();
  for given in std::env::args_os().skip(1) {
    match given.into_string() {
      Ok(text) => args.push(text),
      Err(given) => {
        let as_git = args.first().is_some_and(|a| a == "git");
        let which = given.to_string_lossy();
        if as_git {
          eprintln!("nv: an argument that is not UTF-8 (`{which}`) is not supported");
        } else {
          eprintln!("nv: an argument is not UTF-8: `{which}`");
        }
        return ExitCode::from(if as_git { 125 } else { 2 });
      }
    }
  }
  // A limit that is not a number is not taken as the default: said, and nothing done.
  if let Some(why) = newvcs::limits::given_wrongly() {
    let as_git = args.first().is_some_and(|a| a == "git");
    eprintln!("{}{why}", if as_git { "fatal: " } else { "nv: " });
    return ExitCode::from(if as_git { 128 } else { 2 });
  }
  // Every command has a limit to how long it runs. A watcher is no command but a process that
  // stays; the step that makes a commit beside Git has its own limit, on Git.
  let stays = args.first().is_some_and(|a| a == "watch") && args.len() == 2;
  if !stays && args.first().is_none_or(|a| a != "publish-step" && a != "condition-step") {
    newvcs::limits::watch_the_clock(&args.iter().take(2).cloned().collect::<Vec<_>>().join(" "));
  }
  // Git's verbs for the ref a workspace pushes to are nv's own push and sync (`toward_the_ref`).
  let (args, exit_as_git) = match toward_the_ref(&args) {
    Ok(Some(nv)) => {
      AS_GIT.store(true, std::sync::atomic::Ordering::Relaxed);
      (nv, true)
    }
    Ok(None) => (args, false),
    Err(why) => {
      eprintln!("nv: {why}");
      return ExitCode::from(125);
    }
  };
  // `nv git …` answers as Git would, exit code and all.
  if args.first().is_some_and(|a| a == "git") {
    return ExitCode::from(newvcs::gitcli::run(&args[1..]) as u8);
  }
  // Not a command for a person: the part of publishing beside Git that runs as its own process.
  if args.first().is_some_and(|a| a == "publish-step") {
    return ExitCode::from(newvcs::colocated::publish_step(&args[1..]) as u8);
  }
  // Not a command for a person either: the guard a condition of a checkpoint runs under.
  if args.first().is_some_and(|a| a == "condition-step") {
    return ExitCode::from(newvcs::checks::condition_step(&args[1..]) as u8);
  }
  // Nor this: what a check run by root starts, as the check's user, to stop what that user left.
  if args.len() == 1 && args[0] == "stop-all-of-this-user" && unsafe { libc::geteuid() } != 0 {
    return ExitCode::from(newvcs::checks::stop_all_of_this_user() as u8);
  }
  // Started by a hook of a commit nv is publishing, on the workspace it is publishing: that
  // publishing holds the workspace, and waiting for it would be waiting for oneself.
  if let Some(publishing) = std::env::var_os("NV_PUBLISHING")
    && let Some(top) = args
      .get(1)
      .and_then(|dir| workspace::top_of(Path::new(dir)))
      .or_else(|| args.first().filter(|a| *a == "hook" || *a == "git").and_then(|_| workspace::top_of(Path::new("."))))
    && std::fs::canonicalize(&top).is_ok_and(|top| top.as_os_str() == publishing)
  {
    eprintln!(
      "nv: this workspace is in the middle of `nv commit`, which started the Git hook this command runs in; nv cannot be used on it from inside that commit"
    );
    return ExitCode::from(2);
  }
  if args.first().is_some_and(|a| a == "hook") {
    if args.get(1).is_some_and(|a| a == "claude") {
      claude_hook();
      return ExitCode::SUCCESS;
    }
    eprintln!("nv hook: the hook of which tool? `nv hook claude` is the one there is\n{}", usage_of("hook"));
    return ExitCode::from(2);
  }
  let args = match shaped(&args) {
    Ok(Some(args)) => args,
    Ok(None) => return ExitCode::SUCCESS,
    Err(why) => {
      eprintln!("{why}");
      return ExitCode::from(2);
    }
  };
  // These answer with an exit code that says how things stand. `check` only looks.
  if args.first().is_some_and(|a| a == "check") {
    newvcs::store::only_looking();
  }
  let told = match args.first().map(String::as_str) {
    Some("check") => args.get(1).map(|dir| newvcs::colocated::check(Path::new(dir))),
    Some("reconcile") => args.get(1).map(|dir| newvcs::colocated::reconcile(Path::new(dir))),
    _ => None,
  };
  if let Some(Ok((code, text))) = &told {
    println!("{text}");
    // Being watched, or meant to be and not, is part of how a workspace stands.
    let dir = Path::new(&args[1]);
    let (watched, expected) = (newvcs::watch::alive(dir), newvcs::watch::expected(dir));
    if args[0] == "check" && (watched || expected) {
      println!("{}", newvcs::watch::status(dir));
    }
    return ExitCode::from(if args[0] == "check" && expected && !watched { 1 } else { *code as u8 });
  }
  if let Some(Err(why)) = told {
    eprintln!("{why}");
    return ExitCode::from(2);
  }
  // A command that trusts reported writes first lets a watcher report the last of them.
  // A watcher that cannot say it has is not trusted to have: the command then looks at every file itself.
  let mut args = args;
  if let Some(top) = args.get(1).filter(|_| args.iter().any(|a| a == "--recorded")).and_then(|dir| workspace::top_of(Path::new(dir)))
    && !newvcs::watch::settle(&top)
  {
    args.retain(|a| a != "--recorded");
  }
  // Nor are they run for a commit that is refused whatever they say.
  if args[0] == "commit"
    && let Some(dir) = args.get(1)
    && let Err(why) = workspace::refuse_unspoken_commit(Path::new(dir), "`nv commit`", true)
  {
    eprintln!("{why}");
    return ExitCode::from(2);
  }
  // A commit where conditions are declared is of a state that passed them. They run before the
  // workspace is held: they can take minutes, and each run holds it only to record and to name.
  if args[0] == "commit"
    && !args.iter().any(|a| a == "--no-checks")
    && let Some(top) = workspace::top_of(Path::new(&args[1]))
  {
    match newvcs::checks::load(&top) {
      Err(why) => {
        eprintln!("{why}");
        return ExitCode::from(2);
      }
      Ok(Some(config)) if !config.checks.is_empty() => match newvcs::checks::run_alone(&top, &config, AUTHOR) {
        Ok(run) if run.passed() => {
          let _ = GATED.set(run.state);
        }
        Ok(run) => {
          eprint!("{}", run.said());
          eprintln!(
            "nv: not committed: the state does not pass the conditions {} declares (`--no-checks` commits it all the same)",
            newvcs::checks::FILE
          );
          return ExitCode::from(1);
        }
        Err(why) => {
          eprintln!("{why}");
          return ExitCode::from(2);
        }
      },
      Ok(_) => {}
    }
  }
  // A publish refused whatever they say is refused before waiting for them (mizchi/newvcs#94).
  if args[0] == "publish"
    && let Some(dir) = args.get(1)
    && let Ok(ws) = Workspace::open(Path::new(dir))
  {
    let refused = workspace::refuse_unspoken_commit(&ws.root, "`nv publish`", false)
      .err()
      .or_else(|| newvcs::colocated::off_branch_refusal(&ws, "`nv publish`", PUBLISH_WOULD));
    if let Some(why) = refused {
      eprintln!("{why}");
      return ExitCode::from(2);
    }
  }
  // Waiting for the watcher and the conditions is done before the workspace is held: both
  // take it to record and to commit.
  if (args[0] == "publish" || args[0] == "pending" && args.iter().any(|a| a == "--wait"))
    && let Some(top) = workspace::top_of(Path::new(&args[1]))
  {
    match newvcs::checks::wait_settled(&top) {
      Ok(line) => {
        let _ = SETTLED.set(line);
      }
      Err(why) => {
        eprintln!("{why}");
        return ExitCode::from(2);
      }
    }
  }
  // One writer at a time in a workspace. A watcher takes the lock for each snapshot instead, not for as long as it runs.
  let _lock = match (args.first().map(String::as_str), args.get(1)) {
    (Some(command), Some(dir)) if command != "watch" && command != "fork" && command != "checkpoint" && command != "take" => {
      match workspace::top_of(Path::new(dir)).map(|top| workspace::lock(&top)) {
        Some(Ok(held)) => Some(held),
        // Another command holds the workspace and did not let go in time: this one does not go
        // ahead without it, which would be two writers at once.
        Some(Err(why)) if why.contains("gave up waiting") => {
          eprintln!("{why}");
          return ExitCode::from(2);
        }
        // A lock file that cannot be made (a read-only `.nv`): the command says what it can and cannot do itself.
        _ => None,
      }
    }
    _ => None,
  };
  // A command that only looks, and may say a great deal, holds the workspace while it reads and
  // not while somebody reads what it says (a pager left open held it against every other
  // command): what it says is kept, and written when the workspace is let go of.
  // `links` without `--update` says how each link stands, and only looks (forty-third round: it
  // wrote the trees of the latest state into the store).
  let lists_links = args.first().is_some_and(|a| a == "links") && !args.iter().any(|a| a == "--update");
  if lists_links || matches!(args.first().map(String::as_str), Some("status" | "since" | "log" | "pending")) {
    newvcs::output::keep();
    newvcs::store::only_looking();
  }
  // `verify` reads the store and writes none of it: what it worked out of the logs is not written
  // back as sorted tables (fifty-ninth round: a fork's tables were rewritten by it). A ready copy
  // that differs is taken away, which is not the store.
  if args.first().is_some_and(|a| a == "verify") {
    newvcs::store::only_looking();
  }
  let done = run(&args);
  // (For a test to have the command's time run out here, with what it found not yet written.)
  newvcs::limits::pause_at("found");
  newvcs::limits::yield_to_a_signal();
  drop(_lock);
  // What it said and could not write is how it ends, where it had otherwise done what was asked.
  let done = match (done, newvcs::output::settle()) {
    (Ok(()), Err(why)) => Err(why),
    (done, _) => done,
  };
  match done {
    Ok(()) => ExitCode::SUCCESS,
    // Git's push says it was refused with 1, as its other failures to do what was asked.
    // A restore that went through but for some files did what it was asked, in part: 1, as a
    // sync that left files to settle, not the 2 of a refusal that did nothing (fiftieth round).
    // So did one cut short half-way, by a full disk say (sixty-ninth round).
    Err(e) if args[0] == "restore" && workspace::restore_did_something(&e) => {
      eprintln!("{e}");
      ExitCode::from(1)
    }
    // And a sync cut short as it wrote (seventy-first round), and one that finished a sync cut
    // short and went no further (seventy-eighth round).
    Err(e)
      if (args[0] == "sync" && e.contains(newvcs::remote::SYNC_CUT_SHORT))
        || (["sync", "push"].contains(&args[0].as_str()) && e.starts_with(newvcs::remote::FINISHED_THEN_STOPPED)) =>
    {
      eprintln!("{e}");
      ExitCode::from(1)
    }
    Err(e) => {
      eprintln!("{e}");
      ExitCode::from(if exit_as_git { 1 } else { 2 })
    }
  }
}

/// `nv git push`, `nv git fetch` and `nv git pull --rebase` in a workspace that pushes to a ref of
/// nv's (`nv remote`), with no Git beside it: the ref is where its work goes, not the repository it
/// was cloned from, and so they are `nv push`, `nv fetch` and `nv sync`, saying what those say. A
/// pull that would merge is not something nv does with a ref: refused, saying what is. `None` for
/// everything else, which `nv git` answers as ever.
fn toward_the_ref(args: &[String]) -> std::result::Result<Option<Vec<String>>, String> {
  let Some(rest) = args.strip_prefix(&["git".to_string()]) else { return Ok(None) };
  let mut rest = rest;
  let mut at = PathBuf::from(".");
  while let [flag, dir, more @ ..] = rest {
    if flag != "-C" {
      break;
    }
    at = at.join(dir);
    rest = more;
  }
  let Some((verb, options)) = rest.split_first() else { return Ok(None) };
  if !matches!(verb.as_str(), "push" | "pull" | "fetch" | "rebase") {
    return Ok(None);
  }
  let Some(root) = workspace::top_of(&at) else { return Ok(None) };
  if newvcs::colocated::shared(&root) {
    return Ok(None);
  }
  let Ok(ws) = workspace::Workspace::open(&root) else { return Ok(None) };
  let (Some(_), Some(ref_name)) = (ws.remote.as_ref(), ws.remote_ref.as_ref()) else { return Ok(None) };
  // The rebase a pull with --rebase began, where its settling waits: finished by committing the
  // settling, under the message of the commit it completes, or undone as the sync is undone.
  if verb == "rebase" {
    let waiting = workspace::undoing(&ws).exists() || workspace::settles_into(&root).is_some() || !workspace::unsettled(&ws).is_empty();
    let dir = root.to_string_lossy().into_owned();
    return match options.iter().map(String::as_str).collect::<Vec<_>>()[..] {
      // What was added completes the commit, as Git's index does: not whatever else the
      // directory holds (thirteenth round).
      ["--continue"] if waiting => Ok(Some(vec!["git".into(), "-C".into(), dir, "commit".into(), "-q".into(), "--no-edit".into()])),
      ["--abort"] if waiting => Ok(Some(vec!["restore".into(), dir, "before-sync".into()])),
      _ => Ok(None),
    };
  }
  let quiet = |o: &str| o == "-q" || o == "--quiet";
  let plain: Vec<&str> = options.iter().map(String::as_str).filter(|o| !quiet(o)).collect();
  let rebase = |o: &str| o == "--rebase" || o == "-r";
  let named: Vec<&str> = plain.iter().copied().filter(|o| !rebase(o) && !o.starts_with('-')).collect();
  let flags: Vec<&str> = plain.iter().copied().filter(|o| o.starts_with('-') && !rebase(o)).collect();
  // Where the work goes: `origin`, and the ref's own name or `HEAD`, or nothing.
  // A name alone is a branch here, as Git takes it: the ref's own name is the work pushed only from
  // the branch of that name (eighty-sixth round: from `main`, `git push origin feat` pushed main's
  // commits to feat, where Git refuses, having no branch feat to push).
  let on =
    std::fs::read_to_string(root.join(".nv").join("git-head")).ok().and_then(|head| head.trim().strip_prefix("ref: ").map(str::to_string));
  let from_its_branch = verb != "push" || on.as_ref().is_none_or(|on| on == ref_name);
  let toward = match named[..] {
    [] | ["origin"] => true,
    ["origin", name] => (name == ref_name && from_its_branch) || name == "HEAD" || name == format!("HEAD:{ref_name}"),
    _ => false,
  };
  let instead = format!(
    "where the workspace pushes to `{ref_name}` on a server of nv's, `nv git push` is `nv push`, `nv git fetch` is `nv fetch` and `nv git pull --rebase` is `nv sync`, which puts the commits made here on the ref's tip"
  );
  if !toward || !flags.is_empty() {
    return Err(format!("`git {} {}` is not supported: {instead}", verb, options.join(" ")));
  }
  let dir = root.to_string_lossy().into_owned();
  match verb.as_str() {
    // Git's push of nothing new changes nothing; nv's own catches up (fourth conformance case).
    "push" if !plain.iter().any(|o| rebase(o)) => {
      let mut nv = vec!["push".to_string(), dir, "--no-sync".into()];
      // Git's -q says nothing of what was pushed, nor of nothing to push (seventh pass).
      if options.iter().any(|o| quiet(o)) {
        nv.push("--quiet".into());
      }
      Ok(Some(nv))
    }
    "fetch" if !plain.iter().any(|o| rebase(o)) => {
      let mut nv = vec!["fetch".to_string(), dir];
      if options.iter().any(|o| quiet(o)) {
        nv.push("--quiet".into());
      }
      Ok(Some(nv))
    }
    "pull" if plain.iter().any(|o| rebase(o)) => {
      // Refused over changes not committed, as Git refuses it, before anything is fetched. Not
      // at a pull that stopped, where what was settled is added and committed, or the pull undone;
      // nor where one was cut short, which this finishes from what it recorded.
      // The notes first: the list of files to settle is cut to those still marked as it is read,
      // which an undo cut short, half way back to before the sync, must not see done.
      let stopped = workspace::undoing(&ws).exists()
        || workspace::arriving(&ws).exists()
        || workspace::settles_into(&root).is_some()
        || !workspace::unsettled(&ws).is_empty();
      if !stopped && let Some(refusal) = newvcs::gitcli::refusal_to_rebase(&root)? {
        eprintln!("{refusal}");
        exit(128);
      }
      let mut nv = vec!["sync".to_string(), dir];
      if options.iter().any(|o| quiet(o)) {
        nv.push("--quiet".into());
      }
      Ok(Some(nv))
    }
    "pull" => Err(format!("`git pull` without --rebase is not supported: it would make a merge commit, which nv does not; {instead}")),
    _ => Err(format!("`git {verb}` is not supported: {instead}")),
  }
}
