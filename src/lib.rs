//! newvcs: an experiment in keeping Git's object ids without Git's storage.
//!
//! - `store`: content-addressed objects in an append-only segment, file
//!   versions as bounded delta chains.
//! - `manifest`: a directory tree as one small object per directory.
//! - `commit`: a commit as a list of path changes; its tree is derived.
//! - `git`: import from Git, and the Git ids every object maps back to.
//! - `gitcli`: the part of Git's command line that nv speaks.
//! - `index`: what a workspace knows of its files, changed by appending.
//! - `textdiff`: line differences, written as `git diff` writes them.
//! - `workspace`: checkouts of a set of path prefixes, shared copy-on-write.
//! - `remote`: pushing to and catching up with a server that owns the refs.

pub mod checks;
pub mod colocated;
pub mod comm;
pub mod commit;
pub mod conflict;
pub mod drivers;
pub mod eol;
pub mod fsck;
pub mod git;
pub mod gitcli;
pub mod gitconfig;
pub mod ignore;
pub mod index;
pub mod keys;
pub mod limits;
pub mod links;
pub mod manifest;
pub mod mirror;
pub mod output;
pub mod posix;
pub mod remote;
pub mod renames;
pub mod safe;
pub mod store;
pub mod take;
mod taken;
pub mod team;
pub mod textdiff;
pub mod union;
mod versions;
mod warrant;
pub mod watch;
pub mod width;
pub mod workspace;

/// Who nv's own records (snapshots, states kept aside) say made them.
pub const AUTHOR: &str = "nv <nv@localhost>";

/// An object id: BLAKE3 over the object's kind and bytes.
pub type Id = [u8; 32];

/// Days since 1970-01-01 to a civil date: year, month (1 to 12), day (Howard Hinnant's algorithm).
pub fn civil(days: i64) -> (i64, i64, i64) {
  let z = days + 719_468;
  let era = z.div_euclid(146_097);
  let doe = z.rem_euclid(146_097);
  let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
  let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
  let mp = (5 * doy + 2) / 153;
  let day = doy - (153 * mp + 2) / 5 + 1;
  let month = if mp < 10 { mp + 3 } else { mp - 9 };
  (yoe + era * 400 + (month <= 2) as i64, month, day)
}

/// A time in milliseconds since 1970 as one word, in UTC: `2026-12-06T11:12:43.232Z`.
pub fn utc_millis(ms: u128) -> String {
  let ms = ms.min(i64::MAX as u128) as i64;
  let (secs, millis) = (ms.div_euclid(1000), ms.rem_euclid(1000));
  let (days, secs) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
  let (year, month, day) = civil(days);
  format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z", secs / 3600, secs % 3600 / 60, secs % 60)
}

pub fn hex(bytes: &[u8]) -> String {
  const DIGITS: &[u8; 16] = b"0123456789abcdef";
  let mut text = String::with_capacity(bytes.len() * 2);
  for &b in bytes {
    text.push(DIGITS[(b >> 4) as usize] as char);
    text.push(DIGITS[(b & 15) as usize] as char);
  }
  text
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
  if !text.len().is_multiple_of(2) {
    return None;
  }
  (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

pub type Result<T> = std::result::Result<T, String>;

/// Make what was written to `file` durable: on the disk, not only in the kernel's memory, so that a
/// machine that goes down keeps it. On macOS `fsync` leaves it in the drive's cache; `F_FULLFSYNC`
/// is what reaches the disk there. Only at the edges (a commit, a push, a note, before a file nv
/// tracks is written over), never on the way a snapshot records: see "A machine that goes down" in
/// `docs/safety.md`.
pub fn sync_file(file: &std::fs::File) -> std::io::Result<()> {
  #[cfg(target_os = "macos")]
  {
    use std::os::fd::AsRawFd;
    // SAFETY: an fcntl on a descriptor this function borrows.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_FULLFSYNC) } == 0 {
      return Ok(());
    }
  }
  file.sync_data()
}

/// What tells this boot of the machine from the last: a note that holds it, read after the
/// machine went down, says so. What a command wrote and did not sync may then be gone, where a
/// kill would have left it (a file made new keeps its name and loses its bytes on ext4).
pub fn boot_id() -> Option<String> {
  #[cfg(target_os = "linux")]
  {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok().map(|id| id.trim().to_string()).filter(|id| !id.is_empty())
  }
  #[cfg(target_os = "macos")]
  {
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    // SAFETY: a buffer and its length, for a string the system writes into it.
    let ok =
      unsafe { libc::sysctlbyname(c"kern.bootsessionuuid".as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) == 0 };
    ok.then(|| String::from_utf8_lossy(&buf[..len]).trim_end_matches('\0').to_string()).filter(|id| !id.is_empty())
  }
  #[cfg(not(any(target_os = "linux", target_os = "macos")))]
  {
    None
  }
}

/// The files a command wrote at these paths (relative to `root`), and the names in the
/// directories they are in, durable: before the note that would have them written again goes. A
/// file made new keeps its name and loses its bytes when the machine goes down otherwise (ext4
/// writes a new file's bytes after its name; APFS orders nothing). A path with nothing at it, or
/// a link, is a name, and only its directory is synced. Many files are synced side by side, so
/// that the disk is waited for about once.
pub fn sync_written<'a>(root: &std::path::Path, paths: impl IntoIterator<Item = &'a [u8]>) -> Result<()> {
  use std::os::unix::ffi::OsStrExt;
  let mut files: Vec<std::path::PathBuf> = Vec::new();
  let mut dirs: std::collections::BTreeSet<std::path::PathBuf> = Default::default();
  for path in paths {
    let full = root.join(std::ffi::OsStr::from_bytes(path));
    // The nearest directory there is: one the command removed, or made a file, is gone from the
    // directory above it, whose names are what has to be on the disk.
    let mut dir = full.parent();
    while let Some(d) = dir.filter(|d| d.starts_with(root) && !std::fs::symlink_metadata(d).is_ok_and(|meta| meta.is_dir())) {
      dir = d.parent();
    }
    if let Some(dir) = dir {
      dirs.insert(dir.to_path_buf());
    }
    if std::fs::symlink_metadata(&full).is_ok_and(|meta| meta.is_file()) {
      files.push(full);
    }
  }
  let sync = |path: &std::path::Path| -> Result<()> {
    match std::fs::File::open(path) {
      Ok(file) => sync_file(&file).map_err(|e| format!("cannot make {} durable: {e}", path.display())),
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
      Err(e) => Err(format!("cannot make {} durable: {e}", path.display())),
    }
  };
  let all: Vec<&std::path::Path> = files.iter().map(|f| f.as_path()).chain(dirs.iter().map(|d| d.as_path())).collect();
  if all.len() <= 4 {
    return all.into_iter().try_for_each(sync);
  }
  let chunk = all.len().div_ceil(8);
  std::thread::scope(|scope| {
    let handles: Vec<_> = all.chunks(chunk).map(|part| scope.spawn(move || part.iter().try_for_each(|p| sync(p)))).collect();
    handles.into_iter().try_for_each(|h| h.join().unwrap_or_else(|_| Err("a sync of written files failed".to_string())))
  })
}

/// Make the names in a directory durable: a file renamed into it, or removed from it.
pub fn sync_dir(dir: &std::path::Path) -> std::io::Result<()> {
  sync_file(&std::fs::File::open(dir)?)
}

/// `write_whole`, with the bytes on the disk before the name: what is under the name is either
/// what was there or these bytes, never an empty file, though the name may be the old one.
pub fn write_synced(path: &std::path::Path, bytes: impl AsRef<[u8]>) -> Result<()> {
  let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
  let temp = temporary_for(path);
  let written = (|| {
    use std::io::Write;
    let mut file = std::fs::File::create(&temp)?;
    file.write_all(bytes.as_ref())?;
    sync_file(&file)
  })();
  if let Err(e) = written {
    let _ = std::fs::remove_file(&temp);
    return Err(fail(e));
  }
  crate::limits::die_at("write-whole");
  if let Err(e) = workspace::still_held(path) {
    let _ = std::fs::remove_file(&temp);
    return Err(e);
  }
  std::fs::rename(&temp, path).map_err(|e| {
    let _ = std::fs::remove_file(&temp);
    fail(e)
  })
}

/// `write_whole`, and durable once it returns: the file's bytes before its name, then the name.
/// For a note a machine that goes down must not lose (a push sent, a restore begun), and for what
/// a note's removal must not get ahead of.
pub fn write_durable(path: &std::path::Path, bytes: impl AsRef<[u8]>) -> Result<()> {
  write_synced(path, bytes)?;
  sync_dir(path.parent().unwrap_or(std::path::Path::new("."))).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Text somebody else wrote, for a terminal: what would move the cursor, take back what was
/// printed, or turn the order of what is read around is written out as an escape.
pub fn visible(text: &str) -> String {
  let mut out = String::with_capacity(text.len());
  for c in text.chars() {
    let turns = matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}');
    if c.is_control() || turns {
      out.extend(c.escape_default());
    } else {
      out.push(c);
    }
  }
  out
}

/// A name for a ref, as the server holds it (`refOk` in `server/src/commit.ts`): a name Git can
/// hold as a branch's.
pub fn ref_name_ok(name: &str) -> bool {
  let parts_ok = name.split('/').all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"));
  let whole_ok = name != "HEAD" && !name.starts_with('-') && !name.ends_with('.') && !name.contains("..") && name.len() <= 255;
  parts_ok && whole_ok && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./".contains(&b))
}

/// Replace a file's contents so that whoever reads it, at any moment and
/// after a process is killed at any moment, finds the old contents or the
/// new, never a part of either. Every file that says where a workspace or
/// a ref stands is written this way.
pub fn write_whole(path: &std::path::Path, bytes: impl AsRef<[u8]>) -> Result<()> {
  let fail = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
  let temp = temporary_for(path);
  // What could not be written whole is not left beside the file (seventieth round).
  std::fs::write(&temp, bytes).map_err(|e| {
    let _ = std::fs::remove_file(&temp);
    fail(e)
  })?;
  crate::limits::die_at("write-whole");
  if let Err(e) = workspace::still_held(path) {
    let _ = std::fs::remove_file(&temp);
    return Err(e);
  }
  std::fs::rename(&temp, path).map_err(|e| {
    let _ = std::fs::remove_file(&temp);
    fail(e)
  })
}

/// Append a record to a log opened for appending, by the one process that may append to it at
/// the time: all of it or none. A write that fails part-way (a full disk) is cut back to where
/// it began, so that the next record is not read as the end of the torn one (twenty-ninth round:
/// the workspace's index read a path nobody had out of such a pair).
pub fn append_whole(file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
  use std::io::Write;
  let start = file.metadata()?.len();
  file.write_all(bytes).inspect_err(|_| {
    let _ = file.set_len(start);
  })
}

/// Where a file is written before it is renamed into `path`: beside it, under a name of this
/// process. In a workspace's `.nv`, what killed processes left under such names is cleared first.
pub(crate) fn temporary_for(path: &std::path::Path) -> std::path::PathBuf {
  if let Some(meta) = path.parent().filter(|parent| parent.file_name().is_some_and(|name| name == workspace::META)) {
    workspace::clear_meta_once(meta);
  }
  let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
  path.with_file_name(format!(".{name}.tmp{}", std::process::id()))
}

/// Where a unit test keeps its files: under one directory for each run of the tests, in a place
/// for files of the moment. A run takes away what runs before it left that are not running any
/// more: each left its directories behind, and runs of them filled a disk (forty-ninth round).
#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> std::path::PathBuf {
  static CLEARED: std::sync::Once = std::sync::Once::new();
  let all = std::env::temp_dir().join("nv-unit-tests");
  CLEARED.call_once(|| {
    for entry in std::fs::read_dir(&all).into_iter().flatten().flatten() {
      let pid = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok());
      // A process that is gone answers a signal of 0 with ESRCH; one of another user's, with EPERM.
      if pid.is_some_and(|pid| unsafe { libc::kill(pid, 0) } != 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)) {
        let _ = std::fs::remove_dir_all(entry.path());
      }
    }
  });
  let dir = all.join(std::process::id().to_string()).join(name);
  let _ = std::fs::create_dir_all(all.join(std::process::id().to_string()));
  dir
}

#[cfg(test)]
mod tests {
  /// Every byte is written as the two digits `{:02x}` writes, and read back.
  #[test]
  fn hex_is_two_lowercase_digits_a_byte() {
    let all: Vec<u8> = (0..=255).collect();
    let wanted: String = all.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(super::hex(&all), wanted);
    assert_eq!(super::unhex(&wanted), Some(all));
    assert_eq!(super::hex(&[]), "");
  }

  /// A file replaced whole whose new bytes could not be written (a full disk, here a device that
  /// is always full) leaves nothing of its own beside it: what it began is removed with the
  /// failure (seventieth round: a mark left an empty `.nv/marks/.<name>.tmp<pid>`).
  #[test]
  fn a_whole_write_that_fails_leaves_no_copy_of_its_own() {
    if !std::path::Path::new("/dev/full").exists() {
      return;
    }
    let dir = super::test_dir("whole-write-fails");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("m2");
    let temp = super::temporary_for(&path);
    std::os::unix::fs::symlink("/dev/full", &temp).unwrap();
    assert!(super::write_whole(&path, "some bytes").is_err());
    assert!(std::fs::symlink_metadata(&temp).is_err(), "left {}", temp.display());
    assert!(!path.exists());
  }

  /// A time is one word that sorts as it reads, on both sides of a leap day and of 1970.
  #[test]
  fn a_time_in_milliseconds_reads_as_utc() {
    assert_eq!(super::utc_millis(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(super::utc_millis(951_782_400_000), "2000-02-29T00:00:00.000Z");
    assert_eq!(super::utc_millis(1_796_555_563_232), "2026-12-06T11:12:43.232Z");
    assert_eq!(super::utc_millis(4_102_444_799_999), "2099-12-31T23:59:59.999Z");
  }
}
