//! The native-row witness rule and promotion counts of ADR 0023 items 31–32.
//! The declarations own the row set. The ledger owns the inspected associations,
//! not a second row inventory. Source citations accompany those associations.
//!
//! Accepted limits: dead code calling host methods inside a binding helper would
//! satisfy syntax inspection; diff review covers deliberate obfuscation.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use script_luau::Kind;
use syn::visit::Visit;

const ROWS: &str = include_str!("native_rows/rows.txt");

const RS2B0T_WITNESSES: &[(&str, &str, &str, &str)] = &[
    (
        "CastNpc",
        "Game.castOnNpc",
        "crates/script-js/src/shim/game.js",
        "castOnNpc",
    ),
    (
        "Shop",
        "Shop.buyById",
        "crates/script-js/src/shim/shop.js",
        "buyById",
    ),
];
const NO_LIVE_CELL_ROWS: &[&str] = &["Acquire", "CastNpc"];

const PROMOTION_OPS: &[&str] = &[
    "close",
    "deposit",
    "held",
    "inspect-route",
    "open-booth",
    "open-stand",
    "puzzle-move",
    "set-note-mode",
    "walk",
    "walk-near",
    "walk-nearest-bank",
    "withdraw",
    "withdraw-x",
];

struct Sources {
    seats: String,
    interact: String,
    game_shim: String,
    shop_shim: String,
    live_map: String,
    luau_bindings: String,
    luau_convert: String,
}

impl Sources {
    fn read() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |path: &str| {
            std::fs::read_to_string(root.join(path))
                .unwrap_or_else(|error| panic!("{path}: {error}"))
        };
        Self {
            seats: read("crates/script/src/native/seat_rows.rs"),
            interact: read("crates/script/src/interact.rs"),
            game_shim: read("crates/script-js/src/shim/game.js"),
            shop_shim: read("crates/script-js/src/shim/shop.js"),
            live_map: read("tools/live-map/map.toml"),
            luau_bindings: {
                let mut source = read("crates/script-luau/src/bindings/mod.rs");
                source.push('\n');
                source.push_str(&strip_module_docs(&read(
                    "crates/script-luau/src/bindings/session.rs",
                )));
                source.push('\n');
                source.push_str(&strip_module_docs(&read(
                    "crates/script-luau/src/bindings/world.rs",
                )));
                source.push('\n');
                source.push_str(&strip_module_docs(&read(
                    "crates/script-luau/src/bindings/team.rs",
                )));
                source
            },
            luau_convert: read_convert_dir(&root),
        }
    }
}

fn read_convert_dir(root: &Path) -> String {
    let dir = root.join("crates/script-luau/src/bindings/convert");
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|error| panic!("{}: {error}", dir.display()))
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .filter(|path| path.file_stem().is_some_and(|stem| stem != "mod"))
        .collect();
    paths.sort();
    let mut source = String::new();
    for path in paths {
        source.push_str(
            &std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display())),
        );
        source.push('\n');
    }
    source
}

/// Drops `//!` module doc lines so several binding files can be concatenated
/// into one `syn::parse_file` input; inner doc comments are only valid at the
/// very top of a file, and the binding bodies are what the witness checks read.
fn strip_module_docs(source: &str) -> String {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//!"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The seat families that need a ledger row. The one family without a row is
/// `Neural` (`api.combat.neural`, `neural-combat`), named here on purpose: it is
/// host-owned, covered by the host-play `script_neural` tests, and its Luau row
/// is T6-open in `thinness.rs`. Any other feature-gated `SeatStartArgs` variant
/// needs a row and fails closed (ADR 0023 item 31).
fn seat_rows(source: &str) -> Result<BTreeSet<String>, String> {
    let file = syn::parse_file(source).map_err(|error| format!("seat_rows.rs: {error}"))?;
    let mut declarations = file.items.iter().filter_map(|item| match item {
        syn::Item::Enum(item) if item.ident == "SeatStartArgs" => Some(item),
        _ => None,
    });
    let declaration = declarations.next().ok_or("SeatStartArgs is missing")?;
    if declarations.next().is_some() {
        return Err("SeatStartArgs has multiple declarations".into());
    }
    let rows: BTreeSet<_> = declaration
        .variants
        .iter()
        .filter(|variant| variant.ident != "Empty")
        .filter(|variant| variant.ident != "Neural")
        .map(|variant| variant.ident.to_string())
        .collect();
    if rows.is_empty() {
        return Err("SeatStartArgs has no native rows".into());
    }
    Ok(rows)
}

fn interact_req_variants(source: &str) -> Result<BTreeMap<String, String>, String> {
    let file = syn::parse_file(source).map_err(|error| format!("interact.rs: {error}"))?;
    let mut enums = file.items.iter().filter_map(|item| match item {
        syn::Item::Enum(item) if item.ident == "InteractReq" => Some(item),
        _ => None,
    });
    let declaration = enums.next().ok_or("InteractReq is missing")?;
    if enums.next().is_some() {
        return Err("InteractReq has multiple declarations".into());
    }
    let mut ops = BTreeMap::new();
    for variant in &declaration.variants {
        for attr in &variant.attrs {
            if !attr.path().is_ident("serde") {
                continue;
            }
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("rename") {
                    let value = meta.value()?;
                    let lit: syn::LitStr = value.parse()?;
                    ops.insert(lit.value(), variant.ident.to_string());
                }
                Ok(())
            });
        }
    }
    Ok(ops)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LuauTarget {
    HostSeat(&'static str),
    Walk(String),
    Interact(String),
    Other,
}

fn convert_interact_variants(source: &str) -> Result<BTreeMap<String, BTreeSet<String>>, String> {
    struct VariantVisitor(BTreeSet<String>);
    impl<'ast> Visit<'ast> for VariantVisitor {
        fn visit_path(&mut self, path: &'ast syn::Path) {
            if path.segments.len() == 2 && path.segments[0].ident == "InteractReq" {
                self.0.insert(path.segments[1].ident.to_string());
            }
            syn::visit::visit_path(self, path);
        }
    }

    let file = syn::parse_file(source).map_err(|error| format!("convert.rs: {error}"))?;
    let mut result = BTreeMap::new();
    for item in &file.items {
        let syn::Item::Fn(func) = item else {
            continue;
        };
        let mut visitor = VariantVisitor(BTreeSet::new());
        visitor.visit_block(&func.block);
        if !visitor.0.is_empty() {
            result.insert(func.sig.ident.to_string(), visitor.0);
        }
    }
    Ok(result)
}

fn luau_targets(
    bindings_source: &str,
    convert_source: &str,
) -> Result<BTreeMap<String, LuauTarget>, String> {
    fn field<'a>(binding: &'a syn::ExprStruct, name: &str) -> Result<&'a syn::Expr, String> {
        binding
            .fields
            .iter()
            .find_map(|field| match &field.member {
                syn::Member::Named(ident) if ident == name => Some(&field.expr),
                _ => None,
            })
            .ok_or_else(|| format!("Luau binding has no {name} field"))
    }

    struct HostCallVisitor {
        method: Option<String>,
        convert_fn: Option<String>,
        walk_shape: Option<String>,
    }
    impl<'ast> Visit<'ast> for HostCallVisitor {
        fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
            if matches!(&*call.receiver, syn::Expr::Path(receiver) if receiver.path.is_ident("host"))
            {
                let name = call.method.to_string();
                if matches!(
                    name.as_str(),
                    "acquire"
                        | "bank"
                        | "combat"
                        | "gather"
                        | "quest_progress"
                        | "walk"
                        | "interact"
                ) {
                    self.method = Some(name);
                }
            }
            syn::visit::visit_expr_method_call(self, call);
        }

        fn visit_path(&mut self, path: &'ast syn::Path) {
            if path.segments.len() == 2 && path.segments[0].ident == "convert" {
                self.convert_fn = Some(path.segments[1].ident.to_string());
            } else if path.segments.len() == 2 && path.segments[0].ident == "WalkShape" {
                self.walk_shape = Some(path.segments[1].ident.to_string());
            }
            syn::visit::visit_path(self, path);
        }
    }

    let convert_map = convert_interact_variants(convert_source)?;
    let file =
        syn::parse_file(bindings_source).map_err(|error| format!("Luau bindings: {error}"))?;
    let mut tables = file.items.iter().filter_map(|item| match item {
        syn::Item::Static(item) if item.ident == "BINDINGS" => Some(item),
        _ => None,
    });
    let table = tables.next().ok_or("Luau BINDINGS is missing")?;
    if tables.next().is_some() {
        return Err("Luau BINDINGS has multiple declarations".into());
    }
    let syn::Expr::Reference(reference) = &*table.expr else {
        return Err("Luau BINDINGS is not an array reference".into());
    };
    let syn::Expr::Array(array) = &*reference.expr else {
        return Err("Luau BINDINGS is not an array".into());
    };
    let mut result = BTreeMap::new();
    for entry in &array.elems {
        let syn::Expr::Struct(binding) = entry else {
            return Err("unsupported Luau binding registration".into());
        };
        let syn::Expr::Lit(path) = field(binding, "path")? else {
            return Err("Luau binding path is not a string".into());
        };
        let syn::Lit::Str(path) = &path.lit else {
            return Err("Luau binding path is not a string".into());
        };
        let syn::Expr::Call(call) = field(binding, "call")? else {
            return Err("unsupported Luau binding call".into());
        };
        let syn::Expr::Path(kind) = &*call.func else {
            return Err("unsupported Luau binding call kind".into());
        };
        if kind.path.segments.len() != 2 || kind.path.segments[0].ident != "Call" {
            return Err("unsupported Luau binding call kind".into());
        }
        if kind.path.segments[1].ident == "Frame" || kind.path.segments[1].ident == "Output" {
            continue;
        }
        if kind.path.segments[1].ident != "Host" {
            return Err("unsupported Luau host binding call".into());
        }
        let Some(syn::Expr::Path(function)) = call.args.first() else {
            return Err("Luau binding call has no function".into());
        };
        let name = function
            .path
            .get_ident()
            .ok_or("unsupported Luau binding function")?;
        let body = file
            .items
            .iter()
            .find_map(|item| match item {
                syn::Item::Fn(item) if item.sig.ident == *name => Some(&item.block),
                _ => None,
            })
            .ok_or_else(|| format!("Luau binding function is missing: {name}"))?;
        let mut visitor = HostCallVisitor {
            method: None,
            convert_fn: None,
            walk_shape: None,
        };
        visitor.visit_block(body);
        let target = match visitor.method.as_deref() {
            Some("acquire") => LuauTarget::HostSeat("Acquire"),
            Some("bank") => LuauTarget::HostSeat("Bank"),
            Some("combat") => LuauTarget::HostSeat("Combat"),
            Some("gather") => LuauTarget::HostSeat("Gather"),
            Some("quest_progress") => LuauTarget::HostSeat("QuestProgress"),
            Some("walk") => match visitor.walk_shape.as_deref() {
                Some("Exact") => LuauTarget::Walk("Walk".into()),
                Some("Near") => LuauTarget::Walk("WalkNear".into()),
                _ => LuauTarget::Other,
            },
            Some("interact") => {
                if let Some(conv) = &visitor.convert_fn {
                    if let Some(variants) = convert_map.get(conv) {
                        if variants.len() == 1 {
                            LuauTarget::Interact(
                                variants.iter().next().expect("checked len").clone(),
                            )
                        } else {
                            LuauTarget::Other
                        }
                    } else {
                        LuauTarget::Other
                    }
                } else {
                    LuauTarget::Other
                }
            }
            _ => LuauTarget::Other,
        };
        result.insert(path.value(), target);
    }
    Ok(result)
}

fn live_cells(source: &str) -> Result<BTreeSet<String>, String> {
    let document: toml_edit::DocumentMut = source
        .parse()
        .map_err(|error| format!("invalid live-map TOML: {error}"))?;
    let covers = document["cover"]
        .as_array_of_tables()
        .ok_or("live map has no cover tables")?;
    let mut commands = BTreeMap::new();
    for cover in covers {
        let cells = cover["cells"]
            .as_array()
            .ok_or("live-map cover has no cells")?;
        for cell in cells {
            let spec = cell.as_str().ok_or("live-map cell is not text")?;
            let mut parts = spec.split('|');
            let id = parts.next().unwrap_or_default().trim();
            let command = parts.next().ok_or("live-map cell has no command")?.trim();
            if id.is_empty() || command.is_empty() {
                return Err("live-map cell has an empty id or command".into());
            }
            if let Some(previous) = commands.insert(id, command) {
                if previous != command {
                    return Err(format!("conflicting live-map commands: {id}"));
                }
            }
        }
    }
    Ok(commands
        .into_iter()
        .filter(|(_, command)| command.split_whitespace().next() == Some("LIVE=1"))
        .map(|(id, _)| id.to_owned())
        .collect())
}

fn ledger(source: &str) -> Result<BTreeMap<&str, [&str; 4]>, String> {
    let mut rows = BTreeMap::new();
    for (number, line) in source.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<_> = line.split_whitespace().collect();
        let [row, compat, compat_cell, luau, luau_cell] = fields.as_slice() else {
            return Err(format!("rows.txt:{}: expected five fields", number + 1));
        };
        if rows
            .insert(*row, [*compat, *compat_cell, *luau, *luau_cell])
            .is_some()
        {
            return Err(format!("duplicate ledger row: {row}"));
        }
    }
    Ok(rows)
}

fn check(sources: &Sources, text: &str) -> Result<(usize, usize), String> {
    let op_variants = interact_req_variants(&sources.interact)?;
    let mut expected = seat_rows(&sources.seats)?;
    for &op in PROMOTION_OPS {
        if !op_variants.contains_key(op) {
            return Err(format!("unknown promotion InteractReq op: {op}"));
        }
        if !expected.insert(op.to_owned()) {
            return Err(format!("seat and op row names collide: {op}"));
        }
    }
    for &(row, _, _, _) in RS2B0T_WITNESSES {
        expected.insert(row.to_owned());
    }
    let rows = ledger(text)?;
    for row in &expected {
        if !rows.contains_key(row.as_str()) {
            return Err(format!("missing ledger row: {row}"));
        }
    }
    for row in rows.keys() {
        if !expected.contains(*row) {
            return Err(format!("unknown ledger row: {row}"));
        }
    }
    let cells = live_cells(&sources.live_map)?;
    let targets = luau_targets(&sources.luau_bindings, &sources.luau_convert)?;
    let bindings: BTreeMap<_, _> = script_luau::api_members()
        .filter(|member| matches!(member.kind, Kind::Request | Kind::Await))
        .map(|member| (member.path, member))
        .collect();
    let mut without_cells = BTreeSet::new();
    let mut promotion = 0;
    let mut luau_covered = 0;
    for (row, [compat, compat_cell, luau, luau_cell]) in rows {
        if compat != "-" {
            let Some(member) = compat.strip_prefix("rs2b0t:") else {
                return Err(format!("unsupported compat witness: {row} {compat}"));
            };
            let Some((_, _, file, token)) = RS2B0T_WITNESSES
                .iter()
                .find(|(w_row, w_member, _, _)| *w_row == row && *w_member == member)
            else {
                return Err(format!("rs2b0t witness is not allowed: {row} {compat}"));
            };
            let shim = match *file {
                "crates/script-js/src/shim/game.js" => &sources.game_shim,
                "crates/script-js/src/shim/shop.js" => &sources.shop_shim,
                _ => return Err(format!("unknown shim witness file: {file}")),
            };
            if !shim.contains(token) {
                return Err(format!("missing compat shim symbol: {file} -> {token}"));
            }
        }
        if luau != "-" {
            if !bindings.contains_key(luau) {
                return Err(format!("not a Request/Await Luau binding: {row} {luau}"));
            }
            let target = targets
                .get(luau)
                .ok_or_else(|| format!("Luau binding has no host call target: {row} {luau}"))?;
            let same_row = if let Some(expected_variant) = op_variants.get(row) {
                matches!(target, LuauTarget::Walk(v) | LuauTarget::Interact(v) if v == expected_variant)
            } else {
                matches!(target, LuauTarget::HostSeat(seat) if *seat == row)
            };
            if !same_row {
                return Err(format!("mismatched Luau row witness: {row} {luau}"));
            }
        }
        for (witness, cell) in [(compat, compat_cell), (luau, luau_cell)] {
            if cell != "-" && (witness == "-" || !cells.contains(cell)) {
                return Err(format!("orphan or non-live cell: {row} {cell}"));
            }
        }
        let compat_pair = compat != "-" && compat_cell != "-";
        let luau_pair = luau != "-" && luau_cell != "-";
        if !compat_pair && !luau_pair {
            if !NO_LIVE_CELL_ROWS.contains(&row) || (compat == "-" && luau == "-") {
                return Err(format!("no complete witness/live-cell pair: {row}"));
            }
            without_cells.insert(row);
        }
        if !compat.starts_with("rs2b0t:") {
            promotion += 1;
            luau_covered += usize::from(luau_pair);
        }
    }
    let exceptions: BTreeSet<_> = NO_LIVE_CELL_ROWS.iter().copied().collect();
    if without_cells != exceptions {
        return Err(format!(
            "stale no-live-cell exceptions: {exceptions:?}; actual: {without_cells:?}"
        ));
    }
    Ok((promotion, luau_covered))
}

#[test]
fn native_rows_have_script_surface_witnesses() {
    let (promotion, luau) = check(&Sources::read(), ROWS).unwrap_or_else(|error| panic!("{error}"));
    println!("promotion rows: {promotion}; with a Luau binding and a Luau live cell: {luau}");
}

fn replace_once(text: &str, before: &str, after: &str) -> String {
    assert_eq!(
        text.matches(before).count(),
        1,
        "fixture must alter one input"
    );
    text.replacen(before, after, 1)
}

fn refused(sources: &Sources, rows: &str, expected: &str) {
    let error = check(sources, rows).expect_err("negative fixture must be refused");
    assert!(
        error.contains(expected),
        "expected {expected:?}, got {error:?}"
    );
}

#[test]
fn a_new_seat_without_a_ledger_line_is_refused() {
    let mut sources = Sources::read();
    sources.seats = replace_once(
        &sources.seats,
        "pub enum SeatStartArgs {",
        "pub enum SeatStartArgs { FixtureSeat,",
    );
    refused(&sources, ROWS, "missing ledger row: FixtureSeat");
}

#[test]
fn a_witness_without_a_live_cell_is_refused() {
    let rows = replace_once(
        ROWS,
        "Gather - - gather.run host.luau-gather-session",
        "Gather - - gather.run -",
    );
    refused(
        &Sources::read(),
        &rows,
        "no complete witness/live-cell pair: Gather",
    );
}

#[test]
fn a_third_rs2b0t_row_is_refused() {
    let rows = replace_once(ROWS, "Gather - -", "Gather rs2b0t:Game.castOnNpc -");
    refused(
        &Sources::read(),
        &rows,
        "rs2b0t witness is not allowed: Gather",
    );
}

#[test]
fn invalid_ledger_evidence_is_refused() {
    let sources = Sources::read();
    let cases = [
        (
            format!("{ROWS}\nFixture - - - -\n"),
            "unknown ledger row: Fixture",
        ),
        (
            format!("{ROWS}\nGather - - - -\n"),
            "duplicate ledger row: Gather",
        ),
        (
            replace_once(
                ROWS,
                "bank.openNearest host.luau-bank-interact",
                "status.tick host.luau-bank-interact",
            ),
            "not a Request/Await Luau binding",
        ),
        (
            replace_once(
                ROWS,
                "bank.openNearest host.luau-bank-interact",
                "bank.noSuchBinding host.luau-bank-interact",
            ),
            "not a Request/Await Luau binding",
        ),
        (
            replace_once(
                ROWS,
                "bank.openNearest host.luau-bank-interact",
                "- host.luau-bank-interact",
            ),
            "orphan or non-live cell",
        ),
        (
            replace_once(
                ROWS,
                "bank.openNearest host.luau-bank-interact",
                "bank.openNearest missing-cell",
            ),
            "orphan or non-live cell",
        ),
        (
            replace_once(
                ROWS,
                "bank.openNearest host.luau-bank-interact",
                "bank.openNearest script.load-headless",
            ),
            "orphan or non-live cell",
        ),
    ];
    for (rows, expected) in cases {
        refused(&sources, &rows, expected);
    }
    let mut sources = sources;
    sources
        .live_map
        .push_str("\n[[cover]]\nglobs = []\ncells = ['host.luau-walk|not-live']\n");
    refused(&sources, ROWS, "conflicting live-map commands");
}

#[test]
fn witness_identity_b2_refuses_a_bank_binding_for_the_close_op() {
    let rows = replace_once(
        ROWS,
        "close - - bank.closeNow host.luau-bank-ops",
        "close - - bank.close host.luau-bank-interact",
    );
    refused(
        &Sources::read(),
        &rows,
        "mismatched Luau row witness: close bank.close",
    );
}

#[test]
fn witness_identity_b3_refuses_walk_to_for_walk_near() {
    let rows = replace_once(
        ROWS,
        "walk.near host.luau-walk-route",
        "walk.to host.luau-walk",
    );
    refused(
        &Sources::read(),
        &rows,
        "mismatched Luau row witness: walk-near walk.to",
    );
}

#[test]
fn witness_identity_b4_refuses_a_setting_read_for_combat() {
    let rows = replace_once(
        ROWS,
        "Combat - - combat.fight host.luau-combat-session",
        "Combat - - settings.str host.luau-walk",
    );
    refused(
        &Sources::read(),
        &rows,
        "mismatched Luau row witness: Combat settings.str",
    );
}

#[test]
fn witness_identity_b5_refuses_a_bank_binding_for_gather() {
    let rows = replace_once(
        ROWS,
        "Gather - - gather.run host.luau-gather-session",
        "Gather - - bank.openNearest host.luau-bank-interact",
    );
    refused(
        &Sources::read(),
        &rows,
        "mismatched Luau row witness: Gather bank.openNearest",
    );
}

#[test]
fn witness_identity_refuses_a_bank_binding_without_the_bank_host_call() {
    let mut sources = Sources::read();
    sources.luau_bindings = replace_once(
        &sources.luau_bindings,
        "host.bank(convert::bank_request(\n        BankSeatOperation::OpenNearestWorld",
        "host.interact(convert::bank_request(\n        BankSeatOperation::OpenNearestWorld",
    );
    sources
        .luau_bindings
        .push_str("\n// host.bank(convert::bank_request(BankSeatOperation::OpenNearestWorld))\n");
    refused(
        &sources,
        ROWS,
        "mismatched Luau row witness: Bank bank.openNearest",
    );
}

#[test]
fn witness_identity_refuses_a_close_binding_returning_a_different_variant() {
    let mut sources = Sources::read();
    sources.luau_convert = replace_once(
        &sources.luau_convert,
        "InteractReq::Close",
        "InteractReq::CloseModal",
    );
    refused(
        &sources,
        ROWS,
        "mismatched Luau row witness: close bank.closeNow",
    );
}
