//! Unix-domain-socket JSON-lines RPC client for the Lost City 289 `LOCKSTEP_SOCK` control loop.

use std::collections::BTreeMap;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::{de::DeserializeOwned, Deserialize};
use serde_json::{json, Value};

use super::LockstepGymError;

/// Active arena NPC summary returned by `reset(seed, spec)`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, serde::Serialize)]
pub struct ArenaNpcInfo {
    /// Server NPC slot index (`1..8192`).
    pub nid: i32,
    /// Packed `NpcType` ID.
    #[serde(rename = "type")]
    pub npc_type: i32,
    /// Optional `NpcType.debugname`.
    pub name: Option<String>,
    /// World X coordinate after reset.
    pub x: i32,
    /// World Z coordinate after reset.
    pub z: i32,
    /// Current hitpoints after reset.
    pub hp: i32,
}

/// Reply returned by `{"cmd": "wait_login", "players": N}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WaitLoginReply {
    /// Authoritative `World.currentTick` after processing pending logins.
    pub tick: u64,
    /// Active 1-based server player slots in `playerLoop` order.
    pub slots: Vec<i32>,
    /// Cumulative TCP bytes written per server slot (`String(slot) -> bytes`).
    #[serde(rename = "outBytes")]
    pub out_bytes: BTreeMap<String, u64>,
}

/// Reply returned by `{"cmd": "reset", "seed": ..., "spec": ...}`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ResetReply {
    /// Authoritative `World.currentTick` after the reset settle cycle (`1`).
    pub tick: u64,
    /// Engine state scrub latency (excluding settle cycle), in milliseconds.
    #[serde(rename = "scrubMs")]
    pub scrub_ms: f64,
    /// Total engine `resetArena` latency (including settle cycle), in milliseconds.
    #[serde(rename = "resetMs")]
    pub reset_ms: f64,
    /// Active 1-based server player slots scrubbed during reset.
    pub slots: Vec<i32>,
    /// Nearby active NPCs inside the arena radius after reset.
    #[serde(rename = "arenaNpcs")]
    pub arena_npcs: Vec<ArenaNpcInfo>,
    /// Server `inventory:inv` component ID (`3214` on rev 289).
    #[serde(rename = "invCom")]
    pub inv_com: i32,
    /// Cumulative TCP bytes written per server slot after the settle cycle.
    #[serde(rename = "outBytes")]
    pub out_bytes: BTreeMap<String, u64>,
}

/// Reply returned by `{"cmd": "step", "n": ..., "expectedBytes": ...}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct StepReply {
    /// Authoritative `World.currentTick` after stepping `n` cycles.
    pub tick: u64,
    /// Cumulative TCP bytes written per server slot after `processClientsOut`.
    #[serde(rename = "outBytes")]
    pub out_bytes: BTreeMap<String, u64>,
}

/// Reply returned by `step` when `"trace": true` is requested.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct TracedStepReply {
    /// Authoritative `World.currentTick` after stepping.
    pub tick: u64,
    /// Rolling SHA-256 over the engine's canonical per-tick state strings.
    #[serde(rename = "episodeSha256")]
    pub episode_sha256: String,
    /// Optional `JavaRandom.nextLong()` probe string when `probeRng` was requested.
    #[serde(rename = "rngNextLong")]
    pub rng_next_long: Option<String>,
    /// Cumulative count of redirected `Math.random()` calls since reset.
    #[serde(rename = "mathRandomCalls")]
    pub math_random_calls: u64,
    /// Per-tick SHA-256 hex digests from the engine's `snapshotTickState()`.
    #[serde(rename = "tickHashes")]
    pub tick_hashes: Vec<String>,
    /// Canonical engine state string on the final stepped tick.
    #[serde(rename = "finalState")]
    pub final_state: String,
    /// Cumulative TCP bytes written per server slot.
    #[serde(rename = "outBytes")]
    pub out_bytes: BTreeMap<String, u64>,
}

/// Reply returned by `{"cmd": "inspect"}` (`LockstepRpcClient::state`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct InspectReply {
    /// Current `World.currentTick`.
    pub tick: u64,
    /// Total populated NPC slots in the world.
    #[serde(rename = "totalNpcs")]
    pub total_npcs: usize,
    /// Total logged-in players in the world.
    #[serde(rename = "totalPlayers")]
    pub total_players: usize,
    /// Configured `LOCKSTEP_NPC_RADIUS` (`0` means unfiltered).
    #[serde(rename = "npcRadius")]
    pub npc_radius: i32,
    /// Cumulative redirected `Math.random()` calls since reset.
    #[serde(rename = "mathRandomCalls")]
    pub math_random_calls: u64,
    /// Optional `JavaRandom.nextLong()` probe string.
    #[serde(rename = "rngNextLong")]
    pub rng_next_long: Option<String>,
    /// Canonical semicolon-delimited engine state snapshot string.
    pub state: String,
}

/// Look up cumulative server-written TCP byte target for `server_slot` (`1..2048`).
pub fn out_bytes_for_slot(
    out_bytes: &BTreeMap<String, u64>,
    server_slot: i32,
) -> Result<u64, LockstepGymError> {
    let key = server_slot.to_string();
    out_bytes
        .get(&key)
        .copied()
        .ok_or(LockstepGymError::MissingSlotOutBytes { server_slot })
}

/// Synchronous newline-delimited JSON RPC client connected to `LOCKSTEP_SOCK`.
pub struct LockstepRpcClient {
    #[cfg(unix)]
    writer: UnixStream,
    #[cfg(unix)]
    reader: BufReader<UnixStream>,
    #[cfg(unix)]
    line_buf: String,
}

impl LockstepRpcClient {
    /// Connect to a running lockstep engine's Unix domain socket (`LOCKSTEP_SOCK`).
    #[cfg(unix)]
    pub fn connect(sock_path: &Path) -> Result<Self, LockstepGymError> {
        let writer = UnixStream::connect(sock_path)?;
        let reader = BufReader::new(writer.try_clone()?);
        Ok(Self {
            writer,
            reader,
            line_buf: String::with_capacity(1024),
        })
    }

    /// Non-Unix fallback stub so cross-platform workspace checks compile cleanly.
    #[cfg(not(unix))]
    pub fn connect(_sock_path: &Path) -> Result<Self, LockstepGymError> {
        Err(LockstepGymError::Io(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "LOCKSTEP_SOCK Unix domain sockets require cfg(unix)",
        )))
    }

    /// Configure read and write timeouts on the underlying control socket.
    #[cfg(unix)]
    pub fn set_timeout(&self, timeout: Option<Duration>) -> Result<(), LockstepGymError> {
        self.writer.set_read_timeout(timeout)?;
        self.writer.set_write_timeout(timeout)?;
        Ok(())
    }

    /// Non-Unix fallback stub for `set_timeout`.
    #[cfg(not(unix))]
    pub fn set_timeout(&self, _timeout: Option<Duration>) -> Result<(), LockstepGymError> {
        Ok(())
    }

    /// Advance the lockstep world until `players` TCP clients have completed login.
    pub fn wait_login(&mut self, players: usize) -> Result<WaitLoginReply, LockstepGymError> {
        self.call_typed(
            "wait_login",
            &json!({
                "cmd": "wait_login",
                "players": players,
            }),
        )
    }

    /// Scrub the arena in-place with `seed` (`JavaRandom` 48-bit seed) and optional `spec`,
    /// running 1 settle cycle and returning `outBytes` + nearby active `arenaNpcs`.
    pub fn reset(
        &mut self,
        seed: u64,
        spec: Option<&Value>,
    ) -> Result<ResetReply, LockstepGymError> {
        let payload = match spec {
            Some(spec_val) => json!({
                "cmd": "reset",
                "seed": seed.to_string(),
                "spec": spec_val,
            }),
            None => json!({
                "cmd": "reset",
                "seed": seed.to_string(),
            }),
        };
        self.call_typed("reset", &payload)
    }

    /// Block on `expected_bytes` arriving in each slot's server TCP buffer, then execute
    /// `ticks` synchronous world cycles (`ticks == 1` for standard RL steps).
    pub fn step(
        &mut self,
        ticks: u32,
        expected_bytes: &BTreeMap<String, u64>,
    ) -> Result<StepReply, LockstepGymError> {
        self.call_typed(
            "step",
            &json!({
                "cmd": "step",
                "n": ticks.max(1),
                "expectedBytes": expected_bytes,
            }),
        )
    }

    /// Execute `ticks` world cycles with server-side `snapshotTickState()` SHA-256 tracing enabled.
    pub fn step_traced(
        &mut self,
        ticks: u32,
        expected_bytes: &BTreeMap<String, u64>,
        probe_rng: bool,
    ) -> Result<TracedStepReply, LockstepGymError> {
        self.call_typed(
            "step",
            &json!({
                "cmd": "step",
                "n": ticks.max(1),
                "expectedBytes": expected_bytes,
                "trace": true,
                "probeRng": probe_rng,
            }),
        )
    }

    /// Query authoritative engine state (`{"cmd": "inspect"}`) without advancing `currentTick`.
    pub fn state(&mut self) -> Result<InspectReply, LockstepGymError> {
        self.call_typed("inspect", &json!({ "cmd": "inspect" }))
    }

    fn call_typed<T: DeserializeOwned>(
        &mut self,
        cmd: &'static str,
        payload: &Value,
    ) -> Result<T, LockstepGymError> {
        let raw = self.call_raw(cmd, payload)?;
        if !raw.get("ok").and_then(Value::as_bool).unwrap_or(false) {
            let error = raw
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown lockstep RPC error")
                .to_owned();
            return Err(LockstepGymError::RpcRejected {
                cmd: cmd.to_owned(),
                error,
            });
        }
        serde_json::from_value(raw).map_err(LockstepGymError::Json)
    }

    #[cfg(unix)]
    fn call_raw(&mut self, cmd: &'static str, payload: &Value) -> Result<Value, LockstepGymError> {
        let mut encoded = serde_json::to_vec(payload)?;
        encoded.push(b'\n');
        self.writer.write_all(&encoded)?;
        self.writer.flush()?;

        loop {
            self.line_buf.clear();
            let read = self.reader.read_line(&mut self.line_buf)?;
            if read == 0 {
                return Err(LockstepGymError::UnexpectedEof { cmd });
            }
            let trimmed = self.line_buf.trim();
            if !trimmed.is_empty() {
                return serde_json::from_str(trimmed).map_err(LockstepGymError::Json);
            }
        }
    }

    #[cfg(not(unix))]
    fn call_raw(
        &mut self,
        _cmd: &'static str,
        _payload: &Value,
    ) -> Result<Value, LockstepGymError> {
        Err(LockstepGymError::Io(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "LOCKSTEP_SOCK Unix domain sockets require cfg(unix)",
        )))
    }
}
