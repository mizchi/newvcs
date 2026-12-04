//! What a command says, and when it is written.
//!
//! A command holds its workspace while it runs. One that only looks used to hold it for as long
//! as it wrote, too: with a reader that does not read (a pager left open), every other command
//! in the workspace waited for the lock, the hook after a tool's write among them. So what such
//! a command says is kept, and written once the workspace is let go of. A command that changes
//! things says what it says as it goes, as ever: it is not what a pager is put behind, and what
//! it says belongs between the lines its hooks say.

use std::io::Write;
use std::sync::Mutex;

/// How much is kept of what a command says while it holds a workspace. A command that says more
/// than this writes it while it holds the workspace, as all were written before.
const KEPT_AT_MOST: usize = 16 << 20;
/// Once the workspace is let go of and the command still has to say more (a log): written in
/// pieces of this size, not line by line.
const PIECE: usize = 64 << 10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum When {
  /// Each thing as it is said.
  AtOnce,
  /// Once the workspace is let go of.
  Kept,
  /// The workspace is let go of: a piece at a time.
  InPieces,
}

struct Said {
  /// What was said on stdout and is not written yet.
  kept: Vec<u8>,
  /// What was said on stderr meanwhile, each with how much of `kept` was said before it: it is
  /// written there, so that a reader of both sees them in the order they were said.
  aside: Vec<(usize, Vec<u8>)>,
  when: When,
}

static SAID: Mutex<Said> = Mutex::new(Said { kept: Vec::new(), aside: Vec::new(), when: When::AtOnce });

fn said() -> std::sync::MutexGuard<'static, Said> {
  SAID.lock().unwrap_or_else(|e| e.into_inner())
}

fn write(said: &mut Said) {
  let (mut stdout, mut stderr) = (std::io::stdout(), std::io::stderr());
  let mut at = 0;
  for (after, bytes) in said.aside.drain(..) {
    let _ = stdout.write_all(&said.kept[at..after]);
    let _ = stdout.flush();
    let _ = stderr.write_all(&bytes);
    at = after;
  }
  let _ = stdout.write_all(&said.kept[at..]);
  let _ = stdout.flush();
  said.kept.clear();
}

/// From here on what is said is kept: the command only looks, and holds a workspace.
pub fn keep() {
  said().when = When::Kept;
}

/// Say this on stdout: now, or once the workspace is let go of.
pub fn say(bytes: &[u8]) {
  let mut said = said();
  if said.when == When::AtOnce {
    let _ = std::io::stdout().write_all(bytes);
    return;
  }
  said.kept.extend_from_slice(bytes);
  if said.kept.len() > if said.when == When::Kept { KEPT_AT_MOST } else { PIECE } {
    write(&mut said);
  }
}

/// Say this on stderr, where it comes among what is said on stdout: a line a command that
/// looks says after what it found is not written before it.
pub fn say_aside(bytes: &[u8]) {
  let mut said = said();
  match said.when {
    When::AtOnce => {
      let _ = std::io::stderr().write_all(bytes);
    }
    When::Kept => {
      let after = said.kept.len();
      said.aside.push((after, bytes.to_vec()));
    }
    When::InPieces => {
      write(&mut said);
      let _ = std::io::stderr().write_all(bytes);
    }
  }
}

/// The workspace has been let go of, and the command has more to say: what was kept is
/// written, and the rest as it comes, a piece at a time. Nothing changes for a command that
/// keeps nothing.
pub fn let_go() {
  let mut said = said();
  if said.when != When::AtOnce {
    write(&mut said);
    said.when = When::InPieces;
  }
}

/// The command is done, and holds nothing: everything kept is written.
pub fn settle() {
  let mut said = said();
  write(&mut said);
  said.when = When::AtOnce;
}
