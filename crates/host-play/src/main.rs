//! `host-play` CLI: resolve and bind one immutable server profile, load its
//! shared client template, then unlock the selected vault and run its accounts.

use std::env;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use host_play::local_state::{LocalStateService, RootUse, ServerRoster, StateRoot};
use host_play::passphrase::{self, Purpose};
use host_play::profile::ServerProfile;
use host_play::profile_vault::{self, ProfileStore, VaultTarget};
use host_play::{
    parse_profile_args, profile_password, run_with_template_and_state, set_debug, ProfileOptions,
    SharedClientTemplate,
};
use vault::{Profile, ProfileSettings, VaultChange};

#[derive(Debug)]
struct Args {
    profile: ProfileOptions,
    /// `--vault-pass-stdin`: read the passphrase from a piped stdin. The
    /// passphrase itself is never an argument or an environment variable.
    pass_stdin: bool,
    users: Vec<String>,
    lowmem: bool,
    mainland: bool,
}

fn usage() -> ! {
    eprintln!(
        "usage: host-play [--profile NAME|--rs2b2t] \
         [--revision 274|289|377] [--host HOST] [--port PORT] \
         [--asset-host HOST] [--http-port PORT] [--engine PATH] \
         [--cache DIR] [--unpack DIR] [--nav-pack PATH] [--nav-flags PATH] \
         [--content DIR] [--catalog DIR] \
         [--world-members true|false] \
         [--vault-pass-stdin] [--lowmem|--highmem] [--mainland] [--debug] \
         [--user USER]... (default user: test)"
    );
    api::hostlog::exit_process(2);
}

fn parse_args_from<I>(args: I) -> Result<Args, String>
where
    I: IntoIterator<Item = String>,
{
    let (profile, remaining) = parse_profile_args(args)?;
    let mut parsed = Args {
        profile,
        pass_stdin: false,
        users: Vec::new(),
        lowmem: true,
        mainland: env::var("BOT_MAINLAND").as_deref() == Ok("1"),
    };
    let mut it = remaining.into_iter();
    while let Some(arg) = it.next() {
        if passphrase::is_removed_flag(&arg) {
            return Err(passphrase::removed_flag_error("host-play"));
        }
        match arg.as_str() {
            "--vault-pass-stdin" => parsed.pass_stdin = true,
            "--lowmem" => parsed.lowmem = true,
            "--highmem" => parsed.lowmem = false,
            "--user" => parsed.users.push(flag_value(&mut it, &arg)?),
            "--mainland" => parsed.mainland = true,
            "--debug" => set_debug(true),
            "--help" | "-h" => usage(),
            _ => return Err(format!("host-play: unknown argument: {arg}")),
        }
    }
    if parsed.users.is_empty() {
        parsed.users.push("test".into());
    }
    Ok(parsed)
}

/// The value that follows the flag `arg`.
fn flag_value(it: &mut impl Iterator<Item = String>, arg: &str) -> Result<String, String> {
    it.next()
        .ok_or_else(|| format!("host-play: missing value for {arg}"))
}

fn main() -> ExitCode {
    // Drains the stderr writer on every return path: a line logged right
    // before `return ExitCode::FAILURE` must reach stderr.
    let _drain = api::hostlog::stderr_drain();
    let raw_args: Vec<String> = env::args().skip(1).collect();
    if let Some(code) = host_play::local_state::maintenance_command(
        host_play::local_state::Frontend::Headless,
        &raw_args,
    ) {
        return ExitCode::from(code as u8);
    }
    passphrase::warn_legacy_env("host-play");
    let args = match parse_args_from(raw_args) {
        Ok(args) => args,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::FAILURE;
        }
    };
    match launch(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(code) => code,
    }
}

/// Opens the state root and the state service, then waits for the server roster.
fn open_state() -> Result<(StateRoot, Arc<LocalStateService>, ServerRoster), ExitCode> {
    let home = match client::operator_home() {
        Ok(home) => home,
        Err(error) => {
            eprintln!("host-play: cannot resolve saved-data root: {error}");
            return Err(ExitCode::FAILURE);
        }
    };
    let root = StateRoot::new(std::path::PathBuf::from(home).join(".274bot"));
    let state_root_lock = match RootUse::acquire(&root) {
        Ok(lock) => lock,
        Err(error) => {
            api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "{error}");
            return Err(ExitCode::FAILURE);
        }
    };
    let state = LocalStateService::open_process_with(
        root.clone(),
        host_play::local_state::Frontend::Headless,
        Some(state_root_lock),
    );
    let roster = match state.wait_server_roster(Duration::from_secs(30)) {
        Ok(roster) => roster,
        Err(error) => {
            api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "{error}");
            return Err(ExitCode::FAILURE);
        }
    };
    Ok((root, state, roster))
}

/// Installs the script runtime and raises the file-descriptor limit before any slot starts.
fn start_runtime() -> Result<(), ExitCode> {
    #[cfg(feature = "js")]
    {
        if let Err(error) = script_js::install_cards() {
            api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "{error}");
            return Err(ExitCode::FAILURE);
        }
        if let Err(error) = script_js::bootstrap_v8_platform() {
            api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Error, "{error}");
            return Err(ExitCode::FAILURE);
        }
    }
    // Before any slot starts: macOS defaults the soft limit to 256 open files.
    if let Some(line) = host_play::fd_limit::raise_at_startup() {
        api::host_log!(stderr; api::hostlog::Category::Lifecycle, api::hostlog::Level::Info, "{line}");
    }
    Ok(())
}

/// Resolves the selected profile against the roster, prepares its shared client
/// template, and checks that it may run bot operations.
fn resolve_template(
    args: &Args,
    root: &StateRoot,
    roster: &ServerRoster,
) -> Result<(Arc<SharedClientTemplate>, Arc<ServerProfile>), ExitCode> {
    // Resolve, prepare and decode before opening or creating a vault.
    // Revision-specific resource and host-action checks stay fail-closed.
    let environment = host_play::profile::ProfileEnvironment::capture();
    let selection = match args
        .profile
        .resolve_with_roster(None, &environment, root, roster)
    {
        Ok(selection) => selection,
        Err(msg) => {
            eprintln!("host-play: server profile: {msg}");
            return Err(ExitCode::FAILURE);
        }
    };
    let template = match selection.prepare_template() {
        Ok(template) => template,
        Err(msg) => {
            eprintln!("host-play: server profile: {msg}");
            return Err(ExitCode::FAILURE);
        }
    };
    let profile = template.profile().clone();
    if let Err(msg) = profile.require_bot_operation() {
        eprintln!("host-play: {msg}");
        return Err(ExitCode::FAILURE);
    }
    Ok((template, profile))
}

/// Unlocks the selected profile's vault and returns the accounts for `--user`:
/// each saved account as stored, and each missing one created and committed.
fn unlock_and_seed_profiles(
    args: &Args,
    profile: &ServerProfile,
    state: &Arc<LocalStateService>,
) -> Result<Vec<Profile>, ExitCode> {
    let vault_path = profile.vault_path();
    let target = match VaultTarget::for_profile(profile) {
        Ok(target) => target,
        Err(error) => {
            eprintln!("host-play: vault {}: {error}", vault_path.display());
            return Err(ExitCode::FAILURE);
        }
    };
    let pass = match passphrase::obtain(
        "host-play",
        args.pass_stdin,
        Purpose::for_vault(vault_path.is_file()),
    ) {
        Ok(pass) => pass,
        Err(msg) => {
            eprintln!("host-play: {msg}");
            return Err(ExitCode::FAILURE);
        }
    };
    let vault = match profile_vault::open_or_create(state, &target, &pass) {
        Ok(vault) => vault,
        Err(error) => {
            eprintln!("host-play: vault {}: {error}", vault_path.display());
            return Err(ExitCode::FAILURE);
        }
    };
    // The passphrase has done its job; do not keep it through the long run.
    drop(pass);

    let mut profiles = Vec::new();
    let mut store = ProfileStore::joined(vault.store(), Arc::clone(state));
    for (i, username) in args.users.iter().enumerate() {
        match vault.get(username) {
            Some(existing) => profiles.push(existing.clone()),
            None => {
                let account = new_account(username, i);
                if let Err(error) = store.commit(&[VaultChange::Upsert(account.clone())]) {
                    eprintln!(
                        "host-play: could not save profile {username} to vault {}: {error}",
                        vault_path.display()
                    );
                    return Err(ExitCode::FAILURE);
                }
                profiles.push(account);
            }
        }
    }
    // The vault is only needed to seed the profiles: release its derived key
    // before the long run.
    drop(store);
    drop(vault);
    Ok(profiles)
}

/// The account a missing `--user` is created as; `index` is its place in the
/// `--user` order.
fn new_account(username: &str, index: usize) -> Profile {
    Profile {
        username: username.to_string(),
        password: profile_password(username).into(),
        uid: 274_000_000 + index as i32 + 1,
        settings: ProfileSettings::default(),
    }
}

/// Runs the host from the opened state to the end of its `Play`.
fn launch(args: Args) -> Result<(), ExitCode> {
    let (root, state, roster) = open_state()?;
    start_runtime()?;
    let (template, profile) = resolve_template(&args, &root, &roster)?;
    let mut profiles = unlock_and_seed_profiles(&args, &profile, &state)?;
    if !args.lowmem {
        for account in profiles.iter_mut() {
            account.settings.lowmem = false;
        }
    }
    if host_play::debug_enabled() {
        eprintln!(
            "host-play: running {} profile(s) via {}",
            profiles.len(),
            profile.label()
        );
    }
    // One writer and one connection for the process: this launch owns the
    // root's state service, and the `Play` runs over it.
    // The same service hydrated the launch roster and is handed to Play.
    let play = match run_with_template_and_state(
        template,
        args.mainland,
        Some(state),
        profiles,
        |_| (None, None),
        |_, _, _| {},
    ) {
        Ok(play) => play,
        Err(msg) => {
            eprintln!("host-play: {msg}");
            return Err(ExitCode::FAILURE);
        }
    };
    play.join();
    Ok(())
}
