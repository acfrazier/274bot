//! Native decisions of the upstream `BankMagicBot` base class
//! (`api/magic/BankMagicBot.ts`) that the Alcher and Superheater cards extend.
//!
//! One `bank_magic` step machine runs each async method. Rust owns every
//! branch, log line, status, stop reason and wait bound; the hooks the shim
//! passes (`shim/bank_magic_bot.js`) only forward to the existing bank,
//! walking, equipment and execution operations. The synchronous parts live in
//! `materialize/bank_magic_v8.rs`.

use crate::compat::trade::truthy;
use crate::machine::{Begin, Call, Cx, Ended, Family, Reply, Step, Thrown};
use crate::scene::selected_data;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{json, Value};

// Item names: skill_combat/configs/magic/staves.obj:161-162 and
// skill_magic/configs/runes.obj:87-88.
pub(crate) const NATURE_RUNE: &str = "Nature rune";
pub(crate) const FIRE_STAFF: &str = "Staff of fire";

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
pub(crate) fn fire_staves() -> Vec<String> {
    let mut staves = vec![FIRE_STAFF.to_owned()];
    if let Some(data) = selected_data::selected_data() {
        let fire_staff = FIRE_STAFF.to_lowercase();
        let mut others: Vec<&str> = data
            .staves()
            .iter()
            .filter(|staff| {
                staff.name.to_lowercase() != fire_staff
                    && staff
                        .runes
                        .iter()
                        .any(|rune| rune.name.to_lowercase() == "fire rune")
            })
            .map(|staff| staff.name.as_str())
            .collect();
        others.sort_unstable();
        staves.extend(others.into_iter().map(str::to_owned));
    }
    staves
}

// Hook indices into `CALLBACKS`. Reads and effects the frozen methods call
// synchronously are asked inline; every awaited operation is a `Step::Call`.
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

/// Which method to run; the shim passes the frozen method's own arguments.
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum Args {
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
    /// `Tile.distanceTo` on one level: Chebyshev (`materialize/distance.rs`).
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

/// The step the machine is in: the callback it awaits (or the method it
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

pub(crate) struct BankMagic {
    phase: Phase,
    /// `FIRE_STAVES`, read for the wield task only.
    staves: Vec<String>,
}

type Flow = Result<Step<Value>, Ended>;

fn call(hook: usize, args: Vec<Value>) -> Flow {
    Ok(Step::Call(Call { hook, args }))
}

fn done(value: Value) -> Flow {
    Ok(Step::Done(value))
}

/// The value an awaited callback settled with, or the step that ends the row
/// on its throw.
fn settled(reply: Option<Reply>) -> Result<Value, Step<Value>> {
    match reply {
        Some(Reply::Value(value)) => Ok(value),
        Some(Reply::Threw(thrown)) => Err(Step::Fail(thrown)),
        None => Err(Step::Fail(Thrown::new(
            "bank_magic: the callback reply is missing",
        ))),
    }
}

fn decode<T: DeserializeOwned>(what: &str, value: Value) -> Result<T, Step<Value>> {
    serde_json::from_value(value)
        .map_err(|error| Step::Fail(Thrown::new(format!("bank_magic: {what}: {error}"))))
}

/// `count > 0` on a count a hook answered.
fn positive(value: &Value) -> bool {
    value.as_f64().is_some_and(|count| count > 0.0)
}

impl Family for BankMagic {
    const NAME: &'static str = "bank_magic";
    const CALLBACKS: &'static [&'static str] = &[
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
    const SYNC_HOOKS: &'static [usize] = &[
        LOG, STATUS, FINISH, HERE, ADOPT, ACCESS, MUST_YIELD, INV_USED, INV_COUNT, BANK_COUNT,
    ];
    /// The frozen async method's synchronous prefix (its reads, the first
    /// bank call) runs in the caller's turn.
    const KICK_ON_START: bool = true;
    type Args = Args;
    type Output = Value;

    fn begin(args: Args, _cx: &mut Cx<'_>) -> Begin<Self> {
        Begin::Run(Self {
            phase: Phase::Start(args),
            staves: Vec::new(),
        })
    }

    fn step(&mut self, cx: &mut Cx<'_>) -> Step<Value> {
        match self.advance(cx) {
            Ok(step) => step,
            Err(Ended) => Step::Wait,
        }
    }
}

impl BankMagic {
    fn advance(&mut self, cx: &mut Cx<'_>) -> Flow {
        let reply = cx.reply();
        match std::mem::replace(&mut self.phase, Phase::Spent) {
            Phase::Start(Args::ResolveBank) => self.resolve_start(cx),
            Phase::Start(Args::BankTrulyOutOf { names }) => {
                self.phase = Phase::OutReady(names);
                call(WAIT_READY, vec![json!(LIST_READY_MS)])
            }
            Phase::Start(Args::CloseBankToEquip { item }) => {
                self.phase = Phase::BankClosed(item);
                call(CLOSE, Vec::new())
            }
            Phase::Start(Args::EquipFireStaff) => {
                self.staves = fire_staves();
                self.phase = Phase::Opened;
                call(OPEN_BANK, Vec::new())
            }
            Phase::Found(here) => self.resolve_found(here, reply, cx),
            Phase::Walked => self.resolve_walked(reply, cx),
            Phase::OutReady(names) => self.out_ready(&names, reply, cx),
            Phase::BankClosed(item) => self.bank_closed(item, reply, cx),
            Phase::Wieldable => match settled(reply) {
                Ok(_) => done(json!(true)),
                Err(step) => Ok(step),
            },
            Phase::Opened => self.equip_opened(reply, cx),
            Phase::Deposited => match settled(reply) {
                Ok(_) => self.pick_staff(cx),
                Err(step) => Ok(step),
            },
            Phase::Withdrew(staff) => self.equip_withdrew(staff, reply),
            Phase::OutChecked(staff) => self.equip_out_checked(staff, reply, cx),
            Phase::ToEquip(staff) => self.equip_to_equip(staff, reply, cx),
            Phase::Wielded(staff) => self.equip_wielded(staff, reply, cx),
            Phase::Reopened => match settled(reply) {
                Ok(_) => done(Value::Null),
                Err(step) => Ok(step),
            },
            Phase::Spent => Ok(Step::Fail(Thrown::new(
                "bank_magic: stepped after it ended",
            ))),
        }
    }

    /// `resolveBank`, up to the bank search.
    fn resolve_start(&mut self, cx: &mut Cx<'_>) -> Flow {
        let here = cx.ask(HERE, &[])?;
        if !truthy(&here) {
            return done(json!(false));
        }
        let tile = match decode("here", here.clone()) {
            Ok(tile) => tile,
            Err(step) => return Ok(step),
        };
        self.phase = Phase::Found(tile);
        call(FIND_BANK, vec![here])
    }

    /// `resolveBank` once the search settled: adopt the bank, then walk to it
    /// unless the player already stands within `NEAR_TILES` of its tile.
    fn resolve_found(&mut self, here: Tile, reply: Option<Reply>, cx: &mut Cx<'_>) -> Flow {
        let found = match settled(reply) {
            Ok(found) => found,
            Err(step) => return Ok(step),
        };
        if !truthy(&found) {
            cx.ask(LOG, &[json!("no reachable bank — stopping")])?;
            cx.ask(FINISH, &[json!("no reachable bank")])?;
            return done(json!(false));
        }
        let bank: BankFacts = match decode("bank", found) {
            Ok(bank) => bank,
            Err(step) => return Ok(step),
        };
        cx.ask(ADOPT, &[])?;
        let access: Access = match decode("bank access", cx.ask(ACCESS, &[])?) {
            Ok(access) => access,
            Err(step) => return Ok(step),
        };
        let line = format!("banking at {} ({} / {})", bank.name, access.name, access.op);
        cx.ask(LOG, &[json!(line)])?;
        if bank.tile.level == here.level && bank.tile.distance(&here) <= NEAR_TILES {
            return done(json!(true));
        }
        cx.ask(STATUS, &[json!(format!("walking to {}", bank.name))])?;
        self.phase = Phase::Walked;
        call(
            WALK,
            vec![
                json!(WALK_RADIUS),
                json!(WALK_ATTEMPTS),
                json!(WALK_TIMEOUT_MS),
            ],
        )
    }

    fn resolve_walked(&mut self, reply: Option<Reply>, cx: &mut Cx<'_>) -> Flow {
        let walked = match settled(reply) {
            Ok(walked) => walked,
            Err(step) => return Ok(step),
        };
        if truthy(&walked) {
            return done(json!(true));
        }
        cx.ask(LOG, &[json!("walk to the bank failed — stopping")])?;
        cx.ask(FINISH, &[json!("walk to the bank failed")])?;
        done(json!(false))
    }

    /// `bankTrulyOutOf`: the list has loaded and every name counts zero.
    fn out_ready(&mut self, names: &[String], reply: Option<Reply>, cx: &mut Cx<'_>) -> Flow {
        let ready = match settled(reply) {
            Ok(ready) => ready,
            Err(step) => return Ok(step),
        };
        if !truthy(&ready) {
            return done(json!(false));
        }
        for name in names {
            let count = cx.ask(BANK_COUNT, &[json!(name)])?;
            if count.as_f64() != Some(0.0) {
                return done(json!(false));
            }
        }
        done(json!(true))
    }

    /// `closeBankToEquip`: a closed bank, then the wait for the item to offer
    /// a wield op (`Wieldable` settles the wait).
    fn bank_closed(&mut self, item: String, reply: Option<Reply>, cx: &mut Cx<'_>) -> Flow {
        let closed = match settled(reply) {
            Ok(closed) => closed,
            Err(step) => return Ok(step),
        };
        if !truthy(&closed) {
            cx.ask(LOG, &[json!("bank would not close — retrying")])?;
            return done(json!(false));
        }
        self.phase = Phase::Wieldable;
        call(WAIT_WIELDABLE, vec![json!(item), json!(WIELDABLE_MS)])
    }

    /// `equipFireStaff` once the bank is open: put the pack away, then find a
    /// staff.
    fn equip_opened(&mut self, reply: Option<Reply>, cx: &mut Cx<'_>) -> Flow {
        let opened = match settled(reply) {
            Ok(opened) => opened,
            Err(step) => return Ok(step),
        };
        if !truthy(&opened) || truthy(&cx.ask(MUST_YIELD, &[])?) {
            return done(Value::Null);
        }
        if positive(&cx.ask(INV_USED, &[])?) {
            self.phase = Phase::Deposited;
            return call(DEPOSIT_ALL, Vec::new());
        }
        self.pick_staff(cx)
    }

    /// The first fire staff the pack holds, else the first the bank holds
    /// (withdrawn), else a bank that may be out of them.
    fn pick_staff(&mut self, cx: &mut Cx<'_>) -> Flow {
        if let Some(staff) = self.pick(INV_COUNT, cx)? {
            return self.close_to_equip(staff);
        }
        let Some(staff) = self.pick(BANK_COUNT, cx)? else {
            return self.stalled(None);
        };
        cx.ask(LOG, &[json!(format!("withdrawing {staff}"))])?;
        self.phase = Phase::Withdrew(staff.clone());
        call(WITHDRAW_ONE, vec![json!(staff)])
    }

    /// `pickFireStaff(name => count(name) > 0)`.
    fn pick(&self, count: usize, cx: &mut Cx<'_>) -> Result<Option<String>, Ended> {
        for name in &self.staves {
            if positive(&cx.ask(count, &[json!(name)])?) {
                return Ok(Some(name.clone()));
            }
        }
        Ok(None)
    }

    fn equip_withdrew(&mut self, staff: String, reply: Option<Reply>) -> Flow {
        match settled(reply) {
            Ok(withdrew) if truthy(&withdrew) => self.close_to_equip(staff),
            Ok(_) => self.stalled(Some(staff)),
            Err(step) => Ok(step),
        }
    }

    /// The withdraw failed or no bank row names a staff: stop only once the
    /// bank has said it holds none.
    fn stalled(&mut self, staff: Option<String>) -> Flow {
        self.phase = Phase::OutChecked(staff);
        call(BANK_OUT, vec![json!(self.staves)])
    }

    fn equip_out_checked(
        &mut self,
        staff: Option<String>,
        reply: Option<Reply>,
        cx: &mut Cx<'_>,
    ) -> Flow {
        let out = match settled(reply) {
            Ok(out) => out,
            Err(step) => return Ok(step),
        };
        if truthy(&out) {
            cx.ask(LOG, &[json!("no fire staff in the bank — stopping")])?;
            cx.ask(FINISH, &[json!("no fire staff in the bank")])?;
        } else {
            let what = staff.as_deref().unwrap_or("a fire staff");
            let line = format!(
                "withdraw of {what} stalled but the bank list is still settling — retrying"
            );
            cx.ask(LOG, &[json!(line)])?;
        }
        done(Value::Null)
    }

    fn close_to_equip(&mut self, staff: String) -> Flow {
        self.phase = Phase::ToEquip(staff.clone());
        call(CLOSE_TO_EQUIP, vec![json!(staff)])
    }

    fn equip_to_equip(&mut self, staff: String, reply: Option<Reply>, cx: &mut Cx<'_>) -> Flow {
        let closed = match settled(reply) {
            Ok(closed) => closed,
            Err(step) => return Ok(step),
        };
        if !truthy(&closed) || truthy(&cx.ask(MUST_YIELD, &[])?) {
            return done(Value::Null);
        }
        cx.ask(STATUS, &[json!(format!("wielding {staff}"))])?;
        self.phase = Phase::Wielded(staff.clone());
        call(EQUIP, vec![json!(staff)])
    }

    fn equip_wielded(&mut self, staff: String, reply: Option<Reply>, cx: &mut Cx<'_>) -> Flow {
        let wielded = match settled(reply) {
            Ok(wielded) => wielded,
            Err(step) => return Ok(step),
        };
        if !truthy(&wielded) {
            cx.ask(LOG, &[json!(format!("could not wield {staff} — stopping"))])?;
            cx.ask(FINISH, &[json!(format!("could not wield {staff}"))])?;
            return done(Value::Null);
        }
        let line = format!("wore {staff} — casts need only {NATURE_RUNE}s now");
        cx.ask(LOG, &[json!(line)])?;
        self.phase = Phase::Reopened;
        call(OPEN_BANK, Vec::new())
    }
}
