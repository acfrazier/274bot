//! Public endpoint rosters resolved from the current server profiles.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicWorld {
    pub number: u16,
    pub host: String,
    pub port: u16,
    pub node_id: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicWorlds {
    pub schema_version: u32,
    pub worlds: Vec<PublicWorld>,
}

impl Default for PublicWorlds {
    fn default() -> Self {
        Self {
            schema_version: 1,
            worlds: vec![
                PublicWorld {
                    number: 1,
                    host: "w1.rs2b2t.com".into(),
                    port: 443,
                    node_id: 10,
                },
                PublicWorld {
                    number: 2,
                    host: "w2.rs2b2t.com".into(),
                    port: 443,
                    node_id: 11,
                },
                PublicWorld {
                    number: 3,
                    host: "w3.rs2b2t.com".into(),
                    port: 443,
                    node_id: 12,
                },
            ],
        }
    }
}

fn is_numbered_wss_world(world: &PublicWorld, expected_domain: &str) -> bool {
    if world.port != 443 {
        return false;
    }
    let Some((label, domain)) = world.host.split_once('.') else {
        return false;
    };
    if !domain.eq_ignore_ascii_case(expected_domain) {
        return false;
    }
    matches!(
        label.as_bytes().split_first(),
        Some((prefix, number))
            if prefix.eq_ignore_ascii_case(&b'w')
                && !number.is_empty()
                && number.iter().all(u8::is_ascii_digit)
    )
}

impl PublicWorlds {
    /// Membership is process-wide, including automatic full-world fallback.
    /// Never infer it from just the selected endpoint of a mixed roster.
    fn is_numbered_wss_roster(&self, expected_domain: &str) -> bool {
        !self.worlds.is_empty()
            && self
                .worlds
                .iter()
                .all(|world| is_numbered_wss_world(world, expected_domain))
    }
    pub(crate) fn is_rs2b2t_members_roster(&self) -> bool {
        self.is_numbered_wss_roster("rs2b2t.com")
    }

    pub(crate) fn is_fairyring_beta_members_roster(&self) -> bool {
        self.is_numbered_wss_roster("fairyring.rs")
    }

    pub fn by_number(&self, number: u16) -> Option<&PublicWorld> {
        self.worlds.iter().find(|world| world.number == number)
    }

    pub fn by_endpoint(&self, host: &str, port: u16) -> Option<&PublicWorld> {
        self.worlds
            .iter()
            .find(|world| world.host == host && world.port == port)
    }
}

/// Per-slot full-world round: rotate on 7, pause only after visiting every world.
#[derive(Debug)]
pub struct WorldRound {
    pub index: usize,
    full_in_round: usize,
    choice: Option<u16>,
    auto_default: Option<u16>,
}

/// A slot's next action after a login error. Callers can supply a pinned
/// world to `WorldRound::new` without changing this fallback policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorldErrorStep {
    Stay,
    SwitchNow,
    SwitchAfterWait,
}

impl WorldRound {
    pub fn new(
        worlds: &PublicWorlds,
        choice: Option<u16>,
        auto_default: Option<u16>,
    ) -> Result<Self, String> {
        let number = choice.or(auto_default);

        let index = match number {
            None => 0,
            Some(n) => worlds
                .worlds
                .iter()
                .position(|w| w.number == n)
                .ok_or_else(|| format!("world {n} is not in the configured public worlds"))?,
        };
        Ok(Self {
            index,
            full_in_round: 0,
            choice,
            auto_default,
        })
    }

    pub fn preference(&self) -> Option<u16> {
        self.choice
    }

    /// Rebuild this round when the operator's account preference changed.
    /// Auto rotation does not count as a preference change: `choice` stays
    /// `None` while `index` advances through full worlds.
    pub fn reselect_if_changed(
        &mut self,
        worlds: &PublicWorlds,
        choice: Option<u16>,
    ) -> Result<bool, String> {
        if self.choice == choice {
            return Ok(false);
        }
        *self = Self::new(worlds, choice, self.auto_default)?;
        Ok(true)
    }

    /// Only response 7 rotates an auto account. A non-full error starts a
    /// fresh round; a pinned choice never changes worlds.
    pub fn on_login_error(&mut self, code: i32, world_count: usize) -> WorldErrorStep {
        if code != 7 {
            self.full_in_round = 0;
            return WorldErrorStep::Stay;
        }
        if self.choice.is_some() || world_count == 1 {
            return WorldErrorStep::Stay;
        }
        self.full_in_round += 1;
        self.index = (self.index + 1) % world_count;
        if self.full_in_round == world_count {
            self.full_in_round = 0;
            WorldErrorStep::SwitchAfterWait
        } else {
            WorldErrorStep::SwitchNow
        }
    }

    pub fn reset(&mut self) {
        self.full_in_round = 0;
    }
}

/// A wrong-key response triggers at most one forced refetch until the next
/// successful login or world switch.
pub fn refresh_after_login_error(code: i32, refreshed: &mut bool) -> bool {
    if code == 6 && !*refreshed {
        *refreshed = true;
        true
    } else {
        false
    }
}

/// Mark a public world's cached RSA modulus stale after a terminal code-6
/// refusal so the next explicitly authorized login fetches a fresh key without
/// scheduling an automatic retry.
pub fn mark_modulus_stale(host: &str) {
    MODULI.lock().remove(host);
}
static MODULI: std::sync::LazyLock<parking_lot::Mutex<std::collections::HashMap<String, String>>> =
    std::sync::LazyLock::new(Default::default);

/// Called on the slot thread, never in a frontend paint callback.
pub fn modulus_for(
    world: &PublicWorld,
    refresh: bool,
    fetch: impl FnOnce(&str, u16) -> Option<String>,
) -> Result<String, String> {
    let cache = &*MODULI;
    if !refresh {
        if let Some(value) = cache.lock().get(&world.host) {
            return Ok(value.clone());
        }
    }
    match fetch(&world.host, world.port).filter(|digits| is_plausible_modulus(digits)) {
        Some(value) => {
            cache.lock().insert(world.host.clone(), value.clone());
            Ok(value)
        }
        None => {
            cache.lock().remove(&world.host);
            if is_numbered_wss_world(world, "rs2b2t.com") {
                Ok(client_adapter::PROD_LOGIN_RSAN.into())
            } else {
                Err(format!(
                    "failed to fetch served login key from https://{}:{}/client/client.js; \
                     check network connectivity or configure an inline login_key for this server profile",
                    world.host, world.port
                ))
            }
        }
    }
}

/// A served login modulus: at least 250 decimal digits and not all zero.
fn is_plausible_modulus(digits: &str) -> bool {
    let mut nonzero = false;
    digits.len() >= 250
        && digits.bytes().all(|b| {
            nonzero |= b != b'0';
            b.is_ascii_digit()
        })
        && nonzero
}
