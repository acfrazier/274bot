use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;
use std::fmt::Write as _;

const BANK_CATALOG_NAME: &str = "bank-catalog.json";
const COOK_CATALOG_NAME: &str = "cook-catalog.json";
const GATHER_CATALOG_NAME: &str = "gather-catalog.json";

const BANK_CATALOG_SCHEMA: i32 = 1;
const COOK_CATALOG_SCHEMA: i32 = 2;
const GATHER_CATALOG_SCHEMA: i32 = 2;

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
}

#[derive(Deserialize)]
struct GatherCatalog {
    schema: i32,
    facts: GatherFacts,
}

#[derive(Deserialize)]
struct FishingVendorFact {
    keeper: String,
    stand: Tile,
    bank_stand: Tile,
}

#[derive(Deserialize)]
struct GatherFacts {
    fishing_shop_costs: BTreeMap<String, i32>,
    gerrant_only_fishing: Vec<String>,
    whirlpool_ids: Vec<i32>,
    gerrant: FishingVendorFact,
    harry: FishingVendorFact,
}

fn parse_catalog<T: DeserializeOwned>(json: &str, catalog_name: &str) -> Result<T, String> {
    serde_json::from_str(json).map_err(|error| format!("{catalog_name}: {error}"))
}

fn check_schema(catalog_name: &str, schema: i32, expected: i32) -> Result<(), String> {
    if schema == expected {
        Ok(())
    } else {
        Err(format!(
            "{catalog_name}: unsupported schema {schema}; expected {expected}"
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

pub fn bank_catalog_rust(json: &str) -> Result<String, String> {
    let catalog: BankCatalog = parse_catalog(json, BANK_CATALOG_NAME)?;
    check_schema(BANK_CATALOG_NAME, catalog.schema, BANK_CATALOG_SCHEMA)?;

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
    check_schema(COOK_CATALOG_NAME, catalog.schema, COOK_CATALOG_SCHEMA)?;

    let mut output = String::new();
    write_cook_constants(&mut output, &catalog.facts);
    Ok(output)
}

/// The two derived i32 constants and the default-obstacle list.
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
}

/// One generated vendor constant: keeper, stand and bank stand, spelled like
/// the `fishing_gear` `FishingVendor` row they build.
fn write_vendor_constant(output: &mut String, const_name: &str, vendor: &FishingVendorFact) {
    output.push_str("pub const ");
    output.push_str(const_name);
    output.push_str(": FishingVendor = FishingVendor {\n    keeper: ");
    write_string(output, &vendor.keeper);
    output.push_str(",\n    stand: ");
    write_tile(output, &vendor.stand);
    output.push_str(",\n    bank_stand: ");
    write_tile(output, &vendor.bank_stand);
    output.push_str(",\n};\n");
}

/// The fishing facts of the gather catalog: the whirlpool ids, the shop
/// cost table, the Gerrant-only item list and the two gear vendors, in the
/// order the generated file spells them. The shop-cost keys are the display-
/// case item names the catalog carries (`shop_cost` compares case-
/// insensitively); the Gerrant-only entries are lowercase in the catalog.
pub fn gather_catalog_rust(json: &str) -> Result<String, String> {
    let catalog: GatherCatalog = parse_catalog(json, GATHER_CATALOG_NAME)?;
    check_schema(GATHER_CATALOG_NAME, catalog.schema, GATHER_CATALOG_SCHEMA)?;
    let facts = catalog.facts;

    let mut output = String::new();
    output.push_str("pub const WHIRLPOOL_IDS: &[i32] = ");
    write_slice(&mut output, &facts.whirlpool_ids, |out, id| {
        write_number(out, id);
    });
    output.push_str(";\npub const FISHING_SHOP_COSTS: &[(&str, i32)] = ");
    let shop_costs: Vec<(&String, &i32)> = facts.fishing_shop_costs.iter().collect();
    write_slice(&mut output, &shop_costs, |out, (name, cost)| {
        out.push('(');
        write_string(out, name);
        write!(out, ", {cost})").expect("formatting into String cannot fail");
    });
    output.push_str(";\npub const GERRANT_ONLY_FISHING: &[&str] = ");
    write_slice(&mut output, &facts.gerrant_only_fishing, |out, name| {
        write_string(out, name);
    });
    output.push_str(";\n");
    write_vendor_constant(&mut output, "GERRANT_VENDOR", &facts.gerrant);
    write_vendor_constant(&mut output, "HARRY_VENDOR", &facts.harry);
    Ok(output)
}
