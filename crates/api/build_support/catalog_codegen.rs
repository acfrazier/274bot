use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use std::fmt::Write as _;

const BANK_CATALOG_NAME: &str = "bank-catalog.json";
const COOK_CATALOG_NAME: &str = "cook-catalog.json";

fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

#[derive(Deserialize)]
struct BankCatalog {
    schema: i32,
    facts: Vec<BankFact>,
}

#[derive(Deserialize)]
struct BankFact {
    name: String,
    tile: Tile,
    #[serde(deserialize_with = "required_nullable")]
    approach: Option<Tile>,
    #[serde(deserialize_with = "required_nullable")]
    skill: Option<[i32; 2]>,
    #[serde(deserialize_with = "required_nullable")]
    quest: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    setting: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    object: Option<Operation>,
    #[serde(deserialize_with = "required_nullable")]
    open_first: Option<Operation>,
    #[serde(deserialize_with = "required_nullable")]
    npc: Option<Operation>,
    #[serde(deserialize_with = "required_nullable")]
    choose: Option<String>,
}

#[derive(Deserialize)]
struct Operation {
    name: String,
    op: String,
}

#[derive(Deserialize)]
struct Tile {
    x: i32,
    z: i32,
    level: i32,
}

#[derive(Deserialize)]
struct CookCatalog {
    schema: i32,
    facts: CookFacts,
}

#[derive(Deserialize)]
struct CookFacts {
    max_surface_cheb: i32,
    derived_arrive_radius: i32,
    default_obstacles: Vec<String>,
    camps: Vec<CookCampFact>,
}

#[derive(Deserialize)]
struct CookCampFact {
    bank: String,
    stand: Tile,
    #[serde(deserialize_with = "required_nullable")]
    approach: Option<Tile>,
    loc: Tile,
    loc_name: String,
    kind: CookKind,
    label: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum CookKind {
    Oven,
    Fire,
}

fn parse_catalog<T: DeserializeOwned>(json: &str, catalog_name: &str) -> Result<T, String> {
    serde_json::from_str(json).map_err(|error| format!("{catalog_name}: {error}"))
}

fn check_schema(catalog_name: &str, schema: i32) -> Result<(), String> {
    if schema == 1 {
        Ok(())
    } else {
        Err(format!(
            "{catalog_name}: unsupported schema {schema}; expected 1"
        ))
    }
}

fn write_tile(output: &mut String, tile: &Tile) {
    write!(
        output,
        "WorldTile {{ x: {}, z: {}, level: {} }}",
        tile.x, tile.z, tile.level
    )
    .expect("formatting into String cannot fail");
}

fn write_string(output: &mut String, value: &str) {
    write!(output, "{value:?}").expect("formatting into String cannot fail");
}

fn write_operation(output: &mut String, operation: &Operation) {
    output.push_str("Some(BankOperation { name: ");
    write_string(output, &operation.name);
    output.push_str(", op: ");
    write_string(output, &operation.op);
    output.push_str(" })");
}

pub fn bank_catalog_rust(json: &str) -> Result<String, String> {
    let catalog: BankCatalog = parse_catalog(json, BANK_CATALOG_NAME)?;
    check_schema(BANK_CATALOG_NAME, catalog.schema)?;

    let mut output = String::from("pub const BANK_CATALOG: &[BankDefinition] = &[\n");
    for bank in catalog.facts {
        write_bank_fact(&mut output, &bank);
    }
    output.push_str("];\n");
    Ok(output)
}

/// One `BankDefinition` row: name, tile, then every optional field as
/// `Some(...)` or `None`, in catalog order.
fn write_bank_fact(output: &mut String, bank: &BankFact) {
    output.push_str("    BankDefinition { name: ");
    write_string(output, &bank.name);
    output.push_str(", tile: ");
    write_tile(output, &bank.tile);
    output.push_str(", approach: ");
    write_option(output, bank.approach.as_ref(), write_tile);
    output.push_str(", skill: ");
    write_option(output, bank.skill.as_ref(), write_skill_pair);
    output.push_str(", quest: ");
    write_option(output, bank.quest.as_deref(), write_string);
    output.push_str(", setting: ");
    write_option(output, bank.setting.as_deref(), write_string);
    output.push_str(", object: ");
    write_optional_operation(output, &bank.object);
    output.push_str(", open_first: ");
    write_optional_operation(output, &bank.open_first);
    output.push_str(", npc: ");
    write_optional_operation(output, &bank.npc);
    output.push_str(", choose: ");
    write_option(output, bank.choose.as_deref(), write_string);
    output.push_str(" },\n");
}

/// The skill pair as `(skill, minimum)`; `write_option` wraps it in
/// `Some(...)` or writes `None`.
fn write_skill_pair(output: &mut String, skill: &[i32; 2]) {
    let [skill, minimum] = *skill;
    write!(output, "({skill}, {minimum})").expect("formatting into String cannot fail");
}

/// One optional bank operation: `write_operation` carries its own
/// `Some(...)` wrapper, so the `None` arm is the only added text.
fn write_optional_operation(output: &mut String, operation: &Option<Operation>) {
    match operation {
        Some(operation) => write_operation(output, operation),
        None => output.push_str("None"),
    }
}

pub fn cook_catalog_rust(json: &str) -> Result<String, String> {
    let catalog: CookCatalog = parse_catalog(json, COOK_CATALOG_NAME)?;
    check_schema(COOK_CATALOG_NAME, catalog.schema)?;

    let mut output = String::new();
    write_cook_constants(&mut output, &catalog.facts);
    for camp in catalog.facts.camps {
        write_cook_camp(&mut output, &camp);
    }
    output.push_str("];\n");
    Ok(output)
}

/// The two derived i32 constants and the default-obstacle list, before the
/// camp table header (the camp rows close it).
fn write_cook_constants(output: &mut String, facts: &CookFacts) {
    writeln!(
        output,
        "pub const MAX_SURFACE_CHEB: i32 = {};",
        facts.max_surface_cheb
    )
    .expect("formatting into String cannot fail");
    writeln!(
        output,
        "pub const DERIVED_ARRIVE_RADIUS: i32 = {};",
        facts.derived_arrive_radius
    )
    .expect("formatting into String cannot fail");
    output.push_str("pub const DEFAULT_OBSTACLES: &[&str] = &[\n");
    for obstacle in &facts.default_obstacles {
        output.push_str("    ");
        write_string(output, obstacle);
        output.push_str(",\n");
    }
    output.push_str("];\n");
    output.push_str("pub const COOK_CAMPS: &[CookCamp] = &[\n");
}

/// One `CookCamp` row: bank, tiles, the surface kind and its label.
fn write_cook_camp(output: &mut String, camp: &CookCampFact) {
    output.push_str("    CookCamp { bank: ");
    write_string(output, &camp.bank);
    output.push_str(", stand: ");
    write_tile(output, &camp.stand);
    output.push_str(", approach: ");
    write_option(output, camp.approach.as_ref(), write_tile);
    output.push_str(", loc: ");
    write_tile(output, &camp.loc);
    output.push_str(", loc_name: ");
    write_string(output, &camp.loc_name);
    output.push_str(", kind: CookSurfaceKind::");
    output.push_str(cook_camp_kind(&camp.kind));
    output.push_str(", label: ");
    write_string(output, &camp.label);
    output.push_str(" },\n");
}

/// The generated `CookSurfaceKind` variant name for a cook camp's kind.
fn cook_camp_kind(kind: &CookKind) -> &'static str {
    match kind {
        CookKind::Oven => "Oven",
        CookKind::Fire => "Fire",
    }
}

const GATHER_CATALOG_NAME: &str = "gather-catalog.json";

#[derive(Deserialize)]
struct GatherCatalog {
    schema: i32,
    facts: GatherFacts,
}

#[derive(Deserialize)]
struct GatherFacts {
    woodcutting_camps: Vec<GatherCampFact>,
    mining_camps: Vec<GatherCampFact>,
    fishing_camps: Vec<GatherCampFact>,
    shilo_water_vendor: WaterVendorFact,
    fishing: FishingFact,
    cook: FishCookFact,
    quest_junk: Vec<QuestJunkFact>,
}

#[derive(Deserialize)]
struct GatherCampFact {
    name: String,
    spot: Tile,
    bank_stand: Tile,
    #[serde(deserialize_with = "required_nullable")]
    booth_name: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    booth_op: Option<String>,
    verified: bool,
    #[serde(deserialize_with = "required_nullable")]
    obstacles: Option<Vec<String>>,
    #[serde(deserialize_with = "required_nullable")]
    camp_radius: Option<i32>,
    #[serde(deserialize_with = "required_nullable")]
    chase_radius: Option<i32>,
    #[serde(deserialize_with = "required_nullable")]
    resources: Option<Vec<String>>,
    #[serde(deserialize_with = "required_nullable")]
    avoid_spots: Option<Vec<Tile>>,
    #[serde(deserialize_with = "required_nullable")]
    sweep: Option<Vec<Tile>>,
    #[serde(deserialize_with = "required_nullable")]
    bait_vendor: Option<BaitVendorFact>,
    #[serde(deserialize_with = "required_nullable")]
    notes: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    recommended_combat: Option<i32>,
    keys: Vec<CampKeyFact>,
}

#[derive(Deserialize)]
struct BaitVendorFact {
    keeper: String,
    stand: Tile,
    price: i32,
    item: String,
}

#[derive(Deserialize)]
struct WaterVendorFact {
    keeper: String,
    stand: Tile,
    item: String,
}

/// The camp object's own properties the generator reads from the upstream literal.
#[derive(Deserialize, Clone, Copy)]
enum CampKeyFact {
    Name,
    Spot,
    BankStand,
    BoothName,
    BoothOp,
    Verified,
    Obstacles,
    CampRadius,
    ChaseRadius,
    Resources,
    AvoidSpots,
    Sweep,
    BaitVendor,
    Notes,
    RecommendedCombat,
}

impl CampKeyFact {
    fn variant(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Spot => "Spot",
            Self::BankStand => "BankStand",
            Self::BoothName => "BoothName",
            Self::BoothOp => "BoothOp",
            Self::Verified => "Verified",
            Self::Obstacles => "Obstacles",
            other => other.trail_variant(),
        }
    }

    /// The camp properties after `Obstacles`; the generator emits every key
    /// in declaration order.
    fn trail_variant(self) -> &'static str {
        match self {
            Self::CampRadius => "CampRadius",
            Self::ChaseRadius => "ChaseRadius",
            Self::Resources => "Resources",
            Self::AvoidSpots => "AvoidSpots",
            Self::Sweep => "Sweep",
            Self::BaitVendor => "BaitVendor",
            Self::Notes => "Notes",
            Self::RecommendedCombat => "RecommendedCombat",
            // `variant` routes the leading properties here first; this arm
            // is unreachable by construction.
            Self::Name
            | Self::Spot
            | Self::BankStand
            | Self::BoothName
            | Self::BoothOp
            | Self::Verified
            | Self::Obstacles => unreachable!("variant routes these first"),
        }
    }
}

#[derive(Deserialize)]
struct FishingFact {
    methods: Vec<FishingMethodFact>,
    whirlpool_ids: Vec<i32>,
    shop_costs: Vec<(String, i32)>,
    gerrant_only: Vec<String>,
    gerrant: FishingVendorFact,
    harry: FishingVendorFact,
}

#[derive(Deserialize)]
struct FishingMethodFact {
    name: String,
    op: String,
    pair: String,
    gear: Vec<GearPieceFact>,
}

#[derive(Deserialize)]
struct GearPieceFact {
    name: String,
    min: i32,
    restock: i32,
}

#[derive(Deserialize)]
struct FishingVendorFact {
    keeper: String,
    stand: Tile,
    bank_stand: Tile,
}

#[derive(Deserialize)]
struct FishCookFact {
    surfaces: Vec<FishCookSurfaceFact>,
    plans: Vec<FishCookPlanFact>,
}

#[derive(Deserialize)]
struct FishCookSurfaceFact {
    approach_first: bool,
    #[serde(deserialize_with = "required_nullable")]
    approach: Option<Tile>,
    stand: Tile,
    #[serde(deserialize_with = "required_nullable")]
    loc: Option<Tile>,
    loc_name: String,
    kind: FishKindFact,
    #[serde(deserialize_with = "required_nullable")]
    label: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    notes: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum FishKindFact {
    Range,
    Fire,
    Fireplace,
}

#[derive(Deserialize)]
struct FishCookPlanFact {
    camp: String,
    #[serde(deserialize_with = "required_nullable")]
    pier: Option<usize>,
    #[serde(deserialize_with = "required_nullable")]
    bank: Option<usize>,
}

#[derive(Deserialize)]
struct QuestJunkFact {
    id: i32,
    name: String,
    quest: String,
}

/// The generated Rust text of each gather module; every field is one `include!` body.
pub struct GatherCatalogRust {
    pub camps: String,
    pub fishing: String,
    pub cook: String,
    pub quest_junk: String,
}

fn write_option<T>(output: &mut String, value: Option<T>, emit: impl FnOnce(&mut String, T)) {
    match value {
        Some(value) => {
            output.push_str("Some(");
            emit(output, value);
            output.push(')');
        }
        None => output.push_str("None"),
    }
}

fn write_slice<T>(output: &mut String, values: &[T], emit: impl Fn(&mut String, &T)) {
    output.push_str("&[");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            output.push_str(", ");
        }
        emit(output, value);
    }
    output.push(']');
}

fn write_number(output: &mut String, value: impl std::fmt::Display) {
    write!(output, "{value}").expect("formatting into String cannot fail");
}

fn write_camp_table(output: &mut String, constant: &str, camps: &[GatherCampFact]) {
    writeln!(output, "pub const {constant}: &[GatherCamp] = &[")
        .expect("formatting into String cannot fail");
    for camp in camps {
        write_camp_row(output, camp);
    }
    output.push_str("];\n");
}

/// One `GatherCamp` row: identity tiles, optional booth and radii, the
/// resource and sweep lists, the bait vendor, and the camp's own key
/// properties.
fn write_camp_row(output: &mut String, camp: &GatherCampFact) {
    output.push_str("    GatherCamp { name: ");
    write_string(output, &camp.name);
    output.push_str(", spot: ");
    write_tile(output, &camp.spot);
    output.push_str(", bank_stand: ");
    write_tile(output, &camp.bank_stand);
    write_camp_booth(output, camp);
    write!(output, ", verified: {}, obstacles: ", camp.verified)
        .expect("formatting into String cannot fail");
    write_option(output, camp.obstacles.as_deref(), write_string_list);
    write_camp_radii(output, camp);
    write_camp_lists(output, camp);
    output.push_str(", bait_vendor: ");
    write_option(output, camp.bait_vendor.as_ref(), write_bait_vendor);
    output.push_str(", notes: ");
    write_option(output, camp.notes.as_deref(), write_string);
    output.push_str(", recommended_combat: ");
    write_option(output, camp.recommended_combat, write_number);
    output.push_str(", keys: ");
    write_slice(output, &camp.keys, write_camp_key);
    output.push_str(" },\n");
}

/// The optional booth name and op, as one pair.
fn write_camp_booth(output: &mut String, camp: &GatherCampFact) {
    output.push_str(", booth_name: ");
    write_option(output, camp.booth_name.as_deref(), write_string);
    output.push_str(", booth_op: ");
    write_option(output, camp.booth_op.as_deref(), write_string);
}

/// The optional camp and chase radii, as one pair.
fn write_camp_radii(output: &mut String, camp: &GatherCampFact) {
    output.push_str(", camp_radius: ");
    write_option(output, camp.camp_radius, write_number);
    output.push_str(", chase_radius: ");
    write_option(output, camp.chase_radius, write_number);
}

/// The optional resource list and the avoid and sweep spot lists, as one
/// group.
fn write_camp_lists(output: &mut String, camp: &GatherCampFact) {
    output.push_str(", resources: ");
    write_option(output, camp.resources.as_deref(), write_string_list);
    output.push_str(", avoid_spots: ");
    write_option(output, camp.avoid_spots.as_deref(), write_tile_list);
    output.push_str(", sweep: ");
    write_option(output, camp.sweep.as_deref(), write_tile_list);
}

/// A `&[String]` list literal; the element closure coerces `&String` to
/// `&str` the way the generated text always spelled it.
fn write_string_list(output: &mut String, values: &[String]) {
    write_slice(output, values, |output, value| write_string(output, value));
}

/// A `&[Tile]` list literal.
fn write_tile_list(output: &mut String, values: &[Tile]) {
    write_slice(output, values, write_tile);
}

/// One `BaitVendor` row: keeper, stand, price and the baited item.
fn write_bait_vendor(output: &mut String, vendor: &BaitVendorFact) {
    output.push_str("BaitVendor { keeper: ");
    write_string(output, &vendor.keeper);
    output.push_str(", stand: ");
    write_tile(output, &vendor.stand);
    write!(output, ", price: {}, item: ", vendor.price)
        .expect("formatting into String cannot fail");
    write_string(output, &vendor.item);
    output.push_str(" }");
}

/// One `CampKey::` property reference.
fn write_camp_key(output: &mut String, key: &CampKeyFact) {
    output.push_str("CampKey::");
    output.push_str(key.variant());
}

fn write_fishing_vendor(output: &mut String, vendor: &FishingVendorFact) {
    output.push_str("FishingVendor { keeper: ");
    write_string(output, &vendor.keeper);
    output.push_str(", stand: ");
    write_tile(output, &vendor.stand);
    output.push_str(", bank_stand: ");
    write_tile(output, &vendor.bank_stand);
    output.push_str(" }");
}

pub fn gather_catalog_rust(json: &str) -> Result<GatherCatalogRust, String> {
    let catalog: GatherCatalog = parse_catalog(json, GATHER_CATALOG_NAME)?;
    check_schema(GATHER_CATALOG_NAME, catalog.schema)?;
    let facts = catalog.facts;

    let mut camps = String::new();
    write_camp_table(&mut camps, "WOODCUTTING_CAMPS", &facts.woodcutting_camps);
    write_camp_table(&mut camps, "MINING_CAMPS", &facts.mining_camps);
    write_camp_table(&mut camps, "FISHING_CAMPS", &facts.fishing_camps);
    write_shilo_vendor(&mut camps, &facts.shilo_water_vendor);

    let mut fishing = String::new();
    write_fishing_tables(&mut fishing, &facts.fishing);

    let mut cook = String::new();
    write_fish_cook_tables(&mut cook, &facts.cook);

    let mut quest_junk = String::new();
    write_quest_junk(&mut quest_junk, &facts.quest_junk);

    Ok(GatherCatalogRust {
        camps,
        fishing,
        cook,
        quest_junk,
    })
}

/// The root-wide water vendor row that follows the three camp tables.
fn write_shilo_vendor(output: &mut String, vendor: &WaterVendorFact) {
    output.push_str("pub const SHILO_WATER_VENDOR: WaterVendor = WaterVendor { keeper: ");
    write_string(output, &vendor.keeper);
    output.push_str(", stand: ");
    write_tile(output, &vendor.stand);
    output.push_str(", item: ");
    write_string(output, &vendor.item);
    output.push_str(" };\n");
}

/// The whirlpool ids, fishing methods, shop costs and the two named
/// vendors, in the order the generated file spells them.
fn write_fishing_tables(output: &mut String, facts: &FishingFact) {
    output.push_str("pub const WHIRLPOOL_IDS: &[i32] = ");
    write_slice(output, &facts.whirlpool_ids, |out, id| {
        write_number(out, id);
    });
    output.push_str(";\npub const FISHING_METHODS: &[FishingMethod] = &[\n");
    for method in &facts.methods {
        write_fishing_method(output, method);
    }
    output.push_str("];\npub const FISHING_SHOP_COSTS: &[(&str, i32)] = ");
    write_slice(output, &facts.shop_costs, |out, (name, cost)| {
        out.push('(');
        write_string(out, name);
        write!(out, ", {cost})").expect("formatting into String cannot fail");
    });
    output.push_str(";\npub const GERRANT_ONLY_FISHING: &[&str] = ");
    write_slice(output, &facts.gerrant_only, |out, name| {
        write_string(out, name);
    });
    output.push_str(";\npub const GERRANT_VENDOR: FishingVendor = ");
    write_fishing_vendor(output, &facts.gerrant);
    output.push_str(";\npub const HARRY_VENDOR: FishingVendor = ");
    write_fishing_vendor(output, &facts.harry);
    output.push_str(";\n");
}

/// One `FishingMethod` row with its gear pieces.
fn write_fishing_method(output: &mut String, method: &FishingMethodFact) {
    output.push_str("    FishingMethod { name: ");
    write_string(output, &method.name);
    output.push_str(", op: ");
    write_string(output, &method.op);
    output.push_str(", pair: ");
    write_string(output, &method.pair);
    output.push_str(", gear: ");
    write_slice(output, &method.gear, write_gear_piece);
    output.push_str(" },\n");
}

/// One `GearPiece` row: name, minimum level and restock count.
fn write_gear_piece(output: &mut String, piece: &GearPieceFact) {
    output.push_str("GearPiece { name: ");
    write_string(output, &piece.name);
    write!(
        output,
        ", min: {}, restock: {} }}",
        piece.min, piece.restock
    )
    .expect("formatting into String cannot fail");
}

/// The fish-camp cook surfaces and plans, in the order the generated file
/// spells them.
fn write_fish_cook_tables(output: &mut String, facts: &FishCookFact) {
    output.push_str("pub const FISH_CAMP_COOK_SURFACES: &[FishCookSurface] = &[\n");
    for surface in &facts.surfaces {
        write_fish_cook_surface(output, surface);
    }
    output.push_str("];\npub const FISH_CAMP_COOK_PLANS: &[FishCampCookPlan] = &[\n");
    for plan in &facts.plans {
        write_fish_cook_plan(output, plan);
    }
    output.push_str("];\n");
}

/// One `FishCookSurface` row: the approach flag and tiles, the kind and
/// its optional label and notes.
fn write_fish_cook_surface(output: &mut String, surface: &FishCookSurfaceFact) {
    write!(
        output,
        "    FishCookSurface {{ approach_first: {}, approach: ",
        surface.approach_first
    )
    .expect("formatting into String cannot fail");
    write_option(output, surface.approach.as_ref(), write_tile);
    output.push_str(", stand: ");
    write_tile(output, &surface.stand);
    output.push_str(", loc: ");
    write_option(output, surface.loc.as_ref(), write_tile);
    output.push_str(", loc_name: ");
    write_string(output, &surface.loc_name);
    output.push_str(", kind: FishCookKind::");
    output.push_str(fish_cook_kind(&surface.kind));
    output.push_str(", label: ");
    write_option(output, surface.label.as_deref(), write_string);
    output.push_str(", notes: ");
    write_option(output, surface.notes.as_deref(), write_string);
    output.push_str(" },\n");
}

/// The generated `FishCookKind` variant name for a surface's kind.
fn fish_cook_kind(kind: &FishKindFact) -> &'static str {
    match kind {
        FishKindFact::Range => "Range",
        FishKindFact::Fire => "Fire",
        FishKindFact::Fireplace => "Fireplace",
    }
}

/// One `FishCampCookPlan` row: the camp and its optional pier and bank.
fn write_fish_cook_plan(output: &mut String, plan: &FishCookPlanFact) {
    output.push_str("    FishCampCookPlan { camp: ");
    write_string(output, &plan.camp);
    output.push_str(", pier: ");
    write_option(output, plan.pier, write_number);
    output.push_str(", bank: ");
    write_option(output, plan.bank, write_number);
    output.push_str(" },\n");
}

/// The quest-junk table: one row per junk id with its name and quest.
fn write_quest_junk(output: &mut String, rows: &[QuestJunkFact]) {
    output.push_str("pub const QUEST_JUNK: &[QuestJunkEntry] = &[\n");
    for row in rows {
        write!(output, "    QuestJunkEntry {{ id: {}, name: ", row.id)
            .expect("formatting into String cannot fail");
        write_string(output, &row.name);
        output.push_str(", quest: ");
        write_string(output, &row.quest);
        output.push_str(" },\n");
    }
    output.push_str("];\n");
}
