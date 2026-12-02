use super::*;
pub(crate) const AEMAD_STAND: WorldTile = WorldTile {
    x: 2613,
    z: 3294,
    level: 0,
};
pub(crate) const AUBURY_STAND: WorldTile = WorldTile {
    x: 3253,
    z: 3401,
    level: 0,
};
/// Frozen shopPresets Lowe stand (Varrock Archery Emporium).
pub(crate) const LOWE_STAND: WorldTile = WorldTile {
    x: 3231,
    z: 3421,
    level: 0,
};
/// Frozen shopPresets Hickton stand (Catherby Archery Emporium).
pub(crate) const HICKTON_STAND: WorldTile = WorldTile {
    x: 2821,
    z: 3442,
    level: 0,
};
/// Frozen shopPresets Harry stand (Catherby Fishing Shop).
pub(crate) const HARRY_STAND: WorldTile = WorldTile {
    x: 2833,
    z: 3443,
    level: 0,
};
/// Frozen shopPresets Betty stand (Port Sarim Magic Emporium). Distinct from
/// herblore `BETTY_SHOP` 3012,3259 — ShopBuyout pin is shopPresets 3012,3258.
pub(crate) const BETTY_STAND: WorldTile = WorldTile {
    x: 3012,
    z: 3258,
    level: 0,
};
/// Frozen shopPresets Gerrant stand (Port Sarim Fishy Business).
pub(crate) const GERRANT_STAND: WorldTile = WorldTile {
    x: 3013,
    z: 3224,
    level: 0,
};
/// Frozen shopPresets Bob stand (Lumbridge Axe Shop).
pub(crate) const BOB_STAND: WorldTile = WorldTile {
    x: 3231,
    z: 3203,
    level: 0,
};
/// Frozen shopPresets Nurmof stand (Dwarven Mine pickaxe shop).
pub(crate) const NURMOF_STAND: WorldTile = WorldTile {
    x: 2997,
    z: 9844,
    level: 0,
};
/// Frozen shopPresets Magic Store owner stand (Yanille Wizards' Guild, floor 1).
pub(crate) const MAGIC_STORE_STAND: WorldTile = WorldTile {
    x: 2594,
    z: 3090,
    level: 1,
};
/// Frozen shopPresets Lundail stand (Mage Arena cellar rune shop).
pub(crate) const LUNDAIL_STAND: WorldTile = WorldTile {
    x: 2535,
    z: 4719,
    level: 0,
};
/// Frozen shopPresets Gundai bankStand (Mage Arena cellar). No booth;
/// `magearena_banker` publishes Talk-to only (`mage_arena.npc`).
pub(crate) const GUNDAI_BANK_APPROACH: WorldTile = WorldTile {
    x: 2533,
    z: 4714,
    level: 0,
};
/// Frozen shopPresets Fernahei stand (Shilo fishing hut).
pub(crate) const FERNAHEI_STAND: WorldTile = WorldTile {
    x: 2870,
    z: 2971,
    level: 0,
};
/// Frozen shopPresets Shilo bankStand. No booth; `shilobanker` display
/// name is `Banker` (`banker.npc`).
pub(crate) const SHILO_BANK_APPROACH: WorldTile = WorldTile {
    x: 2852,
    z: 2954,
    level: 0,
};
/// Stock-facing walkable adjacent for Yanille open booth 2213@2614,3092
/// (map m40_48 local 54,20). Preset bankStand 2613,3092 is Chebyshev 1 west.
pub(crate) const YANILLE_BANK_APPROACH: WorldTile = WorldTile {
    x: 2613,
    z: 3092,
    level: 0,
};
pub(crate) const YANILLE_BANK_BOOTH: WorldTile = WorldTile {
    x: 2614,
    z: 3092,
    level: 0,
};
pub(crate) const YANILLE_BANK_BOOTH_ID: i32 = 2213;
/// Stock-facing walkable adjacent for Ardougne East open booth 2213@2656,3283
/// (map m41_51 local 32,19). Preset bankStand 2655,3283 is Chebyshev 1 west;
/// closed 2215@2656,3280 is not operable. Keep the seed stand off the booth.
pub(crate) const AEMAD_BANK_APPROACH: WorldTile = WorldTile {
    x: 2655,
    z: 3283,
    level: 0,
};
pub(crate) const AEMAD_BANK_BOOTH: WorldTile = WorldTile {
    x: 2656,
    z: 3283,
    level: 0,
};
pub(crate) const AEMAD_BANK_BOOTH_ID: i32 = 2213;
/// Catalog Varrock East stand (content.rs) north of open booth 2213@3253,3419
/// (m50_53 local 53,27). Closed 2215@3251/3255,3419 are not operable.
pub(crate) const VARROCK_EAST_BANK_APPROACH: WorldTile = WorldTile {
    x: 3253,
    z: 3420,
    level: 0,
};
pub(crate) const VARROCK_EAST_BANK_BOOTH: WorldTile = WorldTile {
    x: 3253,
    z: 3419,
    level: 0,
};
pub(crate) const VARROCK_EAST_BANK_BOOTH_ID: i32 = 2213;
/// Stock-facing walkable adjacent for Catherby open booth 2213@2809,3442
/// (map m43_53 local 57,50 shape 10 angle 2). Preset bankStand 2809,3441 is
/// Chebyshev 1 south; closed 2215@2806/2808/2812,3442 are not operable.
/// Reuses the existing cook CATHERBY_BANK stand identity.
pub(crate) const CATHERBY_BANK_APPROACH: WorldTile = CATHERBY_BANK;
pub(crate) const CATHERBY_BANK_BOOTH: WorldTile = WorldTile {
    x: 2809,
    z: 3442,
    level: 0,
};
pub(crate) const CATHERBY_BANK_BOOTH_ID: i32 = 2213;
/// Stock-facing walkable adjacent for Falador West open booth 2213@2946,3367
/// (vial_filler/climbing_boots booth identity). Preset bankStand 2946,3369 is
/// Chebyshev 2 north of the booth; approach reuses FALADOR_WEST_BANK 2946,3368
/// (Chebyshev 1). Keep the seed stand off the booth tile.
pub(crate) const FALADOR_WEST_BANK_APPROACH: WorldTile = FALADOR_WEST_BANK;
pub(crate) const FALADOR_WEST_BANK_BOOTH: WorldTile = FALADOR_WEST_BOOTH;
pub(crate) const FALADOR_WEST_BANK_BOOTH_ID: i32 = 2213;
/// ShopBuyout coin seed: enough banked gp for two+ trips under the injected
/// budgets without product/ballast seed. Deposited through the ordinary booth.
pub(crate) const SHOP_BUYOUT_COIN_SEED: i32 = 20_000;
/// Aemad nonstackable representative: shopdb adventurershop `vial_water`
/// baseline 500 cost 2 sell 1300 → ~2gp/unit at stock; 28-slot pack fill is
/// the natural bank trigger (needSpaceFor). perTrip covers one pack + margin;
/// budget > perTrip leaves sessionSpent headroom for a resumed buy after
/// deposit (budget==perTrip can Stop on budget spent and kill resume).
pub(crate) const SHOP_BUYOUT_AEMAD_PER_TRIP_GP: f64 = 200.0;
pub(crate) const SHOP_BUYOUT_AEMAD_BUDGET_GP: f64 = 600.0;
/// Aubury stackable representative: shopdb runeshop `firerune` baseline 2000
/// cost 4 sell 1000 → 4gp/unit. Pack fill does not bank stackables that
/// already hold a stack; natural bank is coins<100 after a real buy (or
/// budget spent). perTrip 500 spends down under 100; budget 1500 keeps
/// remaining budget for a second withdraw+buy.
pub(crate) const SHOP_BUYOUT_AUBURY_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_AUBURY_BUDGET_GP: f64 = 1500.0;
/// Lowe/Hickton stackable bronze arrows: cost 1 sell 1000 → 1gp/unit at
/// baseline (Lowe stock 2000, Hickton 1000). Same stackable bank trigger as
/// Aubury (coins<100); perTrip 500 exhausts under 100 with stock left.
pub(crate) const SHOP_BUYOUT_LOWE_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_LOWE_BUDGET_GP: f64 = 1500.0;
pub(crate) const SHOP_BUYOUT_HICKTON_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_HICKTON_BUDGET_GP: f64 = 1500.0;
/// Harry stackable fishing bait: cost 3 sell 1000 → 3gp/unit; baseline 1200.
/// perTrip 500 buys ~166 units (498gp) and leaves coins under 100.
pub(crate) const SHOP_BUYOUT_HARRY_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_HARRY_BUDGET_GP: f64 = 1500.0;
/// Betty stackable fire rune: magicshop firerune baseline 1000 cost 4 sell 1000
/// → 4gp/unit (same unit math as Aubury). perTrip 500 / budget 1500 for coins<100
/// bank + resume headroom. Stock 1000 leaves remainder after one trip.
pub(crate) const SHOP_BUYOUT_BETTY_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_BETTY_BUDGET_GP: f64 = 1500.0;
/// Gerrant stackable feather: fishingshop feather baseline 1000 cost 2 sell 1000
/// → 2gp/unit. perTrip 500 buys ~250 units and leaves coins under 100.
pub(crate) const SHOP_BUYOUT_GERRANT_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_GERRANT_BUDGET_GP: f64 = 1500.0;
/// Bob nonstackable steel axe: axeshop sell 1000 delta 20, baseline 3 cost 200.
/// Frozen ShopBuyout banks when `coins < 100` after a real buy (BuyoutPass.ts).
/// Stock-sensitive unit_price at full shelf: stock3→200, stock2→204 (208 unaffordable on 3rd).
/// perTrip 500 → buyoutPlan 200+204=404 spent → 96 coins (<100 bank); 1 steel axe
/// remains on shelf for resumed purchase after deposit. Flat 3×200 ignores haggle.
pub(crate) const SHOP_BUYOUT_BOB_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_BOB_BUDGET_GP: f64 = 1500.0;
/// Nurmof nonstackable iron pickaxe: pickaxeshop sell 1000 delta 20, baseline 5 cost 140.
/// perTrip 500 → stock-sensitive 140+142+145=427 spent → 73 coins (<100 bank).
/// Stock 5 at start; no restock wait on first pass. Long mine↔Falador East route.
pub(crate) const SHOP_BUYOUT_NURMOF_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_NURMOF_BUDGET_GP: f64 = 1500.0;
/// Magic Guild stackable blood rune: magicguildshop baseline 1000 cost 50 members.
/// Stackable coins<100 bank trigger like Aubury; perTrip 500 / budget 1500.
pub(crate) const SHOP_BUYOUT_MAGIC_PER_TRIP_GP: f64 = 500.0;
pub(crate) const SHOP_BUYOUT_MAGIC_BUDGET_GP: f64 = 1500.0;
/// Lundail stackable fire rune: magearena_runeshop sell 1000 delta 30, baseline
/// 200 cost 4. Stock-sensitive unit_price at shelf 200: first units 4gp, rising
/// with sold count. perTrip 500 → 66 fire runes / 490gp → 10 coins (<100 bank);
/// 134 remain for resumed purchase. Cosmic baseline 20 stocks out with 124
/// leftover (restock wait) — not selected. Cellar shop↔Gundai is Chebyshev 5.
const SHOP_BUYOUT_LUNDAIL_PER_TRIP_GP: f64 = 500.0;
const SHOP_BUYOUT_LUNDAIL_BUDGET_GP: f64 = 1500.0;
/// Fernahei stackable feather: shilofishingshop sell 1000 delta 20, baseline
/// 800 cost 2. perTrip 500 → 125 feathers / 500gp → 0 coins (<100 bank);
/// 675 remain for resume. Rods baseline 5 stock out with 475 leftover — not
/// selected. Hut↔teller is Chebyshev 18.
const SHOP_BUYOUT_FERNAHEI_PER_TRIP_GP: f64 = 500.0;
const SHOP_BUYOUT_FERNAHEI_BUDGET_GP: f64 = 1500.0;
/// Betty's frozen Falador West preset requires four travel legs before a
/// resumed purchase: shop→bank→shop for the initial withdrawal, then
/// shop→bank→shop for deposit and return. The old 150-dirty first-purchase
/// watch expired while the player was still progressing back with 500 coins.
///
/// **Units:** per-arm `budget_ticks` are observed game ticks (one per
/// `PLAYER_INFO`); whole-cycle `deadline` remains wall seconds.
///
/// **Per-arm game-tick caps (unchanged trial estimates):** first purchase
/// 320, deposit 280, return 280. Prior numeric budgets were 320 dirties for
/// the first purchase and 280 for later deposit/return. Current waits keep
/// those numeric caps as game ticks: 192s for 320, 168s for 280 at 600ms
/// per game tick. The failed trace behind them had 102 engine ticks through
/// initial withdrawal and 28 on the return. Its remaining 108-tile
/// Chebyshev distance requires at least 54 game ticks at two tiles per game
/// tick on a straight leg. It does not establish a 136-game-tick return
/// lower bound. Empty/close/further-purchase watches stay ordinary
/// 150-game-tick watches. Falador West is preserved.
///
/// **Measured complete cycles (chardonnay, Engine A, dev `0e7f5489f`,
/// 2026-10-24, `NIGHTLY-TRIAGE-1024/betty` runs q1–q5):** five PASS
/// receipts at 409.066s, 409.145s, 410.917s, 411.032s and 418.210s
/// (612–627 game ticks). Phase game ticks from each debug timeline: leg 1
/// shop→bank 97, first withdrawal 15, leg 2 bank→shop 136–147, first buy
/// 5–7, leg 3 shop→bank 174–181, deposit and second withdrawal 20, leg 4
/// return 179–189, resumed shop open 2–3. Walking is about 92% of the
/// script ticks. Later legs slow to one tile per tick as run energy
/// depletes. No run logged a failed walk, bank open, withdrawal or shop
/// open.
///
/// **Whole-cycle wall 502s:** the slowest measured complete cycle is
/// 418.210s. 418.210 × 1.2 = 501.852, rounded up to 502. The old 420s wall
/// left 1.8s over that cycle. The 2026-10-24 nightly run reached the shop
/// with 500 coins and no rune when the 420s wall fired (631 game ticks).
/// The wall stays separate and can pre-empt per-step game-tick caps.
pub(crate) const SHOP_BUYOUT_BETTY_FIRST_PURCHASE_WATCH_TICKS: u32 = 320;
pub(crate) const SHOP_BUYOUT_BETTY_DEPOSIT_WATCH_TICKS: u32 = 280;
pub(crate) const SHOP_BUYOUT_BETTY_RETURN_WATCH_TICKS: u32 = 280;
pub(crate) const SHOP_BUYOUT_BETTY_DEADLINE: Duration = Duration::from_secs(502);

/// Gerrant's frozen Draynor preset needs the same four travel legs as other
/// shop buyouts (initial shop→bank→shop withdrawal, post-buy shop→bank deposit,
/// bank→shop return, resumed buy).
///
/// **Units:** per-arm `budget_ticks` are observed game ticks (one per
/// `PLAYER_INFO`); whole-cycle `deadline` remains wall seconds.
///
/// **Route (geometry, not measured completion):** Chebyshev Gerrant stand
/// 3013,3224 ↔ Draynor approach 3092,3243 is 79 tiles → 40 engine ticks at
/// two tiles/tick on a straight leg. Nav traces use north-loop detours (7–8
/// hops per leg) and one-tile/tick once run energy drops.
///
/// **Four legs vs arms:**
/// - First-purchase watch: shop→bank (leg 1), withdraw/open, bank→shop (leg 2),
///   Trade + buy until pack holds feather — two travel legs plus banking/shop UI.
/// - Deposit watch: shop→bank (leg 3) until product in bank — one travel leg.
/// - Return watch: bank→shop keeper radius (leg 4) — one travel leg, often
///   depleted energy (same geometry as leg 2/3).
/// - Empty/close/further-purchase arms stay ordinary 150-game-tick watches.
///
/// **Measured live7zpi0g_0 (180s wall, host 0a80e7535):** first purchase
/// 160 feathers / 488gp, deposit, empty, close, 488gp withdraw under 150-dirty
/// deposit arm; whole scenario deadline 180s exceeded on step 21 return at
/// 3075,3264 run energy 6 (315 old dirty-counter runner increments; capture
/// `2026-09-18T11-53-30_shop_buyout_gerrant`). Establishes mid-return fail and
/// deposit pass, not a first-purchase upper bound under hitch variance.
///
/// **Measured livexjav5j_0 (105.046s, host 0c14892f5):** step 17 first-purchase
/// watch exhausted 150 dirty at 168 runner increments with 500 coins, no
/// feather, run energy 20; nav arrived 3015,3222 engine tick 165 then Trade
/// Gerrant before timeout (capture `2026-09-18T12-19-09_shop_buyout_gerrant`).
/// Proves 150 insufficient for the two-leg + withdraw + buy arm under scene
/// reload/hitch variance — not a completed first-purchase duration.
///
/// **Current first-purchase game-tick cap: 240.** The earlier run failed with
/// a 150-dirty arm count and 168 old runner increments including setup. Its
/// extra 90 dirty counts were a bounded trial margin, not a measured duration.
/// The current 240-game-tick limit allows 144s at 600ms per game tick.
///
/// **Deposit game-tick cap: 150.** The old live7zpi0g run passed leg 3 with
/// its 150-dirty arm. Keep the unchanged numeric game-tick cap pending a
/// deposit-arm failure.
///
/// **Return game-tick cap: 240.** It preserves a bounded margin above
/// depleted leg-4 geometry (~62 Chebyshev tiles remained at the 180s wall);
/// it is not a measured completion time and is not Betty's 280-game-tick cap.
///
/// **Whole-cycle wall 390s:** live7zpi0g used 180s through mid-return; the
/// remaining ~210s is a trial margin for depleted return and resumed buy.
/// The wall remains separate and can pre-empt per-step game-tick caps; keep it
/// unless LIVE evidence shows the expected terminal predicate needs more time.
pub(crate) const SHOP_BUYOUT_GERRANT_FIRST_PURCHASE_WATCH_TICKS: u32 = 240;
pub(crate) const SHOP_BUYOUT_GERRANT_RETURN_WATCH_TICKS: u32 = 240;
pub(crate) const SHOP_BUYOUT_GERRANT_DEADLINE: Duration = Duration::from_secs(390);

/// Per-case observation budgets for [`shop_buyout_variant`]. Default matches
/// ordinary gold watches; Betty widens only the long bank-travel arms.
struct ShopBuyoutTiming {
    first_purchase_ticks: u32,
    deposit_ticks: u32,
    return_ticks: u32,
    deadline: Duration,
}

const SHOP_BUYOUT_DEFAULT_TIMING: ShopBuyoutTiming = ShopBuyoutTiming {
    first_purchase_ticks: SCRIPT_GOLD_WATCH_TICKS,
    deposit_ticks: SCRIPT_GOLD_WATCH_TICKS,
    return_ticks: SCRIPT_GOLD_WATCH_TICKS,
    deadline: SCRIPT_GOLD_DEADLINE,
};

const SHOP_BUYOUT_BETTY_TIMING: ShopBuyoutTiming = ShopBuyoutTiming {
    first_purchase_ticks: SHOP_BUYOUT_BETTY_FIRST_PURCHASE_WATCH_TICKS,
    deposit_ticks: SHOP_BUYOUT_BETTY_DEPOSIT_WATCH_TICKS,
    return_ticks: SHOP_BUYOUT_BETTY_RETURN_WATCH_TICKS,
    deadline: SHOP_BUYOUT_BETTY_DEADLINE,
};

const SHOP_BUYOUT_GERRANT_TIMING: ShopBuyoutTiming = ShopBuyoutTiming {
    first_purchase_ticks: SHOP_BUYOUT_GERRANT_FIRST_PURCHASE_WATCH_TICKS,
    deposit_ticks: SCRIPT_GOLD_WATCH_TICKS,
    return_ticks: SHOP_BUYOUT_GERRANT_RETURN_WATCH_TICKS,
    deadline: SHOP_BUYOUT_GERRANT_DEADLINE,
};

/// Bob Lumbridge ↔ Draynor: Chebyshev stand 3231,3203 ↔ Draynor approach
/// 3092,3243 is 139 tiles (estimate, not measured) — wider than Gerrant's 79.
/// Reuses Betty's four-leg trial game-tick budgets until LIVE measures
/// Bob-specific variance. Bob keeps the old 420s trial wall: Betty's 502s
/// wall is measured on Betty's Port Sarim↔Falador West route only.
pub(crate) const SHOP_BUYOUT_BOB_DEADLINE: Duration = Duration::from_secs(420);
const SHOP_BUYOUT_BOB_TIMING: ShopBuyoutTiming = ShopBuyoutTiming {
    deadline: SHOP_BUYOUT_BOB_DEADLINE,
    ..SHOP_BUYOUT_BETTY_TIMING
};

/// Nurmof Dwarven Mine ↔ Falador East travel budgets. Betty's 320/280/280
/// game-tick caps cannot cover this route: each leg also crosses the mine
/// ladder, and run energy ends long before the first purchase completes.
///
/// **Measured sm25wxbm3d_0 (Engine A, host e9b575be4, BOT_DEBUG nav trace):**
/// Start at Nurmof stand 2997,9844 (engine tick 48); the shop→bank leg
/// walks 260 tiles with zero stationary ticks, the ladder transport
/// (loc 1755) at ticks 89-93, booth Use-quickly at tick 205 and the 500gp
/// withdraw at tick 213, so Start→withdraw is 165 engine ticks. Pace is
/// 2 tiles/tick until tick 222 (about 276 run tiles from Start) and
/// 1 tile/tick after that; run energy is 8 at the failing receipt. The
/// 320-dirty first-purchase watch expired at 3028,3444 with 500 coins
/// held: about 10 surface tiles, the ladder down, 86 mine tiles and the
/// Trade/buy still remained, so the bot progressed correctly and only
/// the watch was too small.
///
/// **First purchase 560:** 165 measured ticks to the withdraw, plus the
/// return leg (260 tiles: about 275 ticks once energy is gone, ladder
/// and Trade/open/buy included) is about 440 engine ticks; at the 1.25
/// dirties-per-engine-tick factor used by
/// `gnome_magic_chop_watches_cover_the_roll_tail` that is 550 dirties.
///
/// **Deposit/return 360 each:** one 260-tile leg walked at 1 tile/tick
/// plus about 25 ticks of bank or shop actions is 285 engine ticks,
/// 356 dirties at the same factor.
///
/// **Wall 720s:** the whole cycle is about 1116 engine ticks (seed 46
/// measured as total-minus-watch dirties, first purchase 440, deposit
/// and return legs 285 each, about 60 for the remaining actions); at
/// the canonical 600ms tick that is about 670s. The earlier
/// livewfnjs8_0 run reached the return Trade but hit the then 420s
/// deadline before a fresh purchase (Trade sends at 406.586/410.124/
/// 413.621s, termination 415.941s; approximate process timing, not an
/// atomic shop-open witness).
pub(crate) const SHOP_BUYOUT_NURMOF_FIRST_PURCHASE_WATCH_TICKS: u32 = 560;
pub(crate) const SHOP_BUYOUT_NURMOF_DEPOSIT_WATCH_TICKS: u32 = 360;
pub(crate) const SHOP_BUYOUT_NURMOF_RETURN_WATCH_TICKS: u32 = 360;
pub(crate) const SHOP_BUYOUT_NURMOF_DEADLINE: Duration = Duration::from_secs(720);

const SHOP_BUYOUT_NURMOF_TIMING: ShopBuyoutTiming = ShopBuyoutTiming {
    first_purchase_ticks: SHOP_BUYOUT_NURMOF_FIRST_PURCHASE_WATCH_TICKS,
    deposit_ticks: SHOP_BUYOUT_NURMOF_DEPOSIT_WATCH_TICKS,
    return_ticks: SHOP_BUYOUT_NURMOF_RETURN_WATCH_TICKS,
    deadline: SHOP_BUYOUT_NURMOF_DEADLINE,
};

/// Lundail cellar shop 2535,4719 ↔ Gundai stand 2533,4714 is Chebyshev 5
/// (estimate, not measured). Four legs stay inside the Mage Arena cellar —
/// not the wilderness lever/web approach. Ordinary gold 150/180s, same
/// family as Aemad/Aubury short booth routes.
const SHOP_BUYOUT_LUNDAIL_TIMING: ShopBuyoutTiming = SHOP_BUYOUT_DEFAULT_TIMING;

/// Fernahei hut 2870,2971 ↔ Shilo teller 2852,2954 is Chebyshev 18
/// (estimate, not measured), shorter than Aemad's ~42-tile East Ardougne
/// booth route. Ordinary gold 150/180s. Village wooden gates are not on
/// this interior shop↔bank geometry.
const SHOP_BUYOUT_FERNAHEI_TIMING: ShopBuyoutTiming = SHOP_BUYOUT_DEFAULT_TIMING;

pub(crate) const SHOP_BUYOUT_AEMAD_LABEL: &str =
    "Aemad's vials — East Ardougne (Ardougne East bank)";
pub(crate) const SHOP_BUYOUT_AUBURY_LABEL: &str = "Aubury's runes — Varrock (Varrock East bank)";
pub(crate) const SHOP_BUYOUT_LOWE_LABEL: &str = "Lowe's arrows — Varrock (Varrock East bank)";
pub(crate) const SHOP_BUYOUT_HICKTON_LABEL: &str = "Hickton's arrows — Catherby (Catherby bank)";
pub(crate) const SHOP_BUYOUT_HARRY_LABEL: &str = "Harry's fishing — Catherby (Catherby bank)";
pub(crate) const SHOP_BUYOUT_BETTY_LABEL: &str = "Betty's runes — Port Sarim (Falador West bank)";
pub(crate) const SHOP_BUYOUT_GERRANT_LABEL: &str = "Gerrant's feathers — Port Sarim (Draynor bank)";
pub(crate) const SHOP_BUYOUT_BOB_LABEL: &str = "Bob's axes — Lumbridge (Draynor bank)";
pub(crate) const SHOP_BUYOUT_NURMOF_LABEL: &str =
    "Nurmof's pickaxes — Dwarven Mine (Falador East bank)";
pub(crate) const SHOP_BUYOUT_MAGIC_LABEL: &str = "Wizard Guild runes — Yanille (Yanille bank)";
pub(crate) const SHOP_BUYOUT_LUNDAIL_LABEL: &str = "Mage Arena runes — Lundail (Gundai bank)";
pub(crate) const SHOP_BUYOUT_FERNAHEI_LABEL: &str =
    "Fernahei's fishing — Shilo Village (Shilo bank)";
pub(crate) const SHOP_BUYOUT_AEMAD_ITEM: &str = "Vial of water";
pub(crate) const SHOP_BUYOUT_AUBURY_ITEM: &str = "Fire rune";
pub(crate) const SHOP_BUYOUT_LOWE_ITEM: &str = "Bronze arrow";
pub(crate) const SHOP_BUYOUT_HICKTON_ITEM: &str = "Bronze arrow";
pub(crate) const SHOP_BUYOUT_HARRY_ITEM: &str = "Fishing bait";
pub(crate) const SHOP_BUYOUT_BETTY_ITEM: &str = "Fire rune";
pub(crate) const SHOP_BUYOUT_GERRANT_ITEM: &str = "Feather";
pub(crate) const SHOP_BUYOUT_BOB_ITEM: &str = "Steel axe";
pub(crate) const SHOP_BUYOUT_NURMOF_ITEM: &str = "Iron pickaxe";
pub(crate) const SHOP_BUYOUT_MAGIC_ITEM: &str = "Blood rune";
pub(crate) const SHOP_BUYOUT_LUNDAIL_ITEM: &str = "Fire rune";
pub(crate) const SHOP_BUYOUT_FERNAHEI_ITEM: &str = "Feather";
pub(crate) const FISHING_BAIT_ID: i32 = 313;
pub(crate) const STEEL_AXE_ID: i32 = 1353;
pub(crate) const IRON_PICKAXE_ID: i32 = 1267;
const SHOP_BUYOUT_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_AEMAD_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_AEMAD_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_AEMAD_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_AEMAD_ITEM]),
    },
];
const SHOP_BUYOUT_AUBURY_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_AUBURY_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_AUBURY_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_AUBURY_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_AUBURY_ITEM]),
    },
];
const SHOP_BUYOUT_LOWE_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_LOWE_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_LOWE_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_LOWE_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_LOWE_ITEM]),
    },
];
const SHOP_BUYOUT_HICKTON_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_HICKTON_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_HICKTON_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_HICKTON_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_HICKTON_ITEM]),
    },
];
const SHOP_BUYOUT_HARRY_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_HARRY_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_HARRY_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_HARRY_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_HARRY_ITEM]),
    },
];
const SHOP_BUYOUT_BETTY_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_BETTY_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_BETTY_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_BETTY_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_BETTY_ITEM]),
    },
];
const SHOP_BUYOUT_GERRANT_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_GERRANT_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_GERRANT_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_GERRANT_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_GERRANT_ITEM]),
    },
];
const SHOP_BUYOUT_BOB_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_BOB_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_BOB_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_BOB_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_BOB_ITEM]),
    },
];
const SHOP_BUYOUT_NURMOF_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_NURMOF_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_NURMOF_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_NURMOF_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_NURMOF_ITEM]),
    },
];
const SHOP_BUYOUT_MAGIC_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_MAGIC_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_MAGIC_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_MAGIC_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_MAGIC_ITEM]),
    },
];
const SHOP_BUYOUT_LUNDAIL_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_LUNDAIL_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_LUNDAIL_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_LUNDAIL_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_LUNDAIL_ITEM]),
    },
];
const SHOP_BUYOUT_FERNAHEI_INJECT: &[ScriptSettingInject] = &[
    ScriptSettingInject {
        id: "shop",
        value: ScriptInjectValue::Str(SHOP_BUYOUT_FERNAHEI_LABEL),
    },
    ScriptSettingInject {
        id: "budgetGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_FERNAHEI_BUDGET_GP),
    },
    ScriptSettingInject {
        id: "perTripGp",
        value: ScriptInjectValue::Num(SHOP_BUYOUT_FERNAHEI_PER_TRIP_GP),
    },
    ScriptSettingInject {
        id: "stopFloorGp",
        value: ScriptInjectValue::Num(0.0),
    },
    ScriptSettingInject {
        id: "buyItems",
        value: ScriptInjectValue::StrList(&[SHOP_BUYOUT_FERNAHEI_ITEM]),
    },
];
/// Aemad nonstackable ShopBuyout: selected `Vial of water` (obj 227) only.
/// Coin seed via ordinary booth deposit; product unseeded. Natural bank on
/// pack-full needSpaceFor; budget>perTrip permits resumed purchase.
pub(crate) fn shop_buyout_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout",
        SHOP_BUYOUT_INJECT,
        AEMAD_STAND,
        BuyoutBooth {
            bank_approach: AEMAD_BANK_APPROACH,
            booth: AEMAD_BANK_BOOTH,
            booth_id: AEMAD_BANK_BOOTH_ID,
        },
        "Aemad",
        VIAL_OF_WATER_ID,
        SHOP_BUYOUT_DEFAULT_TIMING,
    )
}

/// Aubury stackable ShopBuyout: selected `Fire rune` (obj 554) only. Pack
/// fill does not bank an existing rune stack; natural bank is coins<100
/// after a real buy with remaining budget for withdraw+resume.
pub(crate) fn shop_buyout_aubury_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout_aubury",
        SHOP_BUYOUT_AUBURY_INJECT,
        AUBURY_STAND,
        BuyoutBooth {
            bank_approach: VARROCK_EAST_BANK_APPROACH,
            booth: VARROCK_EAST_BANK_BOOTH,
            booth_id: VARROCK_EAST_BANK_BOOTH_ID,
        },
        "Aubury",
        FIRE_RUNE_ID,
        SHOP_BUYOUT_DEFAULT_TIMING,
    )
}

/// Lowe stackable ShopBuyout: selected `Bronze arrow` (obj 882) only. Same
/// Varrock East bank geometry as Aubury; coins<100 after real buy drives bank.
pub(crate) fn shop_buyout_lowe_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout_lowe",
        SHOP_BUYOUT_LOWE_INJECT,
        LOWE_STAND,
        BuyoutBooth {
            bank_approach: VARROCK_EAST_BANK_APPROACH,
            booth: VARROCK_EAST_BANK_BOOTH,
            booth_id: VARROCK_EAST_BANK_BOOTH_ID,
        },
        "Lowe",
        BRONZE_ARROW_ID,
        SHOP_BUYOUT_DEFAULT_TIMING,
    )
}

/// Hickton stackable ShopBuyout: selected `Bronze arrow` (obj 882) only.
/// Catherby open booth 2213@2809,3442 with south approach 2809,3441.
pub(crate) fn shop_buyout_hickton_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout_hickton",
        SHOP_BUYOUT_HICKTON_INJECT,
        HICKTON_STAND,
        BuyoutBooth {
            bank_approach: CATHERBY_BANK_APPROACH,
            booth: CATHERBY_BANK_BOOTH,
            booth_id: CATHERBY_BANK_BOOTH_ID,
        },
        "Hickton",
        BRONZE_ARROW_ID,
        SHOP_BUYOUT_DEFAULT_TIMING,
    )
}

/// Harry stackable ShopBuyout: selected `Fishing bait` (obj 313) only. Same
/// Catherby bank geometry as Hickton.
pub(crate) fn shop_buyout_harry_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout_harry",
        SHOP_BUYOUT_HARRY_INJECT,
        HARRY_STAND,
        BuyoutBooth {
            bank_approach: CATHERBY_BANK_APPROACH,
            booth: CATHERBY_BANK_BOOTH,
            booth_id: CATHERBY_BANK_BOOTH_ID,
        },
        "Harry",
        FISHING_BAIT_ID,
        SHOP_BUYOUT_DEFAULT_TIMING,
    )
}

/// Betty stackable ShopBuyout: selected `Fire rune` (obj 554) only. Falador
/// West open booth 2213@2946,3367 with approach 2946,3368 (preset bankStand
/// 2946,3369 is Chebyshev 2). coins<100 after real buy drives bank.
/// Long Port Sarim↔Falador West travel uses [`SHOP_BUYOUT_BETTY_TIMING`].
pub(crate) fn shop_buyout_betty_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout_betty",
        SHOP_BUYOUT_BETTY_INJECT,
        BETTY_STAND,
        BuyoutBooth {
            bank_approach: FALADOR_WEST_BANK_APPROACH,
            booth: FALADOR_WEST_BANK_BOOTH,
            booth_id: FALADOR_WEST_BANK_BOOTH_ID,
        },
        "Betty",
        FIRE_RUNE_ID,
        SHOP_BUYOUT_BETTY_TIMING,
    )
}

/// Gerrant stackable ShopBuyout: selected `Feather` (obj 314) only. Reuses
/// Draynor open booth 2213@3091,3243 with approach 3092,3243 (frozen bankStand).
pub(crate) fn shop_buyout_gerrant_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout_gerrant",
        SHOP_BUYOUT_GERRANT_INJECT,
        GERRANT_STAND,
        BuyoutBooth {
            bank_approach: DRAYNOR_BANK_APPROACH,
            booth: DRAYNOR_BANK_BOOTH,
            booth_id: DRAYNOR_BANK_BOOTH_ID,
        },
        "Gerrant",
        FEATHER_ID,
        SHOP_BUYOUT_GERRANT_TIMING,
    )
}

/// Bob nonstackable ShopBuyout: selected `Steel axe` (obj 1353) only.
/// Long Lumbridge ↔ Draynor route uses [`SHOP_BUYOUT_BOB_TIMING`].
pub(crate) fn shop_buyout_bob_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout_bob",
        SHOP_BUYOUT_BOB_INJECT,
        BOB_STAND,
        BuyoutBooth {
            bank_approach: DRAYNOR_BANK_APPROACH,
            booth: DRAYNOR_BANK_BOOTH,
            booth_id: DRAYNOR_BANK_BOOTH_ID,
        },
        "Bob",
        STEEL_AXE_ID,
        SHOP_BUYOUT_BOB_TIMING,
    )
}

/// Nurmof nonstackable ShopBuyout: selected `Iron pickaxe` (obj 1267) only.
/// Dwarven Mine ↔ Falador East uses [`SHOP_BUYOUT_NURMOF_TIMING`].
pub(crate) fn shop_buyout_nurmof_scenario() -> Scenario {
    shop_buyout_variant(
        "shop_buyout_nurmof",
        SHOP_BUYOUT_NURMOF_INJECT,
        NURMOF_STAND,
        BuyoutBooth {
            bank_approach: FALADOR_EAST_BANK,
            booth: FALADOR_EAST_BOOTH,
            booth_id: 2213,
        },
        "Nurmof",
        IRON_PICKAXE_ID,
        SHOP_BUYOUT_NURMOF_TIMING,
    )
}

/// Magic Store owner stackable ShopBuyout: selected `Blood rune` (obj 565) only.
/// Guild floor-1 shop with Yanille booth seed; pre-Start magic 66 for return
/// legs through the guild door (`magic_guild.rs2`).
pub(crate) fn shop_buyout_magic_scenario() -> Scenario {
    let mut scenario = shop_buyout_variant(
        "shop_buyout_magic",
        SHOP_BUYOUT_MAGIC_INJECT,
        MAGIC_STORE_STAND,
        BuyoutBooth {
            bank_approach: YANILLE_BANK_APPROACH,
            booth: YANILLE_BANK_BOOTH,
            booth_id: YANILLE_BANK_BOOTH_ID,
        },
        "Magic Store owner",
        BLOOD_RUNE_ID,
        SHOP_BUYOUT_DEFAULT_TIMING,
    );
    let tele_shop = scenario
        .steps
        .iter()
        .position(|step| step.name == "tele to the original shop keeper before Start")
        .expect("shop buyout seed tele to shop");
    scenario.steps.insert(
        tele_shop,
        Step {
            name: "seed magic 66 for Wizard Guild door on post-bank return legs",
            kind: StepKind::Perform {
                send: Box::new(|c, _| {
                    cheat(c, "setstat magic 66");
                    true
                }),
            },
            wait: Wait {
                arm: Proof::Stat {
                    id: MAGIC_STAT,
                    min: 66,
                },
                budget_ticks: 200,
            },
        },
    );
    scenario.steps.insert(tele_shop + 1, drain_advancestat());
    scenario
}

/// Lundail stackable ShopBuyout: selected `Fire rune` (obj 554) only.
/// Coin seed through Gundai Talk-to + exact cellar bank choice. Shop↔bank
/// stays in the Mage Arena cellar (Chebyshev 5); wilderness lever/webs are
/// not on the proof cycle.
pub(crate) fn shop_buyout_lundail_scenario() -> Scenario {
    shop_buyout_with_bank(
        "shop_buyout_lundail",
        SHOP_BUYOUT_LUNDAIL_INJECT,
        LUNDAIL_STAND,
        ShopBuyoutBankAccess::Npc {
            approach: GUNDAI_BANK_APPROACH,
            banker: "Gundai",
            action: "Talk-to",
            choose: "Cool, I'd like to access my bank account please.",
        },
        "Lundail",
        FIRE_RUNE_ID,
        SHOP_BUYOUT_LUNDAIL_TIMING,
    )
}

/// Fernahei stackable ShopBuyout: selected `Feather` (obj 314) only.
/// Coin seed through the Shilo `Banker` Talk-to + exact teller choice.
/// Village membership is the native Shilo Village journal acknowledgement
/// before the coin seed; shop↔bank is interior Chebyshev 18.
pub(crate) fn shop_buyout_fernahei_scenario() -> Scenario {
    let mut scenario = shop_buyout_with_bank(
        "shop_buyout_fernahei",
        SHOP_BUYOUT_FERNAHEI_INJECT,
        FERNAHEI_STAND,
        ShopBuyoutBankAccess::Npc {
            approach: SHILO_BANK_APPROACH,
            banker: "Banker",
            action: "Talk-to",
            choose: "I'd like to access my bank account, please.",
        },
        "Fernahei",
        FEATHER_ID,
        SHOP_BUYOUT_FERNAHEI_TIMING,
    );
    let coin = scenario
        .steps
        .iter()
        .position(|step| {
            step.name
                == "seed stackable coins and stand at the operable shop bank approach before Start"
        })
        .expect("shop buyout coin seed");
    for step in quest_prereq_steps(SHILO_VILLAGE_PREREQ).into_iter().rev() {
        scenario.steps.insert(coin, step);
    }
    scenario
}

/// Seed-bank identity for [`shop_buyout_with_bank`]. Booth fixtures keep the
/// exact Use-quickly loc path; NPC fixtures Talk-to a named teller and
/// press that teller's authentic bank choice. Deposit/close stay shared.
enum ShopBuyoutBankAccess {
    Booth {
        approach: WorldTile,
        booth: WorldTile,
        booth_id: i32,
    },
    Npc {
        approach: WorldTile,
        banker: &'static str,
        action: &'static str,
        choose: &'static str,
    },
}

/// The bank booth a variant restocks from.
#[derive(Clone, Copy)]
struct BuyoutBooth {
    bank_approach: WorldTile,
    booth: WorldTile,
    booth_id: i32,
}

fn shop_buyout_variant(
    name: &'static str,
    inject: &'static [ScriptSettingInject],
    stand: WorldTile,
    booth: BuyoutBooth,
    keeper_name: &'static str,
    product_id: i32,
    timing: ShopBuyoutTiming,
) -> Scenario {
    let BuyoutBooth {
        bank_approach,
        booth,
        booth_id,
    } = booth;
    shop_buyout_with_bank(
        name,
        inject,
        stand,
        ShopBuyoutBankAccess::Booth {
            approach: bank_approach,
            booth,
            booth_id,
        },
        keeper_name,
        product_id,
        timing,
    )
}

/// Game ticks the opener waits for the banker's first chat after its
/// Talk-to before it talks again. The engine walks the player to the NPC
/// for the op (`opnpc1` interaction approach); the banker is within 12 tiles
/// of the approach tile, so a player inside the same 12-tile box is at most
/// 24 tiles away, 24 ticks at the 1 tile per tick walking pace.
const NPC_BANK_TALK_APPROACH_TICKS: u32 = 24;

#[derive(Default)]
struct ShopBuyoutNpcOpenState {
    talked: bool,
    talked_tick: u32,
    saw_chat: bool,
    continued: Option<(i32, i32, String)>,
    answered: Option<(i32, String)>,
}

pub(crate) fn shop_buyout_open_npc_bank(
    name: &'static str,
    arm: Proof,
    banker: &'static str,
    approach: WorldTile,
    action: &'static str,
    choose: &'static str,
) -> Step {
    let state = std::sync::Mutex::new(ShopBuyoutNpcOpenState::default());
    Step {
        name,
        kind: StepKind::Repeat {
            send: Box::new(move |c, snapshot| {
                let Ok(mut state) = state.lock() else {
                    return false;
                };
                if snapshot.bank_component_id() >= 0 {
                    return true;
                }
                let chat_open = snapshot.modals().chat != -1;
                if chat_open {
                    state.saw_chat = true;
                }
                if snapshot.chat_continue_component_id() != -1 {
                    let identity = (
                        snapshot.modals().chat,
                        snapshot.chat_continue_component_id(),
                        snapshot.chat_modal_texts().join("\n"),
                    );
                    if state.continued.as_ref() == Some(&identity) {
                        return true;
                    }
                    let mut ix = Interactions::new(snapshot, c);
                    return match ix.continue_dialog(None) {
                        SendResult::Sent { .. } => {
                            state.continued = Some(identity);
                            true
                        }
                        SendResult::Refused { .. } => true,
                    };
                }
                if !snapshot.chat_options().is_empty() {
                    let identity = (
                        snapshot.modals().chat,
                        snapshot
                            .chat_options()
                            .iter()
                            .map(|option| option.text.as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    );
                    if state.answered.as_ref() == Some(&identity) {
                        return true;
                    }
                    let Some(choice) = snapshot
                        .chat_options()
                        .iter()
                        .position(|option| option.text == choose)
                    else {
                        return false;
                    };
                    let mut ix = Interactions::new(snapshot, c);
                    return match ix.answer_choice(choice as i32 + 1) {
                        SendResult::Sent { .. } => {
                            state.answered = Some(identity);
                            true
                        }
                        SendResult::Refused { .. } => true,
                    };
                }
                let waiting_for_chat = state.talked
                    && !state.saw_chat
                    && snapshot.tick().saturating_sub(state.talked_tick)
                        <= NPC_BANK_TALK_APPROACH_TICKS;
                if chat_open || waiting_for_chat || state.answered.is_some() {
                    return true;
                }
                if state.talked {
                    *state = ShopBuyoutNpcOpenState::default();
                }
                let Some(npc) = snapshot.npcs().iter().find(|npc| {
                    npc.name.as_deref() == Some(banker)
                        && api::query::chebyshev_to(npc.network, approach) <= 12
                        && npc.actions.iter().any(|published| {
                            published
                                .as_deref()
                                .is_some_and(|label| label.eq_ignore_ascii_case(action))
                        })
                }) else {
                    return true;
                };
                // Talk-to from where the player stands: the engine's op
                // interaction walks to the NPC and follows it while it
                // wanders. Walking onto the banker's last seen tile first
                // chased Gundai around the Mage Arena cellar until the
                // step budget ran out.
                let mut ix = Interactions::new(snapshot, c);
                match ix.interact(OpTarget::Npc(npc), ActionSpec::Label(action.to_string())) {
                    SendResult::Sent { .. } => {
                        state.talked = true;
                        state.talked_tick = snapshot.tick();
                        true
                    }
                    SendResult::Refused {
                        reason:
                            SendReason::SceneUnavailable
                            | SendReason::OffScene
                            | SendReason::StaleTarget,
                        ..
                    } => true,
                    SendResult::Refused { reason, .. } => {
                        eprintln!("[scenario] npc bank {banker} {action} send refused: {reason:?}");
                        false
                    }
                }
            }),
        },
        wait: Wait {
            arm,
            budget_ticks: SCRIPT_GOLD_WATCH_TICKS,
        },
    }
}

fn shop_buyout_with_bank(
    name: &'static str,
    inject: &'static [ScriptSettingInject],
    stand: WorldTile,
    bank: ShopBuyoutBankAccess,
    keeper_name: &'static str,
    product_id: i32,
    timing: ShopBuyoutTiming,
) -> Scenario {
    let product = Proof::ItemId {
        id: product_id,
        count: 1,
    };
    let coin_seed = SHOP_BUYOUT_COIN_SEED;
    let bank_approach = match bank {
        ShopBuyoutBankAccess::Booth { approach, .. }
        | ShopBuyoutBankAccess::Npc { approach, .. } => approach,
    };
    let mut steps = script_live_seed_steps();
    steps.push(Step {
        name: "seed stackable coins and stand at the operable shop bank approach before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, "~clearinv");
                cheat(c, &format!("give coins {coin_seed}"));
                cheat(
                    c,
                    &tele_args(bank_approach.level, bank_approach.x, bank_approach.z),
                );
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: bank_approach.x,
                z: bank_approach.z,
                level: bank_approach.level,
                radius: 4,
            },
            budget_ticks: 200,
        },
    });
    match bank {
        ShopBuyoutBankAccess::Booth {
            booth, booth_id, ..
        } => {
            steps.push(bank_fletcher_watch(
                "acknowledge exact shop bank booth identity and Use-quickly action before bank send",
                Proof::LocActionNear {
                    id: booth_id,
                    x: booth.x,
                    z: booth.z,
                    level: booth.level,
                    radius: 0,
                    action: "Use-quickly",
                    present: true,
                },
            ));
            // Same exact-booth open pattern as Herblore readiness (do not retarget
            // closed booths via open_nearest). Reuses the generic helper only.
            steps.push(herblore_open_seed_bank_at(
                "open the exact named shop bank booth for the coin seed deposit",
                Proof::BankItemIdAtMost {
                    id: COINS_ID,
                    count: 0,
                },
                booth,
                booth_id,
            ));
        }
        ShopBuyoutBankAccess::Npc {
            banker,
            action,
            choose,
            ..
        } => {
            steps.push(bank_fletcher_watch(
                "acknowledge the exact named shop banker and Talk-to action before bank send",
                Proof::NpcNameNear {
                    name: banker,
                    x: bank_approach.x,
                    z: bank_approach.z,
                    level: bank_approach.level,
                    radius: 12,
                },
            ));
            steps.push(shop_buyout_open_npc_bank(
                "open the exact named shop banker for the coin seed deposit",
                Proof::BankItemIdAtMost {
                    id: COINS_ID,
                    count: 0,
                },
                banker,
                bank_approach,
                action,
                choose,
            ));
        }
    }
    steps.extend(native_bank_deposit(
        "deposit the coin seed through the bank window",
        vec![NativeSeed {
            unnoted_id: COINS_ID,
            debug_alias: "coins",
            note_alias: None,
            quantity: coin_seed,
            note_id: None,
        }],
    ));
    for (step_name, arm) in [
        (
            "confirm the named bank holds the exact coin seed",
            Proof::BankItemId {
                id: COINS_ID,
                count: coin_seed,
            },
        ),
        (
            "confirm the named bank has no excess coin seed",
            Proof::BankItemIdAtMost {
                id: COINS_ID,
                count: coin_seed,
            },
        ),
        (
            "confirm no seeded product in bank before Start",
            Proof::BankItemIdAtMost {
                id: product_id,
                count: 0,
            },
        ),
        (
            "confirm the coin seed left the pack",
            Proof::ItemIdAtMost {
                id: COINS_ID,
                count: 0,
            },
        ),
        (
            "confirm no seeded product in pack before Start",
            Proof::ItemIdAtMost {
                id: product_id,
                count: 0,
            },
        ),
    ] {
        steps.push(bank_fletcher_watch(step_name, arm));
    }
    steps.push(bank_fletcher_close_seed_bank());
    steps.push(Step {
        name: "tele to the original shop keeper before Start",
        kind: StepKind::Perform {
            send: Box::new(move |c, _| {
                cheat(c, &tele_args(stand.level, stand.x, stand.z));
                true
            }),
        },
        wait: Wait {
            arm: Proof::ArrivedNear {
                x: stand.x,
                z: stand.z,
                level: stand.level,
                radius: 6,
            },
            budget_ticks: 200,
        },
    });
    steps.push(bank_fletcher_watch(
        "acknowledge the original shop keeper before Start",
        Proof::NpcNameNear {
            name: keeper_name,
            x: stand.x,
            z: stand.z,
            level: stand.level,
            radius: 12,
        },
    ));
    steps.push(bank_fletcher_watch(
        "confirm pack still empty of product at the shop before Start",
        Proof::ItemIdAtMost {
            id: product_id,
            count: 0,
        },
    ));
    steps.push(start_catalog_step());
    // Contract: unseeded product → fresh bank product → empty pack →
    // BankClosed → return named shop → new product. Coins secondary only.
    // Travel-leg game-tick budgets come from `timing` (Betty long West route);
    // empty/close/further stay ordinary gold game-tick watches. See
    // SHOP_BUYOUT_BETTY_* constant docs for the old dirty-counter estimates.
    for (step_name, arm) in [
        (
            "watch unseeded purchased product in pack after Start",
            product,
        ),
        (
            "watch purchased product enter a fresh bank",
            Proof::BankItemId {
                id: product_id,
                count: 1,
            },
        ),
        (
            "watch the pack empty of product after deposit",
            Proof::ItemIdAtMost {
                id: product_id,
                count: 0,
            },
        ),
        (
            "watch the buyout bank close after deposit",
            Proof::BankClosed,
        ),
        (
            "watch return to the named shop after banking",
            Proof::NpcNameNear {
                name: keeper_name,
                x: stand.x,
                z: stand.z,
                level: stand.level,
                radius: 12,
            },
        ),
        ("watch further purchased product after return", product),
    ] {
        let budget_ticks = match step_name {
            "watch unseeded purchased product in pack after Start" => timing.first_purchase_ticks,
            "watch purchased product enter a fresh bank" => timing.deposit_ticks,
            "watch return to the named shop after banking" => timing.return_ticks,
            _ => SCRIPT_GOLD_WATCH_TICKS,
        };
        steps.push(Step {
            name: step_name,
            kind: StepKind::Perform {
                send: Box::new(|_, _| true),
            },
            wait: Wait { arm, budget_ticks },
        });
    }
    Scenario {
        name,
        seed: Seed {
            profiles: vec![("test", "test")],
            mainland: true,
        },
        steps,
        proof: product,
        companions: vec![],
        settings: ScenarioSettings {
            full_rate: true,
            require_mainland_base: true,
            deadline: timing.deadline,
            start_script: Some("ShopBuyout"),
            script_settings_inject: Some(inject),
            terminal_shot: Some(name),
            nav: gold_script_nav(),
            ..Default::default()
        },
    }
}
