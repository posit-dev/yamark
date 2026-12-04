//! Git's v2 process filter supplies the tree being checked out for each smudge.
//! Keep the configured single-file commands authoritative, including -c overrides.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::ffi::OsStr;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use super::checkout::{CheckoutConfigs, IndexSnapshot};
use crate::config::{Config, discover_config_path};
use crate::core::document::{FileKind, MarkdownWrap};

pub(super) const UNVERIFIED_SOURCE_ENV: &str = "YAMARK_GIT_FILTER_UNVERIFIED_SOURCE";
pub(super) const SOURCE_TREE_ENV: &str = "YAMARK_GIT_FILTER_SOURCE_TREE";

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
    let exe = super::shell_quote_path(&std::env::current_exe()?).map_err(io::Error::other)?;
    let clean = driver_command("filter.yamark-md.clean")?.map(|command| {
        if command == super::default_clean_command(&exe) {
            Driver::Yamark(MarkdownWrap::Sentence)
        } else {
            Driver::Custom(custom_alias(&command))
        }
    });
    let smudge_prefix = super::default_smudge_prefix(&exe);
    let smudge = driver_command("filter.yamark-md.smudge")?.map(|command| {
        if let Some(width) = command.strip_prefix(&smudge_prefix)
            && let Ok(width) = super::super::parse_positive_usize(width)
        {
            Driver::Yamark(MarkdownWrap::Column(width))
        } else {
            Driver::Custom(custom_alias(&command))
        }
    });
    let mut configs = FilterConfigs::default();
    let caps = read_headers(&mut input)?;
    let accepted: Vec<_> = caps
        .iter()
        .filter_map(|cap| match cap.as_slice() {
            b"capability=clean" if clean.is_some() => Some(b"capability=clean\n".as_slice()),
            b"capability=smudge" if smudge.is_some() => Some(b"capability=smudge\n".as_slice()),
            _ => None,
        })
        .collect();
    write_section(&mut output, &accepted)?;

    while !input.fill_buf()?.is_empty() {
        let fields = read_headers(&mut input)?;
        let mut contents = Vec::new();
        while read_packet(&mut input, &mut contents)? {}
        match filter_file(
            &fields,
            contents,
            clean.as_ref(),
            smudge.as_ref(),
            &mut configs,
        ) {
            Ok(bytes) => {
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

#[derive(Default)]
struct FilterConfigs {
    worktree: HashMap<PathBuf, Config>,
    checkout: CheckoutConfigs,
    index: Option<IndexSnapshot>,
}

impl FilterConfigs {
    fn index_matches(
        &mut self,
        path: &Path,
        blob: Option<&[u8]>,
    ) -> crate::diagnostic::Result<bool> {
        let Some(blob) = blob else { return Ok(false) };
        if self.index.is_none() {
            self.index = Some(IndexSnapshot::load(Path::new("."))?);
        }
        Ok(self
            .index
            .as_ref()
            .expect("loaded index")
            .matches_blob(path, blob))
    }

    fn for_path(&mut self, path: &Path, tree: Option<&str>) -> crate::diagnostic::Result<Config> {
        if let Some(tree) = tree {
            return self.checkout.for_path(Path::new("."), tree, path);
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let base = match self.worktree.entry(parent.to_owned()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let config = discover_config_path(path)
                    .map(|path| Config::from_path(&path))
                    .transpose()?
                    .unwrap_or_default();
                entry.insert(config)
            }
        };
        Ok(base.for_formatted_path(path))
    }
}

fn filter_file(
    fields: &[Vec<u8>],
    contents: Vec<u8>,
    clean: Option<&Driver>,
    smudge: Option<&Driver>,
    configs: &mut FilterConfigs,
) -> io::Result<Vec<u8>> {
    let field = |prefix: &[u8]| fields.iter().find_map(|line| line.strip_prefix(prefix));
    let path = field(b"pathname=").ok_or_else(|| io::Error::other("missing pathname"))?;
    let (command, tree) = match field(b"command=") {
        Some(b"clean") => (clean, None),
        Some(b"smudge") => (smudge, Some(field(b"treeish=").unwrap_or(b""))),
        _ => return Err(io::Error::other("unknown filter command")),
    };
    let command = command.ok_or_else(|| io::Error::other("filter command is not configured"))?;
    let path = Path::new(native_path(path)?);
    let tree = tree
        .map(std::str::from_utf8)
        .transpose()
        .map_err(io::Error::other)?;
    let unverified_source = tree == Some("")
        && !configs
            .index_matches(path, field(b"blob="))
            .map_err(io::Error::other)?;
    let command = match command {
        Driver::Yamark(wrap) => {
            if FileKind::for_path(path) != FileKind::Markdown {
                return Err(io::Error::other(format!(
                    "{}: unsupported Git filter path",
                    path.display()
                )));
            }
            if unverified_source {
                return Ok(contents);
            }
            let config = configs.for_path(path, tree).map_err(io::Error::other)?;
            if config.excludes(path) {
                return Ok(contents);
            }
            let input = super::super::decode_utf8(contents).map_err(|message| {
                io::Error::other(format!("{}:1:1: error: {message}", path.display()))
            })?;
            return super::format_git_filter_text(path, input, *wrap, &config)
                .map(String::into_bytes)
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
        .env("YAMARK_GIT_FILTER_PATH", path)
        .env_remove(SOURCE_TREE_ENV)
        .env_remove(UNVERIFIED_SOURCE_ENV);
    // A custom command may delegate to Yamark. Give it the same checkout
    // context as the in-process driver while still running the custom command.
    if unverified_source {
        child.env(UNVERIFIED_SOURCE_ENV, "1");
    }
    if let Some(tree) = tree {
        child.env(SOURCE_TREE_ENV, tree);
    }
    let result = run_with_input(&mut child, &contents)?;
    if !result.status.success() {
        return Err(io::Error::other(format!(
            "single-file filter exited with {}",
            result.status
        )));
    }
    Ok(result.stdout)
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
