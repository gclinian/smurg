//! Standard output that never panics: every line goes through [`emit`]. When the output cannot be
//! written (a closed pipe, a full disk), the program ends: quietly with exit code 0 for a closed pipe
//! (`smurg agents | head -1`), with one `error:` line on stderr and exit code 1 otherwise.
//! `smurg check` writes its whole text with [`write_all`] instead and handles the failure itself.

use std::io::Write;

/// Writes `text` and a newline, or ends the program (see the module docs).
pub fn emit(text: &str) {
    if let Err(e) = write_all(&format!("{text}\n")) {
        end(&e);
    }
}

/// Writes `text` as it is and flushes.
pub fn write_all(text: &str) -> std::io::Result<()> {
    write_bytes(text.as_bytes())
}

/// Writes bytes and flushes.
pub fn write_bytes(b: &[u8]) -> std::io::Result<()> {
    let mut o = std::io::stdout().lock();
    o.write_all(b)?;
    o.flush()
}

/// Ends the program after a failed write.
pub fn end(e: &std::io::Error) -> ! {
    if e.kind() == std::io::ErrorKind::BrokenPipe {
        std::process::exit(0);
    }
    let _ = writeln!(std::io::stderr(), "error: internal: cannot write the output: {e}");
    std::process::exit(1);
}

/// `println!` through [`emit`].
#[macro_export]
macro_rules! say {
    () => { $crate::out::emit("") };
    ($($t:tt)*) => { $crate::out::emit(&format!($($t)*)) };
}

/// `eprintln!` that ignores a failed write (it never panics).
#[macro_export]
macro_rules! esay {
    ($($t:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($t)*);
    }};
}
