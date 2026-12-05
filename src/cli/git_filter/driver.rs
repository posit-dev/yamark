//! Git's v2 process filter supplies the tree being checked out for each smudge.
//! Keep the configured single-file commands authoritative, including -c overrides.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};

use super::checkout::CheckoutConfigs;
use crate::core::document::{FileKind, MarkdownWrap};

pub(super) const SOURCE_BLOB_ENV: &str = "YAMARK_GIT_FILTER_SOURCE_BLOB";
pub(super) const SOURCE_TREE_ENV: &str = "YAMARK_GIT_FILTER_SOURCE_TREE";
pub(super) const DELAYED_ENV: &str = "YAMARK_GIT_FILTER_DELAYED";

pub(super) fn run() -> ExitCode {
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: Git filter process: {err}");
            ExitCode::FAILURE
        }
    }
}

fn serve() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let hello = read_headers(&mut input)?;
    if hello.first().map(Vec::as_slice) != Some(b"git-filter-client")
        || !hello.iter().any(|line| line == b"version=2")
    {
        return Err(io::Error::other("expected git-filter-client version 2"));
    }
    write_section(&mut output, &[b"git-filter-server\n", b"version=2\n"])?;
    let clean = driver_command("filter.yamark-md.clean")?;
    let smudge = driver_command("filter.yamark-md.smudge")?;
    let exe = std::env::current_exe()?;
    let quoted_exe = super::shell_quote_path(&exe).map_err(io::Error::other)?;
    let mut names = vec![quoted_exe.as_str()];
    if [clean.as_deref(), smudge.as_deref()]
        .into_iter()
        .flatten()
        .any(|command| command.starts_with("yamark git-filter "))
        && path_resolves_to_serving_yamark(&exe)?
    {
        names.push("yamark");
    }
    let clean = clean.map(|command| {
        if names
            .iter()
            .any(|name| command == super::default_clean_command(name))
        {
            Driver::Yamark(MarkdownWrap::Sentence)
        } else {
            Driver::Custom(custom_alias(&command))
        }
    });
    let smudge = smudge.map(|command| {
        if let Some(width) = names.iter().find_map(|name| {
            let width = command.strip_prefix(&super::default_smudge_prefix(name))?;
            super::super::parse_positive_usize(width).ok()
        }) {
            Driver::Yamark(MarkdownWrap::Column(width))
        } else {
            Driver::Custom(custom_alias(&command))
        }
    });
    let mut configs = CheckoutConfigs::default();
    let caps = read_headers(&mut input)?;
    let delay = smudge.is_some()
        && caps.iter().any(|cap| cap == b"capability=smudge")
        && caps.iter().any(|cap| cap == b"capability=delay");
    let mut delayed = BTreeMap::<Vec<u8>, DelayedFile>::new();
    let accepted: Vec<_> = caps
        .iter()
        .filter_map(|cap| match cap.as_slice() {
            b"capability=clean" if clean.is_some() => Some(b"capability=clean\n".as_slice()),
            b"capability=smudge" if smudge.is_some() => Some(b"capability=smudge\n".as_slice()),
            b"capability=delay" if delay => Some(b"capability=delay\n".as_slice()),
            _ => None,
        })
        .collect();
    write_section(&mut output, &accepted)?;

    while !input.fill_buf()?.is_empty() {
        let fields = read_headers(&mut input)?;
        if fields
            .iter()
            .any(|line| line == b"command=list_available_blobs")
            && delay
        {
            configs.begin_delayed_batch();
            for (path, file) in &mut delayed {
                if !file.announced {
                    write_packet(&mut output, &[b"pathname=", &path[..], b"\n"].concat())?;
                    file.announced = true;
                }
            }
            output.write_all(b"0000")?;
            write_section(&mut output, &[b"status=success\n"])?;
            continue;
        }
        let mut contents = Vec::new();
        while read_packet(&mut input, &mut contents)? {}
        match filter_file(
            &fields,
            contents,
            clean.as_ref(),
            smudge.as_ref(),
            &mut configs,
            delay.then_some(&mut delayed),
        ) {
            Ok(None) => write_section(&mut output, &[b"status=delayed\n"])?,
            Ok(Some(bytes)) => {
                write_section(&mut output, &[b"status=success\n"])?;
                for chunk in bytes.chunks(65516) {
                    write_packet(&mut output, chunk)?;
                }
                output.write_all(b"00000000")?;
                output.flush()?;
            }
            Err(err) => {
                eprintln!("error: Git filter process: {err}");
                write_section(&mut output, &[b"status=error\n"])?;
            }
        }
    }
    Ok(())
}

enum Driver {
    Yamark(MarkdownWrap),
    Custom(String),
}

struct DelayedFile {
    input: tempfile::TempPath,
    announced: bool,
}

/// Resolve the documented bare command in the same shell Git uses to run it.
/// The shell's file identity test also handles symlinks and Git for Windows paths.
fn path_resolves_to_serving_yamark(exe: &Path) -> io::Result<bool> {
    // A shell function is reported as the bare name, without a file path.
    Ok(Command::new("git")
        .args([
            "-c",
            r#"alias.yamark-lookup=!p=$(command -v yamark) && test "$p" != yamark && test "$p" -ef "$YAMARK_SERVING_EXE""#,
            "yamark-lookup",
        ])
        .env("YAMARK_SERVING_EXE", exe)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?
        .success())
}

fn filter_file(
    fields: &[Vec<u8>],
    mut contents: Vec<u8>,
    clean: Option<&Driver>,
    smudge: Option<&Driver>,
    configs: &mut CheckoutConfigs,
    delayed: Option<&mut BTreeMap<Vec<u8>, DelayedFile>>,
) -> io::Result<Option<Vec<u8>>> {
    let field = |prefix: &[u8]| fields.iter().find_map(|line| line.strip_prefix(prefix));
    let pathname = field(b"pathname=").ok_or_else(|| io::Error::other("missing pathname"))?;
    let filename = native_path(pathname)?;
    let path = &super::checkout::lookup_path(Path::new(filename));
    let (command, tree) = match field(b"command=") {
        Some(b"clean") => (clean, None),
        Some(b"smudge") => (smudge, Some(field(b"treeish=").unwrap_or(b""))),
        _ => return Err(io::Error::other("unknown filter command")),
    };
    let command = command.ok_or_else(|| io::Error::other("filter command is not configured"))?;
    let mut replay = false;
    let mut verified_index = false;
    if tree == Some(b"")
        && let Some(delayed) = delayed
    {
        if let Some(file) = delayed.remove(pathname) {
            contents = std::fs::read(file.input)?;
            replay = true;
        } else if field(b"can-delay=") == Some(b"1")
            && let Some(blob) = field(b"blob=")
        {
            verified_index = configs
                .staged_blob_matches(Path::new("."), path, blob)
                .map_err(io::Error::other)?;
            if !verified_index {
                // Git has not installed the incoming config yet. Keep its exact
                // filter input (it may already contain CRLF/ident conversions).
                let mut input = tempfile::NamedTempFile::new()?;
                input.write_all(&contents)?;
                delayed.insert(
                    pathname.to_vec(),
                    DelayedFile {
                        input: input.into_temp_path(),
                        announced: false,
                    },
                );
                return Ok(None);
            }
        }
    }
    let tree = tree
        .map(std::str::from_utf8)
        .transpose()
        .map_err(io::Error::other)?;
    let command = match command {
        Driver::Yamark(wrap) => {
            if FileKind::for_path(path) != FileKind::Markdown {
                return Err(io::Error::other(format!(
                    "{}: unsupported Git filter path",
                    path.display()
                )));
            }
            let config = match tree {
                _ if replay => Ok(configs.for_delayed(Path::new("."), path)),
                Some(tree) if verified_index => {
                    configs.for_verified_smudge(Path::new("."), tree, path)
                }
                Some(tree) => configs.for_smudge(Path::new("."), tree, path, field(b"blob=")),
                None => configs
                    .worktree(Path::new("."))
                    .and_then(|root| match root {
                        Some(root) => super::worktree_config(&root.join(path), Some(root)),
                        None => Ok(Some(crate::config::Config::default())),
                    }),
            }
            .map_err(io::Error::other)?;
            let Some(config) = config else {
                return Ok(Some(contents));
            };
            let input = super::super::decode_utf8(contents).map_err(|message| {
                io::Error::other(format!("{}:1:1: error: {message}", path.display()))
            })?;
            return super::format_git_filter_text(path, input, *wrap, &config)
                .map(|text| Some(text.into_bytes()))
                .map_err(io::Error::other);
        }
        Driver::Custom(alias) => alias,
    };
    let mut child = Command::new("git");
    // Git supplies the shell on every platform. Keep native path bytes
    // out of shell source and expand them as one quoted argument.
    child
        .arg("-c")
        .arg(command)
        .arg("yamark-single-file")
        .env("YAMARK_GIT_FILTER_PATH", filename)
        .env_remove(SOURCE_TREE_ENV)
        .env_remove(DELAYED_ENV)
        .env_remove(SOURCE_BLOB_ENV);
    // A custom command may delegate to Yamark. Give it the same checkout
    // context as the in-process driver while still running the custom command.
    if tree == Some("")
        && let Some(blob) = field(b"blob=")
    {
        child.env(
            SOURCE_BLOB_ENV,
            std::str::from_utf8(blob).map_err(io::Error::other)?,
        );
    }
    if let Some(tree) = tree {
        child.env(SOURCE_TREE_ENV, tree);
    }
    if replay {
        child.env(DELAYED_ENV, "1");
    }
    let result = run_with_input(&mut child, &contents)?;
    if !result.status.success() {
        return Err(io::Error::other(format!(
            "single-file filter exited with {}",
            result.status
        )));
    }
    Ok(Some(result.stdout))
}

fn driver_command(key: &str) -> io::Result<Option<String>> {
    let result = Command::new("git")
        .args(["config", "--get", key])
        .output()?;
    if result.status.code() == Some(1) {
        return Ok(None);
    }
    if !result.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&result.stderr)));
    }
    let text = String::from_utf8(result.stdout).map_err(io::Error::other)?;
    if text == "\n" {
        return Ok(None);
    }
    Ok(Some(text.trim_end_matches('\n').to_owned()))
}

fn custom_alias(mut template: &str) -> String {
    let mut alias = String::from("alias.yamark-single-file=!");
    // Replace a standalone filename argument together with its optional quotes
    // so the environment expansion always has exactly one layer of quoting.
    while !template.is_empty() {
        if let Some(rest) = template
            .strip_prefix("'%f'")
            .or_else(|| template.strip_prefix("\"%f\""))
            .or_else(|| template.strip_prefix("%f"))
        {
            alias.push_str("\"$YAMARK_GIT_FILTER_PATH\"");
            template = rest;
        } else if let Some(rest) = template.strip_prefix("%%") {
            alias.push('%');
            template = rest;
        } else {
            let ch = template.chars().next().expect("nonempty template");
            alias.push(ch);
            template = &template[ch.len_utf8()..];
        }
    }
    alias
}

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

fn read_headers(reader: &mut impl Read) -> io::Result<Vec<Vec<u8>>> {
    let mut packets = Vec::new();
    loop {
        let mut bytes = Vec::new();
        if !read_packet(reader, &mut bytes)? {
            return Ok(packets);
        }
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        packets.push(bytes);
    }
}

/// Append one payload, or report the flush that terminates this section.
fn read_packet(reader: &mut impl Read, bytes: &mut Vec<u8>) -> io::Result<bool> {
    let mut header = [0; 4];
    reader.read_exact(&mut header)?;
    if &header == b"0000" {
        return Ok(false);
    }
    let len = std::str::from_utf8(&header)
        .ok()
        .and_then(|s| usize::from_str_radix(s, 16).ok())
        .filter(|len| (4..=65520).contains(len))
        .ok_or_else(|| io::Error::other("invalid Git packet length"))?;
    let start = bytes.len();
    bytes.resize(start + (len - 4), 0);
    reader.read_exact(&mut bytes[start..])?;
    Ok(true)
}

fn write_packet(writer: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    write!(writer, "{:04x}", bytes.len() + 4)?;
    writer.write_all(bytes)
}

fn write_section(writer: &mut impl Write, lines: &[&[u8]]) -> io::Result<()> {
    for line in lines {
        write_packet(writer, line)?;
    }
    writer.write_all(b"0000")?;
    writer.flush()
}
