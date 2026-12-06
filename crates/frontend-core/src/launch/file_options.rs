//! Scenario-file flags: `--live-file` / `--live script_<id>` selects the
//! File scenario, and the options that ride along with it (`--case`,
//! `--evidence`, `--expect`, `--seed-pack`, `--seed-pack-grant`). Any
//! argument that is not a scenario-file flag stays with the calling front
//! end.

use std::path::PathBuf;

use host_play::scenario_luau::{FileOptions, FileSource};

/// Consume scenario-file flags, returning the parsed file options and the
/// arguments owned by the calling front end. `--live-file PATH` selects a
/// path; `--live script_<id>` selects a registry id implemented as a File
/// scenario. Any other `--live` value stays with the front end.
#[cfg(feature = "scenario-luau")]
pub fn parse_file_options(
    args: impl IntoIterator<Item = impl AsRef<str>>,
) -> Result<(Option<FileOptions>, Vec<String>), String> {
    let mut flags = FileFlags::new();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        match arg.as_ref() {
            "--live-file" => parse_live_file(&mut it, &mut flags)?,
            "--live" => parse_live(&mut it, &mut flags)?,
            "--case" => parse_case(&mut it, &mut flags)?,
            "--evidence" => parse_evidence(&mut it, &mut flags)?,
            "--expect" => parse_expect(&mut it, &mut flags)?,
            "--seed-pack" => parse_seed_pack(&mut it, &mut flags)?,
            "--seed-pack-grant" => parse_seed_pack_grant(&mut it, &mut flags)?,
            _ => flags.rest.push(arg.as_ref().to_owned()),
        }
    }
    flags.into_options()
}

/// The scenario-file flags parsed so far, and the arguments the calling
/// front end owns.
#[cfg(feature = "scenario-luau")]
struct FileFlags {
    source: Option<FileSource>,
    case: Option<String>,
    evidence: Option<PathBuf>,
    expect_engine: Option<String>,
    expect_content: Option<String>,
    expect_crc: Option<String>,
    seed_pack: Option<PathBuf>,
    seed_pack_grant: Option<String>,
    rest: Vec<String>,
}

#[cfg(feature = "scenario-luau")]
impl FileFlags {
    fn new() -> Self {
        Self {
            source: None,
            case: None,
            evidence: None,
            expect_engine: None,
            expect_content: None,
            expect_crc: None,
            seed_pack: None,
            seed_pack_grant: None,
            rest: Vec::new(),
        }
    }

    /// The parsed options once every argument is consumed: the scenario
    /// source is required; the other flags only ride along with it.
    fn into_options(self) -> Result<(Option<FileOptions>, Vec<String>), String> {
        let riding_along = self.case.is_some()
            || self.evidence.is_some()
            || self.expect_engine.is_some()
            || self.expect_content.is_some()
            || self.expect_crc.is_some()
            || self.seed_pack.is_some()
            || self.seed_pack_grant.is_some();
        let Self {
            source,
            case,
            evidence,
            expect_engine,
            expect_content,
            expect_crc,
            seed_pack,
            seed_pack_grant,
            rest,
        } = self;
        let Some(source) = source else {
            if riding_along {
                return Err(
                    "--case, --evidence, --expect, --seed-pack and --seed-pack-grant require --live-file or a File scenario --live script_<id>"
                        .into(),
                );
            }
            return Ok((None, rest));
        };
        Ok((
            Some(FileOptions {
                source,
                case,
                evidence,
                expect_engine,
                expect_content,
                expect_crc,
                seed_pack,
                seed_pack_grant,
            }),
            rest,
        ))
    }
}

/// `--live-file PATH`: the File scenario source path.
#[cfg(feature = "scenario-luau")]
fn parse_live_file<T: AsRef<str>>(
    it: &mut impl Iterator<Item = T>,
    flags: &mut FileFlags,
) -> Result<(), String> {
    let value = next_file_option_value(it, "--live-file")?;
    if value.is_empty() {
        return Err("--live-file needs a non-empty path".into());
    }
    set_file_option(
        &mut flags.source,
        FileSource::Path(PathBuf::from(value)),
        "a File scenario source",
    )
}

/// `--live script_<id>`: a registry File scenario. Any other value stays
/// with the front end.
#[cfg(feature = "scenario-luau")]
fn parse_live<T: AsRef<str>>(
    it: &mut impl Iterator<Item = T>,
    flags: &mut FileFlags,
) -> Result<(), String> {
    let Some(value) = it.next() else {
        flags.rest.push("--live".to_owned());
        return Ok(());
    };
    let value = value.as_ref();
    let id = value.strip_prefix("script_").unwrap_or(value);
    match FileSource::registered(id) {
        Some(registered) => {
            set_file_option(&mut flags.source, registered, "a File scenario source")
        }
        None => {
            flags.rest.extend(["--live".to_owned(), value.to_owned()]);
            Ok(())
        }
    }
}

/// `--case NAME`: the scenario case to run.
#[cfg(feature = "scenario-luau")]
fn parse_case<T: AsRef<str>>(
    it: &mut impl Iterator<Item = T>,
    flags: &mut FileFlags,
) -> Result<(), String> {
    let value = next_file_option_value(it, "--case")?;
    if value.is_empty() {
        return Err("--case needs a non-empty name".into());
    }
    set_file_option(&mut flags.case, value, "--case")
}

/// `--evidence PATH`: the evidence directory.
#[cfg(feature = "scenario-luau")]
fn parse_evidence<T: AsRef<str>>(
    it: &mut impl Iterator<Item = T>,
    flags: &mut FileFlags,
) -> Result<(), String> {
    let value = next_file_option_value(it, "--evidence")?;
    if value.is_empty() {
        return Err("--evidence needs a non-empty path".into());
    }
    set_file_option(&mut flags.evidence, PathBuf::from(value), "--evidence")
}

/// `--expect engine=<SHA>`, `content=<SHA>` or `crc=<SHA256>`: the
/// identity the scenario must run against.
#[cfg(feature = "scenario-luau")]
fn parse_expect<T: AsRef<str>>(
    it: &mut impl Iterator<Item = T>,
    flags: &mut FileFlags,
) -> Result<(), String> {
    let value = next_file_option_value(it, "--expect")?;
    let (kind, value) = value
        .split_once('=')
        .filter(|(kind, value)| !kind.is_empty() && !value.is_empty())
        .ok_or("--expect needs engine=<SHA>, content=<SHA> or crc=<SHA256>")?;
    let (slot, label) = match kind {
        "engine" => (&mut flags.expect_engine, "engine"),
        "content" => (&mut flags.expect_content, "content"),
        "crc" => (&mut flags.expect_crc, "crc"),
        _ => {
            return Err(format!(
                "--expect has unknown identity {kind:?}; expected engine, content or crc"
            ))
        }
    };
    set_file_option(slot, value.to_owned(), &format!("--expect {label}"))
}

/// `--seed-pack PATH`: the seed pack to run from.
#[cfg(feature = "scenario-luau")]
fn parse_seed_pack<T: AsRef<str>>(
    it: &mut impl Iterator<Item = T>,
    flags: &mut FileFlags,
) -> Result<(), String> {
    let value = next_file_option_value(it, "--seed-pack")?;
    if value.is_empty() {
        return Err("--seed-pack needs a non-empty path".into());
    }
    set_file_option(&mut flags.seed_pack, PathBuf::from(value), "--seed-pack")
}

/// `--seed-pack-grant IDENTITY`: the grant the seed pack runs under.
#[cfg(feature = "scenario-luau")]
fn parse_seed_pack_grant<T: AsRef<str>>(
    it: &mut impl Iterator<Item = T>,
    flags: &mut FileFlags,
) -> Result<(), String> {
    let value = next_file_option_value(it, "--seed-pack-grant")?;
    if value.is_empty() {
        return Err("--seed-pack-grant needs a non-empty identity".into());
    }
    set_file_option(&mut flags.seed_pack_grant, value, "--seed-pack-grant")
}

#[cfg(feature = "scenario-luau")]
fn next_file_option_value<T: AsRef<str>>(
    it: &mut impl Iterator<Item = T>,
    flag: &str,
) -> Result<String, String> {
    it.next()
        .map(|value| value.as_ref().to_owned())
        .ok_or_else(|| format!("{flag} needs a value"))
}

#[cfg(feature = "scenario-luau")]
fn set_file_option<T>(slot: &mut Option<T>, value: T, flag: &str) -> Result<(), String> {
    if slot.is_some() {
        return Err(format!("{flag} may be supplied only once"));
    }
    *slot = Some(value);
    Ok(())
}
