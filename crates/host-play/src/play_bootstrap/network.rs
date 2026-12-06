//! Host validation for a play connection: loopback hosts, and whether a
//! plaintext off-host endpoint is allowed.

/// Whether `host` is loopback (local engine RSA is safe).
pub fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.trim()
            .trim_end_matches('.')
            .to_ascii_lowercase()
            .as_str(),
        "127.0.0.1" | "localhost" | "::1"
    )
}

/// Refuse a non-loopback play host while local (well-known Java) RSA is active.
/// Refuse plaintext off-loopback unless the selected profile opted in.
pub fn validate_play_host(host: &str, allow_plaintext_offhost: bool) -> Result<(), &'static str> {
    if !allow_plaintext_offhost && !is_loopback_host(host) {
        Err("host-play: non-loopback tcp requires allow_plaintext_offhost")
    } else {
        Ok(())
    }
}
