use std::env;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::Options;

struct ParsedFlags {
    list: bool,
    all: bool,
    selected: Vec<String>,
    log_dir: Option<PathBuf>,
    cache_dir: Option<PathBuf>,
}

pub(super) fn parse_options(args: Vec<String>, root: &Path) -> Result<Options, String> {
    let flags = parse_flag_list(&args)?;
    validate_flag_combo(&flags)?;
    let log_dir = resolve_path(
        root,
        flags
            .log_dir
            .unwrap_or_else(|| PathBuf::from("target/xtask-ci")),
    );
    let cache_dir = resolve_cache_dir(root, flags.cache_dir);
    Ok(Options {
        log_dir,
        cache_dir,
        list: flags.list,
        all: flags.all,
        selected: flags.selected,
    })
}

fn parse_flag_list(args: &[String]) -> Result<ParsedFlags, String> {
    let mut flags = ParsedFlags {
        list: false,
        all: false,
        selected: Vec::new(),
        log_dir: None,
        cache_dir: None,
    };
    let mut index = 0;
    while index < args.len() {
        index = consume_flag(args, index, &mut flags)?;
    }
    Ok(flags)
}

fn consume_flag(args: &[String], index: usize, flags: &mut ParsedFlags) -> Result<usize, String> {
    let arg = &args[index];
    if arg == "--list" {
        flags.list = true;
        return Ok(index + 1);
    }
    if arg == "--all" {
        flags.all = true;
        return Ok(index + 1);
    }
    if let Some(next) = consume_path_flag(args, index, flags)? {
        return Ok(next);
    }
    if arg.starts_with('-') {
        return Err(format!("unknown option `{arg}`"));
    }
    flags.selected.push(arg.clone());
    Ok(index + 1)
}

fn consume_path_flag(
    args: &[String],
    index: usize,
    flags: &mut ParsedFlags,
) -> Result<Option<usize>, String> {
    let arg = &args[index];
    if let Some(value) = arg.strip_prefix("--log-dir=") {
        flags.log_dir = Some(PathBuf::from(value));
        return Ok(Some(index + 1));
    }
    if let Some(value) = arg.strip_prefix("--cache-dir=") {
        flags.cache_dir = Some(PathBuf::from(value));
        return Ok(Some(index + 1));
    }
    if arg == "--log-dir" || arg == "--cache-dir" {
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("{arg} requires a value"))?;
        if arg == "--log-dir" {
            flags.log_dir = Some(PathBuf::from(value));
        } else {
            flags.cache_dir = Some(PathBuf::from(value));
        }
        return Ok(Some(index + 2));
    }
    Ok(None)
}

fn validate_flag_combo(flags: &ParsedFlags) -> Result<(), String> {
    if flags.list && (flags.all || !flags.selected.is_empty()) {
        return Err("--list cannot be combined with --all or step names".to_owned());
    }
    if flags.all && !flags.selected.is_empty() {
        return Err("--all cannot be combined with step names".to_owned());
    }
    if !flags.list && !flags.all && flags.selected.is_empty() {
        return Err("select --all or one or more step names".to_owned());
    }
    Ok(())
}

fn resolve_cache_dir(root: &Path, explicit: Option<PathBuf>) -> PathBuf {
    match explicit {
        Some(path) => resolve_path(root, path),
        None => env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".cache/274bot-ci"))
            .unwrap_or_else(|| root.join("target/xtask-ci/cache")),
    }
}

pub(super) fn resolve_path(root: &Path, path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

pub(super) fn workspace_root() -> PathBuf {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    manifest_dir
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(super) fn print_failed_log(path: &Path) -> io::Result<()> {
    let mut log = File::open(path)?;
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "== {}: last 200 log lines ==", path.display())?;
    copy_log_tail(&mut log, &mut stdout, 200)?;
    writeln!(stdout, "\n== end of {} ==", path.display())
}

pub(super) fn copy_log_tail(
    log: &mut (impl Read + Seek),
    output: &mut impl Write,
    max_lines: usize,
) -> io::Result<()> {
    if max_lines == 0 {
        return Ok(());
    }
    let start = find_tail_start(log, max_lines)?;
    log.seek(SeekFrom::Start(start))?;
    io::copy(log, output)?;
    Ok(())
}

fn find_tail_start(log: &mut (impl Read + Seek), max_lines: usize) -> io::Result<u64> {
    let mut end = log.seek(SeekFrom::End(0))?;
    let mut remaining = max_lines;
    let mut last_byte = true;
    let mut buffer = [0; 8192];
    while end > 0 {
        let length = end.min(buffer.len() as u64) as usize;
        let start = end - length as u64;
        log.seek(SeekFrom::Start(start))?;
        log.read_exact(&mut buffer[..length])?;
        if let Some(offset) = scan_chunk_newlines(&buffer[..length], &mut remaining, &mut last_byte)
        {
            return Ok(start + offset);
        }
        end = start;
    }
    Ok(0)
}

fn scan_chunk_newlines(chunk: &[u8], remaining: &mut usize, last_byte: &mut bool) -> Option<u64> {
    for index in (0..chunk.len()).rev() {
        let byte = chunk[index];
        if *last_byte {
            *last_byte = false;
            if byte == b'\n' {
                continue;
            }
        }
        if byte == b'\n' {
            *remaining -= 1;
            if *remaining == 0 {
                return Some(index as u64 + 1);
            }
        }
    }
    None
}
