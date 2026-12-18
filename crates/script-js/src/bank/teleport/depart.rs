//! The depart step: close the bank when no spell can carry the pack away.

use super::*;

#[derive(Deserialize)]
pub struct DepartArgs {
    to: Tile,
    keep: Option<Vec<Keep>>,
}

/// `BankTeleport.depart(to, keep, zones, log)` (`BankTeleport.ts:28-64`) up to its route: the early
/// returns close the bank; a spell the pack could cast refuses at the route.
pub struct Depart {
    closing: bool,
}

/// Whether some catalog spell is affordable from `tile`.
fn some_spell_affordable<S: SceneView>(
    scene: &S,
    data: &SelectedGameData,
    keep: &[Keep],
    tile: WorldTile,
    wilderness: &dyn Fn(WorldTile) -> i32,
) -> bool {
    policy::spells(data).any(|spell| {
        policy::affordable(
            &spell,
            scene.magic(),
            |quest| quest_complete(scene, quest),
            wilderness(tile),
            policy::Stock {
                inventory: scene.inv(),
                inventory_size: scene.inv_size(),
                bank: scene.bank(),
            },
            keep,
        )
    })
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
