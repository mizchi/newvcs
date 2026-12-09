//! What a command says, and when it is written.
//!
//! A command holds its workspace while it runs. One that only looks used to hold it for as long
//! as it wrote, too: with a reader that does not read (a pager left open), every other command
//! in the workspace waited for the lock, the hook after a tool's write among them. So what such
//! a command says is kept, and written once the workspace is let go of: in memory, and past
//! `KEPT_AT_MOST` in a file with no name, so that how much is said changes nothing of this. A
//! command that changes things says what it says as it goes, as ever: it is not what a pager is
//! put behind, and what it says belongs between the lines its hooks say.
//!
//! A write that fails is remembered, the first of them, and is how the command ends
//! (`settle`): what was found and not written is not an answer given.

use std::io::{Read, Seek, Write};
use std::sync::Mutex;

/// How much is kept in memory of what a command says while it holds a workspace. What is said
/// past this is kept in a file with no name, where there can be one; where there cannot, it is
/// written while the workspace is held, as all was written before.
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
  /// What was said on stdout before `kept`, more than is kept in memory: in a file with no
  /// name, and how much of it there is.
  before: Option<(std::fs::File, usize)>,
  /// What was said on stdout and is not written yet.
  kept: Vec<u8>,
  /// What was said on stderr meanwhile, each with how much was said on stdout before it: it is
  /// written there, so that a reader of both sees them in the order they were said.
  aside: Vec<(usize, Vec<u8>)>,
  when: When,
  /// The first write to stdout that failed, as the system said it.
  failed: Option<String>,
}

static SAID: Mutex<Said> = Mutex::new(Said { before: None, kept: Vec::new(), aside: Vec::new(), when: When::AtOnce, failed: None });

fn said() -> std::sync::MutexGuard<'static, Said> {
  SAID.lock().unwrap_or_else(|e| e.into_inner())
}

impl Said {
  /// How much was said on stdout and is not written.
  fn held(&self) -> usize {
    self.before.as_ref().map_or(0, |(_, length)| *length) + self.kept.len()
  }

  /// A reader that went away is not a write that failed: where that is not the end of the
  /// command already (a watcher, which does not hear the signal), nobody is left to answer.
  fn note(&mut self, done: std::io::Result<()>) {
    if let (Err(why), None) = (done, &self.failed)
      && why.kind() != std::io::ErrorKind::BrokenPipe
    {
      self.failed = Some(why.to_string());
    }
  }

  /// Write what is held: what the file has, then what memory has, with what was said aside
  /// where it was said.
  fn write(&mut self) {
    let (mut stdout, mut stderr) = (std::io::stdout(), std::io::stderr());
    let mut before = self.before.take();
    let in_file = before.as_ref().map_or(0, |(_, length)| *length);
    let kept = std::mem::take(&mut self.kept);
    let total = in_file + kept.len();
    let mut failed: Option<std::io::Error> = None;
    // The file is read from its start to its end, once: after a read of it that failed, what
    // is left of it is not where the next read would look, and is left unread.
    let mut readable = before.as_mut().is_none_or(|(file, _)| match file.seek(std::io::SeekFrom::Start(0)) {
      Ok(_) => true,
      Err(why) => {
        failed = Some(why);
        false
      }
    });
    let mut at = 0;
    // Everything said on stdout up to `to`, from where the last call ended.
    let mut up_to = |to: usize, at: &mut usize| {
      let mut piece = [0u8; 8 << 10];
      while *at < to.min(in_file) && readable {
        let want = (to.min(in_file) - *at).min(piece.len());
        match before.as_mut().map(|(file, _)| file.read(&mut piece[..want])) {
          Some(Ok(read)) if read > 0 => {
            if let Err(why) = stdout.write_all(&piece[..read]) {
              failed.get_or_insert(why);
            }
            *at += read;
          }
          Some(Err(why)) => {
            failed.get_or_insert(why);
            readable = false;
          }
          _ => {
            failed.get_or_insert(std::io::Error::other("what was kept of it in a file is not all there"));
            readable = false;
          }
        }
      }
      *at = (*at).max(to.min(in_file));
      if to > in_file {
        if let Err(why) = stdout.write_all(&kept[*at - in_file..to - in_file]) {
          failed.get_or_insert(why);
        }
        *at = to;
      }
      if let Err(why) = stdout.flush() {
        failed.get_or_insert(why);
      }
    };
    for (after, bytes) in std::mem::take(&mut self.aside) {
      up_to(after, &mut at);
      let _ = stderr.write_all(&bytes);
    }
    up_to(total, &mut at);
    if let Some(why) = failed {
      self.note(Err(why));
    }
    // Memory that held a great deal is given back; what held little is kept for the next piece.
    if kept.capacity() <= 2 * PIECE {
      self.kept = kept;
      self.kept.clear();
    }
  }

  /// Put what memory holds into the file with no name, or, where there is no making or
  /// writing one, write everything now.
  fn set_aside(&mut self) {
    if self.before.is_none() {
      self.before = nameless().map(|file| (file, 0));
    }
    let Some((file, length)) = self.before.as_mut() else { return self.write() };
    // At its end: a write that failed part-way left bytes there that are not counted.
    match file.seek(std::io::SeekFrom::Start(*length as u64)).and_then(|_| file.write_all(&self.kept)) {
      Ok(()) => {
        *length += self.kept.len();
        self.kept = Vec::new();
      }
      Err(_) => self.write(),
    }
  }
}

/// A file nobody else can open: made under a name of this process's own where files of the
/// moment go, for this user alone, and the name taken away before anything is written to it.
fn nameless() -> Option<std::fs::File> {
  use std::os::unix::fs::OpenOptionsExt;
  let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
  let path = std::env::temp_dir().join(format!("nv-said-{}-{at}", std::process::id()));
  let file = std::fs::File::options().read(true).write(true).create_new(true).mode(0o600).open(&path).ok()?;
  std::fs::remove_file(&path).ok()?;
  Some(file)
}

/// From here on what is said is kept: the command only looks, and holds a workspace.
pub fn keep() {
  said().when = When::Kept;
}

/// Say this on stdout: now, or once the workspace is let go of.
pub fn say(bytes: &[u8]) {
  let mut said = said();
  if said.when == When::AtOnce {
    let done = std::io::stdout().write_all(bytes);
    return said.note(done);
  }
  said.kept.extend_from_slice(bytes);
  match said.when {
    When::Kept if said.kept.len() > KEPT_AT_MOST => said.set_aside(),
    When::InPieces if said.kept.len() > PIECE => said.write(),
    _ => {}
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
      let after = said.held();
      said.aside.push((after, bytes.to_vec()));
    }
    When::InPieces => {
      said.write();
      let _ = std::io::stderr().write_all(bytes);
    }
  }
}

/// Say this on stderr as part of the command's answer (a warning of what it did not do): a write
/// that fails is how the command ends, as one on stdout is, not a panic and not nothing (thirtieth
/// round: `nv commit` beside Git ended 101, with no commit, where stderr was full).
pub fn tell(bytes: &[u8]) {
  let mut said = said();
  if said.when == When::AtOnce {
    let done = std::io::stderr().write_all(bytes);
    return said.note(done);
  }
  drop(said);
  say_aside(bytes)
}

/// The workspace has been let go of, and the command has more to say: what was kept is
/// written, and the rest as it comes, a piece at a time. Nothing changes for a command that
/// keeps nothing.
pub fn let_go() {
  let mut said = said();
  if said.when != When::AtOnce {
    said.write();
    said.when = When::InPieces;
  }
}

/// The command is done, and holds nothing: everything kept is written. `Err` where something
/// it said could not be written, now or before: why, as the system said it.
pub fn settle() -> Result<(), String> {
  let mut said = said();
  said.write();
  said.when = When::AtOnce;
  // And what was said at once and waits for the end of its line.
  let done = std::io::stdout().flush();
  said.note(done);
  match said.failed.take() {
    Some(why) => Err(format!("nv: what the command said was not written, or not all of it: {why}")),
    None => Ok(()),
  }
}

/// Whether something a command found is kept and not written, for one that is stopped before
/// it lets go to say so. It does not wait: where what is said is being written or added to at
/// this moment, that is the answer.
pub fn unwritten() -> bool {
  match SAID.try_lock() {
    Ok(said) => said.held() > 0,
    Err(_) => true,
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  /// What is set aside in the file and what is in memory are one run of bytes, and what was
  /// said aside falls where it was said.
  #[test]
  fn what_is_kept_in_a_file_comes_back_in_order() {
    let mut said = Said { before: None, kept: b"one ".to_vec(), aside: Vec::new(), when: When::Kept, failed: None };
    said.set_aside();
    assert_eq!((said.held(), said.kept.len()), (4, 0), "no file with no name could be made here");
    said.kept.extend_from_slice(b"two ");
    said.aside.push((said.held(), b"aside".to_vec()));
    said.set_aside();
    said.kept.extend_from_slice(b"three");
    assert_eq!(said.held(), 13);
    let (file, length) = said.before.as_mut().unwrap();
    let mut back = String::new();
    file.seek(std::io::SeekFrom::Start(0)).unwrap();
    file.take(*length as u64).read_to_string(&mut back).unwrap();
    assert_eq!(back, "one two ");
  }
}
