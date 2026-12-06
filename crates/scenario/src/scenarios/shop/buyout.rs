//! ShopBuyout scenario family: the shared booth/NPC bank seed, keeper stand
//! and product watches, and the NPC bank opener. Shop fixtures live in
//! [`shops`]; the per-shop scenario cells live in [`cells`].

use super::*;

mod cells;
mod shops;

pub(crate) use cells::*;
pub(crate) use shops::*;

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

/// One booth-bank ShopBuyout variant: shop identity, bank booth, product and
/// observation timings.
struct ShopBuyoutVariantPlan {
    name: &'static str,
    inject: &'static [ScriptSettingInject],
    stand: WorldTile,
    booth: BuyoutBooth,
    keeper_name: &'static str,
    product_id: i32,
    timing: ShopBuyoutTiming,
}

fn shop_buyout_variant(plan: ShopBuyoutVariantPlan) -> Scenario {
    let ShopBuyoutVariantPlan {
        name,
        inject,
        stand,
        booth:
            BuyoutBooth {
                bank_approach,
                booth,
                booth_id,
            },
        keeper_name,
        product_id,
        timing,
    } = plan;
    shop_buyout_with_bank(ShopBuyoutPlan {
        name,
        inject,
        stand,
        bank: ShopBuyoutBankAccess::Booth {
            approach: bank_approach,
            booth,
            booth_id,
        },
        keeper_name,
        product_id,
        timing,
    })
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
                    return shop_buyout_npc_continue_chat(&mut state, c, snapshot);
                }
                if !snapshot.chat_options().is_empty() {
                    return shop_buyout_npc_answer_option(&mut state, c, snapshot, choose);
                }
                let waiting_for_chat = state.talked
                    && !state.saw_chat
                    && snapshot.tick().saturating_sub(state.talked_tick)
                        <= NPC_BANK_TALK_APPROACH_TICKS;
                if chat_open || waiting_for_chat || state.answered.is_some() {
                    return true;
                }
                shop_buyout_npc_talk_to_banker(&mut state, c, snapshot, banker, approach, action)
            }),
        },
        wait: Wait {
            arm,
            budget_ticks: SCRIPT_GOLD_WATCH_TICKS,
        },
    }
}

/// Continue the banker chat while a continue prompt is on screen; the
/// recorded identity keeps a repeated or refused continue from re-sending.
fn shop_buyout_npc_continue_chat(
    state: &mut ShopBuyoutNpcOpenState,
    c: &mut client::client::Client,
    snapshot: &api::snapshot::GameSnapshot,
) -> bool {
    let identity = (
        snapshot.modals().chat,
        snapshot.chat_continue_component_id(),
        snapshot.chat_modal_texts().join("\n"),
    );
    if state.continued.as_ref() == Some(&identity) {
        return true;
    }
    let mut ix = Interactions::new(snapshot, c);
    match ix.continue_dialog(None) {
        SendResult::Sent { .. } => {
            state.continued = Some(identity);
            true
        }
        SendResult::Refused { .. } => true,
    }
}

/// Answer the banker's option list with the fixture's `choose` label; the
/// recorded option identity keeps a repeated answer from re-sending.
fn shop_buyout_npc_answer_option(
    state: &mut ShopBuyoutNpcOpenState,
    c: &mut client::client::Client,
    snapshot: &api::snapshot::GameSnapshot,
    choose: &str,
) -> bool {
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
    match ix.answer_choice(choice as i32 + 1) {
        SendResult::Sent { .. } => {
            state.answered = Some(identity);
            true
        }
        SendResult::Refused { .. } => true,
    }
}

/// Talk-to the named banker from where the player stands; a stale talk
/// state resets first so the next attempt starts from a clean slate.
fn shop_buyout_npc_talk_to_banker(
    state: &mut ShopBuyoutNpcOpenState,
    c: &mut client::client::Client,
    snapshot: &api::snapshot::GameSnapshot,
    banker: &str,
    approach: WorldTile,
    action: &str,
) -> bool {
    if state.talked {
        *state = ShopBuyoutNpcOpenState::default();
    }
    let Some(npc) = shop_buyout_find_banker(snapshot, banker, approach, action) else {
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
            reason: SendReason::SceneUnavailable | SendReason::OffScene | SendReason::StaleTarget,
            ..
        } => true,
        SendResult::Refused { reason, .. } => {
            eprintln!("[scenario] npc bank {banker} {action} send refused: {reason:?}");
            false
        }
    }
}

/// The named banker within the approach box that publishes the op action.
fn shop_buyout_find_banker<'a>(
    snapshot: &'a api::snapshot::GameSnapshot,
    banker: &str,
    approach: WorldTile,
    action: &str,
) -> Option<&'a api::snapshot::NpcView> {
    snapshot.npcs().iter().find(|npc| {
        npc.name.as_deref() == Some(banker)
            && api::query::chebyshev_to(npc.network, approach) <= 12
            && shop_buyout_publishes_action(npc, action)
    })
}

/// Whether the NPC publishes the op action label, case-insensitively.
fn shop_buyout_publishes_action(npc: &api::snapshot::NpcView, action: &str) -> bool {
    for published in &npc.actions {
        if let Some(label) = published.as_deref() {
            if label.eq_ignore_ascii_case(action) {
                return true;
            }
        }
    }
    false
}
/// One ShopBuyout variant run: keeper shop, bank access, product and timings.
struct ShopBuyoutPlan {
    name: &'static str,
    inject: &'static [ScriptSettingInject],
    stand: WorldTile,
    bank: ShopBuyoutBankAccess,
    keeper_name: &'static str,
    product_id: i32,
    timing: ShopBuyoutTiming,
}

/// Seed step: clear the pack, give the stackable coin seed and stand at the
/// operable shop bank approach.
fn shop_buyout_coin_seed_step(bank_approach: WorldTile, coin_seed: i32) -> Step {
    Step {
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
    }
}

/// Seed step: teleport from the bank approach back to the original shop
/// keeper before Start.
fn shop_buyout_keeper_teleport_step(stand: WorldTile) -> Step {
    Step {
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
    }
}

/// Seed steps: acknowledge the shop's bank identity and open it for the
/// coin-seed deposit — the exact booth for booth fixtures, the exact named
/// teller for NPC fixtures.
fn shop_buyout_seed_bank_open_steps(
    steps: &mut Vec<Step>,
    bank: ShopBuyoutBankAccess,
    bank_approach: WorldTile,
) {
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
}
fn shop_buyout_with_bank(plan: ShopBuyoutPlan) -> Scenario {
    let ShopBuyoutPlan {
        name,
        inject,
        stand,
        bank,
        keeper_name,
        product_id,
        timing,
    } = plan;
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
    steps.push(shop_buyout_coin_seed_step(bank_approach, coin_seed));
    shop_buyout_seed_bank_open_steps(&mut steps, bank, bank_approach);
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
    steps.push(shop_buyout_keeper_teleport_step(stand));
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
