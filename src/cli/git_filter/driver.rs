//! Native Git filenames and subprocess I/O for filter and verification commands.

use std::ffi::OsStr;
use std::io::{self, Write};
use std::process::{Command, Stdio};

pub(super) fn native_path(bytes: &[u8]) -> io::Result<&OsStr> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(bytes)
            .map(OsStr::new)
            .map_err(io::Error::other)
    }
}

pub(super) fn run_with_input(
    command: &mut Command,
    bytes: &[u8],
) -> io::Result<std::process::Output> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(bytes));
        let output = child.wait_with_output()?;
        let written = writer.join().expect("stdin writer panicked");
        if let Err(err) = written
            && err.kind() != io::ErrorKind::BrokenPipe
        {
            return Err(err);
        }
        Ok(output)
    })
}
