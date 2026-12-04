//! nv, run as a writer runs it: workspace `a`, the one the model follows; `b`, the other writer,
//! which pushes what the model has it push and looks at the ref. Each case is a fresh pair on a
//! fresh ref of the local server.
//!
//! The model's file is two lines; on disk it is `L1:<content>`, three lines of `-`, `L2:<content>`,
//! so that Git's merge takes the two lines apart as the model does.
use idealis_connect::tla::{Driver, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Nv {
  nv: PathBuf,
  server: String,
  root: PathBuf,
  case: u32,
  edits: u32,
  others: u32,
  steps: Vec<String>,
  run: String,
}

impl Nv {
  pub fn new() -> Result<Self, String> {
    let nv = std::env::var_os("NV").map(PathBuf::from).ok_or("NV names the nv binary")?;
    let nv = std::fs::canonicalize(&nv).map_err(|e| format!("{}: {e}", nv.display()))?;
    let server = std::env::var("NV_SERVER").map_err(|_| "NV_SERVER names the local server")?;
    let root = std::env::temp_dir().join(format!("nv-stop-conformance-{}", std::process::id()));
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let run = format!("{}-{started}", std::process::id());
    Ok(Self { nv, server, root, case: 0, edits: 0, others: 0, steps: Vec::new(), run })
  }

  fn dir(&self, who: &str) -> PathBuf {
    self.root.join(format!("case-{}", self.case)).join(who)
  }

  /// A command in a workspace, stopped after two minutes; its exit and what it said.
  fn run(&self, who: &str, die: Option<String>, args: &[&str]) -> Result<(Option<i32>, String), String> {
    let mut command = Command::new("timeout");
    command.arg("120").arg(&self.nv).args(args).current_dir(self.dir(who));
    for (key, value) in [
      ("GIT_AUTHOR_NAME", who),
      ("GIT_AUTHOR_EMAIL", "w@example.com"),
      ("GIT_COMMITTER_NAME", who),
      ("GIT_COMMITTER_EMAIL", "w@example.com"),
    ] {
      command.env(key, value);
    }
    command.env_remove("NV_DIE_AT");
    if let Some(point) = die {
      command.env("NV_DIE_AT", point);
    }
    let out = command.output().map_err(|e| e.to_string())?;
    Ok((out.status.code(), String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)))
  }

  fn sh(&self, at: &Path, script: &str) -> Result<String, String> {
    let out = Command::new("sh").arg("-c").arg(script).current_dir(at).env("NV", &self.nv).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
      return Err(format!("{script}: {}", String::from_utf8_lossy(&out.stderr)));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
  }

  /// A writer writing line `l`: the file as the model has it, with that line `content` in place of
  /// whatever it held, both versions included, and the other line as it was.
  fn write_line(&self, who: &str, l: usize, content: &str) -> Result<(), String> {
    let file = self.dir(who).join("f");
    let parsed = parse(&std::fs::read_to_string(&file).map_err(|e| e.to_string())?)?;
    let Value::List(lines) = &parsed else { return Err("not the model's file".into()) };
    let mut lines = lines.clone();
    lines[l - 1] = self::content(content)?;
    let text = lines.iter().enumerate().map(|(i, line)| render(i + 1, line)).collect::<Result<Vec<_>, _>>()?.join("-\n-\n-\n");
    std::fs::write(&file, text).map_err(|e| e.to_string())
  }

  fn observe(&self) -> Result<Value, String> {
    let a = self.dir("a");
    let disk = parse(&std::fs::read_to_string(a.join("f")).map_err(|e| e.to_string())?).map_err(|e| format!("a/f: {e}"))?;
    let (_, head_text) = self.run("a", None, &["git", "show", "HEAD:f"])?;
    let head = parse(&head_text).map_err(|e| format!("HEAD:f: {e}"))?;
    // What a commit of the index would hold: HEAD's file with what is staged applied.
    let (_, cached) = self.run("a", None, &["git", "diff", "--cached"])?;
    let staged = if cached.trim().is_empty() {
      head.clone()
    } else {
      let scratch = self.root.join("staged");
      let _ = std::fs::remove_dir_all(&scratch);
      std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
      std::fs::write(scratch.join("f"), &head_text).map_err(|e| e.to_string())?;
      std::fs::write(scratch.join("patch"), &cached).map_err(|e| e.to_string())?;
      self.sh(&scratch, "git apply patch")?;
      parse(&std::fs::read_to_string(scratch.join("f")).map_err(|e| e.to_string())?).map_err(|e| format!("staged: {e}"))?
    };
    let (_, status) = self.run("a", None, &["git", "status", "-sb"])?;
    let commits = status
      .lines()
      .next()
      .and_then(|line| line.split("[ahead ").nth(1))
      .and_then(|rest| rest.split([']', ',']).next())
      .and_then(|n| n.parse::<u64>().ok())
      .unwrap_or(0);
    let meta = |name: &str| std::fs::read(a.join(".nv").join(name)).is_ok_and(|bytes| !bytes.is_empty());
    // What nv says is still to be settled, as a writer asks it (nv forgets a file that no longer
    // holds both versions when it is asked, not when the file is written).
    let (_, unmerged) = self.run("a", None, &["git", "diff", "--name-only", "--diff-filter=U"])?;
    let noted = if a.join(".nv/arriving").exists() {
      "arrive"
    } else if a.join(".nv/undoing").exists() {
      "undo"
    } else {
      "none"
    };
    self.run("b", None, &["git", "fetch", "-q"])?;
    let (_, ref_text) = self.run("b", None, &["git", "show", "origin/main:f"])?;
    Ok(Value::Record(vec![
      ("commits".into(), Value::Int(commits.to_string())),
      ("disk".into(), disk),
      ("head".into(), head),
      ("noted".into(), Value::String(noted.into())),
      ("ref".into(), parse(&ref_text).map_err(|e| format!("ref: {e}"))?),
      ("staged".into(), staged),
      ("stopped".into(), Value::Bool(meta("incomplete"))),
      ("unsettled".into(), Value::Bool(!unmerged.trim().is_empty())),
    ]))
  }
}

/// What went wrong, in full in a file beside the build, and short as idealis takes a reason.
fn told(e: &str) -> String {
  let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/last-error.txt");
  let _ = std::fs::write(&file, format!("{e}\n"));
  let first = e.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().chars().take(120).collect::<String>();
  format!("{first} (all of it in target/last-error.txt)")
}

/// A content of the model: `<<"a", 1>>` for `a1`, `<<"i", 0>>` for what everyone started with.
fn content(text: &str) -> Result<Value, String> {
  let (who, n) = text.split_at(1);
  let n: u64 = n.parse().map_err(|_| format!("not a content: {text}"))?;
  Ok(Value::List(vec![Value::String(who.into()), Value::Int(n.to_string())]))
}

/// A line of the model's file as nv writes it: `L1:a1`, or both versions between a sync's markers.
fn render(l: usize, line: &Value) -> Result<String, String> {
  let plain = |v: &Value| match v {
    Value::List(parts) => match &parts[..] {
      [Value::String(who), Value::Int(n)] => Ok(format!("L{l}:{who}{n}\n")),
      _ => Err(format!("not a content: {v}")),
    },
    _ => Err(format!("not a content: {v}")),
  };
  match line {
    Value::List(parts) if matches!(parts.first(), Some(Value::String(m)) if m == "M") => {
      Ok(format!("<<<<<<< yours\n{}=======\n{}>>>>>>> theirs\n", plain(&parts[1])?, plain(&parts[2])?))
    }
    other => plain(other),
  }
}

/// The two lines of the file, a line with both versions as `<<"M", ours, theirs>>`.
fn parse(text: &str) -> Result<Value, String> {
  let mut lines: [Option<Value>; 2] = [None, None];
  let mut block: Option<(Vec<(usize, Value)>, Vec<(usize, Value)>, bool)> = None;
  for line in text.lines() {
    if line.starts_with("<<<<<<<") {
      block = Some((vec![], vec![], false));
    } else if line.starts_with("=======") {
      if let Some(b) = block.as_mut() {
        b.2 = true;
      }
    } else if line.starts_with(">>>>>>>") {
      let (ours, theirs, _) = block.take().ok_or_else(|| format!("a block's end with no start:\n{text}"))?;
      for l in 1..=2 {
        let o = ours.iter().find(|(n, _)| *n == l).map(|(_, v)| v.clone());
        let t = theirs.iter().find(|(n, _)| *n == l).map(|(_, v)| v.clone());
        match (o, t) {
          (Some(o), Some(t)) => lines[l - 1] = Some(Value::List(vec![Value::String("M".into()), o, t])),
          (None, None) => {}
          _ => return Err(format!("a block with line {l} on one side only:\n{text}")),
        }
      }
    } else if let Some((l, rest)) = line.strip_prefix('L').and_then(|rest| rest.split_once(':')) {
      let l: usize = l.parse().map_err(|_| format!("not a line: {line}"))?;
      let value = content(rest)?;
      match block.as_mut() {
        Some((ours, _, false)) => ours.push((l, value)),
        Some((_, theirs, true)) => theirs.push((l, value)),
        None => lines[l - 1] = Some(value),
      }
    }
  }
  let [Some(one), Some(two)] = lines else { return Err(format!("not the model's file:\n{text}")) };
  Ok(Value::List(vec![one, two]))
}

impl Driver for Nv {
  fn reset(&mut self) -> Result<Value, String> {
    self.start().map_err(|e| told(&format!("starting case {}:\n{e}", self.case)))
  }

  fn step(&mut self, action: &Value) -> Result<Value, String> {
    self.steps.push(action.to_string());
    let steps = self.steps.join(", ");
    self.act(action).map_err(|e| told(&format!("after {steps}:\n{e}")))
  }
}

impl Nv {
  /// A fresh pair of workspaces on a fresh ref, `a` having started it and `b` having synced.
  fn start(&mut self) -> Result<Value, String> {
    self.case += 1;
    (self.edits, self.others) = (0, 0);
    self.steps.clear();
    let at = self.root.join(format!("case-{}", self.case));
    std::fs::create_dir_all(&at).map_err(|e| e.to_string())?;
    // A ref of its own: the process's id and the time it started, as the server keeps refs across
    // restarts of the machine, and ids come again.
    let url = format!("{}/t/stop-conformance-{}-{}", self.server.trim_end_matches('/'), self.run, self.case);
    self.sh(
      &at,
      &format!(
        "git init -q -b main seed && cd seed && printf 'L1:i0\\n-\\n-\\n-\\nL2:i0\\n' > f && git add f && git -c user.name=s -c user.email=s@example.com commit -qm init && cd .. \
         && $NV git clone -q seed a && $NV remote a {url} main >/dev/null && (cd a && $NV push . >/dev/null) \
         && $NV git clone -q seed b && $NV remote b {url} main >/dev/null && (cd b && $NV sync . >/dev/null)"
      ),
    )?;
    self.observe()
  }

  fn act(&mut self, action: &Value) -> Result<Value, String> {
    let Value::List(parts) = action else { return Err(format!("not a command: {action}")) };
    let word = |i: usize| match parts.get(i) {
      Some(Value::String(s)) => Some(s.clone()),
      _ => None,
    };
    let number = |i: usize| match parts.get(i) {
      Some(Value::Int(n)) => n.parse::<usize>().ok(),
      _ => None,
    };
    let die = |prefix: &str| word(1).filter(|d| d != "none").map(|d| format!("{prefix}-{d}"));
    match word(0).as_deref() {
      Some("edit") => {
        self.edits += 1;
        self.write_line("a", number(1).ok_or("edit names a line")?, &format!("a{}", self.edits))?;
      }
      Some("other") => {
        self.others += 1;
        self.run("b", None, &["git", "pull", "--rebase", "-q"])?;
        self.write_line("b", number(1).ok_or("other names a line")?, &format!("b{}", self.others))?;
        self.run("b", None, &["git", "commit", "-qam", "other"])?;
        let (code, said) = self.run("b", None, &["git", "push", "-q"])?;
        if code != Some(0) {
          return Err(format!("the other writer's push: {said}"));
        }
      }
      Some("add") => {
        self.run("a", None, &["git", "add", "f"])?;
      }
      Some("commit") => {
        let all = matches!(parts.get(1), Some(Value::Bool(true)));
        self.run("a", None, if all { &["git", "commit", "-q", "-a", "-m", "c"] } else { &["git", "commit", "-q", "-m", "c"] })?;
      }
      Some("sync") => {
        self.run("a", die("arrive"), &["git", "pull", "--rebase"])?;
      }
      Some("abort") => {
        self.run("a", die("undo"), &["git", "rebase", "--abort"])?;
      }
      Some("push") => {
        self.run("a", word(1).filter(|d| d == "unheard").map(|_| "push-unheard".to_string()), &["git", "push", "-q"])?;
      }
      _ => return Err(format!("not a command of the model: {action}")),
    }
    self.observe()
  }
}

impl Drop for Nv {
  fn drop(&mut self) {
    if std::env::var_os("KEEP").is_none() {
      let _ = std::fs::remove_dir_all(&self.root);
    }
  }
}
