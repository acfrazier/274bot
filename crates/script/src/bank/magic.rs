//! The async methods of the upstream `BankMagicBot` base class
//! (`api/magic/BankMagicBot.ts`) that the Alcher and Superheater cards extend.
//!
//! One task runs each method. It owns every branch, log line, status, stop
//! reason and wait bound; the callbacks the surface passes only forward to the
//! existing bank, walking, equipment and execution operations.

use crate::bank::compat::truthy;
use crate::task::{Host, Start, Tick, Ticked};
use api::game_data::{SelectedGameData, StaffFact};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

// Item names: skill_combat/configs/magic/staves.obj:161-162 and
// skill_magic/configs/runes.obj:87-88.
pub const NATURE_RUNE: &str = "Nature rune";
pub const FIRE_STAFF: &str = "Staff of fire";

// Card policy, `api/magic/BankMagicBot.ts`: the same-level shortcut (:37), the
// walk (:39), the bank list wait (:50) and the wieldable wait (:60).
const NEAR_TILES: f64 = 4.0;
const WALK_RADIUS: u32 = 3;
const WALK_ATTEMPTS: u32 = 4;
const WALK_TIMEOUT_MS: u64 = 180_000;
const LIST_READY_MS: u64 = 3_500;
const WIELDABLE_MS: u64 = 3_000;

/// `FIRE_STAVES` (`api/magic/fireStaves.ts:6-11`): the Staff of fire, then every
/// other selected staff that supplies a fire rune (the engine's staff table,
/// skill_magic/scripts/magic.rs2:53-87), in the name order `STAFF_RUNES` is
/// keyed in. Without selected content `STAFF_RUNES` is empty too, so only the
/// Staff of fire remains.
pub fn fire_staves(data: Option<&SelectedGameData>) -> Vec<String> {
    let mut staves = vec![FIRE_STAFF.to_owned()];
    if let Some(data) = data {
        let fire_staff = FIRE_STAFF.to_lowercase();
        let mut others: Vec<&str> = data
            .staves()
            .iter()
            .filter(|staff| is_other_fire_staff(staff, &fire_staff))
            .map(|staff| staff.name.as_str())
            .collect();
        others.sort_unstable();
        staves.extend(others.into_iter().map(str::to_owned));
    }
    staves
}

/// Whether `staff` is another selected staff that supplies a fire rune.
fn is_other_fire_staff(staff: &StaffFact, fire_staff: &str) -> bool {
    staff.name.to_lowercase() != fire_staff
        && staff
            .runes
            .iter()
            .any(|rune| rune.name.to_lowercase() == "fire rune")
}

/// The callbacks. Reads and effects the frozen methods call synchronously
/// are asked inline ([`SYNC_HOOKS`]); every awaited operation is a call.
pub const CALLBACKS: &[&str] = &[
    "log",
    "status",
    "finish",
    "here",
    "findBank",
    "adopt",
    "access",
    "walk",
    "openBank",
    "mustYield",
    "invUsed",
    "invCount",
    "bankCount",
    "depositAll",
    "withdrawOne",
    "waitReady",
    "close",
    "waitWieldable",
    "equip",
    "bankOut",
    "closeToEquip",
];
const LOG: usize = 0;
const STATUS: usize = 1;
const FINISH: usize = 2;
const HERE: usize = 3;
const FIND_BANK: usize = 4;
const ADOPT: usize = 5;
const ACCESS: usize = 6;
const WALK: usize = 7;
const OPEN_BANK: usize = 8;
const MUST_YIELD: usize = 9;
const INV_USED: usize = 10;
const INV_COUNT: usize = 11;
const BANK_COUNT: usize = 12;
const DEPOSIT_ALL: usize = 13;
const WITHDRAW_ONE: usize = 14;
const WAIT_READY: usize = 15;
const CLOSE: usize = 16;
const WAIT_WIELDABLE: usize = 17;
const EQUIP: usize = 18;
const BANK_OUT: usize = 19;
const CLOSE_TO_EQUIP: usize = 20;
/// [`CALLBACKS`] called without `await`.
pub const SYNC_HOOKS: &[usize] = &[
    LOG, STATUS, FINISH, HERE, ADOPT, ACCESS, MUST_YIELD, INV_USED, INV_COUNT, BANK_COUNT,
];

/// Which method to run; the surface passes the frozen method's own arguments.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Args {
    ResolveBank,
    BankTrulyOutOf { names: Vec<String> },
    CloseBankToEquip { item: String },
    EquipFireStaff,
}

/// A posted or catalog tile.
#[derive(Deserialize)]
struct Tile {
    x: f64,
    z: f64,
    level: f64,
}

impl Tile {
    /// `Tile.distanceTo` on one level: Chebyshev.
    fn distance(&self, other: &Tile) -> f64 {
        (self.x - other.x).abs().max((self.z - other.z).abs())
    }
}

/// What the resolved bank's decisions read (`BankLocation`).
#[derive(Deserialize)]
struct BankFacts {
    name: String,
    tile: Tile,
}

/// `this.bankAccess`: the booth or banker the log line names.
#[derive(Deserialize)]
struct Access {
    name: String,
    op: String,
}

/// The step the task is in: the callback it awaits (or the method it
/// starts), and what the next decision needs from before it.
enum Phase {
    Start(Args),
    /// `resolveBank`: the bank search settled; `here` was read before it.
    Found(Tile),
    Walked,
    /// `bankTrulyOutOf`: the list wait settled.
    OutReady(Vec<String>),
    /// `closeBankToEquip`: the close settled / the wieldable wait settled.
    BankClosed(String),
    Wieldable,
    /// `equipFireStaff`
    Opened,
    Deposited,
    Withdrew(String),
    OutChecked(Option<String>),
    ToEquip(String),
    Wielded(String),
    Reopened,
    Spent,
}

pub struct BankMagic {
    phase: Phase,
    /// `FIRE_STAVES`, read for the wield task only.
    staves: Vec<String>,
}

/// The value an awaited callback settled with, or the tick that ends the run
/// on its throw.
fn settled<X>(reply: Option<Result<Value, X>>) -> Result<Value, Tick<Value, X>> {
    match reply {
        Some(Ok(value)) => Ok(value),
        Some(Err(thrown)) => Err(Tick::thrown(thrown)),
        None => Err(Tick::error("bank_magic: the callback reply is missing")),
    }
}

fn decode<T: DeserializeOwned, X>(what: &str, value: Value) -> Result<T, Tick<Value, X>> {
    serde_json::from_value(value)
        .map_err(|error| Tick::error(format!("bank_magic: {what}: {error}")))
}

/// `count > 0` on a count a callback answered.
fn positive(value: &Value) -> bool {
    value.as_f64().is_some_and(|count| count > 0.0)
}

/// Unwrap a settled value, or answer the tick that ends the run.
macro_rules! settle {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(tick) => return Ok(tick),
        }
    };
}

impl BankMagic {
    pub fn begin(args: Args) -> Start<Self, Value> {
        Start::Run(Self {
            phase: Phase::Start(args),
            staves: Vec::new(),
        })
    }

    /// One step; `data` is the selected content `FIRE_STAVES` reads.
    pub fn step<H: Host>(
        &mut self,
        host: &mut H,
        data: impl FnOnce() -> Option<std::sync::Arc<SelectedGameData>>,
    ) -> Ticked<Value, H> {
        let reply = host.reply();
        match std::mem::replace(&mut self.phase, Phase::Spent) {
            Phase::Start(args) => self.step_start(args, data, host),
            Phase::Found(here) => self.resolve_found(here, reply, host),
            Phase::Walked => self.resolve_walked(reply, host),
            Phase::OutReady(names) => self.out_ready(&names, reply, host),
            Phase::BankClosed(item) => self.bank_closed(item, reply, host),
            phase => self.step_equip(phase, reply, host),
        }
    }

    /// The first step of each method, which starts from its own arguments.
    fn step_start<H: Host>(
        &mut self,
        args: Args,
        data: impl FnOnce() -> Option<std::sync::Arc<SelectedGameData>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        match args {
            Args::ResolveBank => self.resolve_start(host),
            Args::BankTrulyOutOf { names } => {
                self.phase = Phase::OutReady(names);
                Ok(Tick::call(WAIT_READY, vec![json!(LIST_READY_MS)]))
            }
            Args::CloseBankToEquip { item } => {
                self.phase = Phase::BankClosed(item);
                Ok(Tick::call(CLOSE, Vec::new()))
            }
            Args::EquipFireStaff => {
                self.staves = fire_staves(data().as_deref());
                self.phase = Phase::Opened;
                Ok(Tick::call(OPEN_BANK, Vec::new()))
            }
        }
    }

    /// The equip-stage phases. A phase that belongs to an earlier stage was
    /// already consumed by [`Self::step`], so it ends the run like `Spent`.
    fn step_equip<H: Host>(
        &mut self,
        phase: Phase,
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        match phase {
            Phase::Wieldable => {
                settle!(settled(reply));
                Ok(Tick::Done(json!(true)))
            }
            Phase::Opened => self.equip_opened(reply, host),
            Phase::Deposited => {
                settle!(settled(reply));
                self.pick_staff(host)
            }
            Phase::Withdrew(staff) => self.equip_withdrew(staff, reply),
            Phase::OutChecked(staff) => self.equip_out_checked(staff, reply, host),
            Phase::ToEquip(staff) => self.equip_to_equip(staff, reply, host),
            Phase::Wielded(staff) => self.equip_wielded(staff, reply, host),
            Phase::Reopened => {
                settle!(settled(reply));
                Ok(Tick::Done(Value::Null))
            }
            Phase::Start(_)
            | Phase::Found(_)
            | Phase::Walked
            | Phase::OutReady(_)
            | Phase::BankClosed(_)
            | Phase::Spent => Ok(Tick::error("bank_magic: stepped after it ended")),
        }
    }

    /// `resolveBank`, up to the bank search.
    fn resolve_start<H: Host>(&mut self, host: &mut H) -> Ticked<Value, H> {
        let here = host.ask(HERE, &[])?;
        if !truthy(&here) {
            return Ok(Tick::Done(json!(false)));
        }
        let tile = settle!(decode("here", here.clone()));
        self.phase = Phase::Found(tile);
        Ok(Tick::call(FIND_BANK, vec![here]))
    }

    /// `resolveBank` once the search settled: adopt the bank, then walk to it
    /// unless the player already stands within `NEAR_TILES` of its tile.
    fn resolve_found<H: Host>(
        &mut self,
        here: Tile,
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        let found = settle!(settled(reply));
        if !truthy(&found) {
            host.ask(LOG, &[json!("no reachable bank — stopping")])?;
            host.ask(FINISH, &[json!("no reachable bank")])?;
            return Ok(Tick::Done(json!(false)));
        }
        let bank: BankFacts = settle!(decode("bank", found));
        host.ask(ADOPT, &[])?;
        let access: Access = settle!(decode("bank access", host.ask(ACCESS, &[])?));
        let line = format!("banking at {} ({} / {})", bank.name, access.name, access.op);
        host.ask(LOG, &[json!(line)])?;
        if bank.tile.level == here.level && bank.tile.distance(&here) <= NEAR_TILES {
            return Ok(Tick::Done(json!(true)));
        }
        host.ask(STATUS, &[json!(format!("walking to {}", bank.name))])?;
        self.phase = Phase::Walked;
        Ok(Tick::call(
            WALK,
            vec![
                json!(WALK_RADIUS),
                json!(WALK_ATTEMPTS),
                json!(WALK_TIMEOUT_MS),
            ],
        ))
    }

    fn resolve_walked<H: Host>(
        &mut self,
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        let walked = settle!(settled(reply));
        if truthy(&walked) {
            return Ok(Tick::Done(json!(true)));
        }
        host.ask(LOG, &[json!("walk to the bank failed — stopping")])?;
        host.ask(FINISH, &[json!("walk to the bank failed")])?;
        Ok(Tick::Done(json!(false)))
    }

    /// `bankTrulyOutOf`: the list has loaded and every name counts zero.
    fn out_ready<H: Host>(
        &mut self,
        names: &[String],
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        let ready = settle!(settled(reply));
        if !truthy(&ready) {
            return Ok(Tick::Done(json!(false)));
        }
        for name in names {
            let count = host.ask(BANK_COUNT, &[json!(name)])?;
            if count.as_f64() != Some(0.0) {
                return Ok(Tick::Done(json!(false)));
            }
        }
        Ok(Tick::Done(json!(true)))
    }

    /// `closeBankToEquip`: a closed bank, then the wait for the item to offer
    /// a wield op (`Wieldable` settles the wait).
    fn bank_closed<H: Host>(
        &mut self,
        item: String,
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        let closed = settle!(settled(reply));
        if !truthy(&closed) {
            host.ask(LOG, &[json!("bank would not close — retrying")])?;
            return Ok(Tick::Done(json!(false)));
        }
        self.phase = Phase::Wieldable;
        Ok(Tick::call(
            WAIT_WIELDABLE,
            vec![json!(item), json!(WIELDABLE_MS)],
        ))
    }

    /// `equipFireStaff` once the bank is open: put the pack away, then find a
    /// staff.
    fn equip_opened<H: Host>(
        &mut self,
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        let opened = settle!(settled(reply));
        if !truthy(&opened) || truthy(&host.ask(MUST_YIELD, &[])?) {
            return Ok(Tick::Done(Value::Null));
        }
        if positive(&host.ask(INV_USED, &[])?) {
            self.phase = Phase::Deposited;
            return Ok(Tick::call(DEPOSIT_ALL, Vec::new()));
        }
        self.pick_staff(host)
    }

    /// The first fire staff the pack holds, else the first the bank holds
    /// (withdrawn), else a bank that may be out of them.
    fn pick_staff<H: Host>(&mut self, host: &mut H) -> Ticked<Value, H> {
        if let Some(staff) = self.pick(INV_COUNT, host)? {
            return Ok(self.close_to_equip(staff));
        }
        let Some(staff) = self.pick(BANK_COUNT, host)? else {
            return Ok(self.stalled(None));
        };
        host.ask(LOG, &[json!(format!("withdrawing {staff}"))])?;
        self.phase = Phase::Withdrew(staff.clone());
        Ok(Tick::call(WITHDRAW_ONE, vec![json!(staff)]))
    }

    /// `pickFireStaff(name => count(name) > 0)`.
    fn pick<H: Host>(&self, count: usize, host: &mut H) -> Result<Option<String>, H::Halt> {
        for name in &self.staves {
            if positive(&host.ask(count, &[json!(name)])?) {
                return Ok(Some(name.clone()));
            }
        }
        Ok(None)
    }

    fn equip_withdrew<X, Halt>(
        &mut self,
        staff: String,
        reply: Option<Result<Value, X>>,
    ) -> Result<Tick<Value, X>, Halt> {
        Ok(match settled(reply) {
            Ok(withdrew) if truthy(&withdrew) => self.close_to_equip(staff),
            Ok(_) => self.stalled(Some(staff)),
            Err(tick) => tick,
        })
    }

    /// The withdraw failed or no bank row names a staff: stop only once the
    /// bank has said it holds none.
    fn stalled<X>(&mut self, staff: Option<String>) -> Tick<Value, X> {
        self.phase = Phase::OutChecked(staff);
        Tick::call(BANK_OUT, vec![json!(self.staves)])
    }

    fn equip_out_checked<H: Host>(
        &mut self,
        staff: Option<String>,
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        let out = settle!(settled(reply));
        if truthy(&out) {
            host.ask(LOG, &[json!("no fire staff in the bank — stopping")])?;
            host.ask(FINISH, &[json!("no fire staff in the bank")])?;
        } else {
            let what = staff.as_deref().unwrap_or("a fire staff");
            let line = format!(
                "withdraw of {what} stalled but the bank list is still settling — retrying"
            );
            host.ask(LOG, &[json!(line)])?;
        }
        Ok(Tick::Done(Value::Null))
    }

    fn close_to_equip<X>(&mut self, staff: String) -> Tick<Value, X> {
        self.phase = Phase::ToEquip(staff.clone());
        Tick::call(CLOSE_TO_EQUIP, vec![json!(staff)])
    }

    fn equip_to_equip<H: Host>(
        &mut self,
        staff: String,
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        let closed = settle!(settled(reply));
        if !truthy(&closed) || truthy(&host.ask(MUST_YIELD, &[])?) {
            return Ok(Tick::Done(Value::Null));
        }
        host.ask(STATUS, &[json!(format!("wielding {staff}"))])?;
        self.phase = Phase::Wielded(staff.clone());
        Ok(Tick::call(EQUIP, vec![json!(staff)]))
    }

    fn equip_wielded<H: Host>(
        &mut self,
        staff: String,
        reply: Option<Result<Value, H::Thrown>>,
        host: &mut H,
    ) -> Ticked<Value, H> {
        let wielded = settle!(settled(reply));
        if !truthy(&wielded) {
            host.ask(LOG, &[json!(format!("could not wield {staff} — stopping"))])?;
            host.ask(FINISH, &[json!(format!("could not wield {staff}"))])?;
            return Ok(Tick::Done(Value::Null));
        }
        let line = format!("wore {staff} — casts need only {NATURE_RUNE}s now");
        host.ask(LOG, &[json!(line)])?;
        self.phase = Phase::Reopened;
        Ok(Tick::call(OPEN_BANK, Vec::new()))
    }
}
