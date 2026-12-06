//! The depart step: close the bank when no spell can carry the pack away.

use super::*;

// ---- depart ----

#[derive(Deserialize)]
pub struct DepartArgs {
    to: Tile,
    keep: Option<Vec<Keep>>,
}

/// One `keep` row: `{ item, count }`.
#[derive(Deserialize)]
struct Keep {
    item: String,
    count: f64,
}

/// `BankTeleport.depart(to, keep, zones, log)` (`BankTeleport.ts:28-64`) up to its route: the early
/// returns close the bank; a spell the pack could cast refuses at the route.
pub struct Depart {
    closing: bool,
}

/// `available[item]`: the bank's count less what `keep` still needs from the bank after the pack
/// (`BankTeleport.ts:32-35`). `None` for an item `depart` does not track.
fn available<S: SceneView>(scene: &S, keep: &[Keep], item: &str) -> Option<f64> {
    if !TRACKED_RUNES.contains(&item) {
        return None;
    }
    let required = keep
        .iter()
        .filter(|need| same_name(&need.item, item))
        .fold(0.0_f64, |most, need| most.max(need.count));
    Some(bank_count(scene, item) as f64 - (required - inventory_count(scene, item) as f64).max(0.0))
}

/// Whether `available` holds at least `count` of `item` for the depart route.
fn can_supply<S: SceneView>(scene: &S, keep: &[Keep], item: &str, count: i32) -> bool {
    available(scene, keep, item).is_some_and(|have| have >= f64::from(count))
}

/// Whether the pack and bank afford `spell` from `tile` (`BankTeleport.ts:36-41`).
fn affordable<S: SceneView>(
    scene: &S,
    keep: &[Keep],
    tile: WorldTile,
    spell: &Spell<'_>,
    wilderness: &dyn Fn(WorldTile) -> i32,
) -> bool {
    unlocked(scene, spell).unwrap_or(false)
        && allowed_from(wilderness, tile)
        && spell
            .needs()
            .all(|(item, count)| can_supply(scene, keep, item, count))
        && tally(
            spell
                .needs()
                .filter(|(item, _)| inventory_count(scene, item) == 0)
                .count(),
        ) <= free_slots(scene)
}

/// Whether some catalog spell is affordable from `tile`.
fn some_spell_affordable<S: SceneView>(
    scene: &S,
    data: &SelectedGameData,
    keep: &[Keep],
    tile: WorldTile,
    wilderness: &dyn Fn(WorldTile) -> i32,
) -> bool {
    CATALOG
        .iter()
        .filter_map(|entry| Spell::of(data, entry))
        .any(|spell| affordable(scene, keep, tile, &spell, wilderness))
}

impl Depart {
    /// What `depart` does before its route step: the early returns run and close the bank; a
    /// spell to route with refuses. `no_content` is the refusal text when no content is selected.
    pub fn begin<H: Host>(
        args: DepartArgs,
        host: &H,
        wilderness: &dyn Fn(WorldTile) -> i32,
        data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
        no_content: &str,
    ) -> Start<Self, bool> {
        match Self::closes_bank(&args, host, wilderness, data, no_content) {
            Ok(true) => Start::Run(Self { closing: false }),
            Ok(false) => Start::Refuse(NO_TELEPORT_FILTER.into()),
            Err(reason) => Start::Refuse(reason),
        }
    }

    /// `Ok(true)` closes the bank, `Ok(false)` has a spell to route with, `Err` cannot be decided.
    fn closes_bank<H: Host>(
        args: &DepartArgs,
        host: &H,
        wilderness: &dyn Fn(WorldTile) -> i32,
        data: impl FnOnce() -> Option<Arc<SelectedGameData>>,
        no_content: &str,
    ) -> Result<bool, String> {
        let Some(tile) = host.observe(SceneView::here) else {
            return Ok(true);
        };
        let magic = host.observe(SceneView::magic).ok_or(MAGIC_UNPOSTED)?;
        if magic < DEPART_MIN_MAGIC
            || host.observe(|scene| bank_count(scene, "Law rune")) == 0
            || distance_to(tile, args.to.world()) <= DEPART_WALK_TILES
        {
            return Ok(true);
        }
        let keep = args
            .keep
            .as_deref()
            .ok_or("BankTeleport.depart: keep is not an array")?;
        let data = data().ok_or_else(|| no_content.to_owned())?;
        let route =
            host.observe(|scene| some_spell_affordable(scene, &data, keep, tile, wilderness));
        Ok(!route)
    }

    pub fn step<H: Host, B: BankChild<H>>(
        &mut self,
        host: &mut H,
        bank: &mut B,
    ) -> Ticked<bool, H> {
        if !self.closing {
            match bank.start(host, BankSeatArgs::new(BankSeatOperation::Close)) {
                Ok(()) => self.closing = true,
                Err(error) => return Ok(Tick::error(error)),
            }
        }
        Ok(match bank.step(host) {
            Tick::Done(closed) => Tick::Done(matches!(closed, Value::Bool(true))),
            Tick::Wait => Tick::Wait,
            Tick::Call { hook, args } => Tick::Call { hook, args },
            Tick::Fail(failure) => Tick::Fail(failure),
        })
    }
}
