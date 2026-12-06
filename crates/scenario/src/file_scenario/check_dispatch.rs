//! The check parser: one predicate name plus its named arguments become a
//! [`FileCheck`], and the matched-serial dispatch of an already-parsed check.

use std::collections::BTreeMap;

use api::game_data::SelectedGameData;
use api::snapshot::GameSnapshot;
use serde_json::{Map, Value};

use crate::file_journal::CheckContext;
use crate::named_predicates::{BankExactParams, StandingBankClosedParams};
use crate::{NamedPredicateGate, NamedPredicateParams, PredicateAuthority};

use super::args::{
    amount_field_or_flat, constraint, coordinates, empty, handle, object, optional_int, skill,
    take_int, take_string,
};
use super::check::FileCheck;
use super::container::{Amount, Container, Exactness, Item};
use super::journal_check::{
    count_check, order_check, received_check, silent_check, var_check, CountQuery, JournalRead,
    Selection, SilentQuery,
};
use super::matcher_parse::{
    parse_count_end, parse_inventory_matcher, parse_message_matcher, parse_record_matcher,
    parse_silent_message_filter, parse_stat_matcher, parse_var_matcher,
};
use super::root_domain::{dialogue_check, hint_check};

impl FileCheck {
    pub fn parse(name: &str, mut args: Map<String, Value>) -> Result<Self, String> {
        if !super::check::FILE_CHECK_SIGNATURES
            .iter()
            .any(|signature| signature.name == name)
        {
            return Err(format!(
                "scenario predicate {name:?}: unavailable or forbidden for a File run"
            ));
        }
        type Parser = fn(&str, &mut Map<String, Value>) -> Result<Option<FileCheck>, String>;
        let parsers: [Parser; 9] = [
            super::check_native::parse_native_a,
            super::check_native::parse_native_b,
            super::check_native::parse_world,
            super::check_snapshot_presence::parse_snapshot,
            super::check_snapshot_progress::parse_snapshot_b,
            parse_domain_a,
            parse_domain_b,
            parse_domain_c,
            super::check_rejected::parse_rejected,
        ];
        let mut check = None;
        for parser in parsers {
            if let Some(parsed) = parser(name, &mut args)? {
                check = Some(parsed);
                break;
            }
        }
        let check = check.ok_or_else(|| {
            format!("scenario predicate {name:?}: unavailable or forbidden for a File run")
        })?;
        empty(&args)?;
        Ok(check)
    }

    pub fn check_matched(
        &self,
        snapshot: &GameSnapshot,
        selected: &SelectedGameData,
        journal: &crate::file_journal::FileJournal,
        session: u64,
        context: &CheckContext,
    ) -> Result<Option<Vec<u64>>, String> {
        match self {
            Self::All(rows) => check_all(rows, snapshot, selected, journal, session, context),
            Self::Received {
                after,
                exact,
                stats,
                inventories,
                messages,
                vars,
            } => received_check(
                *after,
                *exact,
                Selection {
                    stats,
                    inventories,
                    vars,
                },
                messages,
                JournalRead {
                    snapshot,
                    journal,
                    session,
                },
            ),
            Self::Silent {
                after,
                ticks,
                exact,
                stats,
                inventories,
                vars,
                messages,
                dialogue,
            } => silent_check(SilentQuery {
                after: *after,
                ticks: *ticks,
                exact: *exact,
                selection: Selection {
                    stats,
                    inventories,
                    vars,
                },
                messages: messages.as_ref(),
                dialogue: *dialogue,
                read: JournalRead {
                    snapshot,
                    journal,
                    session,
                },
            }),
            Self::Count {
                record,
                from,
                to,
                amount,
                exact,
            } => count_check(CountQuery {
                matcher: record,
                from: *from,
                to: to.as_ref(),
                amount,
                exact: *exact,
                read: JournalRead {
                    snapshot,
                    journal,
                    session,
                },
                context,
            }),
            Self::Order { first, then, gap } => {
                order_check(first, then, gap.as_ref(), journal, session, context)
            }
            Self::Var { id, value } => var_check(*id, value, journal, session),
            _ => self.check_simple(snapshot, selected, journal, session, context),
        }
    }

    fn check_simple(
        &self,
        snapshot: &GameSnapshot,
        selected: &SelectedGameData,
        journal: &crate::file_journal::FileJournal,
        session: u64,
        context: &CheckContext,
    ) -> Result<Option<Vec<u64>>, String> {
        match self {
            Self::Dialogue {
                open,
                root,
                continue_component,
                lines,
                options,
            } => Ok(dialogue_check(
                *open,
                *root,
                *continue_component,
                lines.as_deref(),
                options.as_deref(),
                snapshot,
            )
            .then(Vec::new)),
            Self::Hint {
                kind: _,
                x,
                z,
                level,
                radius,
            } => Ok(hint_check(*x, *z, *level, *radius, snapshot).then(Vec::new)),
            Self::Signal(name) => Ok(context.has_signal(name).then(Vec::new)),
            Self::Snapshot(proof) => Ok(super::snapshot_check::snapshot_proof_check(
                proof, snapshot, selected, journal, session,
            )?
            .then(Vec::new)),
            _ => Ok(self
                .check_snapshot(snapshot, selected, journal, session)?
                .then(Vec::new)),
        }
    }
}

fn check_all(
    rows: &[FileCheck],
    snapshot: &GameSnapshot,
    selected: &SelectedGameData,
    journal: &crate::file_journal::FileJournal,
    session: u64,
    context: &CheckContext,
) -> Result<Option<Vec<u64>>, String> {
    let mut serials = Vec::new();
    for row in rows {
        let Some(matched) = row.check_matched(snapshot, selected, journal, session, context)?
        else {
            return Ok(None);
        };
        serials.extend(matched);
    }
    serials.sort_unstable();
    serials.dedup();
    Ok(Some(serials))
}

fn bind_named(name: &str, params: NamedPredicateParams) -> Result<FileCheck, String> {
    NamedPredicateGate::bind(name, params, PredicateAuthority::Script)
        .map(FileCheck::Named)
        .map_err(|error| error.to_string())
}

fn parse_domain_a(name: &str, args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "action_sent" => Some(FileCheck::ActionSent(handle(args, "after")?)),
        "all" => Some(parse_all(args)?),
        "bank_closed" | "standing_bank_closed" | "bank_exact" => {
            Some(parse_named_gate(name, args)?)
        }
        "xp_since" => Some(FileCheck::XpSince {
            skill: skill(args)?,
            mark: handle(args, "since")?,
            amount: amount_field_or_flat(args)?,
        }),
        "item" | "item_at_most" | "bank_item" | "bank_item_at_most" => {
            Some(parse_item_alias(name, args)?)
        }
        "item_count" | "item_delta" => Some(parse_item_count_delta(name, args)?),
        "container_unchanged" => Some(FileCheck::ContainerUnchanged {
            container: Container::parse(args.remove("where").ok_or("missing where")?)?,
            since: handle(args, "since")?,
        }),
        "stat_value" => Some(parse_stat_value(args)?),
        _ => return Ok(None),
    };
    Ok(check)
}

fn parse_domain_b(name: &str, args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "received" => Some(parse_received(args)?),
        "silent" => Some(parse_silent(args)?),
        "count" => Some(FileCheck::Count {
            record: parse_record_matcher(args.remove("record").ok_or("missing record")?)?,
            from: handle(args, "from")?,
            to: args.remove("to").map(parse_count_end).transpose()?,
            amount: super::args::take_amount(args, "amount")?,
            exact: super::args::take_exactness(args)?,
        }),
        "order" => Some(FileCheck::Order {
            first: take_string(args, "first")?,
            then: take_string(args, "then")?,
            gap: args
                .remove("gap")
                .map(super::args::parse_amount_value)
                .transpose()?,
        }),
        _ => return Ok(None),
    };
    Ok(check)
}

fn parse_domain_c(name: &str, args: &mut Map<String, Value>) -> Result<Option<FileCheck>, String> {
    let check = match name {
        "var" => Some(FileCheck::Var {
            id: take_int(args, "id", 0, i32::MAX)?,
            value: constraint(args.remove("value").ok_or("missing value")?)?,
        }),
        "dialogue" => Some(parse_dialogue(args)?),
        "hint" => Some(parse_hint(args)?),
        "signal" => Some(FileCheck::Signal(take_string(args, "name")?)),
        _ => return Ok(None),
    };
    Ok(check)
}

fn parse_all(args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    let Value::Array(rows) = args.remove("of").ok_or("missing of")? else {
        return Err("all.of: expected list".into());
    };
    if rows.is_empty() {
        return Err("all.of: expected a nonempty list".into());
    }
    Ok(FileCheck::All(
        rows.into_iter()
            .map(FileCheck::from_literal)
            .collect::<Result<_, _>>()?,
    ))
}

fn parse_named_gate(name: &str, args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    match name {
        "bank_closed" => bind_named(name, NamedPredicateParams::None),
        "standing_bank_closed" => {
            let mut stand = object(args.remove("stand").ok_or("missing stand")?, "stand")?;
            let (x, z, level) = coordinates(&mut stand)?;
            empty(&stand)?;
            bind_named(
                name,
                NamedPredicateParams::StandingBankClosed(StandingBankClosedParams {
                    stand: api::snapshot::WorldTile { x, z, level },
                }),
            )
        }
        _ => {
            let items = match args.remove("expected").ok_or("missing expected")? {
                Value::Array(items) => items,
                Value::Object(items) if items.is_empty() => Vec::new(),
                _ => return Err("bank_exact.expected: expected a list of item totals".into()),
            };
            let mut expected = BTreeMap::new();
            for item in items {
                let mut item = object(item, "bank_exact.expected")?;
                let id = take_int(&mut item, "id", 0, i32::MAX)?;
                let count = take_int(&mut item, "count", 1, i32::MAX)?;
                empty(&item)?;
                if expected.insert(id, count).is_some() {
                    return Err(format!("bank_exact.expected: duplicate item {id}"));
                }
            }
            bind_named(
                name,
                NamedPredicateParams::BankExact(BankExactParams { expected }),
            )
        }
    }
}

fn parse_stat_value(args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    let skill = skill(args)?;
    let base = args.remove("base").map(constraint).transpose()?;
    let effective = args.remove("effective").map(constraint).transpose()?;
    let xp = args.remove("xp").map(constraint).transpose()?;
    if base.is_none() && effective.is_none() && xp.is_none() {
        return Err("stat_value: no constraint".into());
    }
    Ok(FileCheck::Stat {
        skill,
        base,
        effective,
        xp,
    })
}

fn parse_item_alias(name: &str, args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    let count = i64::from(take_int(args, "count", 0, i32::MAX)?);
    Ok(FileCheck::Item {
        item: Item::Alias(take_string(args, "name")?),
        container: if name.starts_with("bank_") {
            Container::Bank
        } else {
            Container::Inventory
        },
        since: None,
        amount: if name.ends_with("_at_most") {
            Amount { min: 0, max: count }
        } else {
            Amount {
                min: count,
                max: i64::MAX,
            }
        },
    })
}

fn parse_item_count_delta(name: &str, args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    let item = args.remove("item").ok_or("missing item")?;
    let item = if let Value::String(alias) = item {
        Item::Alias(alias)
    } else {
        Item::Id(super::args::integer(&item, 0, i32::MAX, "item")?)
    };
    let container = Container::parse(
        args.remove("where")
            .unwrap_or_else(|| Value::from("inventory")),
    )?;
    let since = if name == "item_delta" {
        Some(handle(args, "since")?)
    } else {
        None
    };
    Ok(FileCheck::Item {
        item,
        container,
        since,
        amount: amount_field_or_flat(args)?,
    })
}

fn parse_received(args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    let after = handle(args, "after")?;
    let exact = super::args::optional_exactness(args)?.unwrap_or(Exactness::Value);
    let stats = super::args::take_matcher_list(args, "stats", parse_stat_matcher)?;
    let inventories = super::args::take_matcher_list(args, "inventories", parse_inventory_matcher)?;
    let messages = super::args::take_matcher_list(args, "messages", parse_message_matcher)?;
    let vars = super::args::take_matcher_list(args, "vars", parse_var_matcher)?;
    if stats.is_empty() && inventories.is_empty() && messages.is_empty() && vars.is_empty() {
        return Err("received: expected at least one record matcher".into());
    }
    Ok(FileCheck::Received {
        after,
        exact,
        stats,
        inventories,
        messages,
        vars,
    })
}

fn parse_silent(args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    let after = handle(args, "after")?;
    let ticks = super::args::take_positive_u64(args, "ticks")?;
    let exact = super::args::optional_exactness(args)?.unwrap_or(Exactness::Value);
    let stats = super::args::take_matcher_list(args, "stats", parse_stat_matcher)?;
    let inventories = super::args::take_matcher_list(args, "inventories", parse_inventory_matcher)?;
    let vars = super::args::take_matcher_list(args, "vars", parse_var_matcher)?;
    let messages = args
        .remove("messages")
        .map(parse_silent_message_filter)
        .transpose()?;
    let dialogue = args
        .remove("dialogue")
        .map(|value| super::args::bool_value(&value, "dialogue"))
        .transpose()?
        .unwrap_or(false);
    if stats.is_empty()
        && inventories.is_empty()
        && vars.is_empty()
        && messages.is_none()
        && !dialogue
    {
        return Err("silent: expected at least one observation selector".into());
    }
    Ok(FileCheck::Silent {
        after,
        ticks,
        exact,
        stats,
        inventories,
        vars,
        messages,
        dialogue,
    })
}

fn parse_dialogue(args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    let open = args
        .remove("open")
        .map(|value| super::args::bool_value(&value, "open"))
        .transpose()?;
    let root = optional_int(args, "root", -1, i32::MAX)?;
    let continue_component = optional_int(args, "continue", -1, i32::MAX)?;
    let lines = super::args::optional_string_list(args, "lines")?;
    let options = super::args::optional_string_list(args, "options")?;
    if open.is_none()
        && root.is_none()
        && continue_component.is_none()
        && lines.is_none()
        && options.is_none()
    {
        return Err("dialogue: expected at least one selector".into());
    }
    Ok(FileCheck::Dialogue {
        open,
        root,
        continue_component,
        lines,
        options,
    })
}

fn parse_hint(args: &mut Map<String, Value>) -> Result<FileCheck, String> {
    let kind = take_string(args, "kind")?;
    if kind != "tile" {
        return Err("hint: non-tile hint kinds are not observable in a File snapshot".into());
    }
    let mut at = object(args.remove("at").ok_or("missing at")?, "at")?;
    let (x, z, level) = coordinates(&mut at)?;
    empty(&at)?;
    Ok(FileCheck::Hint {
        kind,
        x,
        z,
        level,
        radius: optional_int(args, "radius", 0, 16383)?.unwrap_or(0),
    })
}
