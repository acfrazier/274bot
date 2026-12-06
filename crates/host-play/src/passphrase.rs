//! How a front end obtains the vault passphrase.
//!
//! Never from the environment and never from the command line: both are
//! readable by every other local user (`ps`, `/proc/<pid>/environ`, `ps eww`)
//! and inherited by every child process. The two channels are
//!
//! - a **hidden prompt** on the terminal, used whenever standard input is a
//!   terminal (a new vault asks twice), and
//! - **standard input**, one line, when the front end is started with
//!   `--vault-pass-stdin` and stdin is a pipe or file (launchers, CI,
//!   harnesses: `printf '%s\n' "$PASS" | tui-play --vault-pass-stdin`).
//!
//! The panel additionally has its in-window prompt. `BOT_VAULT_PASS` and
//! `--vault-pass PASS` are gone with no alias: [`legacy_env_notice`] tells an
//! operator whose shell still exports the variable that it is ignored, and
//! [`removed_flag_error`] rejects the flag without echoing the value.
//!
//! Wiping is best effort. The buffers that carry the passphrase from here are
//! reserved at [`MAX_PASSPHRASE_BYTES`] up front (input past it is refused, or
//! ignored at the prompt) so none grows and leaves a freed copy, and they are
//! zeroed when dropped. Not covered: the standard library's buffered `stdin`
//! reader, which keeps its own copy of what it read from a pipe and is not
//! wiped; the terminal driver's queue; and the key-derivation internals.

use std::io::{BufRead, IsTerminal, Write};

use vault::{check_new_passphrase, Secret};
use zeroize::Zeroizing;

/// The variable that used to carry the passphrase. It is no longer read.
pub const LEGACY_ENV: &str = "BOT_VAULT_PASS";

/// The longest passphrase either channel accepts. The vault itself accepts any
/// length; this bounds what is read from a pipe or typed into the prompt.
pub const MAX_PASSPHRASE_BYTES: usize = 4096;

/// How many times a prompt for a new passphrase asks again after a rejected
/// or mismatched entry before giving up.
const MAX_ATTEMPTS: usize = 3;

/// Why the passphrase is being read: an existing vault is opened with whatever
/// passphrase decrypts it; a new vault's passphrase must be non-empty after
/// surrounding whitespace is trimmed and is entered twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Unlock,
    Create,
}

impl Purpose {
    /// `Create` when no vault exists at the path yet, else `Unlock`.
    pub fn for_vault(exists: bool) -> Self {
        if exists {
            Self::Unlock
        } else {
            Self::Create
        }
    }
}

/// Reads the passphrase for `purpose` through the channel the process has: the
/// hidden prompt when stdin is a terminal, else one line of stdin when
/// `from_stdin` (`--vault-pass-stdin`) was given, else an error saying so.
/// `program` names the caller in prompts and notes printed while asking; the
/// returned error is for the caller to print under its own name.
pub fn obtain(program: &str, from_stdin: bool, purpose: Purpose) -> Result<Secret, String> {
    if std::io::stdin().is_terminal() {
        return ask(program, purpose, &mut read_hidden, &mut std::io::stderr());
    }
    if !from_stdin {
        return Err(
            "no terminal to ask for the vault passphrase on; pipe it in and pass \
             --vault-pass-stdin"
                .into(),
        );
    }
    let secret =
        read_line_from(std::io::stdin().lock()).map_err(|e| format!("vault passphrase: {e}"))?;
    if purpose == Purpose::Create {
        check_new_passphrase(&secret).map_err(|e| e.to_string())?;
    }
    Ok(secret)
}

/// The prompting policy over an injected `read` (one hidden line per call,
/// given its prompt) and note sink, so it can be tested without a terminal.
fn ask(
    program: &str,
    purpose: Purpose,
    read: &mut dyn FnMut(&str) -> Result<Secret, String>,
    notes: &mut dyn Write,
) -> Result<Secret, String> {
    if purpose == Purpose::Unlock {
        return read("Vault passphrase: ");
    }
    for _ in 0..MAX_ATTEMPTS {
        let first = read("New vault passphrase: ")?;
        if let Err(e) = check_new_passphrase(&first) {
            let _ = writeln!(notes, "{program}: {e}");
            continue;
        }
        let second = read("Repeat the passphrase: ")?;
        if first == second {
            return Ok(first);
        }
        let _ = writeln!(notes, "{program}: the passphrases do not match");
    }
    Err(format!(
        "no valid new vault passphrase after {MAX_ATTEMPTS} attempts"
    ))
}

/// One line from `reader`: everything before the first `\n`, with a `\r\n` or
/// `\n` line ending removed and nothing else trimmed. Refuses an empty line,
/// end of input before any byte, a line longer than [`MAX_PASSPHRASE_BYTES`],
/// and text that is not UTF-8. Only the first line is consumed.
pub fn read_line_from(reader: impl BufRead) -> Result<Secret, String> {
    // Room for the longest passphrase and its `\r\n`, reserved up front: a
    // buffer that grew would leave freed, unwiped copies of the text behind.
    let mut raw = Zeroizing::new(Vec::with_capacity(MAX_PASSPHRASE_BYTES + 2));
    reader
        .take(MAX_PASSPHRASE_BYTES as u64 + 2)
        .read_until(b'\n', &mut raw)
        .map_err(|e| format!("cannot read standard input: {e}"))?;
    if raw.is_empty() {
        return Err("standard input closed before a passphrase was sent".into());
    }
    if raw.last() == Some(&b'\n') {
        raw.pop();
        if raw.last() == Some(&b'\r') {
            raw.pop();
        }
    }
    if raw.is_empty() {
        return Err("the passphrase line is empty".into());
    }
    if raw.len() > MAX_PASSPHRASE_BYTES {
        return Err(format!(
            "the passphrase is longer than {MAX_PASSPHRASE_BYTES} bytes"
        ));
    }
    match String::from_utf8(std::mem::take(&mut *raw)) {
        Ok(text) => Ok(Secret::from(text)),
        Err(bad) => {
            drop(Zeroizing::new(bad.into_bytes()));
            Err("the passphrase is not valid UTF-8".into())
        }
    }
}

/// Reads one hidden line from the terminal: raw mode from before the prompt is
/// shown (so input sent the moment it appears is never echoed) until the line
/// ends. Enter (`\r`, or `\n` which raw mode reports as Ctrl-J) ends it,
/// Backspace edits, Ctrl-U clears, Ctrl-C, Ctrl-D and Esc cancel. The terminal
/// is restored on every path.
fn read_hidden(prompt: &str) -> Result<Secret, String> {
    use crossterm::event::{poll, read};
    use std::time::Duration;

    struct RawGuard;
    impl Drop for RawGuard {
        fn drop(&mut self) {
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }

    crossterm::terminal::enable_raw_mode()
        .map_err(|e| format!("cannot read from the terminal: {e}"))?;
    let _restore = RawGuard;
    let mut err = std::io::stderr();
    let _ = write!(err, "{prompt}");
    let _ = err.flush();

    // Reserved at the limit and never grown past it (see `apply_key`).
    let mut typed = Secret::with_capacity(MAX_PASSPHRASE_BYTES);
    let outcome = loop {
        let (code, modifiers) = match next_key_press() {
            Ok(Some(key)) => key,
            Ok(None) => continue,
            Err(e) => break Err(e),
        };
        if let Some(end) = apply_key(&mut typed, code, modifiers) {
            break end;
        }
    };
    let _ = write!(err, "\r\n");
    let _ = err.flush();
    let carriage_return = outcome?;
    // A CRLF pair arrives as two events; swallow the second so it is
    // not left to whatever reads the terminal next.
    if carriage_return && poll(Duration::from_millis(10)).unwrap_or(false) {
        let _ = read();
    }
    Ok(typed)
}

/// The next key press from the terminal, `None` for any other event.
fn next_key_press(
) -> Result<Option<(crossterm::event::KeyCode, crossterm::event::KeyModifiers)>, String> {
    use crossterm::event::{read, Event, KeyEvent, KeyEventKind};

    let event = read().map_err(|e| format!("cannot read from the terminal: {e}"))?;
    Ok(match event {
        Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press | KeyEventKind::Repeat,
            ..
        }) => Some((code, modifiers)),
        _ => None,
    })
}

/// Applies one key press to the line being typed. `Some` ends the read:
/// `Ok(true)` on Enter, `Ok(false)` on Ctrl-J or Ctrl-M, and `Err` on cancel.
fn apply_key(
    typed: &mut Secret,
    code: crossterm::event::KeyCode,
    modifiers: crossterm::event::KeyModifiers,
) -> Option<Result<bool, String>> {
    use crossterm::event::{KeyCode, KeyModifiers};

    // AltGr arrives as Ctrl+Alt on Windows and types a character.
    let ctrl = modifiers.contains(KeyModifiers::CONTROL) && !modifiers.contains(KeyModifiers::ALT);
    match code {
        KeyCode::Enter => Some(Ok(true)),
        KeyCode::Char('j' | 'm') if ctrl => Some(Ok(false)),
        KeyCode::Esc => Some(Err("cancelled".to_string())),
        KeyCode::Char('c' | 'd') if ctrl => Some(Err("cancelled".to_string())),
        KeyCode::Char('u') if ctrl => {
            typed.clear();
            None
        }
        KeyCode::Backspace => {
            typed.pop();
            None
        }
        // Input past the limit is ignored: growing the buffer would leave
        // an unwiped copy of the text in freed memory.
        KeyCode::Char(c) if !ctrl && typed.len() + c.len_utf8() <= MAX_PASSPHRASE_BYTES => {
            typed.push(c);
            None
        }
        _ => None,
    }
}

/// The notice for an operator whose environment still carries
/// [`LEGACY_ENV`]: it is ignored (not honoured as an alias), and leaving it
/// exported keeps the passphrase visible to other local users and every child
/// process. `lookup` is the environment, injected for tests.
pub fn legacy_env_notice(
    program: &str,
    lookup: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<String> {
    lookup(LEGACY_ENV).map(|_| {
        format!(
            "{program}: {LEGACY_ENV} is set but is no longer read. Unset it: an exported \
             passphrase is visible to other local users and to every child process. Enter the \
             passphrase at the prompt, or pipe it in with --vault-pass-stdin"
        )
    })
}

/// Prints [`legacy_env_notice`] for the real environment to stderr.
pub fn warn_legacy_env(program: &str) {
    if let Some(notice) = legacy_env_notice(program, |name| std::env::var_os(name)) {
        eprintln!("{notice}");
    }
}

/// True for `--vault-pass` and `--vault-pass=VALUE`, the removed flag.
pub fn is_removed_flag(arg: &str) -> bool {
    arg == "--vault-pass" || arg.starts_with("--vault-pass=")
}

/// The error for the removed flag. It never repeats the flag's value.
pub fn removed_flag_error(program: &str) -> String {
    format!(
        "{program}: --vault-pass was removed: a passphrase on the command line is visible to \
         every local user in the process list. Enter it at the prompt, or pipe it in and pass \
         --vault-pass-stdin"
    )
}
