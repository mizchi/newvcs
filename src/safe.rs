//! The safe range: what the independent reviews have found sound for several rounds running.
//! Turned on, the commands outside it are refused before they write anything, so that a trial
//! of nv stays where losing work has not been seen.
//!
//! Outside it, as of the forty-fourth round: views (a workspace of some directories of the tree),
//! links (`nv link`, `nv unlink`, `nv links --update`), and a fork of a workspace with commits
//! not yet pushed (the two would share commits that either could make again).
//!
//! `NV_SAFE=1` (or `on`, `true`) turns it on for a command, `NV_SAFE=0` (or `off`, `false`) off;
//! otherwise it is on where `nv safe on` left a file `nv/safe` in the user's configuration
//! directory.

use crate::Result;
use std::path::PathBuf;

/// The file that turns it on for the user.
fn file() -> Result<PathBuf> {
  let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty()).map(PathBuf::from);
  let base = set("XDG_CONFIG_HOME")
    .or_else(|| set("HOME").map(|home| home.join(".config")))
    .ok_or("there is no HOME to keep the setting under: NV_SAFE=1 turns the safe range on for a command")?;
  Ok(base.join("nv").join("safe"))
}

/// Whether the safe range is on, and an error where `NV_SAFE` says neither.
pub fn on() -> Result<bool> {
  match std::env::var("NV_SAFE").ok().filter(|v| !v.is_empty()).as_deref() {
    Some("1" | "on" | "true") => Ok(true),
    Some("0" | "off" | "false") => Ok(false),
    Some(other) => Err(format!("NV_SAFE is `{other}`: it is 1 (on) or 0 (off). Nothing was done")),
    None => Ok(file().is_ok_and(|file| file.is_file())),
  }
}

/// Refused where the safe range is on: `what` is outside it.
pub fn refuse(what: &str) -> Result<()> {
  if on()? {
    return Err(format!(
      "{what} is outside the safe range, which is on (`nv safe off`, or NV_SAFE=0 for one command, turns it off). Nothing was done"
    ));
  }
  Ok(())
}

/// Turn it on or off for the user; `None` only says how it stands.
pub fn set(to: Option<bool>) -> Result<bool> {
  let path = file()?;
  match to {
    Some(true) => {
      if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
      }
      crate::write_whole(&path, "on\n")?;
    }
    Some(false) => match std::fs::remove_file(&path) {
      Ok(()) => {}
      Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
      Err(e) => return Err(format!("cannot remove {}: {e}", path.display())),
    },
    None => {}
  }
  on()
}
