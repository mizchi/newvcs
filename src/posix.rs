//! The basic regular expressions of the C library, which are what Git reads a pattern of
//! `blame -L` with (`regcomp`, `regexec`): the same engine gives the same matches and the same
//! words for what is wrong with a pattern (mizchi/newvcs#60).

use std::ffi::CStr;

pub struct Regex(Box<libc::regex_t>);

/// Git asks for the enhanced basic expressions on macOS, which read `\|`, `\+` and `\?` as
/// glibc's basic ones do (`USE_ENHANCED_BASIC_REGULAR_EXPRESSIONS`).
#[cfg(target_os = "macos")]
const ENHANCED: libc::c_int = 0o400;
#[cfg(not(target_os = "macos"))]
const ENHANCED: libc::c_int = 0;

impl Regex {
  /// `pattern`, where a `^` and a `$` are of a line, and a `.` is never the end of one.
  pub fn new(pattern: &CStr) -> Result<Regex, String> {
    static LOCALE: std::sync::Once = std::sync::Once::new();
    // SAFETY: a constant, terminated name. Git takes what a character is from the environment, so
    // that `.` is one character of UTF-8 and not one byte; called once, before any expression.
    LOCALE.call_once(|| unsafe {
      libc::setlocale(libc::LC_CTYPE, c"".as_ptr());
    });
    // SAFETY: `regex_t` is a C structure that `regcomp` fills; all zeroes is a value of it. It is
    // boxed because glibc's and macOS's are not moved once made. A failed `regcomp` leaves nothing
    // to free, so `Drop` is not to run: the box is wrapped only once it succeeded.
    unsafe {
      let mut made: Box<libc::regex_t> = Box::new(std::mem::zeroed());
      match libc::regcomp(&mut *made, pattern.as_ptr(), libc::REG_NEWLINE | ENHANCED) {
        0 => Ok(Regex(made)),
        code => Err(said(code, &made)),
      }
    }
  }

  /// Where the first match in `text` is, from its start: `Err` with the library's words where
  /// there is none ("No match") or it gave up.
  pub fn find(&self, text: &CStr) -> Result<(usize, usize), String> {
    // SAFETY: the expression was compiled, `text` ends in a zero, and one match is asked for and
    // has room.
    unsafe {
      let mut found: [libc::regmatch_t; 1] = std::mem::zeroed();
      match libc::regexec(&*self.0, text.as_ptr(), 1, found.as_mut_ptr(), 0) {
        0 => Ok((found[0].rm_so as usize, found[0].rm_eo as usize)),
        code => Err(said(code, &self.0)),
      }
    }
  }
}

impl Drop for Regex {
  fn drop(&mut self) {
    // SAFETY: compiled by `regcomp`, and freed once.
    unsafe { libc::regfree(&mut *self.0) }
  }
}

fn said(code: libc::c_int, of: &libc::regex_t) -> String {
  let mut buffer = [0u8; 1024];
  // SAFETY: the buffer's own length is given, and `regerror` ends what it writes with a zero.
  unsafe { libc::regerror(code, of, buffer.as_mut_ptr().cast(), buffer.len()) };
  CStr::from_bytes_until_nul(&buffer).map_or(String::new(), |said| said.to_string_lossy().into_owned())
}
